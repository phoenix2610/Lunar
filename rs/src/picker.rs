//! File picking: what a picker window is asked for (open files, save one, choose a folder), the
//! file-type filters it applies, and how a click on Open / Save turns into an answer. Requests come
//! from `--pick-folder` and from the FileChooser portal (see portal.rs); the window side lives in
//! win.rs (`pick_bar`, `pick_choose`).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::model::Entry;

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    /// Choose one folder.
    Folder,
    /// Choose existing files.
    Open { multiple: bool },
    /// Name a new file (`name` is the suggestion).
    Save { name: String },
    /// Choose the folder several named files are saved into.
    SaveFiles { names: Vec<String> },
}

/// One entry of the file-type dropdown ("Images", "All files"): globs and/or MIME types.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub name: String,
    pub globs: Vec<String>,
    pub mimes: Vec<String>,
}

impl Filter {
    /// `mime` is only computed when a MIME pattern needs it.
    pub fn matches(&self, name: &str, mime: impl FnOnce() -> String) -> bool {
        if self.globs.iter().any(|g| glob_match(g, name)) {
            return true;
        }
        if self.mimes.is_empty() {
            return false;
        }
        let m = mime();
        self.mimes.iter().any(|p| mime_match(p, &m))
    }
}

/// The answer: chosen paths, and which filter was showing (the portal reports it back).
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub paths: Vec<PathBuf>,
    pub filter: Option<usize>,
}

pub struct Pick {
    pub mode: Mode,
    pub title: String,
    pub accept: String,
    pub filters: Vec<Filter>,
    pub current: Cell<usize>,
    /// The name field in Save mode, once the window has built it.
    pub name: RefCell<Option<gtk::Entry>>,
    done: RefCell<Option<Box<dyn FnOnce(Option<Picked>)>>>,
}

impl Pick {
    pub fn new(mode: Mode, title: &str, accept: Option<&str>, filters: Vec<Filter>, current: usize, done: Box<dyn FnOnce(Option<Picked>)>) -> Rc<Pick> {
        let accept = accept.filter(|a| !a.trim().is_empty()).map(|a| a.replace('_', "")).unwrap_or_else(|| default_accept(&mode).into());
        let title = if title.trim().is_empty() { default_title(&mode).to_string() } else { title.to_string() };
        let current = if current < filters.len() { current } else { 0 };
        Rc::new(Pick { mode, title, accept, filters, current: Cell::new(current), name: RefCell::new(None), done: RefCell::new(Some(done)) })
    }

    /// Deliver the answer (`None`: cancelled). Only the first call counts.
    pub fn finish(&self, r: Option<Picked>) {
        if let Some(f) = self.done.borrow_mut().take() {
            f(r);
        }
    }

    /// Whether an entry is listed: folders always (to move around), files when the mode wants
    /// files and the current filter lets them through.
    pub fn shows(&self, e: &Entry) -> bool {
        if e.is_dir {
            return true;
        }
        match self.mode {
            Mode::Folder | Mode::SaveFiles { .. } => false,
            _ => self.filters.get(self.current.get()).is_none_or(|f| f.matches(&e.name, || crate::model::mime_of(&e.path, false))),
        }
    }

    pub fn filter_index(&self) -> Option<usize> {
        (!self.filters.is_empty()).then(|| self.current.get())
    }
}

pub fn default_accept(mode: &Mode) -> &'static str {
    match mode {
        Mode::Folder => "Select",
        Mode::Open { .. } => "Open",
        Mode::Save { .. } => "Save",
        Mode::SaveFiles { .. } => "Save Here",
    }
}

fn default_title(mode: &Mode) -> &'static str {
    match mode {
        Mode::Folder => "Choose a folder",
        Mode::Open { multiple: true } => "Open files",
        Mode::Open { .. } => "Open a file",
        Mode::Save { .. } => "Save as",
        Mode::SaveFiles { .. } => "Choose where to save",
    }
}

/// What Open / Save does with the current state.
#[derive(Debug, PartialEq)]
pub enum Choice {
    Done(Vec<PathBuf>),
    /// Go into this folder instead of answering.
    Enter(PathBuf),
    /// Answer with the first list once the user agrees to replace the second.
    Confirm(Vec<PathBuf>, Vec<PathBuf>),
    Problem(String),
}

