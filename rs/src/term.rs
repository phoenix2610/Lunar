
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_long, c_void, CString};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::glib;
use gtk::glib::translate::{from_glib_none, ToGlibPtr};
use gtk::pango;
use gtk::prelude::*;

use crate::draw::{Pt, G_TERM};
use crate::model;
use crate::theme::*;

type W = *mut gtk::ffi::GtkWidget;
type Rgba = gdk::ffi::GdkRGBA;
type SpawnCb = unsafe extern "C" fn(W, c_int, *mut glib::ffi::GError, *mut c_void);

pub struct Vte {
    _lib: libloading::Library,
    new: unsafe extern "C" fn() -> W,
    set_font: unsafe extern "C" fn(W, *const pango::ffi::PangoFontDescription),
    set_colors: unsafe extern "C" fn(W, *const Rgba, *const Rgba, *const Rgba, usize),
    set_color_cursor: unsafe extern "C" fn(W, *const Rgba),
    set_color_cursor_fg: unsafe extern "C" fn(W, *const Rgba),
    set_color_hl: unsafe extern "C" fn(W, *const Rgba),
    set_color_hl_fg: unsafe extern "C" fn(W, *const Rgba),
    set_clear_bg: Option<unsafe extern "C" fn(W, glib::ffi::gboolean)>,
    set_blink: unsafe extern "C" fn(W, c_int),
    set_shape: unsafe extern "C" fn(W, c_int),
    set_scrollback: unsafe extern "C" fn(W, c_long),
    set_autohide: unsafe extern "C" fn(W, glib::ffi::gboolean),
    spawn: unsafe extern "C" fn(
        W,
        c_int,
        *const c_char,
        *mut *mut c_char,
        *mut *mut c_char,
        c_int,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        c_int,
        *mut c_void,
        Option<SpawnCb>,
        *mut c_void,
    ),
    feed_child: unsafe extern "C" fn(W, *const c_char, isize),
    has_selection: unsafe extern "C" fn(W) -> glib::ffi::gboolean,
    copy_format: unsafe extern "C" fn(W, c_int),
    paste: unsafe extern "C" fn(W),
    select_all: unsafe extern "C" fn(W),
    reset: unsafe extern "C" fn(W, glib::ffi::gboolean, glib::ffi::gboolean),
    get_pty: unsafe extern "C" fn(W) -> *mut c_void,
    pty_fd: unsafe extern "C" fn(*mut c_void) -> c_int,
}

fn load_vte() -> Option<Vte> {
    unsafe {
        let lib = libloading::Library::new("libvte-2.91.so.0").ok()?;
        macro_rules! f {
            ($n:literal) => {
                *lib.get(concat!($n, "\0").as_bytes()).ok()?
            };
        }
        let set_clear_bg = lib.get(b"vte_terminal_set_clear_background\0").ok().map(|s| *s);
        Some(Vte {
            new: f!("vte_terminal_new"),
            set_font: f!("vte_terminal_set_font"),
            set_colors: f!("vte_terminal_set_colors"),
            set_color_cursor: f!("vte_terminal_set_color_cursor"),
            set_color_cursor_fg: f!("vte_terminal_set_color_cursor_foreground"),
            set_color_hl: f!("vte_terminal_set_color_highlight"),
            set_color_hl_fg: f!("vte_terminal_set_color_highlight_foreground"),
            set_clear_bg,
            set_blink: f!("vte_terminal_set_cursor_blink_mode"),
            set_shape: f!("vte_terminal_set_cursor_shape"),
            set_scrollback: f!("vte_terminal_set_scrollback_lines"),
            set_autohide: f!("vte_terminal_set_mouse_autohide"),
            spawn: f!("vte_terminal_spawn_async"),
            feed_child: f!("vte_terminal_feed_child"),
            has_selection: f!("vte_terminal_get_has_selection"),
            copy_format: f!("vte_terminal_copy_clipboard_format"),
            paste: f!("vte_terminal_paste_clipboard"),
            select_all: f!("vte_terminal_select_all"),
            reset: f!("vte_terminal_reset"),
            get_pty: f!("vte_terminal_get_pty"),
            pty_fd: f!("vte_pty_get_fd"),
            _lib: lib,
        })
    }
}

