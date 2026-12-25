
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gtk::cairo;
use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::draw::Pic;
use crate::model::{self, Kind};

pub const SCRUB_N: usize = 10;
const PIC_PX: i32 = 320;
const THUMB_BUDGET: usize = 24 << 20;
const THUMB_MARKS: usize = 6000;
const SCRUB_KEEP: usize = 3;

fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("lunar")
}

fn md5(b: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Md5, b).map(|s| s.to_string()).unwrap_or_default()
}

fn key_hash(path: &Path, mtime: i64) -> String {
    let mut b = path.as_os_str().as_encoded_bytes().to_vec();
    b.push(0);
    b.extend_from_slice(mtime.to_string().as_bytes());
    md5(&b)
}

type Task = Box<dyn FnOnce() + Send>;

struct Pool {
    q: Arc<(Mutex<VecDeque<Task>>, Condvar)>,
}

impl Pool {
    fn new(n: usize, name: &str) -> Pool {
        let q: Arc<(Mutex<VecDeque<Task>>, Condvar)> = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        for i in 0..n {
            let q = q.clone();
            let _ = std::thread::Builder::new().name(format!("{name}-{i}")).stack_size(256 << 10).spawn(move || loop {
                let task = {
                    let (m, cv) = &*q;
                    let mut g = m.lock().unwrap();
                    loop {
                        if let Some(t) = g.pop_back() {
                            break t;
                        }
                        g = cv.wait(g).unwrap();
                    }
                };
                task();
            });
        }
        Pool { q }
    }
    fn submit(&self, t: Task) {
        let (m, cv) = &*self.q;
        m.lock().unwrap().push_back(t);
        cv.notify_one();
    }
}

thread_local! {
    static POOL: Pool = Pool::new(3, "lunar-media");
    static SCRUB_POOL: Pool = Pool::new(1, "lunar-scrub");
    static LISTENERS: RefCell<Vec<(u64, Rc<dyn Fn()>)>> = RefCell::new(Vec::new());
    static THUMBS: RefCell<Lru<Option<Rc<Pic>>>> = RefCell::new(Lru::new(THUMB_BUDGET, THUMB_MARKS));
    static THUMB_PENDING: RefCell<HashSet<(PathBuf, i64)>> = RefCell::new(HashSet::new());
    static THUMB_TRIES: RefCell<HashMap<(PathBuf, i64), u32>> = RefCell::new(HashMap::new());
    static FRAMES: RefCell<Lru<Option<Rc<Vec<Option<Rc<Pic>>>>>>> = RefCell::new(Lru::new(usize::MAX, SCRUB_KEEP));
    static FRAMES_PENDING: RefCell<HashSet<(PathBuf, i64)>> = RefCell::new(HashSet::new());
    static META: RefCell<Option<serde_json::Map<String, serde_json::Value>>> = const { RefCell::new(None) };
    static META_PENDING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static META_DIRTY: Cell<bool> = const { Cell::new(false) };
    static META_SAVE: Cell<bool> = const { Cell::new(false) };
    static TOOLS: (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) =
        (model::which("ffmpeg"), model::which("ffprobe"), model::which("ffmpegthumbnailer"));
}

pub fn listen(id: u64, cb: Rc<dyn Fn()>) {
    LISTENERS.with(|l| l.borrow_mut().push((id, cb)));
}

pub fn unlisten(id: u64) {
    LISTENERS.with(|l| l.borrow_mut().retain(|(i, _)| *i != id));
}

fn notify() {
    let cbs: Vec<Rc<dyn Fn()>> = LISTENERS.with(|l| l.borrow().iter().map(|(_, c)| c.clone()).collect());
    for cb in cbs {
        cb();
    }
}

struct Lru<V> {
    map: HashMap<(PathBuf, i64), (V, usize, u64)>,
    bytes: usize,
    cap_bytes: usize,
    cap_n: usize,
    tick: u64,
}

