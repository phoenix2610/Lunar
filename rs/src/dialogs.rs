
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk::{gio, pango};

use crate::fileops::{self as fo, Choice};
use crate::model::{self, file_name, parent};
use crate::theme;

const R_REPLACE: u16 = 11;
const R_BOTH: u16 = 12;
const R_SKIP: u16 = 13;

fn fmt_time(ts: i64) -> String {
    glib::DateTime::from_unix_local(ts).map(|d| model::fmt_dt(&d, "%a %d %b %Y, %H:%M")).unwrap_or_default()
}

fn fmt_size(n: u64) -> String {
    glib::format_size(n).to_string()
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
    l.set_max_width_chars(48);
    l
}

pub struct Dialog {
    pub d: gtk::Dialog,
    pub body: gtk::Box,
}

impl Dialog {
    pub fn new(parent: Option<&gtk::Window>, title: &str, width: i32, modal: bool) -> Dialog {
        let d = gtk::Dialog::builder().title(title).modal(modal).destroy_with_parent(true).build();
        if let Some(p) = parent {
            d.set_transient_for(Some(p));
        }
        d.style_context().add_class("lunar-dialog");
        if let Some(vis) = WidgetExt::screen(&d).and_then(|s| s.rgba_visual()) {
            d.set_visual(Some(&vis));
        }
        d.set_app_paintable(true);
        d.connect_draw(|_, cr| {
            theme::paint_glass(cr);
            glib::Propagation::Proceed
        });
        d.set_default_size(width, -1);
        d.set_resizable(false);
        let body = d.content_area();
        body.set_spacing(12);
        body.set_margin_start(18);
        body.set_margin_end(18);
        body.set_margin_top(18);
        body.set_margin_bottom(18);
        Dialog { d, body }
    }
    pub fn button(&self, text: &str, r: gtk::ResponseType, kind: Option<&str>) -> gtk::Widget {
        let b = self.d.add_button(text, r);
        if let Some(k) = kind {
            b.style_context().add_class(k);
        }
        b
    }
}

/// Compress to a Size: shows the current size and asks for the most the result may weigh.
/// Returns bytes (MB here are the same 1024² MB the file view shows).
pub fn ask_target_size(parent: Option<&gtk::Window>, paths: &[PathBuf], sizes: &[u64]) -> Option<u64> {
    use crate::convert::Fam;
    const MB: f64 = 1024.0 * 1024.0;
    let fam = paths.first().and_then(|p| crate::convert::family(p));
    let largest = sizes.iter().copied().max().unwrap_or(0);
    let cur = largest as f64 / MB;
    let dlg = Dialog::new(parent, "Compress to a Size", 440, true);
    let kind = match fam {
        Some(Fam::Pdf) => "PDFs",
        Some(Fam::Video) => "videos",
        _ => "images",
    };
    let what = if paths.len() == 1 {
        format!("“{}” is {}.", file_name(&paths[0]), model::hsize(largest))
    } else {
        format!("{} {kind}, the largest {}. Each is compressed to at most the size below.", paths.len(), model::hsize(largest))
    };
    dlg.body.pack_start(&wrapped(&what, "big"), false, false, 0);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.pack_start(&label("Make it at most", ""), false, false, 0);
    let fine = cur < 10.0;
    let lowest = if fine { 0.01 } else { 0.1 };
    let max = (cur - lowest).max(lowest);
    let spin = gtk::SpinButton::with_range(lowest, max, if fine { 0.1 } else { 0.5 });
    spin.set_digits(if fine { 2 } else { 1 });
    // A sensible start: about 60% of the current size, rounded to a whole MB once that's meaningful.
    let start = if cur > 5.0 { (cur * 0.6).round() } else { (cur * 0.6 * 100.0).round() / 100.0 };
    spin.set_value(start.clamp(lowest, max));
    spin.set_activates_default(true);
    row.pack_start(&spin, false, false, 0);
    row.pack_start(&label("MB", ""), false, false, 0);
    dlg.body.pack_start(&row, false, false, 0);
    let presets: Vec<(&str, f64)> = match fam {
        Some(Fam::Image) => vec![("5 MB", 5.0), ("2 MB", 2.0), ("1 MB", 1.0), ("500 KB", 500.0 / 1024.0), ("200 KB", 200.0 / 1024.0), ("Half", cur / 2.0)],
        Some(Fam::Video) => vec![("50 MB", 50.0), ("25 MB", 25.0), ("10 MB (email)", 10.0), ("Half", cur / 2.0), ("Quarter", cur / 4.0)],
        _ => vec![("10 MB (email)", 10.0), ("25 MB", 25.0), ("Half", cur / 2.0), ("Quarter", cur / 4.0)],
    };
    let bar = gtk::FlowBox::new();
    bar.set_selection_mode(gtk::SelectionMode::None);
    bar.set_max_children_per_line(6);
    bar.set_column_spacing(6);
    bar.set_row_spacing(6);
    for (text, mb) in presets {
        if mb >= cur || mb < lowest {
            continue;
        }
        let b = gtk::Button::with_label(text);
        let sp = spin.clone();
        b.connect_clicked(move |_| sp.set_value((mb * 100.0).round() / 100.0));
        bar.add(&b);
    }
    dlg.body.pack_start(&bar, false, false, 0);
    let how = match fam {
        Some(Fam::Pdf) => "Lunar lowers image resolution and quality only as far as needed to fit; text and drawings stay sharp.",
        Some(Fam::Video) => "Lunar re-encodes at exactly the bitrate that fits (two passes, H.264 MP4) and lowers the resolution only when that bitrate is too low for full size.",
        _ => "Lunar lowers quality first, then dimensions, only as far as needed to fit. Photos keep their format; PNG, BMP and TIFF become an optimised PNG. Location and camera data are removed.",
    };
    dlg.body.pack_start(&wrapped(&format!("{how} The original is kept."), "dim"), false, false, 0);
    dlg.button("Cancel", gtk::ResponseType::Cancel, None);
    dlg.button("Compress", gtk::ResponseType::Ok, Some("suggested-action"));
    dlg.d.set_default_response(gtk::ResponseType::Ok);
    dlg.d.show_all();
    spin.grab_focus();
    let r = dlg.d.run();
    spin.update();
    let mb = spin.value();
    unsafe { dlg.d.destroy() };
    (r == gtk::ResponseType::Ok).then_some((mb * MB) as u64)
}

