
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::model::{file_name, parent};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Replace,
    Skip,
    Both,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobKind {
    Copy,
    Move,
    Link,
    Trash,
    Delete,
    Extract,
    Convert,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    Done,
    Cancelled,
    Error,
}

pub fn split_ext(name: &str) -> (String, String) {
    if let Some(i) = name.to_ascii_lowercase().find(".tar.") {
        let ext = &name[i..];
        if i > 0 && ext[5..].chars().all(|c| c.is_ascii_alphanumeric()) && ext.len() > 5 {
            return (name[..i].to_string(), ext.to_string());
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 && !name[..i].chars().all(|c| c == '.') => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

pub fn unique_name(folder: &Path, name: &str, tag: &str) -> String {
    let (stem, ext) = split_ext(name);
    let mut n = 1;
    loop {
        let cand = if n == 1 { format!("{stem} ({tag}){ext}") } else { format!("{stem} ({tag} {n}){ext}") };
        if fs::symlink_metadata(folder.join(&cand)).is_err() {
            return cand;
        }
        n += 1;
    }
}

pub fn name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("Type a name".into());
    }
    if name == "." || name == ".." {
        return Some(format!("“{name}” isn't a valid name"));
    }
    if name.contains('/') {
        return Some("Names can't contain “/”".into());
    }
    if name.contains('\0') {
        return Some("Names can't contain NUL".into());
    }
    if name.len() > 255 {
        return Some("That name is too long".into());
    }
    None
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub fn is_inside(path: &Path, folder: &Path) -> bool {
    let a = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let b = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    a.starts_with(&b)
}

pub fn io_msg(e: &std::io::Error) -> String {
    let s = e.to_string();
    let s = s.split(" (os error").next().unwrap_or(&s).to_string();
    crate::model::capitalize(&s)
}

/// True when both paths name the very same inode (a case-only rename on a case-insensitive filesystem).
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

/// rename(2) that never replaces an existing `dst` (renameat2 RENAME_NOREPLACE, checked atomically by the kernel).
/// Filesystems without RENAME_NOREPLACE fall back to check-then-rename.
pub(crate) fn rename_noreplace(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput));
    let (s, d) = (c(src)?, c(dst)?);
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, s.as_ptr(), libc::AT_FDCWD, d.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::ENOTSUP) => {
            if exists(dst) {
                return Err(std::io::Error::from_raw_os_error(libc::EEXIST));
            }
            fs::rename(src, dst)
        }
        _ => Err(e),
    }
}

/// Move `src` to `dst` without ever clobbering a different file. A `dst` that already is `src`
/// (only the letter case differs, on a case-insensitive filesystem) is renamed in place.
fn move_safe(src: &Path, dst: &Path) -> std::io::Result<()> {
    if exists(dst) && same_file(src, dst) {
        fs::rename(src, dst)
    } else {
        rename_noreplace(src, dst)
    }
}

fn clash_msg(e: &std::io::Error, name: &str) -> String {
    if e.raw_os_error() == Some(libc::EEXIST) || e.raw_os_error() == Some(libc::ENOTEMPTY) {
        format!("“{name}” already exists")
    } else {
        io_msg(e)
    }
}

pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    if let Some(b) = name_problem(new_name) {
        return Err(b);
    }
    let dst = parent(path).join(new_name);
    if dst == path {
        return Ok(dst);
    }
    move_safe(path, &dst).map_err(|e| clash_msg(&e, new_name))?;
    Ok(dst)
}

pub fn create_folder(parent_: &Path, name: &str) -> Result<PathBuf, String> {
    if let Some(b) = name_problem(name) {
        return Err(b);
    }
    let p = parent_.join(name);
    if exists(&p) {
        return Err(format!("“{name}” already exists"));
    }
    fs::create_dir(&p).map_err(|e| io_msg(&e))?;
    Ok(p)
}

pub fn create_file(parent_: &Path, name: &str, template: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(b) = name_problem(name) {
        return Err(b);
    }
    let p = parent_.join(name);
    if exists(&p) {
        return Err(format!("“{name}” already exists"));
    }
    match template {
        Some(t) => fs::copy(t, &p).map(|_| ()),
        None => fs::OpenOptions::new().write(true).create_new(true).open(&p).map(|_| ()),
    }
    .map_err(|e| io_msg(&e))?;
    Ok(p)
}

/// A fresh, unguessable hidden name in `dir` for staging a rename (never an existing entry: callers
/// move onto it with rename_noreplace, and retry on the rare collision).
fn stage_name(dir: &Path) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    dir.join(format!(".lunar-rename-{:016x}", h.finish()))
}

fn stage_move(old: &Path) -> std::io::Result<PathBuf> {
    for _ in 0..16 {
        let tmp = stage_name(&parent(old));
        match rename_noreplace(old, &tmp) {
            Err(e) if e.raw_os_error() == Some(libc::EEXIST) => continue,
            r => return r.map(|_| tmp),
        }
    }
    Err(std::io::Error::from_raw_os_error(libc::EEXIST))
}

pub fn bulk_rename(pairs: &[(PathBuf, String)]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let plan: Vec<(PathBuf, PathBuf)> =
        pairs.iter().filter(|(o, n)| file_name(o) != *n).map(|(o, n)| (o.clone(), parent(o).join(n))).collect();
    let mut targets: Vec<&PathBuf> = plan.iter().map(|(_, n)| n).collect();
    targets.sort();
    if targets.windows(2).any(|w| w[0] == w[1]) {
        return Err("Two files would get the same name".into());
    }
    for (_, new) in &plan {
        if let Some(b) = name_problem(&file_name(new)) {
            return Err(b);
        }
        // A target may only "exist" if it is one of the files being renamed (a swap, or a case-only rename).
        if exists(new) && !plan.iter().any(|(o, _)| o == new || same_file(o, new)) {
            return Err(format!("“{}” already exists", file_name(new)));
        }
    }
    // Two phases so swaps (a↔b) work: every file first moves to a private staging name, then to its
    // new name. No step can replace a file: staging names are fresh and every move is no-replace, so
    // a file that appears at a target meanwhile stops the rename instead of being overwritten.
    let mut stage: Vec<(PathBuf, PathBuf, PathBuf)> = vec![];
    let mut done: Vec<usize> = vec![];
    let mut failed: Option<(std::io::Error, String)> = None;
    for (old, new) in &plan {
        match stage_move(old) {
            Ok(tmp) => stage.push((tmp, old.clone(), new.clone())),
            Err(e) => {
                failed = Some((e, file_name(old)));
                break;
            }
        }
    }
    if failed.is_none() {
        for (i, (tmp, _, new)) in stage.iter().enumerate() {
            if let Err(e) = rename_noreplace(tmp, new) {
                failed = Some((e, file_name(new)));
                break;
            }
            done.push(i);
        }
    }
    let Some((e, name)) = failed else {
        return Ok(stage.into_iter().map(|(_, old, new)| (old, new)).collect());
    };
    // Roll back: finished files go back to their staging names first (so a swap can unwind), then
    // everything staged returns to its original name.
    for &i in &done {
        let (tmp, _, new) = &stage[i];
        let _ = rename_noreplace(new, tmp);
    }
    for (tmp, old, _) in &stage {
        let _ = rename_noreplace(tmp, old);
    }
    Err(clash_msg(&e, &name))
}