impl<V> Lru<V> {
    fn new(cap_bytes: usize, cap_n: usize) -> Self {
        Lru { map: HashMap::new(), bytes: 0, cap_bytes, cap_n, tick: 0 }
    }
    fn get(&mut self, k: &(PathBuf, i64)) -> Option<&V> {
        self.tick += 1;
        let t = self.tick;
        self.map.get_mut(k).map(|e| {
            e.2 = t;
            &e.0
        })
    }
    fn has(&self, k: &(PathBuf, i64)) -> bool {
        self.map.contains_key(k)
    }
    fn put(&mut self, k: (PathBuf, i64), v: V, size: usize) {
        self.tick += 1;
        if let Some(old) = self.map.insert(k, (v, size, self.tick)) {
            self.bytes -= old.1;
        }
        self.bytes += size;
        let mut freed = 0;
        while (self.bytes > self.cap_bytes || self.map.len() > self.cap_n) && self.map.len() > 1 {
            let Some(oldest) = self.map.iter().min_by_key(|(_, e)| e.2).map(|(k, _)| k.clone()) else { break };
            if let Some(e) = self.map.remove(&oldest) {
                self.bytes -= e.1;
                freed += e.1;
            }
        }
        if freed > (4 << 20) {
            crate::trim_soon();
        }
    }
}

pub struct Raw {
    data: Vec<u8>,
    w: i32,
    h: i32,
    stride: i32,
}

fn raw_of(pb: &Pixbuf) -> Raw {
    let (w, h) = (pb.width(), pb.height());
    let (n, rs, alpha) = (pb.n_channels() as usize, pb.rowstride() as usize, pb.has_alpha());
    let src = pb.read_pixel_bytes();
    let stride = cairo::Format::ARgb32.stride_for_width(w as u32).unwrap_or(w * 4);
    let mut data = vec![0u8; (stride * h) as usize];
    for y in 0..h as usize {
        let s = &src[y * rs..];
        let d = &mut data[y * stride as usize..];
        for x in 0..w as usize {
            let p = &s[x * n..x * n + n];
            let a = if alpha { p[3] as u32 } else { 255 };
            let pm = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            d[x * 4] = pm(p[2]);
            d[x * 4 + 1] = pm(p[1]);
            d[x * 4 + 2] = pm(p[0]);
            d[x * 4 + 3] = a as u8;
        }
    }
    Raw { data, w, h, stride }
}

pub type Decoded = (Raw, Option<Raw>);

fn decode(pb: &Pixbuf) -> Decoded {
    let (w, h) = (pb.width(), pb.height());
    let tw = 16;
    let th = ((tw as f64 * h as f64 / w.max(1) as f64).round() as i32).max(2);
    let tiny = pb.scale_simple(tw, th, InterpType::Bilinear).map(|s| raw_of(&s));
    (raw_of(pb), tiny)
}

fn surface(r: Raw) -> Option<cairo::ImageSurface> {
    cairo::ImageSurface::create_for_data(r.data, cairo::Format::ARgb32, r.w, r.h, r.stride).ok()
}

fn pic_of(d: Decoded) -> Option<Rc<Pic>> {
    let (main, tiny) = d;
    let (w, h) = (main.w as f64, main.h as f64);
    let surf = surface(main)?;
    Some(Rc::new(Pic { surf, tiny: tiny.and_then(surface), w, h }))
}

fn load_scaled(p: &Path, px: i32) -> Option<Pixbuf> {
    Pixbuf::from_file_at_scale(p, px, px, true).ok()
}

pub fn load_picture(p: &Path, px: i32) -> Option<(Decoded, Option<(i32, i32)>)> {
    let dims = Pixbuf::file_info(p).map(|(_, w, h)| (w, h));
    let pb = load_scaled(p, px)?;
    let pb = pb.apply_embedded_orientation().unwrap_or(pb);
    Some((decode(&pb), dims))
}

pub fn decoded_pic(d: Decoded) -> Option<Rc<Pic>> {
    pic_of(d)
}

pub type DecodedPic = Decoded;