/// `cwd` is `None` in a view that isn't a real folder (Recent, search results). `sel` is the
/// selection as (path, is_dir); `typed` the name field (Save).
pub fn choose(mode: &Mode, cwd: Option<&Path>, sel: &[(PathBuf, bool)], typed: &str) -> Choice {
    let dirs: Vec<&PathBuf> = sel.iter().filter(|(_, d)| *d).map(|(p, _)| p).collect();
    let files: Vec<PathBuf> = sel.iter().filter(|(_, d)| !*d).map(|(p, _)| p.clone()).collect();
    let folder = || -> Result<PathBuf, String> {
        match (dirs.as_slice(), cwd) {
            ([d], _) if files.is_empty() => Ok((*d).clone()),
            ([], Some(c)) => Ok(c.to_path_buf()),
            ([], None) => Err("Open or select a folder".into()),
            _ => Err("Select one folder".into()),
        }
    };
    match mode {
        Mode::Folder => folder().map_or_else(Choice::Problem, |f| Choice::Done(vec![f])),
        Mode::Open { multiple } => {
            if files.is_empty() {
                return match dirs.as_slice() {
                    [d] => Choice::Enter((*d).clone()),
                    _ => Choice::Problem(if *multiple { "Select one or more files" } else { "Select a file" }.into()),
                };
            }
            if !multiple && files.len() > 1 {
                return Choice::Problem("Select just one file".into());
            }
            Choice::Done(files)
        }
        Mode::Save { .. } => {
            let typed = typed.trim();
            if typed.is_empty() {
                return Choice::Problem("Type a name for the file".into());
            }
            let target = if let Some(rest) = typed.strip_prefix("~/") {
                crate::model::home().join(rest)
            } else if typed.starts_with('/') {
                PathBuf::from(typed)
            } else {
                match cwd {
                    Some(c) => c.join(typed),
                    None => return Choice::Problem("Open a folder to save into".into()),
                }
            };
            if target.is_dir() {
                return Choice::Enter(target);
            }
            if !target.parent().is_some_and(Path::is_dir) {
                return Choice::Problem(format!("There's no folder “{}”", target.parent().map(|p| p.display().to_string()).unwrap_or_default()));
            }
            if target.symlink_metadata().is_ok() {
                return Choice::Confirm(vec![target.clone()], vec![target]);
            }
            Choice::Done(vec![target])
        }
        Mode::SaveFiles { names } => match folder() {
            Err(e) => Choice::Problem(e),
            Ok(f) => {
                let paths: Vec<PathBuf> = names.iter().map(|n| f.join(crate::model::file_name(Path::new(n)))).collect();
                let taken: Vec<PathBuf> = paths.iter().filter(|p| p.symlink_metadata().is_ok()).cloned().collect();
                if taken.is_empty() { Choice::Done(paths) } else { Choice::Confirm(paths, taken) }
            }
        },
    }
}

