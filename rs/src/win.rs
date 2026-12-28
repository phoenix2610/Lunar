
use std::cell::{Cell, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::gdk_pixbuf::Pixbuf;
use gtk::gio;
use gtk::glib;
use gtk::pango;
use gtk::prelude::*;

use crate::archive;
use crate::dialogs;
use crate::draw::{self, Hl, Pic};
use crate::fileops::{self as fo, Job, JobKind, State};
use crate::media;
use crate::model::{self, file_name, parent, plural, pretty, Device, Disk, Entry, Git, Kind};
use crate::sys::{self, cfg_get, cfg_set, Cloud, NetMount};
use crate::term::{Hooks, Term};
use crate::theme::*;

pub const TAB_H: f64 = 42.0;
pub const ADDR_H: f64 = 50.0;
pub const CMD_H: f64 = 46.0;
pub const HEAD_H: f64 = TAB_H + ADDR_H + CMD_H;
pub const STATUS_H: f64 = 32.0;
pub const SEARCH_W: f64 = 300.0;
pub const BAND: Col = SURFACE0;
pub const BAND_A: f64 = 0.34;
pub const CAP_H: f64 = 34.0;
pub const CAP_X_W: f64 = 40.0;

pub type Rect = (f64, f64, f64, f64);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Details,
    Icons,
    Media,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Details, Mode::Icons, Mode::Media];
    pub fn key(self) -> &'static str {
        match self {
            Mode::Details => "details",
            Mode::Icons => "icons",
            Mode::Media => "media",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Details => "Details",
            Mode::Icons => "Icons",
            Mode::Media => "Videos",
        }
    }
    pub fn glyph(self) -> &'static str {
        match self {
            Mode::Details => draw::G_LIST,
            Mode::Icons => draw::G_GRID,
            Mode::Media => draw::G_FILM,
        }
    }
    pub fn from(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.key() == s)
    }
    pub fn index(self) -> usize {
        Mode::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Mtime,
    Type,
    Size,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Tab(usize),
    TabX(usize),
    NewTab,
    Nav(&'static str),
    Crumb(PathBuf),
    Chev(Option<PathBuf>),
    Hist,
    Loc,
    Cmd(&'static str),
    Sort(SortKey),
    Row(usize),
    Blank,
    Mode(Mode),
    Link,
    Job(u64),
    Place(PathBuf),
    Bookmark(PathBuf),
    Device(PathBuf),
    Eject(PathBuf),
    Net(PathBuf),
    Recent,
    Cloud(String),
    Section(&'static str),
    Props,
    Open(PathBuf),
    Child(PathBuf),
    Hero(PathBuf),
    Update,
}

#[derive(Clone, Debug)]
pub struct Virt {
    pub search: bool,
    pub q: String,
    pub root: PathBuf,
    pub busy: bool,
    pub id: u64,
}

pub struct Tab {
    pub cwd: PathBuf,
    pub all: Vec<Rc<Entry>>,
    pub view: Vec<Rc<Entry>>,
    pub sel: HashSet<PathBuf>,
    pub cursor: i64,
    pub anchor: Option<usize>,
    pub scroll: f64,
    pub err: Option<String>,
    pub filter: String,
    pub sort_key: SortKey,
    pub sort_rev: bool,
    pub saved_sort: Option<(SortKey, bool)>,
    pub virt: Option<Virt>,
    pub history: Vec<PathBuf>,
    pub hpos: i64,
    pub git: Git,
    pub disk: Option<Disk>,
    pub keep: Option<String>,
    pub pane: bool,
}

impl Tab {
    fn blank(path: PathBuf) -> Tab {
        Tab {
            history: vec![path.clone()],
            hpos: 0,
            cwd: path,
            all: vec![],
            view: vec![],
            sel: HashSet::new(),
            cursor: -1,
            anchor: None,
            scroll: 0.0,
            err: None,
            filter: String::new(),
            sort_key: SortKey::Name,
            sort_rev: false,
            saved_sort: None,
            virt: None,
            git: Git::default(),
            disk: None,
            keep: None,
            pane: false,
        }
    }
}

#[derive(Default)]
pub struct PaneView {
    pub tab: usize,
    pub hits: Vec<(Hit, Rect)>,
    pub hover: Option<Hit>,
    pub lay: Option<Lay>,
    pub auto: Option<((PathBuf, usize, usize), Mode)>,
    pub mouse: (f64, f64),
    pub scrub_k: Option<i64>,
    pub press: Option<(f64, f64, usize)>,
    pub drop_row: Option<usize>,
    pub reveal: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Lay {
    pub mode: Mode,
    pub x0: f64,
    pub ay: f64,
    pub ah: f64,
    pub rh: f64,
    pub ch: f64,
    pub cols: usize,
    pub cw: f64,
    pub gap: f64,
    pub pad: f64,
    pub bx: f64,
}

pub enum PvKind {
    Loading,
    Multi(Vec<Rc<Entry>>),
    Dir { kids: Vec<Rc<Entry>>, nd: usize, nf: usize, bytes: u64 },
    Image { pic: Option<Rc<Pic>>, dims: Option<(i32, i32)> },
    Thumb(Rc<Pic>),
    Text { lines: Vec<String>, truncated: bool, mode: Hl, hl: RefCell<HashMap<usize, String>> },
    Binary,
    Video,
    Audio,
    Error(String),
}

pub struct Pv {
    pub e: Option<Rc<Entry>>,
    pub kind: PvKind,
    pub desc: String,
    pub target: Option<String>,
    pub created: Option<i64>,
}

#[derive(Default, Clone, PartialEq)]
pub struct Badges {
    pub downloads: usize,
    pub trash: usize,
    pub recent: usize,
    pub windows: HashSet<String>,
}

pub struct S {
    pub tabs: Vec<Tab>,
    pub tab: usize,
    pub closed: Vec<PathBuf>,
    pub search_gen: u64,
    pub places: Vec<(String, PathBuf, &'static str)>,
    pub bookmarks: Vec<(String, PathBuf)>,
    pub devices: Vec<Device>,
    pub network: Vec<NetMount>,
    pub cloud: Vec<Cloud>,
    pub special: HashMap<PathBuf, &'static str>,
    pub badges: Badges,
    pub icons: HashMap<String, Option<gtk::cairo::Surface>>,
    pub pv: Option<Pv>,
    pub pv_scroll: f64,
    pub pv_max: f64,
    pub pv_gen: u64,
    pub pv_codebox: Option<Rect>,
    pub toast: Option<(String, Col, Instant)>,
    pub hover: Option<Hit>,
    pub hits: Vec<(Hit, Rect)>,
    pub lay: Option<Lay>,
    pub reveal: bool,
    pub auto: Option<((PathBuf, usize, usize), Mode)>,
    pub cut: HashSet<PathBuf>,
    pub mouse: (f64, f64),
    pub kbd: bool,
    pub scrub_k: Option<i64>,
    pub crumb_field: Option<Rect>,
    pub press: Option<(f64, f64, usize)>,
    pub drop_row: Option<usize>,
    pub clip: Option<(Vec<PathBuf>, bool)>,
    pub can_paste: bool,
    pub menu: Option<gtk::Menu>,
    pub pv_w: i32,
    pub side_w: i32,
    pub split_done: bool,
    pub pick: Option<Rc<crate::picker::Pick>>,
    pub user: String,
    pub canvas_focus: bool,
    pub other: Option<PaneView>,
    pub quiet_sel: bool,
}

impl S {
    fn swap_view(&mut self) {
        let Some(mut o) = self.other.take() else { return };
        std::mem::swap(&mut self.tab, &mut o.tab);
        std::mem::swap(&mut self.hits, &mut o.hits);
        std::mem::swap(&mut self.hover, &mut o.hover);
        std::mem::swap(&mut self.lay, &mut o.lay);
        std::mem::swap(&mut self.auto, &mut o.auto);
        std::mem::swap(&mut self.mouse, &mut o.mouse);
        std::mem::swap(&mut self.scrub_k, &mut o.scrub_k);
        std::mem::swap(&mut self.press, &mut o.press);
        std::mem::swap(&mut self.drop_row, &mut o.drop_row);
        std::mem::swap(&mut self.reveal, &mut o.reveal);
        self.other = Some(o);
    }
    pub fn other_tab(&self) -> Option<usize> {
        self.other.as_ref().map(|o| o.tab)
    }
    pub fn t(&self) -> &Tab {
        &self.tabs[self.tab]
    }
    pub fn tm(&mut self) -> &mut Tab {
        let i = self.tab;
        &mut self.tabs[i]
    }
    pub fn current(&self) -> Option<Rc<Entry>> {
        let t = self.t();
        (t.cursor >= 0).then(|| t.view.get(t.cursor as usize).cloned()).flatten()
    }
    pub fn selection(&self) -> Vec<Rc<Entry>> {
        let t = self.t();
        if t.sel.is_empty() {
            return vec![];
        }
        t.view.iter().filter(|e| t.sel.contains(&e.path)).cloned().collect()
    }
    pub fn targets(&self) -> Vec<Rc<Entry>> {
        let s = self.selection();
        if !s.is_empty() {
            return s;
        }
        self.current().into_iter().collect()
    }
    pub fn busy(&self) -> bool {
        self.t().virt.as_ref().map(|v| v.busy).unwrap_or(false)
    }
    pub fn view_key(&self) -> String {
        match &self.t().virt {
            Some(v) => if v.search { "::search".into() } else { "::recent".into() },
            None => self.t().cwd.display().to_string(),
        }
    }
    pub fn mode(&mut self) -> Mode {
        let k = self.view_key();
        let m = cfg_get(|c| c.views.iter().find(|(p, _)| *p == k).and_then(|(_, m)| Mode::from(m)));
        m.unwrap_or_else(|| self.auto_mode())
    }
    pub fn auto_mode(&mut self) -> Mode {
        if self.t().virt.is_some() {
            return Mode::Details;
        }
        let t = self.t();
        let key = (t.cwd.clone(), t.all.as_ptr() as usize, t.all.len());
        if let Some((k, m)) = &self.auto {
            if *k == key {
                return *m;
            }
        }
        let files: Vec<&Rc<Entry>> = t.all.iter().filter(|e| !e.is_dir && !e.hidden).collect();
        let nv = files.iter().filter(|e| e.kind == Kind::Video).count();
        let ni = files.iter().filter(|e| e.kind == Kind::Img).count();
        let vids = glib::user_special_dir(glib::UserDirectory::Videos);
        let n = files.len() as f64;
        let m = if (nv > 0 && vids.as_deref() == Some(t.cwd.as_path())) || (nv >= 3 && nv as f64 >= 0.5 * n) {
            Mode::Media
        } else if ni >= 4 && ni as f64 >= 0.6 * n {
            Mode::Icons
        } else {
            Mode::Details
        };
        self.auto = Some((key, m));
        m
    }
    pub fn rebuild(&mut self, keep: Option<&str>, select: bool) {
        let hidden = cfg_get(|c| c.hidden);
        let pick = self.pick.clone();
        let t = self.tm();
        let f = t.filter.to_lowercase();
        let items: Vec<Rc<Entry>> =
            t.all.iter().filter(|e| (hidden || !e.hidden) && (f.is_empty() || e.name.to_lowercase().contains(&f))).cloned().collect();
        let items: Vec<Rc<Entry>> = match &pick {
            Some(p) => items.into_iter().filter(|e| p.shows(e)).collect(),
            None => items,
        };
        let (k, rev) = (t.sort_key, t.sort_rev);
        let name = |a: &Entry, b: &Entry| model::natural_cmp(&a.name, &b.name);
        let cmp = |a: &Rc<Entry>, b: &Rc<Entry>, dirs: bool| -> std::cmp::Ordering {
            let o = match (k, dirs) {
                (SortKey::Size, false) => a.size.cmp(&b.size),
                (SortKey::Mtime, _) => a.mtime.cmp(&b.mtime),
                (SortKey::Type, false) => model::type_label(a).to_lowercase().cmp(&model::type_label(b).to_lowercase()).then_with(|| name(a, b)),
                _ => name(a, b),
            };
            if rev { o.reverse() } else { o }
        };
        let (mut dirs, mut files): (Vec<_>, Vec<_>) = items.into_iter().partition(|e| e.is_dir);
        dirs.sort_by(|a, b| cmp(a, b, true));
        files.sort_by(|a, b| cmp(a, b, false));
        dirs.extend(files);
        t.view = dirs;
        let idx = keep.and_then(|kn| t.view.iter().position(|e| e.name == kn));
        t.cursor = idx.map(|i| i as i64).unwrap_or(if t.view.is_empty() { -1 } else { 0 });
        if select {
            if let Some(i) = idx {
                t.sel = HashSet::from([t.view[i].path.clone()]);
            }
        }
        t.anchor = (t.cursor >= 0).then_some(t.cursor as usize);
    }
    pub fn apply_reveal(&mut self) {
        let Some(l) = self.lay else { return };
        if self.t().cursor < 0 || !self.reveal {
            return;
        }
        self.reveal = false;
        let t = self.tm();
        let top = l.pad + (t.cursor as usize / l.cols) as f64 * l.rh;
        let bot = top + l.ch;
        if top - l.pad < t.scroll {
            t.scroll = (top - l.pad).max(0.0);
        } else if bot + l.pad > t.scroll + l.ah {
            t.scroll = bot + l.pad - l.ah;
        }
    }
    pub fn place_of(&self, path: &Path) -> (String, &'static str, Col) {
        if let Some((lab, _, g)) = self.places.iter().find(|(_, p, _)| p == path) {
            return (lab.clone(), g, place_col(lab));
        }
        if let Some((lab, _)) = self.bookmarks.iter().find(|(_, p)| p == path) {
            return (lab.clone(), draw::G_FOLDER, FOLDER_BOT);
        }
        if let Some(d) = self.devices.iter().find(|d| d.path == path) {
            return (d.label.clone(), if d.removable { draw::G_USB } else { draw::G_DISK }, T2);
        }
        if path == Path::new("/") {
            return ("System".into(), draw::G_DISK, T2);
        }
        let n = file_name(path);
        (if n.is_empty() { path.display().to_string() } else { n }, draw::G_FOLDER, FOLDER_BOT)
    }
    pub fn tab_face(&self, i: usize) -> (String, &'static str, Col) {
        let t = &self.tabs[i];
        match &t.virt {
            Some(v) if v.search => (format!("Search: {}", v.q), draw::G_SEARCH, T2),
            Some(_) => ("Recent".into(), draw::G_RECENT, place_col("Recent")),
            None => self.place_of(&t.cwd),
        }
    }
    pub fn special(&self, e: &Entry) -> Option<&'static str> {
        if e.is_dir { self.special.get(&e.path).copied() } else { None }
    }
}

#[derive(Default)]
pub struct PaneSt {
    pub hits: Vec<(Hit, Rect)>,
    pub hover: Option<Hit>,
    pub scroll: f64,
    pub content_h: f64,
    pub hit_box: Option<Rect>,
    pub mx: f64,
    pub my: f64,
    /// Keyboard cursor (sidebar only): the row it sits on, kept by identity so it survives repaints.
    pub cursor: Option<Hit>,
    /// The scroll offset `hits` were laid out at (hit rects are in view coordinates).
    pub hits_scroll: f64,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PaneKind {
    Header,
    Side,
    Preview,
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FxArea {
    Side,
    Header,
    Canvas(usize),
}

pub const FX_HOVER_DUR: f64 = 0.16;
pub const FX_DROP_DUR: f64 = 0.24;
pub const TAB_DWELL_DUR: f64 = 0.50;

#[derive(Clone, Debug)]
pub struct TabDwell {
    pub tab: usize,
    pub start: Instant,
}

#[derive(Clone, Debug)]
pub struct FxHover {
    pub area: FxArea,
    pub hit: Hit,
    pub rect: Rect,
    pub col: Col,
    pub since: Instant,
}

#[derive(Clone, Debug)]
pub struct FxPulse {
    pub area: FxArea,
    pub rect: Rect,
    pub col: Col,
    pub since: Instant,
}

#[derive(Clone, Debug)]
pub struct DragSrcFx {
    pub pane: usize,
    pub paths: HashSet<PathBuf>,
}

#[derive(Default)]
pub struct Fx {
    pub hover: Option<FxHover>,
    pub pulse: Option<FxPulse>,
    pub src: Option<DragSrcFx>,
    pub dwell: Option<TabDwell>,
}

pub struct Pane {
    pub da: gtk::DrawingArea,
    pub st: RefCell<PaneSt>,
    pub kind: PaneKind,
}

impl Pane {
    pub fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        let mut st = self.st.borrow_mut();
        let found = st.hits.iter().rev().find(|(_, (hx, hy, hw, hh))| *hx <= x && x <= hx + hw && *hy <= y && y <= hy + hh).cloned();
        found.map(|(h, r)| {
            st.hit_box = Some(r);
            h
        })
    }
    pub fn queue_draw(&self) {
        self.da.queue_draw();
    }
    pub fn hover(&self) -> Option<Hit> {
        self.st.borrow().hover.clone()
    }
}

pub struct Win {
    pub id: u64,
    pub app: gtk::Application,
    pub window: gtk::Window,
    pub header: Rc<Pane>,
    pub side: Rc<Pane>,
    pub preview: Rc<Pane>,
    pub status: Rc<Pane>,
    pub canvases: [gtk::DrawingArea; 2],
    pub caps: [gtk::DrawingArea; 2],
    pub fx: RefCell<Fx>,
    fx_timer: RefCell<Option<glib::SourceId>>,
    pub hsplit: gtk::Paned,
    pub act: Cell<usize>,
    pub split_on: Cell<bool>,
    pub cap_hover: Cell<Option<usize>>,
    pub drag_paths: RefCell<Vec<PathBuf>>,
    pub loc: gtk::Entry,
    pub search: gtk::SearchEntry,
    pub paned: gtk::Paned,
    pub term: Rc<Term>,
    pub s: RefCell<S>,
    pub quiet: Cell<bool>,
    pub alive: Cell<bool>,
    pub clip_gen: Cell<u64>,
    pub me: RefCell<Weak<Win>>,
    timers: RefCell<(Option<glib::SourceId>, Option<glib::SourceId>)>,
    monitors: RefCell<[Option<gio::FileMonitor>; 2]>,
    dirty: RefCell<HashSet<PathBuf>>,
    clip_sig: RefCell<Option<glib::SignalHandlerId>>,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Rc<Win>>> = const { RefCell::new(Vec::new()) };
    static HOLDS: RefCell<HashMap<u64, gio::ApplicationHoldGuard>> = RefCell::new(HashMap::new());
    static CLOUD_WINDOWS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

static NEXT_WIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn windows() -> Vec<Rc<Win>> {
    WINDOWS.with(|w| w.borrow().clone())
}

pub fn win_by_id(id: u64) -> Option<Rc<Win>> {
    WINDOWS.with(|w| w.borrow().iter().find(|w| w.id == id).cloned())
}

pub enum Ic<'a> {
    No,
    Blank,
    Name(&'a str),
    G(Option<gio::Icon>),
}

pub fn menu_item_ic(label: &str, icon: Ic, accel: Option<&str>, sensitive: bool, cb: Option<Box<dyn Fn()>>) -> gtk::MenuItem {
    let mi = gtk::MenuItem::new();
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    let img = match icon {
        Ic::Name(n) => Some(Ok(gtk::Image::from_icon_name(Some(n), gtk::IconSize::Menu))),
        Ic::G(Some(g)) => Some(Ok(gtk::Image::from_gicon(&g, gtk::IconSize::Menu))),
        Ic::G(None) | Ic::Blank => Some(Err(())),
        Ic::No => None,
    };
    match img {
        Some(Ok(i)) => {
            i.set_pixel_size(16);
            bx.pack_start(&i, false, false, 0);
        }
        Some(Err(())) => {
            let sp = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            sp.set_size_request(16, 1);
            bx.pack_start(&sp, false, false, 0);
        }
        None => {}
    }
    let lab = gtk::Label::new(Some(label));
    lab.set_xalign(0.0);
    lab.set_ellipsize(pango::EllipsizeMode::Middle);
    lab.set_max_width_chars(30);
    bx.pack_start(&lab, true, true, 0);
    if let Some(a) = accel {
        let al = gtk::Label::new(Some(a));
        al.set_xalign(1.0);
        al.style_context().add_class("accel");
        bx.pack_end(&al, false, false, 0);
    }
    mi.add(&bx);
    mi.set_sensitive(sensitive);
    if let Some(cb) = cb {
        mi.connect_activate(move |_| cb());
    }
    mi
}

pub fn menu_item(label: &str, icon: Option<&str>, accel: Option<&str>, sensitive: bool, cb: Box<dyn Fn()>) -> gtk::MenuItem {
    menu_item_ic(label, icon.map(Ic::Name).unwrap_or(Ic::No), accel, sensitive, Some(cb))
}

fn sub_item(label: &str, sub: &gtk::Menu) -> gtk::MenuItem {
    let mi = menu_item_ic(label, Ic::No, None, true, None);
    mi.set_submenu(Some(sub));
    mi
}

fn dead_item(label: &str) -> gtk::MenuItem {
    menu_item_ic(label, Ic::No, None, false, None)
}

fn check_item(label: &str, checked: bool, accel: Option<&str>, sensitive: bool, cb: Box<dyn Fn()>) -> gtk::MenuItem {
    menu_item_ic(label, if checked { Ic::Name(TICK) } else { Ic::Blank }, accel, sensitive, Some(cb))
}

pub fn ctx_menu() -> gtk::Menu {
    let m = gtk::Menu::new();
    m.style_context().add_class("context-menu");
    m.set_reserve_toggle_size(false);
    m
}

const TICK: &str = "object-select-symbolic";

fn templates() -> Vec<PathBuf> {
    let Some(t) = glib::user_special_dir(glib::UserDirectory::Templates) else { return vec![] };
    if t == model::home() || !t.is_dir() {
        return vec![];
    }
    let mut v: Vec<PathBuf> = std::fs::read_dir(&t).map(|rd| rd.flatten().map(|d| d.path()).collect()).unwrap_or_default();
    v.sort_by(|a, b| file_name(a).cmp(&file_name(b)));
    v
}

fn stem(p: &Path) -> String {
    fo::split_ext(&file_name(p)).0
}

impl Win {
    pub fn st(&self) -> RefMut<'_, S> {
        self.s.borrow_mut()
    }

    fn weak(&self) -> Weak<Win> {
        self.me.borrow().clone()
    }

    pub fn cv(&self) -> &gtk::DrawingArea {
        &self.canvases[self.act.get()]
    }

    pub fn panes(&self) -> Vec<usize> {
        if self.split_on.get() { vec![0, 1] } else { vec![0] }
    }

    pub fn redraw_files(&self) {
        for k in self.panes() {
            self.canvases[k].queue_draw();
        }
        if self.split_on.get() {
            for c in &self.caps {
                c.queue_draw();
            }
        }
    }

    fn swap_panes(&self) -> bool {
        let Ok(mut s) = self.s.try_borrow_mut() else { return false };
        if s.other.is_none() {
            return false;
        }
        s.swap_view();
        self.act.set(1 - self.act.get());
        true
    }

    pub fn with_pane<R>(&self, k: usize, f: impl FnOnce() -> R) -> Option<R> {
        if self.act.get() == k {
            return Some(f());
        }
        if !self.swap_panes() {
            return None;
        }
        let r = f();
        self.swap_panes();
        Some(r)
    }

    pub fn focus_pane(self: &Rc<Self>, k: usize) {
        if self.act.get() == k || !self.swap_panes() {
            return;
        }
        self.loc.hide();
        let v = self.st().t().virt.clone();
        self.quiet.set(true);
        self.search.set_text(match &v {
            Some(v) if v.search => &v.q,
            _ => "",
        });
        self.quiet.set(false);
        self.preview.st.borrow_mut().scroll = 0.0;
        self.cv().grab_focus();
        self.schedule_preview(0);
        self.redraw();
    }

    pub fn open_split(self: &Rc<Self>, path: Option<&Path>) {
        if self.split_on.get() {
            return;
        }
        let path = path.map(Path::to_path_buf).unwrap_or_else(|| self.st().t().cwd.clone());
        let i = {
            let mut s = self.st();
            let i = s.tab + 1;
            let mut t = Tab::blank(path);
            t.pane = true;
            s.tabs.insert(i, t);
            s.other = Some(PaneView { tab: i, ..Default::default() });
            s.swap_view();
            i
        };
        self.split_on.set(true);
        self.act.set(1);
        for c in &self.caps {
            c.show();
        }
        if let Some(col) = self.canvases[1].parent() {
            col.show();
        }
        self.canvases[1].show();
        let ww = self.weak();
        glib::idle_add_local_once(move || {
            if let Some(w) = ww.upgrade() {
                w.hsplit.set_position((w.hsplit.allocated_width() / 2).max(1));
            }
        });
        self.tab_load(i);
        self.cv().grab_focus();
        self.say("split view — Tab switches pane, Shift+F5 copies across, Ctrl+\\ closes", ACC);
    }

    pub fn close_split(self: &Rc<Self>, keep: usize, remove: Option<bool>) {
        if !self.split_on.get() {
            return;
        }
        if self.act.get() != keep && !self.swap_panes() {
            return;
        }
        let gone_k = 1 - self.act.get();
        if let Some(m) = self.monitors.borrow_mut()[gone_k].take() {
            m.cancel();
        }
        if self.act.get() == 1 {
            let m = self.monitors.borrow_mut()[1].take();
            self.monitors.borrow_mut()[0] = m;
        }
        self.act.set(0);
        self.split_on.set(false);
        {
            let mut s = self.st();
            let Some(o) = s.other.take() else { return };
            s.tm().pane = false;
            let gone = o.tab;
            let rm = remove.unwrap_or_else(|| s.tabs.get(gone).map(|t| t.pane).unwrap_or(false));
            if rm && gone < s.tabs.len() && s.tabs.len() > 1 {
                let t = s.tabs.remove(gone);
                if t.virt.is_none() {
                    s.closed.push(t.cwd);
                    let k = s.closed.len().saturating_sub(20);
                    s.closed.drain(..k);
                }
                if gone < s.tab {
                    s.tab -= 1;
                }
            } else if let Some(t) = s.tabs.get_mut(gone) {
                t.keep = (t.cursor >= 0).then(|| t.view.get(t.cursor as usize).map(|e| e.name.clone())).flatten();
                t.pane = false;
                t.all = vec![];
                t.view = vec![];
            }
            s.lay = None;
            s.hover = None;
        }
        for c in &self.caps {
            c.hide();
        }
        if let Some(col) = self.canvases[1].parent() {
            col.hide();
        }
        self.canvases[0].grab_focus();
        self.schedule_preview(0);
        self.redraw();
        crate::trim_soon();
    }

    pub fn toggle_split(self: &Rc<Self>) {
        if self.split_on.get() {
            self.close_split(self.act.get(), None);
        } else {
            self.open_split(None);
        }
    }

    pub fn other_dir(&self) -> Option<PathBuf> {
        let s = self.st();
        let t = s.tabs.get(s.other_tab()?)?;
        t.virt.is_none().then(|| t.cwd.clone())
    }

    pub fn send_other(self: &Rc<Self>, mv: bool) {
        let Some(dest) = self.other_dir() else {
            self.say(if self.split_on.get() { "the other pane isn't showing a folder" } else { "split the view first — Ctrl+\\" }, AMBER);
            return;
        };
        let paths: Vec<PathBuf> = self.st().targets().iter().map(|e| e.path.clone()).collect();
        if paths.is_empty() {
            self.say("select something to send across first", AMBER);
            return;
        }
        if paths.iter().all(|p| parent(p) == dest) {
            self.say("both panes show this folder", AMBER);
            return;
        }
        self.run_job(if mv { JobKind::Move } else { JobKind::Copy }, paths, Some(dest));
    }

    pub fn cb(&self, f: impl Fn(&Rc<Win>) + 'static) -> Box<dyn Fn()> {
        let w = self.weak();
        Box::new(move || {
            if let Some(w) = w.upgrade() {
                f(&w);
            }
        })
    }

    pub fn new(app: &gtk::Application, start: (PathBuf, Option<String>), pick: Option<Rc<crate::picker::Pick>>) -> Rc<Win> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        // A picker's title ends in "— Lunar" so the compositor can float it like a dialog.
        window.set_title(&pick.as_ref().map(|p| format!("{} — Lunar", p.title)).unwrap_or_else(|| "lunar".into()));
        window.set_application(Some(app));
        window.style_context().add_class("lunar");
        let snap = std::env::var("LUNAR_SNAPSHOT").ok().filter(|s| !s.is_empty());
        let size = std::env::var("LUNAR_SIZE").ok().and_then(|s| {
            let (a, b) = s.split_once('x')?;
            Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
        });
        let (dw, dh) = size.unwrap_or(if pick.is_some() { (1240, 780) } else { (1600, 940) });
        window.set_default_size(dw, dh);
        if snap.is_some() {
            window.set_decorated(false);
        }
        window.set_size_request(760, 480);
        let icon = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
        for dir in icon.iter().flat_map(|d| [d.join("lunar.svg"), d.join("../../../lunar.svg"), d.join("../lunar.svg")]) {
            if dir.exists() {
                let _ = window.set_icon_from_file(&dir);
                break;
            }
        }
        if let Some(vis) = WidgetExt::screen(&window).and_then(|s| s.rgba_visual()) {
            window.set_visual(Some(&vis));
        }
        window.set_app_paintable(true);

        let mk_pane = |kind: PaneKind| {
            let da = gtk::DrawingArea::new();
            da.add_events(
                gdk::EventMask::POINTER_MOTION_MASK
                    | gdk::EventMask::BUTTON_PRESS_MASK
                    | gdk::EventMask::SCROLL_MASK
                    | gdk::EventMask::SMOOTH_SCROLL_MASK
                    | gdk::EventMask::LEAVE_NOTIFY_MASK,
            );
            Rc::new(Pane { da, st: RefCell::new(PaneSt::default()), kind })
        };
        let header = mk_pane(PaneKind::Header);
        header.da.set_size_request(-1, HEAD_H as i32);
        let side = mk_pane(PaneKind::Side);
        side.da.set_can_focus(true);
        let preview = mk_pane(PaneKind::Preview);
        let status = mk_pane(PaneKind::Status);
        status.da.set_size_request(-1, STATUS_H as i32);

        let loc = gtk::Entry::new();
        loc.style_context().add_class("lunar-loc");
        loc.set_halign(gtk::Align::Start);
        loc.set_valign(gtk::Align::Start);
        loc.set_no_show_all(true);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search"));
        search.style_context().add_class("lunar-search");
        search.set_halign(gtk::Align::End);
        search.set_valign(gtk::Align::Start);
        search.set_margin_top((TAB_H + (ADDR_H - 34.0) / 2.0) as i32);
        search.set_margin_end(12);
        search.set_size_request(SEARCH_W as i32, 34);

        let mk_canvas = || {
            let canvas = gtk::DrawingArea::new();
            canvas.set_can_focus(true);
            canvas.add_events(
                gdk::EventMask::POINTER_MOTION_MASK
                    | gdk::EventMask::BUTTON_PRESS_MASK
                    | gdk::EventMask::BUTTON_RELEASE_MASK
                    | gdk::EventMask::SCROLL_MASK
                    | gdk::EventMask::SMOOTH_SCROLL_MASK
                    | gdk::EventMask::LEAVE_NOTIFY_MASK
                    | gdk::EventMask::KEY_PRESS_MASK,
            );
            canvas.drag_dest_set(gtk::DestDefaults::DROP, &[], gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK);
            canvas.drag_dest_add_uri_targets();
            canvas
        };
        let canvases = [mk_canvas(), mk_canvas()];
        for da in [&header.da, &side.da] {
            da.drag_dest_set(gtk::DestDefaults::DROP, &[], gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK);
            da.drag_dest_add_uri_targets();
        }
        let mk_cap = || {
            let da = gtk::DrawingArea::new();
            da.set_size_request(-1, CAP_H as i32);
            da.add_events(gdk::EventMask::BUTTON_PRESS_MASK | gdk::EventMask::POINTER_MOTION_MASK | gdk::EventMask::LEAVE_NOTIFY_MASK);
            da.set_no_show_all(true);
            da
        };
        let caps = [mk_cap(), mk_cap()];
        let hsplit = gtk::Paned::new(gtk::Orientation::Horizontal);
        hsplit.style_context().add_class("lunar-paned");
        hsplit.style_context().add_class("lunar-split");

        let paned = gtk::Paned::new(gtk::Orientation::Vertical);
        paned.style_context().add_class("lunar-paned");

        let id = NEXT_WIN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let user = model::user_name(model::my_uid());
        let home = model::home();
        let cell: Rc<RefCell<Weak<Win>>> = Rc::new(RefCell::new(Weak::new()));
        let term = {
            let (c1, c2, c3) = (cell.clone(), cell.clone(), cell.clone());
            Term::new(Hooks {
                cwd: Box::new(move || c1.borrow().upgrade().map(|w| w.st().t().cwd.clone()).unwrap_or_else(model::home)),
                read_clip_files: Box::new(move |cb| {
                    read_clip_files(Box::new(move |paths, _cut| cb(paths)));
                    let _ = &c2;
                }),
                popup: Box::new(move |m, ev| {
                    if let Some(w) = c3.borrow().upgrade() {
                        w.popup(m, Some(ev));
                    }
                }),
            })
        };

        let w = Rc::new(Win {
            id,
            app: app.clone(),
            window,
            header,
            side,
            preview,
            status,
            canvases,
            caps,
            fx: RefCell::new(Fx::default()),
            fx_timer: RefCell::new(None),
            hsplit,
            act: Cell::new(0),
            split_on: Cell::new(false),
            cap_hover: Cell::new(None),
            drag_paths: RefCell::new(vec![]),
            loc,
            search,
            paned,
            term,
            s: RefCell::new(S {
                tabs: vec![Tab::blank(home.clone())],
                tab: 0,
                closed: vec![],
                search_gen: 0,
                places: vec![],
                bookmarks: vec![],
                devices: vec![],
                network: vec![],
                cloud: vec![],
                special: HashMap::new(),
                badges: Badges::default(),
                icons: HashMap::new(),
                pv: None,
                pv_scroll: 0.0,
                pv_max: 0.0,
                pv_gen: 0,
                pv_codebox: None,
                toast: None,
                hover: None,
                hits: vec![],
                lay: None,
                reveal: false,
                auto: None,
                cut: HashSet::new(),
                mouse: (0.0, 0.0),
                kbd: false,
                scrub_k: None,
                crumb_field: None,
                press: None,
                drop_row: None,
                clip: None,
                can_paste: false,
                menu: None,
                pv_w: -1,
                side_w: -1,
                split_done: false,
                pick: pick.clone(),
                user,
                canvas_focus: false,
                other: None,
                quiet_sel: false,
            }),
            quiet: Cell::new(false),
            alive: Cell::new(true),
            clip_gen: Cell::new(0),
            me: RefCell::new(Weak::new()),
            timers: RefCell::new((None, None)),
            monitors: RefCell::new([None, None]),
            dirty: RefCell::new(HashSet::new()),
            clip_sig: RefCell::new(None),
        });
        *w.me.borrow_mut() = Rc::downgrade(&w);
        *cell.borrow_mut() = Rc::downgrade(&w);
        WINDOWS.with(|ws| ws.borrow_mut().push(w.clone()));
        {
            let mut s = w.st();
            s.tabs[0].history.clear();
            s.tabs[0].hpos = -1;
        }

        crate::input::connect(&w);

        let head = gtk::Overlay::new();
        head.add(&w.header.da);
        head.add_overlay(&w.search);
        head.add_overlay(&w.loc);
        w.load_places();
        w.navigate(&start.0, true, start.1.as_deref());
        for k in 0..2 {
            let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
            col.pack_start(&w.caps[k], false, false, 0);
            col.pack_start(&w.canvases[k], true, true, 0);
            if k == 0 {
                w.hsplit.pack1(&col, true, false);
            } else {
                col.set_no_show_all(true);
                w.hsplit.pack2(&col, true, false);
            }
        }
        w.paned.pack1(&w.hsplit, true, false);
        w.paned.pack2(&w.term.panel, false, false);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.pack_start(&w.side.da, false, false, 0);
        body.pack_start(&w.paned, true, true, 0);
        w.preview.da.set_no_show_all(true);
        body.pack_start(&w.preview.da, false, false, 0);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.pack_start(&head, false, false, 0);
        root.pack_start(&body, true, true, 0);
        if pick.is_some() {
            root.pack_start(&w.pick_bar(), false, false, 0);
        }
        root.pack_start(&w.status.da, false, false, 0);
        w.window.add(&root);

        let clip = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        let ww = w.weak();
        let sig = clip.connect_local("owner-change", false, move |_| {
            if let Some(w) = ww.upgrade() {
                w.check_paste();
            }
            None
        });
        *w.clip_sig.borrow_mut() = Some(sig);
        w.check_paste();
        let ww = w.weak();
        media::listen(
            id,
            Rc::new(move || {
                if let Some(w) = ww.upgrade() {
                    w.media_changed();
                }
            }),
        );

        w.refresh_badges();
        w.every(3000, |w| w.tick_slow());
        w.every(6000, |w| w.refresh_badges());
        w.every(700, |w| w.poll_term());
        w.window.show_all();
        if cfg_get(|c| c.terminal) && pick.is_none() {
            w.term.ensure();
        } else {
            w.term.panel.hide();
        }
        {
            let ww = w.weak();
            glib::idle_add_local(move || match ww.upgrade() {
                Some(w) if w.initial_split() => glib::ControlFlow::Continue,
                _ => glib::ControlFlow::Break,
            });
        }
        w.cv().grab_focus();
        // Saving starts in the name field, the name (without extension) selected to type over.
        let name = w.st().pick.as_ref().and_then(|p| p.name.borrow().clone());
        if let Some(e) = name {
            let t = e.text().to_string();
            e.grab_focus();
            e.select_region(0, crate::fileops::split_ext(&t).0.chars().count() as i32);
        }
        if let Some(path) = snap {
            let ww = w.weak();
            glib::timeout_add_local_once(Duration::from_millis(900), move || {
                if let Some(w) = ww.upgrade() {
                    w.snapshot_scene();
                }
            });
            let ww = w.weak();
            let delay = std::env::var("LUNAR_SNAPSHOT_DELAY").ok().and_then(|d| d.parse().ok()).unwrap_or(2500);
            glib::timeout_add_local_once(Duration::from_millis(delay), move || {
                if let Some(w) = ww.upgrade() {
                    w.snapshot(&path);
                }
            });
        }
        w
    }

    fn every(&self, ms: u64, f: impl Fn(&Rc<Win>) + 'static) {
        let w = self.weak();
        glib::timeout_add_local(Duration::from_millis(ms), move || match w.upgrade() {
            Some(w) if w.alive.get() => {
                f(&w);
                glib::ControlFlow::Continue
            }
            _ => glib::ControlFlow::Break,
        });
    }

    pub fn on_destroy(&self) {
        if !self.alive.replace(false) {
            return;
        }
        let pick = self.st().pick.clone();
        if let Some(p) = pick {
            p.finish(None); // closed without choosing: cancelled
        }
        media::unlisten(self.id);
        if let Some(sig) = self.clip_sig.borrow_mut().take() {
            gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).disconnect(sig);
        }
        for m in std::mem::take(&mut *self.monitors.borrow_mut()).into_iter().flatten() {
            m.cancel();
        }
        let (a, b) = std::mem::take(&mut *self.timers.borrow_mut());
        for t in [a, b].into_iter().flatten() {
            t.remove();
        }
        if let Some(t) = self.fx_timer.borrow_mut().take() {
            t.remove();
        }
        *self.fx.borrow_mut() = Fx::default();
        {
            let mut s = self.st();
            s.tabs.clear();
            s.tabs.push(Tab::blank(model::home()));
            s.tab = 0;
            s.other = None;
            s.pv = None;
            s.menu = None;
            s.icons.clear();
            s.cloud.clear();
        }
        let id = self.id;
        WINDOWS.with(|w| w.borrow_mut().retain(|x| x.id != id));
        crate::trim_soon();
    }

    fn initial_split(&self) -> bool {
        if !self.term.panel.is_visible() {
            return false;
        }
        let h = self.paned.allocated_height();
        if h <= 1 {
            return true;
        }
        self.paned.set_position((h - 250).max(320));
        self.st().split_done = true;
        false
    }

    pub fn layout(&self, w: i32) {
        let details = cfg_get(|c| c.details);
        let want = if w < 1100 || !details { 0 } else if w >= 1600 { 284 } else { 256 };
        let side_w = if w >= 1100 { 244 } else { 204 };
        let mut s = self.st();
        if want != s.pv_w {
            s.pv_w = want;
            let pv = self.preview.da.clone();
            glib::idle_add_local_once(move || {
                pv.set_visible(want > 0);
                if want > 0 {
                    pv.set_size_request(want, -1);
                }
            });
        }
        if side_w != s.side_w {
            s.side_w = side_w;
            let sd = self.side.da.clone();
            glib::idle_add_local_once(move || sd.set_size_request(side_w, -1));
        }
    }

    fn snapshot_scene(self: &Rc<Self>) {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let Some(m) = env("LUNAR_SNAPSHOT_MODE").and_then(|m| Mode::from(&m)) {
            self.set_mode(m, true);
        }
        for p in env("LUNAR_SNAPSHOT_TABS").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            self.open_tab(Some(Path::new(p)), false, None);
        }
        let find = |pat: &str| {
            let s = self.st();
            s.t().view.iter().position(|e| if let Some(x) = pat.strip_prefix('.') { e.ext == x } else if pat == "@video" { e.kind == Kind::Video } else { e.name == pat })
        };
        match env("LUNAR_SNAPSHOT_SELECT").as_deref() {
            Some("*") => self.select_all(),
            Some(pats) => {
                for (k, pat) in pats.split(',').enumerate() {
                    if let Some(i) = find(pat) {
                        self.click_select(i, k > 0, false);
                    }
                }
            }
            None => {}
        }
        if let Some(pat) = env("LUNAR_SNAPSHOT_HOVER") {
            let ww = self.weak();
            glib::timeout_add_local_once(Duration::from_millis(900), move || {
                let Some(w) = ww.upgrade() else { return };
                let Some(i) = find_in(&w, &pat) else { return };
                let mut s = w.st();
                let Some(l) = s.lay else { return };
                let x0 = l.x0 + (i % l.cols) as f64 * (l.cw + l.gap);
                let y0 = l.ay + l.pad + (i / l.cols) as f64 * l.rh - s.t().scroll;
                s.hover = Some(Hit::Row(i));
                s.mouse = (x0 + l.cw * 0.62, y0 + 20.0);
                drop(s);
                w.cv().queue_draw();
            });
        }
        let keys: Vec<String> = env("LUNAR_SNAPSHOT_KEYS").unwrap_or_default().split_whitespace().map(str::to_string).collect();
        // Keys go out 250 ms apart; a "+N" token adds an N ms pause (for paced demos).
        let mut at = 150u64;
        for k in keys {
            if let Some(ms) = k.strip_prefix('+').and_then(|v| v.parse::<u64>().ok()) {
                at += ms;
                continue;
            }
            let ww = self.weak();
            glib::timeout_add_local_once(Duration::from_millis(at), move || {
                if let Some(w) = ww.upgrade() {
                    w.fake_key(&k);
                }
            });
            at += 250;
        }
        fn find_in(w: &Win, pat: &str) -> Option<usize> {
            let s = w.st();
            s.t().view.iter().position(|e| if pat == "@video" { e.kind == Kind::Video } else { e.name == pat })
        }
    }

    fn fake_key(&self, spec: &str) {
        use glib::translate::{IntoGlib, ToGlibPtr, ToGlibPtrMut};
        let (key, mods) = gtk::accelerator_parse(spec);
        let Some(gw) = self.window.window() else { return };
        if key == 0 {
            eprintln!("lunar: unknown key {spec:?}");
            return;
        }
        eprintln!("lunar: key {spec}");
        let mut ev = gdk::Event::new(gdk::EventType::KeyPress);
        unsafe {
            let raw: *mut gdk::ffi::GdkEvent = ev.to_glib_none_mut().0;
            let k = &mut (*raw).key;
            k.window = gw.to_glib_full();
            k.send_event = 1;
            k.time = gtk::current_event_time();
            k.keyval = key;
            k.state = mods.into_glib();
            if let Some(km) = gdk::Keymap::for_display(&gw.display()) {
                if let Some(e) = km.entries_for_keyval(key).first() {
                    k.hardware_keycode = e.keycode() as u16;
                    k.group = e.group() as u8;
                }
            }
        }
        if let Some(kb) = gw.display().default_seat().and_then(|s| s.keyboard()) {
            ev.set_device(Some(&kb));
        }
        // An open popup menu (the innermost submenu) takes keys first, like a real keyboard grab.
        if let Some(m) = open_menu() {
            unsafe {
                let raw: *mut gdk::ffi::GdkEvent = ev.to_glib_none_mut().0;
                let k = &mut (*raw).key;
                glib::gobject_ffi::g_object_unref(k.window as *mut _);
                k.window = m.window().map(|w| w.to_glib_full()).unwrap_or(std::ptr::null_mut());
            }
            m.event(&ev);
            return;
        }
        match open_dialogs().pop() {
            Some(d) => {
                unsafe {
                    let raw: *mut gdk::ffi::GdkEvent = ev.to_glib_none_mut().0;
                    let k = &mut (*raw).key;
                    glib::gobject_ffi::g_object_unref(k.window as *mut _);
                    k.window = d.window().map(|w| w.to_glib_full()).unwrap_or(std::ptr::null_mut());
                }
                d.event(&ev);
            }
            None => {
                self.window.event(&ev);
            }
        }
    }

    fn snapshot(&self, path: &str) {
        let (w, h) = (self.window.allocated_width(), self.window.allocated_height());
        let Ok(win) = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, w, h) else { return };
        if let Ok(cr) = gtk::cairo::Context::new(&win) {
            self.window.draw(&cr);
        }
        let Ok(out) = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, w, h) else { return };
        if let Ok(cr) = gtk::cairo::Context::new(&out) {
            let bg = std::env::var("LUNAR_SNAPSHOT_BG").ok().filter(|p| Path::new(p).exists());
            match bg.and_then(|b| Pixbuf::from_file_at_scale(b, w, h, false).ok()) {
                Some(pb) => cr.set_source_pixbuf(&pb, 0.0, 0.0),
                None => {
                    let g = gtk::cairo::LinearGradient::new(0.0, 0.0, w as f64, h as f64);
                    g.add_color_stop_rgb(0.0, 0.20, 0.24, 0.30);
                    g.add_color_stop_rgb(1.0, 0.08, 0.10, 0.14);
                    let _ = cr.set_source(&g);
                }
            }
            let _ = cr.paint();
            let _ = cr.set_source_surface(&win, 0.0, 0.0);
            let _ = cr.paint();
        }
        if let Ok(mut f) = std::fs::File::create(path) {
            let _ = out.write_to_png(&mut f);
        }
        for (i, d) in open_dialogs().iter().enumerate() {
            let (dw, dh) = (d.allocated_width(), d.allocated_height());
            let Ok(img) = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, dw, dh) else { continue };
            if let Ok(cr) = gtk::cairo::Context::new(&img) {
                cr.set_source_rgb(0.10, 0.11, 0.16);
                let _ = cr.paint();
                d.draw(&cr);
            }
            let name = format!("{}-dialog{}.png", path.trim_end_matches(".png"), i + 1);
            if let Ok(mut f) = std::fs::File::create(&name) {
                let _ = img.write_to_png(&mut f);
            }
            eprintln!("lunar: dialog “{}” → {name}", d.title().unwrap_or_default());
        }
        if std::env::var("LUNAR_SNAPSHOT_KEEP").ok().as_deref() != Some("1") {
            for d in open_dialogs() {
                match d.downcast_ref::<gtk::Dialog>() {
                    Some(dd) => dd.response(gtk::ResponseType::Cancel),
                    None => unsafe { d.destroy() },
                }
            }
            unsafe { self.window.destroy() };
        }
    }

    fn tab_sleep(&self, s: &mut S) {
        let keep = s.current().map(|e| e.name.clone());
        let t = s.tm();
        t.keep = keep;
        t.pane = false;
        t.all = vec![];
        t.view = vec![];
        s.lay = None;
        s.auto = None;
    }

    fn tab_load(self: &Rc<Self>, i: usize) {
        let v = {
            let mut s = self.st();
            s.tab = i;
            s.search_gen += 1;
            s.lay = None;
            s.hover = None;
            s.t().virt.clone()
        };
        self.preview.st.borrow_mut().scroll = 0.0;
        self.quiet.set(true);
        self.search.set_text(match &v {
            Some(v) if v.search => &v.q,
            _ => "",
        });
        self.quiet.set(false);
        match v {
            Some(v) if v.search => self.run_search(&v.q),
            Some(_) => self.open_recent(),
            None => {
                let cwd = self.st().t().cwd.clone();
                self.watch(&cwd);
                self.refresh(true);
                self.st().reveal = true;
            }
        }
        self.schedule_preview(0);
        self.redraw();
    }

    pub fn open_tab(self: &Rc<Self>, path: Option<&Path>, switch: bool, select: Option<&str>) {
        let path = path.map(Path::to_path_buf).unwrap_or_else(|| self.st().t().cwd.clone());
        if !path.is_dir() {
            return;
        }
        if switch {
            let n = {
                let mut s = self.st();
                self.tab_sleep(&mut s);
                s.tabs.push(Tab::blank(path));
                s.tabs.len() - 1
            };
            self.tab_load(n);
            if let Some(sel) = select {
                self.changed(Some(sel));
            }
        } else {
            let name = {
                let mut s = self.st();
                let mut t = Tab::blank(path.clone());
                t.keep = None;
                s.tabs.push(t);
                s.place_of(&path).0
            };
            self.say(&format!("opened {name} in a new tab"), ACC);
            self.header.queue_draw();
        }
    }

    /// Open a device from the sidebar, mounting it first if necessary.
    pub fn activate_device(self: &Rc<Self>, key: &Path, new_tab: bool) {
        let dev = { self.st().devices.iter().find(|d| d.path.as_path() == key).cloned() };
        let Some(dev) = dev else { return };
        if dev.mounted {
            if new_tab {
                self.open_tab(Some(&dev.path), false, None);
            } else {
                self.navigate(&dev.path, true, None);
            }
            return;
        }
        let source = dev.source.clone();
        let label = dev.label.clone();
        self.say(&format!("mounting {label}…"), ACC);
        let w = SendWeak(self.weak());
        std::thread::spawn(move || {
            let res = Command::new("udisksctl")
                .args(["mount", "-b"])
                .arg(&source)
                .stdin(Stdio::null())
                .output();
            let (ok, err) = match res {
                Ok(o) if o.status.success() => (true, String::new()),
                Ok(o) => (false, String::from_utf8_lossy(&o.stderr).trim().to_string()),
                Err(e) => (false, e.to_string()),
            };
            let target = if ok {
                model::read_devices().into_iter().find(|d| d.mounted && d.source == source).map(|d| d.path)
            } else {
                None
            };
            glib::idle_add_once(move || {
                let w = w;
                if let Some(w) = w.0.upgrade() {
                    if !ok {
                        let msg = if err.is_empty() {
                            format!("couldn't mount {label}")
                        } else {
                            format!("couldn't mount {label}: {err}")
                        };
                        w.say(&msg, RED);
                        return;
                    }
                    w.load_places();
                    if let Some(p) = target {
                        if new_tab {
                            w.open_tab(Some(&p), false, None);
                        } else {
                            w.navigate(&p, true, None);
                        }
                    }
                    w.say(&format!("{label} mounted"), ACC);
                }
            });
        });
    }

    pub fn switch_tab(self: &Rc<Self>, i: i64) {
        let n = self.st().tabs.len() as i64;
        let i = i.rem_euclid(n) as usize;
        if self.st().other_tab() == Some(i) {
            self.focus_pane(1 - self.act.get());
            return;
        }
        if i != self.st().tab {
            {
                let mut s = self.st();
                self.tab_sleep(&mut s);
            }
            self.tab_load(i);
        }
    }

    pub fn close_tab(self: &Rc<Self>, i: Option<usize>) {
        let (i, n, cur, other) = {
            let s = self.st();
            (i.unwrap_or(s.tab), s.tabs.len(), s.tab, s.other_tab())
        };
        if other.is_some() && (i == cur || Some(i) == other) {
            let k = self.act.get();
            self.close_split(if i == cur { 1 - k } else { k }, Some(true));
            return;
        }
        if n == 1 {
            unsafe { self.window.destroy() };
            return;
        }
        let reload = {
            let mut s = self.st();
            let t = s.tabs.remove(i);
            if t.virt.is_none() {
                s.closed.push(t.cwd);
                let k = s.closed.len().saturating_sub(20);
                s.closed.drain(..k);
            }
            if let Some(o) = s.other.as_mut() {
                if i < o.tab {
                    o.tab -= 1;
                }
            }
            if i == cur {
                Some(i.min(s.tabs.len() - 1))
            } else {
                if i < cur {
                    s.tab -= 1;
                }
                None
            }
        };
        match reload {
            Some(j) => self.tab_load(j),
            None => self.header.queue_draw(),
        }
    }

    pub fn reopen_tab(self: &Rc<Self>) {
        loop {
            let p = self.st().closed.pop();
            match p {
                Some(p) if p.is_dir() => {
                    self.open_tab(Some(&p), true, None);
                    return;
                }
                Some(_) => continue,
                None => break,
            }
        }
        self.say("no closed tabs to reopen", AMBER);
    }

    pub fn set_mode(&self, m: Mode, quiet: bool) {
        let (key, auto) = {
            let mut s = self.st();
            (s.view_key(), s.auto_mode())
        };
        cfg_set(|c| {
            c.views.retain(|(k, _)| *k != key);
            if m != auto {
                c.views.push((key, m.key().into()));
                let extra = c.views.len().saturating_sub(400);
                c.views.drain(..extra);
            }
        });
        self.ensure_visible();
        self.header.queue_draw();
        self.status.queue_draw();
        if !quiet {
            self.say(&format!("{} view", m.name()), ACC);
        }
    }

    fn media_changed(&self) {
        if !self.alive.get() {
            return;
        }
        let Ok(mut s) = self.s.try_borrow_mut() else {
            self.redraw_files();
            self.preview.queue_draw();
            return;
        };
        if s.other.is_some() {
            drop(s);
            self.redraw_files();
            s = self.st();
        } else if s.mode() != Mode::Details {
            self.cv().queue_draw();
        }
        let pk = s.pv.as_ref().and_then(|p| p.e.as_ref()).map(|e| e.kind);
        if matches!(pk, Some(Kind::Video | Kind::Audio | Kind::Img | Kind::Pdf | Kind::Office)) {
            self.preview.queue_draw();
        }
    }

    pub fn check_paste(&self) {
        let w = self.weak();
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).request_contents(&gdk::Atom::intern("TARGETS"), move |_c, sd| {
            let ok = sd.length() > 0
                && sd.targets().map(|ts| ts.iter().any(|a| matches!(a.name().as_str(), "x-special/gnome-copied-files" | "text/uri-list"))).unwrap_or(false);
            if let Some(w) = w.upgrade() {
                if w.alive.get() {
                    let changed = {
                        let mut s = w.st();
                        let c = s.can_paste != ok;
                        s.can_paste = ok;
                        c
                    };
                    if changed {
                        w.header.queue_draw();
                    }
                }
            }
        });
    }

    pub fn load_places(&self) {
        let home = model::home();
        let mut p: Vec<(String, PathBuf, &'static str)> = vec![("Home".into(), home.clone(), draw::G_HOME)];
        let raw_bookmarks = sys::read_bookmarks();
        let bookmarked: HashSet<PathBuf> = raw_bookmarks.iter().map(|(_, path)| path.clone()).collect();
        use glib::UserDirectory as U;
        for (lab, d, g) in [
            ("Desktop", U::Desktop, draw::G_DESKTOP),
            ("Documents", U::Documents, draw::G_DOCS),
            ("Downloads", U::Downloads, draw::G_DOWNLOAD),
            ("Music", U::Music, draw::G_MUSIC),
            ("Pictures", U::Pictures, draw::G_PICS),
            ("Videos", U::Videos, draw::G_VIDS),
        ] {
            let path = glib::user_special_dir(d).filter(|p| *p != home && p.is_dir());
            let path = match path {
                Some(path) => path,
                None => {
                    // Some setups point every XDG dir at Home; still show real ~/Documents etc.
                    let fallback = home.join(lab);
                    if fallback == home || !fallback.is_dir() {
                        continue;
                    }
                    fallback
                }
            };
            // A pinned bookmark already supplies this row (with its pin and matching icon).
            if bookmarked.contains(&path) {
                continue;
            }
            p.push((lab.into(), path, g));
        }
        let trash = glib::user_data_dir().join("Trash").join("files");
        if trash.is_dir() {
            p.push(("Trash".into(), trash, draw::G_TRASH));
        }
        let special: HashMap<PathBuf, &'static str> =
            p.iter().filter(|(l, _, _)| l != "Home" && l != "Trash").map(|(_, path, g)| (path.clone(), *g)).collect();
        let known: HashSet<PathBuf> = p.iter().map(|(_, x, _)| x.clone()).collect();
        let mut seen = known.clone();
        let bookmarks: Vec<(String, PathBuf)> = raw_bookmarks.into_iter().filter(|(_, x)| seen.insert(x.clone())).collect();
        let devices = model::read_devices();
        let network = sys::network_mounts();
        let cloud = sys::cloud_apps();
        let theme = gtk::IconTheme::default();
        let mut s = self.st();
        for c in &cloud {
            if !s.icons.contains_key(&c.name) {
                let surf = theme.as_ref().and_then(|t| {
                    let gi = c.app.icon()?;
                    let info = t.lookup_by_gicon(&gi, 16, gtk::IconLookupFlags::FORCE_SIZE)?;
                    let pb = info.load_icon().ok()?;
                    pb.create_surface(1, None::<&gdk::Window>)
                });
                s.icons.insert(c.name.clone(), surf);
            }
        }
        s.places = p;
        s.special = special;
        s.bookmarks = bookmarks;
        s.devices = devices;
        s.network = network;
        s.cloud = cloud;
        drop(s);
        self.side.queue_draw();
    }

    pub fn refresh_badges(&self) {
        let (downloads, trash) = {
            let s = self.st();
            let find = |l: &str| s.places.iter().find(|(lab, _, _)| lab == l).map(|(_, p, _)| p.clone());
            (find("Downloads"), find("Trash"))
        };
        let w = SendWeak(self.weak());
        std::thread::spawn(move || {
            let day = std::time::SystemTime::now() - Duration::from_secs(86400);
            let mut b = Badges { windows: sys::window_classes(), ..Default::default() };
            if let Some(d) = downloads.and_then(|d| std::fs::read_dir(d).ok()) {
                b.downloads = d
                    .flatten()
                    .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                    .filter(|e| e.metadata().and_then(|m| m.modified()).map(|t| t > day).unwrap_or(false))
                    .count();
            }
            if let Some(d) = trash.and_then(|d| std::fs::read_dir(d).ok()) {
                b.trash = d.count();
            }
            b.recent = model::recent_files(400).1;
            glib::idle_add_once(move || {
                let w = w;
                if let Some(w) = w.0.upgrade() {
                    let changed = {
                        let mut s = w.st();
                        let c = s.badges != b;
                        s.badges = b;
                        c
                    };
                    if changed {
                        w.side.queue_draw();
                    }
                }
            });
        });
    }

    pub fn cloud_running(s: &S, c: &Cloud) -> Option<String> {
        let mut ids: Vec<String> = c.wmclass.iter().cloned().collect();
        if let Some(aid) = c.app.id() {
            ids.push(aid.strip_suffix(".desktop").unwrap_or(&aid).to_string());
        }
        ids.into_iter().find(|i| !i.is_empty() && s.badges.windows.contains(i))
    }

    pub fn navigate(self: &Rc<Self>, path: &Path, push: bool, select_name: Option<&str>) {
        let path = if let Ok(rest) = path.strip_prefix("~") { model::home().join(rest) } else { path.to_path_buf() };
        let path = if path.is_absolute() { path } else { std::env::current_dir().unwrap_or_default().join(path) };
        let path = normalize(&path);
        if !path.is_dir() {
            self.say(&format!("not a folder: {}", pretty(&path)), RED);
            return;
        }
        if self.st().t().virt.is_some() {
            self.leave_virtual();
        }
        let (entries, err) = match model::scan(&path) {
            Ok(e) => (e, None),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => (vec![], Some("You don't have permission to open this folder".to_string())),
            Err(e) => (vec![], Some(model::scan_error(&e))),
        };
        {
            let mut s = self.st();
            let t = s.tm();
            let prev = t.cwd.clone();
            let fresh = t.history.is_empty();
            if push && (path != prev || fresh) {
                let keep = (t.hpos + 1).max(0) as usize;
                t.history.truncate(keep);
                t.history.push(path.clone());
                t.hpos = t.history.len() as i64 - 1;
            }
            let mut select_name = select_name.map(str::to_string);
            if select_name.is_none() && !fresh && parent(&prev) == path && prev != path {
                select_name = Some(file_name(&prev));
            }
            t.cwd = path.clone();
            t.all = entries.into_iter().map(Rc::new).collect();
            t.err = err;
            t.filter.clear();
            t.sel.clear();
            t.cursor = -1;
            t.keep = None;
            s.rebuild(select_name.as_deref(), true);
            let t = s.tm();
            t.scroll = 0.0;
            t.disk = model::disk_usage(&path);
            t.git = Git::default();
            s.reveal = true;
        }
        self.ensure_visible();
        self.rescan_git();
        self.watch(&path);
        self.schedule_preview(0);
        self.redraw();
    }

    pub fn redraw(&self) {
        self.redraw_files();
        self.header.queue_draw();
        self.side.queue_draw();
        self.status.queue_draw();
        self.term.panel.queue_draw();
        let ph = {
            let s = self.st();
            let name = if s.places.is_empty() { String::new() } else { s.tab_face(s.tab).0 };
            if !name.is_empty() && s.t().virt.is_none() { format!("Search {name}") } else { "Search".into() }
        };
        self.search.set_placeholder_text(Some(&ph));
    }

    pub fn rescan_git(&self) {
        let (tab, path) = {
            let s = self.st();
            (s.tab, s.t().cwd.clone())
        };
        let w = SendWeak(self.weak());
        std::thread::spawn(move || {
            let g = model::git_scan(&path);
            glib::idle_add_once(move || {
                let w = w;
                if let Some(w) = w.0.upgrade() {
                    {
                        let mut s = w.st();
                        match s.tabs.get_mut(tab) {
                            Some(t) if t.cwd == path && t.virt.is_none() => t.git = g,
                            _ => return,
                        }
                    }
                    w.redraw_files();
                    w.status.queue_draw();
                }
            });
        });
    }

    pub fn watch(&self, path: &Path) {
        let k = self.act.get();
        if let Some(m) = self.monitors.borrow_mut()[k].take() {
            m.cancel();
        }
        let Ok(m) = gio::File::for_path(path).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, None::<&gio::Cancellable>) else { return };
        let w = self.weak();
        let dir = path.to_path_buf();
        m.connect_changed(move |_, _, _, _| {
            let Some(win) = w.upgrade() else { return };
            win.dirty.borrow_mut().insert(dir.clone());
            if let Some(t) = win.timers.borrow_mut().1.take() {
                t.remove();
            }
            let w2 = w.clone();
            let id = glib::timeout_add_local_once(Duration::from_millis(250), move || {
                if let Some(w) = w2.upgrade() {
                    w.timers.borrow_mut().1 = None;
                    let dirty = std::mem::take(&mut *w.dirty.borrow_mut());
                    for k in w.panes() {
                        w.with_pane(k, || {
                            let hit = {
                                let s = w.st();
                                s.t().virt.is_none() && dirty.contains(&s.t().cwd)
                            };
                            if hit {
                                w.refresh(true);
                            }
                        });
                    }
                }
            });
            win.timers.borrow_mut().1 = Some(id);
        });
        self.monitors.borrow_mut()[k] = Some(m);
    }

    pub fn refresh(self: &Rc<Self>, quiet: bool) {
        let v = self.st().t().virt.clone();
        if let Some(v) = v {
            if v.search { self.run_search(&v.q) } else { self.open_recent() }
            return;
        }
        {
            let mut s = self.st();
            let keep = s.current().map(|e| e.name.clone()).or_else(|| s.tm().keep.take());
            let t = s.tm();
            let scroll = t.scroll;
            match model::scan(&t.cwd) {
                Ok(e) => {
                    t.all = e.into_iter().map(Rc::new).collect();
                    t.err = None;
                }
                Err(_) => {
                    t.all = vec![];
                    t.err = Some("This folder can't be read".into());
                }
            }
            s.rebuild(keep.as_deref(), false);
            let t = s.tm();
            let paths: HashSet<&PathBuf> = t.view.iter().map(|e| &e.path).collect();
            let sel: HashSet<PathBuf> = t.sel.iter().filter(|p| paths.contains(p)).cloned().collect();
            t.sel = sel;
            t.scroll = scroll;
            if let Some(d) = model::disk_usage(&t.cwd) {
                t.disk = Some(d);
            }
        }
        self.ensure_visible();
        self.rescan_git();
        if !quiet {
            self.load_places();
            self.refresh_badges();
            self.say("refreshed", ACC);
        }
        self.schedule_preview(45);
        self.cv().queue_draw();
        self.status.queue_draw();
    }

    /// The picker's action bar, under the file view: what's being asked, the file-type filter,
    /// the name field when saving, Cancel and the accept button.
    fn pick_bar(self: &Rc<Self>) -> gtk::Box {
        use crate::picker::Mode;
        let pick = self.st().pick.clone().expect("pick bar without a pick");
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        bar.style_context().add_class("lunar-pick");
        bar.set_margin_start(14);
        bar.set_margin_end(14);
        bar.set_margin_top(6);
        bar.set_margin_bottom(4);
        let title = gtk::Label::new(Some(&pick.title));
        title.style_context().add_class("title");
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_xalign(0.0);
        let hint = match &pick.mode {
            Mode::Open { multiple: true } => "double-click to pick · Ctrl/Shift-click for several",
            Mode::Open { .. } => "double-click or Enter to pick",
            Mode::Folder => "open or select a folder · Ctrl+Enter",
            Mode::Save { .. } => "",
            Mode::SaveFiles { names } if names.len() == 1 => "open the folder to save into",
            Mode::SaveFiles { .. } => "open the folder to save them into",
        };
        let hint = gtk::Label::new(Some(hint));
        hint.style_context().add_class("dim");
        hint.set_ellipsize(gtk::pango::EllipsizeMode::End);
        bar.pack_start(&title, false, false, 0);
        bar.pack_start(&hint, false, false, 0);

        let ok = gtk::Button::with_label(&pick.accept);
        ok.style_context().add_class("suggested-action");
        let w = self.weak();
        ok.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.pick_choose(None);
            }
        });
        let cancel = gtk::Button::with_label("Cancel");
        let w = self.weak();
        cancel.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                unsafe { w.window.destroy() };
            }
        });
        bar.pack_end(&ok, false, false, 0);
        bar.pack_end(&cancel, false, false, 0);

        if let Mode::Save { name } = &pick.mode {
            let entry = gtk::Entry::new();
            entry.set_text(name);
            entry.set_width_chars(34);
            entry.set_placeholder_text(Some("File name"));
            let w = self.weak();
            entry.connect_activate(move |_| {
                if let Some(w) = w.upgrade() {
                    w.pick_choose(None);
                }
            });
            bar.pack_end(&entry, false, false, 0);
            bar.pack_end(&gtk::Label::new(Some("Name")), false, false, 0);
            *pick.name.borrow_mut() = Some(entry);
        }
        if pick.filters.len() > 1 {
            let combo = gtk::ComboBoxText::new();
            for f in &pick.filters {
                combo.append_text(&f.name);
            }
            combo.set_active(Some(pick.current.get() as u32));
            let w = self.weak();
            combo.connect_changed(move |c| {
                let (Some(w), Some(i)) = (w.upgrade(), c.active()) else { return };
                if let Some(p) = w.st().pick.clone() {
                    p.current.set(i as usize);
                }
                w.st().rebuild(None, false);
                w.redraw();
            });
            bar.pack_end(&combo, false, false, 0);
        } else if let Some(f) = pick.filters.first() {
            let only = gtk::Label::new(Some(&f.name));
            only.style_context().add_class("dim");
            bar.pack_end(&only, false, false, 0);
        }
        bar.show_all();
        bar
    }

    /// Whether the Save name field has the keyboard (then keys belong to it, not the file view).
    pub fn pick_typing(&self) -> bool {
        let p = self.st().pick.clone();
        p.and_then(|p| p.name.borrow().clone()).is_some_and(|e| e.has_focus())
    }

    /// Open / Save / Select: answer with the selection (or `picked`, the files just double-clicked),
    /// go into a folder, or say what's missing.
    pub fn pick_choose(self: &Rc<Self>, picked: Option<Vec<Rc<Entry>>>) {
        use crate::picker::{choose, Choice, Mode, Picked};
        let Some(pick) = self.st().pick.clone() else { return };
        let clicked = picked.is_some();
        let (cwd, sel) = {
            let s = self.st();
            let cwd = s.t().virt.is_none().then(|| s.t().cwd.clone());
            let sel: Vec<(PathBuf, bool)> = picked.unwrap_or_else(|| s.selection()).iter().map(|e| (e.path.clone(), e.is_dir)).collect();
            (cwd, sel)
        };
        // Save: a file clicked in the list stands for its name.
        if let (true, Mode::Save { .. }, [(p, false)]) = (clicked, &pick.mode, sel.as_slice()) {
            if let Some(e) = pick.name.borrow().as_ref() {
                e.set_text(&file_name(p));
            }
        }
        let typed = pick.name.borrow().as_ref().map(|e| e.text().to_string()).unwrap_or_default();
        let sel = if matches!(pick.mode, Mode::Save { .. }) { vec![] } else { sel };
        let paths = match choose(&pick.mode, cwd.as_deref(), &sel, &typed) {
            Choice::Done(p) => p,
            Choice::Enter(dir) => {
                if let (Mode::Save { .. }, Some(e)) = (&pick.mode, pick.name.borrow().as_ref()) {
                    if typed.trim() == file_name(&dir) || typed.contains('/') {
                        e.set_text(""); // typed a folder's name: go in, then name the file
                    }
                }
                self.navigate(&dir, true, None);
                return;
            }
            Choice::Confirm(paths, taken) => {
                let what = if taken.len() == 1 { format!("“{}” already exists", file_name(&taken[0])) } else { format!("{} of these files already exist", taken.len()) };
                let ok = dialogs::confirm(Some(&self.window), "Replace?", &format!("{what}. Replace it?"), "Replace", true, Some(&format!("in {}", crate::model::pretty(&parent(&taken[0])))));
                if !ok {
                    return;
                }
                paths
            }
            Choice::Problem(m) => {
                self.say(&m, RED);
                return;
            }
        };
        if let Some(dir) = cwd.or_else(|| paths.first().map(|p| parent(p))) {
            cfg_set(|c| c.pick_dir = Some(dir.display().to_string()));
        }
        pick.finish(Some(Picked { paths, filter: pick.filter_index() }));
        unsafe { self.window.destroy() };
    }

    pub fn run_search(self: &Rc<Self>, q: &str) {
        let (gen, root, id, hidden) = {
            let mut s = self.st();
            let root = match &s.t().virt {
                Some(v) if v.search => v.root.clone(),
                _ => s.t().cwd.clone(),
            };
            s.search_gen += 1;
            let gen = s.search_gen;
            let t = s.tm();
            if t.virt.is_none() {
                t.saved_sort = Some((t.sort_key, t.sort_rev));
            }
            t.virt = Some(Virt { search: true, q: q.to_string(), root: root.clone(), busy: true, id: gen });
            (gen, root, gen, cfg_get(|c| c.hidden))
        };
        self.redraw();
        let w = SendWeak(self.weak());
        let q = q.to_string();
        std::thread::spawn(move || {
            let res = model::find_files(&root, &q, hidden, 600);
            glib::idle_add_once(move || {
                let w = w;
                if let Some(w) = w.0.upgrade() {
                    w.show_virtual(gen, id, res);
                }
            });
        });
    }

    pub fn open_recent(self: &Rc<Self>) {
        let gen = {
            let mut s = self.st();
            s.search_gen += 1;
            let gen = s.search_gen;
            let t = s.tm();
            if t.virt.is_none() {
                t.saved_sort = Some((t.sort_key, t.sort_rev));
            }
            let cwd = t.cwd.clone();
            t.virt = Some(Virt { search: false, q: String::new(), root: cwd, busy: true, id: gen });
            gen
        };
        self.quiet.set(true);
        self.search.set_text("");
        self.quiet.set(false);
        self.redraw();
        let w = SendWeak(self.weak());
        std::thread::spawn(move || {
            let (res, _) = model::recent_files(200);
            glib::idle_add_once(move || {
                let w = w;
                if let Some(w) = w.0.upgrade() {
                    w.show_virtual(gen, gen, res);
                }
            });
        });
    }

    fn show_virtual(self: &Rc<Self>, _gen: u64, id: u64, entries: Vec<Entry>) {
        let pane = {
            let s = self.st();
            let asked = |i: usize| s.tabs.get(i).and_then(|t| t.virt.as_ref()).map(|v| v.id == id && v.busy).unwrap_or(false);
            if asked(s.tab) {
                Some(self.act.get())
            } else if s.other_tab().map(asked).unwrap_or(false) {
                Some(1 - self.act.get())
            } else {
                None
            }
        };
        let Some(k) = pane else { return };
        let mut entries = Some(entries);
        self.with_pane(k, || self.apply_virtual(entries.take().unwrap_or_default()));
    }

    fn apply_virtual(self: &Rc<Self>, entries: Vec<Entry>) {
        {
            let mut s = self.st();
            let t = s.tm();
            let v = t.virt.as_mut().unwrap();
            v.busy = false;
            if !v.search {
                t.sort_key = SortKey::Mtime;
                t.sort_rev = true;
            }
            t.all = entries.into_iter().map(Rc::new).collect();
            t.err = None;
            t.filter.clear();
            t.sel.clear();
            s.rebuild(None, false);
            s.tm().scroll = 0.0;
        }
        self.schedule_preview(45);
        self.redraw();
    }

    fn leave_virtual(&self) {
        {
            let mut s = self.st();
            s.search_gen += 1;
            let t = s.tm();
            t.virt = None;
            if let Some((k, r)) = t.saved_sort.take() {
                t.sort_key = k;
                t.sort_rev = r;
            }
        }
        if !self.search.text().is_empty() {
            self.quiet.set(true);
            self.search.set_text("");
            self.quiet.set(false);
        }
    }

    pub fn exit_virtual(self: &Rc<Self>, focus: bool) {
        if self.st().t().virt.is_some() {
            self.leave_virtual();
            let cwd = self.st().t().cwd.clone();
            self.navigate(&cwd, false, None);
        }
        if focus {
            self.cv().grab_focus();
        }
    }

    pub fn schedule_preview(&self, delay: u64) {
        if let Some(t) = self.timers.borrow_mut().0.take() {
            t.remove();
        }
        let w = self.weak();
        let id = glib::timeout_add_local_once(Duration::from_millis(delay), move || {
            if let Some(w) = w.upgrade() {
                w.timers.borrow_mut().0 = None;
                w.start_preview();
            }
        });
        self.timers.borrow_mut().0 = Some(id);
    }

    fn start_preview(&self) {
        let job = {
            let mut s = self.st();
            s.pv_gen += 1;
            s.pv_scroll = 0.0;
            let sel = s.selection();
            let mut job = None;
            s.pv = if sel.len() > 1 {
                Some(Pv { e: None, kind: PvKind::Multi(sel), desc: String::new(), target: None, created: None })
            } else if let Some(e) = sel.into_iter().next() {
                job = Some((e.clone(), s.pv_gen));
                Some(Pv { e: Some(e), kind: PvKind::Loading, desc: String::new(), target: None, created: None })
            } else {
                None
            };
            job
        };
        self.preview.st.borrow_mut().scroll = 0.0;
        if let Some((e, gen)) = job {
            self.load_preview(e, gen, 0);
        }
        self.preview.queue_draw();
        self.cv().queue_draw();
        self.header.queue_draw();
        self.status.queue_draw();
    }

    fn load_preview(&self, e: Rc<Entry>, gen: u64, attempt: u32) {
        let req = PvReq { path: e.path.clone(), name: e.name.clone(), is_dir: e.is_dir, is_link: e.is_link, kind: e.kind, ext: e.ext.clone(), size: e.size, mtime: e.mtime, hidden: cfg_get(|c| c.hidden) };
        drop(e);
        let w = SendWeak(self.weak());
        std::thread::spawn(move || {
            let d = load_preview(&req);
            glib::idle_add_once(move || {
                let w = w;
                if let Some(w) = w.0.upgrade() {
                    w.set_preview(gen, d, attempt);
                }
            });
        });
    }

    fn set_preview(&self, gen: u64, d: PvLoad, attempt: u32) {
        let Some(e) = ({
            let s = self.st();
            if gen != s.pv_gen {
                return;
            }
            s.pv.as_ref().and_then(|p| p.e.clone())
        }) else {
            return;
        };
        let want_thumb = matches!(d.data, PvData::Binary { want_thumb: true });
        let mime = d.mime.clone();
        let kind = match d.data {
            PvData::Video => PvKind::Video,
            PvData::Audio => PvKind::Audio,
            PvData::Dir { kids, nd, nf, bytes } => PvKind::Dir { kids: kids.into_iter().map(Rc::new).collect(), nd, nf, bytes },
            PvData::Image { pic, dims } => PvKind::Image { pic: pic.and_then(media::decoded_pic), dims },
            PvData::Thumb(p) => match media::decoded_pic(p) {
                Some(p) => PvKind::Thumb(p),
                None => PvKind::Binary,
            },
            PvData::Text { lines, truncated, mode } => PvKind::Text { lines, truncated, mode, hl: RefCell::new(HashMap::new()) },
            PvData::Binary { .. } => PvKind::Binary,
            PvData::Error(m) => PvKind::Error(m),
        };
        self.st().pv = Some(Pv { e: Some(e.clone()), kind, desc: d.desc, target: d.target, created: d.created });
        self.preview.queue_draw();
        if want_thumb && attempt < 3 {
            if attempt == 0 {
                media::ask_tumbler(&e.path, &mime);
            }
            let w = self.weak();
            glib::timeout_add_local_once(Duration::from_millis(900), move || {
                if let Some(w) = w.upgrade() {
                    if w.st().pv_gen == gen {
                        w.load_preview(e, gen, attempt + 1);
                    }
                }
            });
        }
    }

    pub fn click_select(&self, i: usize, ctrl: bool, shift: bool) {
        {
            let mut s = self.st();
            let t = s.tm();
            let Some(e) = t.view.get(i).cloned() else { return };
            match (shift, t.anchor) {
                (true, Some(a)) => {
                    let (lo, hi) = (a.min(i), a.max(i));
                    if !ctrl {
                        t.sel.clear();
                    }
                    let add: Vec<PathBuf> = t.view[lo..=hi.min(t.view.len() - 1)].iter().map(|x| x.path.clone()).collect();
                    t.sel.extend(add);
                }
                _ if ctrl => {
                    if !t.sel.remove(&e.path) {
                        t.sel.insert(e.path.clone());
                    }
                    t.anchor = Some(i);
                }
                _ => {
                    t.sel = HashSet::from([e.path.clone()]);
                    t.anchor = Some(i);
                }
            }
            t.cursor = i as i64;
        }
        self.schedule_preview(45);
        self.cv().queue_draw();
    }

    pub fn move_cursor(&self, i: i64, shift: bool) {
        {
            let mut s = self.st();
            let t = s.tm();
            if t.view.is_empty() {
                return;
            }
            let i = if t.cursor < 0 { 0 } else { i }.clamp(0, t.view.len() as i64 - 1) as usize;
            if shift {
                let a = *t.anchor.get_or_insert(if t.cursor >= 0 { t.cursor as usize } else { i });
                let (lo, hi) = (a.min(i), a.max(i));
                t.sel = t.view[lo..=hi].iter().map(|x| x.path.clone()).collect();
            } else {
                t.sel = HashSet::from([t.view[i].path.clone()]);
                t.anchor = Some(i);
            }
            t.cursor = i as i64;
        }
        self.ensure_visible();
        self.schedule_preview(45);
        self.cv().queue_draw();
    }

    pub fn ensure_visible(&self) {
        {
            let mut s = self.st();
            s.reveal = true;
            s.apply_reveal();
            s.reveal = true;
        }
        self.cv().queue_draw();
    }

    pub fn select_all(&self) {
        {
            let mut s = self.st();
            let t = s.tm();
            t.sel = t.view.iter().map(|e| e.path.clone()).collect();
        }
        self.schedule_preview(45);
        self.cv().queue_draw();
    }

    pub fn activate(self: &Rc<Self>, entries: Option<Vec<Rc<Entry>>>) {
        let entries = entries.unwrap_or_else(|| self.st().targets());
        if entries.is_empty() {
            return;
        }
        if entries.len() == 1 && entries[0].is_dir {
            self.navigate(&entries[0].path.clone(), true, None);
            return;
        }
        // In a picker, double-click / Enter on files picks them instead of opening them.
        if self.st().pick.is_some() {
            if entries.iter().any(|e| !e.is_dir) {
                self.pick_choose(Some(entries));
            }
            return;
        }
        if entries.iter().all(|e| !e.is_dir && archive::is_archive(&e.path)) {
            let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
            self.extract_archives(&paths, false);
            return;
        }
        let mut groups: Vec<(gio::AppInfo, Vec<PathBuf>)> = vec![];
        for e in entries.iter().filter(|e| !e.is_dir) {
            let apps = sys::ranked_apps(&model::mime_of(&e.path, false));
            let Some(app) = apps.into_iter().next() else {
                self.choose_app(&[e.path.clone()]);
                continue;
            };
            match groups.iter_mut().find(|(a, _)| a.id() == app.id()) {
                Some(g) => g.1.push(e.path.clone()),
                None => groups.push((app, vec![e.path.clone()])),
            }
        }
        for (app, paths) in groups {
            self.launch(&app, &paths);
        }
    }

    pub fn launch(&self, app: &gio::AppInfo, paths: &[PathBuf]) {
        let (_cats, term) = sys::app_meta(app);
        if term && self.term.available() && self.term.shell_idle() {
            let cmd = app.commandline().map(|c| c.display().to_string()).unwrap_or_else(|| app.executable().display().to_string());
            let q = paths.iter().map(|p| sys::quote_path(p)).collect::<Vec<_>>().join(" ");
            let rx = regex::Regex::new(r"%[fFuU]").unwrap();
            let mut line = rx.replace_all(&cmd, regex::NoExpand(&q)).into_owned();
            line = regex::Regex::new(r"%[a-zA-Z]").unwrap().replace_all(&line, "").into_owned();
            if line == cmd {
                line = format!("{line} {q}");
            }
            self.term.send(&format!("\x15{}\n", line.trim()));
            self.show_term(true);
            self.term.grab_focus();
            self.say(&format!("{} → terminal", app.display_name()), ACC);
            return;
        }
        let ctx = gdk::Display::default().and_then(|d| d.app_launch_context());
        let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
        match app.launch(&files, ctx.as_ref()) {
            Ok(()) => self.say(&format!("opening with {}", app.display_name()), ACC),
            Err(e) => self.say(e.message(), RED),
        }
    }

    pub fn open_cloud(&self, c: &Cloud) {
        let ws = sys::own_workspace();
        let cls = Win::cloud_running(&self.st(), c);
        let addr = |w: &serde_json::Value| w.get("address").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let wsid = |w: &serde_json::Value| w.get("workspace").and_then(|v| v.get("id")).and_then(|v| v.as_i64());
        let class = |w: &serde_json::Value, k: &str| w.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        if let Some(ws) = ws {
            let mine = CLOUD_WINDOWS.with(|m| m.borrow().get(&c.name).cloned());
            let cmd = sys::cloud_command(&c.app).unwrap_or_default().join(" ");
            let pwa = regex::Regex::new(r"--app-id=([a-z]{16,})").unwrap().captures(&cmd).map(|m| m[1].to_string());
            let ours = |w: &serde_json::Value| {
                let k = format!("{} {}", class(w, "class"), class(w, "initialClass"));
                Some(addr(w)) == mine
                    || pwa.as_ref().map(|p| k.contains(p.as_str())).unwrap_or(false)
                    || cls.as_ref().map(|c| class(w, "class") == *c || class(w, "initialClass") == *c).unwrap_or(false)
            };
            let wins: Vec<serde_json::Value> = sys::hypr_clients().into_iter().filter(|w| class(w, "class") != "lunar" && ours(w)).collect();
            if !wins.is_empty() {
                let w = wins.iter().find(|x| wsid(x) == Some(ws)).unwrap_or(&wins[0]);
                if wsid(w) != Some(ws) {
                    sys::hypr(&["movetoworkspace", &format!("{ws},address:{}", addr(w))]);
                }
                sys::hypr(&["focuswindow", &format!("address:{}", addr(w))]);
                self.say(&format!("{} — beside lunar", c.name), ACC);
                return;
            }
        }
        let before: HashSet<String> = sys::hypr_clients().iter().map(addr).collect();
        let argv = sys::cloud_command(&c.app);
        let r = match &argv {
            Some(a) if sys::BROWSERS.contains(&file_name(Path::new(&a[0])).as_str()) => sys::spawn(a, None).map_err(|e| e.to_string()),
            _ => {
                let ctx = gdk::Display::default().and_then(|d| d.app_launch_context());
                c.app.launch(&[], ctx.as_ref()).map_err(|e| e.message().to_string())
            }
        };
        if let Err(e) = r {
            self.say(&e, RED);
            return;
        }
        self.say(&format!("opening {}…", c.name), ACC);
        let Some(ws) = ws else { return };
        let tries = Cell::new(0);
        let w = self.weak();
        let name = c.name.clone();
        glib::timeout_add_local(Duration::from_millis(300), move || {
            tries.set(tries.get() + 1);
            let fresh: Vec<serde_json::Value> = sys::hypr_clients()
                .into_iter()
                .filter(|x| !before.contains(&addr(x)) && class(x, "class") != "lunar" && x.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true))
                .collect();
            if let Some(x) = fresh.first() {
                if wsid(x) != Some(ws) {
                    sys::hypr(&["movetoworkspace", &format!("{ws},address:{}", addr(x))]);
                }
                sys::hypr(&["focuswindow", &format!("address:{}", addr(x))]);
                CLOUD_WINDOWS.with(|m| m.borrow_mut().insert(name.clone(), addr(x)));
                if let Some(w) = w.upgrade() {
                    w.say(&format!("{name} — beside lunar"), ACC);
                }
                return glib::ControlFlow::Break;
            }
            if tries.get() < 40 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
        });
    }

    pub fn eject(self: &Rc<Self>, path: &Path) {
        let mount = match gio::File::for_path(path).find_enclosing_mount(None::<&gio::Cancellable>) {
            Ok(m) => m,
            Err(e) => {
                self.say(e.message(), RED);
                return;
            }
        };
        let cwd = self.st().t().cwd.clone();
        if cwd.starts_with(path) {
            self.navigate(&model::home(), true, None);
        }
        let name = mount.name().to_string();
        let op = gtk::MountOperation::new(Some(&self.window));
        let can_eject = mount.can_eject();
        let w = self.weak();
        let done = move |r: Result<(), glib::Error>| {
            if let Some(w) = w.upgrade() {
                match r {
                    Ok(()) => w.say(&format!("{name} ejected — safe to remove"), ACC),
                    Err(e) => w.say(e.message(), RED),
                }
                let w2 = w.me.borrow().clone();
                glib::timeout_add_local_once(Duration::from_millis(600), move || {
                    if let Some(w) = w2.upgrade() {
                        w.load_places();
                    }
                });
            }
        };
        if can_eject {
            mount.eject_with_operation(gio::MountUnmountFlags::NONE, Some(&op), None::<&gio::Cancellable>, done);
        } else {
            mount.unmount_with_operation(gio::MountUnmountFlags::NONE, Some(&op), None::<&gio::Cancellable>, done);
        }
    }

    pub fn go_back(self: &Rc<Self>) {
        if self.st().t().virt.is_some() {
            self.exit_virtual(false);
            return;
        }
        let p = {
            let mut s = self.st();
            let t = s.tm();
            if t.hpos <= 0 {
                return;
            }
            t.hpos -= 1;
            t.history[t.hpos as usize].clone()
        };
        self.navigate(&p, false, None);
    }

    pub fn go_fwd(self: &Rc<Self>) {
        let p = {
            let mut s = self.st();
            let t = s.tm();
            if t.hpos + 1 >= t.history.len() as i64 {
                return;
            }
            t.hpos += 1;
            t.history[t.hpos as usize].clone()
        };
        self.navigate(&p, false, None);
    }

    pub fn go_up(self: &Rc<Self>) {
        if self.st().t().virt.is_some() {
            self.exit_virtual(false);
            return;
        }
        let cwd = self.st().t().cwd.clone();
        if cwd != Path::new("/") {
            self.navigate(&parent(&cwd), true, None);
        }
    }

    pub fn add_bookmark(&self, path: Option<&Path>) {
        let path = path.map(Path::to_path_buf).unwrap_or_else(|| self.st().t().cwd.clone());
        let f = sys::bookmarks_file();
        let u = model::uri(&path);
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        if text.lines().any(|l| l.split(' ').next() == Some(u.as_str())) {
            self.say("already pinned", ACC);
            return;
        }
        let _ = std::fs::create_dir_all(parent(&f));
        let r = std::fs::OpenOptions::new().create(true).append(true).open(&f).and_then(|mut fh| {
            use std::io::Write;
            writeln!(fh, "{u}")
        });
        match r {
            Ok(()) => {
                self.load_places();
                self.say(&format!("pinned {} to the sidebar", pretty(&path)), ACC);
            }
            Err(e) => self.say(&e.to_string(), RED),
        }
    }

    pub fn remove_bookmark(&self, path: &Path) {
        let f = sys::bookmarks_file();
        let u = model::uri(path);
        let lines: Vec<String> = std::fs::read_to_string(&f).unwrap_or_default().lines().filter(|l| l.split(' ').next() != Some(u.as_str())).map(str::to_string).collect();
        let body = lines.join("\n") + if lines.is_empty() { "" } else { "\n" };
        match std::fs::write(&f, body) {
            Ok(()) => {
                self.load_places();
                self.say("unpinned", ACC);
            }
            Err(e) => self.say(&e.to_string(), RED),
        }
    }

    pub fn set_clip(&self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() {
            return;
        }
        let gen = self.clip_gen.get() + 1;
        self.clip_gen.set(gen);
        let targets: Vec<gtk::TargetEntry> = CLIP_TARGETS.iter().enumerate().map(|(i, n)| gtk::TargetEntry::new(n, gtk::TargetFlags::empty(), i as u32)).collect();
        let uris: Vec<String> = paths.iter().map(|p| model::uri(p)).collect();
        let plain: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        let guard = ClipGuard { w: self.weak(), gen };
        let ok = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_with_data(&targets, move |_c, sd, info| {
            let _ = &guard;
            match CLIP_TARGETS.get(info as usize).copied() {
                Some("x-special/gnome-copied-files") => {
                    let body = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
                    sd.set(&sd.target(), 8, body.as_bytes());
                }
                Some("text/uri-list") => {
                    let u: Vec<&str> = uris.iter().map(String::as_str).collect();
                    sd.set_uris(&u);
                }
                _ => {
                    sd.set_text(&plain.join("\n"));
                }
            }
        });
        if !ok {
            self.say("couldn't take the clipboard", RED);
            return;
        }
        let n = paths.len();
        self.st().clip = Some((paths, cut));
        self.say(&format!("{} {}", if cut { "cut" } else { "copied" }, plural(n, "item")), ACC);
        self.redraw_files();
        self.status.queue_draw();
    }

    fn clip_lost(&self, gen: u64) {
        if self.clip_gen.get() != gen || !self.alive.get() {
            return;
        }
        if let Ok(mut s) = self.s.try_borrow_mut() {
            s.clip = None;
        }
        self.redraw_files();
        self.status.queue_draw();
    }

    pub fn paste_into(self: &Rc<Self>, dest: Option<PathBuf>) {
        let dest = dest.unwrap_or_else(|| self.st().t().cwd.clone());
        let w = self.weak();
        read_clip_files(Box::new(move |paths, cut| {
            let Some(w) = w.upgrade() else { return };
            let Some(paths) = paths else {
                w.say("nothing to paste", AMBER);
                return;
            };
            if cut {
                w.run_job(JobKind::Move, paths, Some(dest));
                let mut s = w.st();
                if s.clip.as_ref().map(|c| c.1).unwrap_or(false) {
                    s.clip = None;
                }
            } else {
                w.run_job(JobKind::Copy, paths, Some(dest));
            }
        }));
    }

    pub fn run_job(&self, kind: JobKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) -> Arc<Job> {
        let job = fo::start(self.id, kind, sources, dest);
        let guard = self.app.hold();
        HOLDS.with(|h| h.borrow_mut().insert(job.id, guard));
        self.status.queue_draw();
        job
    }

    fn fx_redraw(&self, area: FxArea) {
        match area {
            FxArea::Side => self.side.queue_draw(),
            FxArea::Header => self.header.queue_draw(),
            FxArea::Canvas(k) => {
                if let Some(c) = self.canvases.get(k) {
                    c.queue_draw();
                }
            }
        }
    }

    fn ensure_fx_tick(self: &Rc<Self>) {
        if self.fx_timer.borrow().is_some() {
            return;
        }
        let w = self.weak();
        let id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(w) = w.upgrade() else { return glib::ControlFlow::Break };
            if !w.alive.get() {
                return glib::ControlFlow::Break;
            }
            let reduced = crate::theme::reduced_motion();
            let (hover_area, pulse_area, spring, active) = {
                let mut fx = w.fx.borrow_mut();
                let hover_area = fx.hover.as_ref().map(|h| h.area);
                let hover_anim = !reduced && fx.hover.as_ref().is_some_and(|h| h.since.elapsed().as_secs_f64() < FX_HOVER_DUR);
                let mut pulse_area = None;
                let mut pulse_anim = false;
                if let Some(p) = &fx.pulse {
                    pulse_area = Some(p.area);
                    if p.since.elapsed().as_secs_f64() >= FX_DROP_DUR {
                        fx.pulse = None;
                    } else {
                        pulse_anim = true;
                    }
                }
                let mut spring = None;
                if let Some(d) = &fx.dwell {
                    if d.start.elapsed().as_secs_f64() >= TAB_DWELL_DUR {
                        spring = Some(d.tab);
                        fx.dwell = None;
                    }
                }
                let dwell_anim = fx.dwell.is_some();
                (hover_area, pulse_area, spring, hover_anim || pulse_anim || dwell_anim)
            };
            if let Some(a) = hover_area {
                w.fx_redraw(a);
            }
            if let Some(a) = pulse_area {
                w.fx_redraw(a);
            }
            if let Some(i) = spring {
                w.spring_tab(i);
            }
            if active {
                glib::ControlFlow::Continue
            } else {
                *w.fx_timer.borrow_mut() = None;
                glib::ControlFlow::Break
            }
        });
        *self.fx_timer.borrow_mut() = Some(id);
    }

    pub fn set_fx_hover(self: &Rc<Self>, area: FxArea, hit: Hit, rect: Rect, col: Col) {
        let mut redraw = Vec::new();
        let mut entered = false;
        let mut dwell_tab = None;
        if area == FxArea::Header {
            if let Hit::Tab(i) = &hit {
                let s = self.st();
                if *i != s.tab && s.tabs.get(*i).is_some_and(|t| t.virt.is_none()) {
                    dwell_tab = Some(*i);
                }
            }
        }
        {
            let mut fx = self.fx.borrow_mut();
            if let Some(h) = fx.hover.as_mut().filter(|h| h.area == area && h.hit == hit) {
                if h.rect != rect || h.col != col {
                    h.rect = rect;
                    h.col = col;
                    redraw.push(area);
                }
            } else {
                entered = true;
                if let Some(old) = fx.hover.replace(FxHover { area, hit, rect, col, since: Instant::now() }) {
                    redraw.push(old.area);
                }
                redraw.push(area);
                fx.dwell = dwell_tab.map(|tab| TabDwell { tab, start: Instant::now() });
            }
        }
        for a in redraw {
            self.fx_redraw(a);
        }
        if entered && (dwell_tab.is_some() || !crate::theme::reduced_motion()) {
            self.ensure_fx_tick();
        }
    }

    pub fn clear_fx_hover(self: &Rc<Self>, area: Option<FxArea>) {
        let (old, clear_dwell) = {
            let mut fx = self.fx.borrow_mut();
            let hit = area.map_or(true, |a| fx.hover.as_ref().is_some_and(|h| h.area == a));
            if hit {
                let old = fx.hover.take();
                let d = fx.dwell.take();
                (old, d.is_some())
            } else {
                (None, false)
            }
        };
        match old {
            Some(h) => self.fx_redraw(h.area),
            None if clear_dwell => self.header.queue_draw(),
            None => {}
        }
    }

    pub fn pulse_fx(self: &Rc<Self>, area: FxArea, rect: Rect, col: Col) {
        let mut redraw = vec![area];
        {
            let mut fx = self.fx.borrow_mut();
            if let Some(old) = fx.pulse.replace(FxPulse { area, rect, col, since: Instant::now() }) {
                if old.area != area {
                    redraw.push(old.area);
                }
            }
        }
        for a in redraw {
            self.fx_redraw(a);
        }
        self.ensure_fx_tick();
    }

    pub fn begin_drag_fx(self: &Rc<Self>, pane: usize, paths: Vec<PathBuf>) {
        self.fx.borrow_mut().src = Some(DragSrcFx { pane, paths: paths.into_iter().collect() });
        if let Some(c) = self.canvases.get(pane) {
            c.queue_draw();
        }
    }

    pub fn end_drag_fx(self: &Rc<Self>) {
        let pane = self.fx.borrow_mut().src.take().map(|s| s.pane);
        {
            let mut fx = self.fx.borrow_mut();
            fx.hover = None;
            fx.dwell = None;
        }
        if let Some(c) = pane.and_then(|k| self.canvases.get(k)) {
            c.queue_draw();
        }
        self.side.queue_draw();
        self.header.queue_draw();
    }

    fn spring_tab(self: &Rc<Self>, i: usize) {
        let active = self.st().tab;
        if i != active && self.st().tabs.get(i).is_some_and(|t| t.virt.is_none()) {
            self.switch_tab(i as i64);
        }
        {
            let mut fx = self.fx.borrow_mut();
            fx.hover = None;
            fx.dwell = None;
        }
        self.header.queue_draw();
    }

    pub fn source_dim(&self, pane: usize, path: &Path) -> f64 {
        if let Some(src) = &self.fx.borrow().src {
            if src.pane == pane && src.paths.contains(path) {
                return 0.40;
            }
        }
        1.0
    }

    pub fn extract_archives(self: &Rc<Self>, paths: &[PathBuf], here: bool) {
        if paths.is_empty() {
            return;
        }
        let mut taken = HashSet::new();
        for archive in paths {
            let dest = if here {
                parent(archive)
            } else {
                archive::unique_folder(archive, &mut taken)
            };
            self.run_job(JobKind::Extract, vec![archive.clone()], Some(dest));
        }
        let what = if paths.len() == 1 {
            format!("“{}”", file_name(&paths[0]))
        } else {
            plural(paths.len(), "archive")
        };
        self.say(&format!("extracting {what}…"), ACC);
    }

    /// Start a conversion, first asking for anything it needs (the target size for Compress to a Size).
    fn start_convert(&self, op: crate::convert::Op, sources: Vec<PathBuf>) {
        let op = match op {
            crate::convert::Op::Shrink(0) => {
                let sizes: Vec<u64> = sources.iter().map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).collect();
                match dialogs::ask_target_size(Some(&self.window), &sources, &sizes) {
                    Some(bytes) => crate::convert::Op::Shrink(bytes),
                    None => return,
                }
            }
            op => op,
        };
        self.run_convert(op, sources);
    }

    pub fn run_convert(&self, op: crate::convert::Op, sources: Vec<PathBuf>) {
        let job = fo::start_convert(self.id, op, sources);
        let guard = self.app.hold();
        HOLDS.with(|h| h.borrow_mut().insert(job.id, guard));
        self.status.queue_draw();
    }

    /// "converted “a.md” → a.pdf", with the size change for compression.
    fn convert_summary(job: &Job, results: &[PathBuf], what: &str) -> String {
        let verb = job.op.as_ref().map(|o| o.done_verb()).unwrap_or("converted");
        if results.is_empty() {
            return format!("nothing to convert — {what} already in that format");
        }
        let names: Vec<String> = results.iter().take(2).map(|r| file_name(r)).collect();
        let more = if results.len() > 2 { format!(" +{}", results.len() - 2) } else { String::new() };
        let mut m = format!("{verb} {what} → {}{more}", names.join(", "));
        if matches!(job.op, Some(crate::convert::Op::Compress(_) | crate::convert::Op::Shrink(_))) && results.len() == 1 && job.sources.len() == 1 {
            let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            let (a, b) = (size(&job.sources[0]), size(&results[0]));
            if a > 0 {
                m += &format!(" ({} → {}, −{:.0}%)", crate::model::hsize(a), crate::model::hsize(b), (1.0 - b as f64 / a as f64) * 100.0);
            }
        }
        m
    }

    pub fn job_done(self: &Rc<Self>, job: &Arc<Job>) {
        let p = job.p.lock().unwrap();
        let n = job.sources.len();
        let what = if n == 1 { format!("“{}”", file_name(&job.sources[0])) } else { plural(n, "item") };
        let (msg, col) = if job.state() == State::Cancelled {
            (format!("cancelled — {}", job.title().to_lowercase()), AMBER)
        } else if !p.errors.is_empty() {
            let more = if p.errors.len() > 1 { format!(" (+{} more)", p.errors.len() - 1) } else { String::new() };
            (format!("failed: {}{more}", p.errors[0]), RED)
        } else if job.kind == JobKind::Convert {
            match p.notes.first() {
                // e.g. a size target that couldn't be reached: the result is still there, but say so.
                Some(n) => (format!("{} — {n}", Self::convert_summary(job, &p.results, &what)), AMBER),
                None => (Self::convert_summary(job, &p.results, &what), ACC),
            }
        } else {
            let verb = match job.kind {
                JobKind::Copy => "copied",
                JobKind::Move => "moved",
                JobKind::Link => "linked",
                JobKind::Trash => "moved to Trash",
                JobKind::Delete => "deleted",
                JobKind::Extract => "extracted",
                JobKind::Convert => "converted",
            };
            (format!("{verb} {what}") + &job.dest.as_ref().map(|d| format!(" → {}", pretty(d))).unwrap_or_default(), ACC)
        };
        let results: HashSet<PathBuf> = p.results.iter().cloned().collect();
        drop(p);
        self.say(&msg, col);
        for k in self.panes() {
            self.with_pane(k, || self.after_job(&results));
        }
        self.refresh_badges();
        self.redraw_files();
    }

    fn after_job(self: &Rc<Self>, results: &HashSet<PathBuf>) {
        let cwd = self.st().t().cwd.clone();
        let mine: HashSet<PathBuf> = results.iter().filter(|r| parent(r) == cwd).cloned().collect();
        self.refresh(true);
        if !mine.is_empty() && self.st().t().virt.is_none() {
            {
                let mut s = self.st();
                let t = s.tm();
                t.sel = t.view.iter().filter(|e| mine.contains(&e.path)).map(|e| e.path.clone()).collect();
                if let Some(first) = t.view.iter().position(|e| mine.contains(&e.path)) {
                    t.cursor = first as i64;
                    t.anchor = Some(first);
                }
            }
            self.ensure_visible();
            self.schedule_preview(45);
        }
        self.cv().queue_draw();
    }

    pub fn op_trash(self: &Rc<Self>) {
        let t: Vec<PathBuf> = self.st().targets().iter().map(|e| e.path.clone()).collect();
        if !t.is_empty() {
            self.run_job(JobKind::Trash, t, None);
        }
    }

    pub fn op_delete(self: &Rc<Self>) {
        let t: Vec<PathBuf> = self.st().targets().iter().map(|e| e.path.clone()).collect();
        if !t.is_empty() && dialogs::confirm_delete(Some(&self.window), &t) {
            self.run_job(JobKind::Delete, t, None);
        }
    }

    pub fn op_rename(self: &Rc<Self>) {
        let t = self.st().targets();
        if t.len() == 1 {
            let e = t[0].clone();
            let (name0, folder) = (e.name.clone(), parent(&e.path));
            let check: Box<dyn Fn(&str) -> Option<String>> = Box::new(move |n: &str| {
                fo::name_problem(n).or_else(|| (n != name0 && std::fs::symlink_metadata(folder.join(n)).is_ok()).then(|| format!("“{n}” already exists")))
            });
            let name = dialogs::ask_name(Some(&self.window), "Rename", &format!("New name for “{}”", e.name), &e.name, "Rename", check, !e.is_dir);
            if let Some(name) = name.filter(|n| *n != e.name) {
                match fo::rename(&e.path, &name) {
                    Ok(new) => {
                        self.say(&format!("renamed → {name}"), ACC);
                        self.changed(Some(&file_name(&new)));
                    }
                    Err(m) => self.say(&m, RED),
                }
            }
        } else if !t.is_empty() {
            let paths: Vec<PathBuf> = t.iter().map(|e| e.path.clone()).collect();
            if let Some(plan) = dialogs::bulk_rename(Some(&self.window), &paths) {
                match fo::bulk_rename(&plan) {
                    Ok(done) => {
                        self.say(&format!("renamed {}", plural(done.len(), "item")), ACC);
                        self.changed(None);
                    }
                    Err(m) => self.say(&m, RED),
                }
            }
        }
    }

    pub fn props(self: &Rc<Self>, paths: Vec<PathBuf>) {
        let w = self.weak();
        let cb: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(w) = w.upgrade() {
                w.refresh(true);
            }
        });
        dialogs::properties(Some(&self.window), &paths, Some(cb), sys::best_app_id);
    }

    pub fn op_properties(self: &Rc<Self>) {
        let (t, cwd) = {
            let s = self.st();
            (s.targets(), s.t().cwd.clone())
        };
        self.props(if t.is_empty() { vec![cwd] } else { t.iter().map(|e| e.path.clone()).collect() });
    }

    pub fn changed(self: &Rc<Self>, select: Option<&str>) {
        self.refresh(true);
        let Some(sel) = select else { return };
        let found = {
            let mut s = self.st();
            if s.t().virt.is_some() {
                return;
            }
            let t = s.tm();
            match t.view.iter().position(|e| e.name == sel) {
                Some(i) => {
                    t.sel = HashSet::from([t.view[i].path.clone()]);
                    t.cursor = i as i64;
                    t.anchor = Some(i);
                    true
                }
                None => false,
            }
        };
        if found {
            self.ensure_visible();
            self.schedule_preview(45);
            self.cv().queue_draw();
        }
    }

    fn create(self: &Rc<Self>, folder: bool, template: Option<PathBuf>) {
        if self.st().t().virt.is_some() {
            self.say("open a folder first", AMBER);
            return;
        }
        let cwd = self.st().t().cwd.clone();
        let c2 = cwd.clone();
        let check: Box<dyn Fn(&str) -> Option<String>> =
            Box::new(move |n: &str| fo::name_problem(n).or_else(|| std::fs::symlink_metadata(c2.join(n)).is_ok().then(|| format!("“{n}” already exists"))));
        let initial = if folder { "New Folder".to_string() } else { template.as_ref().map(|t| file_name(t)).unwrap_or_else(|| "New File".into()) };
        let name = dialogs::ask_name(
            Some(&self.window),
            if folder { "Create Folder" } else { "Create Document" },
            if folder { "Name for the new folder" } else { "Name for the new file" },
            &initial,
            "Create",
            check,
            !folder,
        );
        let Some(name) = name else { return };
        let r = if folder { fo::create_folder(&cwd, &name) } else { fo::create_file(&cwd, &name, template.as_deref()) };
        match r {
            Ok(_) => {
                self.say(&format!("created {name}"), ACC);
                self.changed(Some(&name));
            }
            Err(m) => self.say(&m, RED),
        }
    }

    pub fn new_folder(self: &Rc<Self>) {
        self.create(true, None);
    }

    pub fn new_file(self: &Rc<Self>, template: Option<PathBuf>) {
        self.create(false, template);
    }

    pub fn new_window_here(&self) {
        let cwd = self.st().t().cwd.clone();
        crate::app::new_window(&self.app, cwd, None, None);
    }

    pub fn choose_app(&self, paths: &[PathBuf]) {
        let Some((app, always)) = dialogs::choose_app(Some(&self.window), &paths[0]) else { return };
        if always {
            if let Err(e) = app.set_as_default_for_type(&model::mime_of(&paths[0], false)) {
                self.say(e.message(), RED);
            }
        }
        self.launch(&app, paths);
    }

    fn send_to_menu(self: &Rc<Self>, paths: &[PathBuf]) -> Option<gtk::Menu> {
        let sub = gtk::Menu::new();
        let mut n = 0;
        let spawn = |argv: Vec<String>| {
            let w = self.weak();
            Box::new(move || {
                if let Err(e) = sys::spawn(&argv, None) {
                    if let Some(w) = w.upgrade() {
                        w.say(&e.to_string(), RED);
                    }
                }
            }) as Box<dyn Fn()>
        };
        let ps: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        if model::which("xdg-email").is_some() {
            let mut a = vec!["xdg-email".to_string()];
            for p in &ps {
                a.push("--attach".into());
                a.push(p.clone());
            }
            sub.append(&menu_item("Mail Recipient", Some("mail-send"), None, true, spawn(a)));
            n += 1;
        }
        if model::which("blueman-sendto").is_some() {
            let mut a = vec!["blueman-sendto".to_string()];
            a.extend(ps.iter().cloned());
            sub.append(&menu_item("Bluetooth Device", Some("bluetooth"), None, true, spawn(a)));
            n += 1;
        }
        let cwd = self.st().t().cwd.clone();
        if let Some(desk) = glib::user_special_dir(glib::UserDirectory::Desktop).filter(|d| d.is_dir() && *d != cwd) {
            let p = paths.to_vec();
            sub.append(&menu_item("Desktop (Create Link)", Some("user-desktop"), None, true, self.cb(move |w| {
                w.run_job(JobKind::Link, p.clone(), Some(desk.clone()));
            })));
            n += 1;
        }
        let devices = self.st().devices.clone();
        for d in devices.into_iter().filter(|d| d.path.starts_with("/run/media/") && d.path != cwd) {
            let p = paths.to_vec();
            let dp = d.path.clone();
            sub.append(&menu_item(&format!("{} (Copy)", d.label), Some("drive-removable-media"), None, true, self.cb(move |w| {
                w.run_job(JobKind::Copy, p.clone(), Some(dp.clone()));
            })));
            n += 1;
        }
        for app in sys::sendto_apps() {
            let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
            let a = app.clone();
            sub.append(&menu_item_ic(&app.display_name(), Ic::G(app.icon()), None, true, Some(Box::new(move || {
                let _ = a.launch(&files, None::<&gio::AppLaunchContext>);
            }))));
            n += 1;
        }
        (n > 0).then_some(sub)
    }

    pub fn copy_path(&self) {
        let p = {
            let s = self.st();
            let t = s.targets();
            if t.is_empty() { s.t().cwd.display().to_string() } else { t.iter().map(|e| e.path.display().to_string()).collect::<Vec<_>>().join("\n") }
        };
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&p);
        self.say("path copied", ACC);
    }

    fn run_action(&self, a: &sys::Action, paths: &[PathBuf]) {
        let cmd = sys::uca_expand(&a.command, paths);
        let cwd = match paths.first() {
            Some(p) if !p.is_dir() => parent(p),
            Some(p) => p.clone(),
            None => self.st().t().cwd.clone(),
        };
        match sys::spawn(&["/bin/sh".into(), "-c".into(), cmd], Some(&cwd)) {
            Ok(()) => self.say(&a.name, ACC),
            Err(e) => self.say(&e.to_string(), RED),
        }
    }

    pub fn term_cd(&self, path: Option<&Path>) {
        let path = path.map(Path::to_path_buf).unwrap_or_else(|| self.st().t().cwd.clone());
        self.show_term(true);
        if !self.term.available() {
            self.say("terminal needs vte3 — sudo pacman -S vte3", AMBER);
            return;
        }
        if self.term.pid.get() <= 0 {
            *self.term.last_cwd.borrow_mut() = Some(path.clone());
            self.say(&format!("terminal → {}", pretty(&path)), ACC);
            return;
        }
        if !self.term.shell_idle() {
            self.say("terminal is busy — finish the running command first", AMBER);
            return;
        }
        *self.term.last_cwd.borrow_mut() = Some(path.clone());
        self.term.send(&format!("\x15 cd -- {}\n", sys::quote_path(&path)));
        self.say(&format!("terminal → {}", pretty(&path)), ACC);
    }

    pub fn toggle_focus(&self) {
        if self.term.has_focus() {
            self.cv().grab_focus();
        } else {
            self.show_term(true);
            self.term.grab_focus();
        }
    }

    pub fn show_term(&self, on: bool) {
        if on == self.term.panel.is_visible() {
            return;
        }
        if on {
            self.term.ensure();
        }
        self.term.panel.set_visible(on);
        if cfg_get(|c| c.terminal) != on {
            cfg_set(|c| c.terminal = on);
        }
        if on && !self.st().split_done {
            let w = self.weak();
            glib::idle_add_local(move || match w.upgrade() {
                Some(w) if w.initial_split() => glib::ControlFlow::Continue,
                _ => glib::ControlFlow::Break,
            });
        }
        self.header.queue_draw();
        self.status.queue_draw();
    }

    pub fn toggle_term(&self) {
        if self.term.panel.is_visible() {
            self.show_term(false);
            self.cv().grab_focus();
        } else {
            self.show_term(true);
            self.term.grab_focus();
        }
    }

    pub fn toggle_details(&self) {
        cfg_set(|c| c.details = !c.details);
        self.layout(self.window.allocated_width());
        self.header.queue_draw();
        if cfg_get(|c| c.details) && self.window.allocated_width() < 1100 {
            self.say("the details pane shows when the window is wider than 1100 px", AMBER);
        }
    }

    pub fn toggle_hidden(self: &Rc<Self>) {
        cfg_set(|c| c.hidden = !c.hidden);
        let h = cfg_get(|c| c.hidden);
        self.say(if h { "hidden files shown" } else { "hidden files hidden" }, ACC);
        for k in self.panes() {
            self.with_pane(k, || self.rehide());
        }
    }

    fn rehide(self: &Rc<Self>) {
        let v = self.st().t().virt.clone();
        if let Some(v) = v.filter(|v| v.search) {
            self.run_search(&v.q);
            return;
        }
        {
            let mut s = self.st();
            let keep = s.current().map(|e| e.name.clone());
            s.rebuild(keep.as_deref(), false);
            let t = s.tm();
            let paths: HashSet<PathBuf> = t.view.iter().map(|e| e.path.clone()).collect();
            t.sel.retain(|p| paths.contains(p));
        }
        self.ensure_visible();
        self.schedule_preview(45);
        self.cv().queue_draw();
    }

    pub fn toggle_link(&self) {
        cfg_set(|c| c.link = !c.link);
        self.say(if cfg_get(|c| c.link) { "following the terminal's cd" } else { "not following the terminal" }, ACC);
        self.redraw();
    }

    pub fn glass(&self, delta: Option<f64>) {
        let v = match delta {
            None => 0.24,
            Some(d) => (cfg_get(|c| c.glass) + d).clamp(0.0, 0.90),
        };
        cfg_set(|c| c.glass = (v * 100.0).round() / 100.0);
        self.say(&format!("glass tint {}%", (v * 100.0).round()), ACC);
        self.window.queue_draw();
    }

    pub fn say(&self, msg: &str, col: Col) {
        if let Ok(mut s) = self.s.try_borrow_mut() {
            s.toast = Some((msg.to_string(), col, Instant::now()));
        }
        let w = self.weak();
        glib::timeout_add_local_once(Duration::from_millis(2700), move || {
            if let Some(w) = w.upgrade() {
                if w.alive.get() {
                    w.status.queue_draw();
                }
            }
        });
        self.status.queue_draw();
    }

    pub fn set_cursor(widget: &impl IsA<gtk::Widget>, clickable: bool) {
        if let Some(win) = widget.window() {
            let c = gdk::Cursor::from_name(&win.display(), if clickable { "pointer" } else { "default" });
            win.set_cursor(c.as_ref());
        }
    }

    fn tick_slow(&self) {
        if self.term.panel.is_visible() {
            self.term.panel.queue_draw();
        }
    }

    fn poll_term(self: &Rc<Self>) {
        if !self.term.available() || self.term.pid.get() <= 0 {
            return;
        }
        let Some(cwd) = self.term.cwd() else { return };
        if self.term.last_cwd.borrow().as_ref() == Some(&cwd) {
            return;
        }
        *self.term.last_cwd.borrow_mut() = Some(cwd.clone());
        self.term.panel.queue_draw();
        let here = self.st().t().cwd.clone();
        if cfg_get(|c| c.link) && cwd != here && cwd.is_dir() {
            self.navigate(&cwd, true, None);
        }
    }

    pub fn popup(&self, m: &gtk::Menu, ev: Option<&gdk::EventButton>) {
        m.show_all();
        if let Ok(mut s) = self.s.try_borrow_mut() {
            s.menu = Some(m.clone());
        }
        match ev {
            Some(ev) => m.popup_at_pointer(Some(ev)),
            // From the keyboard (Menu key, Shift+F10): open at the cursor row when it's on screen.
            None => match (self.cursor_rect(), self.cv().window()) {
                (Some(r), Some(win)) => m.popup_at_rect(&win, &r, gdk::Gravity::SouthWest, gdk::Gravity::NorthWest, None),
                _ => m.popup_at_widget(self.cv(), gdk::Gravity::Center, gdk::Gravity::NorthWest, None),
            },
        }
    }

    /// Where the keyboard cursor's item is drawn in the file view (a strip near the start of its
    /// name), if it's visible.
    fn cursor_rect(&self) -> Option<gdk::Rectangle> {
        let s = self.s.try_borrow().ok()?;
        let l = s.lay?;
        let i = usize::try_from(s.t().cursor).ok()?;
        if i >= s.t().view.len() {
            return None;
        }
        let x = l.x0 + (i % l.cols) as f64 * (l.cw + l.gap);
        let y = l.ay + l.pad + (i / l.cols) as f64 * l.rh - s.t().scroll;
        let h = if l.cols == 1 { l.rh } else { l.ch };
        if y + h < l.ay || y > l.ay + l.ah {
            return None;
        }
        Some(gdk::Rectangle::new((x + 40.0) as i32, y as i32, 200, h as i32))
    }

    pub fn popup_under(&self, m: &gtk::Menu, rect: Rect, widget: Option<&gtk::Widget>) {
        let widget = widget.cloned().unwrap_or_else(|| self.header.da.clone().upcast());
        m.show_all();
        self.st().menu = Some(m.clone());
        let r = gdk::Rectangle::new(rect.0 as i32, rect.1 as i32, rect.2 as i32, rect.3 as i32);
        if let Some(win) = widget.window() {
            m.popup_at_rect(&win, &r, gdk::Gravity::SouthWest, gdk::Gravity::NorthWest, None);
        }
    }

    pub fn item_menu(self: &Rc<Self>, ev: Option<&gdk::EventButton>) {
        let (t, virt) = {
            let s = self.st();
            (s.targets(), s.t().virt.is_some())
        };
        if t.is_empty() {
            self.bg_menu(ev);
            return;
        }
        let paths: Vec<PathBuf> = t.iter().map(|e| e.path.clone()).collect();
        let one = t[0].clone();
        let m = ctx_menu();
        let dir1 = t.len() == 1 && one.is_dir;
        if dir1 {
            let p = one.path.clone();
            m.append(&menu_item("Open", Some("folder-open"), Some("Enter"), true, self.cb(move |w| w.navigate(&p, true, None))));
            let p = one.path.clone();
            m.append(&menu_item("Open in New Tab", Some("tab-new"), Some("Middle-click"), true, self.cb(move |w| w.open_tab(Some(&p), false, None))));
            let p = one.path.clone();
            m.append(&menu_item("Open in Terminal", Some("utilities-terminal"), Some("F4"), true, self.cb(move |w| w.term_cd(Some(&p)))));
        } else {
            let apps = sys::ranked_apps(&model::mime_of(&one.path, false));
            let files: Vec<PathBuf> = paths.iter().filter(|p| !p.is_dir()).cloned().collect();
            if let Some(best) = apps.first().cloned() {
                let f = files.clone();
                let label = format!("Open With {}", best.display_name());
                let icon = best.icon();
                m.append(&menu_item_ic(&label, Ic::G(icon), Some("Enter"), true, Some(self.cb(move |w| w.launch(&best, &f)))));
            }
            let sub = ctx_menu();
            for a in apps.iter().skip(1) {
                let (a2, p) = (a.clone(), paths.clone());
                sub.append(&menu_item_ic(&a.display_name(), Ic::G(a.icon()), None, true, Some(self.cb(move |w| w.launch(&a2, &p)))));
            }
            if apps.len() > 1 {
                sub.append(&gtk::SeparatorMenuItem::new());
            }
            let f = if files.is_empty() { paths.clone() } else { files };
            sub.append(&menu_item("Other Application…", None, None, true, self.cb(move |w| w.choose_app(&f))));
            m.append(&sub_item("Open With", &sub));
        }
        if !t.is_empty() && t.iter().all(|e| !e.is_dir && archive::is_archive(&e.path)) {
            let p = paths.clone();
            m.append(&menu_item("Extract Here", Some("package-x-generic"), None, true, self.cb(move |w| w.extract_archives(&p, true))));
            let p = paths.clone();
            let label = if t.len() == 1 {
                let mut taken = HashSet::new();
                format!("Extract to “{}/”", file_name(&archive::unique_folder(&one.path, &mut taken)))
            } else {
                "Extract Each to a Folder".into()
            };
            m.append(&menu_item(&label, Some("folder-download"), None, true, self.cb(move |w| w.extract_archives(&p, false))));
        }
        if virt {
            let (p, n) = (parent(&one.path), one.name.clone());
            m.append(&menu_item("Open Containing Folder", Some("folder-open"), None, true, self.cb(move |w| w.navigate(&p, true, Some(&n)))));
        }
        let actions = sys::uca_match(&t.iter().map(|e| (e.path.clone(), e.is_dir)).collect::<Vec<_>>());
        if !actions.is_empty() {
            m.append(&gtk::SeparatorMenuItem::new());
            let mut subs: Vec<(String, gtk::Menu)> = vec![];
            for a in actions {
                let (a2, p) = (a.clone(), paths.clone());
                let icon = if a.icon.is_empty() { Ic::No } else { Ic::Name(&a.icon) };
                let it = menu_item_ic(&a.name, icon, None, true, Some(self.cb(move |w| w.run_action(&a2, &p))));
                if a.submenu.is_empty() {
                    m.append(&it);
                } else {
                    let sm = match subs.iter().find(|(n, _)| *n == a.submenu) {
                        Some((_, sm)) => sm.clone(),
                        None => {
                            let sm = ctx_menu();
                            m.append(&sub_item(&a.submenu, &sm));
                            subs.push((a.submenu.clone(), sm.clone()));
                            sm
                        }
                    };
                    sm.append(&it);
                }
            }
        }
        if !virt || paths.iter().all(|p| p.exists()) {
            self.convert_menus(&m, &paths);
        }
        if let Some(sub) = self.send_to_menu(&paths) {
            m.append(&sub_item("Send To", &sub));
        }
        m.append(&gtk::SeparatorMenuItem::new());
        let p = paths.clone();
        m.append(&menu_item("Cut", Some("edit-cut"), Some("Ctrl+X"), true, self.cb(move |w| w.set_clip(p.clone(), true))));
        let p = paths.clone();
        m.append(&menu_item("Copy", Some("edit-copy"), Some("Ctrl+C"), true, self.cb(move |w| w.set_clip(p.clone(), false))));
        if let Some(dest) = self.other_dir().filter(|d| paths.iter().any(|p| parent(p) != *d)) {
            let name = self.st().place_of(&dest).0;
            m.append(&menu_item(&format!("Copy to “{name}”"), Some("edit-copy"), Some("Shift+F5"), true, self.cb(|w| w.send_other(false))));
            m.append(&menu_item(&format!("Move to “{name}”"), Some("go-next"), Some("Shift+F6"), true, self.cb(|w| w.send_other(true))));
        }
        if dir1 {
            let p = one.path.clone();
            m.append(&menu_item("Paste Into Folder", Some("edit-paste"), None, true, self.cb(move |w| w.paste_into(Some(p.clone())))));
            let p = one.path.clone();
            m.append(&menu_item("Pin to Sidebar", Some("view-pin-symbolic"), None, true, self.cb(move |w| w.add_bookmark(Some(&p)))));
        }
        m.append(&menu_item("Copy Path", Some("edit-copy"), None, true, self.cb(|w| w.copy_path())));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Move to Trash", Some("user-trash"), Some("Delete"), true, self.cb(|w| w.op_trash())));
        m.append(&menu_item("Delete", Some("edit-delete"), Some("Shift+Del"), true, self.cb(|w| w.op_delete())));
        m.append(&gtk::SeparatorMenuItem::new());
        let rl = if t.len() == 1 { "Rename…".to_string() } else { format!("Bulk Rename {} Items…", t.len()) };
        m.append(&menu_item(&rl, Some("document-edit"), Some("F2"), true, self.cb(|w| w.op_rename())));
        let (folder, sel) = if one.is_dir { (one.path.clone(), None) } else { (parent(&one.path), Some(one.name.clone())) };
        m.append(&menu_item("Open in New Window", Some("window-new"), None, true, self.cb(move |w| { crate::app::new_window(&w.app, folder.clone(), sel.clone(), None); })));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Properties…", Some("document-properties"), Some("Alt+Enter"), true, self.cb(|w| w.op_properties())));
        self.popup(&m, ev);
    }

    fn templates_into(self: &Rc<Self>, m: &gtk::Menu, sep: bool) {
        let ts = templates();
        if sep && !ts.is_empty() {
            m.append(&gtk::SeparatorMenuItem::new());
        }
        for p in ts {
            let label = stem(&p);
            m.append(&menu_item(&label, None, None, true, self.cb(move |w| w.new_file(Some(p.clone())))));
        }
    }

    pub fn bg_menu(self: &Rc<Self>, ev: Option<&gdk::EventButton>) {
        let m = ctx_menu();
        let sub = ctx_menu();
        sub.append(&menu_item("Empty File", Some("text-x-generic"), None, true, self.cb(|w| w.new_file(None))));
        self.templates_into(&sub, false);
        m.append(&menu_item("Create Folder…", Some("folder-new"), Some("Ctrl+Shift+N"), true, self.cb(|w| w.new_folder())));
        m.append(&sub_item("Create Document", &sub));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Paste", Some("edit-paste"), Some("Ctrl+V"), true, self.cb(|w| w.paste_into(None))));
        m.append(&menu_item("Select All", Some("edit-select-all"), Some("Ctrl+A"), true, self.cb(|w| w.select_all())));
        let cwd = self.st().t().cwd.clone();
        let actions = sys::uca_match(&[(cwd.clone(), true)]);
        if !actions.is_empty() {
            m.append(&gtk::SeparatorMenuItem::new());
            for a in actions {
                let (a2, c) = (a.clone(), cwd.clone());
                let icon = if a.icon.is_empty() { Ic::No } else { Ic::Name(&a.icon) };
                m.append(&menu_item_ic(&a.name, icon, None, true, Some(self.cb(move |w| w.run_action(&a2, &[c.clone()])))));
            }
        }
        m.append(&gtk::SeparatorMenuItem::new());
        let view = ctx_menu();
        let cur = self.st().mode();
        for mo in Mode::ALL {
            let accel = format!("Ctrl+{}", mo.index() + 1);
            view.append(&check_item(mo.name(), cur == mo, Some(&accel), true, self.cb(move |w| w.set_mode(mo, false))));
        }
        m.append(&sub_item("View", &view));
        m.append(&sub_item("Sort By", &self.sort_menu()));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Terminal Here", Some("utilities-terminal"), Some("F4"), true, self.cb(|w| w.term_cd(None))));
        m.append(&menu_item("Pin to Sidebar", Some("view-pin-symbolic"), Some("Ctrl+D"), true, self.cb(|w| w.add_bookmark(None))));
        m.append(&menu_item("Open in New Tab", Some("tab-new"), Some("Ctrl+T"), true, self.cb(|w| w.open_tab(None, true, None))));
        m.append(&menu_item("Open in New Window", Some("window-new"), Some("Ctrl+N"), true, self.cb(|w| w.new_window_here())));
        let hl = format!("{} Hidden Files", if cfg_get(|c| c.hidden) { "Hide" } else { "Show" });
        m.append(&menu_item(&hl, None, Some("Ctrl+H"), true, self.cb(|w| w.toggle_hidden())));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Properties…", Some("document-properties"), None, true, self.cb(move |w| w.props(vec![cwd.clone()]))));
        self.popup(&m, ev);
    }

    /// "Convert To" and the PDF / video / image tools submenus, when the selection allows any.
    fn convert_menus(self: &Rc<Self>, m: &gtk::Menu, paths: &[PathBuf]) {
        let menus = crate::convert::menus(paths);
        let fill = |rows: Vec<crate::convert::Row>| {
            let sub = ctx_menu();
            for row in rows {
                match row {
                    None => sub.append(&gtk::SeparatorMenuItem::new()),
                    Some((label, op)) => {
                        let p = paths.to_vec();
                        sub.append(&menu_item(&label, None, None, true, self.cb(move |w| w.start_convert(op.clone(), p.clone()))));
                    }
                }
            }
            sub
        };
        if !menus.convert.is_empty() {
            m.append(&sub_item("Convert To", &fill(menus.convert)));
        }
        if let Some((title, rows)) = menus.tools {
            m.append(&sub_item(title, &fill(rows)));
        }
    }

    pub fn side_menu(self: &Rc<Self>, hit: &Hit, ev: &gdk::EventButton) {
        let m = ctx_menu();
        match hit {
            Hit::Device(p) => {
                let mounted = self.st().devices.iter().find(|d| d.path.as_path() == p.as_path()).is_some_and(|d| d.mounted);
                let v = p.clone();
                m.append(&menu_item(
                    if mounted { "Open" } else { "Mount" },
                    Some(if mounted { "folder-open" } else { "drive-harddisk" }),
                    None,
                    true,
                    self.cb(move |w| w.activate_device(&v, false)),
                ));
                let v = p.clone();
                m.append(&menu_item(
                    if mounted { "Open in New Tab" } else { "Mount in New Tab" },
                    Some("tab-new"),
                    None,
                    true,
                    self.cb(move |w| w.activate_device(&v, true)),
                ));
                if mounted {
                    let v = p.clone();
                    m.append(&menu_item("Open in Terminal", Some("utilities-terminal"), None, true, self.cb(move |w| w.term_cd(Some(&v)))));
                    let v = p.clone();
                    m.append(&menu_item("Open in New Window", Some("window-new"), None, true, self.cb(move |w| { crate::app::new_window(&w.app, v.clone(), None, None); })));
                    if p.starts_with("/run/media/") {
                        let v = p.clone();
                        m.append(&menu_item("Eject", Some("media-eject"), None, true, self.cb(move |w| w.eject(&v))));
                    }
                    m.append(&gtk::SeparatorMenuItem::new());
                    let v = p.clone();
                    m.append(&menu_item("Properties…", Some("document-properties"), None, true, self.cb(move |w| w.props(vec![v.clone()]))));
                }
            }
            Hit::Place(p) | Hit::Bookmark(p) | Hit::Net(p) => {
                let v = p.clone();
                m.append(&menu_item("Open", Some("folder-open"), None, true, self.cb(move |w| w.navigate(&v, true, None))));
                let v = p.clone();
                m.append(&menu_item("Open in New Tab", Some("tab-new"), None, true, self.cb(move |w| w.open_tab(Some(&v), false, None))));
                let v = p.clone();
                m.append(&menu_item("Open in Terminal", Some("utilities-terminal"), None, true, self.cb(move |w| w.term_cd(Some(&v)))));
                let v = p.clone();
                m.append(&menu_item("Open in New Window", Some("window-new"), None, true, self.cb(move |w| { crate::app::new_window(&w.app, v.clone(), None, None); })));
                if matches!(hit, Hit::Bookmark(_)) {
                    let v = p.clone();
                    m.append(&menu_item("Unpin from Sidebar", Some("list-remove"), None, true, self.cb(move |w| w.remove_bookmark(&v))));
                }
                m.append(&gtk::SeparatorMenuItem::new());
                let v = p.clone();
                m.append(&menu_item("Properties…", Some("document-properties"), None, true, self.cb(move |w| w.props(vec![v.clone()]))));
            }
            Hit::Cloud(name) => {
                let c = self.st().cloud.iter().find(|c| c.name == *name).cloned();
                let Some(c) = c else { return };
                let icon = c.app.icon();
                m.append(&menu_item_ic(&format!("Open {name}"), Ic::G(icon), None, true, Some(self.cb(move |w| w.open_cloud(&c)))));
            }
            _ => return,
        }
        self.popup(&m, Some(ev));
    }

    pub fn new_menu(self: &Rc<Self>) -> gtk::Menu {
        let m = ctx_menu();
        m.append(&menu_item("Folder", Some("folder-new"), Some("Ctrl+Shift+N"), true, self.cb(|w| w.new_folder())));
        m.append(&menu_item("Empty File", Some("text-x-generic"), None, true, self.cb(|w| w.new_file(None))));
        self.templates_into(&m, true);
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("New Tab", Some("tab-new"), Some("Ctrl+T"), true, self.cb(|w| w.open_tab(None, true, None))));
        m.append(&menu_item("New Window", Some("window-new"), Some("Ctrl+N"), true, self.cb(|w| w.new_window_here())));
        m
    }

    pub fn set_sort(&self, key: SortKey, rev: Option<bool>) {
        {
            let mut s = self.st();
            let t = s.tm();
            let rev = rev.unwrap_or(if t.sort_key == key { !t.sort_rev } else { key == SortKey::Mtime });
            t.sort_key = key;
            t.sort_rev = rev;
            let keep = s.current().map(|e| e.name.clone());
            s.rebuild(keep.as_deref(), false);
        }
        self.ensure_visible();
        self.header.queue_draw();
    }

    pub fn sort_menu(self: &Rc<Self>) -> gtk::Menu {
        let m = ctx_menu();
        let (k, rev) = {
            let s = self.st();
            (s.t().sort_key, s.t().sort_rev)
        };
        for (key, lab) in [(SortKey::Name, "Name"), (SortKey::Mtime, "Date modified"), (SortKey::Type, "Type"), (SortKey::Size, "Size")] {
            m.append(&check_item(lab, k == key, None, true, self.cb(move |w| {
                if w.st().t().sort_key != key {
                    w.set_sort(key, None);
                }
            })));
        }
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&check_item("Ascending", !rev, None, true, self.cb(|w| {
            let k = w.st().t().sort_key;
            w.set_sort(k, Some(false));
        })));
        m.append(&check_item("Descending", rev, None, true, self.cb(|w| {
            let k = w.st().t().sort_key;
            w.set_sort(k, Some(true));
        })));
        m
    }

    pub fn view_menu(self: &Rc<Self>) -> gtk::Menu {
        let m = ctx_menu();
        let (cur, auto, key) = {
            let mut s = self.st();
            (s.mode(), s.auto_mode(), s.view_key())
        };
        for mo in Mode::ALL {
            let accel = format!("Ctrl+{}", mo.index() + 1);
            m.append(&check_item(mo.name(), cur == mo, Some(&accel), true, self.cb(move |w| w.set_mode(mo, false))));
        }
        if cfg_get(|c| c.views.iter().any(|(k, _)| *k == key)) {
            m.append(&menu_item(&format!("Automatic ({})", auto.name()), None, None, true, self.cb(move |w| w.set_mode(auto, false))));
        }
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&check_item("Details Pane", cfg_get(|c| c.details), Some("Alt+P"), true, self.cb(|w| w.toggle_details())));
        m.append(&check_item("Terminal", self.term.panel.is_visible(), Some("F12"), true, self.cb(|w| w.toggle_term())));
        m.append(&check_item("Split View", self.split_on.get(), Some("Ctrl+\\"), true, self.cb(|w| w.toggle_split())));
        m.append(&check_item("Hidden Files", cfg_get(|c| c.hidden), Some("Ctrl+H"), true, self.cb(|w| w.toggle_hidden())));
        m
    }

    pub fn more_menu(self: &Rc<Self>) -> gtk::Menu {
        let m = ctx_menu();
        m.append(&menu_item("Select All", Some("edit-select-all"), Some("Ctrl+A"), true, self.cb(|w| w.select_all())));
        m.append(&menu_item("Copy Path", Some("edit-copy"), None, true, self.cb(|w| w.copy_path())));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Open Terminal Here", Some("utilities-terminal"), Some("F4"), true, self.cb(|w| w.term_cd(None))));
        m.append(&menu_item("Pin to Sidebar", Some("view-pin-symbolic"), Some("Ctrl+D"), true, self.cb(|w| w.add_bookmark(None))));
        let any = !self.st().closed.is_empty();
        m.append(&menu_item("Reopen Closed Tab", Some("tab-new"), Some("Ctrl+Shift+T"), any, self.cb(|w| w.reopen_tab())));
        m.append(&menu_item("Open in New Window", Some("window-new"), Some("Ctrl+N"), true, self.cb(|w| w.new_window_here())));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Properties…", Some("document-properties"), Some("Alt+Enter"), true, self.cb(|w| w.op_properties())));
        m.append(&gtk::SeparatorMenuItem::new());
        m.append(&menu_item("Check for Updates…", Some("software-update-available"), Some("F9"), true, self.cb(|w| w.check_updates())));
        m
    }

    pub fn hist_menu(self: &Rc<Self>) -> gtk::Menu {
        let m = ctx_menu();
        let lists: Vec<Vec<PathBuf>> = {
            let s = self.st();
            std::iter::once(s.t().history.clone()).chain(s.tabs.iter().map(|t| t.history.clone())).collect()
        };
        let mut seen: HashSet<PathBuf> = HashSet::from([self.st().t().cwd.clone()]);
        let mut n = 0;
        'outer: for l in lists {
            for p in l.into_iter().rev() {
                if seen.contains(&p) || !p.is_dir() {
                    continue;
                }
                seen.insert(p.clone());
                let label = pretty(&p);
                m.append(&menu_item(&label, Some("folder"), None, true, self.cb(move |w| w.navigate(&p, true, None))));
                n += 1;
                if n >= 16 {
                    break 'outer;
                }
            }
        }
        if n == 0 {
            m.append(&dead_item("No other recent locations"));
        }
        m
    }

    pub fn chev_menu(self: &Rc<Self>, path: Option<&Path>) -> gtk::Menu {
        let m = ctx_menu();
        let Some(path) = path else {
            let (places, devices) = {
                let s = self.st();
                (s.places.clone(), s.devices.clone())
            };
            for (lab, p, _) in places {
                m.append(&menu_item(&lab, Some("folder"), None, true, self.cb(move |w| w.navigate(&p, true, None))));
            }
            if !devices.is_empty() {
                m.append(&gtk::SeparatorMenuItem::new());
            }
            for d in devices {
                let p = d.path.clone();
                m.append(&menu_item(&d.label, Some("drive-harddisk"), None, true, self.cb(move |w| w.activate_device(&p, false))));
            }
            return m;
        };
        let hidden = cfg_get(|c| c.hidden);
        let mut names: Vec<String> = std::fs::read_dir(path)
            .map(|rd| {
                rd.flatten()
                    .filter(|d| d.path().is_dir())
                    .map(|d| d.file_name().to_string_lossy().into_owned())
                    .filter(|n| hidden || !n.starts_with('.'))
                    .collect()
            })
            .unwrap_or_default();
        names.sort_by(|a, b| model::natural_cmp(a, b));
        let cwd = self.st().t().cwd.clone();
        let nxt = cwd.strip_prefix(path).ok().and_then(|r| r.components().next()).map(|c| c.as_os_str().to_string_lossy().into_owned());
        for n in names.iter().take(80) {
            let p = path.join(n);
            let icon = if Some(n) == nxt.as_ref() { TICK } else { "folder" };
            m.append(&menu_item(n, Some(icon), None, true, self.cb(move |w| w.navigate(&p, true, None))));
        }
        if names.len() > 80 {
            m.append(&dead_item(&format!("+ {} more", names.len() - 80)));
        }
        if names.is_empty() {
            m.append(&dead_item("No folders inside"));
        }
        m
    }

    pub fn command(self: &Rc<Self>, key: &str, rect: Rect) {
        let t: Vec<PathBuf> = self.st().targets().iter().map(|e| e.path.clone()).collect();
        match key {
            "new" => self.popup_under(&self.new_menu(), rect, None),
            "cut" => self.set_clip(t, true),
            "copy" => self.set_clip(t, false),
            "paste" => self.paste_into(None),
            "rename" => self.op_rename(),
            "trash" => self.op_trash(),
            "sort" => self.popup_under(&self.sort_menu(), rect, None),
            "view" => self.popup_under(&self.view_menu(), rect, None),
            "more" => self.popup_under(&self.more_menu(), rect, None),
            "details" => self.toggle_details(),
            "term" => self.toggle_term(),
            "split" => self.toggle_split(),
            "update" => self.check_updates(),
            _ => {}
        }
    }

    pub fn check_updates(self: &Rc<Self>) {
        let dir = self.st().t().cwd.clone();
        if crate::update::check_for_updates(Some(&self.window)) {
            match crate::update::restart(&dir) {
                Ok(()) => self.app.quit(),
                Err(e) => self.say(&e, RED),
            }
        }
    }

    pub fn refresh_update_icon(&self) {
        self.status.queue_draw();
    }

    pub fn edit_location(&self) {
        let (field, cwd) = {
            let s = self.st();
            (s.crumb_field, s.t().cwd.clone())
        };
        if let Some((x, y, w, h)) = field {
            self.loc.set_margin_start(x as i32);
            self.loc.set_margin_top(y as i32);
            self.loc.set_size_request(w as i32, h as i32);
        }
        let mut t = pretty(&cwd);
        if cwd != Path::new("/") {
            t.push('/');
        }
        self.loc.set_text(&t);
        self.loc.show();
        self.loc.grab_focus();
        self.loc.set_position(-1);
    }
}

