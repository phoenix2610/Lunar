
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gtk::cairo;
use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::draw::Pic;
use crate::media_process;
use crate::model::{self, Kind};

pub const SCRUB_N: usize = 10;
const PIC_PX: i32 = 320;
const THUMB_BUDGET: usize = 24 << 20;
const THUMB_MARKS: usize = 6000;
const SCRUB_KEEP: usize = 3;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const PROBE_OUTPUT_LIMIT: usize = 2 << 20;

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
    media_process::quiet(cmd, Duration::from_secs(secs))
}

pub fn fd_thumb(path: &Path, mtime: i64, flavors: &[&str]) -> Option<PathBuf> {
    let h = md5(model::uri(path).as_bytes());
    let base = glib::user_cache_dir().join("thumbnails");
    flavors.iter().find_map(|f| {
        let p = base.join(f).join(format!("{h}.png"));
        let m = std::fs::metadata(&p).ok()?.modified().ok()?;
        let t = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
        (t >= mtime - 1).then_some(p)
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
                let mut pb = None;
                let src = if kind == Kind::Video { video_frame(&p, mtime, &tools) } else { None };
                let src = src.or_else(|| {
                    let fl: &[&str] = if kind == Kind::Img { &["x-large", "large"] } else { &["x-large", "large", "normal"] };
                    fd_thumb(&p, mtime, fl)
                });
                if let Some(s) = src {
                    pb = load_scaled(&s, PIC_PX);
                } else if kind == Kind::Img {
                    pb = load_scaled(&p, PIC_PX).map(|b| b.apply_embedded_orientation().unwrap_or(b));
                }
                let d = pb.as_ref().map(decode);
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

fn meta_is_error(v: &serde_json::Value) -> bool {
    v.get("error").and_then(|x| x.as_bool()) == Some(true)
}

fn meta_map<R>(f: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> R) -> R {
    META.with(|m| {
        let mut m = m.borrow_mut();
        let map = m.get_or_insert_with(|| {
            let mut map = std::fs::read_to_string(meta_file())
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            // A failed probe may have been a timeout or a temporarily unavailable
            // file. Retry it on the next launch instead of persisting failure.
            map.retain(|_, v| !meta_is_error(v));
            map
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
    let out = media_process::capture(
        Command::new(ffprobe)
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path),
        PROBE_TIMEOUT,
        PROBE_OUTPUT_LIMIT,
    );
    let Ok(out) = out else { return Meta { error: true, ..Default::default() } };
    let Ok(d) = serde_json::from_slice::<serde_json::Value>(&out) else { return Meta { error: true, ..Default::default() } };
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

fn persistent_meta(map: &serde_json::Map<String, serde_json::Value>) -> serde_json::Map<String, serde_json::Value> {
    let valid = || map.iter().filter(|(_, v)| !meta_is_error(v));
    let skip = valid().count().saturating_sub(4000);
    valid().skip(skip).map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn meta_save() {
    META_SAVE.with(|s| s.set(false));
    if !META_DIRTY.with(|d| d.replace(false)) {
        return;
    }
    let text = meta_map(|map| {
        serde_json::to_string(&serde_json::Value::Object(persistent_meta(map))).unwrap_or_default()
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
                        if !run_quiet(
                            Command::new(&ffmpeg).args(["-v", "error", "-ss", &format!("{t:.2}"), "-i"]).arg(&p).args(["-frames:v", "1", "-vf", "scale=480:-2", "-q:v", "5", "-y"]).arg(&f),
                            15,
                        ) {
                            let _ = std::fs::remove_file(&f);
                        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "lunar-media-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn failed_probes_are_not_saved_to_disk() {
        let mut map = serde_json::Map::new();
        for i in 0..4002 {
            map.insert(i.to_string(), Meta { duration: Some(i as f64), ..Default::default() }.to_json());
        }
        map.insert("timed-out".into(), Meta { error: true, ..Default::default() }.to_json());
        let saved = persistent_meta(&map);
        assert_eq!(saved.len(), 4000);
        assert!(!saved.contains_key("0"));
        assert!(!saved.contains_key("1"));
        assert!(saved.contains_key("2"));
        assert!(saved.contains_key("4001"));
        assert!(!saved.contains_key("timed-out"));
        assert!(meta_is_error(&map["timed-out"]));
    }

    #[test]
    fn quiet_rejects_nonzero_exit() {
        assert!(!run_quiet(&mut Command::new("false"), 2));
    }

    #[test]
    fn probe_rejects_valid_json_from_failed_child() {
        let tmp = TestDir::new();
        let tool = tmp.0.join("fake-ffprobe");
        fs::write(&tool, "#!/bin/sh\nprintf '%s' '{\"format\":{\"duration\":\"2.5\"}}'\nexit 1\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        let m = probe(&tool, &tmp.0.join("media.wav"));
        assert!(m.error);
        assert!(m.duration.is_none());
    }

    #[test]
    fn probe_reads_a_real_wav() {
        let Some(tool) = model::which("ffprobe") else {
            eprintln!("ffprobe is unavailable; skipping real probe");
            return;
        };
        let tmp = TestDir::new();
        let path = tmp.0.join("sample.wav");
        // PCM, mono, 8 kHz, 16-bit, exactly one second of silence.
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&16036u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.resize(16044, 0);
        fs::write(&path, wav).unwrap();
        let m = probe(&tool, &path);
        assert!(!m.error, "{m:?}");
        assert_eq!(m.duration, Some(1.0));
        assert_eq!(m.acodec.as_deref(), Some("pcm_s16le"));
        assert_eq!(m.rate, Some(8000));
        assert_eq!(m.channels, Some(1));
    }
}
