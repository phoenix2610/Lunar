use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use gtk::glib;
use gtk::prelude::*;

use crate::dialogs::Dialog;
use crate::fileops::io_msg;

const API_URL: &str = "https://api.github.com/repos/phoenix2610/Lunar/releases/latest";
const RESTART: u16 = 100;

static AVAILABLE: AtomicBool = AtomicBool::new(false);
static LAUNCH_CHECKED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default)]
struct Release {
    name: String,
    published: i64,
    asset_url: Option<String>,
    asset_size: u64,
    digest: Option<String>,
}

#[derive(Clone, Debug)]
enum Phase {
    Checking,
    Downloading { done: u64, total: u64 },
    Verifying,
    Ready,
    UpToDate,
    CheckFailed(String),
    UpdateFailed(String),
}

#[derive(Clone, Debug)]
struct State {
    phase: Phase,
    release: Option<Release>,
}

#[derive(Debug)]
enum UpdateError {
    Cancelled,
    Message(String),
}

fn parse_release(json: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("GitHub returned unreadable data: {e}"))?;
    if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
        return Err(msg.to_string());
    }
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let tag = text("tag_name");
    let name = {
        let n = text("name");
        if n.is_empty() { tag.clone() } else { n }
    };
    if name.is_empty() {
        return Err("GitHub returned a release without a name".into());
    }
    let published = glib::DateTime::from_iso8601(&text("published_at"), None).map(|d| d.to_unix()).unwrap_or(0);
    let assets = v.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let asset = assets
        .iter()
        .find(|a| a.get("name").and_then(|n| n.as_str()) == Some("lunar"))
        .or_else(|| {
            assets
                .iter()
                .find(|a| a.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.to_lowercase().contains("lunar")))
        })
        .ok_or_else(|| "The latest release has no `lunar` binary attached".to_string())?;
    let asset_url = asset.get("browser_download_url").and_then(|u| u.as_str()).filter(|u| !u.is_empty()).map(str::to_string);
    if asset_url.is_none() {
        return Err("The latest release has no download URL for `lunar`".into());
    }
    let asset_size = asset.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
    let digest = asset.get("digest").and_then(|d| d.as_str()).filter(|d| !d.is_empty()).map(str::to_string);
    Ok(Release { name, published, asset_url, asset_size, digest })
}

fn installed_unix(exe: &Path) -> Option<i64> {
    let modified = fs::metadata(exe).ok()?.modified().ok()?;
    let secs = modified.duration_since(UNIX_EPOCH).ok()?.as_secs();
    i64::try_from(secs).ok()
}

fn is_newer(published: i64, installed: Option<i64>) -> bool {
    match installed {
        Some(t) => published > t,
        None => true,
    }
}

fn set_available(value: bool) {
    if AVAILABLE.swap(value, Ordering::Relaxed) != value {
        glib::idle_add_once(|| {
            for w in crate::win::windows() {
                w.refresh_update_icon();
            }
        });
    }
}

pub fn available() -> bool {
    AVAILABLE.load(Ordering::Relaxed)
}

/// Check the release page once per process, off the UI thread, so opening a
/// window never waits on the network.
pub fn check_on_launch() {
    if LAUNCH_CHECKED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = thread::Builder::new().name("lunar-update-check".into()).spawn(|| {
        thread::sleep(Duration::from_millis(900));
        let cancel = AtomicBool::new(false);
        let Ok(release) = fetch_latest(&cancel) else { return };
        let Ok(exe) = std::env::current_exe() else { return };
        if is_newer(release.published, installed_unix(&exe)) {
            set_available(true);
        }
    });
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| io_msg(&e))?;
    let mut cs = glib::Checksum::new(glib::ChecksumType::Sha256).ok_or("Couldn't start SHA-256 checksum")?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| io_msg(&e))?;
        if n == 0 {
            break;
        }
        cs.update(&buf[..n]);
    }
    cs.string().ok_or_else(|| "Couldn't finish SHA-256 checksum".into())
}