pub const CLIP_TARGETS: &[&str] = &["x-special/gnome-copied-files", "text/uri-list", "UTF8_STRING", "text/plain;charset=utf-8", "text/plain", "STRING", "TEXT"];

struct ClipGuard {
    w: Weak<Win>,
    gen: u64,
}

impl Drop for ClipGuard {
    fn drop(&mut self) {
        let (w, gen) = (self.w.clone(), self.gen);
        glib::idle_add_local_once(move || {
            if let Some(w) = w.upgrade() {
                w.clip_lost(gen);
            }
        });
    }
}

pub fn read_clip_files(cb: Box<dyn FnOnce(Option<Vec<PathBuf>>, bool)>) {
    let clip = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
    clip.request_contents(&gdk::Atom::intern("x-special/gnome-copied-files"), move |c, sd| {
        if sd.length() > 0 {
            let raw = String::from_utf8_lossy(&sd.data()).replace('\r', "");
            let lines: Vec<&str> = raw.split('\n').collect();
            if matches!(lines.first(), Some(&"copy") | Some(&"cut")) {
                let paths: Vec<PathBuf> = lines[1..].iter().filter(|u| !u.is_empty()).filter_map(|u| gio::File::for_uri(u).path()).collect();
                if !paths.is_empty() {
                    cb(Some(paths), lines[0] == "cut");
                    return;
                }
            }
        }
        c.request_uris(move |_c, uris| {
            let paths: Vec<PathBuf> = uris.iter().filter_map(|u| gio::File::for_uri(u).path()).collect();
            cb((!paths.is_empty()).then_some(paths), false);
        });
    });
}