fn run_quiet(cmd: &mut Command, secs: u64) -> bool {
    let Ok(mut ch) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let t0 = std::time::Instant::now();
    loop {
        match ch.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if t0.elapsed() < Duration::from_secs(secs) => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = ch.kill();
                let _ = ch.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod freedesktop_tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use gtk::gdk_pixbuf::Colorspace;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        dir: PathBuf,
        path: PathBuf,
        uri: String,
        mtime: i64,
        size: u64,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!("lunar-fd-thumb-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("original with spaces.pdf");
            fs::write(&path, b"source").unwrap();
            let original = fs::metadata(&path).unwrap();
            let uri = model::uri(&path);
            Self { dir, path, uri, mtime: original.mtime(), size: original.len() }
        }

        fn cache_path(&self, flavor: &str) -> PathBuf {
            let base = self.dir.join(flavor);
            fs::create_dir_all(&base).unwrap();
            base.join(format!("{}.png", md5(self.uri.as_bytes())))
        }

        fn thumbnail(&self, flavor: &str, color: u32, uri: Option<&str>, mtime: Option<&str>, size: Option<&str>) {
            let pb = Pixbuf::new(Colorspace::Rgb, false, 8, 32, 24).unwrap();
            pb.fill(color);
            let mut options = Vec::new();
            if let Some(uri) = uri { options.push(("tEXt::Thumb::URI", uri)); }
            if let Some(mtime) = mtime { options.push(("tEXt::Thumb::MTime", mtime)); }
            if let Some(size) = size { options.push(("tEXt::Thumb::Size", size)); }
            pb.savev(self.cache_path(flavor), "png", &options).unwrap();
        }

        fn valid(&self, flavor: &str, color: u32) {
            self.thumbnail(flavor, color, Some(&self.uri), Some(&self.mtime.to_string()), Some(&self.size.to_string()));
        }

        fn lookup(&self, flavors: &[&str]) -> Option<Pixbuf> {
            fd_thumb_from(&self.dir, &self.path, self.mtime, flavors, 16)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn valid_thumbnail_is_scaled_and_loaded() {
        let f = Fixture::new();
        f.valid("large", 0xff0000ff);
        let pb = f.lookup(&["large"]).unwrap();
        assert_eq!((pb.width(), pb.height()), (16, 12));
        assert_eq!(&pb.read_pixel_bytes()[..3], &[255, 0, 0]);
    }

    #[test]
    fn accepts_valid_thumbnail_even_if_cache_file_timestamp_is_older() {
        let f = Fixture::new();
        f.valid("large", 0xff0000ff);
        let file = fs::File::open(f.cache_path("large")).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1))).unwrap();
        assert!(f.lookup(&["large"]).is_some());
    }

    #[test]
    fn rejects_newly_written_thumbnail_for_old_or_newer_original_version() {
        let f = Fixture::new();
        for mtime in [f.mtime - 10, f.mtime + 10] {
            f.thumbnail("large", 0xff0000ff, Some(&f.uri), Some(&mtime.to_string()), None);
            assert!(f.lookup(&["large"]).is_none());
        }
    }

    #[test]
    fn requires_matching_uri_and_mtime() {
        let f = Fixture::new();
        let mtime = f.mtime.to_string();
        f.thumbnail("large", 0xff0000ff, Some("file:///other.pdf"), Some(&mtime), None);
        assert!(f.lookup(&["large"]).is_none());
        f.thumbnail("large", 0xff0000ff, None, Some(&mtime), None);
        assert!(f.lookup(&["large"]).is_none());
        f.thumbnail("large", 0xff0000ff, Some(&f.uri), None, None);
        assert!(f.lookup(&["large"]).is_none());
        f.thumbnail("large", 0xff0000ff, Some(&f.uri), Some("invalid"), None);
        assert!(f.lookup(&["large"]).is_none());
    }

    #[test]
    fn checks_original_size_when_present() {
        let f = Fixture::new();
        let mtime = f.mtime.to_string();
        f.thumbnail("large", 0xff0000ff, Some(&f.uri), Some(&mtime), Some("123"));
        assert!(f.lookup(&["large"]).is_none());
        f.thumbnail("large", 0xff0000ff, Some(&f.uri), Some(&mtime), Some("invalid"));
        assert!(f.lookup(&["large"]).is_none());
        f.thumbnail("large", 0xff0000ff, Some(&f.uri), Some(&mtime), None);
        assert!(f.lookup(&["large"]).is_some());
    }

    #[test]
    fn skips_stale_and_corrupt_higher_resolution_caches() {
        let f = Fixture::new();
        f.thumbnail("x-large", 0xff0000ff, Some(&f.uri), Some(&(f.mtime - 10).to_string()), None);
        f.valid("normal", 0x00ff00ff);
        fs::write(f.cache_path("large"), b"not a PNG").unwrap();
        let pb = f.lookup(&["x-large", "large", "normal"]).unwrap();
        assert_eq!(&pb.read_pixel_bytes()[..3], &[0, 255, 0]);
    }

    #[test]
    fn does_not_use_thumbnail_after_original_is_removed() {
        let f = Fixture::new();
        f.valid("large", 0xff0000ff);
        fs::remove_file(&f.path).unwrap();
        assert!(f.lookup(&["large"]).is_none());
    }
}