fn verify_and_install(tmp: &Path, target: &Path, size: u64, digest: Option<&str>) -> Result<(), String> {
    let md = fs::metadata(tmp).map_err(|e| format!("Downloaded file is missing: {}", io_msg(&e)))?;
    if size > 0 && md.len() != size {
        return Err(format!("Downloaded {} bytes, expected {}", md.len(), size));
    }
    if let Some(d) = digest {
        let want = d.strip_prefix("sha256:").unwrap_or(d).to_ascii_lowercase();
        let got = sha256_file(tmp)?;
        if got != want {
            return Err("The downloaded file failed its SHA-256 check".into());
        }
    }
    fs::set_permissions(tmp, fs::Permissions::from_mode(0o755)).map_err(|e| io_msg(&e))?;
    if let Ok(f) = fs::File::open(tmp) {
        let _ = f.sync_all();
    }
    fs::rename(tmp, target).map_err(|e| format!("Couldn't replace {}: {}", target.display(), io_msg(&e)))?;
    Ok(())
}

fn summarize(raw: &str) -> String {
    let mut lines: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).take(2).collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut msg = lines.drain(..).collect::<Vec<_>>().join(" — ");
    if msg.chars().count() > 240 {
        msg = msg.chars().take(239).collect::<String>() + "…";
    }
    msg
}

fn stop_child(child: &mut Child) {
    let pid = child.id() as i32;
    if pid > 0 {
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
    }
    for _ in 0..12 {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(_) => break,
        }
    }
    if pid > 0 {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.wait();
}

fn reader(mut r: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < 128 * 1024 {
                        let keep = (128 * 1024 - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..keep]);
                    }
                }
            }
        }
        buf
    })
}

fn spawn_group(cmd: &mut Command) -> std::io::Result<Child> {
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
}

fn fetch_latest(cancel: &AtomicBool) -> Result<Release, UpdateError> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sSL",
        "--connect-timeout",
        "10",
        "--max-time",
        "30",
        "-H",
        "User-Agent: lunar-updater",
        "-H",
        "Accept: application/vnd.github+json",
        API_URL,
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn_group(&mut cmd).map_err(|e| UpdateError::Message(format!("Couldn't run curl: {}", io_msg(&e))))?;
    let out = child.stdout.take().map(reader);
    let err = child.stderr.take().map(reader);
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            stop_child(&mut child);
            if let Some(t) = out {
                let _ = t.join();
            }
            if let Some(t) = err {
                let _ = t.join();
            }
            return Err(UpdateError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => {
                stop_child(&mut child);
                if let Some(t) = out {
                    let _ = t.join();
                }
                if let Some(t) = err {
                    let _ = t.join();
                }
                return Err(UpdateError::Message(io_msg(&e)));
            }
        }
        thread::sleep(Duration::from_millis(40));
    };
    let out = out.and_then(|t| t.join().ok()).unwrap_or_default();
    let err = err.and_then(|t| t.join().ok()).unwrap_or_default();
    if !status.success() {
        let msg = summarize(&String::from_utf8_lossy(&err));
        return Err(UpdateError::Message(if msg.is_empty() {
            format!("curl exited with {status}")
        } else {
            msg
        }));
    }
    parse_release(&String::from_utf8_lossy(&out)).map_err(UpdateError::Message)
}

fn download_asset(
    release: &Release,
    tmp: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), UpdateError> {
    fs::File::create(tmp).map_err(|e| {
        UpdateError::Message(format!("Couldn't create the update file in {}: {}", tmp.parent().unwrap_or(Path::new(".")).display(), io_msg(&e)))
    })?;
    let url = release.asset_url.as_deref().ok_or_else(|| UpdateError::Message("Release has no download URL".into()))?;
    let mut cmd = Command::new("curl");
    cmd.args(["-fL", "-sS", "--connect-timeout", "10", "--max-time", "900", "--retry", "2", "--retry-delay", "1", "-H", "User-Agent: lunar-updater", "-o"])
        .arg(tmp)
        .arg(url);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = spawn_group(&mut cmd).map_err(|e| UpdateError::Message(format!("Couldn't run curl: {}", io_msg(&e))))?;
    let err = child.stderr.take().map(reader);
    let total = release.asset_size;
    let mut last = Instant::now() - Duration::from_millis(100);
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            stop_child(&mut child);
            if let Some(t) = err {
                let _ = t.join();
            }
            return Err(UpdateError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => {
                stop_child(&mut child);
                if let Some(t) = err {
                    let _ = t.join();
                }
                return Err(UpdateError::Message(io_msg(&e)));
            }
        }
        if last.elapsed() >= Duration::from_millis(80) {
            last = Instant::now();
            let done = fs::metadata(tmp).map(|m| m.len()).unwrap_or(0);
            let done = if total > 0 { done.min(total) } else { done };
            progress(done, total);
        }
        thread::sleep(Duration::from_millis(40));
    };
    let err = err.and_then(|t| t.join().ok()).unwrap_or_default();
    if !status.success() {
        let msg = summarize(&String::from_utf8_lossy(&err));
        return Err(UpdateError::Message(if msg.is_empty() {
            format!("curl exited with {status}")
        } else {
            msg
        }));
    }
    progress(total, total);
    Ok(())
}

