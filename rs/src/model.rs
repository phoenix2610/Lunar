
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gtk::gio;
use gtk::glib;
use gtk::gio::prelude::*;

thread_local! {
    static HOME: PathBuf = glib::home_dir();
}

pub fn home() -> PathBuf {
    HOME.with(|h| h.clone())
}

pub fn pretty(p: &Path) -> String {
    let h = home();
    if p == h {
        return "~".into();
    }
    match p.strip_prefix(&h) {
        Ok(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => p.display().to_string(),
    }
}

pub fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

pub fn parent(p: &Path) -> PathBuf {
    p.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn uri(p: &Path) -> String {
    gio::File::for_path(p).uri().to_string()
}

pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub fn hsize(n: u64) -> String {
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    for u in ["KB", "MB", "GB", "TB"] {
        v /= 1024.0;
        if v < 1000.0 || u == "TB" {
            return if u == "KB" || v >= 10.0 { format!("{v:.0} {u}") } else { format!("{v:.1} {u}") };
        }
    }
    unreachable!()
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn local(ts: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(ts).ok()
}

fn day_no(d: &glib::DateTime) -> i64 {
    days_from_civil(d.year() as i64, d.month() as i64, d.day_of_month() as i64)
}

pub fn fmt_dt(d: &glib::DateTime, f: &str) -> String {
    d.format(f).map(|s| s.to_string()).unwrap_or_default()
}

pub fn fmt_date(ts: i64) -> String {
    if ts == 0 {
        return String::new();
    }
    let (Some(d), Ok(now)) = (local(ts), glib::DateTime::now_local()) else { return String::new() };
    let hm = fmt_dt(&d, "%H:%M");
    match day_no(&now) - day_no(&d) {
        0 => format!("Today, {hm}"),
        1 => format!("Yesterday, {hm}"),
        _ => format!("{} {}", d.day_of_month(), fmt_dt(&d, "%b %Y, %H:%M")),
    }
}

pub fn is_today(ts: i64) -> bool {
    match (local(ts), glib::DateTime::now_local()) {
        (Some(d), Ok(now)) => day_no(&d) == day_no(&now),
        _ => false,
    }
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn filemode(mode: u32) -> String {
    let t = match mode & libc::S_IFMT {
        libc::S_IFDIR => 'd',
        libc::S_IFLNK => 'l',
        libc::S_IFCHR => 'c',
        libc::S_IFBLK => 'b',
        libc::S_IFIFO => 'p',
        libc::S_IFSOCK => 's',
        _ => '-',
    };
    let mut s = String::with_capacity(10);
    s.push(t);
    for (shift, special, sch) in [(6, libc::S_ISUID, 's'), (3, libc::S_ISGID, 's'), (0, libc::S_ISVTX, 't')] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        let x = b & 1 != 0;
        s.push(match (mode & special != 0, x) {
            (true, true) => sch,
            (true, false) => sch.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    s
}

thread_local! {
    static USERS: RefCell<HashMap<u32, String>> = RefCell::new(HashMap::new());
    static GROUPS: RefCell<HashMap<u32, String>> = RefCell::new(HashMap::new());
}

pub fn user_name(uid: u32) -> String {
    USERS.with(|m| {
        m.borrow_mut()
            .entry(uid)
            .or_insert_with(|| unsafe {
                let mut pw: libc::passwd = std::mem::zeroed();
                let mut buf = vec![0 as libc::c_char; 4096];
                let mut out: *mut libc::passwd = std::ptr::null_mut();
                if libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) == 0 && !out.is_null() {
                    std::ffi::CStr::from_ptr(pw.pw_name).to_string_lossy().into_owned()
                } else {
                    uid.to_string()
                }
            })
            .clone()
    })
}

pub fn group_name(gid: u32) -> String {
    GROUPS.with(|m| {
        m.borrow_mut()
            .entry(gid)
            .or_insert_with(|| unsafe {
                let mut gr: libc::group = std::mem::zeroed();
                let mut buf = vec![0 as libc::c_char; 8192];
                let mut out: *mut libc::group = std::ptr::null_mut();
                if libc::getgrgid_r(gid, &mut gr, buf.as_mut_ptr(), buf.len(), &mut out) == 0 && !out.is_null() {
                    std::ffi::CStr::from_ptr(gr.gr_name).to_string_lossy().into_owned()
                } else {
                    gid.to_string()
                }
            })
            .clone()
    })
}

pub fn my_uid() -> u32 {
    unsafe { libc::getuid() }
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.char_indices().peekable(), b.char_indices().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((i, c)), Some((j, d))) => {
                if c.is_ascii_digit() && d.is_ascii_digit() {
                    let take = |it: &mut std::iter::Peekable<std::str::CharIndices>, s: &str, start: usize| {
                        let mut end = start;
                        while let Some(&(k, ch)) = it.peek() {
                            if !ch.is_ascii_digit() {
                                break;
                            }
                            end = k + ch.len_utf8();
                            it.next();
                        }
                        s[start..end].trim_start_matches('0').to_string()
                    };
                    let (na, nb) = (take(&mut x, a, i), take(&mut y, b, j));
                    let o = na.len().cmp(&nb.len()).then_with(|| na.cmp(&nb));
                    if o != Ordering::Equal {
                        return o;
                    }
                } else if c.is_ascii_digit() {
                    return Ordering::Less;
                } else if d.is_ascii_digit() {
                    return Ordering::Greater;
                } else {
                    let (lc, ld) = (c.to_lowercase().next().unwrap_or(c), d.to_lowercase().next().unwrap_or(d));
                    if lc != ld {
                        return lc.cmp(&ld);
                    }
                    x.next();
                    y.next();
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Dir,
    Code,
    Web,
    Data,
    Doc,
    Pdf,
    Office,
    Img,
    Audio,
    Video,
    Arch,
    Font,
    Exec,
    Other,
}

pub fn ext_kind(ext: &str) -> Option<Kind> {
    use Kind::*;
    Some(match ext {
        "py" | "pyw" | "js" | "mjs" | "cjs" | "ts" | "jsx" | "tsx" | "rs" | "go" | "c" | "h" | "cc" | "cpp"
        | "cxx" | "hpp" | "java" | "kt" | "kts" | "rb" | "php" | "lua" | "sh" | "bash" | "zsh" | "fish"
        | "swift" | "cs" | "dart" | "scala" | "hs" | "ex" | "exs" | "erl" | "clj" | "nim" | "zig" | "vue"
        | "svelte" | "qml" | "pl" | "r" | "jl" | "sql" => Code,
        "html" | "htm" | "css" | "scss" | "sass" | "less" => Web,
        "json" | "jsonc" | "toml" | "yaml" | "yml" | "ini" | "conf" | "cfg" | "xml" | "env" | "lock" | "csv"
        | "tsv" | "service" | "desktop" | "rules" => Data,
        "md" | "markdown" | "rst" | "txt" | "org" | "tex" | "log" => Doc,
        "pdf" | "epub" | "mobi" => Pdf,
        "doc" | "docx" | "odt" | "rtf" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp" => Office,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "tiff" | "tif" | "avif" | "heic"
        | "xcf" | "psd" | "kra" => Img,
        "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "wma" => Audio,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "wmv" | "flv" => Video,
        "zip" | "tar" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "deb" | "rpm" | "iso" | "jar"
        | "whl" => Arch,
        "ttf" | "otf" | "woff" | "woff2" => Font,
        _ => return None,
    })
}

pub fn kind_of(name: &str, ext: &str, is_dir: bool, mode: u32) -> Kind {
    if is_dir {
        return Kind::Dir;
    }
    if let Some(k) = ext_kind(ext) {
        return k;
    }
    if matches!(name, "Makefile" | "Dockerfile" | "PKGBUILD" | "CMakeLists.txt") {
        return Kind::Code;
    }
    if name.starts_with('.') && (name.ends_with("rc") || name.ends_with("ignore") || name.ends_with("profile")) {
        return Kind::Data;
    }
    let up = name.to_uppercase();
    if up.starts_with("README") || up.starts_with("LICENSE") || up.starts_with("CHANGELOG") {
        return Kind::Doc;
    }
    if mode & 0o111 != 0 {
        return Kind::Exec;
    }
    Kind::Other
}

pub fn lang(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "py" => "Python",
        "js" | "mjs" => "Javascript",
        "ts" => "Typescript",
        "jsx" | "tsx" => "React",
        "rs" => "Rust",
        "go" => "Go",
        "c" => "C",
        "h" => "C header",
        "cpp" => "C++",
        "java" => "Java",
        "kt" => "Kotlin",
        "rb" => "Ruby",
        "php" => "Php",
        "lua" => "Lua",
        "sh" => "Shell",
        "bash" => "Bash",
        "zsh" => "Zsh",
        "fish" => "Fish",
        "html" => "Html",
        "css" => "Css",
        "scss" => "Scss",
        "json" => "Json",
        "toml" => "Toml",
        "yaml" | "yml" => "Yaml",
        "md" => "Markdown",
        "txt" => "Text",
        "sql" => "Sql",
        "qml" => "Qml",
        "conf" => "Config",
        "ini" => "Ini",
        "xml" => "Xml",
        "svg" => "Svg",
        "service" => "Systemd",
        "desktop" => "Desktop entry",
        "log" => "Log",
        "csv" => "Csv",
        _ => return None,
    })
}

pub fn ext_comment(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "py" | "pyw" | "sh" | "bash" | "zsh" | "fish" | "rb" | "pl" | "yaml" | "yml" | "toml" | "conf" | "cfg"
        | "r" | "nix" | "cmake" | "env" | "service" | "desktop" | "gitignore" => "#",
        "js" | "mjs" | "cjs" | "ts" | "jsx" | "tsx" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "java" | "kt"
        | "kts" | "go" | "rs" | "swift" | "cs" | "dart" | "scala" | "qml" | "php" => "//",
        "lua" | "sql" | "hs" => "--",
        _ => return None,
    })
}

#[derive(Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub ext: String,
    pub kind: Kind,
    pub hidden: bool,
    pub count: Cell<i64>,
    pub rel: Option<String>,
}

impl Entry {
    pub fn dir_count(&self) -> i64 {
        if self.count.get() == -2 {
            self.count.set(fs::read_dir(&self.path).map(|d| d.count() as i64).unwrap_or(-1));
        }
        self.count.get()
    }
}

pub fn make_entry(path: &Path, lst: Option<fs::Metadata>, rel: Option<String>) -> Option<Entry> {
    let lst = match lst {
        Some(m) => m,
        None => fs::symlink_metadata(path).ok()?,
    };
    let is_link = lst.file_type().is_symlink();
    let st = if is_link { fs::metadata(path).unwrap_or_else(|_| lst.clone()) } else { lst.clone() };
    let name = file_name(path);
    let ext = match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_lowercase(),
        _ => String::new(),
    };
    let is_dir = st.is_dir();
    let mode = st.mode();
    Some(Entry {
        kind: kind_of(&name, &ext, is_dir, mode),
        hidden: name.starts_with('.'),
        is_dir,
        is_link,
        size: st.size(),
        mtime: lst.mtime(),
        mode,
        uid: st.uid(),
        gid: st.gid(),
        ext,
        name,
        path: path.to_path_buf(),
        count: Cell::new(-2),
        rel,
    })
}