#[derive(Default)]
pub struct Prog {
    pub total: u64,
    pub done: u64,
    pub pct: Option<f64>,
    pub items: usize,
    pub items_done: usize,
    pub current: String,
    pub errors: Vec<String>,
    pub results: Vec<PathBuf>,
    /// Things worth telling the user about a finished job that aren't errors.
    pub notes: Vec<String>,
    policy: Option<Choice>,
}

pub struct Job {
    pub id: u64,
    pub win: u64,
    pub kind: JobKind,
    pub sources: Vec<PathBuf>,
    pub dest: Option<PathBuf>,
    /// What a Convert job does.
    pub op: Option<crate::convert::Op>,
    pub cancel: gio::Cancellable,
    pub p: Mutex<Prog>,
    pub state: Mutex<State>,
    started: Instant,
    last_tick: Mutex<Instant>,
}

impl Job {
    pub fn progress(&self) -> (f64, bool) {
        let p = self.p.lock().unwrap();
        let denom = if self.kind == JobKind::Delete { p.items } else { self.sources.len() };
        let by_items = (p.items_done as f64 / denom.max(1) as f64).min(1.0);
        if matches!(self.kind, JobKind::Trash | JobKind::Delete | JobKind::Link) {
            return (by_items, true);
        }
        if self.kind == JobKind::Extract {
            if let Some(pct) = p.pct {
                return (pct.clamp(0.0, 1.0), true);
            }
            if p.total > 0 {
                return (((p.done as f64) / (p.total as f64)).clamp(0.0, 1.0), true);
            }
            // The extractor can't report a total (e.g. a compressed tarball): pulse the bar.
            let x = (self.started.elapsed().as_secs_f64() * 0.45).fract();
            let pulse = if x < 0.5 { x * 2.0 } else { (1.0 - x) * 2.0 };
            return (pulse, false);
        }
        let by_bytes = if p.total > 0 { (p.done as f64 / p.total as f64).min(1.0) } else { 0.0 };
        (by_bytes.max(by_items), true)
    }
    pub fn speed(&self) -> f64 {
        if self.kind == JobKind::Convert {
            return 0.0; // progress is a fraction of the work, not bytes
        }
        let dt = self.started.elapsed().as_secs_f64();
        if dt > 0.5 { self.p.lock().unwrap().done as f64 / dt } else { 0.0 }
    }
    pub fn title(&self) -> String {
        let n = self.sources.len();
        let what = if n == 1 { file_name(&self.sources[0]) } else { format!("{n} items") };
        let verb = match self.kind {
            JobKind::Copy => "Copying",
            JobKind::Move => "Moving",
            JobKind::Link => "Linking",
            JobKind::Trash => "Trashing",
            JobKind::Delete => "Deleting",
            JobKind::Extract => "Extracting",
            JobKind::Convert => self.op.as_ref().map(|o| o.verb()).unwrap_or("Converting"),
        };
        format!("{verb} {what}")
    }
    pub fn state(&self) -> State {
        *self.state.lock().unwrap()
    }
    fn check(&self) -> Result<(), E> {
        if self.cancel.is_cancelled() { Err(E::Cancelled) } else { Ok(()) }
    }
}

pub type Answer<T> = Box<dyn FnOnce(T)>;

pub struct Handlers {
    pub update: Box<dyn Fn(&Arc<Job>)>,
    pub finish: Box<dyn Fn(&Arc<Job>)>,
    pub conflict: Box<dyn Fn(&Arc<Job>, &Path, &Path, Answer<(Choice, bool)>)>,
    pub delete: Box<dyn Fn(&Arc<Job>, &[PathBuf], &str, Answer<bool>)>,
}

thread_local! {
    static HANDLERS: RefCell<Option<Rc<Handlers>>> = const { RefCell::new(None) };
    static JOBS: RefCell<Vec<Arc<Job>>> = const { RefCell::new(Vec::new()) };
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn set_handlers(h: Handlers) {
    HANDLERS.with(|x| *x.borrow_mut() = Some(Rc::new(h)));
}

fn handlers() -> Option<Rc<Handlers>> {
    HANDLERS.with(|h| h.borrow().clone())
}

pub fn jobs_for(win: u64) -> Vec<Arc<Job>> {
    JOBS.with(|j| j.borrow().iter().filter(|j| j.win == win).cloned().collect())
}

pub fn any_running() -> bool {
    JOBS.with(|j| !j.borrow().is_empty())
}

/// Ask every job to stop (used when Lunar is told to quit by a signal).
pub fn cancel_all() {
    JOBS.with(|j| j.borrow().iter().for_each(|job| job.cancel.cancel()));
}

pub fn start(win: u64, kind: JobKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) -> Arc<Job> {
    start_with(win, kind, sources, dest, None)
}

pub fn start_convert(win: u64, op: crate::convert::Op, sources: Vec<PathBuf>) -> Arc<Job> {
    start_with(win, JobKind::Convert, sources, None, Some(op))
}

fn start_with(win: u64, kind: JobKind, sources: Vec<PathBuf>, dest: Option<PathBuf>, op: Option<crate::convert::Op>) -> Arc<Job> {
    let job = Arc::new(Job {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        win,
        kind,
        p: Mutex::new(Prog { items: sources.len(), ..Default::default() }),
        sources,
        dest,
        op,
        cancel: gio::Cancellable::new(),
        state: Mutex::new(State::Running),
        started: Instant::now(),
        last_tick: Mutex::new(Instant::now() - Duration::from_secs(1)),
    });
    JOBS.with(|j| j.borrow_mut().push(job.clone()));
    let j = job.clone();
    std::thread::Builder::new().name("lunar-job".into()).spawn(move || work(j)).ok();
    job
}

enum E {
    Cancelled,
    Msg(String),
}

impl From<std::io::Error> for E {
    fn from(e: std::io::Error) -> Self {
        E::Msg(io_msg(&e))
    }
}

impl From<glib::Error> for E {
    fn from(e: glib::Error) -> Self {
        E::Msg(e.message().to_string())
    }
}

fn on_main(job: &Arc<Job>, f: impl FnOnce(&Rc<Handlers>, &Arc<Job>) + Send + 'static) {
    let id = job.id;
    glib::idle_add_once(move || {
        let Some(h) = handlers() else { return };
        let Some(job) = JOBS.with(|j| j.borrow().iter().find(|j| j.id == id).cloned()) else { return };
        f(&h, &job);
    });
}

fn tick(job: &Arc<Job>) {
    let mut t = job.last_tick.lock().unwrap();
    if t.elapsed() > Duration::from_millis(70) {
        *t = Instant::now();
        on_main(job, |h, j| (h.update)(j));
    }
}

fn ask<T: Send + 'static>(job: &Arc<Job>, f: impl FnOnce(&Rc<Handlers>, &Arc<Job>, Box<dyn FnOnce(T)>) + Send + 'static) -> Result<T, E> {
    let (tx, rx) = mpsc::channel::<T>();
    on_main(job, move |h, j| {
        f(h, j, Box::new(move |v| {
            let _ = tx.send(v);
        }))
    });
    loop {
        job.check()?;
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(v) => {
                job.check()?;
                return Ok(v);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err(E::Cancelled),
        }
    }
}

