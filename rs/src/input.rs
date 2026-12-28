
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::media;
use crate::model::{self, file_name, parent};
use crate::sys::{self, cfg_get, cfg_set};
use crate::theme::*;
use crate::win::*;

fn dy_of(ev: &gdk::EventScroll) -> f64 {
    match ev.direction() {
        gdk::ScrollDirection::Smooth => ev.delta().1,
        gdk::ScrollDirection::Up => -1.0,
        gdk::ScrollDirection::Down => 1.0,
        _ => 0.0,
    }
}

struct ActiveDrag {
    paths: Vec<PathBuf>,
}

thread_local! {
    static ACTIVE_DRAG: RefCell<Option<ActiveDrag>> = const { RefCell::new(None) };
}

#[derive(Clone, Debug)]
struct DropTarget {
    dest: Option<PathBuf>,
    trash: bool,
    hit: Hit,
    rect: Rect,
}

fn trash_dir() -> PathBuf {
    glib::user_data_dir().join("Trash").join("files")
}

fn source_paths() -> Option<Vec<PathBuf>> {
    ACTIVE_DRAG.with(|d| d.borrow().as_ref().map(|a| a.paths.clone()))
}

fn dest_rule_ok(dest: &Path, paths: &[PathBuf]) -> bool {
    if paths.iter().all(|p| parent(p).as_path() == dest) {
        return false;
    }
    !paths.iter().any(|p| p.as_path() == dest || (p.is_dir() && dest.starts_with(p)))
}

fn dest_ok(dest: &Path) -> bool {
    dest.is_dir() && source_paths().map_or(true, |paths| paths.is_empty() || dest_rule_ok(dest, &paths))
}