pub fn fd_thumb(path: &Path, mtime: i64, flavors: &[&str], px: i32) -> Option<Decoded> {
    let base = glib::user_cache_dir().join("thumbnails");
    fd_thumb_from(&base, path, mtime, flavors, px).as_ref().map(decode)
}

fn fd_thumb_from(base: &Path, path: &Path, mtime: i64, flavors: &[&str], px: i32) -> Option<Pixbuf> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    // The global thumbnail cache must not expose previews of unreadable originals.
    // Open nonblocking so an entry replaced by a FIFO does not stall this worker.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    let original = file.metadata().ok()?;
    if !original.is_file() || original.mtime() != mtime {
        return None;
    }
    let uri = model::uri(path);
    let h = md5(uri.as_bytes());
    flavors.iter().find_map(|f| {
        let p = base.join(f).join(format!("{h}.png"));
        let pb = load_scaled(&p, px)?;
        // The PNG's own filesystem timestamp says when it was written, not
        // which version of the original it represents. Check the embedded
        // attributes required by the Freedesktop Thumbnail Managing Standard.
        let matches_uri = pb.option("tEXt::Thumb::URI").as_deref() == Some(uri.as_str());
        let matches_mtime = pb.option("tEXt::Thumb::MTime").and_then(|s| s.parse::<i64>().ok()) == Some(mtime);
        let matches_size = pb.option("tEXt::Thumb::Size").map_or(true, |s| s.parse::<u64>().ok() == Some(original.len()));
        (matches_uri && matches_mtime && matches_size).then_some(pb)
    })
}

pub fn ask_tumbler(path: &Path, mime: &str) {
    let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else { return };
    let args = (vec![model::uri(path)], vec![mime.to_string()], "large", "default", 0u32).to_variant();
    conn.call(
        Some("org.freedesktop.thumbnails.Thumbnailer1"),
        "/org/freedesktop/thumbnails/Thumbnailer1",
        "org.freedesktop.thumbnails.Thumbnailer1",
        "Queue",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        None::<&gio::Cancellable>,
        |_| {},
    );
}