fn measure(paths: &[PathBuf], job: &Job) -> Result<(u64, usize), E> {
    let (mut size, mut items) = (0u64, 0usize);
    let mut stack: Vec<PathBuf> = paths.to_vec();
    while let Some(p) = stack.pop() {
        job.check()?;
        let Ok(st) = fs::symlink_metadata(&p) else { continue };
        items += 1;
        if st.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|d| d.path()));
            }
        } else if st.is_file() {
            size += st.len();
        }
    }
    Ok((size, items))
}

fn work(job: Arc<Job>) {
    let r: Result<(), E> = (|| {
        match job.kind {
            JobKind::Copy | JobKind::Move => {
                let (t, n) = measure(&job.sources, &job)?;
                {
                    let mut p = job.p.lock().unwrap();
                    p.total = t;
                    p.items = n;
                }
                if let Some(d) = &job.dest {
                    fs::create_dir_all(d)?;
                }
            }
            JobKind::Delete => {
                let (_, n) = measure(&job.sources, &job)?;
                job.p.lock().unwrap().items = n;
            }
            _ => {}
        }
        match job.kind {
            JobKind::Copy => do_place_all(&job, false),
            JobKind::Move => do_place_all(&job, true),
            JobKind::Link => do_link(&job),
            JobKind::Trash => do_trash(&job),
            JobKind::Delete => do_delete(&job),
            JobKind::Extract => do_extract(&job),
            JobKind::Convert => do_convert(&job),
        }
    })();
    let st = match r {
        Err(E::Cancelled) => State::Cancelled,
        Err(E::Msg(m)) => {
            job.p.lock().unwrap().errors.push(m);
            State::Error
        }
        Ok(()) => {
            if job.p.lock().unwrap().errors.is_empty() { State::Done } else { State::Error }
        }
    };
    if matches!(job.kind, JobKind::Copy | JobKind::Move) && st == State::Done {
        let mut p = job.p.lock().unwrap();
        p.done = p.total;
    }
    *job.state.lock().unwrap() = st;
    on_main(&job, |h, j| {
        JOBS.with(|jobs| jobs.borrow_mut().retain(|x| x.id != j.id));
        (h.finish)(j);
    });
}

/// Run a conversion per file (or once for merge / combine), with per-run progress folded into the
/// job's bar. A failure is recorded against that file and the rest carry on.
fn do_convert(job: &Arc<Job>) -> Result<(), E> {
    let Some(op) = job.op.clone() else { return Ok(()) };
    let runs: Vec<Vec<PathBuf>> = if op.whole_batch() { vec![job.sources.clone()] } else { job.sources.iter().map(|s| vec![s.clone()]).collect() };
    job.p.lock().unwrap().total = runs.len() as u64 * 1000;
    for (i, srcs) in runs.iter().enumerate() {
        let base = i as u64 * 1000;
        let made = guard(job, &srcs[0], || {
            let progress = |f: f64| {
                job.p.lock().unwrap().done = base + (f * 1000.0) as u64;
                tick(job);
            };
            crate::convert::run(&op, srcs, &job.cancel, &progress).map_err(|e| match e {
                crate::convert::Err::Cancelled => E::Cancelled,
                crate::convert::Err::Msg(m) => E::Msg(m),
            })
        })?;
        let mut p = job.p.lock().unwrap();
        p.done = base + 1000;
        if let Some(d) = made {
            p.results.extend(d.files);
            p.notes.extend(d.note.map(|n| format!("{}: {n}", file_name(&srcs[0]))));
        }
    }
    Ok(())
}

fn guard<T>(job: &Arc<Job>, src: &Path, f: impl FnOnce() -> Result<T, E>) -> Result<Option<T>, E> {
    job.check()?;
    job.p.lock().unwrap().current = file_name(src);
    tick(job);
    let r = f();
    if job.kind != JobKind::Delete {
        job.p.lock().unwrap().items_done += 1;
    }
    match r {
        Ok(v) => Ok(Some(v)),
        Err(E::Cancelled) => Err(E::Cancelled),
        Err(E::Msg(m)) => {
            let mut p = job.p.lock().unwrap();
            let cur = p.current.clone();
            p.errors.push(format!("{cur}: {m}"));
            Ok(None)
        }
    }
}

fn conflict(job: &Arc<Job>, src: &Path, dst: &Path) -> Result<Choice, E> {
    if let Some(p) = job.p.lock().unwrap().policy {
        return Ok(p);
    }
    let (s, d) = (src.to_path_buf(), dst.to_path_buf());
    let (choice, every) = ask(job, move |h, j, ans| (h.conflict)(j, &s, &d, ans))?;
    if choice == Choice::Cancel {
        job.cancel.cancel();
        return Err(E::Cancelled);
    }
    if every {
        job.p.lock().unwrap().policy = Some(choice);
    }
    Ok(choice)
}