fn side_drop_target(w: &Win, x: f64, y: f64) -> Option<DropTarget> {
    let hit = w.side.hit(x, y)?;
    let rect = w.side.st.borrow().hit_box?;
    match &hit {
        Hit::Place(p) if p.as_path() == trash_dir().as_path() => Some(DropTarget { dest: None, trash: true, hit, rect }),
        Hit::Place(p) | Hit::Bookmark(p) => {
            if dest_ok(p) {
                Some(DropTarget { dest: Some(p.clone()), trash: false, hit: hit.clone(), rect })
            } else {
                None
            }
        }
        Hit::Device(p) => {
            let mounted = w.st().devices.iter().any(|d| d.path == *p && d.mounted);
            if mounted && dest_ok(p) {
                Some(DropTarget { dest: Some(p.clone()), trash: false, hit: hit.clone(), rect })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn header_drop_target(w: &Win, x: f64, y: f64) -> Option<DropTarget> {
    let hit = w.header.hit(x, y)?;
    let rect = w.header.st.borrow().hit_box?;
    let dest = match &hit {
        Hit::Tab(i) => {
            let s = w.st();
            let t = s.tabs.get(*i)?;
            if t.virt.is_some() || !t.cwd.is_dir() {
                return None;
            }
            t.cwd.clone()
        }
        Hit::Crumb(p) => {
            if !dest_ok(p) {
                return None;
            }
            p.clone()
        }
        _ => return None,
    };
    Some(DropTarget { dest: Some(dest), trash: false, hit, rect })
}

fn canvas_target_rect(s: &S, row: Option<usize>, x: f64, y: f64) -> Rect {
    let Some(l) = s.lay else { return (x - 22.0, y - 22.0, 44.0, 44.0) };
    if let Some(i) = row {
        if l.mode == Mode::Details {
            (l.x0, l.ay + i as f64 * l.rh - s.t().scroll + 1.0, l.cw, (l.rh - 2.0).max(1.0))
        } else {
            let cols = l.cols.max(1);
            let r = i / cols;
            let c = i % cols;
            let hh = if l.mode == Mode::Icons { l.ch } else { l.bx };
            (l.x0 + c as f64 * (l.cw + l.gap), l.pad + r as f64 * l.rh - s.t().scroll, l.cw, hh)
        }
    } else {
        (x - 22.0, y - 22.0, 44.0, 44.0)
    }
}

fn drop_target(w: &Rc<Win>, area: FxArea, x: f64, y: f64) -> Option<DropTarget> {
    match area {
        FxArea::Side => side_drop_target(w, x, y),
        FxArea::Header => header_drop_target(w, x, y),
        FxArea::Canvas(k) => w.with_pane(k, || {
            let (row, dest) = w.drop_dir(x, y);
            let dest = dest?;
            if !dest_ok(&dest) {
                return None;
            }
            let s = w.st();
            Some(DropTarget {
                dest: Some(dest),
                trash: false,
                hit: row.map(Hit::Row).unwrap_or(Hit::Blank),
                rect: canvas_target_rect(&s, row, x, y),
            })
        }).flatten(),
    }
}

fn internal_drag(ctx: &gdk::DragContext) -> bool {
    ACTIVE_DRAG.with(|d| d.borrow().is_some()) || ctx.drag_get_source_widget().is_some()
}

fn drop_action(ctx: &gdk::DragContext, target: Option<&DropTarget>) -> gdk::DragAction {
    let Some(t) = target else { return gdk::DragAction::empty() };
    if t.trash {
        return gdk::DragAction::MOVE;
    }
    let st = gtk::current_event_state().unwrap_or_else(gdk::ModifierType::empty);
    let ctrl = st.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = st.contains(gdk::ModifierType::SHIFT_MASK);
    if ctrl && shift {
        gdk::DragAction::LINK
    } else if ctrl {
        gdk::DragAction::COPY
    } else if internal_drag(ctx) || shift {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::COPY
    }
}

fn action_col(act: gdk::DragAction, trash: bool) -> Col {
    if trash {
        AMBER
    } else if act == gdk::DragAction::LINK {
        TEAL
    } else if act == gdk::DragAction::COPY {
        SKY
    } else {
        ACC
    }
}

fn fx_drag_motion(w: &Rc<Win>, area: FxArea, ctx: &gdk::DragContext, x: f64, y: f64, time: u32) -> bool {
    let target = drop_target(w, area, x, y);
    let act = drop_action(ctx, target.as_ref());
    if let Some(t) = &target {
        let active_tab = matches!(&t.hit, Hit::Tab(i) if *i == w.st().tab);
        if !matches!(t.hit, Hit::Blank) && !active_tab {
            w.set_fx_hover(area, t.hit.clone(), t.rect, action_col(act, t.trash));
        } else {
            w.clear_fx_hover(Some(area));
        }
        ctx.drag_status(act, time);
    } else {
        w.clear_fx_hover(Some(area));
        ctx.drag_status(gdk::DragAction::empty(), time);
    }
    true
}

fn fx_drag_leave(w: &Rc<Win>, area: FxArea) {
    w.clear_fx_hover(Some(area));
}

fn fx_drag_received(w: &Rc<Win>, area: FxArea, ctx: &gdk::DragContext, x: f64, y: f64, data: &gtk::SelectionData) -> bool {
    let Some(t) = drop_target(w, area, x, y) else {
        w.clear_fx_hover(Some(area));
        return false;
    };
    let mut act = ctx.selected_action();
    if act.is_empty() {
        act = drop_action(ctx, Some(&t));
    }
    let mut paths: Vec<PathBuf> = data.uris().iter().filter_map(|u| gio::File::for_uri(u).path()).collect();
    w.clear_fx_hover(Some(area));
    if paths.is_empty() {
        return false;
    }
    let (kind, dest, col) = if t.trash {
        (crate::fileops::JobKind::Trash, None, AMBER)
    } else {
        let Some(dest) = t.dest.clone() else { return false };
        paths.retain(|p| {
            parent(p).as_path() != dest.as_path()
                && p.as_path() != dest.as_path()
                && !(p.is_dir() && dest.starts_with(p))
        });
        if paths.is_empty() {
            return false;
        }
        let kind = if act == gdk::DragAction::LINK {
            crate::fileops::JobKind::Link
        } else if act == gdk::DragAction::MOVE {
            crate::fileops::JobKind::Move
        } else {
            crate::fileops::JobKind::Copy
        };
        (kind, Some(dest), action_col(act, false))
    };
    w.run_job(kind, paths, dest);
    if !matches!(t.hit, Hit::Blank) {
        w.pulse_fx(area, t.rect, col);
    }
    true
}

pub fn connect(w: &Rc<Win>) {
    let weak = Rc::downgrade(w);
    macro_rules! with {
        ($weak:ident, $w:ident, $body:expr, $default:expr) => {{
            match $weak.upgrade() {
                Some($w) => $body,
                None => $default,
            }
        }};
    }

    {
        let weak = weak.clone();
        w.window.connect_draw(move |_, cr| {
            if let Some(w) = weak.upgrade() {
                w.draw_bg(cr);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let weak = weak.clone();
        w.window.connect_destroy(move |_| {
            if let Some(w) = weak.upgrade() {
                w.on_destroy();
            }
        });
    }
    {
        let weak = weak.clone();
        w.window.connect_key_press_event(move |_, ev| match weak.upgrade() {
            Some(w) => {
                if w.on_key(ev) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
            None => glib::Propagation::Proceed,
        });
    }
    {
        let weak = weak.clone();
        w.window.connect_size_allocate(move |_, a| {
            if let Some(w) = weak.upgrade() {
                w.layout(a.width());
            }
        });
    }

    for pane in [w.header.clone(), w.side.clone(), w.preview.clone(), w.status.clone()] {
        let (weak, p) = (weak.clone(), Rc::downgrade(&pane));
        pane.da.connect_draw(move |_, cr| {
            if let (Some(w), Some(p)) = (weak.upgrade(), p.upgrade()) {
                w.draw_pane(&p, cr);
            }
            glib::Propagation::Proceed
        });
        let p = Rc::downgrade(&pane);
        pane.da.connect_motion_notify_event(move |da, ev| {
            let Some(p) = p.upgrade() else { return glib::Propagation::Proceed };
            let (x, y) = ev.position();
            {
                let mut st = p.st.borrow_mut();
                st.mx = x;
                st.my = y;
            }
            let h = p.hit(x, y);
            let old = p.hover();
            if h != old {
                let clickable = h.is_some();
                p.st.borrow_mut().hover = h;
                Win::set_cursor(da, clickable);
                da.queue_draw();
            } else if matches!(h, Some(Hit::Hero(_))) {
                da.queue_draw();
            }
            glib::Propagation::Proceed
        });
        let p = Rc::downgrade(&pane);
        pane.da.connect_leave_notify_event(move |da, _| {
            if let Some(p) = p.upgrade() {
                if p.st.borrow_mut().hover.take().is_some() {
                    da.queue_draw();
                }
            }
            glib::Propagation::Proceed
        });
    }
    {
        let p = Rc::downgrade(&w.side);
        w.side.da.connect_scroll_event(move |da, ev| {
            if let Some(p) = p.upgrade() {
                let mut st = p.st.borrow_mut();
                let top = (st.content_h - da.allocated_height() as f64).max(0.0);
                st.scroll = (st.scroll + dy_of(ev) * 40.0).clamp(0.0, top);
                da.queue_draw();
            }
            glib::Propagation::Stop
        });
    }
    {
        let weak = weak.clone();
        w.header.da.connect_button_press_event(move |_, ev| with!(weak, w, w.header_press(ev), glib::Propagation::Proceed));
    }
    {
        let weak = weak.clone();
        w.status.da.connect_button_press_event(move |_, ev| with!(weak, w, w.status_press(ev), glib::Propagation::Proceed));
    }
    {
        let weak = weak.clone();
        w.side.da.connect_button_press_event(move |_, ev| with!(weak, w, w.side_press(ev), glib::Propagation::Proceed));
    }
    {
        let weak = weak.clone();
        w.side.da.connect_focus_in_event(move |_, _| {
            if let Some(w) = weak.upgrade() {
                w.side_focus_in();
            }
            glib::Propagation::Proceed
        });
    }
    w.side.da.connect_focus_out_event(|da, _| {
        da.queue_draw();
        glib::Propagation::Proceed
    });
    {
        let weak = weak.clone();
        w.preview.da.connect_button_press_event(move |_, ev| with!(weak, w, w.preview_press(ev), glib::Propagation::Proceed));
    }
    {
        let weak = weak.clone();
        w.preview.da.connect_scroll_event(move |_, ev| with!(weak, w, w.preview_scroll(ev), glib::Propagation::Proceed));
    }

    for (da, area) in [(w.side.da.clone(), FxArea::Side), (w.header.da.clone(), FxArea::Header)] {
        {
            let weak = weak.clone();
            da.connect_drag_motion(move |_, ctx, x, y, time| {
                let Some(w) = weak.upgrade() else { return false };
                fx_drag_motion(&w, area, ctx, x as f64, y as f64, time)
            });
        }
        {
            let weak = weak.clone();
            da.connect_drag_leave(move |_, _, _| {
                if let Some(w) = weak.upgrade() {
                    fx_drag_leave(&w, area);
                }
            });
        }
        {
            let weak = weak.clone();
            da.connect_drag_data_received(move |_, ctx, x, y, data, _info, _t| {
                if let Some(w) = weak.upgrade() {
                    fx_drag_received(&w, area, ctx, x as f64, y as f64, data);
                }
            });
        }
    }

    for k in 0..2 {
        let c = w.canvases[k].clone();
        {
            let weak = weak.clone();
            c.connect_draw(move |da, cr| {
                if let Some(w) = weak.upgrade() {
                    let quiet = w.split_on.get() && w.act.get() != k;
                    w.with_pane(k, || w.draw_files(da, cr, quiet, k));
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = weak.clone();
            c.connect_motion_notify_event(move |_, ev| with!(weak, w, w.with_pane(k, || w.motion(ev)).unwrap_or(glib::Propagation::Proceed), glib::Propagation::Proceed));
        }
        {
            let weak = weak.clone();
            c.connect_leave_notify_event(move |c, _| {
                if let Some(w) = weak.upgrade() {
                    if w.with_pane(k, || w.st().hover.take().is_some()).unwrap_or(false) {
                        c.queue_draw();
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = weak.clone();
            c.connect_button_press_event(move |_, ev| {
                with!(
                    weak,
                    w,
                    {
                        w.focus_pane(k);
                        w.press(ev)
                    },
                    glib::Propagation::Proceed
                )
            });
        }
        {
            let weak = weak.clone();
            c.connect_button_release_event(move |_, _| {
                if let Some(w) = weak.upgrade() {
                    w.with_pane(k, || w.st().press = None);
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = weak.clone();
            c.connect_scroll_event(move |_, ev| with!(weak, w, w.with_pane(k, || w.scroll(ev)).unwrap_or(glib::Propagation::Proceed), glib::Propagation::Proceed));
        }
        {
            let weak = weak.clone();
            c.connect_focus_in_event(move |c, _| {
                if let Some(w) = weak.upgrade() {
                    if w.split_on.get() && w.act.get() != k {
                        w.focus_pane(k);
                    } else if w.st().kbd {
                        c.queue_draw();
                    }
                }
                glib::Propagation::Proceed
            });
        }

        {
            let weak = weak.clone();
            c.connect_drag_begin(move |_, ctx| {
                if let Some(w) = weak.upgrade() {
                    let t = w.st().targets();
                    let paths: Vec<PathBuf> = t.iter().map(|e| e.path.clone()).collect();
                    *w.drag_paths.borrow_mut() = paths.clone();
                    ACTIVE_DRAG.with(|d| *d.borrow_mut() = Some(ActiveDrag { paths: paths.clone() }));
                    w.begin_drag_fx(k, paths);
                    if let Some(surface) = crate::paint::drag_card(&t) {
                        ctx.drag_set_icon_surface(&surface);
                    } else {
                        let icon = if t.len() == 1 && t[0].is_dir {
                            "folder"
                        } else if t.len() > 1 {
                            "edit-copy"
                        } else {
                            "text-x-generic"
                        };
                        ctx.drag_set_icon_name(icon, 0, 0);
                    }
                }
            });
        }
        {
            let weak = weak.clone();
            c.connect_drag_data_get(move |_, _ctx, data, info, _t| {
                if let Some(w) = weak.upgrade() {
                    let paths = w.drag_paths.borrow().clone();
                    if info == 0 {
                        let uris: Vec<String> = paths.iter().map(|p| model::uri(p)).collect();
                        let u: Vec<&str> = uris.iter().map(String::as_str).collect();
                        data.set_uris(&u);
                    } else {
                        data.set_text(&paths.iter().map(|p| sys::quote_path(p)).collect::<Vec<_>>().join(" "));
                    }
                }
            });
        }
        {
            let weak = weak.clone();
            c.connect_drag_end(move |_, _ctx| {
                if let Some(w) = weak.upgrade() {
                    w.end_drag_fx();
                }
                ACTIVE_DRAG.with(|d| *d.borrow_mut() = None);
            });
        }
        {
            let weak = weak.clone();
            c.connect_drag_motion(move |_, ctx, x, y, time| {
                let Some(w) = weak.upgrade() else { return false };
                fx_drag_motion(&w, FxArea::Canvas(k), ctx, x as f64, y as f64, time)
            });
        }
        {
            let weak = weak.clone();
            c.connect_drag_leave(move |_, _, _| {
                if let Some(w) = weak.upgrade() {
                    fx_drag_leave(&w, FxArea::Canvas(k));
                }
            });
        }
        {
            let weak = weak.clone();
            c.connect_drag_data_received(move |_, ctx, x, y, data, _info, _t| {
                let Some(w) = weak.upgrade() else { return };
                fx_drag_received(&w, FxArea::Canvas(k), ctx, x as f64, y as f64, data);
            });
        }

        let cap = w.caps[k].clone();
        {
            let weak = weak.clone();
            cap.connect_draw(move |da, cr| {
                if let Some(w) = weak.upgrade() {
                    w.draw_caption(k, da, cr);
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = weak.clone();
            cap.connect_motion_notify_event(move |da, ev| {
                if let Some(w) = weak.upgrade() {
                    let on = ev.position().0 > da.allocated_width() as f64 - CAP_X_W;
                    if w.cap_hover.get() != (on.then_some(k)) {
                        w.cap_hover.set(on.then_some(k));
                        Win::set_cursor(da, on);
                        da.queue_draw();
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = weak.clone();
            cap.connect_leave_notify_event(move |da, _| {
                if let Some(w) = weak.upgrade() {
                    if w.cap_hover.get() == Some(k) {
                        w.cap_hover.set(None);
                        da.queue_draw();
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = weak.clone();
            cap.connect_button_press_event(move |da, ev| {
                let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
                if ev.event_type() != gdk::EventType::ButtonPress {
                    return glib::Propagation::Proceed;
                }
                let on_x = ev.position().0 > da.allocated_width() as f64 - CAP_X_W;
                match ev.button() {
                    1 if on_x => w.close_split(1 - k, None),
                    2 => w.close_split(1 - k, None),
                    1 => w.focus_pane(k),
                    _ => {}
                }
                glib::Propagation::Stop
            });
        }
    }

    {
        let weak = weak.clone();
        w.search.connect_search_changed(move |e| {
            let Some(w) = weak.upgrade() else { return };
            if w.quiet.get() {
                return;
            }
            let q = e.text().trim().to_string();
            let (in_search, same) = {
                let s = w.st();
                let v = s.t().virt.as_ref().filter(|v| v.search);
                (v.is_some(), v.map(|v| v.q == q).unwrap_or(false))
            };
            if q.chars().count() >= 2 && !same {
                w.run_search(&q);
            } else if q.is_empty() && in_search {
                w.exit_virtual(false);
            }
        });
    }
    {
        let weak = weak.clone();
        w.search.connect_activate(move |e| {
            let Some(w) = weak.upgrade() else { return };
            let q = e.text().trim().to_string();
            let same = w.st().t().virt.as_ref().map(|v| v.q == q).unwrap_or(false);
            if !q.is_empty() && !same {
                w.run_search(&q);
            }
            w.cv().grab_focus();
            if !w.st().t().view.is_empty() {
                w.move_cursor(0, false);
            }
        });
    }
    {
        let weak = weak.clone();
        w.search.connect_stop_search(move |_| {
            if let Some(w) = weak.upgrade() {
                w.exit_virtual(true);
            }
        });
    }
    {
        let weak = weak.clone();
        w.search.connect_key_press_event(move |_, ev| {
            let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
            if ev.keyval() == gdk::keys::constants::Down {
                w.cv().grab_focus();
                if !w.st().t().view.is_empty() {
                    w.move_cursor(0, false);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    {
        let weak = weak.clone();
        w.loc.connect_activate(move |e| {
            let Some(w) = weak.upgrade() else { return };
            let raw = e.text().trim().to_string();
            let p = match raw.strip_prefix('~') {
                Some(rest) => PathBuf::from(format!("{}{rest}", model::home().display())),
                None => PathBuf::from(&raw),
            };
            e.hide();
            w.cv().grab_focus();
            if p.is_dir() {
                w.navigate(&p, true, None);
            } else if p.exists() {
                w.navigate(&parent(&p), true, Some(&file_name(&p)));
            } else {
                w.say(&format!("no such place: {}", p.display()), RED);
            }
        });
    }
    {
        let weak = weak.clone();
        w.loc.connect_key_press_event(move |e, ev| {
            if ev.keyval() == gdk::keys::constants::Escape {
                e.hide();
                if let Some(w) = weak.upgrade() {
                    w.cv().grab_focus();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    w.loc.connect_focus_out_event(|e, _| {
        e.hide();
        glib::Propagation::Proceed
    });
}

impl Win {
    fn header_press(self: &Rc<Self>, ev: &gdk::EventButton) -> glib::Propagation {
        if ev.event_type() != gdk::EventType::ButtonPress {
            return glib::Propagation::Proceed;
        }
        let (x, y) = ev.position();
        let h = self.header.hit(x, y);
        if ev.button() == 2 {
            if let Some(Hit::Tab(i) | Hit::TabX(i)) = h {
                self.close_tab(Some(i));
                return glib::Propagation::Stop;
            }
        }
        let Some(h) = h.filter(|_| ev.button() == 1) else { return glib::Propagation::Proceed };
        let rect = self.header.st.borrow().hit_box.unwrap_or_default();
        match h {
            Hit::Tab(i) => self.switch_tab(i as i64),
            Hit::TabX(i) => self.close_tab(Some(i)),
            Hit::NewTab => self.open_tab(None, true, None),
            Hit::Nav(k) => match k {
                "back" => self.go_back(),
                "fwd" => self.go_fwd(),
                "up" => self.go_up(),
                _ => self.refresh(false),
            },
            Hit::Crumb(p) => {
                let (virt, cwd) = {
                    let s = self.st();
                    (s.t().virt.is_some(), s.t().cwd.clone())
                };
                if virt || p != cwd {
                    self.navigate(&p, true, None);
                }
            }
            Hit::Chev(p) => {
                let m = self.chev_menu(p.as_deref());
                self.popup_under(&m, rect, None);
            }
            Hit::Hist => {
                let field = self.st().crumb_field.unwrap_or(rect);
                let m = self.hist_menu();
                self.popup_under(&m, field, None);
            }
            Hit::Loc => self.edit_location(),
            Hit::Cmd(k) => self.command(k, rect),
            _ => {}
        }
        glib::Propagation::Stop
    }

    fn status_press(self: &Rc<Self>, ev: &gdk::EventButton) -> glib::Propagation {
        if ev.event_type() != gdk::EventType::ButtonPress || ev.button() != 1 {
            return glib::Propagation::Proceed;
        }
        let (x, y) = ev.position();
        let Some(h) = self.status.hit(x, y) else { return glib::Propagation::Proceed };
        match h {
            Hit::Mode(m) => self.set_mode(m, false),
            Hit::Link => self.toggle_link(),
            Hit::Update => self.check_updates(),
            Hit::Job(id) => {
                if let Some(j) = crate::fileops::jobs_for(self.id).into_iter().find(|j| j.id == id) {
                    j.cancel.cancel();
                    self.say("cancelling…", AMBER);
                }
            }
            _ => {}
        }
        glib::Propagation::Stop
    }

    pub fn hit(&self, s: &S, x: f64, y: f64) -> Option<Hit> {
        for (h, (hx, hy, hw, hh)) in &s.hits {
            if *hx <= x && x <= hx + hw && *hy <= y && y <= hy + hh {
                return Some(h.clone());
            }
        }
        let l = s.lay?;
        if y < l.ay {
            return None;
        }
        let c = y - l.ay + s.t().scroll - l.pad;
        if c < 0.0 {
            return Some(Hit::Blank);
        }
        let row = (c / l.rh) as usize;
        if c - row as f64 * l.rh > l.ch {
            return Some(Hit::Blank);
        }
        let col = if l.cols == 1 && l.mode == Mode::Details {
            0
        } else {
            let cx = x - l.x0;
            if cx < 0.0 {
                return Some(Hit::Blank);
            }
            let col = (cx / (l.cw + l.gap)) as usize;
            if col >= l.cols || cx - col as f64 * (l.cw + l.gap) > l.cw {
                return Some(Hit::Blank);
            }
            col
        };
        let i = row * l.cols + col;
        Some(if i < s.t().view.len() { Hit::Row(i) } else { Hit::Blank })
    }

    fn motion(self: &Rc<Self>, ev: &gdk::EventMotion) -> glib::Propagation {
        let (x, y) = ev.position();
        let drag = {
            let mut s = self.st();
            s.mouse = (x, y);
            match s.press {
                Some((px, py, _)) if ev.state().contains(gdk::ModifierType::BUTTON1_MASK) && ((x - px).powi(2) + (y - py).powi(2)).sqrt() > 8.0 => {
                    s.press = None;
                    Some((px, py))
                }
                _ => None,
            }
        };
        if let Some((px, py)) = drag {
            let tl = gtk::TargetList::new(&[]);
            tl.add_uri_targets(0);
            tl.add_text_targets(1);
            let e: &gdk::Event = ev;
            self.cv().drag_begin_with_coordinates(&tl, gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK, 1, Some(e), px as i32, py as i32);
            return glib::Propagation::Stop;
        }
        let mut s = self.st();
        let h = self.hit(&s, x, y).filter(|h| *h != Hit::Blank);
        if h != s.hover {
            let clickable = matches!(&h, Some(h) if !matches!(h, Hit::Row(_)));
            s.hover = h;
            s.scrub_k = None;
            drop(s);
            Win::set_cursor(self.cv(), clickable);
            self.cv().queue_draw();
        } else if let (Some(Hit::Row(i)), Some(l)) = (&h, s.lay) {
            if l.mode == Mode::Media && s.t().view.get(*i).map(|e| e.kind == model::Kind::Video).unwrap_or(false) {
                let x0 = l.x0 + (i % l.cols) as f64 * (l.cw + l.gap);
                let k = ((x - x0) / l.cw * media::SCRUB_N as f64) as i64;
                if Some(k) != s.scrub_k {
                    s.scrub_k = Some(k);
                    let y0 = l.ay + l.pad + (i / l.cols) as f64 * l.rh - s.t().scroll;
                    drop(s);
                    self.cv().queue_draw_area(x0 as i32 - 4, y0 as i32 - 4, l.cw as i32 + 8, l.bx as i32 + 8);
                }
            }
        }
        glib::Propagation::Proceed
    }

    fn press(self: &Rc<Self>, ev: &gdk::EventButton) -> glib::Propagation {
        self.cv().grab_focus();
        self.st().kbd = false;
        match ev.button() {
            8 => {
                self.go_back();
                return glib::Propagation::Stop;
            }
            9 => {
                self.go_fwd();
                return glib::Propagation::Stop;
            }
            _ => {}
        }
        let double = ev.event_type() == gdk::EventType::DoubleButtonPress;
        if ev.event_type() != gdk::EventType::ButtonPress && !double {
            return glib::Propagation::Proceed;
        }
        let ctrl = ev.state().contains(gdk::ModifierType::CONTROL_MASK);
        let shift = ev.state().contains(gdk::ModifierType::SHIFT_MASK);
        let (x, y) = ev.position();
        let h = {
            let s = self.st();
            self.hit(&s, x, y)
        };
        match h {
            Some(Hit::Row(i)) => {
                let (e, in_sel, nsel) = {
                    let s = self.st();
                    let e = s.t().view[i].clone();
                    let ins = s.t().sel.contains(&e.path);
                    (e, ins, s.t().sel.len())
                };
                match ev.button() {
                    3 => {
                        if !in_sel {
                            self.click_select(i, false, false);
                        }
                        self.st().tm().cursor = i as i64;
                        self.item_menu(Some(ev));
                    }
                    1 if double => {
                        let one = !(in_sel && nsel > 1);
                        self.activate(if one { Some(vec![e]) } else { None });
                    }
                    1 => {
                        if in_sel && !(ctrl || shift) && nsel > 1 {
                            self.st().tm().cursor = i as i64;
                        } else {
                            self.click_select(i, ctrl, shift);
                        }
                        self.st().press = Some((x, y, i));
                    }
                    2 if e.is_dir => self.open_tab(Some(&e.path), false, None),
                    _ => {}
                }
            }
            Some(Hit::Blank) | None => {
                let virt = self.st().t().virt.is_some();
                if ev.button() == 1 && !ctrl {
                    self.st().tm().sel.clear();
                    self.schedule_preview(45);
                    self.cv().queue_draw();
                } else if ev.button() == 3 && !virt {
                    self.st().tm().sel.clear();
                    self.schedule_preview(45);
                    self.cv().queue_draw();
                    self.bg_menu(Some(ev));
                }
            }
            Some(Hit::Sort(k)) if ev.button() == 1 => self.set_sort(k, None),
            _ => {}
        }
        glib::Propagation::Stop
    }

    fn scroll(self: &Rc<Self>, ev: &gdk::EventScroll) -> glib::Propagation {
        let dy = dy_of(ev);
        if ev.state().contains(gdk::ModifierType::CONTROL_MASK) && dy != 0.0 {
            let cur = self.st().mode().index() as i64;
            let i = (cur + if dy < 0.0 { 1 } else { -1 }).clamp(0, Mode::ALL.len() as i64 - 1);
            self.set_mode(Mode::ALL[i as usize], false);
            return glib::Propagation::Stop;
        }
        {
            let mut s = self.st();
            let step = match s.lay {
                Some(l) if l.mode != Mode::Details => l.rh * 0.75,
                _ => 34.0 * 3.0,
            };
            s.tm().scroll += dy * step;
            s.hover = None;
        }
        self.cv().queue_draw();
        glib::Propagation::Stop
    }

    fn side_press(self: &Rc<Self>, ev: &gdk::EventButton) -> glib::Propagation {
        if ev.event_type() != gdk::EventType::ButtonPress {
            return glib::Propagation::Proceed;
        }
        let (x, y) = ev.position();
        let Some(h) = self.side.hit(x, y) else { return glib::Propagation::Proceed };
        if !matches!(h, Hit::Eject(_)) {
            self.side.st.borrow_mut().cursor = Some(h.clone());
            self.side.queue_draw();
        }
        if ev.button() == 3 {
            self.side_menu(&h, ev);
            return glib::Propagation::Stop;
        }
        if let Hit::Device(p) = &h {
            match ev.button() {
                2 => {
                    self.activate_device(p, true);
                    return glib::Propagation::Stop;
                }
                1 => {
                    self.activate_device(p, false);
                    return glib::Propagation::Stop;
                }
                _ => return glib::Propagation::Proceed,
            }
        }
        let place = match &h {
            Hit::Place(p) | Hit::Bookmark(p) | Hit::Net(p) => Some(p.clone()),
            _ => None,
        };
        if ev.button() == 2 {
            if let Some(p) = place {
                self.open_tab(Some(&p), false, None);
                return glib::Propagation::Stop;
            }
        }
        if ev.button() != 1 {
            return glib::Propagation::Proceed;
        }
        if let Some(p) = place {
            self.navigate(&p, true, None);
            return glib::Propagation::Stop;
        }
        match h {
            Hit::Section(k) => {
                cfg_set(|c| {
                    if let Some(i) = c.collapsed.iter().position(|x| x == k) {
                        c.collapsed.remove(i);
                    } else {
                        c.collapsed.push(k.to_string());
                    }
                });
                self.side.queue_draw();
            }
            Hit::Eject(p) => self.eject(&p),
            Hit::Recent => self.open_recent(),
            Hit::Cloud(name) => {
                let c = self.st().cloud.iter().find(|c| c.name == name).cloned();
                if let Some(c) = c {
                    self.open_cloud(&c);
                }
            }
            _ => {}
        }
        glib::Propagation::Stop
    }

    /// Sidebar rows the keyboard cursor can sit on, top to bottom (eject buttons are part of their drive row).
    fn side_rows(&self) -> Vec<(Hit, Rect)> {
        self.side.st.borrow().hits.iter().filter(|(h, _)| !matches!(h, Hit::Eject(_))).cloned().collect()
    }

    /// On focus, keep the cursor where it was if that row still exists, else put it on the current location.
    fn side_focus_in(self: &Rc<Self>) {
        let rows = self.side_rows();
        let keep = self.side.st.borrow().cursor.as_ref().is_some_and(|c| rows.iter().any(|(h, _)| h == c));
        if !keep {
            let (here, recent) = {
                let s = self.st();
                let t = s.t();
                (if t.virt.is_some() { None } else { Some(t.cwd.clone()) }, t.virt.as_ref().is_some_and(|v| !v.search))
            };
            let pick = rows
                .iter()
                .find(|(h, _)| match h {
                    Hit::Place(p) | Hit::Bookmark(p) | Hit::Device(p) | Hit::Net(p) => here.as_ref() == Some(p),
                    Hit::Recent => recent,
                    _ => false,
                })
                .or(rows.first())
                .map(|(h, _)| h.clone());
            self.side.st.borrow_mut().cursor = pick;
        }
        self.side_show_cursor();
        self.cv().queue_draw();
    }

    /// Hand focus back to the file view, with its keyboard cursor visible.
    fn side_leave(self: &Rc<Self>) {
        self.st().kbd = true;
        self.cv().grab_focus();
        self.cv().queue_draw();
    }

    /// Scroll the sidebar so the cursor row is fully visible.
    fn side_show_cursor(&self) {
        let h = self.side.da.allocated_height() as f64;
        {
            let mut st = self.side.st.borrow_mut();
            let row = st.cursor.as_ref().and_then(|c| st.hits.iter().find(|(x, _)| x == c)).map(|(_, r)| *r);
            if let Some((_, y, _, rh)) = row {
                let y = y + st.hits_scroll; // content coordinates, valid even if a repaint is pending
                let top = (st.content_h - h).max(0.0);
                let s = st.scroll;
                let s = if y - 8.0 < s {
                    y - 8.0
                } else if y + rh + 8.0 > s + h {
                    y + rh + 8.0 - h
                } else {
                    s
                };
                st.scroll = s.clamp(0.0, top);
            }
        }
        self.side.queue_draw();
    }

    fn side_toggle_section(&self, key: &str, open: Option<bool>) {
        let is_open = !cfg_get(|c| c.collapsed.iter().any(|k| k == key));
        if open == Some(is_open) {
            return;
        }
        cfg_set(|c| {
            if is_open {
                c.collapsed.push(key.to_string());
            } else {
                c.collapsed.retain(|k| k != key);
            }
        });
        self.side.queue_draw();
    }

    /// Keys while the sidebar has focus. Returns false for keys it leaves to the window.
    fn side_key(self: &Rc<Self>, name: &str, ctrl: bool, shift: bool) -> bool {
        let enter = matches!(name, "Return" | "KP_Enter");
        if ctrl && !enter {
            return false;
        }
        let rows = self.side_rows();
        if rows.is_empty() {
            return false;
        }
        let cur = self.side.st.borrow().cursor.clone();
        let i = cur.as_ref().and_then(|c| rows.iter().position(|(h, _)| h == c));
        let last = rows.len() - 1;
        let page = ((self.side.da.allocated_height() as f64 / 34.0) as usize).saturating_sub(1).max(1);
        let to = match (name, i) {
            ("Down" | "KP_Down" | "Up" | "KP_Up", None) => Some(0),
            ("Down" | "KP_Down", Some(i)) => Some((i + 1).min(last)),
            ("Up" | "KP_Up", Some(i)) => Some(i.saturating_sub(1)),
            ("Page_Down", i) => Some(i.map_or(0, |i| (i + page).min(last))),
            ("Page_Up", i) => Some(i.map_or(0, |i| i.saturating_sub(page))),
            ("Home", _) => Some(0),
            ("End", _) => Some(last),
            _ => None,
        };
        let go = |j: usize| {
            self.side.st.borrow_mut().cursor = Some(rows[j].0.clone());
            self.side_show_cursor();
        };
        if let Some(j) = to {
            go(j);
            return true;
        }
        if matches!(name, "Escape" | "Tab" | "ISO_Left_Tab") {
            self.side_leave();
            return true;
        }
        let Some(i) = i else {
            // Cursor lost (its row went away, e.g. a drive was unmounted): any other key just re-places it.
            go(0);
            return true;
        };
        let hit = rows[i].0.clone();
        let place = match &hit {
            Hit::Place(p) | Hit::Bookmark(p) | Hit::Device(p) | Hit::Net(p) => Some(p.clone()),
            _ => None,
        };
        // Device, network and cloud rows sit under a section header; Left climbs to it.
        let header = || rows[..i].iter().rposition(|(h, _)| matches!(h, Hit::Section(_)));
        match (name, &hit) {
            ("Return" | "KP_Enter" | "Right" | "KP_Right" | "space", Hit::Section(k)) => {
                let open = !cfg_get(|c| c.collapsed.iter().any(|x| x == k));
                if name.contains("Right") && open {
                    if i < last {
                        go(i + 1);
                    }
                } else {
                    self.side_toggle_section(k, if name.contains("Right") { Some(true) } else { None });
                }
            }
            ("Left" | "KP_Left", Hit::Section(k)) => self.side_toggle_section(k, Some(false)),
            ("Left" | "KP_Left", Hit::Device(_) | Hit::Net(_) | Hit::Cloud(_)) => {
                if let Some(j) = header() {
                    go(j);
                }
            }
            ("Left" | "KP_Left", _) => {}
            ("Return" | "KP_Enter", _) if (ctrl || shift) && place.is_some() => {
                match &hit {
                    Hit::Device(p) => self.activate_device(p, true),
                    _ => self.open_tab(place.as_deref(), false, None),
                }
            }
            ("Return" | "KP_Enter" | "Right" | "KP_Right" | "space", _) => {
                // Enter opens and moves on to the files; Right / Space open but stay in the sidebar.
                let stay = !enter;
                match &hit {
                    Hit::Recent => self.open_recent(),
                    Hit::Device(p) => {
                        self.activate_device(p, false);
                        if !stay {
                            self.side_leave();
                        }
                        return true;
                    }
                    Hit::Cloud(n) => {
                        let c = self.st().cloud.iter().find(|c| c.name == *n).cloned();
                        if let Some(c) = c {
                            self.open_cloud(&c);
                        }
                        return true;
                    }
                    _ => match &place {
                        Some(p) => self.navigate(p, true, None),
                        None => return true,
                    },
                }
                if !stay {
                    self.side_leave();
                }
            }
            ("Delete" | "KP_Delete", Hit::Bookmark(p)) => {
                let p = p.clone();
                self.remove_bookmark(&p);
            }
            _ => return false,
        }
        true
    }

    fn preview_press(self: &Rc<Self>, ev: &gdk::EventButton) -> glib::Propagation {
        if ev.event_type() != gdk::EventType::ButtonPress || ev.button() != 1 {
            return glib::Propagation::Proceed;
        }
        let (x, y) = ev.position();
        let Some(h) = self.preview.hit(x, y) else { return glib::Propagation::Proceed };
        match h {
            Hit::Child(p) => {
                if p.is_dir() {
                    self.navigate(&p, true, None);
                } else {
                    self.navigate(&parent(&p), true, Some(&file_name(&p)));
                }
            }
            Hit::Props => {
                if self.st().pv.is_some() {
                    self.op_properties();
                } else {
                    let cwd = self.st().t().cwd.clone();
                    self.props(vec![cwd]);
                }
            }
            Hit::Open(_) | Hit::Hero(_) => {
                let e = self.st().pv.as_ref().and_then(|p| p.e.clone());
                if let Some(e) = e {
                    self.activate(Some(vec![e]));
                }
            }
            _ => {}
        }
        glib::Propagation::Stop
    }

    fn preview_scroll(self: &Rc<Self>, ev: &gdk::EventScroll) -> glib::Propagation {
        let dy = dy_of(ev);
        let (x, y) = ev.position();
        {
            let mut s = self.st();
            let in_code = matches!(s.pv.as_ref().map(|p| &p.kind), Some(PvKind::Text { .. }))
                && s.pv_max > 0.0
                && s.pv_codebox.map(|(bx, by, bw, bh)| bx <= x && x <= bx + bw && by <= y && y <= by + bh).unwrap_or(false);
            if in_code {
                s.pv_scroll = (s.pv_scroll + dy * 3.0).clamp(0.0, s.pv_max);
            } else {
                let mut st = self.preview.st.borrow_mut();
                let top = (st.content_h - self.preview.da.allocated_height() as f64).max(0.0);
                st.scroll = (st.scroll + dy * 40.0).clamp(0.0, top);
            }
        }
        self.preview.queue_draw();
        glib::Propagation::Stop
    }

    fn drop_dir(&self, x: f64, y: f64) -> (Option<usize>, Option<PathBuf>) {
        let s = self.st();
        if let Some(Hit::Row(i)) = self.hit(&s, x, y) {
            let e = &s.t().view[i];
            if e.is_dir && !s.t().sel.contains(&e.path) {
                return (Some(i), Some(e.path.clone()));
            }
        }
        (None, if s.t().virt.is_some() { None } else { Some(s.t().cwd.clone()) })
    }

    fn on_key(self: &Rc<Self>, ev: &gdk::EventKey) -> bool {
        let kv = ev.keyval();
        let name = kv.name().map(|s| s.to_string()).unwrap_or_default();
        let low = name.to_lowercase();
        let st = ev.state();
        let ctrl = st.contains(gdk::ModifierType::CONTROL_MASK);
        let alt = st.contains(gdk::ModifierType::MOD1_MASK);
        let shift = st.contains(gdk::ModifierType::SHIFT_MASK);
        if self.st().pick.is_some() {
            if ctrl && (name == "Return" || name == "KP_Enter") {
                self.pick_choose(None);
                return true;
            }
            if name == "Escape" && (self.pick_typing() || (self.search.text().is_empty() && self.st().t().sel.is_empty())) {
                unsafe { self.window.destroy() }; // Esc with nothing to clear: cancel the picker
                return true;
            }
            if self.pick_typing() {
                return false; // the name field gets its keys (Enter there saves)
            }
        }
        if self.loc.has_focus() || self.search.has_focus() {
            return false;
        }
        if ctrl && (name == "grave" || name == "dead_grave") {
            self.toggle_focus();
            return true;
        }
        if name == "F12" {
            self.toggle_term();
            return true;
        }
        if self.term.has_focus() {
            if ctrl && shift && low == "c" {
                self.term.copy();
                return true;
            }
            if (ctrl && shift && low == "v") || (shift && name == "Insert") {
                self.term.paste();
                return true;
            }
            return false;
        }
        if ctrl && !shift && !alt && low == "b" {
            if self.side.da.has_focus() {
                self.side_leave();
            } else {
                self.side.da.grab_focus();
            }
            return true;
        }
        if self.side.da.has_focus() && ((!alt && self.side_key(&name, ctrl, shift)) || !(ctrl || alt)) {
            // Unmodified keys the sidebar doesn't use are swallowed, so Delete or typing can't
            // act on a file selection the user can't see; Ctrl/Alt shortcuts still go through.
            return true;
        }
        let (n, cols, page, cursor) = {
            let s = self.st();
            let cols = s.lay.map(|l| l.cols).unwrap_or(1);
            let page = match s.lay {
                Some(l) => (((l.ah / l.rh) as i64 - if cols == 1 { 1 } else { 0 }).max(1)) * cols as i64,
                None => 10,
            };
            (s.t().view.len() as i64, cols as i64, page, s.t().cursor)
        };
        if ctrl && matches!(low.as_str(), "tab" | "page_down" | "iso_left_tab" | "page_up") {
            let back = shift || low == "iso_left_tab" || low == "page_up";
            let i = self.st().tab as i64 + if back { -1 } else { 1 };
            self.switch_tab(i);
            return true;
        }
        if ctrl || alt {
            let targets = || self.st().targets().iter().map(|e| e.path.clone()).collect::<Vec<_>>();
            match (ctrl && shift, ctrl, low.as_str()) {
                (true, _, "n") => self.new_folder(),
                (true, _, "l") => self.toggle_link(),
                (true, _, "t") => self.reopen_tab(),
                (true, _, _) => return false,
                (_, true, "q") => {
                    for w in windows() {
                        unsafe { w.window.destroy() };
                    }
                    self.app.quit();
                }
                (_, true, "w") => self.close_tab(None),
                (_, true, "a") => self.select_all(),
                (_, true, "n") => self.new_window_here(),
                (_, true, "t") => self.open_tab(None, true, None),
                (_, true, "c") => self.set_clip(targets(), false),
                (_, true, "x") => self.set_clip(targets(), true),
                (_, true, "v") => self.paste_into(None),
                (_, true, "h") => self.toggle_hidden(),
                (_, true, "l") => self.edit_location(),
                (_, true, "backslash") => self.toggle_split(),
                (_, true, "f" | "e") => self.search.grab_focus(),
                (_, true, "d") => self.add_bookmark(None),
                (_, true, "r") => self.refresh(false),
                (_, true, "1") => self.set_mode(Mode::Details, false),
                (_, true, "2") => self.set_mode(Mode::Icons, false),
                (_, true, "3") => self.set_mode(Mode::Media, false),
                (_, true, "equal" | "plus" | "kp_add") => self.glass(Some(0.04)),
                (_, true, "minus" | "kp_subtract") => self.glass(Some(-0.04)),
                (_, true, "0") => self.glass(None),
                (_, true, _) => return false,
                (_, false, "left") => self.go_back(),
                (_, false, "right") => self.go_fwd(),
                (_, false, "up") => self.go_up(),
                (_, false, "return" | "kp_enter") => self.op_properties(),
                (_, false, "p") => self.toggle_details(),
                (_, false, "d") => self.edit_location(),
                _ => return false,
            }
            return true;
        }
        if matches!(name.as_str(), "Down" | "Up" | "Left" | "Right" | "Page_Down" | "Page_Up" | "Home" | "End") {
            self.st().kbd = true;
        }
        match name.as_str() {
            "Down" => self.move_cursor(cursor + cols, shift),
            "Up" => self.move_cursor(cursor - cols, shift),
            "Right" | "Left" if cols > 1 => self.move_cursor(cursor + if name == "Right" { 1 } else { -1 }, shift),
            "Page_Down" => self.move_cursor(cursor + page, shift),
            "Page_Up" => self.move_cursor(cursor - page, shift),
            "Home" => self.move_cursor(0, shift),
            "End" => self.move_cursor(n - 1, shift),
            "Return" | "KP_Enter" => self.activate(None),
            "BackSpace" => {
                let has = !self.st().t().filter.is_empty();
                if has {
                    {
                        let mut s = self.st();
                        s.tm().filter.pop();
                        s.rebuild(None, false);
                        s.tm().scroll = 0.0;
                    }
                    self.cv().queue_draw();
                    self.status.queue_draw();
                } else {
                    self.go_up();
                }
            }
            "Escape" => {
                let (has_filter, virt) = {
                    let s = self.st();
                    (!s.t().filter.is_empty(), s.t().virt.is_some())
                };
                if has_filter {
                    {
                        let mut s = self.st();
                        let keep = s.current().map(|e| e.name.clone());
                        s.tm().filter.clear();
                        s.rebuild(keep.as_deref(), false);
                    }
                    self.ensure_visible();
                } else if virt {
                    self.exit_virtual(false);
                } else {
                    self.st().tm().sel.clear();
                    self.schedule_preview(45);
                }
                self.cv().queue_draw();
                self.status.queue_draw();
            }
            "Delete" => {
                if shift {
                    self.op_delete()
                } else {
                    self.op_trash()
                }
            }
            "F2" => self.op_rename(),
            "F3" => self.search.grab_focus(),
            "F4" => self.term_cd(None),
            "F5" if shift => self.send_other(false),
            "F6" if shift => self.send_other(true),
            "F5" => self.refresh(false),
            "F9" => self.check_updates(),
            "Menu" => self.item_menu(None),
            "F10" if shift => self.item_menu(None),
            "Tab" | "ISO_Left_Tab" if self.split_on.get() => self.focus_pane(1 - self.act.get()),
            "Tab" | "ISO_Left_Tab" => self.toggle_focus(),
            _ => {
                let Some(ch) = kv.to_unicode().filter(|c| !c.is_control()) else { return false };
                {
                    let mut s = self.st();
                    s.tm().filter.push(ch);
                    s.rebuild(None, false);
                    let t = s.tm();
                    t.sel.clear();
                    t.scroll = 0.0;
                }
                self.schedule_preview(45);
                self.cv().queue_draw();
                self.status.queue_draw();
            }
        }
        let _ = cfg_get(|c| c.hidden);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let d = std::env::temp_dir().join(format!("lunar-drag-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rejects_dropping_items_back_into_their_folder() {
        let t = Tmp::new();
        let src = vec![t.0.join("a.txt"), t.0.join("b.txt")];
        assert!(!dest_rule_ok(&t.0, &src));
        let sub = t.0.join("sub");
        assert!(dest_rule_ok(&sub, &src));
    }

    #[test]
    fn rejects_dropping_a_folder_into_itself() {
        let t = Tmp::new();
        let folder = t.0.join("folder");
        let child = folder.join("child");
        let other = t.0.join("other");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert!(!dest_rule_ok(&folder, &[folder.clone()]));
        assert!(!dest_rule_ok(&child, &[folder.clone()]));
        assert!(!dest_rule_ok(&t.0, &[folder.clone()]));
        assert!(dest_rule_ok(&other, &[folder]));
    }
}