thread_local! {
    static VTE: Option<&'static Vte> = load_vte().map(|v| &*Box::leak(Box::new(v)));
}

fn rgba(c: Col, a: f64) -> Rgba {
    let (r, g, b) = c.rgb();
    Rgba { red: r, green: g, blue: b, alpha: a }
}

pub struct Hooks {
    pub cwd: Box<dyn Fn() -> PathBuf>,
    pub read_clip_files: Box<dyn Fn(Box<dyn FnOnce(Option<Vec<PathBuf>>)>)>,
    pub popup: Box<dyn Fn(&gtk::Menu, &gdk::EventButton)>,
}

pub struct Term {
    pub panel: gtk::Box,
    pub term: RefCell<Option<gtk::Widget>>,
    pub pid: Rc<Cell<i32>>,
    pub last_cwd: RefCell<Option<PathBuf>>,
    shell: String,
    hooks: Hooks,
    tried: Cell<bool>,
}

impl Term {
    pub fn new(hooks: Hooks) -> Rc<Term> {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.set_size_request(-1, 110);
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/bash".into());
        let t = Rc::new(Term {
            panel,
            term: RefCell::new(None),
            pid: Rc::new(Cell::new(0)),
            last_cwd: RefCell::new(None),
            shell,
            hooks,
            tried: Cell::new(false),
        });
        let w = Rc::downgrade(&t);
        t.panel.connect_draw(move |p, cr| {
            if let Some(t) = w.upgrade() {
                t.draw(p, cr);
            }
            glib::Propagation::Proceed
        });
        t
    }