fn do_place_all(job: &Arc<Job>, mv: bool) -> Result<(), E> {
    let dest = job.dest.clone().unwrap_or_default();
    for src in job.sources.clone() {
        if let Some(Some(r)) = guard(job, &src, || place(job, &src, &dest, mv, None))? {
            job.p.lock().unwrap().results.push(r);
        }
    }
    Ok(())
}

fn place(job: &Arc<Job>, src: &Path, dest_dir: &Path, mv: bool, name: Option<String>) -> Result<Option<PathBuf>, E> {
    job.check()?;
    let name = name.unwrap_or_else(|| file_name(src));
    let mut dst = dest_dir.join(&name);
    let st = fs::symlink_metadata(src)?;
    let is_dir = st.is_dir();
    if is_dir && is_inside(dest_dir, src) {
        return Err(E::Msg("A folder can't be put inside itself".into()));
    }
    if src == dst {
        if mv {
            job.p.lock().unwrap().done += st.len();
            return Ok(Some(src.to_path_buf()));
        }
        dst = dest_dir.join(unique_name(dest_dir, &name, "copy"));
    }
    let (mut merge, mut overwrite) = (false, false);
    if exists(&dst) {
        let dst_is_dir = fs::symlink_metadata(&dst).map(|m| m.is_dir()).unwrap_or(false);
        let choice = conflict(job, src, &dst)?;
        match choice {
            Choice::Skip => {
                if !is_dir {
                    job.p.lock().unwrap().done += st.len();
                }
                return Ok(None);
            }
            Choice::Both => dst = dest_dir.join(unique_name(dest_dir, &name, "copy")),
            _ => {
                if is_dir && dst_is_dir {
                    merge = true;
                } else {
                    overwrite = true;
                    if dst_is_dir {
                        rm_tree(job, &dst, false)?;
                    }
                }
            }
        }
    }
    if is_dir {
        return place_dir(job, src, &dst, mv, merge).map(Some);
    }
    place_leaf(job, src, &dst, &st, mv, overwrite).map(Some)
}

fn place_dir(job: &Arc<Job>, src: &Path, dst: &Path, mv: bool, merge: bool) -> Result<PathBuf, E> {
    if mv && !merge && !exists(dst) && fs::rename(src, dst).is_ok() {
        return Ok(dst.to_path_buf());
    }
    fs::create_dir_all(dst)?;
    let mut kids: Vec<PathBuf> = fs::read_dir(src)?.flatten().map(|d| d.path()).collect();
    kids.sort();
    for child in kids {
        job.check()?;
        match place(job, &child, dst, mv, None) {
            Ok(_) => {}
            Err(E::Cancelled) => return Err(E::Cancelled),
            Err(E::Msg(m)) => job.p.lock().unwrap().errors.push(format!("{}: {m}", file_name(&child))),
        }
    }
    if let Ok(m) = fs::metadata(src) {
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(m.mode() & 0o7777));
        if let (Ok(f), Ok(mt), Ok(at)) = (fs::File::open(dst), m.modified(), m.accessed()) {
            let _ = f.set_times(fs::FileTimes::new().set_modified(mt).set_accessed(at));
        }
    }
    if mv {
        let _ = fs::remove_dir(src);
    }
    Ok(dst.to_path_buf())
}

// Copy into a directory that only this operation owns. The final path stays
// untouched until the transfer succeeds, and cleanup can never remove a file
// that was already there (or one created by another application).
struct CopyScratch(PathBuf);