pub fn ask_name(parent: Option<&gtk::Window>, title: &str, prompt: &str, initial: &str, ok: &str, check: Box<dyn Fn(&str) -> Option<String>>, select_stem: bool) -> Option<String> {
    let dlg = Dialog::new(parent, title, 400, true);
    dlg.body.pack_start(&label(prompt, "dim"), false, false, 0);
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_activates_default(true);
    dlg.body.pack_start(&entry, false, false, 0);
    let err = label("", "err");
    dlg.body.pack_start(&err, false, false, 0);
    dlg.button("Cancel", gtk::ResponseType::Cancel, None);
    let okb = dlg.button(ok, gtk::ResponseType::Ok, Some("suggested-action"));
    dlg.d.set_default_response(gtk::ResponseType::Ok);
    let check = Rc::new(check);
    let changed = {
        let (err, okb, check) = (err.clone(), okb.clone(), check.clone());
        move |e: &gtk::Entry| {
            let t = e.text().to_string();
            let msg = if t.is_empty() { None } else { check(&t) };
            err.set_text(msg.as_deref().unwrap_or(""));
            okb.set_sensitive(!t.trim().is_empty() && msg.is_none());
        }
    };
    changed(&entry);
    entry.connect_changed(changed);
    dlg.d.show_all();
    entry.grab_focus();
    let stem = if select_stem { fo::split_ext(initial).0.chars().count() as i32 } else { -1 };
    entry.select_region(0, stem);
    let r = dlg.d.run();
    let out = entry.text().to_string();
    unsafe { dlg.d.destroy() };
    (r == gtk::ResponseType::Ok).then_some(out)
}

pub fn confirm(parent: Option<&gtk::Window>, title: &str, message: &str, ok: &str, destructive: bool, detail: Option<&str>) -> bool {
    let dlg = Dialog::new(parent, title, 420, true);
    dlg.body.pack_start(&wrapped(message, "big"), false, false, 0);
    if let Some(d) = detail {
        dlg.body.pack_start(&wrapped(d, "dim"), false, false, 0);
    }
    dlg.button("Cancel", gtk::ResponseType::Cancel, None);
    dlg.button(ok, gtk::ResponseType::Ok, Some(if destructive { "destructive-action" } else { "suggested-action" }));
    dlg.d.set_default_response(if destructive { gtk::ResponseType::Cancel } else { gtk::ResponseType::Ok });
    dlg.d.show_all();
    let r = dlg.d.run();
    unsafe { dlg.d.destroy() };
    r == gtk::ResponseType::Ok
}

fn what(paths: &[PathBuf], many: &str) -> String {
    if paths.len() == 1 { format!("“{}”", file_name(&paths[0])) } else { format!("{} {many}", paths.len()) }
}

pub fn ask_delete(parent: Option<&gtk::Window>, paths: &[PathBuf], why: &str) -> bool {
    confirm(parent, "Can't move to Trash", &format!("Delete {} permanently?", what(paths, "items")), "Delete", true, Some(&format!("{why}\n\nThis can't be undone.")))
}

pub fn confirm_delete(parent: Option<&gtk::Window>, paths: &[PathBuf]) -> bool {
    confirm(parent, "Delete", &format!("Permanently delete {}?", what(paths, "selected items")), "Delete", true, Some("They won't go to the Trash, and this can't be undone."))
}

fn side(heading: &str, path: &Path) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.pack_start(&label(heading, "heading"), false, false, 0);
    match fs::symlink_metadata(path) {
        Ok(st) => {
            b.pack_start(&label(&if st.is_dir() { "Folder".into() } else { fmt_size(st.len()) }, ""), false, false, 0);
            b.pack_start(&label(&fmt_time(st.mtime()), "dim"), false, false, 0);
        }
        Err(_) => b.pack_start(&label("—", "dim"), false, false, 0),
    }
    b
}

