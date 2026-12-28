
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::model::{self, file_name, parent};

#[derive(Clone, Debug)]
pub struct Cfg {
    pub glass: f64,
    pub hidden: bool,
    pub link: bool,
    pub details: bool,
    pub terminal: bool,
    pub views: Vec<(String, String)>,
    pub collapsed: Vec<String>,
    /// Programs (executable names) whose file dialogs Lunar answers; the rest get the GTK dialog.
    pub picker_apps: Vec<String>,
    /// Where the last pick happened.
    pub pick_dir: Option<String>,
}

pub const PICKER_APPS: [&str; 6] = ["brave", "chrome", "chromium", "code", "antigravity", "antigravity-ide"];

impl Default for Cfg {
    fn default() -> Self {
        Cfg {
            glass: 0.24,
            hidden: false,
            link: true,
            details: true,
            terminal: false,
            views: vec![],
            collapsed: vec![],
            picker_apps: PICKER_APPS.iter().map(|s| s.to_string()).collect(),
            pick_dir: None,
        }
    }
}

thread_local! {
    static CFG: RefCell<Cfg> = RefCell::new(load_cfg());
}

fn cfg_path() -> PathBuf {
    glib::user_config_dir().join("lunar.json")
}

fn load_cfg() -> Cfg {
    let mut c = Cfg::default();
    let Ok(s) = fs::read_to_string(cfg_path()) else { return c };
    let Ok(serde_json::Value::Object(d)) = serde_json::from_str::<serde_json::Value>(&s) else { return c };
    if let Some(v) = d.get("glass").and_then(|v| v.as_f64()) {
        c.glass = v;
    }
    for (k, slot) in [("hidden", &mut c.hidden), ("link", &mut c.link), ("details", &mut c.details), ("terminal", &mut c.terminal)] {
        if let Some(v) = d.get(k).and_then(|v| v.as_bool()) {
            *slot = v;
        }
    }
    if let Some(serde_json::Value::Object(v)) = d.get("views") {
        c.views = v.iter().filter_map(|(k, m)| m.as_str().map(|m| (k.clone(), m.to_string()))).collect();
    }
    if let Some(serde_json::Value::Array(v)) = d.get("collapsed") {
        c.collapsed = v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
    }
    if let Some(serde_json::Value::Array(v)) = d.get("picker_apps") {
        c.picker_apps = v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
    }
    c.pick_dir = d.get("pick_dir").and_then(|v| v.as_str()).map(str::to_string);
    c
}

pub fn cfg() -> Cfg {
    CFG.with(|c| c.borrow().clone())
}

pub fn cfg_get<R>(f: impl FnOnce(&Cfg) -> R) -> R {
    CFG.with(|c| f(&c.borrow()))
}