impl CopyScratch {
    fn new(folder: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        static NEXT_COPY: AtomicU64 = AtomicU64::new(1);
        loop {
            let n = NEXT_COPY.fetch_add(1, Ordering::Relaxed);
            let p = folder.join(format!(".lunar-copy-{}-{n}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Ok(Self(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for CopyScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stage_copy(
    job: &Arc<Job>,
    dst: &Path,
    overwrite: bool,
    transfer: impl FnOnce(&Path) -> Result<(), E>,
) -> Result<(), E> {
    job.check()?;
    let scratch = CopyScratch::new(&parent(dst))?;
    let staged = scratch.0.join("item");
    let result = transfer(&staged);
    job.check()?;
    result?;
    if overwrite {
        fs::rename(&staged, dst)?;
    } else {
        // Keep Both and ordinary copies must not clobber a file that appears
        // after the initial conflict check.
        use std::os::unix::ffi::OsStrExt;
        let src = std::ffi::CString::new(staged.as_os_str().as_bytes()).map_err(std::io::Error::from)?;
        let dst = std::ffi::CString::new(dst.as_os_str().as_bytes()).map_err(std::io::Error::from)?;
        let r = unsafe {
            libc::renameat2(libc::AT_FDCWD, src.as_ptr(), libc::AT_FDCWD, dst.as_ptr(), libc::RENAME_NOREPLACE)
        };
        if r != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

fn place_leaf(job: &Arc<Job>, src: &Path, dst: &Path, st: &fs::Metadata, mv: bool, overwrite: bool) -> Result<PathBuf, E> {
    job.p.lock().unwrap().current = file_name(src);
    job.check()?;
    if st.file_type().is_symlink() {
        if mv {
            if overwrite && exists(dst) {
                fs::remove_file(dst)?;
            }
            std::os::unix::fs::symlink(fs::read_link(src)?, dst)?;
            fs::remove_file(src)?;
        } else {
            stage_copy(job, dst, overwrite, |staged| {
                std::os::unix::fs::symlink(fs::read_link(src)?, staged)?;
                Ok(())
            })?;
        }
        return Ok(dst.to_path_buf());
    }
    let flags = gio::FileCopyFlags::ALL_METADATA | gio::FileCopyFlags::NOFOLLOW_SYMLINKS;
    let gs = gio::File::for_path(src);
    let mut seen = 0i64;
    let mut progress = |cur: i64, _total: i64| {
        job.p.lock().unwrap().done += (cur - seen).max(0) as u64;
        seen = cur;
        tick(job);
    };
    if mv {
        let flags = if overwrite { flags | gio::FileCopyFlags::OVERWRITE } else { flags };
        if let Err(e) = gs.move_(&gio::File::for_path(dst), flags, Some(&job.cancel), Some(&mut progress)) {
            job.check()?;
            return Err(e.into());
        }
    } else {
        stage_copy(job, dst, overwrite, |staged| {
            gs.copy(&gio::File::for_path(staged), flags, Some(&job.cancel), Some(&mut progress))?;
            Ok(())
        })?;
    }
    job.p.lock().unwrap().done += (st.len() as i64 - seen).max(0) as u64;
    Ok(dst.to_path_buf())
}

fn do_link(job: &Arc<Job>) -> Result<(), E> {
    let dest = job.dest.clone().unwrap_or_default();
    for src in job.sources.clone() {
        let r = guard(job, &src, || {
            let name = format!("link to {}", file_name(&src));
            let mut dst = dest.join(&name);
            if exists(&dst) {
                dst = dest.join(unique_name(&dest, &name, "another"));
            }
            let target = if src.is_absolute() { src.clone() } else { std::env::current_dir()?.join(&src) };
            std::os::unix::fs::symlink(target, &dst)?;
            Ok(dst)
        })?;
        if let Some(d) = r {
            job.p.lock().unwrap().results.push(d);
        }
    }
    Ok(())
}

fn do_trash(job: &Arc<Job>) -> Result<(), E> {
    let stuck: Arc<Mutex<Vec<(PathBuf, String)>>> = Arc::new(Mutex::new(vec![]));
    for src in job.sources.clone() {
        let st = stuck.clone();
        guard(job, &src, || {
            if let Err(e) = gio::File::for_path(&src).trash(Some(&job.cancel)) {
                if job.cancel.is_cancelled() {
                    return Err(E::Cancelled);
                }
                st.lock().unwrap().push((src.clone(), e.message().to_string()));
            }
            Ok(())
        })?;
    }
    let stuck = stuck.lock().unwrap().clone();
    if !stuck.is_empty() {
        let paths: Vec<PathBuf> = stuck.iter().map(|(p, _)| p.clone()).collect();
        let why = stuck[0].1.clone();
        let ps = paths.clone();
        let yes = ask(job, move |h, j, ans| (h.delete)(j, &ps, &why, ans))?;
        if yes {
            for s in &paths {
                guard(job, s, || rm_tree(job, s, false))?;
            }
            return Ok(());
        }
        let mut p = job.p.lock().unwrap();
        for (s, why) in stuck {
            p.errors.push(format!("{}: {why}", file_name(&s)));
        }
    }
    Ok(())
}

fn do_delete(job: &Arc<Job>) -> Result<(), E> {
    for src in job.sources.clone() {
        guard(job, &src, || rm_tree(job, &src, true))?;
    }
    Ok(())
}

fn do_extract(job: &Arc<Job>) -> Result<(), E> {
    let dest = job.dest.clone().ok_or_else(|| E::Msg("No destination folder".into()))?;
    for src in job.sources.clone() {
        job.check()?;
        let dest_existed = dest.exists();
        job.p.lock().unwrap().current = file_name(&src);
        tick(job);
        let r = crate::archive::extract_with(&src, &dest, &job.cancel, |p| {
            {
                let mut prog = job.p.lock().unwrap();
                if let Some(v) = p.pct {
                    prog.pct = Some(v);
                }
                if let Some(v) = p.done {
                    prog.done = v;
                }
                if let Some(v) = p.total {
                    prog.total = v;
                }
            }
            tick(job);
        });
        match r {
            Ok(()) => {
                let mut p = job.p.lock().unwrap();
                p.items_done += 1;
                p.results.push(dest.clone());
            }
            Err(crate::archive::ExtractError::Cancelled) => {
                if !dest_existed {
                    let _ = fs::remove_dir_all(&dest);
                }
                return Err(E::Cancelled);
            }
            Err(crate::archive::ExtractError::Message(m)) => {
                if !dest_existed {
                    let _ = fs::remove_dir_all(&dest);
                }
                let mut p = job.p.lock().unwrap();
                p.items_done += 1;
                p.errors.push(format!("{}: {m}", file_name(&src)));
            }
        }
    }
    Ok(())
}

fn rm_tree(job: &Arc<Job>, path: &Path, count: bool) -> Result<(), E> {
    job.check()?;
    let st = fs::symlink_metadata(path)?;
    if st.is_dir() {
        if st.mode() & 0o300 != 0o300 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode((st.mode() | 0o700) & 0o7777));
        }
        for d in fs::read_dir(path)?.flatten() {
            rm_tree(job, &d.path(), count)?;
        }
        fs::remove_dir(path)?;
    } else {
        fs::remove_file(path)?;
    }
    if count {
        {
            let mut p = job.p.lock().unwrap();
            p.items_done += 1;
            p.current = file_name(path);
        }
        tick(job);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static SERIAL: Mutex<()> = Mutex::new(());

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let d = std::env::temp_dir()
                .join(format!("lunar-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn p(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
        fn write(&self, rel: &str, text: &str) -> PathBuf {
            let p = self.p(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, text).unwrap();
            p
        }
        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.p(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::process::Command::new("chmod").arg("-R").arg("u+rwx").arg(&self.0).status();
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn answer(choice: Choice, every: bool) -> Rc<RefCell<Vec<(String, String)>>> {
        let asked = Rc::new(RefCell::new(vec![]));
        let a = asked.clone();
        set_handlers(Handlers {
            update: Box::new(|_| {}),
            finish: Box::new(|_| {}),
            conflict: Box::new(move |_, s, d, ans| {
                a.borrow_mut().push((file_name(s), file_name(d)));
                ans((choice, every));
            }),
            delete: Box::new(|_, _, _, ans| ans(true)),
        });
        asked
    }

    fn finish(job: &Arc<Job>) -> State {
        let ctx = glib::MainContext::default();
        let _own = ctx.acquire().expect("main context");
        let t = Instant::now();
        while JOBS.with(|j| j.borrow().iter().any(|x| x.id == job.id)) {
            if !ctx.iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(t.elapsed() < Duration::from_secs(10), "job hung");
        }
        job.state()
    }

    fn errors(job: &Job) -> Vec<String> {
        job.p.lock().unwrap().errors.clone()
    }

    fn run(kind: JobKind, src: Vec<PathBuf>, dest: Option<PathBuf>) -> Arc<Job> {
        let j = start(0, kind, src, dest);
        finish(&j);
        j
    }

    #[test]
    fn split_ext_cases() {
        let s = |n: &str| split_ext(n);
        assert_eq!(s("a.txt"), ("a".into(), ".txt".into()));
        assert_eq!(s("a.tar.gz"), ("a".into(), ".tar.gz".into()));
        assert_eq!(s("A.TAR.GZ"), ("A".into(), ".TAR.GZ".into()));
        assert_eq!(s(".bashrc"), (".bashrc".into(), "".into()));
        assert_eq!(s("noext"), ("noext".into(), "".into()));
    }

    #[test]
    fn name_problems() {
        let long = "x".repeat(300);
        for bad in ["", "  ", ".", "..", "a/b", long.as_str()] {
            assert!(name_problem(bad).is_some(), "{bad:?}");
        }
        for ok in ["a", ".hidden", "with space.txt", "ünï.txt"] {
            assert!(name_problem(ok).is_none(), "{ok:?}");
        }
    }

    #[test]
    fn rename_and_clash() {
        let t = Tmp::new();
        let a = t.write("a.txt", "x");
        t.write("b.txt", "x");
        assert_eq!(rename(&a, "c.txt").unwrap(), t.p("c.txt"));
        assert!(rename(&t.p("c.txt"), "b.txt").is_err());
        assert!(rename(&t.p("c.txt"), "x/y").is_err());
        assert_eq!(rename(&t.p("c.txt"), "C.txt").unwrap(), t.p("C.txt"));
    }

    #[test]
    fn rename_never_overwrites_a_case_variant() {
        let t = Tmp::new();
        let a = t.write("readme", "lower");
        t.write("README", "upper");
        let r = rename(&a, "README");
        if same_file(&t.p("readme"), &t.p("README")) {
            return; // case-insensitive filesystem: they're one file, nothing to protect
        }
        assert!(r.is_err());
        assert_eq!((t.read("readme"), t.read("README")), ("lower".into(), "upper".into()));
    }

    #[test]
    fn rename_noreplace_refuses_existing() {
        let t = Tmp::new();
        let (a, b) = (t.write("a", "A"), t.write("b", "B"));
        assert_eq!(rename_noreplace(&a, &b).unwrap_err().raw_os_error(), Some(libc::EEXIST));
        assert_eq!((t.read("a"), t.read("b")), ("A".into(), "B".into()));
    }

    #[test]
    fn bulk_rename_leaves_lookalike_temp_files_alone() {
        let t = Tmp::new();
        // Names the old staging scheme would have used (and overwritten).
        for i in 0..3 {
            t.write(&format!(".lunar-rename-{}-{i}", std::process::id()), "precious");
        }
        let (a, b) = (t.write("a", "A"), t.write("b", "B"));
        bulk_rename(&[(a, "b".into()), (b, "a".into())]).unwrap();
        assert_eq!((t.read("a"), t.read("b")), ("B".into(), "A".into()));
        for i in 0..3 {
            assert_eq!(t.read(&format!(".lunar-rename-{}-{i}", std::process::id())), "precious");
        }
        let left: Vec<_> = fs::read_dir(&t.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 5, "no staging files left behind: {left:?}");
    }

    #[test]
    fn bulk_rename_rejects_case_variant_clash() {
        let t = Tmp::new();
        let a = t.write("readme", "lower");
        t.write("README", "upper");
        if same_file(&t.p("readme"), &t.p("README")) {
            return;
        }
        assert!(bulk_rename(&[(a, "README".into())]).is_err());
        assert_eq!((t.read("readme"), t.read("README")), ("lower".into(), "upper".into()));
    }

    #[test]
    fn bulk_rename_rolls_back_when_a_step_fails() {
        let t = Tmp::new();
        let a = t.write("a", "A");
        fs::create_dir(t.p("ro")).unwrap();
        let c = t.write("ro/c", "C");
        fs::set_permissions(t.p("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let r = bulk_rename(&[(a, "z".into()), (c, "d".into())]);
        fs::set_permissions(t.p("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        if fs::metadata(t.p("ro")).map(|m| m.uid() == 0).unwrap_or(false) && r.is_ok() {
            return; // running as root: permissions don't stop the rename
        }
        assert!(r.is_err());
        assert_eq!((t.read("a"), t.read("ro/c")), ("A".into(), "C".into()));
        let left: Vec<_> = fs::read_dir(&t.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }

    #[test]
    fn create() {
        let t = Tmp::new();
        let d = create_folder(&t.0, "new").unwrap();
        assert!(d.is_dir());
        assert!(create_folder(&t.0, "new").is_err());
        let f = create_file(&t.0, "n.txt", None).unwrap();
        assert_eq!(fs::metadata(f).unwrap().len(), 0);
        let tpl = t.write("tpl.txt", "hello");
        create_file(&t.0, "from-tpl.txt", Some(&tpl)).unwrap();
        assert_eq!(t.read("from-tpl.txt"), "hello");
    }

    #[test]
    fn bulk_rename_swap() {
        let t = Tmp::new();
        let (a, b) = (t.write("a", "A"), t.write("b", "B"));
        bulk_rename(&[(a, "b".into()), (b, "a".into())]).unwrap();
        assert_eq!((t.read("a"), t.read("b")), ("B".into(), "A".into()));
    }

    #[test]
    fn bulk_rename_rejects_duplicates_and_clashes() {
        let t = Tmp::new();
        let (a, b) = (t.write("a", "x"), t.write("b", "x"));
        t.write("keep", "x");
        assert!(bulk_rename(&[(a.clone(), "z".into()), (b.clone(), "z".into())]).is_err());
        assert!(bulk_rename(&[(a.clone(), "keep".into())]).is_err());
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn copy_file_and_tree() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("src/a.txt", "A");
        t.write("src/sub/b.txt", "BB");
        fs::create_dir(t.p("dst")).unwrap();
        answer(Choice::Cancel, false);
        let j = run(JobKind::Copy, vec![t.p("src")], Some(t.p("dst")));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert_eq!(t.read("dst/src/sub/b.txt"), "BB");
        assert!(t.p("src/a.txt").exists());
        assert_eq!(j.p.lock().unwrap().results, vec![t.p("dst/src")]);
        assert_eq!(j.p.lock().unwrap().total, 3);
        assert_eq!(j.progress().0, 1.0);
    }

    #[test]
    fn copy_same_folder_keeps_both() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("a.txt", "A");
        answer(Choice::Cancel, false);
        let j = run(JobKind::Copy, vec![t.p("a.txt")], Some(t.0.clone()));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert_eq!(t.read("a (copy).txt"), "A");
        run(JobKind::Copy, vec![t.p("a.txt")], Some(t.0.clone()));
        assert_eq!(t.read("a (copy 2).txt"), "A");
    }

    #[test]
    fn move_file_and_dir() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("a.txt", "A");
        t.write("d/x.txt", "X");
        fs::create_dir(t.p("dst")).unwrap();
        answer(Choice::Cancel, false);
        let j = run(JobKind::Move, vec![t.p("a.txt"), t.p("d")], Some(t.p("dst")));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert!(!t.p("a.txt").exists() && !t.p("d").exists());
        assert_eq!(t.read("dst/d/x.txt"), "X");
        assert_eq!(t.read("dst/a.txt"), "A");
    }

    #[test]
    fn conflict_replace_skip_both() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        for (choice, want_dst, want_extra) in
            [(Choice::Replace, "NEW", None), (Choice::Skip, "OLD", None), (Choice::Both, "OLD", Some("NEW"))]
        {
            let t = Tmp::new();
            t.write("in/f.txt", "NEW");
            t.write("out/f.txt", "OLD");
            let asked = answer(choice, false);
            let j = run(JobKind::Copy, vec![t.p("in/f.txt")], Some(t.p("out")));
            assert_eq!(j.state(), State::Done, "{choice:?} {:?}", errors(&j));
            assert_eq!(t.read("out/f.txt"), want_dst, "{choice:?}");
            if let Some(x) = want_extra {
                assert_eq!(t.read("out/f (copy).txt"), x);
            }
            assert_eq!(asked.borrow().len(), 1, "{choice:?}");
        }
    }

    #[test]
    fn apply_to_all() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        for n in ["a", "b", "c"] {
            t.write(&format!("in/{n}.txt"), "NEW");
            t.write(&format!("out/{n}.txt"), "OLD");
        }
        let asked = answer(Choice::Replace, true);
        let srcs = ["a", "b", "c"].iter().map(|n| t.p(&format!("in/{n}.txt"))).collect();
        let j = run(JobKind::Copy, srcs, Some(t.p("out")));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert_eq!(asked.borrow().len(), 1);
        for n in ["a", "b", "c"] {
            assert_eq!(t.read(&format!("out/{n}.txt")), "NEW");
        }
    }

    #[test]
    fn folder_merge_keeps_unrelated_files() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("in/d/new.txt", "N");
        t.write("out/d/old.txt", "O");
        answer(Choice::Replace, false);
        let j = run(JobKind::Move, vec![t.p("in/d")], Some(t.p("out")));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert_eq!((t.read("out/d/new.txt"), t.read("out/d/old.txt")), ("N".into(), "O".into()));
        assert!(!t.p("in/d").exists());
    }

    #[test]
    fn folder_into_itself_is_refused() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("d/a.txt", "x");
        answer(Choice::Cancel, false);
        let j = run(JobKind::Copy, vec![t.p("d")], Some(t.p("d")));
        assert_eq!(j.state(), State::Error);
        assert!(errors(&j)[0].contains("inside itself"), "{:?}", errors(&j));
    }

    #[test]
    fn symlinks_stay_symlinks() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("real.txt", "R");
        std::os::unix::fs::symlink("real.txt", t.p("ln")).unwrap();
        fs::create_dir(t.p("out")).unwrap();
        answer(Choice::Cancel, false);
        let j = run(JobKind::Copy, vec![t.p("ln")], Some(t.p("out")));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert!(fs::symlink_metadata(t.p("out/ln")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_link(t.p("out/ln")).unwrap(), PathBuf::from("real.txt"));
    }

    #[test]
    fn cancel_from_conflict_dialog() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("in/a.txt", "N");
        t.write("out/a.txt", "OLD");
        answer(Choice::Cancel, false);
        let j = run(JobKind::Copy, vec![t.p("in/a.txt")], Some(t.p("out")));
        assert_eq!(j.state(), State::Cancelled);
        assert_eq!(t.read("out/a.txt"), "OLD");
    }

    fn leaf_job(kind: JobKind) -> Arc<Job> {
        Arc::new(Job {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed), win: 0, kind,
            sources: vec![], dest: None, cancel: gio::Cancellable::new(),
            p: Mutex::new(Prog::default()), state: Mutex::new(State::Running),
            started: Instant::now(), last_tick: Mutex::new(Instant::now()),
        })
    }

    #[test]
    fn cancelled_leaf_copy_does_not_remove_existing_destination() {
        let t = Tmp::new();
        let src = t.write("src", "NEW");
        let dst = t.write("dst", "KEEP");
        let st = fs::symlink_metadata(&src).unwrap();
        let job = leaf_job(JobKind::Copy);
        job.cancel.cancel();
        // Cancellation can occur after place() has checked the token but before
        // GIO starts the transfer.
        assert!(matches!(place_leaf(&job, &src, &dst, &st, false, true), Err(E::Cancelled)));
        assert_eq!(t.read("dst"), "KEEP");
        assert_eq!(t.read("src"), "NEW");
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 2);
    }

    #[test]
    fn failed_staged_copy_preserves_previous_file_and_cleans_partial_output() {
        let t = Tmp::new();
        let dst = t.write("dst", "OLD");
        let job = leaf_job(JobKind::Copy);
        let r = stage_copy(&job, &dst, true, |staged| {
            fs::write(staged, "partial")?;
            Err(E::Msg("simulated write failure".into()))
        });
        assert!(matches!(r, Err(E::Msg(_))));
        assert_eq!(t.read("dst"), "OLD");
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn cancellation_before_publishing_staged_copy_preserves_previous_file() {
        let t = Tmp::new();
        let dst = t.write("dst", "OLD");
        let job = leaf_job(JobKind::Copy);
        let r = stage_copy(&job, &dst, true, |staged| {
            fs::write(staged, "NEW")?;
            job.cancel.cancel();
            Ok(())
        });
        assert!(matches!(r, Err(E::Cancelled)));
        assert_eq!(t.read("dst"), "OLD");
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn staged_copy_never_clobbers_file_that_arrived_without_overwrite_permission() {
        let t = Tmp::new();
        let dst = t.p("dst");
        let job = leaf_job(JobKind::Copy);
        let r = stage_copy(&job, &dst, false, |staged| {
            fs::write(staged, "NEW")?;
            fs::write(&dst, "OTHER")?;
            Ok(())
        });
        assert!(matches!(r, Err(E::Msg(_))));
        assert_eq!(t.read("dst"), "OTHER");
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn cancelled_symlink_copy_keeps_previous_file() {
        let t = Tmp::new();
        let src = t.p("src");
        std::os::unix::fs::symlink("target", &src).unwrap();
        let dst = t.write("dst", "OLD");
        let st = fs::symlink_metadata(&src).unwrap();
        let job = leaf_job(JobKind::Copy);
        job.cancel.cancel();
        assert!(matches!(place_leaf(&job, &src, &dst, &st, false, true), Err(E::Cancelled)));
        assert_eq!(t.read("dst"), "OLD");
        assert_eq!(fs::read_link(src).unwrap(), PathBuf::from("target"));
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 2);
    }

    #[test]
    fn staged_copy_replaces_regular_file_or_symlink_without_touching_link_target() {
        let t = Tmp::new();
        let src = t.write("src", "NEW");
        t.write("target", "KEEP");
        let dst = t.p("dst");
        std::os::unix::fs::symlink("target", &dst).unwrap();
        let st = fs::symlink_metadata(&src).unwrap();
        let job = leaf_job(JobKind::Copy);
        assert!(place_leaf(&job, &src, &dst, &st, false, true).is_ok());
        assert!(!fs::symlink_metadata(&dst).unwrap().file_type().is_symlink());
        assert_eq!(t.read("dst"), "NEW");
        assert_eq!(t.read("target"), "KEEP");
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 3);
    }

    #[test]
    fn cancel_midway() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        for i in 0..40 {
            t.write(&format!("in/{i}.bin"), &"x".repeat(1000));
        }
        answer(Choice::Cancel, false);
        set_handlers(Handlers {
            update: Box::new(|j| j.cancel.cancel()),
            finish: Box::new(|_| {}),
            conflict: Box::new(|_, _, _, ans| ans((Choice::Cancel, false))),
            delete: Box::new(|_, _, _, ans| ans(false)),
        });
        let j = run(JobKind::Copy, vec![t.p("in")], Some(t.p("out")));
        let st = j.state();
        assert!(matches!(st, State::Cancelled | State::Done), "{st:?}");
        if st == State::Cancelled {
            let n = fs::read_dir(t.p("out/in")).map(|r| r.count()).unwrap_or(0);
            assert!(n < 40, "{n}");
        }
    }

    #[test]
    fn delete_tree_including_readonly_dir() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("d/sub/a.txt", "x");
        fs::set_permissions(t.p("d/sub"), fs::Permissions::from_mode(0o500)).unwrap();
        answer(Choice::Cancel, false);
        let j = run(JobKind::Delete, vec![t.p("d")], None);
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert!(!t.p("d").exists());
        assert_eq!(j.progress().0, 1.0);
    }

    #[test]
    fn delete_missing_reports_error() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        answer(Choice::Cancel, false);
        let j = run(JobKind::Delete, vec![t.p("ghost")], None);
        assert_eq!(j.state(), State::Error);
        assert!(errors(&j)[0].contains("ghost"), "{:?}", errors(&j));
    }

    #[test]
    fn link() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        t.write("a.txt", "A");
        fs::create_dir(t.p("out")).unwrap();
        answer(Choice::Cancel, false);
        let j = run(JobKind::Link, vec![t.p("a.txt")], Some(t.p("out")));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert_eq!(t.read("out/link to a.txt"), "A");
        run(JobKind::Link, vec![t.p("a.txt")], Some(t.p("out")));
        let islink = |r: &str| fs::symlink_metadata(t.p(r)).map(|m| m.file_type().is_symlink()).unwrap_or(false);
        assert!(islink("out/link to a (another).txt") || islink("out/link to a.txt (another)"));
    }

