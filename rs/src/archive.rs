use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::gio::prelude::CancellableExt;

use crate::fileops::io_msg;
use crate::model::{self, file_name, Kind};

const EXTRA_ARCHIVE_EXTS: &[&str] = &["tbz", "tbz2", "txz", "tzst", "tlz", "lz", "lzma", "zipx", "cab", "arj", "cpio"];

pub fn is_archive_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let ext = low.rfind('.').filter(|i| *i > 0).map(|i| &low[i + 1..]).unwrap_or("");
    matches!(model::ext_kind(ext), Some(Kind::Arch)) || EXTRA_ARCHIVE_EXTS.contains(&ext)
}

pub fn is_archive(path: &Path) -> bool {
    !path.is_dir() && is_archive_name(&file_name(path))
}

pub fn folder_name(archive: &Path) -> String {
    let name = file_name(archive);
    let (stem, _) = crate::fileops::split_ext(&name);
    if stem.is_empty() || stem == "." || stem == ".." {
        "extracted".into()
    } else {
        stem
    }
}

/// The folder a new extraction should go into, without creating it yet.
/// `taken` reserves folders picked earlier in the same batch.
pub fn unique_folder(archive: &Path, taken: &mut HashSet<PathBuf>) -> PathBuf {
    let parent = archive.parent().unwrap_or_else(|| Path::new("."));
    let base = folder_name(archive);
    let mut n = 1;
    loop {
        let name = if n == 1 { base.clone() } else { format!("{base} ({n})") };
        let p = parent.join(name);
        if !taken.contains(&p) && fs::symlink_metadata(&p).is_err() {
            taken.insert(p.clone());
            return p;
        }
        n += 1;
    }
}

#[derive(Clone, Copy)]
enum Tool {
    Unzip,
    Bsdtar,
    Tar,
    SevenZip,
}

fn zip_like(name: &str) -> bool {
    [".zip", ".jar", ".whl", ".zipx"].iter().any(|s| name.ends_with(s))
}

fn tar_like(name: &str) -> bool {
    [
        ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz", ".tbz2", ".tar.zst", ".tzst", ".tar.lz", ".tlz",
        ".tar.lzma",
    ]
    .iter()
    .any(|s| name.ends_with(s))
}

fn candidates(name: &str) -> Vec<(&'static str, Tool)> {
    let low = name.to_ascii_lowercase();
    if zip_like(&low) {
        vec![("unzip", Tool::Unzip), ("bsdtar", Tool::Bsdtar), ("7z", Tool::SevenZip), ("7zz", Tool::SevenZip)]
    } else if tar_like(&low) {
        vec![("bsdtar", Tool::Bsdtar), ("tar", Tool::Tar), ("7z", Tool::SevenZip), ("7zz", Tool::SevenZip)]
    } else {
        vec![("7z", Tool::SevenZip), ("7zz", Tool::SevenZip), ("bsdtar", Tool::Bsdtar)]
    }
}

fn args_for(tool: Tool, src: &Path, dest: &Path) -> Vec<OsString> {
    match tool {
        Tool::Unzip => vec!["-o".into(), "-q".into(), src.into(), "-d".into(), dest.into()],
        Tool::Bsdtar | Tool::Tar => vec!["-xf".into(), src.into(), "-C".into(), dest.into()],
        Tool::SevenZip => {
            let mut out = OsString::from("-o");
            out.push(dest.as_os_str());
            vec!["x".into(), "-y".into(), "-bd".into(), "-bso0".into(), out, src.into()]
        }
    }
}

fn summarize(raw: &str) -> String {
    let mut lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("7-Zip ") && !l.starts_with("p7zip"))
        .take(2)
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut msg = lines.drain(..).collect::<Vec<_>>().join(" — ");
    if msg.chars().count() > 240 {
        msg = msg.chars().take(239).collect::<String>() + "…";
    }
    msg
}

/// Bytes written by the child so far, used to turn a streaming extractor into
/// a smooth percentage even while it is inside a multi-gigabyte file.
fn proc_written(pid: u32) -> Option<u64> {
    let s = fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    s.lines().find_map(|l| l.strip_prefix("wchar:")?.trim().parse().ok())
}

fn unzip_total(src: &Path) -> Option<u64> {
    let out = Command::new("unzip")
        .args(["-Z", "-t"])
        .arg(src)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let toks: Vec<&str> = s.split_whitespace().collect();
    for i in 1..toks.len() {
        if toks[i].trim_end_matches(',') == "bytes"
            && toks.get(i + 1).is_some_and(|t| t.trim_end_matches(',') == "uncompressed")
        {
            return toks[i - 1].trim_end_matches(',').parse().ok();
        }
    }
    None
}

fn sevenzip_total(prog: &str, src: &Path) -> Option<u64> {
    let out = Command::new(prog)
        .args(["l", "-slt", "-bd"])
        .arg(src)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let mut total = 0u64;
    let mut found = false;
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("Size = ") {
            if let Ok(n) = v.trim().parse::<u64>() {
                total = total.saturating_add(n);
                found = true;
            }
        }
    }
    found.then_some(total)
}