    pub fn vte() -> Option<&'static Vte> {
        VTE.with(|v| *v)
    }

    pub fn available(&self) -> bool {
        self.term.borrow().is_some()
    }

    fn raw(&self) -> Option<W> {
        self.term.borrow().as_ref().map(|w| w.to_glib_none().0)
    }

    pub fn ensure(self: &Rc<Self>) {
        self.ensure_at(None);
    }

    /// Create the embedded terminal once, starting its shell in the requested
    /// directory (rather than the active file pane if they differ).
    pub fn ensure_at(self: &Rc<Self>, cwd: Option<&Path>) -> bool {
        if self.tried.replace(true) {
            return false;
        }
        let Some(v) = Term::vte() else {
            let filler = gtk::Box::new(gtk::Orientation::Vertical, 0);
            self.panel.pack_start(&filler, true, true, 0);
            filler.show();
            return false;
        };
        unsafe {
            let raw = (v.new)();
            let w: gtk::Widget = from_glib_none(raw);
            let font = pango::FontDescription::from_string(&format!("{NERD} 10.5"));
            (v.set_font)(raw, font.to_glib_none().0);
            let pal: Vec<Rgba> = TERM_PALETTE.iter().map(|c| rgba(*c, 1.0)).collect();
            (v.set_colors)(raw, &rgba(TERM_FG, 1.0), &rgba(GLASS, 0.0), pal.as_ptr(), pal.len());
            (v.set_color_cursor)(raw, &rgba(ACC, 1.0));
            (v.set_color_cursor_fg)(raw, &rgba(GLASS, 1.0));
            (v.set_color_hl)(raw, &rgba(ACC, 0.30));
            (v.set_color_hl_fg)(raw, &rgba(T1, 1.0));
            if let Some(f) = v.set_clear_bg {
                f(raw, 0);
            }
            (v.set_blink)(raw, 1);
            (v.set_shape)(raw, 1);
            (v.set_scrollback)(raw, 10000);
            (v.set_autohide)(raw, 1);
            w.set_margin_start(16);
            w.set_margin_end(12);
            w.set_margin_top(32);
            w.set_margin_bottom(8);
            *self.term.borrow_mut() = Some(w.clone());
        }
        let me = Rc::downgrade(self);
        w_connect_exit(self, &me);
        {
            let me = me.clone();
            self.term.borrow().as_ref().unwrap().connect_button_press_event(move |_, ev| {
                if ev.button() != 3 {
                    return glib::Propagation::Proceed;
                }
                if let Some(t) = me.upgrade() {
                    t.menu(ev);
                }
                glib::Propagation::Stop
            });
        }
        let w = self.term.borrow().clone().unwrap();
        let tl = gtk::TargetList::new(&[]);
        tl.add_uri_targets(0);
        tl.add_text_targets(1);
        w.drag_dest_set(gtk::DestDefaults::ALL, &[], gdk::DragAction::COPY | gdk::DragAction::LINK);
        w.drag_dest_set_target_list(Some(&tl));
        {
            let me = me.clone();
            w.connect_drag_data_received(move |w, _ctx, _x, _y, data, info, _t| {
                let Some(t) = me.upgrade() else { return };
                if info == 0 {
                    let paths: Vec<String> = data
                        .uris()
                        .iter()
                        .map(|u| gtk::gio::File::for_uri(u).path().map(|p| p.display().to_string()).unwrap_or_else(|| u.to_string()))
                        .collect();
                    if !paths.is_empty() {
                        t.send(&(paths.iter().map(|p| crate::sys::quote(p)).collect::<Vec<_>>().join(" ") + " "));
                    }
                } else if let Some(s) = data.text() {
                    t.send(&s);
                }
                w.grab_focus();
            });
        }
        self.panel.pack_start(&w, true, true, 0);
        w.show();
        let cwd = cwd.map(Path::to_path_buf).unwrap_or_else(|| (self.hooks.cwd)());
        self.spawn(&cwd);
        true
    }

    pub fn spawn(&self, cwd: &Path) {
        let (Some(v), Some(raw)) = (Term::vte(), self.raw()) else { return };
        let wd = CString::new(cwd.as_os_str().as_encoded_bytes()).unwrap_or_default();
        let sh = CString::new(self.shell.clone()).unwrap_or_default();
        let env = CString::new("LUNAR=1").unwrap();
        let mut argv = [sh.as_ptr() as *mut c_char, std::ptr::null_mut()];
        let mut envv = [env.as_ptr() as *mut c_char, std::ptr::null_mut()];
        let pid = Box::into_raw(Box::new(self.pid.clone())) as *mut c_void;
        unsafe extern "C" fn done(_t: W, pid: c_int, err: *mut glib::ffi::GError, data: *mut c_void) {
            let slot = Box::from_raw(data as *mut Rc<Cell<i32>>);
            if err.is_null() && pid > 0 {
                slot.set(pid);
            }
        }
        unsafe {
            (v.spawn)(raw, 0, wd.as_ptr(), argv.as_mut_ptr(), envv.as_mut_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), -1, std::ptr::null_mut(), Some(done), pid);
        }
        *self.last_cwd.borrow_mut() = Some(cwd.to_path_buf());
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = self.pid.get();
        if pid <= 0 {
            return None;
        }
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    pub fn shell_idle(&self) -> bool {
        let (Some(v), Some(raw)) = (Term::vte(), self.raw()) else { return false };
        unsafe {
            let pty = (v.get_pty)(raw);
            if pty.is_null() {
                return false;
            }
            let fd = (v.pty_fd)(pty);
            fd >= 0 && libc::tcgetpgrp(fd) == self.pid.get()
        }
    }

    pub fn send(&self, s: &str) {
        let (Some(v), Some(raw)) = (Term::vte(), self.raw()) else { return };
        unsafe { (v.feed_child)(raw, s.as_ptr() as *const c_char, s.len() as isize) };
    }

    pub fn has_selection(&self) -> bool {
        let (Some(v), Some(raw)) = (Term::vte(), self.raw()) else { return false };
        unsafe { (v.has_selection)(raw) != 0 }
    }

    pub fn copy(&self) {
        let (Some(v), Some(raw)) = (Term::vte(), self.raw()) else { return };
        if self.has_selection() {
            unsafe { (v.copy_format)(raw, 1) };
        }
    }

    pub fn paste(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        (self.hooks.read_clip_files)(Box::new(move |paths| {
            let Some(t) = me.upgrade() else { return };
            match paths {
                Some(p) if !p.is_empty() => {
                    t.send(&(p.iter().map(|p| crate::sys::quote_path(p)).collect::<Vec<_>>().join(" ") + " "));
                }
                _ => {
                    if let (Some(v), Some(raw)) = (Term::vte(), t.raw()) {
                        unsafe { (v.paste)(raw) };
                    }
                }
            }
        }));
    }

    pub fn select_all(&self) {
        if let (Some(v), Some(raw)) = (Term::vte(), self.raw()) {
            unsafe { (v.select_all)(raw) };
        }
    }

    pub fn reset(&self) {
        if let (Some(v), Some(raw)) = (Term::vte(), self.raw()) {
            unsafe { (v.reset)(raw, 1, 1) };
        }
    }

    pub fn has_focus(&self) -> bool {
        self.term.borrow().as_ref().map(|w| w.has_focus()).unwrap_or(false)
    }

    pub fn grab_focus(&self) {
        if let Some(w) = self.term.borrow().as_ref() {
            w.grab_focus();
        }
    }

    fn menu(self: &Rc<Self>, ev: &gdk::EventButton) {
        let m = gtk::Menu::new();
        m.style_context().add_class("context-menu");
        let me = Rc::downgrade(self);
        let item = |label: &str, icon: &str, accel: Option<&str>, ok: bool, f: Box<dyn Fn(&Rc<Term>)>| {
            let me = me.clone();
            let mi = crate::win::menu_item(label, Some(icon), accel, ok, Box::new(move || {
                if let Some(t) = me.upgrade() {
                    f(&t);
                }
            }));
            m.append(&mi);
        };
        item("Copy", "edit-copy", Some("Ctrl+Shift+C"), self.has_selection(), Box::new(|t| t.copy()));
        item("Paste", "edit-paste", Some("Ctrl+Shift+V"), true, Box::new(|t| t.paste()));
        item("Select All", "edit-select-all", None, true, Box::new(|t| t.select_all()));
        m.append(&gtk::SeparatorMenuItem::new());
        item("Clear", "edit-clear", None, true, Box::new(|t| {
            t.reset();
            t.send("\x0c");
        }));
        (self.hooks.popup)(&m, ev);
    }

    fn draw(&self, p: &gtk::Box, cr: &gtk::cairo::Context) {
        let w = p.allocated_width() as f64;
        let h = p.allocated_height() as f64;
        let pt = Pt::new(cr);
        pt.glyph(18.0, 6.0, G_TERM, IC_TEAL, 15.0).vbox(22.0).go();
        let (tw, _) = pt.text(32.0, 6.0, "Terminal").col(T1).px(12.5).wt(600).vbox(22.0).go();
        let shell = model::file_name(Path::new(&self.shell));
        let cwd = self.cwd().map(|c| model::pretty(&c)).unwrap_or_default();
        let info = format!("{shell}  ·  {cwd}");
        pt.text(32.0 + tw + 10.0, 6.0, &info).col(T3).px(12.0).vbox(22.0).maxw((w * 0.5).max(40.0)).go();
        pt.text(w - 16.0, 6.0, "F4 cd here  ·  Ctrl+Shift+C / V  ·  F12 hide").col(T3).px(11.5).right().vbox(22.0).go();
        if self.tried.get() && self.term.borrow().is_none() {
            pt.text(w / 2.0, h / 2.0 - 16.0, "The terminal needs vte3").col(AMBER).px(13.0).wt(600).center().go();
            pt.text(w / 2.0, h / 2.0 + 6.0, "sudo pacman -S vte3   — then relaunch").col(T2).px(12.0).font(MONO).center().go();
        }
    }
}

fn w_connect_exit(t: &Rc<Term>, me: &std::rc::Weak<Term>) {
    let me = me.clone();
    let w = t.term.borrow().clone().unwrap();
    w.connect_local("child-exited", false, move |_| {
        if let Some(t) = me.upgrade() {
            t.pid.set(0);
            let me = Rc::downgrade(&t);
            glib::timeout_add_local_once(Duration::from_millis(350), move || {
                if let Some(t) = me.upgrade() {
                    t.reset();
                    let cwd = (t.hooks.cwd)();
                    t.spawn(&cwd);
                }
            });
        }
        None
    });
}