pub fn scan(path: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for d in fs::read_dir(path)? {
        let Ok(d) = d else { continue };
        if let Some(e) = make_entry(&d.path(), d.metadata().ok(), None) {
            out.push(e);
        }
    }
    Ok(out)
}

pub fn scan_error(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        "You don't have permission to open this folder".into()
    } else {
        let s = e.to_string();
        let s = s.split(" (os error").next().unwrap_or(&s).to_string();
        if s.is_empty() { "This folder can't be read".into() } else { s }
    }
}

pub fn which(cmd: &str) -> Option<PathBuf> {
    glib::find_program_in_path(cmd)
}

// fd can return names containing newlines or arbitrary non-NUL bytes. Keep those bytes
// intact for filesystem operations; only display labels may use lossy UTF-8.
fn fd_output_paths(output: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    output.split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| {
        // fd appends a slash to directory paths. Remove it without converting to UTF-8.
        let end = p.iter().rposition(|&b| b != b'/').map_or(1, |i| i + 1);
        PathBuf::from(OsStr::from_bytes(&p[..end]))
    })
}

pub fn find_files(root: &Path, query: &str, hidden: bool, limit: usize) -> Vec<Entry> {
    find_files_with_fd(root, query, hidden, limit, which("fd").as_deref())
}

fn find_files_with_fd(root: &Path, query: &str, hidden: bool, limit: usize, fd: Option<&Path>) -> Vec<Entry> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(fd) = fd {
        let mut cmd = Command::new(fd);
        cmd.args(["--color=never", "--absolute-path", "--fixed-strings", "--ignore-case", "--print0"])
            .arg(format!("--max-results={limit}"))
            .args(["--exclude", ".git"]);
        if hidden {
            cmd.arg("--hidden");
        }
        cmd.arg("--").arg(query).arg(root).stdin(Stdio::null()).stderr(Stdio::null());
        if let Ok(o) = cmd.output() {
            paths = fd_output_paths(&o.stdout).collect();
        }
    } else {
        let q = query.to_lowercase();
        let mut stack = vec![root.to_path_buf()];
        'walk: while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for d in rd.flatten() {
                let n = d.file_name().to_string_lossy().into_owned();
                if !hidden && n.starts_with('.') {
                    continue;
                }
                if n.to_lowercase().contains(&q) {
                    paths.push(d.path());
                    if paths.len() >= limit {
                        break 'walk;
                    }
                }
                if d.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    stack.push(d.path());
                }
            }
        }
    }
    paths
        .into_iter()
        .take(limit)
        .filter_map(|p| {
            let rel = parent(&p).strip_prefix(root).map(|r| r.display().to_string()).unwrap_or_default();
            make_entry(&p, None, Some(rel))
        })
        .collect()
}

fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(i) = rest.find(name) {
        let before_ok = i == 0 || rest.as_bytes()[i - 1].is_ascii_whitespace();
        let after = &rest[i + name.len()..];
        if before_ok && after.starts_with('=') {
            let q = after[1..].chars().next()?;
            let body = &after[2..];
            let end = body.find(q)?;
            return Some(xml_unescape(&body[..end]));
        }
        rest = &rest[i + name.len()..];
    }
    None
}

pub fn recent_files(limit: usize) -> (Vec<Entry>, usize) {
    let f = glib::user_data_dir().join("recently-used.xbel");
    let Ok(xml) = fs::read_to_string(f) else { return (vec![], 0) };
    let mut stamps: HashMap<PathBuf, String> = HashMap::new();
    let mut rest = xml.as_str();
    while let Some(i) = rest.find("<bookmark ") {
        let tag_end = rest[i..].find('>').map(|e| i + e).unwrap_or(rest.len());
        let tag = &rest[i..tag_end];
        if let Some(href) = xml_attr(tag, "href") {
            if href.starts_with("file://") {
                if let Some(p) = gio::File::for_uri(&href).path() {
                    let t = xml_attr(tag, "visited").or_else(|| xml_attr(tag, "modified")).unwrap_or_default();
                    let e = stamps.entry(p).or_default();
                    if t > *e {
                        *e = t;
                    }
                }
            }
        }
        rest = &rest[tag_end..];
    }
    let mut v: Vec<(PathBuf, String)> = stamps.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    let mut out = Vec::new();
    let mut n_today = 0;
    for (p, t) in v {
        if out.len() >= limit {
            break;
        }
        if let Some(e) = make_entry(&p, None, Some(pretty(&parent(&p)))) {
            let ts = glib::DateTime::from_iso8601(&t, None).ok().map(|d| d.to_unix()).unwrap_or(0);
            if ts > 0 && is_today(ts) {
                n_today += 1;
            }
            out.push(e);
        }
    }
    (out, n_today)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

pub fn disk_usage(p: &Path) -> Option<Disk> {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        let f = s.f_frsize as u64;
        Some(Disk {
            total: s.f_blocks as u64 * f,
            used: (s.f_blocks as u64 - s.f_bfree as u64) * f,
            free: s.f_bavail as u64 * f,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub label: String,
    /// Mount point when mounted; the block device when unmounted.
    pub path: PathBuf,
    /// The backing block device, e.g. `/dev/sda1`.
    pub source: PathBuf,
    pub free: u64,
    pub pct: f64,
    pub removable: bool,
    pub mounted: bool,
}

const FS_TYPES: &[&str] =
    &["btrfs", "ext4", "ext3", "ext2", "xfs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk", "f2fs", "zfs"];

/// Partition types that are firmware/recovery bookkeeping, not drives to open.
const HIDDEN_PARTTYPES: &[&str] = &[
    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", // EFI System
    "21686148-6449-6e6f-744e-656564454649", // BIOS boot
    "de94bba4-06d1-4d40-a16a-bfd50179d6ac", // Windows recovery
];

pub fn read_devices() -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    if let Ok(m) = fs::read_to_string("/proc/mounts") {
        let mut best: Vec<(String, String)> = Vec::new();
        for line in m.lines() {
            let mut it = line.split_whitespace();
            let (Some(dev), Some(mnt), Some(fs_)) = (it.next(), it.next(), it.next()) else { continue };
            let mnt = mnt.replace("\\040", " ");
            if !FS_TYPES.contains(&fs_) || ["/var/", "/snap", "/proc", "/sys"].iter().any(|p| mnt.starts_with(p)) {
                continue;
            }
            if mnt.starts_with("/run/") && !mnt.starts_with("/run/media/") {
                continue;
            }
            match best.iter_mut().find(|(d, _)| d == dev) {
                Some(b) => {
                    if mnt.len() < b.1.len() {
                        b.1 = mnt;
                    }
                }
                None => best.push((dev.to_string(), mnt)),
            }
        }
        out.extend(best.into_iter().filter_map(|(dev, mnt)| {
            let p = PathBuf::from(&mnt);
            let u = disk_usage(&p)?;
            let removable = mnt.starts_with("/run/media/");
            Some(Device {
                label: if mnt == "/" {
                    "System".into()
                } else if removable {
                    file_name(&p)
                } else {
                    mnt.clone()
                },
                pct: if u.total > 0 { u.used as f64 / u.total as f64 } else { 0.0 },
                free: u.free,
                path: p,
                source: PathBuf::from(dev),
                removable,
                mounted: true,
            })
        }));
    }
    for d in unmounted_devices() {
        if !out.iter().any(|x| x.source == d.source) {
            out.push(d);
        }
    }
    out.sort_by(|a, b| {
        let key = |d: &Device| {
            let name = if d.mounted { d.path.to_string_lossy().into_owned() } else { d.label.to_lowercase() };
            (d.path != Path::new("/"), !d.mounted, name)
        };
        key(a).cmp(&key(b))
    });
    out
}

fn unmounted_devices() -> Vec<Device> {
    let out = Command::new("lsblk")
        .args(["-J", "-b", "-o", "PATH,LABEL,FSTYPE,TYPE,SIZE,MOUNTPOINTS,RM,TRAN,PARTTYPE"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else { return vec![] };
    if !out.status.success() {
        return vec![];
    }
    parse_unmounted(&String::from_utf8_lossy(&out.stdout))
}

fn parse_unmounted(json: &str) -> Vec<Device> {
    fn walk(node: &serde_json::Value, out: &mut Vec<Device>, seen: &mut HashSet<PathBuf>) {
        let text = |k: &str| node.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let ty = text("type");
        let fstype = text("fstype");
        let path = text("path");
        let label = text("label").trim();
        let parttype = text("parttype");
        let mounted = node.get("mountpoints").and_then(|v| v.as_array()).is_some_and(|a| !a.is_empty());
        if !mounted
            && !path.is_empty()
            && ty != "loop"
            && !path.starts_with("/dev/loop")
            && FS_TYPES.contains(&fstype)
            && !HIDDEN_PARTTYPES.contains(&parttype)
        {
            let size = node.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let p = PathBuf::from(path);
            if size > 0 && seen.insert(p.clone()) {
                let usb = text("tran") == "usb" || node.get("rm").and_then(|v| v.as_bool()).unwrap_or(false);
                let name = if label.is_empty() { format!("{} Volume", hsize(size)) } else { label.to_string() };
                out.push(Device { label: name, path: p.clone(), source: p, free: 0, pct: 0.0, removable: usb, mounted: false });
            }
        }
        if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
            for c in children {
                walk(c, out, seen);
            }
        }
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return vec![] };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(devs) = v.get("blockdevices").and_then(|v| v.as_array()) {
        for d in devs {
            walk(d, &mut out, &mut seen);
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Git {
    pub branch: Option<String>,
    pub marks: HashMap<String, char>,
    pub changed: usize,
    pub new: usize,
}

pub fn git_scan(path: &Path) -> Git {
    let run = |args: &[&str]| -> Option<String> {
        let o = Command::new("git").arg("-C").arg(path).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let Some(root) = run(&["rev-parse", "--show-toplevel"]) else { return Git::default() };
    let root = PathBuf::from(root.trim());
    let Some(st) = run(&["status", "--porcelain=v1", "-b"]) else { return Git::default() };
    let rank = |c: char| match c {
        'M' => 5,
        'D' => 4,
        'A' => 3,
        'R' => 2,
        'U' => 1,
        _ => 0,
    };
    let mut g = Git::default();
    for ln in st.lines() {
        if let Some(b) = ln.strip_prefix("## ") {
            g.branch = Some(b.split("...").next().unwrap_or(b).replace("No commits yet on ", ""));
            continue;
        }
        if ln.len() < 4 {
            continue;
        }
        let (code, mut p) = (&ln[..2], &ln[3..]);
        if let Some((_, to)) = p.split_once(" -> ") {
            p = to;
        }
        let p = p.trim_matches('"').trim_end_matches('/');
        let tag = if code == "??" {
            g.new += 1;
            'U'
        } else {
            g.changed += 1;
            if code.contains('D') {
                'D'
            } else if code.contains('A') {
                'A'
            } else if code.contains('R') {
                'R'
            } else {
                'M'
            }
        };
        let full = root.join(p);
        if let Ok(rel) = full.strip_prefix(path) {
            if let Some(top) = rel.components().next() {
                let top = top.as_os_str().to_string_lossy().into_owned();
                if rank(tag) > g.marks.get(&top).map(|&c| rank(c)).unwrap_or(0) {
                    g.marks.insert(top, tag);
                }
            }
        }
    }
    g
}

pub fn guess(name: &Path) -> String {
    use gtk::glib::translate::{from_glib_full, ToGlibPtr};
    unsafe {
        let mut uncertain = 0;
        let r: Option<String> = from_glib_full::<_, Option<glib::GString>>(gio::ffi::g_content_type_guess(
            name.to_glib_none().0,
            std::ptr::null(),
            0,
            &mut uncertain,
        ))
        .map(|g| g.to_string());
        r.unwrap_or_default()
    }
}

pub fn mime_of(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".into();
    }
    let ctype = guess(path);
    gio::content_type_get_mime_type(&ctype)
        .map(|m| m.to_string())
        .unwrap_or_else(|| if ctype.is_empty() { "application/octet-stream".into() } else { ctype.to_string() })
}

pub fn type_desc(name: &str) -> String {
    let ctype = guess(Path::new(name));
    if ctype.is_empty() {
        String::new()
    } else {
        gio::content_type_get_description(&ctype).to_string()
    }
}

fn cap1(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

thread_local! {
    static TYPES: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

pub fn type_label(e: &Entry) -> String {
    if e.is_dir {
        return "Folder".into();
    }
    let key = if e.ext.is_empty() { format!("<{:?}", e.kind) } else { e.ext.clone() };
    TYPES.with(|t| {
        if let Some(s) = t.borrow().get(&key) {
            return s.clone();
        }
        let s = if !e.ext.is_empty() {
            let ctype = guess(Path::new(&format!("x.{}", e.ext)));
            let d = if !ctype.is_empty() && ctype != "application/octet-stream" {
                gio::content_type_get_description(&ctype).to_string()
            } else {
                String::new()
            };
            if d.is_empty() { format!("{} file", e.ext.to_uppercase()) } else { d }
        } else {
            match e.kind {
                Kind::Exec => "Program",
                Kind::Doc => "Document",
                Kind::Code => "Source file",
                Kind::Data => "Configuration",
                _ => "File",
            }
            .to_string()
        };
        let s = cap1(&s);
        t.borrow_mut().insert(key, s.clone());
        s
    })
}

pub fn capitalize(s: &str) -> String {
    cap1(s)
}

pub fn is_exec_dir(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_dir() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

pub fn is_special_file(m: &fs::Metadata) -> bool {
    let t = m.file_type();
    t.is_fifo() || t.is_socket() || t.is_block_device() || t.is_char_device()
}

#[cfg(test)]
mod device_tests {
    use super::*;

    #[test]
    fn unmounted_partitions_are_listed_but_recovery_is_not() {
        let json = r#"{"blockdevices":[
            {"path":"/dev/sda","type":"disk","fstype":null,"mountpoints":[],"children":[
                {"path":"/dev/sda1","label":"4 TB","fstype":"ntfs","type":"part","size":4000785964544,"mountpoints":[],"rm":false,"tran":null,"parttype":"ebd0a0a2-b9e5-4433-87c0-68b6b72699c7"}
            ]},
            {"path":"/dev/nvme0n1","type":"disk","fstype":null,"mountpoints":[],"children":[
                {"path":"/dev/nvme0n1p4","label":null,"fstype":"ntfs","type":"part","size":321169391616,"mountpoints":[],"rm":false,"tran":null,"parttype":"ebd0a0a2-b9e5-4433-87c0-68b6b72699c7"},
                {"path":"/dev/nvme0n1p5","label":null,"fstype":"ntfs","type":"part","size":935329792,"mountpoints":[],"rm":false,"tran":null,"parttype":"de94bba4-06d1-4d40-a16a-bfd50179d6ac"},
                {"path":"/dev/nvme0n1p1","label":"OMARCHY_EFI","fstype":"vfat","type":"part","size":2147483648,"mountpoints":["/boot"],"rm":false,"tran":null,"parttype":"c12a7328-f81f-11d2-ba4b-00a0c93ec93b"},
                {"path":"/dev/nvme0n1p2","label":null,"fstype":"crypto_LUKS","type":"part","size":675933061120,"mountpoints":[],"rm":false,"tran":null,"parttype":"0fc63daf-8483-4772-8e79-3d69d8477de4"}
            ]}
        ]}"#;
        let got = parse_unmounted(json);
        assert_eq!(got.len(), 2);
        let drive = got.iter().find(|d| d.source == Path::new("/dev/sda1")).unwrap();
        assert_eq!(drive.label, "4 TB");
        assert!(!drive.mounted);
        assert_eq!(drive.path, Path::new("/dev/sda1"));
        let other = got.iter().find(|d| d.source == Path::new("/dev/nvme0n1p4")).unwrap();
        assert_eq!(other.label, "299 GB Volume");
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    use std::collections::HashSet;
    use std::os::unix::ffi::OsStringExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lunar-search-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn native_name(bytes: &[u8]) -> std::ffi::OsString {
        std::ffi::OsString::from_vec(bytes.to_vec())
    }

    #[test]
    fn fd_output_preserves_raw_filename_bytes() {
        let input = b"/tmp/needle\nfile\x00/tmp/needle\xff\x00/tmp/needle-dir/\x00/\x00";
        let paths: Vec<_> = fd_output_paths(input).collect();
        assert_eq!(paths, vec![
            PathBuf::from("/tmp/needle\nfile"),
            PathBuf::from(native_name(b"/tmp/needle\xff")),
            PathBuf::from("/tmp/needle-dir"),
            PathBuf::from("/"),
        ]);
        assert_eq!(paths[2].as_os_str().as_bytes(), b"/tmp/needle-dir");
    }

    fn assert_exact_search_paths(fd: Option<&Path>) {
        let t = TestDir::new();
        let invalid = t.0.join(native_name(b"needle-\xff"));
        // This valid UTF-8 name has the same lossy display text as the invalid name,
        // but is a different file. Search must not produce the valid path twice.
        let replacement = t.0.join("needle-\u{fffd}");
        let newline = t.0.join("needle\nline");
        let prefix = t.0.join("needle");
        let carriage_return = t.0.join("needle\r");
        let folder = t.0.join("needle-dir");
        for p in [&invalid, &replacement, &newline, &prefix, &carriage_return] {
            fs::write(p, b"sentinel").unwrap();
        }
        fs::create_dir(&folder).unwrap();

        let entries = find_files_with_fd(&t.0, "needle", false, 100, fd);
        let actual: HashSet<_> = entries.iter().map(|e| e.path.clone()).collect();
        let expected = HashSet::from([invalid, replacement, newline, prefix, carriage_return, folder]);
        assert_eq!(entries.len(), expected.len(), "missing or duplicated search entries");
        assert_eq!(actual, expected);
        assert!(entries.iter().all(|entry| {
            entry.is_dir || fs::read(&entry.path).unwrap() == b"sentinel"
        }));
    }

    #[test]
    fn fallback_search_keeps_native_file_identity() {
        assert_exact_search_paths(None);
    }

    #[test]
    fn fd_search_keeps_native_file_identity() {
        // Debian calls the executable fdfind. Test it too when available.
        let fd = which("fd").or_else(|| which("fdfind"));
        if let Some(fd) = fd {
            assert_exact_search_paths(Some(&fd));
        }
    }
}