pub fn ask_conflict(parent: Option<&gtk::Window>, src: &Path, dst: &Path) -> (Choice, bool) {
    let isdir = fs::symlink_metadata(dst).map(|m| m.is_dir()).unwrap_or(false);
    let dlg = Dialog::new(parent, if isdir { "Folder already exists" } else { "File already exists" }, 480, true);
    let where_ = parent_name(dst);
    dlg.body.pack_start(&wrapped(&format!("“{}” already exists in “{where_}”", file_name(dst)), "big"), false, false, 0);
    if isdir {
        dlg.body.pack_start(&wrapped("Merging keeps everything already inside; files with the same name are asked about one by one.", "dim"), false, false, 0);
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 36);
    row.pack_start(&side("EXISTING", dst), false, false, 0);
    row.pack_start(&side("INCOMING", src), false, false, 0);
    dlg.body.pack_start(&row, false, false, 4);
    let every = gtk::CheckButton::with_label("Apply to all remaining conflicts");
    dlg.body.pack_start(&every, false, false, 0);
    dlg.button("Cancel", gtk::ResponseType::Cancel, None);
    dlg.button("Skip", gtk::ResponseType::Other(R_SKIP), None);
    dlg.button("Keep Both", gtk::ResponseType::Other(R_BOTH), None);
    dlg.button(if isdir { "Merge" } else { "Replace" }, gtk::ResponseType::Other(R_REPLACE), Some("suggested-action"));
    dlg.d.set_default_response(gtk::ResponseType::Other(R_REPLACE));
    dlg.d.show_all();
    let r = dlg.d.run();
    let all = every.is_active();
    unsafe { dlg.d.destroy() };
    let c = match r {
        gtk::ResponseType::Other(R_REPLACE) => Choice::Replace,
        gtk::ResponseType::Other(R_BOTH) => Choice::Both,
        gtk::ResponseType::Other(R_SKIP) => Choice::Skip,
        _ => Choice::Cancel,
    };
    (c, all)
}

fn parent_name(p: &Path) -> String {
    let n = file_name(&parent(p));
    if n.is_empty() { "/".into() } else { n }
}

fn grid() -> gtk::Grid {
    let g = gtk::Grid::new();
    g.set_column_spacing(18);
    g.set_row_spacing(7);
    g
}

fn grid_row(g: &gtk::Grid, row: &mut i32, name: &str, w: &impl IsA<gtk::Widget>) {
    g.attach(&label(name, "heading"), 0, *row, 1, 1);
    w.set_halign(gtk::Align::Start);
    g.attach(w, 1, *row, 1, 1);
    *row += 1;
}

fn value(text: &str) -> gtk::Label {
    let l = wrapped(text, "");
    l.set_selectable(true);
    l
}

fn tree_size(paths: Vec<PathBuf>, out: Arc<Mutex<Option<(u64, u64, u64, bool)>>>, stop: Arc<AtomicBool>) {
    let (mut size, mut files, mut dirs, mut n) = (0u64, 0u64, 0u64, 0u64);
    let mut stack = paths;
    while let Some(p) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(st) = fs::symlink_metadata(&p) else { continue };
        if st.is_dir() {
            dirs += 1;
            if let Ok(rd) = fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|d| d.path()));
            }
        } else {
            files += 1;
            size += st.len();
        }
        n += 1;
        if n % 400 == 0 {
            *out.lock().unwrap() = Some((size, files, dirs, false));
        }
    }
    *out.lock().unwrap() = Some((size, files, dirs, true));
}