fn video_frame(path: &Path, mtime: i64, tools: &(Option<PathBuf>, Option<PathBuf>, Option<PathBuf>)) -> Option<PathBuf> {
    let dir = cache_dir().join("thumbs");
    let out = dir.join(format!("{}.jpg", key_hash(path, mtime)));
    if out.exists() {
        return Some(out);
    }
    let (ffmpeg, _, ffthumb) = tools;
    if ffmpeg.is_none() && ffthumb.is_none() {
        return None;
    }
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!("{}.{}.tmp.jpg", key_hash(path, mtime), std::process::id()));
    let ok = if let Some(ft) = ffthumb {
        run_quiet(Command::new(ft).arg("-i").arg(path).arg("-o").arg(&tmp).args(["-s", "512", "-t", "12%", "-q", "8", "-c", "jpeg"]), 30)
    } else {
        run_quiet(
            Command::new(ffmpeg.as_ref()?).args(["-v", "error", "-ss", "2", "-i"]).arg(path).args(["-frames:v", "1", "-vf", "scale=512:-2", "-q:v", "4", "-y"]).arg(&tmp),
            30,
        )
    };
    if ok && std::fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) && std::fs::rename(&tmp, &out).is_ok() {
        return Some(out);
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

fn retry_kind(k: Kind) -> bool {
    matches!(k, Kind::Pdf | Kind::Office | Kind::Font)
}

pub fn thumb(path: &Path, mtime: i64, kind: Kind, mime: Option<&str>) -> Option<Rc<Pic>> {
    let k = (path.to_path_buf(), mtime);
    if let Some(v) = THUMBS.with(|t| t.borrow_mut().get(&k).cloned()) {
        return v;
    }
    let fresh = THUMB_PENDING.with(|p| p.borrow_mut().insert(k.clone()));
    if fresh {
        let first_try = THUMB_TRIES.with(|t| t.borrow().get(&k).copied().unwrap_or(0)) == 0;
        if retry_kind(kind) && first_try {
            if let Some(m) = mime {
                ask_tumbler(path, m);
            }
        }
        let tools = TOOLS.with(|t| t.clone());
        let (p, kk) = (path.to_path_buf(), k.clone());
        POOL.with(|pool| {
            pool.submit(Box::new(move || {
                let fl: &[&str] = if kind == Kind::Img { &["x-large", "large"] } else { &["x-large", "large", "normal"] };
                let mut d = if kind == Kind::Video {
                    video_frame(&p, mtime, &tools).and_then(|s| load_scaled(&s, PIC_PX)).as_ref().map(decode)
                } else {
                    None
                };
                if d.is_none() {
                    d = fd_thumb(&p, mtime, fl, PIC_PX);
                }
                if d.is_none() && kind == Kind::Img {
                    d = load_scaled(&p, PIC_PX).map(|b| b.apply_embedded_orientation().unwrap_or(b)).as_ref().map(decode);
                }
                glib::idle_add_once(move || thumb_done(kk, kind, d));
            }))
        });
    }
    None
}

pub fn thumb_known(path: &Path, mtime: i64) -> bool {
    THUMBS.with(|t| t.borrow().has(&(path.to_path_buf(), mtime)))
}

fn thumb_done(k: (PathBuf, i64), kind: Kind, d: Option<Decoded>) {
    THUMB_PENDING.with(|p| p.borrow_mut().remove(&k));
    if d.is_none() && retry_kind(kind) {
        let n = THUMB_TRIES.with(|t| t.borrow().get(&k).copied().unwrap_or(0));
        if n < 3 {
            THUMB_TRIES.with(|t| t.borrow_mut().insert(k, n + 1));
            glib::timeout_add_local_once(Duration::from_millis(1400), notify);
            return;
        }
    }
    let pic = d.and_then(pic_of);
    let size = pic.as_ref().map(|p| p.bytes()).unwrap_or(0);
    THUMBS.with(|t| t.borrow_mut().put(k, pic, size));
    notify();
}

#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub channels: Option<i64>,
    pub rate: Option<i64>,
    pub bitrate: Option<i64>,
    pub error: bool,
}

impl Meta {
    fn from_json(v: &serde_json::Value) -> Meta {
        let f = |k: &str| v.get(k).and_then(|x| x.as_f64());
        let i = |k: &str| v.get(k).and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)));
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        Meta {
            duration: f("duration"),
            width: i("width"),
            height: i("height"),
            fps: f("fps"),
            vcodec: s("vcodec"),
            acodec: s("acodec"),
            channels: i("channels"),
            rate: i("rate"),
            bitrate: i("bitrate"),
            error: v.get("error").and_then(|x| x.as_bool()).unwrap_or(false),
        }
    }
    fn to_json(&self) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        if self.error {
            m.insert("error".into(), true.into());
            return m.into();
        }
        let mut put = |k: &str, v: serde_json::Value| {
            m.insert(k.into(), v);
        };
        put("duration", self.duration.map(Into::into).unwrap_or(serde_json::Value::Null));
        put("bitrate", self.bitrate.map(Into::into).unwrap_or(serde_json::Value::Null));
        if let Some(w) = self.width {
            put("width", w.into());
        }
        if let Some(h) = self.height {
            put("height", h.into());
        }
        if let Some(c) = &self.vcodec {
            put("vcodec", c.clone().into());
        }
        if let Some(f) = self.fps {
            put("fps", f.into());
        }
        if let Some(c) = &self.acodec {
            put("acodec", c.clone().into());
        }
        if let Some(c) = self.channels {
            put("channels", c.into());
        }
        if let Some(r) = self.rate {
            put("rate", r.into());
        }
        m.into()
    }
}