pub struct SendWeak(pub Weak<Win>);
unsafe impl Send for SendWeak {}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("/") } else { out }
}

struct PvReq {
    path: PathBuf,
    name: String,
    is_dir: bool,
    is_link: bool,
    kind: Kind,
    ext: String,
    size: u64,
    mtime: i64,
    hidden: bool,
}

enum PvData {
    Video,
    Audio,
    Dir { kids: Vec<Entry>, nd: usize, nf: usize, bytes: u64 },
    Image { pic: Option<media::Decoded>, dims: Option<(i32, i32)> },
    Thumb(media::Decoded),
    Text { lines: Vec<String>, truncated: bool, mode: Hl },
    Binary { want_thumb: bool },
    Error(String),
}

struct PvLoad {
    mime: String,
    desc: String,
    target: Option<String>,
    created: Option<i64>,
    data: PvData,
}

const PV_PX: i32 = 560;

fn load_preview(r: &PvReq) -> PvLoad {
    let mime = model::mime_of(&r.path, r.is_dir);
    let desc = model::type_desc(&r.name);
    let target = r.is_link.then(|| std::fs::read_link(&r.path).ok().map(|t| t.display().to_string())).flatten();
    let created = gio::File::for_path(&r.path)
        .query_info("time::created", gio::FileQueryInfoFlags::NONE, None::<&gio::Cancellable>)
        .ok()
        .map(|i| i.attribute_uint64("time::created") as i64)
        .filter(|t| *t > 0);
    let data = (|| -> Result<PvData, std::io::Error> {
        Ok(if r.kind == Kind::Video {
            PvData::Video
        } else if r.kind == Kind::Audio {
            PvData::Audio
        } else if r.is_dir {
            let mut kids = model::scan(&r.path)?;
            if !r.hidden {
                kids.retain(|k| !k.hidden);
            }
            kids.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| model::natural_cmp(&a.name, &b.name)));
            let nd = kids.iter().filter(|k| k.is_dir).count();
            let nf = kids.len() - nd;
            let bytes = kids.iter().filter(|k| !k.is_dir).map(|k| k.size).sum();
            kids.truncate(60);
            PvData::Dir { kids, nd, nf, bytes }
        } else if r.kind == Kind::Img {
            match media::load_picture(&r.path, PV_PX) {
                Some((d, dims)) => PvData::Image { pic: Some(d), dims },
                None => PvData::Image { pic: None, dims: None },
            }
        } else {
            use std::io::Read;
            let mut f = std::fs::File::open(&r.path)?;
            let mut raw = Vec::with_capacity(r.size.min(256 * 1024) as usize);
            f.by_ref().take(256 * 1024).read_to_end(&mut raw)?;
            let head = &raw[..raw.len().min(8192)];
            if !head.contains(&0) && !matches!(r.kind, Kind::Pdf | Kind::Office | Kind::Arch | Kind::Img) {
                let s = String::from_utf8_lossy(&raw);
                let lines: Vec<String> = s.split('\n').map(str::to_string).collect();
                let mode = if r.ext == "md" || r.ext == "markdown" {
                    Hl::Md
                } else if matches!(r.kind, Kind::Code | Kind::Web | Kind::Data) || model::ext_comment(&r.ext).is_some() {
                    Hl::Code(model::ext_comment(&r.ext))
                } else {
                    Hl::Plain
                };
                PvData::Text { lines, truncated: r.size > raw.len() as u64, mode }
            } else {
                match media::fd_thumb(&r.path, r.mtime, &["x-large", "large", "normal"]).and_then(|t| media::load_picture(&t, PV_PX)) {
                    Some((d, _)) => PvData::Thumb(d),
                    None => PvData::Binary { want_thumb: matches!(r.kind, Kind::Pdf | Kind::Office | Kind::Video | Kind::Font | Kind::Img) },
                }
            }
        })
    })();
    let data = data.unwrap_or_else(|e| {
        PvData::Error(if e.kind() == std::io::ErrorKind::PermissionDenied { "You don't have permission to read this".into() } else { fo::io_msg(&e).chars().take(80).collect() })
    });
    PvLoad { mime, desc, target, created, data }
}