pub fn properties(parent: Option<&gtk::Window>, paths: &[PathBuf], on_changed: Option<Rc<dyn Fn()>>, preferred: fn(&str) -> Option<String>) {
    let paths: Vec<PathBuf> = paths.iter().filter(|p| fs::symlink_metadata(p).is_ok()).cloned().collect();
    if paths.is_empty() {
        return;
    }
    let single = paths.len() == 1;
    let path = paths[0].clone();
    let Ok(st) = fs::symlink_metadata(&path) else { return };
    let is_link = st.file_type().is_symlink();
    let real = fs::metadata(&path).unwrap_or_else(|_| st.clone());
    let is_dir = real.is_dir();
    let info = gio::File::for_path(&path)
        .query_info("standard::icon,standard::content-type,standard::display-name", gio::FileQueryInfoFlags::NONE, None::<&gio::Cancellable>)
        .ok();
    let mime = info
        .as_ref()
        .and_then(|i| i.content_type())
        .map(|s| s.to_string())
        .unwrap_or_else(|| if is_dir { "inode/directory".into() } else { "application/octet-stream".into() });
    let name = if single { file_name(&path) } else { format!("{} items", paths.len()) };
    let dlg = Dialog::new(parent, &if single { format!("{name} — Properties") } else { "Properties".into() }, 460, false);
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        dlg.d.connect_destroy(move |_| stop.store(true, Ordering::Relaxed));
    }

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    let icon = match (&info, single) {
        (Some(i), true) if i.icon().is_some() => gtk::Image::from_gicon(&i.icon().unwrap(), gtk::IconSize::Dialog),
        _ => gtk::Image::from_icon_name(Some("text-x-generic"), gtk::IconSize::Dialog),
    };
    icon.set_pixel_size(48);
    head.pack_start(&icon, false, false, 0);
    let names = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let nl = label(&name, "big");
    nl.set_selectable(true);
    nl.set_ellipsize(pango::EllipsizeMode::Middle);
    names.pack_start(&nl, false, false, 0);
    let desc = if single { gio::content_type_get_description(&mime).to_string() } else { "Selection".into() };
    names.pack_start(&label(&desc, "dim"), false, false, 0);
    head.pack_start(&names, true, true, 0);
    dlg.body.pack_start(&head, false, false, 0);

    let g = grid();
    let mut r = 0;
    let size_lab = value("calculating…");
    if single {
        grid_row(&g, &mut r, "TYPE", &value(&format!("{desc}  ·  {mime}")));
        grid_row(&g, &mut r, "SIZE", &size_lab);
        grid_row(&g, &mut r, "LOCATION", &value(&model::parent(&path).display().to_string()));
        if is_link {
            if let Ok(t) = fs::read_link(&path) {
                grid_row(&g, &mut r, "LINK TARGET", &value(&t.display().to_string()));
            }
        }
        grid_row(&g, &mut r, "MODIFIED", &value(&fmt_time(st.mtime())));
        grid_row(&g, &mut r, "ACCESSED", &value(&fmt_time(st.atime())));
    } else {
        grid_row(&g, &mut r, "SIZE", &size_lab);
        let folders: std::collections::HashSet<PathBuf> = paths.iter().map(|p| model::parent(p)).collect();
        if folders.len() == 1 {
            grid_row(&g, &mut r, "LOCATION", &value(&folders.iter().next().unwrap().display().to_string()));
        }
    }
    dlg.body.pack_start(&g, false, false, 0);

    let out: Arc<Mutex<Option<(u64, u64, u64, bool)>>> = Arc::new(Mutex::new(None));
    {
        let (paths, out, stop) = (paths.clone(), out.clone(), stop.clone());
        std::thread::spawn(move || tree_size(paths, out, stop));
    }
    {
        let (out, stop, size_lab) = (out.clone(), stop.clone(), size_lab.clone());
        glib::timeout_add_local(Duration::from_millis(150), move || {
            if stop.load(Ordering::Relaxed) {
                return glib::ControlFlow::Break;
            }
            let v = *out.lock().unwrap();
            if let Some((size, files, dirs, fin)) = v {
                let mut bits = vec![fmt_size(size)];
                if is_dir || !single {
                    let d = dirs.saturating_sub(if single { 1 } else { 0 });
                    let mut s = format!("{} file{}", model::thousands(files), if files != 1 { "s" } else { "" });
                    if dirs > 0 {
                        s += &format!(", {} folder{}", model::thousands(d), if d != 1 { "s" } else { "" });
                    }
                    bits.push(s);
                } else {
                    let exact = format!("{} bytes", model::thousands(size));
                    if fmt_size(size) != exact {
                        bits.push(format!("({exact})"));
                    }
                }
                size_lab.set_text(&(bits.join("  ·  ") + if fin { "" } else { "  …" }));
                if fin {
                    return glib::ControlFlow::Break;
                }
            }
            glib::ControlFlow::Continue
        });
    }

    let mut perms: Vec<Vec<gtk::CheckButton>> = vec![];
    if single && !is_link {
        dlg.body.pack_start(&gtk::Separator::new(gtk::Orientation::Horizontal), false, false, 2);
        dlg.body.pack_start(&label("PERMISSIONS", "heading"), false, false, 0);
        let pg = grid();
        let mut r = 0;
        grid_row(&pg, &mut r, "OWNER", &value(&model::user_name(real.uid())));
        grid_row(&pg, &mut r, "GROUP", &value(&model::group_name(real.gid())));
        dlg.body.pack_start(&pg, false, false, 0);
        let euid = unsafe { libc::geteuid() };
        let can_edit = euid == 0 || euid == real.uid();
        let pgrid = gtk::Grid::new();
        pgrid.set_column_spacing(18);
        pgrid.set_row_spacing(4);
        for (c, h) in ["Read", "Write", if is_dir { "Enter" } else { "Execute" }].iter().enumerate() {
            pgrid.attach(&label(h, "dim"), c as i32 + 1, 0, 1, 1);
        }
        for (r, (who, shift)) in [("Owner", 6), ("Group", 3), ("Others", 0)].iter().enumerate() {
            pgrid.attach(&label(who, ""), 0, r as i32 + 1, 1, 1);
            let mut row = vec![];
            for (c, bit) in [4u32, 2, 1].iter().enumerate() {
                let cb = gtk::CheckButton::new();
                cb.set_active(real.mode() & (bit << shift) != 0);
                cb.set_sensitive(can_edit);
                pgrid.attach(&cb, c as i32 + 1, r as i32 + 1, 1, 1);
                row.push(cb);
            }
            perms.push(row);
        }
        pgrid.set_column_homogeneous(true);
        dlg.body.pack_start(&pgrid, false, false, 0);
    }

    if single && !is_dir && mime != "inode/directory" {
        dlg.body.pack_start(&gtk::Separator::new(gtk::Orientation::Horizontal), false, false, 2);
        let orow = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        orow.pack_start(&label("OPEN WITH", "heading"), false, false, 0);
        let opener = gtk::AppChooserButton::new(&mime);
        opener.set_show_dialog_item(true);
        if let (Some(want), Some(model_)) = (preferred(&mime), opener.model()) {
            let mut i = 0;
            if let Some(it) = model_.iter_first() {
                loop {
                    let app = model_.value(&it, 0).get::<gio::AppInfo>().ok();
                    if app.and_then(|a| a.id()).map(|s| s == want).unwrap_or(false) {
                        opener.set_active(Some(i));
                        break;
                    }
                    i += 1;
                    if !model_.iter_next(&it) {
                        break;
                    }
                }
            }
        }
        let m = mime.clone();
        opener.connect_changed(move |b| {
            if let Some(a) = b.app_info() {
                let _ = a.set_as_default_for_type(&m);
            }
        });
        orow.pack_start(&opener, true, true, 0);
        dlg.body.pack_start(&orow, false, false, 0);
    }

    dlg.button("Close", gtk::ResponseType::Close, None);
    let apply = (!perms.is_empty()).then(|| dlg.button("Apply", gtk::ResponseType::Apply, Some("suggested-action")));
    if let Some(a) = &apply {
        a.set_sensitive(false);
        for row in &perms {
            for cb in row {
                let a = a.clone();
                cb.connect_toggled(move |_| a.set_sensitive(true));
            }
        }
    }
    let perms = Rc::new(perms);
    dlg.d.connect_response(move |d, resp| {
        if resp == gtk::ResponseType::Apply && !perms.is_empty() {
            let mut mode = real.mode() & !0o777 & 0o7777;
            for (row, shift) in perms.iter().zip([6u32, 3, 0]) {
                for (cb, bit) in row.iter().zip([4u32, 2, 1]) {
                    if cb.is_active() {
                        mode |= bit << shift;
                    }
                }
            }
            match fs::set_permissions(&path, fs::Permissions::from_mode(mode)) {
                Ok(()) => {
                    if let Some(a) = &apply {
                        a.set_sensitive(false);
                    }
                    if let Some(cb) = &on_changed {
                        cb();
                    }
                }
                Err(e) => {
                    let m = gtk::MessageDialog::new(Some(d), gtk::DialogFlags::MODAL, gtk::MessageType::Error, gtk::ButtonsType::Close, &format!("Couldn't change permissions: {}", fo::io_msg(&e)));
                    m.run();
                    unsafe { m.destroy() };
                }
            }
            return;
        }
        unsafe { d.destroy() };
    });
    dlg.d.show_all();
    dlg.d.present();
}