fn expected_bytes(prog: &str, tool: Tool, src: &Path) -> Option<u64> {
    match tool {
        Tool::Unzip => unzip_total(src),
        Tool::SevenZip => sevenzip_total(prog, src),
        Tool::Bsdtar | Tool::Tar => None,
    }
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

#[derive(Clone, Copy, Default, Debug)]
pub struct Progress {
    pub pct: Option<f64>,
    pub done: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Debug)]
pub enum ExtractError {
    Cancelled,
    Message(String),
}

#[cfg(test)]
pub fn extract(archive: &Path, dest: &Path) -> Result<(), String> {
    let cancel = gio::Cancellable::new();
    extract_with(archive, dest, &cancel, |_| {}).map_err(|e| match e {
        ExtractError::Cancelled => "Cancelled".into(),
        ExtractError::Message(m) => m,
    })
}

fn run_tool(
    prog: &str,
    args: &[OsString],
    total: Option<u64>,
    cancel: &gio::Cancellable,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), ExtractError> {
    let mut cmd = Command::new(prog);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| ExtractError::Message(format!("Couldn't run {prog}: {}", io_msg(&e))))?;
    let pid = child.id();
    let stderr_reader = child.stderr.take().map(|mut r| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match r.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buf.len() < 64 * 1024 {
                            let keep = (64 * 1024 - buf.len()).min(n);
                            buf.extend_from_slice(&chunk[..keep]);
                        }
                    }
                }
            }
            buf
        })
    });
    let mut last_beat = Instant::now();
    let status = loop {
        if cancel.is_cancelled() {
            stop_child(&mut child);
            if let Some(t) = stderr_reader {
                let _ = t.join();
            }
            return Err(ExtractError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {}
            Err(e) => {
                stop_child(&mut child);
                if let Some(t) = stderr_reader {
                    let _ = t.join();
                }
                return Err(ExtractError::Message(io_msg(&e)));
            }
        }
        if last_beat.elapsed() >= Duration::from_millis(100) {
            last_beat = Instant::now();
            if let Some(total) = total {
                if let Some(done) = proc_written(pid) {
                    let pct = (done as f64 / total as f64).clamp(0.0, 0.999);
                    progress(Progress { pct: Some(pct), done: Some(done), total: Some(total) });
                } else {
                    progress(Progress::default());
                }
            } else {
                progress(Progress::default());
            }
        }
        thread::sleep(Duration::from_millis(40));
    };
    let raw_err = stderr_reader.and_then(|t| t.join().ok()).unwrap_or_default();
    if status.success() {
        progress(Progress { pct: Some(1.0), done: total, total });
        return Ok(());
    }
    Err(ExtractError::Message(summarize(&String::from_utf8_lossy(&raw_err))))
}