fn meta_file() -> PathBuf {
    cache_dir().join("media.json")
}

fn meta_map<R>(f: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> R) -> R {
    META.with(|m| {
        let mut m = m.borrow_mut();
        let map = m.get_or_insert_with(|| {
            std::fs::read_to_string(meta_file())
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default()
        });
        f(map)
    })
}

pub fn meta(path: &Path, mtime: i64, size: u64) -> Option<Meta> {
    let k = format!("{}|{}|{}", path.display(), mtime, size);
    if let Some(v) = meta_map(|m| m.get(&k).cloned()) {
        return Some(Meta::from_json(&v));
    }
    let ffprobe = TOOLS.with(|t| t.1.clone())?;
    if META_PENDING.with(|p| p.borrow_mut().insert(k.clone())) {
        let p = path.to_path_buf();
        POOL.with(|pool| {
            pool.submit(Box::new(move || {
                let m = probe(&ffprobe, &p);
                glib::idle_add_once(move || meta_done(k, m));
            }))
        });
    }
    None
}

fn fps_of(s: Option<&str>) -> Option<f64> {
    let (a, b) = s?.split_once('/')?;
    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
    (b != 0.0).then(|| a / b)
}

fn probe(ffprobe: &Path, path: &Path) -> Meta {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else { return Meta { error: true, ..Default::default() } };
    let Ok(d) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return Meta { error: true, ..Default::default() } };
    let num = |v: Option<&serde_json::Value>| v.and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok());
    let fmt = d.get("format");
    let mut m = Meta {
        duration: num(fmt.and_then(|f| f.get("duration"))),
        bitrate: fmt.and_then(|f| f.get("bit_rate")).and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
        ..Default::default()
    };
    for s in d.get("streams").and_then(|x| x.as_array()).into_iter().flatten() {
        let t = s.get("codec_type").and_then(|x| x.as_str());
        let attached = s.get("disposition").and_then(|d| d.get("attached_pic")).and_then(|x| x.as_i64()).unwrap_or(0) != 0;
        if t == Some("video") && m.vcodec.is_none() && !attached {
            let (mut w, mut h) = (s.get("width").and_then(|x| x.as_i64()), s.get("height").and_then(|x| x.as_i64()));
            let mut rot = 0i64;
            for sd in s.get("side_data_list").and_then(|x| x.as_array()).into_iter().flatten() {
                if let Some(r) = sd.get("rotation").and_then(|x| x.as_i64()) {
                    rot = r;
                }
            }
            if rot == 0 {
                rot = s.get("tags").and_then(|t| t.get("rotate")).and_then(|x| x.as_str()).and_then(|x| x.parse().ok()).unwrap_or(0);
            }
            if w.is_some() && h.is_some() && rot.abs() % 180 == 90 {
                std::mem::swap(&mut w, &mut h);
            }
            m.width = w;
            m.height = h;
            m.vcodec = s.get("codec_name").and_then(|x| x.as_str()).map(str::to_string).or(Some(String::new()));
            m.fps = fps_of(s.get("avg_frame_rate").and_then(|x| x.as_str()));
            if m.duration.is_none() {
                m.duration = num(s.get("duration"));
            }
        } else if t == Some("audio") && m.acodec.is_none() {
            m.acodec = s.get("codec_name").and_then(|x| x.as_str()).map(str::to_string).or(Some(String::new()));
            m.channels = s.get("channels").and_then(|x| x.as_i64());
            m.rate = s.get("sample_rate").and_then(|x| x.as_str()).and_then(|x| x.parse().ok());
        }
    }
    m
}

fn meta_done(k: String, m: Meta) {
    META_PENDING.with(|p| p.borrow_mut().remove(&k));
    meta_map(|map| {
        map.insert(k, m.to_json());
    });
    META_DIRTY.with(|d| d.set(true));
    if !META_SAVE.with(|s| s.replace(true)) {
        glib::timeout_add_local_once(Duration::from_secs(3), meta_save);
    }
    notify();
}