fn temp_path(exe: &Path) -> Result<PathBuf, String> {
    let dir = exe.parent().ok_or_else(|| "Couldn't find Lunar's folder".to_string())?;
    Ok(dir.join(format!(".lunar-update-{}.tmp", std::process::id())))
}

fn run_update(state: Arc<Mutex<State>>, cancel: Arc<AtomicBool>) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            state.lock().unwrap().phase = Phase::UpdateFailed(format!("Couldn't locate Lunar's executable: {}", io_msg(&e)));
            return;
        }
    };
    let release = match fetch_latest(&cancel) {
        Ok(r) => r,
        Err(UpdateError::Cancelled) => return,
        Err(UpdateError::Message(m)) => {
            state.lock().unwrap().phase = Phase::CheckFailed(m);
            return;
        }
    };
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let newer = is_newer(release.published, installed_unix(&exe));
    if !newer {
        let mut s = state.lock().unwrap();
        s.release = Some(release);
        s.phase = Phase::UpToDate;
        set_available(false);
        return;
    }
    {
        let mut s = state.lock().unwrap();
        s.release = Some(release.clone());
        s.phase = Phase::Downloading { done: 0, total: release.asset_size };
    }
    let tmp = match temp_path(&exe) {
        Ok(p) => p,
        Err(m) => {
            state.lock().unwrap().phase = Phase::UpdateFailed(m);
            return;
        }
    };
    let res = download_asset(&release, &tmp, &cancel, &mut |done, total| {
        if let Ok(mut s) = state.lock() {
            s.phase = Phase::Downloading { done, total };
        }
    });
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        match e {
            UpdateError::Cancelled => return,
            UpdateError::Message(m) => state.lock().unwrap().phase = Phase::UpdateFailed(m),
        }
        return;
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&tmp);
        return;
    }
    state.lock().unwrap().phase = Phase::Verifying;
    let res = verify_and_install(&tmp, &exe, release.asset_size, release.digest.as_deref());
    let _ = fs::remove_file(&tmp);
    match res {
        Ok(()) => {
            state.lock().unwrap().phase = Phase::Ready;
            set_available(false);
        }
        Err(m) => state.lock().unwrap().phase = Phase::UpdateFailed(m),
    }
}

fn fmt_bytes(n: u64) -> String {
    glib::format_size(n).to_string()
}