pub fn cfg_set(f: impl FnOnce(&mut Cfg)) {
    CFG.with(|c| f(&mut c.borrow_mut()));
    let c = cfg();
    let mut views = serde_json::Map::new();
    for (k, v) in &c.views {
        views.insert(k.clone(), v.clone().into());
    }
    let mut d = serde_json::Map::new();
    d.insert("glass".into(), c.glass.into());
    d.insert("hidden".into(), c.hidden.into());
    d.insert("link".into(), c.link.into());
    d.insert("details".into(), c.details.into());
    d.insert("terminal".into(), c.terminal.into());
    d.insert("views".into(), views.into());
    d.insert("collapsed".into(), c.collapsed.clone().into());
    d.insert("picker_apps".into(), c.picker_apps.clone().into());
    if let Some(p) = &c.pick_dir {
        d.insert("pick_dir".into(), p.clone().into());
    }
    if std::env::var_os("LUNAR_SNAPSHOT").is_some_and(|v| !v.is_empty()) {
        return;
    }
    if let Ok(s) = serde_json::to_string_pretty(&serde_json::Value::Object(d)) {
        let (path, tmp) = (cfg_path(), cfg_path().with_extension("json.tmp"));
        if fs::write(&tmp, s).is_ok() && fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

pub fn quote(p: &str) -> String {
    glib::shell_quote(p).to_string_lossy().into_owned()
}

pub fn quote_path(p: &Path) -> String {
    quote(&p.to_string_lossy())
}

/// Build an argv-style desktop Exec command for the embedded shell. Field codes
/// are expanded before shell quoting, and substituted values are never scanned
/// again. Return None when GIO should handle the launch instead (for example
/// %f with several files, unsupported field codes or non-text PTY input).
pub fn terminal_command(cmd: &std::ffi::OsStr, paths: &[PathBuf]) -> Option<String> {
    let args = glib::shell_parse_argv(cmd).ok()?;
    let mut expanded = Vec::new();
    let mut has_files = false;
    for (i, arg) in args.iter().enumerate() {
        let arg = arg.to_str()?;
        match arg {
            "%f" | "%F" | "%u" | "%U" if i > 0 => {
                if has_files || (matches!(arg, "%f" | "%u") && paths.len() > 1) {
                    return None;
                }
                has_files = true;
                for p in paths {
                    expanded.push(if matches!(arg, "%u" | "%U") {
                        model::uri(p)
                    } else {
                        p.to_str()?.to_string()
                    });
                }
            }
            // Deprecated field codes must be removed rather than passed on.
            "%d" | "%D" | "%n" | "%N" | "%v" | "%m" if i > 0 => {}
            _ => {
                // Only %% is defined inside a literal argument. Let GIO deal
                // with other field codes (icon, desktop filename, display name,
                // and unusual or invalid Exec templates).
                let mut literal = String::new();
                let mut chars = arg.chars();
                while let Some(c) = chars.next() {
                    if c == '%' && chars.next() != Some('%') {
                        return None;
                    }
                    literal.push(c);
                }
                expanded.push(literal);
            }
        }
    }
    if expanded.first().is_none_or(String::is_empty) {
        return None;
    }
    if !has_files {
        // Keep Lunar's existing behavior for editors without a file field.
        for p in paths {
            expanded.push(p.to_str()?.to_string());
        }
    }
    // Control characters can become line-editor actions when fed into a PTY.
    if expanded.iter().any(|a| a.chars().any(char::is_control)) {
        return None;
    }
    Some(expanded.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "))
}

pub fn spawn(argv: &[String], cwd: Option<&Path>) -> std::io::Result<()> {
    let (exe, rest) = argv.split_first().ok_or_else(|| std::io::Error::other("nothing to run"))?;
    let mut c = Command::new(exe);
    c.args(rest).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    use std::os::unix::process::CommandExt;
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut ch = c.spawn()?;
    std::thread::spawn(move || {
        let _ = ch.wait();
    });
    Ok(())
}

const WEB_TYPES: &[&str] = &["text/html", "application/xhtml+xml", "application/x-mswinurl", "text/x-uri"];
const OFFICE_HINTS: &[&str] = &["officedocument", "opendocument", "msword", "ms-excel", "ms-powerpoint", "rtf", "text/csv", "spreadsheet"];

thread_local! {
    static EXPLICIT: RefCell<(Vec<Option<SystemTime>>, HashMap<String, Vec<String>>)> = RefCell::new((vec![], HashMap::new()));
}

fn explicit_defaults(mime: &str) -> Vec<String> {
    let cfgd = glib::user_config_dir();
    let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':').next().unwrap_or("").to_lowercase();
    let mut files = vec![];
    if !desk.is_empty() {
        files.push(cfgd.join(format!("{desk}-mimeapps.list")));
    }
    files.push(cfgd.join("mimeapps.list"));
    files.push(glib::user_data_dir().join("applications").join("mimeapps.list"));
    let stamp: Vec<Option<SystemTime>> = files.iter().map(|f| fs::metadata(f).and_then(|m| m.modified()).ok()).collect();
    EXPLICIT.with(|e| {
        let mut e = e.borrow_mut();
        if e.0 != stamp {
            let mut out: HashMap<String, Vec<String>> = HashMap::new();
            for f in files.iter().rev() {
                let Ok(s) = fs::read_to_string(f) else { continue };
                let mut section = "";
                for ln in s.lines() {
                    let ln = ln.trim();
                    if ln.starts_with('[') {
                        section = ln;
                    } else if section == "[Default Applications]" {
                        if let Some((k, v)) = ln.split_once('=') {
                            out.insert(k.trim().to_string(), v.split(';').filter(|a| !a.is_empty()).map(str::to_string).collect());
                        }
                    }
                }
            }
            *e = (stamp, out);
        }
        e.1.get(mime).cloned().unwrap_or_default()
    })
}

pub fn app_meta(app: &gio::AppInfo) -> (String, bool) {
    match app.downcast_ref::<gio::DesktopAppInfo>() {
        Some(d) => (d.categories().map(|s| s.to_string()).unwrap_or_default(), d.boolean("Terminal")),
        None => (String::new(), false),
    }
}

pub fn ranked_apps(mime: &str) -> Vec<gio::AppInfo> {
    let mut seen = std::collections::HashSet::new();
    let mut apps: Vec<gio::AppInfo> = vec![];
    let all = gio::AppInfo::default_for_type(mime, false)
        .into_iter()
        .chain(gio::AppInfo::recommended_for_type(mime))
        .chain(gio::AppInfo::all_for_type(mime));
    for a in all {
        let id = a.id().map(|s| s.to_string()).unwrap_or_default();
        if seen.insert(id) {
            apps.push(a);
        }
    }
    let explicit = explicit_defaults(mime);
    let textish = gio::content_type_is_a(mime, "text/plain");
    let office = OFFICE_HINTS.iter().any(|h| mime.contains(h));
    let mut scored: Vec<(f64, gio::AppInfo)> = apps
        .into_iter()
        .enumerate()
        .map(|(i, a)| {
            let (cats, term) = app_meta(&a);
            let aid = a.id().map(|s| s.to_string()).unwrap_or_default();
            let mut s = -(i as f64) * 0.01;
            if cats.contains("WebBrowser") && !WEB_TYPES.contains(&mime) {
                s -= 100.0;
            }
            if explicit.contains(&aid) {
                s += 50.0;
            }
            if textish && cats.contains("TextEditor") {
                s += 6.0;
            }
            if aid.starts_with("libreoffice") {
                s += if office { 4.0 } else { -8.0 };
            }
            if cats.contains("Viewer") {
                s += 3.0;
            }
            if term {
                s -= 3.0;
            }
            (s, a)
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().map(|(_, a)| a).collect()
}

pub fn best_app_id(mime: &str) -> Option<String> {
    ranked_apps(mime).first().and_then(|a| a.id()).map(|s| s.to_string())
}

#[derive(Clone, Debug)]
pub struct Action {
    pub name: String,
    pub icon: String,
    pub command: String,
    pub patterns: Vec<String>,
    pub types: Vec<&'static str>,
    pub case: bool,
    pub range: (usize, usize),
    pub submenu: String,
}

const UCA_TYPES: &[&str] = &["directories", "audio-files", "image-files", "text-files", "video-files", "other-files"];

fn uca_path() -> PathBuf {
    glib::user_config_dir().join("lunar").join("actions.xml")
}

pub fn import_legacy_actions() {
    let legacy = glib::user_config_dir().join("Thunar").join("uca.xml");
    let p = uca_path();
    if p.exists() || !legacy.exists() {
        return;
    }
    let _ = fs::create_dir_all(parent(&p));
    let _ = fs::copy(legacy, p);
}

thread_local! {
    static UCA: RefCell<(Option<SystemTime>, Vec<Action>)> = RefCell::new((None, vec![]));
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn tag_text(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let mut from = 0;
    while let Some(i) = block[from..].find(&open) {
        let i = from + i;
        let after = &block[i + open.len()..];
        let c = after.chars().next()?;
        if c == '>' {
            let body = &after[1..];
            let end = body.find(&format!("</{tag}>"))?;
            return Some(unescape(body[..end].trim()));
        }
        if c == '/' || c.is_whitespace() {
            let close = after.find('>')?;
            if after[..close].trim_end().ends_with('/') {
                return Some(String::new());
            }
            let body = &after[close + 1..];
            let end = body.find(&format!("</{tag}>"))?;
            return Some(unescape(body[..end].trim()));
        }
        from = i + open.len();
    }
    None
}

pub fn uca_actions() -> Vec<Action> {
    let p = uca_path();
    let Ok(m) = fs::metadata(&p).and_then(|m| m.modified()) else { return vec![] };
    UCA.with(|u| {
        let mut u = u.borrow_mut();
        if u.0 == Some(m) {
            return u.1.clone();
        }
        let Ok(xml) = fs::read_to_string(&p) else { return vec![] };
        let mut acts = vec![];
        for block in xml.split("<action>").skip(1) {
            let block = block.split("</action>").next().unwrap_or("");
            let rng = tag_text(block, "range").unwrap_or_default();
            let (mut lo, mut hi) = (1usize, usize::MAX);
            if !rng.is_empty() {
                let parts: Vec<&str> = rng.split('-').collect();
                let num = |s: &str, d: usize| if s.is_empty() || s == "*" { Some(d) } else { s.parse().ok() };
                match (num(parts[0], 1), parts.get(1).map(|p| num(p, usize::MAX))) {
                    (Some(a), Some(Some(b))) => (lo, hi) = (a, b),
                    (Some(a), None) => (lo, hi) = (a, a),
                    _ => {}
                }
            }
            acts.push(Action {
                name: tag_text(block, "name").filter(|s| !s.is_empty()).unwrap_or_else(|| "Action".into()),
                icon: tag_text(block, "icon").unwrap_or_default(),
                command: tag_text(block, "command").unwrap_or_default(),
                patterns: tag_text(block, "patterns")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "*".into())
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                types: UCA_TYPES.iter().copied().filter(|t| tag_text(block, t).is_some()).collect(),
                case: tag_text(block, "match-case").is_some(),
                range: (lo, hi),
                submenu: tag_text(block, "submenu").unwrap_or_default(),
            });
        }
        *u = (Some(m), acts.clone());
        acts
    })
}

fn uca_type(path: &Path, is_dir: bool) -> &'static str {
    if is_dir {
        return "directories";
    }
    let m = model::mime_of(path, false);
    if m.starts_with("audio/") {
        "audio-files"
    } else if m.starts_with("image/") {
        "image-files"
    } else if m.starts_with("video/") {
        "video-files"
    } else if gio::content_type_is_a(&m, "text/plain") {
        "text-files"
    } else {
        "other-files"
    }
}

pub fn fnmatch(name: &str, pat: &str) -> bool {
    fn go(n: &[char], p: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|i| go(&n[i..], &p[1..])),
            Some('?') => !n.is_empty() && go(&n[1..], &p[1..]),
            Some('[') => {
                let Some(end) = p.iter().skip(2).position(|&c| c == ']').map(|i| i + 2) else {
                    return n.first() == Some(&'[') && go(&n[1..], &p[1..]);
                };
                let Some(&c) = n.first() else { return false };
                let mut set = &p[1..end];
                let neg = matches!(set.first(), Some('!') | Some('^'));
                if neg {
                    set = &set[1..];
                }
                let mut hit = false;
                let mut i = 0;
                while i < set.len() {
                    if i + 2 < set.len() && set[i + 1] == '-' {
                        hit |= set[i] <= c && c <= set[i + 2];
                        i += 3;
                    } else {
                        hit |= set[i] == c;
                        i += 1;
                    }
                }
                hit != neg && go(&n[1..], &p[end + 1..])
            }
            Some(&c) => n.first() == Some(&c) && go(&n[1..], &p[1..]),
        }
    }
    go(&name.chars().collect::<Vec<_>>(), &pat.chars().collect::<Vec<_>>())
}

pub fn uca_match(files: &[(PathBuf, bool)]) -> Vec<Action> {
    let n = files.len();
    uca_actions()
        .into_iter()
        .filter(|a| {
            !files.is_empty()
                && a.range.0 <= n
                && n <= a.range.1
                && files.iter().all(|(p, d)| {
                    a.types.contains(&uca_type(p, *d)) && {
                        let name = file_name(p);
                        if a.case {
                            a.patterns.iter().any(|pt| fnmatch(&name, pt))
                        } else {
                            let ln = name.to_lowercase();
                            a.patterns.iter().any(|pt| fnmatch(&ln, &pt.to_lowercase()))
                        }
                    }
                })
        })
        .collect()
}

pub fn uca_expand(cmd: &str, paths: &[PathBuf]) -> String {
    let q = |p: &Path| quote_path(p);
    let all = |f: &dyn Fn(&Path) -> String| paths.iter().map(|p| f(p)).collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut it = cmd.chars().peekable();
    while let Some(c) = it.next() {
        if c == '%' {
            if let Some(&n) = it.peek() {
                it.next();
                let first = paths.first();
                out.push_str(&match n {
                    'f' => first.map(|p| q(p)).unwrap_or_default(),
                    'F' => all(&|p| q(p)),
                    'u' => first.map(|p| quote(&model::uri(p))).unwrap_or_default(),
                    'U' => all(&|p| quote(&model::uri(p))),
                    'd' => first.map(|p| q(&parent(p))).unwrap_or_default(),
                    'D' => all(&|p| q(&parent(p))),
                    'n' => first.map(|p| quote(&file_name(p))).unwrap_or_default(),
                    'N' => all(&|p| quote(&file_name(p))),
                    '%' => "%".into(),
                    _ => String::new(),
                });
                continue;
            }
        }
        out.push(c);
    }
    out
}

pub fn sendto_apps() -> Vec<gio::DesktopAppInfo> {
    let dir = glib::user_data_dir().join("lunar").join("sendto");
    let Ok(rd) = fs::read_dir(&dir) else { return vec![] };
    let mut names: Vec<PathBuf> = rd.flatten().map(|d| d.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")).collect();
    names.sort();
    names.into_iter().filter_map(|p| gio::DesktopAppInfo::from_filename(p)).filter(|a| !a.is_hidden()).collect()
}

#[derive(Clone)]
pub struct Cloud {
    pub name: String,
    pub app: gio::AppInfo,
    pub wmclass: Option<String>,
}

pub fn cloud_apps() -> Vec<Cloud> {
    let rx = regex::Regex::new(r"(?i)google drive|whatsapp|nextcloud|dropbox|onedrive|\bmega\b|proton drive|icloud").unwrap();
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Cloud> = gio::AppInfo::all()
        .into_iter()
        .filter_map(|a| {
            let n = a.display_name().to_string();
            if !rx.is_match(&n) || !a.should_show() || !seen.insert(n.clone()) {
                return None;
            }
            let wmclass = a.downcast_ref::<gio::DesktopAppInfo>().and_then(|d| d.startup_wm_class()).map(|s| s.to_string());
            Some(Cloud { name: n, app: a, wmclass })
        })
        .collect();
    out.sort_by_key(|c| c.name.to_lowercase());
    out
}

#[derive(Clone, PartialEq)]
pub struct NetMount {
    pub name: String,
    pub path: PathBuf,
}

pub fn network_mounts() -> Vec<NetMount> {
    gio::VolumeMonitor::get()
        .mounts()
        .into_iter()
        .filter_map(|m| {
            let root = m.root();
            let scheme = root.uri_scheme().map(|s| s.to_string()).unwrap_or_default();
            if scheme.is_empty() || scheme == "file" {
                return None;
            }
            Some(NetMount { name: m.name().to_string(), path: root.path()? })
        })
        .collect()
}

pub fn hypr_clients() -> Vec<serde_json::Value> {
    Command::new("hyprctl")
        .args(["clients", "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

pub fn window_classes() -> std::collections::HashSet<String> {
    let mut s = std::collections::HashSet::new();
    for c in hypr_clients() {
        for k in ["class", "initialClass"] {
            if let Some(v) = c.get(k).and_then(|v| v.as_str()) {
                s.insert(v.to_string());
            }
        }
    }
    s
}

pub fn hypr(args: &[&str]) {
    let _ = Command::new("hyprctl").arg("dispatch").args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

pub fn own_workspace() -> Option<i64> {
    let mut mine: Vec<serde_json::Value> = hypr_clients()
        .into_iter()
        .filter(|c| c.get("class").and_then(|v| v.as_str()) == Some("lunar") && c.get("title").and_then(|v| v.as_str()) == Some("lunar"))
        .collect();
    mine.sort_by_key(|c| c.get("focusHistoryID").and_then(|v| v.as_i64()).unwrap_or(99));
    mine.first().and_then(|c| c.get("workspace")?.get("id")?.as_i64())
}

pub const BROWSERS: &[&str] = &[
    "opera-gx", "opera", "brave", "brave-browser", "google-chrome-stable", "google-chrome", "chromium",
    "microsoft-edge-stable", "vivaldi", "firefox", "zen", "zen-browser",
];

pub fn cloud_command(app: &gio::AppInfo) -> Option<Vec<String>> {
    let cmd = app.commandline()?;
    let argv = glib::shell_parse_argv(cmd.as_os_str()).ok()?;
    let mut argv: Vec<String> = argv
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .filter(|a| !(a.len() == 2 && a.starts_with('%') && a.chars().nth(1).is_some_and(|c| c.is_ascii_alphabetic())))
        .collect();
    if argv.is_empty() {
        return None;
    }
    let exe = file_name(Path::new(&argv[0]));
    if BROWSERS.contains(&exe.as_str()) && !argv.iter().any(|a| a.starts_with("--app") || a.starts_with("--new-window") || a.starts_with("--new-tab")) {
        argv.insert(1, "--new-window".into());
    }
    Some(argv)
}

pub fn bookmarks_file() -> PathBuf {
    glib::user_config_dir().join("gtk-3.0").join("bookmarks")
}

pub fn read_bookmarks() -> Vec<(String, PathBuf)> {
    let Ok(s) = fs::read_to_string(bookmarks_file()) else { return vec![] };
    s.lines()
        .filter(|l| l.starts_with("file://"))
        .filter_map(|l| {
            let (u, name) = l.split_once(' ').unwrap_or((l, ""));
            let p = gio::File::for_uri(u).path()?;
            p.is_dir().then(|| (if name.is_empty() { file_name(&p) } else { name.to_string() }, p))
        })
        .collect()
}

pub fn start_for(arg: &str) -> (PathBuf, Option<String>) {
    if arg.is_empty() {
        return (model::home(), None);
    }
    let p = if arg.starts_with("file://") {
        match gio::File::for_uri(arg).path() {
            Some(p) => p,
            None => return (model::home(), None),
        }
    } else if let Some(rest) = arg.strip_prefix('~') {
        PathBuf::from(format!("{}{}", model::home().display(), rest))
    } else {
        PathBuf::from(arg)
    };
    let p = if p.is_absolute() { p } else { std::env::current_dir().unwrap_or_default().join(p) };
    if p.is_dir() {
        (p, None)
    } else if p.exists() || fs::symlink_metadata(&p).is_ok() {
        (parent(&p), Some(file_name(&p)))
    } else {
        (model::home(), None)
    }
}

#[cfg(test)]
mod terminal_command_tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStringExt;

    fn argv(cmd: &str, paths: &[PathBuf]) -> Option<Vec<String>> {
        let line = terminal_command(OsStr::new(cmd), paths)?;
        Some(glib::shell_parse_argv(OsStr::new(&line)).ok()?.into_iter()
            .map(|a| a.into_string().unwrap()).collect())
    }

    #[test]
    fn terminal_file_expansion_preserves_percent_and_quotes() {
        let paths = vec![PathBuf::from("/tmp/100%full %F 'quoted'.txt"), PathBuf::from("/tmp/$(echo wrong); *.txt")];
        assert_eq!(
            argv("nvim -- %F", &paths).unwrap(),
            vec!["nvim", "--", paths[0].to_str().unwrap(), paths[1].to_str().unwrap()]
        );

        // Exercise a real shell, as the embedded terminal would, and check
        // that filenames are literal arguments rather than shell expressions.
        let line = terminal_command(OsStr::new("printf '%%s\\n' %F"), &paths).unwrap();
        let output = Command::new("/bin/sh").args(["-c", &line]).output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\n{}\n", paths[0].display(), paths[1].display())
        );
    }

    #[test]
    fn terminal_uri_and_literal_percent_expansion() {
        let path = PathBuf::from("/tmp/space %test.txt");
        assert_eq!(
            argv("viewer \"literal %%f\" \"$HOME\" %u", &[path]).unwrap(),
            vec!["viewer", "literal %f", "$HOME", "file:///tmp/space%20%25test.txt"]
        );
    }

    #[test]
    fn terminal_fallback_preserves_native_launch_semantics() {
        let paths = vec![PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b")];
        assert!(argv("nvim %f", &paths).is_none());
        assert!(argv("nvim %f %F", &paths).is_none());
        assert!(argv("nvim %i %F", &paths).is_none());
        assert!(argv("nvim --file=%F", &paths).is_none());
        assert!(argv("nvim %F", &[PathBuf::from("/tmp/a\nb")]).is_none());
        let invalid_utf8 = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec()));
        assert!(argv("nvim %F", &[invalid_utf8]).is_none());
        assert_eq!(
            argv("nvim", &paths).unwrap(),
            vec!["nvim", "/tmp/a", "/tmp/b"]
        );
    }

    #[test]
    fn terminal_exec_from_desktop_entry_uses_file_arguments() {
        let key = glib::KeyFile::new();
        key.set_string("Desktop Entry", "Name", "Test terminal editor");
        key.set_string("Desktop Entry", "Type", "Application");
        key.set_string("Desktop Entry", "Exec", "/bin/sh %F");
        key.set_boolean("Desktop Entry", "Terminal", true);
        let app = gio::DesktopAppInfo::from_keyfile(&key).unwrap();
        let path = PathBuf::from("/tmp/%U %c.sh");
        assert!(app_meta(app.upcast_ref()).1);
        let command = app.commandline().unwrap();
        assert_eq!(
            argv(command.to_str().unwrap(), &[path]).unwrap(),
            vec!["/bin/sh", "/tmp/%U %c.sh"]
        );
    }
}