    #[test]
    fn trash_goes_to_trash_or_asks() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let t = Tmp::new();
        let name = format!("lunar-test-trashme-{}.txt", std::process::id());
        let a = t.write(&name, "x");
        answer(Choice::Cancel, false);
        let j = run(JobKind::Trash, vec![a.clone()], None);
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert!(!a.exists());
        let trash = gio::File::for_uri("trash:///");
        if let Ok(en) = trash.enumerate_children("standard::name,trash::orig-path", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
            for info in en.flatten() {
                let orig = info.attribute_byte_string("trash::orig-path").map(|s| s.to_string()).unwrap_or_default();
                if orig.ends_with(&name) {
                    let _ = trash.child(info.name()).delete(gio::Cancellable::NONE);
                }
            }
        }
    }

    #[test]
    fn extracts_an_archive_job() {
        let _s = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        if crate::model::which("zip").is_none() || !["unzip", "bsdtar", "7z", "7zz"].iter().any(|p| crate::model::which(p).is_some()) {
            return;
        }
        let t = Tmp::new();
        t.write("in/hello.txt", "hi");
        let zip = t.p("hello.zip");
        let ok = std::process::Command::new("zip")
            .arg("-q")
            .arg(&zip)
            .arg("hello.txt")
            .current_dir(t.p("in"))
            .status()
            .unwrap()
            .success();
        assert!(ok, "zip command failed");
        answer(Choice::Cancel, false);
        let out = t.p("out");
        let j = run(JobKind::Extract, vec![zip], Some(out.clone()));
        assert_eq!(j.state(), State::Done, "{:?}", errors(&j));
        assert_eq!(t.read("out/hello.txt"), "hi");
        assert_eq!(j.p.lock().unwrap().results, vec![out]);
    }

    #[test]
    fn extract_progress_can_be_known_or_pulse() {
        let job = Arc::new(Job {
            id: 0,
            win: 0,
            kind: JobKind::Extract,
            sources: vec![PathBuf::from("archive.zip")],
            dest: None,
            op: None,
            cancel: gio::Cancellable::new(),
            p: Mutex::new(Prog::default()),
            state: Mutex::new(State::Running),
            started: Instant::now() - Duration::from_millis(600),
            last_tick: Mutex::new(Instant::now()),
        });
        let (ratio, known) = job.progress();
        assert!(!known, "no total yet -> pulse");
        assert!(ratio > 0.0 && ratio <= 1.0, "{ratio}");
        job.p.lock().unwrap().pct = Some(0.42);
        assert_eq!(job.progress(), (0.42, true));
        job.p.lock().unwrap().pct = None;
        job.p.lock().unwrap().total = 100;
        job.p.lock().unwrap().done = 25;
        assert_eq!(job.progress(), (0.25, true));
    }
}