fn release_date(ts: i64) -> String {
    glib::DateTime::from_unix_local(ts)
        .ok()
        .and_then(|d| d.format("%d %b %Y, %H:%M").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn label(text: &str, css: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for c in css.split_whitespace() {
        l.style_context().add_class(c);
    }
    l
}

fn wrapped(text: &str, css: &str) -> gtk::Label {
    let l = label(text, css);
    l.set_line_wrap(true);
    l.set_max_width_chars(52);
    l
}

#[allow(clippy::too_many_arguments)]
fn render_state(
    state: &State,
    heading: &gtk::Label,
    detail: &gtk::Label,
    pbar: &gtk::ProgressBar,
    status: &gtk::Label,
    primary: &gtk::Button,
    secondary: &gtk::Button,
    dialog: &gtk::Dialog,
) {
    let release_name = state.release.as_ref().map(|r| r.name.clone()).filter(|n| !n.is_empty());
    match &state.phase {
        Phase::Checking => {
            heading.set_text("Checking for updates…");
            detail.set_text("Looking up the latest release on GitHub.");
            pbar.show();
            pbar.pulse();
            status.set_text("");
            secondary.set_label("Cancel");
            secondary.set_sensitive(true);
            primary.hide();
            dialog.set_default_response(gtk::ResponseType::Close);
        }
        Phase::Downloading { done, total } => {
            heading.set_text("Update available");
            let name = release_name.unwrap_or_else(|| "New Lunar release".into());
            detail.set_text(&format!("{name}\nDownloading from GitHub…"));
            pbar.show();
            if *total > 0 {
                let frac = (*done as f64 / *total as f64).clamp(0.0, 1.0);
                pbar.set_fraction(frac);
                status.set_text(&format!("{} of {}  ·  {}%", fmt_bytes(*done), fmt_bytes(*total), (frac * 100.0).round()));
            } else {
                pbar.pulse();
                status.set_text(&format!("{} downloaded", fmt_bytes(*done)));
            }
            secondary.set_label("Cancel");
            secondary.set_sensitive(true);
            primary.hide();
            dialog.set_default_response(gtk::ResponseType::Close);
        }
        Phase::Verifying => {
            heading.set_text("Installing update…");
            let name = release_name.unwrap_or_else(|| "New Lunar release".into());
            detail.set_text(&format!("{name}\nChecking the download and replacing Lunar…"));
            pbar.show();
            pbar.set_fraction(1.0);
            status.set_text("Verifying SHA-256…");
            secondary.set_label("Cancel");
            secondary.set_sensitive(false);
            primary.hide();
            dialog.set_default_response(gtk::ResponseType::Close);
        }
        Phase::Ready => {
            heading.set_text("Update installed");
            let name = release_name.unwrap_or_else(|| "The new release".into());
            detail.set_text(&format!("{name} is ready.\nRestart Lunar to use it."));
            pbar.show();
            pbar.set_fraction(1.0);
            status.set_text("Installed successfully.");
            secondary.set_label("Later");
            secondary.set_sensitive(true);
            secondary.show();
            primary.show();
            dialog.set_default_response(gtk::ResponseType::Other(RESTART));
        }
        Phase::UpToDate => {
            heading.set_text("You're up to date");
            let extra = match &state.release {
                Some(r) => format!("Latest release: {}\nPublished {}.", r.name, release_date(r.published)),
                None => "There is no newer release on GitHub.".into(),
            };
            detail.set_text(&extra);
            pbar.hide();
            status.set_text("");
            secondary.set_label("Close");
            secondary.set_sensitive(true);
            secondary.show();
            primary.hide();
            dialog.set_default_response(gtk::ResponseType::Close);
        }
        Phase::CheckFailed(msg) => {
            heading.set_text("Couldn't check for updates");
            detail.set_text(msg);
            pbar.hide();
            status.set_text("Check your connection and try again.");
            secondary.set_label("Close");
            secondary.set_sensitive(true);
            secondary.show();
            primary.hide();
            dialog.set_default_response(gtk::ResponseType::Close);
        }
        Phase::UpdateFailed(msg) => {
            heading.set_text("Update failed");
            detail.set_text(msg);
            pbar.hide();
            status.set_text("Lunar was not changed.");
            secondary.set_label("Close");
            secondary.set_sensitive(true);
            secondary.show();
            primary.hide();
            dialog.set_default_response(gtk::ResponseType::Close);
        }
    }
}

pub fn check_for_updates(parent: Option<&gtk::Window>) -> bool {
    let dlg = Dialog::new(parent, "Updates", 460, true);
    let heading = label("Checking for updates…", "big");
    let detail = wrapped("Looking up the latest release on GitHub.", "dim");
    let pbar = gtk::ProgressBar::new();
    pbar.set_show_text(false);
    pbar.set_hexpand(true);
    pbar.set_margin_top(4);
    pbar.set_margin_bottom(4);
    let status = label("", "dim");
    dlg.body.pack_start(&heading, false, false, 0);
    dlg.body.pack_start(&detail, false, false, 0);
    dlg.body.pack_start(&pbar, false, false, 0);
    dlg.body.pack_start(&status, false, false, 0);

    let secondary = gtk::Button::with_label("Cancel");
    let primary = gtk::Button::with_label("Restart Now");
    secondary.set_can_default(true);
    primary.set_can_default(true);
    primary.style_context().add_class("suggested-action");
    dlg.d.add_action_widget(&secondary, gtk::ResponseType::Close);
    dlg.d.add_action_widget(&primary, gtk::ResponseType::Other(RESTART));
    dlg.d.set_default_response(gtk::ResponseType::Close);

    let state = Arc::new(Mutex::new(State { phase: Phase::Checking, release: None }));
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_state = state.clone();
    let worker_cancel = cancel.clone();
    let worker = match thread::Builder::new()
        .name("lunar-update".into())
        .spawn(move || run_update(worker_state, worker_cancel))
    {
        Ok(h) => Some(h),
        Err(e) => {
            state.lock().unwrap().phase = Phase::CheckFailed(format!("Couldn't start update check: {e}"));
            None
        }
    };

    let timer_state = state.clone();
    let (heading2, detail2, pbar2, status2, primary2, secondary2, dialog2) = (
        heading.clone(),
        detail.clone(),
        pbar.clone(),
        status.clone(),
        primary.clone(),
        secondary.clone(),
        dlg.d.clone(),
    );
    let source = glib::timeout_add_local(Duration::from_millis(80), move || {
        let st = timer_state.lock().unwrap().clone();
        render_state(&st, &heading2, &detail2, &pbar2, &status2, &primary2, &secondary2, &dialog2);
        glib::ControlFlow::Continue
    });
    dlg.d.show_all();
    primary.hide();
    let response = dlg.d.run();
    cancel.store(true, Ordering::Relaxed);
    source.remove();
    if let Some(h) = worker {
        let _ = h.join();
    }
    unsafe { dlg.d.destroy() };
    response == gtk::ResponseType::Other(RESTART)
}

pub fn restart(folder: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't locate Lunar's executable: {}", io_msg(&e)))?;
    let pid = std::process::id();
    let cmdline = format!(
        "while kill -0 {pid} 2>/dev/null; do sleep 0.1; done; sleep 0.2; exec {} {}",
        crate::sys::quote_path(&exe),
        crate::sys::quote_path(folder)
    );
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(cmdline)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    spawn_group(&mut cmd).map(|_| ()).map_err(|e| format!("Couldn't restart Lunar: {}", io_msg(&e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let d = std::env::temp_dir().join(format!(
                "lunar-update-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_latest_release() {
        let json = r#"{
            "tag_name":"build-123",
            "name":"Lunar build 123",
            "published_at":"2026-12-25T06:12:01Z",
            "assets":[
                {"name":"notes.txt","browser_download_url":"https://example.test/notes.txt","size":5},
                {"name":"lunar","browser_download_url":"https://example.test/lunar","size":4357328,"digest":"sha256:abc"}
            ]
        }"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.name, "Lunar build 123");
        assert_eq!(r.published, 1798179121);
        assert_eq!(r.asset_url.as_deref(), Some("https://example.test/lunar"));
        assert_eq!(r.asset_size, 4357328);
        assert_eq!(r.digest.as_deref(), Some("sha256:abc"));
    }

    #[test]
    fn rejects_release_without_binary() {
        let err = parse_release(r#"{"tag_name":"x","name":"x","assets":[],"message":"rate limit"}"#).unwrap_err();
        assert_eq!(err, "rate limit");
        let err = parse_release(r#"{"tag_name":"x","name":"x","assets":[]}"#).unwrap_err();
        assert!(err.contains("no `lunar` binary"), "{err}");
    }

    #[test]
    fn compares_release_time_with_installed_time() {
        assert!(is_newer(200, Some(100)));
        assert!(!is_newer(100, Some(100)));
        assert!(!is_newer(100, Some(200)));
        assert!(is_newer(100, None));
    }

    #[test]
    fn hashes_and_installs_verified_file() {
        let t = Tmp::new();
        let src = t.0.join("download");
        fs::write(&src, b"hello world!").unwrap();
        let sha = sha256_file(&src).unwrap();
        assert_eq!(sha, "7509e5bda0c762d2bac7f90d758b5b2263fa01ccbc542ab5e3df163be08e6ca9");
        let target = t.0.join("lunar");
        fs::write(&target, b"old").unwrap();
        verify_and_install(&src, &target, 12, Some("sha256:7509e5bda0c762d2bac7f90d758b5b2263fa01ccbc542ab5e3df163be08e6ca9")).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"hello world!");
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
    }

    #[test]
    fn rejects_bad_digest_or_size() {
        let t = Tmp::new();
        let src = t.0.join("download");
        fs::write(&src, b"hello world!").unwrap();
        let target = t.0.join("lunar");
        fs::write(&target, b"old").unwrap();
        assert!(verify_and_install(&src, &target, 12, Some("sha256:deadbeef")).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(verify_and_install(&src, &target, 13, None).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }
}