/// Case-insensitive shell glob: `*`, `?` and `[...]` classes (portal filters use `*.[pP][nN][gG]`
/// as well as `*.png`).
pub fn glob_match(pat: &str, name: &str) -> bool {
    let p: Vec<char> = pat.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    // Iterative matcher with backtracking to the last `*`.
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, ni));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    ni += 1;
                    continue;
                }
                '[' => {
                    if let Some((ok, len)) = class(&p[pi..], n[ni]) {
                        if ok {
                            pi += len;
                            ni += 1;
                            continue;
                        }
                    } else if n[ni] == '[' {
                        pi += 1;
                        ni += 1;
                        continue;
                    }
                }
                c if c == n[ni] => {
                    pi += 1;
                    ni += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, sn)) => {
                pi = sp + 1;
                ni = sn + 1;
                star = Some((sp, sn + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Match `c` against the `[...]` class at the start of `p`: (matched, class length), or `None`
/// if the bracket isn't closed (then it's a literal `[`).
fn class(p: &[char], c: char) -> Option<(bool, usize)> {
    let mut i = 1;
    let neg = matches!(p.get(1), Some('!') | Some('^'));
    if neg {
        i += 1;
    }
    let mut hit = false;
    let mut first = true;
    while i < p.len() {
        if p[i] == ']' && !first {
            return Some((hit != neg, i + 1));
        }
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            if p[i] <= c && c <= p[i + 2] {
                hit = true;
            }
            i += 3;
        } else {
            if p[i] == c {
                hit = true;
            }
            i += 1;
        }
        first = false;
    }
    None
}

fn mime_match(pat: &str, mime: &str) -> bool {
    let pat = pat.trim().to_ascii_lowercase();
    if pat == "*" || pat == "*/*" {
        return true;
    }
    if let Some(major) = pat.strip_suffix("/*") {
        return mime.split('/').next() == Some(major);
    }
    pat == mime || gtk::gio::content_type_is_a(mime, &pat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("*.png", "Shot.PNG"));
        assert!(glob_match("*.[pP][nN][gG]", "a.png"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("report-??.pdf", "report-07.pdf"));
        assert!(!glob_match("report-??.pdf", "report-7.pdf"));
        assert!(glob_match("*.tar.*", "x.tar.gz"));
        assert!(!glob_match("*.png", "a.png.txt"));
        assert!(glob_match("[!a]*", "b.txt") && !glob_match("[!a]*", "a.txt"));
        assert!(glob_match("[a-c]?", "b9"));
        assert!(glob_match("a[b", "a[b"), "an unclosed bracket is literal");
    }

    #[test]
    fn filters() {
        let images = Filter { name: "Images".into(), globs: vec![], mimes: vec!["image/*".into()] };
        assert!(images.matches("x", || "image/png".into()));
        assert!(!images.matches("x", || "video/mp4".into()));
        let pdf = Filter { name: "PDF".into(), globs: vec!["*.pdf".into()], mimes: vec![] };
        assert!(pdf.matches("A.PDF", || panic!("no MIME lookup when a glob decides")));
        assert!(!pdf.matches("a.txt", String::new));
        let text = Filter { name: "Text".into(), globs: vec![], mimes: vec!["text/plain".into()] };
        assert!(text.matches("notes.md", || "text/markdown".into()), "subtypes count");
    }

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("lunar-pick-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), "a").unwrap();
        std::fs::write(d.join("b.txt"), "b").unwrap();
        d
    }

    #[test]
    fn open_and_folder_choices() {
        let d = tmp();
        let (a, b, sub) = ((d.join("a.txt"), false), (d.join("b.txt"), false), (d.join("sub"), true));
        let one = Mode::Open { multiple: false };
        let many = Mode::Open { multiple: true };
        assert_eq!(choose(&one, Some(&d), &[a.clone()], ""), Choice::Done(vec![a.0.clone()]));
        assert_eq!(choose(&one, Some(&d), &[a.clone(), b.clone()], ""), Choice::Problem("Select just one file".into()));
        assert_eq!(choose(&many, Some(&d), &[a.clone(), b.clone(), sub.clone()], ""), Choice::Done(vec![a.0.clone(), b.0.clone()]));
        assert_eq!(choose(&one, Some(&d), &[sub.clone()], ""), Choice::Enter(sub.0.clone()));
        assert!(matches!(choose(&one, None, &[], ""), Choice::Problem(_)));
        // Folder: the selected folder, else the one that's open; files don't count.
        assert_eq!(choose(&Mode::Folder, Some(&d), &[sub.clone()], ""), Choice::Done(vec![sub.0.clone()]));
        assert_eq!(choose(&Mode::Folder, Some(&d), &[], ""), Choice::Done(vec![d.clone()]));
        assert!(matches!(choose(&Mode::Folder, None, &[], ""), Choice::Problem(_)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_choices() {
        let d = tmp();
        let save = Mode::Save { name: String::new() };
        assert_eq!(choose(&save, Some(&d), &[], "new.txt"), Choice::Done(vec![d.join("new.txt")]));
        assert_eq!(choose(&save, Some(&d), &[], "a.txt"), Choice::Confirm(vec![d.join("a.txt")], vec![d.join("a.txt")]));
        assert_eq!(choose(&save, Some(&d), &[], "sub"), Choice::Enter(d.join("sub")));
        assert_eq!(choose(&save, None, &[], "x.txt"), Choice::Problem("Open a folder to save into".into()));
        let abs = d.join("sub/x.txt");
        assert_eq!(choose(&save, None, &[], abs.to_str().unwrap()), Choice::Done(vec![abs]));
        assert!(matches!(choose(&save, Some(&d), &[], "  "), Choice::Problem(_)));
        assert!(matches!(choose(&save, Some(&d), &[], "nope/x.txt"), Choice::Problem(_)));
        let many = Mode::SaveFiles { names: vec!["a.txt".into(), "c.txt".into()] };
        assert_eq!(choose(&many, Some(&d), &[], ""), Choice::Confirm(vec![d.join("a.txt"), d.join("c.txt")], vec![d.join("a.txt")]));
        let _ = std::fs::remove_dir_all(&d);
    }
}