pub fn extract_with(
    archive: &Path,
    dest: &Path,
    cancel: &gio::Cancellable,
    mut progress: impl FnMut(Progress),
) -> Result<(), ExtractError> {
    if !archive.is_file() {
        return Err(ExtractError::Message("Archive no longer exists".into()));
    }
    if cancel.is_cancelled() {
        return Err(ExtractError::Cancelled);
    }
    fs::create_dir_all(dest).map_err(|e| ExtractError::Message(format!("Couldn't create the folder: {}", io_msg(&e))))?;
    let src = fs::canonicalize(archive).map_err(|e| ExtractError::Message(io_msg(&e)))?;
    let dest = fs::canonicalize(dest).map_err(|e| ExtractError::Message(io_msg(&e)))?;
    let name = file_name(archive);
    for (prog, tool) in candidates(&name) {
        if model::which(prog).is_none() {
            continue;
        }
        let args = args_for(tool, &src, &dest);
        let total = expected_bytes(prog, tool, &src).filter(|t| *t > 0);
        match run_tool(prog, &args, total, cancel, &mut progress) {
            Ok(()) => return Ok(()),
            Err(ExtractError::Cancelled) => return Err(ExtractError::Cancelled),
            Err(ExtractError::Message(m)) => {
                return Err(ExtractError::Message(
                    if m.is_empty() { format!("{prog} couldn't extract “{name}”") } else { m },
                ));
            }
        }
    }
    Err(ExtractError::Message(format!("No archive tool found for “{name}” — install unzip, tar or 7z")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let d = std::env::temp_dir().join(format!(
                "lunar-archive-test-{}-{}",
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
    fn recognizes_archives_by_name() {
        for name in [
            "test.zip", "bundle.tar", "notes.tar.gz", "pic.tgz", "big.tar.zst", "data.7z", "release.rar", "app.deb",
            "tool.rpm", "disk.iso", "lib.jar", "pkg.whl", "backup.txz", "stuff.tbz2", "old.cab", "x.zipx",
        ] {
            assert!(is_archive_name(name), "{name}");
        }
        for name in ["readme.txt", "photo.png", "folder", "archive.zip.txt", "plain.gz.txt", ".zip"] {
            assert!(!is_archive_name(name), "{name}");
        }
    }

    #[test]
    fn names_folders_and_avoids_clashes() {
        let t = Tmp::new();
        let zip = t.0.join("notes.tar.gz");
        let mut taken = HashSet::new();
        assert_eq!(unique_folder(&zip, &mut taken), t.0.join("notes"));
        fs::create_dir(t.0.join("notes")).unwrap();
        assert_eq!(unique_folder(&zip, &mut taken), t.0.join("notes (2)"));
        assert_eq!(unique_folder(&t.0.join("notes.tar.gz"), &mut taken), t.0.join("notes (3)"));
        let mut taken = HashSet::new();
        assert_eq!(unique_folder(&t.0.join("notes.tar.gz"), &mut taken), t.0.join("notes (2)"));
        assert_eq!(unique_folder(&t.0.join("notes.tar.gz"), &mut taken), t.0.join("notes (3)"));
    }

    #[test]
    fn extracts_a_zip() {
        if model::which("zip").is_none() || !candidates("x.zip").iter().any(|(p, _)| model::which(p).is_some()) {
            return;
        }
        let t = Tmp::new();
        let src = t.0.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/hello world.txt"), "hello from zip\n").unwrap();
        let zip = t.0.join("test archive.zip");
        let ok = Command::new("zip")
            .args(["-q", "-r"])
            .arg(&zip)
            .arg(".")
            .current_dir(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "zip command failed");
        let out = t.0.join("out");
        extract(&zip, &out).unwrap();
        assert_eq!(fs::read_to_string(out.join("sub/hello world.txt")).unwrap(), "hello from zip\n");
    }

    #[test]
    fn extracts_a_tar_gz() {
        if model::which("tar").is_none() || !candidates("x.tar.gz").iter().any(|(p, _)| model::which(p).is_some()) {
            return;
        }
        let t = Tmp::new();
        let src = t.0.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/hello.txt"), "hello from tar\n").unwrap();
        let tgz = t.0.join("test tar.tar.gz");
        let ok = Command::new("tar")
            .args(["-czf"])
            .arg(&tgz)
            .arg("-C")
            .arg(&src)
            .arg(".")
            .status()
            .unwrap()
            .success();
        assert!(ok, "tar command failed");
        let out = t.0.join("out");
        extract(&tgz, &out).unwrap();
        assert_eq!(fs::read_to_string(out.join("sub/hello.txt")).unwrap(), "hello from tar\n");
    }

    #[test]
    fn reads_zip_uncompressed_total() {
        if model::which("zip").is_none() || model::which("unzip").is_none() {
            return;
        }
        let t = Tmp::new();
        let src = t.0.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "12345").unwrap();
        fs::write(src.join("b.txt"), "67890").unwrap();
        let zip = t.0.join("totals.zip");
        let ok = Command::new("zip")
            .arg("-q")
            .arg(&zip)
            .args(["a.txt", "b.txt"])
            .current_dir(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "zip command failed");
        assert_eq!(unzip_total(&zip), Some(10));
    }

    #[test]
    fn reads_7z_uncompressed_total() {
        if model::which("7z").is_none() {
            return;
        }
        let t = Tmp::new();
        let src = t.0.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "12345").unwrap();
        fs::write(src.join("b.txt"), "67890").unwrap();
        let arc = t.0.join("totals.7z");
        let ok = Command::new("7z")
            .args(["a", "-bd", "-bso0"])
            .arg(&arc)
            .args(["a.txt", "b.txt"])
            .current_dir(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "7z command failed");
        assert_eq!(sevenzip_total("7z", &arc), Some(10));
    }

    #[test]
    fn cancelled_extraction_does_not_start() {
        if model::which("zip").is_none() || model::which("unzip").is_none() {
            return;
        }
        let t = Tmp::new();
        let src = t.0.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "x").unwrap();
        let zip = t.0.join("cancel.zip");
        let ok = Command::new("zip")
            .arg("-q")
            .arg(&zip)
            .arg("a.txt")
            .current_dir(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "zip command failed");
        let cancel = gio::Cancellable::new();
        cancel.cancel();
        let out = t.0.join("out");
        let r = extract_with(&zip, &out, &cancel, |_| {});
        assert!(matches!(r, Err(ExtractError::Cancelled)));
        assert!(!out.exists());
    }

    #[test]
    fn cancelling_a_running_tool_stops_it() {
        let cancel = gio::Cancellable::new();
        let c = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = thread::spawn(move || {
            let args = [OsString::from("30")];
            run_tool("sleep", &args, None, &c, &mut |p| {
                let _ = tx.send(p);
            })
        });
        let p = rx.recv_timeout(Duration::from_secs(5)).expect("heartbeat");
        assert!(p.pct.is_none());
        let start = Instant::now();
        cancel.cancel();
        let r = handle.join().unwrap();
        assert!(matches!(r, Err(ExtractError::Cancelled)), "{r:?}");
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    }

    #[test]
    fn stopping_a_child_kills_it() {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("sleep");
        cmd.arg("30").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let start = Instant::now();
        stop_child(&mut child);
        assert!(start.elapsed() < Duration::from_secs(2), "stop took {:?}", start.elapsed());
        assert!(child.try_wait().unwrap().is_some());
    }
}