fn meta_save() {
    META_SAVE.with(|s| s.set(false));
    if !META_DIRTY.with(|d| d.replace(false)) {
        return;
    }
    let text = meta_map(|map| {
        let skip = map.len().saturating_sub(4000);
        let keep: serde_json::Map<String, serde_json::Value> = map.iter().skip(skip).map(|(k, v)| (k.clone(), v.clone())).collect();
        serde_json::to_string(&serde_json::Value::Object(keep)).unwrap_or_default()
    });
    let _ = std::fs::create_dir_all(cache_dir());
    let tmp = meta_file().with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(tmp, meta_file());
    }
}

pub type Frames = Rc<Vec<Option<Rc<Pic>>>>;

pub fn frames(path: &Path, mtime: i64, duration: Option<f64>) -> Option<Frames> {
    let k = (path.to_path_buf(), mtime);
    if let Some(v) = FRAMES.with(|f| f.borrow_mut().get(&k).cloned()) {
        return v;
    }
    let ffmpeg = TOOLS.with(|t| t.0.clone())?;
    let dur = duration.filter(|d| *d > 1.0)?;
    if FRAMES_PENDING.with(|p| p.borrow_mut().insert(k.clone())) {
        let p = path.to_path_buf();
        SCRUB_POOL.with(|pool| {
            pool.submit(Box::new(move || {
                let dir = cache_dir().join("scrub").join(key_hash(&p, mtime));
                let mut out: Vec<Option<Decoded>> = Vec::with_capacity(SCRUB_N);
                let _ = std::fs::create_dir_all(&dir);
                for i in 0..SCRUB_N {
                    let f = dir.join(format!("{i:02}.jpg"));
                    if !f.exists() {
                        let t = dur * (i as f64 + 0.5) / SCRUB_N as f64;
                        run_quiet(
                            Command::new(&ffmpeg).args(["-v", "error", "-ss", &format!("{t:.2}"), "-i"]).arg(&p).args(["-frames:v", "1", "-vf", "scale=480:-2", "-q:v", "5", "-y"]).arg(&f),
                            15,
                        );
                    }
                    out.push(load_scaled(&f, PIC_PX).as_ref().map(decode));
                }
                glib::idle_add_once(move || {
                    FRAMES_PENDING.with(|p| p.borrow_mut().remove(&k));
                    let pics: Vec<Option<Rc<Pic>>> = out.into_iter().map(|d| d.and_then(pic_of)).collect();
                    let size: usize = pics.iter().flatten().map(|p| p.bytes()).sum();
                    let v = pics.iter().any(Option::is_some).then(|| Rc::new(pics));
                    FRAMES.with(|f| f.borrow_mut().put(k, v, size));
                    notify();
                });
            }))
        });
    }
    None
}

pub fn clock(sec: Option<f64>) -> String {
    let Some(sec) = sec else { return String::new() };
    let s = sec.round() as i64;
    let (h, rem) = (s / 3600, s % 3600);
    let (m, s) = (rem / 60, rem % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

pub fn quality(w: Option<i64>, h: Option<i64>) -> String {
    let (Some(w), Some(h)) = (w, h) else { return String::new() };
    if w == 0 || h == 0 {
        return String::new();
    }
    let s = w.min(h) as f64;
    for (lim, tag) in [(2160.0, "4K"), (1440.0, "1440p"), (1080.0, "1080p"), (720.0, "720p"), (480.0, "480p")] {
        if s >= lim * 0.92 {
            return tag.into();
        }
    }
    format!("{s}p")
}

pub fn codec(name: Option<&str>) -> String {
    let n = name.unwrap_or("");
    match n {
        "h264" => "H.264",
        "hevc" => "H.265 / HEVC",
        "av1" => "AV1",
        "vp9" => "VP9",
        "vp8" => "VP8",
        "mpeg4" => "MPEG-4",
        "prores" => "ProRes",
        "aac" => "AAC",
        "mp3" => "MP3",
        "opus" => "Opus",
        "vorbis" => "Vorbis",
        "flac" => "FLAC",
        "ac3" => "AC-3",
        "eac3" => "E-AC-3",
        "pcm_s16le" => "PCM",
        "pcm_s24le" => "PCM 24-bit",
        "alac" => "ALAC",
        "dnxhd" => "DNxHD",
        "mjpeg" => "MJPEG",
        _ => return n.to_uppercase(),
    }
    .into()
}