#[derive(Clone, Default)]
pub struct RenameOpts {
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub prefix: String,
    pub suffix: String,
    pub number: bool,
    pub start: i64,
    pub step: i64,
    pub pad: usize,
    pub sep: String,
    pub num_pos: i32,
    pub case: i32,
    pub scope: i32,
}

fn recase(s: &str, mode: i32) -> String {
    match mode {
        1 => s.to_lowercase(),
        2 => s.to_uppercase(),
        3 => {
            let mut out = String::with_capacity(s.len());
            let mut start = true;
            for c in s.chars() {
                let w = c.is_alphanumeric() || c == '_';
                if w && start {
                    out.extend(c.to_uppercase());
                } else if w {
                    out.extend(c.to_lowercase());
                } else {
                    out.push(c);
                }
                start = !w;
            }
            out
        }
        4 => {
            let mut c = s.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        }
        _ => s.to_string(),
    }
}

fn py_repl(r: &str) -> String {
    let mut out = String::new();
    let mut it = r.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '$' => out.push_str("$$"),
            '\\' => match it.peek().copied() {
                Some(d) if d.is_ascii_digit() => {
                    it.next();
                    out.push_str(&format!("${{{d}}}"));
                }
                Some('g') => {
                    it.next();
                    if it.peek() == Some(&'<') {
                        it.next();
                        let name: String = it.by_ref().take_while(|&c| c != '>').collect();
                        out.push_str(&format!("${{{name}}}"));
                    } else {
                        out.push_str("\\g");
                    }
                }
                Some('\\') => {
                    it.next();
                    out.push('\\');
                }
                Some('n') => {
                    it.next();
                    out.push('\n');
                }
                _ => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out
}

pub fn rename_plan(names: &[String], o: &RenameOpts) -> Vec<String> {
    let rx = (!o.find.is_empty())
        .then(|| {
            let pat = if o.regex { o.find.clone() } else { regex::escape(&o.find) };
            regex::RegexBuilder::new(&pat).case_insensitive(!o.case_sensitive).build().ok()
        })
        .flatten();
    let repl = if o.regex { py_repl(&o.replace) } else { o.replace.replace('$', "$$") };
    names
        .iter()
        .enumerate()
        .map(|(i, old)| {
            let (stem, ext) = fo::split_ext(old);
            let mut part = match o.scope {
                0 => stem.clone(),
                1 => ext.trim_start_matches('.').to_string(),
                _ => old.clone(),
            };
            if let Some(rx) = &rx {
                part = rx.replace_all(&part, repl.as_str()).into_owned();
            }
            part = recase(&part, o.case);
            if o.number {
                let n = format!("{:0>width$}", o.start + i as i64 * o.step, width = o.pad);
                part = if o.num_pos == 0 { format!("{n}{}{part}", o.sep) } else { format!("{part}{}{n}", o.sep) };
            }
            part = format!("{}{part}{}", o.prefix, o.suffix);
            match o.scope {
                0 => part + &ext,
                1 => stem + &if part.is_empty() { String::new() } else { format!(".{part}") },
                _ => part,
            }
        })
        .collect()
}

pub fn bulk_rename(parent: Option<&gtk::Window>, paths: &[PathBuf]) -> Option<Vec<(PathBuf, String)>> {
    let dlg = Dialog::new(parent, &format!("Rename {} items", paths.len()), 640, true);
    dlg.d.set_resizable(true);
    let old_names: Vec<String> = paths.iter().map(|p| file_name(p)).collect();
    let existing: std::collections::HashSet<String> = old_names.iter().cloned().collect();
    let folder = parent_of(&paths[0]);
    let entry = |ph: &str, text: &str| {
        let e = gtk::Entry::new();
        e.set_placeholder_text(Some(ph));
        e.set_text(text);
        e.set_hexpand(true);
        e
    };
    let (find, repl) = (entry("Find", ""), entry("Replace with", ""));
    let regex_ = gtk::CheckButton::with_label("Regular expression");
    let csens = gtk::CheckButton::with_label("Match case");
    let (prefix, suffix) = (entry("Add before", ""), entry("Add after", ""));
    let number = gtk::CheckButton::with_label("Number files");
    let start = gtk::SpinButton::with_range(0.0, 999999.0, 1.0);
    start.set_value(1.0);
    let step = gtk::SpinButton::with_range(1.0, 1000.0, 1.0);
    let pad = gtk::SpinButton::with_range(1.0, 8.0, 1.0);
    for sp in [&start, &step, &pad] {
        sp.set_width_chars(4);
    }
    pad.set_value(paths.len().to_string().len().max(1) as f64);
    let sep = entry("", " ");
    sep.set_width_chars(3);
    sep.set_max_width_chars(3);
    sep.set_hexpand(false);
    let pos = gtk::ComboBoxText::new();
    for t in ["before the name", "after the name"] {
        pos.append_text(t);
    }
    pos.set_active(Some(1));
    let case = gtk::ComboBoxText::new();
    for t in ["Unchanged", "lowercase", "UPPERCASE", "Title Case", "Sentence case"] {
        case.append_text(t);
    }
    case.set_active(Some(0));
    let scope = gtk::ComboBoxText::new();
    for t in ["Name only", "Extension only", "Whole file name"] {
        scope.append_text(t);
    }
    scope.set_active(Some(0));

    let g = gtk::Grid::new();
    g.set_column_spacing(10);
    g.set_row_spacing(8);
    g.attach(&label("FIND", "heading"), 0, 0, 1, 1);
    g.attach(&find, 1, 0, 2, 1);
    g.attach(&label("REPLACE", "heading"), 0, 1, 1, 1);
    g.attach(&repl, 1, 1, 2, 1);
    let opts = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    opts.pack_start(&regex_, false, false, 0);
    opts.pack_start(&csens, false, false, 0);
    g.attach(&opts, 1, 2, 2, 1);
    g.attach(&label("ADD", "heading"), 0, 3, 1, 1);
    let ps = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ps.set_homogeneous(true);
    ps.pack_start(&prefix, true, true, 0);
    ps.pack_start(&suffix, true, true, 0);
    g.attach(&ps, 1, 3, 2, 1);
    g.attach(&label("NUMBER", "heading"), 0, 4, 1, 1);
    let n1 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    n1.pack_start(&number, false, false, 0);
    n1.pack_start(&label("from", ""), false, false, 0);
    n1.pack_start(&start, false, false, 0);
    n1.pack_start(&label("step", ""), false, false, 0);
    n1.pack_start(&step, false, false, 0);
    g.attach(&n1, 1, 4, 2, 1);
    let n2 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    n2.pack_start(&label("digits", ""), false, false, 0);
    n2.pack_start(&pad, false, false, 0);
    n2.pack_start(&label("separator", ""), false, false, 0);
    n2.pack_start(&sep, false, false, 0);
    n2.pack_start(&pos, false, false, 0);
    g.attach(&n2, 1, 5, 2, 1);
    g.attach(&label("CASE", "heading"), 0, 6, 1, 1);
    let cs = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    cs.pack_start(&case, false, false, 0);
    cs.pack_start(&label("apply to", ""), false, false, 0);
    cs.pack_start(&scope, false, false, 0);
    g.attach(&cs, 1, 6, 2, 1);
    dlg.body.pack_start(&g, false, false, 0);

    let store = gtk::ListStore::new(&[glib::Type::STRING; 4]);
    let tv = gtk::TreeView::with_model(&store);
    tv.set_headers_visible(true);
    for (i, t) in ["Current name", "New name", ""].iter().enumerate() {
        let r = gtk::CellRendererText::new();
        r.set_property("ellipsize", pango::EllipsizeMode::Middle);
        let col = gtk::TreeViewColumn::new();
        col.set_title(t);
        CellLayoutExt::pack_start(&col, &r, true);
        CellLayoutExt::add_attribute(&col, &r, "text", i as i32);
        CellLayoutExt::add_attribute(&col, &r, "foreground", 3);
        col.set_expand(true);
        tv.append_column(&col);
    }
    let sw = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    sw.set_min_content_height(190);
    sw.add(&tv);
    dlg.body.pack_start(&sw, true, true, 0);
    let status = label("", "dim");
    dlg.body.pack_start(&status, false, false, 0);
    dlg.button("Cancel", gtk::ResponseType::Cancel, None);
    let okb = dlg.button("Rename", gtk::ResponseType::Ok, Some("suggested-action"));
    let plan: Rc<RefCell<Vec<(PathBuf, String)>>> = Rc::new(RefCell::new(vec![]));

    let refresh: Rc<dyn Fn()> = {
        let (find, repl, regex_, csens, prefix, suffix, number) = (find.clone(), repl.clone(), regex_.clone(), csens.clone(), prefix.clone(), suffix.clone(), number.clone());
        let (start, step, pad, sep, pos, case, scope) = (start.clone(), step.clone(), pad.clone(), sep.clone(), pos.clone(), case.clone(), scope.clone());
        let (store, okb, status, plan, paths, old_names) = (store.clone(), okb.clone(), status.clone(), plan.clone(), paths.to_vec(), old_names.clone());
        Rc::new(move || {
            let o = RenameOpts {
                find: find.text().to_string(),
                replace: repl.text().to_string(),
                regex: regex_.is_active(),
                case_sensitive: csens.is_active(),
                prefix: prefix.text().to_string(),
                suffix: suffix.text().to_string(),
                number: number.is_active(),
                start: start.value() as i64,
                step: step.value() as i64,
                pad: pad.value() as usize,
                sep: sep.text().to_string(),
                num_pos: pos.active().map(|v| v as i32).unwrap_or(1),
                case: case.active().map(|v| v as i32).unwrap_or(0),
                scope: scope.active().map(|v| v as i32).unwrap_or(0),
            };
            let new = rename_plan(&old_names, &o);
            let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
            for n in &new {
                *seen.entry(n.as_str()).or_default() += 1;
            }
            store.clear();
            let (mut bad, mut changed) = (0, 0);
            let mut p = vec![];
            for ((path, old), n) in paths.iter().zip(&old_names).zip(&new) {
                let (mut note, mut col) = (String::new(), theme::T1);
                if n == old {
                    col = theme::SX_COM;
                } else {
                    changed += 1;
                    if let Some(prob) = fo::name_problem(n) {
                        (note, col) = (prob, theme::RED);
                    } else if seen[n.as_str()] > 1 {
                        (note, col) = ("duplicate".into(), theme::RED);
                    } else if !existing.contains(n) && fs::symlink_metadata(folder.join(n)).is_ok() {
                        (note, col) = ("exists".into(), theme::RED);
                    } else {
                        (note, col) = ("→".into(), theme::ACC);
                        p.push((path.clone(), n.clone()));
                    }
                    if col == theme::RED {
                        bad += 1;
                    }
                }
                store.insert_with_values(None, &[(0, old), (1, n), (2, &note), (3, &col.hex())]);
            }
            okb.set_sensitive(!p.is_empty() && bad == 0);
            *plan.borrow_mut() = p;
            status.set_text(&format!("{changed} of {} will change{}", paths.len(), if bad > 0 { format!("  ·  {bad} problem{}", if bad != 1 { "s" } else { "" }) } else { String::new() }));
        })
    };
    for w in [&find, &repl, &prefix, &suffix, &sep] {
        let r = refresh.clone();
        w.connect_changed(move |_| r());
    }
    for w in [&regex_, &csens, &number] {
        let r = refresh.clone();
        w.connect_toggled(move |_| r());
    }
    for w in [&start, &step, &pad] {
        let r = refresh.clone();
        w.connect_value_changed(move |_| r());
    }
    for w in [&pos, &case, &scope] {
        let r = refresh.clone();
        w.connect_changed(move |_| r());
    }
    refresh();
    dlg.d.set_default_response(gtk::ResponseType::Ok);
    dlg.d.show_all();
    find.grab_focus();
    let r = dlg.d.run();
    let out = plan.borrow().clone();
    unsafe { dlg.d.destroy() };
    (r == gtk::ResponseType::Ok && !out.is_empty()).then_some(out)
}

fn parent_of(p: &Path) -> PathBuf {
    parent(p)
}

pub fn choose_app(parent: Option<&gtk::Window>, path: &Path) -> Option<(gio::AppInfo, bool)> {
    let dlg = gtk::AppChooserDialog::new(parent, gtk::DialogFlags::MODAL, &gio::File::for_path(path));
    dlg.style_context().add_class("lunar-dialog");
    if let Some(vis) = WidgetExt::screen(&dlg).and_then(|s| s.rgba_visual()) {
        dlg.set_visual(Some(&vis));
    }
    dlg.set_app_paintable(true);
    dlg.connect_draw(|_, cr| {
        theme::paint_glass(cr);
        glib::Propagation::Proceed
    });
    dlg.set_heading("Open With");
    if let Some(w) = dlg.widget().downcast_ref::<gtk::AppChooserWidget>() {
        w.set_show_all(true);
        w.set_show_other(true);
    }
    let always = gtk::CheckButton::with_label("Always use this application for this file type");
    always.set_margin_start(18);
    always.set_margin_bottom(8);
    dlg.content_area().pack_end(&always, false, false, 0);
    dlg.show_all();
    let r = dlg.run();
    let app = (r == gtk::ResponseType::Ok).then(|| dlg.app_info()).flatten();
    let def = always.is_active();
    unsafe { dlg.destroy() };
    app.map(|a| (a, def))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> RenameOpts {
        RenameOpts { start: 1, step: 1, pad: 1, sep: " ".into(), num_pos: 1, ..Default::default() }
    }
    fn plan(names: &[&str], f: impl FnOnce(&mut RenameOpts)) -> Vec<String> {
        let mut o = base();
        f(&mut o);
        rename_plan(&names.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &o)
    }

    #[test]
    fn noop() {
        assert_eq!(plan(&["a.txt", "b"], |_| {}), ["a.txt", "b"]);
    }

    #[test]
    fn find_replace_literal_ignores_regex_chars_and_case() {
        assert_eq!(plan(&["IMG (1).jpg"], |o| (o.find = "img (1)".into(), o.replace = "holiday".into()).1), ["holiday.jpg"]);
    }

    #[test]
    fn backslash_and_dollar_in_literal_replacement_are_literal() {
        assert_eq!(plan(&["a.txt"], |o| (o.find = "a".into(), o.replace = "\\1".into()).1), ["\\1.txt"]);
        assert_eq!(plan(&["a.txt"], |o| (o.find = "a".into(), o.replace = "$1".into()).1), ["$1.txt"]);
    }

    #[test]
    fn regex_groups() {
        let r = plan(&["a-12.txt"], |o| {
            o.find = r"(\w)-(\d+)".into();
            o.replace = r"\2_\1".into();
            o.regex = true;
        });
        assert_eq!(r, ["12_a.txt"]);
        let r = plan(&["a-12.txt"], |o| {
            o.find = r"(?P<l>\w)-(?P<n>\d+)".into();
            o.replace = r"\g<n>\g<l>".into();
            o.regex = true;
        });
        assert_eq!(r, ["12a.txt"]);
    }

    #[test]
    fn bad_regex_is_ignored_not_fatal() {
        assert_eq!(plan(&["a.txt"], |o| (o.find = "(".into(), o.regex = true).1), ["a.txt"]);
    }

    #[test]
    fn scope_keeps_extension_by_default() {
        assert_eq!(plan(&["a.tar.gz"], |o| (o.find = "a".into(), o.replace = "b".into()).1), ["b.tar.gz"]);
        for scope in [1, 2] {
            let r = plan(&["a.txt"], |o| (o.find = "txt".into(), o.replace = "md".into(), o.scope = scope).2);
            assert_eq!(r, ["a.md"], "scope {scope}");
        }
    }

    #[test]
    fn numbering() {
        let r = plan(&["a.txt", "b.txt", "c.txt"], |o| {
            o.number = true;
            o.start = 8;
            o.pad = 3;
            o.num_pos = 0;
            o.sep = "_".into();
        });
        assert_eq!(r, ["008_a.txt", "009_b.txt", "010_c.txt"]);
        let r = plan(&["a.txt", "b.txt"], |o| (o.number = true, o.step = 10, o.sep = "-".into()).2);
        assert_eq!(r, ["a-1.txt", "b-11.txt"]);
    }

    #[test]
    fn prefix_suffix_apply_to_the_name_not_the_extension() {
        assert_eq!(plan(&["a.txt"], |o| (o.prefix = "x_".into(), o.suffix = "_y".into()).1), ["x_a_y.txt"]);
    }

    #[test]
    fn case() {
        assert_eq!(plan(&["hello WORLD.TXT"], |o| o.case = 1), ["hello world.TXT"]);
        assert_eq!(plan(&["hello WORLD.txt"], |o| o.case = 2), ["HELLO WORLD.txt"]);
        assert_eq!(plan(&["hello WORLD.txt"], |o| o.case = 3), ["Hello World.txt"]);
        assert_eq!(plan(&["hello WORLD.txt"], |o| o.case = 4), ["Hello world.txt"]);
    }
}