pub fn install_job_handlers(app: &gtk::Application) {
    let app2 = app.clone();
    fo::set_handlers(fo::Handlers {
        update: Box::new(|job| {
            if let Some(w) = win_by_id(job.win) {
                w.status.queue_draw();
            }
        }),
        finish: Box::new(move |job| {
            HOLDS.with(|h| h.borrow_mut().remove(&job.id));
            match win_by_id(job.win) {
                Some(w) if w.alive.get() => w.job_done(job),
                _ => {
                    let p = job.p.lock().unwrap();
                    let msg = if job.state() == State::Cancelled {
                        format!("cancelled — {}", job.title().to_lowercase())
                    } else if let Some(e) = p.errors.first() {
                        format!("failed: {e}")
                    } else {
                        format!("{} — done", job.title())
                    };
                    let note = gio::Notification::new("lunar");
                    note.set_body(Some(&msg));
                    app2.send_notification(None, &note);
                }
            }
        }),
        conflict: Box::new(|job, src, dst, answer| {
            let w = win_by_id(job.win).filter(|w| w.alive.get());
            let r = dialogs::ask_conflict(w.as_ref().map(|w| &w.window), src, dst);
            answer(r);
        }),
        delete: Box::new(|job, paths, why, answer| {
            let w = win_by_id(job.win).filter(|w| w.alive.get());
            answer(dialogs::ask_delete(w.as_ref().map(|w| &w.window), paths, why));
        }),
    });
}

/// The innermost visible popup menu (a submenu when one is open), for scripted keys.
fn open_menu() -> Option<gtk::Menu> {
    let depth = |m: &gtk::Menu| {
        let mut d = 0;
        let mut at = m.attach_widget();
        while let Some(a) = at {
            d += 1;
            at = a.parent().and_then(|p| p.downcast::<gtk::Menu>().ok()).and_then(|pm| pm.attach_widget());
        }
        d
    };
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Window>().ok())
        .filter(|w| w.is_visible() && w.window_type() == gtk::WindowType::Popup)
        .filter_map(|w| w.child().and_then(|c| c.downcast::<gtk::Menu>().ok()))
        .filter(|m| m.is_visible())
        .max_by_key(depth)
}

fn open_dialogs() -> Vec<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Window>().ok())
        .filter(|w| w.is_visible() && (w.is::<gtk::Dialog>() || w.style_context().has_class("lunar-dialog")))
        .collect()
}
