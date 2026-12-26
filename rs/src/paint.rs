
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gtk::cairo::{Context, ImageSurface};
use gtk::prelude::*;

use crate::draw::*;
use crate::fileops as fo;
use crate::media;
use crate::model::{self, file_name, hsize, parent, plural, pretty, Entry, Kind};
use crate::sys::cfg_get;
use crate::theme::*;
use crate::win::*;

fn git_col(c: char) -> Col {
    match c {
        'M' => AMBER,
        'D' => RED,
        'A' => GREEN,
        'R' => ACC,
        _ => VIOLET,
    }
}

fn round_seg(cr: &Context, x: f64, y0: f64, w: f64, y1: f64, ru: f64, rd: f64) {
    cr.new_sub_path();
    cr.arc(x + w - ru, y0 + ru, ru, -PI / 2.0, 0.0);
    cr.arc(x + w - rd, y1 - rd, rd, 0.0, PI / 2.0);
    cr.arc(x + rd, y1 - rd, rd, PI / 2.0, PI);
    cr.arc(x + ru, y0 + ru, ru, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

impl Win {
    pub fn draw_bg(&self, cr: &Context) {
        crate::theme::paint_glass(cr);
    }

    pub fn draw_pane(self: &Rc<Self>, pane: &Pane, cr: &Context) {
        let (w, h) = (pane.da.allocated_width() as f64, pane.da.allocated_height() as f64);
        let Ok(mut s) = self.s.try_borrow_mut() else { return };
        let mut ps = pane.st.borrow_mut();
        ps.hits.clear();
        let pt = Pt::new(cr);
        let (hover, scroll, mx) = (ps.hover.clone(), ps.scroll, ps.mx);
        let mut hits = std::mem::take(&mut ps.hits);
        let content = match pane.kind {
            PaneKind::Header => {
                self.render_header(&mut s, &pt, w, h, &mut hits, &hover);
                h
            }
            PaneKind::Status => {
                self.render_status(&mut s, &pt, w, h, &mut hits, &hover);
                h
            }
            PaneKind::Side => self.render_side(&s, &pt, w, h, &mut hits, &hover, scroll),
            PaneKind::Preview => self.render_preview(&mut s, &pt, w, h, &mut hits, &hover, scroll, mx, ps.content_h),
        };
        ps.hits = hits;
        ps.hits_scroll = scroll;
        ps.content_h = if content > 0.0 { content } else { h };
        if pane.kind == PaneKind::Side && pane.da.has_focus() {
            if let Some(&(_, (x, y, rw, rh))) = ps.cursor.as_ref().and_then(|c| ps.hits.iter().find(|(h, _)| h == c)) {
                rrect(cr, x + 0.5, y + 0.5, rw - 1.0, rh - 1.0, 6.0);
                setc(cr, ACC, 0.08);
                fill_p(cr);
                cr.set_line_width(1.0);
                setc(cr, ACC, 0.75);
                stroke(cr);
            }
        }
        if pane.kind == PaneKind::Side {
            let top = (ps.content_h - h).max(0.0);
            if ps.scroll > top {
                ps.scroll = top;
                pane.da.queue_draw();
            }
        }
    }

    fn render_header(&self, s: &mut S, pt: &Pt, w: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        setc(cr, BAND, BAND_A);
        cr.rectangle(0.0, TAB_H, w, h - TAB_H);
        fill(cr);
        hline(cr, 0.0, w, h - 1.0, 0.08, T1);
        self.draw_tabs(s, pt, w, hits, hover);
        self.draw_address(s, pt, w, hits, hover);
        self.draw_commands(s, pt, w, hits, hover);
        self.draw_fx(cr, FxArea::Header);
    }

    fn draw_tabs(&self, s: &S, pt: &Pt, w: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        let n = s.tabs.len();
        let (x0, ty) = (10.0, 8.0);
        let th = TAB_H - ty;
        let tw = ((w - x0 - 64.0) / n as f64).clamp(104.0, 236.0);
        for i in 0..n {
            let x = x0 + i as f64 * tw;
            let act = i == s.tab;
            let shown = s.other_tab() == Some(i);
            let on = matches!(hover, Some(Hit::Tab(j)) | Some(Hit::TabX(j)) if *j == i);
            if act {
                tab_shape(cr, x + 1.0, ty, tw - 2.0, th, 9.0, 8.0);
                setc(cr, BAND, BAND_A);
                fill(cr);
            } else if shown {
                rrect(cr, x + 4.0, ty + 2.0, tw - 8.0, th - 8.0, 7.0);
                setc(cr, BAND, BAND_A * if on { 0.9 } else { 0.6 });
                fill(cr);
            } else if on {
                rrect(cr, x + 4.0, ty + 2.0, tw - 8.0, th - 8.0, 7.0);
                setc(cr, T1, 0.06);
                fill(cr);
            } else if i + 1 < n && i + 1 != s.tab && s.other_tab() != Some(i + 1) {
                setc(cr, T1, 0.10);
                cr.rectangle(x + tw - 0.5, ty + 9.0, 1.0, th - 20.0);
                fill(cr);
            }
            let (title, glyph, col) = s.tab_face(i);
            let close = act || on;
            let vb = th - 4.0;
            pt.glyph(x + 23.0, ty, glyph, col, 15.0).vbox(vb).go();
            pt.text(x + 40.0, ty, &title)
                .px(12.5)
                .wt(if act { 500 } else { 400 })
                .vbox(vb)
                .maxw(tw - 40.0 - if close { 34.0 } else { 14.0 })
                .a(if act { 1.0 } else if shown { 0.85 } else { 0.66 })
                .go();
            hits.push((Hit::Tab(i), (x, ty, tw, th)));
            if close {
                let (cx, cy) = (x + tw - 20.0, ty + vb / 2.0);
                let xon = *hover == Some(Hit::TabX(i));
                if xon {
                    cr.arc(cx, cy, 10.0, 0.0, 2.0 * PI);
                    setc(cr, T1, 0.10);
                    fill(cr);
                }
                pt.glyph(cx, ty, G_CLOSE, T1, 13.0).vbox(vb).a(if xon { 0.9 } else { 0.5 }).go();
                hits.push((Hit::TabX(i), (cx - 11.0, cy - 11.0, 22.0, 22.0)));
            }
        }
        let px = x0 + n as f64 * tw + 6.0;
        if *hover == Some(Hit::NewTab) {
            rrect(cr, px, ty + 2.0, 30.0, th - 8.0, 7.0);
            setc(cr, T1, 0.07);
            fill(cr);
        }
        pt.glyph(px + 15.0, ty, G_PLUS, T1, 16.0).vbox(th - 4.0).a(0.75).go();
        hits.push((Hit::NewTab, (px, ty + 2.0, 30.0, th - 8.0)));
    }

    fn draw_address(&self, s: &mut S, pt: &Pt, w: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        let cy = TAB_H + ADDR_H / 2.0;
        let t = s.t();
        let v = t.virt.is_some();
        let ok = |k: &str| match k {
            "back" => t.hpos > 0 || v,
            "fwd" => t.hpos < t.history.len() as i64 - 1,
            "up" => t.cwd != Path::new("/") || v,
            _ => true,
        };
        let mut x = 12.0;
        for (key, glyph) in [("back", G_BACK), ("fwd", G_FWD), ("up", G_UP), ("refresh", G_REFRESH)] {
            let good = ok(key);
            if *hover == Some(Hit::Nav(key)) && good {
                rrect(cr, x, cy - 16.0, 34.0, 32.0, 7.0);
                setc(cr, T1, 0.08);
                fill(cr);
            }
            pt.glyph(x + 17.0, cy - 16.0, glyph, T1, 17.0).vbox(32.0).a(if good { 0.88 } else { 0.26 }).go();
            hits.push((Hit::Nav(key), (x, cy - 16.0, 34.0, 32.0)));
            x += 36.0;
        }
        let (fx, fr) = (x + 10.0, w - SEARCH_W - 12.0 - 10.0);
        let (fy, fh) = (cy - 17.0, 34.0);
        s.crumb_field = Some((fx, fy, fr - fx, fh));
        let hot = matches!(hover, Some(Hit::Crumb(_) | Hit::Chev(_) | Hit::Loc | Hit::Hist));
        rrect(cr, fx + 0.5, fy + 0.5, fr - fx - 1.0, fh - 1.0, 7.0);
        setc(cr, BASE, 0.55);
        fill_p(cr);
        setc(cr, T1, if hot { 0.15 } else { 0.09 });
        cr.set_line_width(1.0);
        stroke(cr);
        let (_t, glyph, col) = s.tab_face(s.tab);
        pt.glyph(fx + 19.0, fy, glyph, col, 15.0).vbox(fh).go();
        self.draw_crumbs(s, pt, fx + 31.0, fy, fr - fx - 31.0 - 36.0, fh, hits, hover);
        let dx = fr - 32.0;
        if *hover == Some(Hit::Hist) {
            rrect(cr, dx, fy + 4.0, 26.0, fh - 8.0, 5.0);
            setc(cr, T1, 0.08);
            fill(cr);
        }
        pt.glyph(dx + 13.0, fy, G_CHEV_D, T2, 16.0).vbox(fh).go();
        hits.push((Hit::Hist, (dx, fy + 4.0, 26.0, fh - 8.0)));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_crumbs(&self, s: &S, pt: &Pt, x: f64, y: f64, w: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        let t = s.t();
        let (sw, pad) = (20.0, 7.0);
        let chevron = |hits: &mut Vec<(Hit, Rect)>, cx: f64, target: Option<PathBuf>| {
            let hit = Hit::Chev(target);
            let on = hover.as_ref() == Some(&hit);
            if on {
                rrect(cr, cx + 1.0, y + 6.0, sw - 2.0, h - 12.0, 4.0);
                setc(cr, T1, 0.09);
                fill(cr);
            }
            pt.glyph(cx + sw / 2.0, y, G_CHEV_R, T2, 14.0).vbox(h).a(if on { 0.95 } else { 0.5 }).go();
            hits.push((hit, (cx, y + 5.0, sw, h - 10.0)));
            sw
        };
        let mut cx = x + chevron(hits, x, None);
        if let Some(v) = t.virt.as_ref().filter(|v| !v.search) {
            let _ = v;
            let (tw, _) = pt.text(cx + pad, y, "Recent files").px(13.0).vbox(h).go();
            cx += tw + pad;
            hits.push((Hit::Loc, (cx, y, (x + w - cx).max(0.0), h)));
            return;
        }
        let root = t.virt.as_ref().map(|v| v.root.clone()).unwrap_or_else(|| t.cwd.clone());
        let home = model::home();
        let (mut segs, mut acc, rest): (Vec<(String, PathBuf)>, PathBuf, PathBuf) = match root.strip_prefix(&home) {
            Ok(r) => (vec![("Home".into(), home.clone())], home.clone(), r.to_path_buf()),
            Err(_) => (vec![("System".into(), PathBuf::from("/"))], PathBuf::from("/"), root.strip_prefix("/").map(Path::to_path_buf).unwrap_or_default()),
        };
        for part in rest.components() {
            acc = acc.join(part);
            segs.push((part.as_os_str().to_string_lossy().into_owned(), acc.clone()));
        }
        let tail = match &t.virt {
            Some(v) => format!("Results for “{}”{}", v.q, if v.busy { "  …" } else { "" }),
            None => String::new(),
        };
        let tail_w = if tail.is_empty() { 0.0 } else { pt.w(&tail, 13.0) + sw + 2.0 * pad };
        let widths: Vec<f64> = segs.iter().map(|(l, _)| pt.w(l, 13.0) + 2.0 * pad).collect();
        let mut start = 0;
        while start < segs.len() - 1 && widths[start..].iter().sum::<f64>() + sw * (segs.len() - start) as f64 + tail_w + 40.0 > w - sw {
            start += 1;
        }
        if start > 0 {
            let back = segs[start - 1].1.clone();
            let tw = pt.w("…", 13.0) + 2.0 * pad;
            if *hover == Some(Hit::Crumb(back.clone())) {
                rrect(cr, cx, y + 5.0, tw, h - 10.0, 5.0);
                setc(cr, T1, 0.08);
                fill(cr);
            }
            pt.text(cx + pad, y, "…").px(13.0).vbox(h).a(0.78).go();
            hits.push((Hit::Crumb(back.clone()), (cx, y + 5.0, tw, h - 10.0)));
            cx += tw;
            cx += chevron(hits, cx, Some(back));
        }
        for i in start..segs.len() {
            let (lab, path) = &segs[i];
            if i > start {
                cx += chevron(hits, cx, Some(segs[i - 1].1.clone()));
            }
            let last = i == segs.len() - 1;
            let hit = Hit::Crumb(path.clone());
            let on = hover.as_ref() == Some(&hit);
            let tw = widths[i].min((x + w - cx - tail_w).max(48.0));
            if on {
                rrect(cr, cx, y + 5.0, tw, h - 10.0, 5.0);
                setc(cr, T1, 0.08);
                fill(cr);
            }
            pt.text(cx + pad, y, lab).px(13.0).vbox(h).maxw(tw - 2.0 * pad).a(if last || on { 1.0 } else { 0.74 }).go();
            hits.push((hit, (cx, y + 5.0, tw, h - 10.0)));
            cx += tw;
        }
        if !tail.is_empty() {
            pt.glyph(cx + sw / 2.0, y, G_CHEV_R, T2, 14.0).vbox(h).a(0.5).go();
            cx += sw;
            let (tw, _) = pt.text(cx + pad, y, &tail).col(T2).px(13.0).vbox(h).maxw((x + w - cx - pad).max(20.0)).go();
            cx += tw + pad;
        }
        hits.push((Hit::Loc, (cx, y, (x + w - cx).max(0.0), h)));
    }

    fn draw_commands(&self, s: &mut S, pt: &Pt, w: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        let (y, bh) = (TAB_H + ADDR_H + (CMD_H - 34.0) / 2.0 - 2.0, 34.0);
        let has = !s.targets().is_empty();
        let writable = s.t().virt.is_none();
        let compact = w < 1000.0;
        let width = |label: Option<&str>, drop: bool| match label {
            None => 36.0,
            Some(l) => 12.0 + 18.0 + 8.0 + pt.w(l, 12.5) + if drop { 18.0 } else { 0.0 } + 12.0,
        };
        let btn = |hits: &mut Vec<(Hit, Rect)>, x: f64, key: &'static str, glyph: &str, label: Option<&str>, drop: bool, ok: bool, active: bool, gcol: Col| {
            let bw = width(label, drop);
            let on = *hover == Some(Hit::Cmd(key)) && ok;
            if active {
                rrect(cr, x + 0.5, y + 0.5, bw - 1.0, bh - 1.0, 7.0);
                setc(cr, ACC, if on { 0.20 } else { 0.14 });
                fill_p(cr);
                setc(cr, ACC, 0.32);
                cr.set_line_width(1.0);
                stroke(cr);
            } else if on {
                rrect(cr, x, y, bw, bh, 7.0);
                setc(cr, T1, 0.08);
                fill(cr);
            }
            let a = if ok { 0.92 } else { 0.26 };
            let gx = if label.is_none() { x + bw / 2.0 } else { x + 12.0 + 9.0 };
            pt.glyph(gx, y, glyph, gcol, 17.0).vbox(bh).a(a).go();
            if let Some(l) = label {
                pt.text(x + 12.0 + 18.0 + 8.0, y, l).px(12.5).vbox(bh).a(a).go();
            }
            if drop {
                pt.glyph(x + bw - 12.0 - 5.0, y, G_CHEV_D, T2, 13.0).vbox(bh).a(a * 0.8).go();
            }
            hits.push((Hit::Cmd(key), (x, y, bw, bh)));
            bw + 4.0
        };
        let sep = |x: f64| {
            setc(cr, T1, 0.10);
            cr.rectangle(x + 6.0, y + 9.0, 1.0, bh - 18.0);
            fill(cr);
            15.0
        };
        let mode = s.mode();
        let mut x = 12.0;
        x += btn(hits, x, "new", G_PLUS, Some("New"), true, writable, false, ACC);
        x += sep(x);
        x += btn(hits, x, "cut", G_CUT, None, false, has, false, T1);
        x += btn(hits, x, "copy", G_COPY, None, false, has, false, T1);
        x += btn(hits, x, "paste", G_PASTE, None, false, writable && s.can_paste, false, T1);
        x += btn(hits, x, "rename", G_RENAME, None, false, has, false, T1);
        x += btn(hits, x, "trash", G_DELETE, None, false, has, false, T1);
        x += sep(x);
        x += btn(hits, x, "sort", G_SORT, Some("Sort"), true, true, false, T1);
        x += btn(hits, x, "view", mode.glyph(), Some("View"), true, true, false, T1);
        btn(hits, x, "more", G_MORE, None, false, true, false, T1);
        let tv = self.term.panel.is_visible();
        let mut rx = w - 12.0;
        for (key, glyph, label, active) in
            [("details", G_DOCK, "Details", cfg_get(|c| c.details)), ("term", G_TERM, "Terminal", tv), ("split", G_SPLIT, "Split", self.split_on.get())]
        {
            let label = if compact { None } else { Some(label) };
            rx -= width(label, false);
            btn(hits, rx, key, glyph, label, false, true, active, T1);
            rx -= 6.0;
        }
    }

    pub fn draw_files(&self, da: &gtk::DrawingArea, cr: &Context, quiet: bool, k: usize) {
        let (w, h) = (da.allocated_width() as f64, da.allocated_height() as f64);
        let Ok(mut s) = self.s.try_borrow_mut() else { return };
        s.hits.clear();
        s.quiet_sel = quiet;
        s.cut = match &s.clip {
            Some((p, true)) => p.iter().cloned().collect(),
            _ => Default::default(),
        };
        s.canvas_focus = da.has_focus();
        let pt = Pt::new(cr);
        match s.mode() {
            Mode::Details => self.draw_details(&mut s, &pt, w, h, k),
            m => self.draw_tiles(&mut s, &pt, w, h, m, k),
        }
    }

    pub fn draw_caption(&self, k: usize, da: &gtk::DrawingArea, cr: &Context) {
        let Ok(s) = self.s.try_borrow() else { return };
        let (w, h) = (da.allocated_width() as f64, da.allocated_height() as f64);
        let act = self.act.get() == k;
        let i = if act { s.tab } else { s.other_tab().unwrap_or(s.tab) };
        let Some(t) = s.tabs.get(i) else { return };
        let pt = Pt::new(cr);
        let (x0, y0, bw, bh) = (8.0, 5.0, w - 16.0, h - 7.0);
        if act {
            rrect(cr, x0, y0, bw, bh, 8.0);
            setc(cr, BAND, BAND_A);
            fill(cr);
            rrect(cr, x0 + 6.0, y0 + bh / 2.0 - 7.0, 3.0, 14.0, 1.5);
            setc(cr, ACC, 0.95);
            fill(cr);
        } else {
            rrect(cr, x0 + 0.5, y0 + 0.5, bw - 1.0, bh - 1.0, 8.0);
            setc(cr, T1, 0.06);
            cr.set_line_width(1.0);
            stroke(cr);
        }
        let a = if act { 1.0 } else { 0.62 };
        let (title, glyph, col) = s.tab_face(i);
        pt.glyph(x0 + 26.0, y0, glyph, col, 15.0).vbox(bh).a(a).go();
        let (tw, _) = pt.text(x0 + 42.0, y0, &title).px(12.5).wt(if act { 600 } else { 500 }).vbox(bh).maxw(bw * 0.4).a(a).go();
        let count = match &t.virt {
            Some(v) if v.busy => String::new(),
            _ if t.view.is_empty() && t.all.is_empty() => String::new(),
            _ => plural(t.view.len(), "item"),
        };
        let right = x0 + bw - CAP_X_W + 4.0;
        let (cw, _) = if count.is_empty() { (0.0, 0.0) } else { pt.text(right, y0, &count).col(T3).px(11.5).right().vbox(bh).a(a).go() };
        let where_ = match &t.virt {
            Some(v) if v.search => format!("in {}", pretty(&v.root)),
            Some(_) => String::new(),
            None => pretty(&t.cwd),
        };
        let px = x0 + 42.0 + tw + 10.0;
        let room = right - cw - 14.0 - px;
        if room > 40.0 && !where_.is_empty() {
            pt.text(px, y0, &where_).col(T3).px(11.5).font(MONO).vbox(bh).maxw(room).a(a).go();
        }
        let (cx, cy) = (x0 + bw - CAP_X_W / 2.0, y0 + bh / 2.0);
        let on = self.cap_hover.get() == Some(k);
        if on {
            cr.arc(cx, cy, 10.0, 0.0, 2.0 * PI);
            setc(cr, T1, 0.10);
            fill(cr);
        }
        pt.glyph(cx, y0, G_CLOSE, T1, 13.0).vbox(bh).a(if on { 0.9 } else { 0.45 }).go();
    }

    fn draw_empty(&self, s: &S, pt: &Pt, x: f64, y: f64, w: f64, h: f64) {
        let t = s.t();
        let v = t.virt.as_ref();
        let mut col = T1;
        let (t1, t2): (String, String) = if s.busy() {
            let v = v.unwrap();
            (if v.search { "Searching…" } else { "Loading…" }.into(), if v.search { format!("looking for “{}” under {}", v.q, pretty(&v.root)) } else { String::new() })
        } else if let Some(e) = &t.err {
            col = RED;
            (e.clone(), pretty(&t.cwd))
        } else if !t.filter.is_empty() {
            ("No matches".into(), format!("nothing here has “{}” in its name — Esc clears the filter", t.filter))
        } else if let Some(v) = v.filter(|v| v.search) {
            ("No results".into(), format!("nothing named like “{}” under {}", v.q, pretty(&v.root)))
        } else if v.is_some() {
            ("No recent files".into(), "files you open will show up here".into())
        } else {
            let hid = t.all.iter().filter(|e| e.hidden).count();
            ("This folder is empty".into(), if hid > 0 && !cfg_get(|c| c.hidden) { format!("{} — Ctrl+H shows them", plural(hid, "hidden item")) } else { String::new() })
        };
        let cy = y + h * 0.36;
        if v.map(|v| v.search).unwrap_or(false) {
            pt.glyph(x + w / 2.0, cy - 30.0, G_SEARCH, T3, 52.0).a(0.55).go();
        } else {
            folder_icon(pt, x + w / 2.0 - 34.0, cy - 34.0, 68.0, None, 0.32);
        }
        pt.text(x + w / 2.0, cy + 46.0, &t1).col(col).px(15.0).wt(600).center().maxw(w - 40.0).go();
        if !t2.is_empty() {
            pt.text(x + w / 2.0, cy + 72.0, &t2).col(T3).px(12.5).center().maxw(w - 40.0).go();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row_bg(&self, s: &S, cr: &Context, i: usize, e: &Entry, x: f64, y: f64, w: f64, h: f64, r: f64) {
        let t = s.t();
        let acc = if s.quiet_sel { T2 } else { ACC };
        let sel = t.sel.contains(&e.path);
        let cursor = t.cursor == i as i64;
        if sel && t.sel.len() > 1 && r <= 6.0 {
            let up = i > 0 && t.sel.contains(&t.view[i - 1].path);
            let dn = i + 1 < t.view.len() && t.sel.contains(&t.view[i + 1].path);
            let (y0, y1) = (if up { y - 1.0 } else { y }, if dn { y + h + 1.0 } else { y + h });
            round_seg(cr, x, y0, w, y1, if up { 0.0 } else { r }, if dn { 0.0 } else { r });
            setc(cr, acc, 0.16);
            fill(cr);
            if cursor && s.kbd {
                rrect(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, r);
                setc(cr, acc, 0.42);
                cr.set_line_width(1.0);
                stroke(cr);
            }
        } else if sel {
            rrect(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, r);
            setc(cr, acc, 0.16);
            fill_p(cr);
            setc(cr, acc, 0.42);
            cr.set_line_width(1.0);
            stroke(cr);
        } else if s.hover == Some(Hit::Row(i)) {
            rrect(cr, x, y, w, h, r);
            setc(cr, T1, 0.06);
            fill(cr);
        }
        if cursor && !sel && s.kbd && s.canvas_focus {
            rrect(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, r);
            setc(cr, ACC, 0.40);
            cr.set_line_width(1.0);
            stroke(cr);
        }
    }

    fn scrollbar(cr: &Context, scroll: f64, x: f64, y: f64, h: f64, content: f64, maxs: f64) {
        if maxs <= 0.0 || content <= 0.0 {
            return;
        }
        let th = (h * h / content).max(32.0);
        let ty = y + (h - th) * (scroll / maxs);
        rrect(cr, x, ty + 2.0, 3.0, th - 4.0, 1.5);
        setc(cr, T1, 0.22);
        fill(cr);
    }

    fn draw_details(&self, s: &mut S, pt: &Pt, w: f64, h: f64, k: usize) {
        let cr = pt.cr;
        let hov = s.hover.clone();
        let virt = s.t().virt.is_some();
        let (p, hh) = (10.0, 38.0);
        let mut xr = w - p - 14.0;
        let mut cols: Vec<(&str, (f64, f64))> = vec![];
        let has_git = s.t().git.branch.is_some() && !virt;
        for (key, width, show) in [("size", 88.0, true), ("type", 170.0, w > 860.0), ("mtime", 162.0, w > 620.0), ("git", 24.0, has_git)] {
            if show {
                cols.push((key, (xr - width, width)));
                xr -= width + 16.0;
            }
        }
        cols.push(("name", (p + 12.0, xr - p - 12.0)));
        let col = |k: &str| cols.iter().find(|(c, _)| *c == k).map(|(_, v)| *v);
        let (sk, srev) = (s.t().sort_key, s.t().sort_rev);
        for (key, sort, lab, right) in [("name", SortKey::Name, "Name", false), ("mtime", SortKey::Mtime, "Date modified", false), ("type", SortKey::Type, "Type", false), ("size", SortKey::Size, "Size", true)] {
            let Some((cx, cw)) = col(key) else { continue };
            let active = sort == sk;
            let on = hov == Some(Hit::Sort(sort));
            if on {
                rrect(cr, cx - 8.0, 5.0, cw + 16.0, hh - 10.0, 6.0);
                setc(cr, T1, 0.06);
                fill(cr);
            }
            let lw = pt.w(lab, 12.5);
            let lx = if key == "name" { cx + 30.0 } else if right { cx + cw - lw } else { cx };
            pt.text(lx, 0.0, lab)
                .col(if active || on { T1 } else { T2 })
                .px(12.5)
                .wt(if active { 500 } else { 400 })
                .vbox(hh)
                .a(if active || on { 1.0 } else { 0.85 })
                .go();
            if active {
                let ax = if right { lx - 11.0 } else { lx + lw + 11.0 };
                pt.glyph(ax, 0.0, if srev { G_CHEV_D } else { G_CHEV_U }, T2, 13.0).vbox(hh).go();
            }
            s.hits.push((Hit::Sort(sort), (cx - 8.0, 0.0, cw + 16.0, hh)));
        }
        hline(cr, p, w - p, hh, 0.07, T1);

        let (ay, rh) = (hh + 4.0, 34.0);
        let ah = h - ay;
        let n = s.t().view.len();
        s.lay = Some(Lay { mode: Mode::Details, x0: p, ay, ah, rh, ch: rh, cols: 1, cw: w - 2.0 * p, gap: 0.0, pad: 0.0, bx: 0.0 });
        s.apply_reveal();
        let maxs = (n as f64 * rh - ah + 10.0).max(0.0);
        let scroll = s.t().scroll.clamp(0.0, maxs);
        s.tm().scroll = scroll;
        let _ = cr.save();
        cr.rectangle(0.0, ay, w, ah);
        cr.clip();
        if s.busy() || s.t().err.is_some() || n == 0 {
            self.draw_empty(s, pt, 0.0, ay, w, ah);
        }
        let first = (scroll / rh) as usize;
        let last = if s.busy() { first } else { n.min(first + (ah / rh) as usize + 2) };
        let marks = if virt { None } else { Some(&s.t().git.marks) };
        let user_today = ();
        let _ = user_today;
        for i in first..last {
            let e = s.t().view[i].clone();
            let ry = ay + i as f64 * rh - scroll;
            self.row_bg(s, cr, i, &e, p, ry + 1.0, w - 2.0 * p, rh - 2.0, 6.0);
            let dim = (if e.hidden || s.cut.contains(&e.path) { 0.5 } else { 1.0 }) * self.source_dim(k, &e.path);
            let (nx, nw) = col("name").unwrap();
            file_icon(pt, &e, nx, ry + (rh - 18.0) / 2.0, 18.0, dim, s.special(&e));
            let mut tx = nx + 30.0;
            if let Some(rel) = e.rel.as_ref().filter(|r| !r.is_empty()) {
                let r = format!("{}/", rel.trim_end_matches('/'));
                let (pw, _) = pt.text(tx, ry, &r).col(T3).px(12.5).vbox(rh).maxw(nw * 0.45).a(dim).go();
                tx += pw + 1.0;
            }
            let (tw, _) = pt.text(tx, ry, &e.name).px(13.0).vbox(rh).a(dim).maxw(nx + nw - tx).go();
            if e.is_link {
                pt.text(tx + tw + 6.0, ry, G_LINK).col(T3).px(12.0).font(NERD).vbox(rh).a(dim).go();
            }
            if let (Some(tag), Some((gx, gw))) = (marks.and_then(|m| m.get(&e.name)), col("git")) {
                pt.text(gx + gw / 2.0, ry, &tag.to_string()).col(git_col(*tag)).px(11.0).font(MONO).wt(700).center().vbox(rh).go();
            }
            if let Some((mx, mw)) = col("mtime") {
                pt.text(mx, ry, &model::fmt_date(e.mtime)).col(T2).px(12.5).vbox(rh).a(dim * 0.95).maxw(mw).go();
            }
            if let Some((tx2, tw2)) = col("type") {
                pt.text(tx2, ry, &model::type_label(&e)).col(T2).px(12.5).vbox(rh).a(dim * 0.95).maxw(tw2).go();
            }
            let (sx, sw) = col("size").unwrap();
            if e.is_dir {
                let c = e.dir_count();
                let lab = if c < 0 { String::new() } else { plural(c as usize, "item") };
                pt.text(sx + sw, ry, &lab).col(T3).px(12.0).right().vbox(rh).a(dim).go();
            } else {
                pt.text(sx + sw, ry, &hsize(e.size)).col(T2).px(12.5).right().vbox(rh).a(dim * 0.95).go();
            }
        }
        self.draw_fx(cr, FxArea::Canvas(k));
        let _ = cr.restore();
        Win::scrollbar(cr, scroll, w - 6.0, ay, ah, n as f64 * rh, maxs);
    }

    fn draw_tiles(&self, s: &mut S, pt: &Pt, w: f64, h: f64, mode: Mode, k: usize) {
        let p = 18.0;
        let n = s.t().view.len();
        let (cols, cw, gap, bx, ch) = if mode == Mode::Icons {
            let (target, gap) = (146.0, 8.0);
            let cols = (((w - 2.0 * p + gap) / (target + gap)) as usize).max(1);
            let cw = (w - 2.0 * p - gap * (cols as f64 - 1.0)) / cols as f64;
            (cols, cw, gap, 104.0, 104.0 + 50.0)
        } else {
            let (target, gap) = (292.0, 22.0);
            let cols = (((w - 2.0 * p + gap) / (target + gap)) as usize).max(1);
            let cw = (w - 2.0 * p - gap * (cols as f64 - 1.0)) / cols as f64;
            let bx = (cw * 9.0 / 16.0).round();
            (cols, cw, gap, bx, bx + 54.0)
        };
        let (pad, rh) = (16.0, ch + gap);
        s.lay = Some(Lay { mode, x0: p, ay: 0.0, ah: h, rh, ch, cols, cw, gap, pad, bx });
        s.apply_reveal();
        let rows = n.div_ceil(cols);
        let maxs = (pad + rows as f64 * rh - gap + pad - h).max(0.0);
        let scroll = s.t().scroll.clamp(0.0, maxs);
        s.tm().scroll = scroll;
        if s.busy() || s.t().err.is_some() || n == 0 {
            self.draw_empty(s, pt, 0.0, 0.0, w, h);
        }
        let first = ((scroll - pad).max(0.0) / rh) as usize;
        let last = if s.busy() { first } else { rows.min(first + (h / rh) as usize + 2) };
        for r in first..last {
            for c in 0..cols {
                let i = r * cols + c;
                if i >= n {
                    break;
                }
                let e = s.t().view[i].clone();
                let (x, y) = (p + c as f64 * (cw + gap), pad + r as f64 * rh - scroll);
                if mode == Mode::Icons {
                    self.icon_tile(s, pt, i, &e, x, y, cw, ch, bx, k);
                } else {
                    self.media_tile(s, pt, i, &e, x, y, cw, ch, bx, k);
                }
            }
        }
        self.draw_fx(pt.cr, FxArea::Canvas(k));
        Win::scrollbar(pt.cr, scroll, w - 6.0, 0.0, h, pad * 2.0 + rows as f64 * rh - gap, maxs);
    }

    fn pic_for(e: &Entry) -> Option<Rc<Pic>> {
        if e.is_dir || !matches!(e.kind, Kind::Img | Kind::Video | Kind::Pdf | Kind::Office | Kind::Font) {
            return None;
        }
        if e.kind == Kind::Img && e.size > 150 << 20 {
            return None;
        }
        let mime = if matches!(e.kind, Kind::Img | Kind::Video) || media::thumb_known(&e.path, e.mtime) { None } else { Some(model::mime_of(&e.path, false)) };
        media::thumb(&e.path, e.mtime, e.kind, mime.as_deref())
    }

    #[allow(clippy::too_many_arguments)]
    fn icon_tile(&self, s: &S, pt: &Pt, i: usize, e: &Entry, x: f64, y: f64, cw: f64, _ch: f64, bx: f64, k: usize) {
        let cr = pt.cr;
        self.row_bg(s, cr, i, e, x, y, cw, _ch, 8.0);
        let dim = (if e.hidden || s.cut.contains(&e.path) { 0.5 } else { 1.0 }) * self.source_dim(k, &e.path);
        let (px, py, pw, ph) = (x + 10.0, y + 10.0, cw - 20.0, bx - 6.0);
        let pic = Win::pic_for(e);
        match &pic {
            Some(pic) if matches!(e.kind, Kind::Img | Kind::Video) => {
                draw_pic(cr, &pic.surf, pic.w, pic.h, px, py, pw, ph, 6.0, true, dim);
                if e.kind == Kind::Video {
                    play_disc(pt, px + pw / 2.0, py + ph / 2.0, 15.0, dim);
                }
            }
            Some(pic) => {
                let (dx, dy, dw, dh) = draw_pic(cr, &pic.surf, pic.w, pic.h, px, py, pw, ph, 3.0, false, dim);
                rrect(cr, dx + 0.5, dy + 0.5, dw - 1.0, dh - 1.0, 3.0);
                setc(cr, T1, 0.14);
                cr.set_line_width(1.0);
                stroke(cr);
            }
            None => {
                let sz = ph.min(if e.is_dir { 86.0 } else { 74.0 });
                file_icon(pt, e, px + (pw - sz) / 2.0, py + (ph - sz) / 2.0, sz, dim, s.special(e));
            }
        }
        pt.text(x + cw / 2.0, y + bx + 8.0, &e.name).px(12.5).center().maxw(cw - 14.0).lines(2).a(dim).go();
    }

    #[allow(clippy::too_many_arguments)]
    fn media_tile(&self, s: &S, pt: &Pt, i: usize, e: &Entry, x: f64, y: f64, cw: f64, _ch: f64, bx: f64, k: usize) {
        let cr = pt.cr;
        let t = s.t();
        let sel = t.sel.contains(&e.path);
        let hv = s.hover == Some(Hit::Row(i));
        let dim = (if e.hidden || s.cut.contains(&e.path) { 0.5 } else { 1.0 }) * self.source_dim(k, &e.path);
        let r = 10.0;
        rrect(cr, x, y, cw, bx, r);
        setc(cr, CRUST, 0.50);
        fill(cr);
        let mut m = media::Meta::default();
        if e.kind == Kind::Video {
            let pic = media::thumb(&e.path, e.mtime, Kind::Video, None);
            m = media::meta(&e.path, e.mtime, e.size).unwrap_or_default();
            let mut scrub: Option<(Option<Rc<Pic>>, usize, usize)> = None;
            if hv {
                if let Some(fr) = media::frames(&e.path, e.mtime, m.duration) {
                    let k = (((s.mouse.0 - x) / cw * fr.len() as f64) as i64).clamp(0, fr.len() as i64 - 1) as usize;
                    scrub = Some((fr[k].clone().or_else(|| pic.clone()), k, fr.len()));
                }
            }
            let show = match &scrub {
                Some((p, _, _)) => p.clone(),
                None => pic.clone(),
            };
            match &show {
                Some(sh) => {
                    draw_blur(cr, sh, x, y, cw, bx, r, 0.55 * dim);
                    rrect(cr, x, y, cw, bx, r);
                    setc(cr, CRUST, 0.30);
                    fill(cr);
                    draw_pic(cr, &sh.surf, sh.w, sh.h, x, y, cw, bx, r, false, dim);
                }
                None => page_icon(pt, x + cw / 2.0 - bx * 0.22, y + bx * 0.28, bx * 0.44, icon_col(e), Some(G_PLAY), None, 0.5 * dim),
            }
            if let Some(d) = m.duration.filter(|d| *d > 0.0) {
                badge(pt, x + cw - 8.0, y + bx - 8.0, &media::clock(Some(d)), "br", 11.0, 0.78);
            }
            let q = media::quality(m.width, m.height);
            if !q.is_empty() {
                let tall = m.height.unwrap_or(0) > m.width.unwrap_or(0);
                badge(pt, x + 8.0, y + 8.0, &format!("{q}{}", if tall { " ↕" } else { "" }), "tl", 10.0, 0.62);
            }
            if let Some((_, k, nfr)) = scrub {
                rrect(cr, x + 10.0, y + bx - 4.0, cw - 20.0, 2.5, 1.25);
                setc(cr, WHITE, 0.25);
                fill(cr);
                rrect(cr, x + 10.0, y + bx - 4.0, (cw - 20.0) * (k + 1) as f64 / nfr as f64, 2.5, 1.25);
                setc(cr, ACC, 1.0);
                fill(cr);
            } else if hv {
                play_disc(pt, x + cw / 2.0, y + bx / 2.0, 24.0, 1.0);
            }
        } else if e.is_dir {
            let sz = bx * 0.56;
            folder_icon(pt, x + (cw - sz) / 2.0, y + (bx - sz) / 2.0, sz, s.special(e), dim);
            crate::iconic::folder_badge(pt, &e.name, x + (cw - sz) / 2.0, y + (bx - sz) / 2.0, sz, dim);
        } else {
            match Win::pic_for(e) {
                Some(pic) if e.kind == Kind::Img => {
                    draw_pic(cr, &pic.surf, pic.w, pic.h, x, y, cw, bx, r, true, dim);
                }
                Some(pic) => {
                    draw_blur(cr, &pic, x, y, cw, bx, r, 0.35 * dim);
                    draw_pic(cr, &pic.surf, pic.w, pic.h, x + 12.0, y + 12.0, cw - 24.0, bx - 24.0, 3.0, false, dim);
                }
                None => {
                    let sz = bx * 0.48;
                    file_icon(pt, e, x + (cw - sz) / 2.0, y + (bx - sz) / 2.0, sz, dim, None);
                }
            }
        }
        if sel {
            rrect(cr, x - 3.0, y - 3.0, cw + 6.0, bx + 6.0, r + 3.0);
            setc(cr, if s.quiet_sel { T2 } else { ACC }, 0.95);
            cr.set_line_width(2.0);
            stroke(cr);
        } else if hv {
            rrect(cr, x + 0.5, y + 0.5, cw - 1.0, bx - 1.0, r);
            setc(cr, T1, 0.22);
            cr.set_line_width(1.0);
            stroke(cr);
        }
        if t.cursor == i as i64 && !sel && s.kbd && s.canvas_focus {
            rrect(cr, x - 2.5, y - 2.5, cw + 5.0, bx + 5.0, r + 2.0);
            setc(cr, ACC, 0.45);
            cr.set_line_width(1.0);
            stroke(cr);
        }
        let ty = y + bx + 9.0;
        pt.text(x + 2.0, ty, &e.name).col(if sel && !s.quiet_sel { ACC } else { T1 }).px(13.0).wt(if sel { 500 } else { 400 }).maxw(cw - 4.0).a(dim).go();
        let parts: Vec<String> = if e.kind == Kind::Video {
            vec![
                match (m.width, m.height) {
                    (Some(w), Some(h)) if w > 0 => format!("{w} × {h}"),
                    _ => String::new(),
                },
                m.fps.filter(|f| *f > 0.0).map(|f| format!("{f:.0} fps")).unwrap_or_default(),
                hsize(e.size),
                model::fmt_date(e.mtime),
            ]
        } else if e.is_dir {
            let c = e.dir_count();
            vec![if c < 0 { String::new() } else { plural(c as usize, "item") }, model::fmt_date(e.mtime)]
        } else {
            vec![model::type_label(e), hsize(e.size), model::fmt_date(e.mtime)]
        };
        let line = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("  ·  ");
        pt.text(x + 2.0, ty + 21.0, &line).col(T3).px(11.5).maxw(cw - 4.0).a(dim).go();
    }

    fn render_status(&self, s: &mut S, pt: &Pt, w: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        hline(cr, 0.0, w, 0.0, 0.07, T1);
        let mut x = 16.0;
        let seg = |x: &mut f64, s: &str, col: Col, fam: &'static str, px: f64| {
            let (tw, _) = pt.text(*x, 0.0, s).col(col).px(px).font(fam).vbox(h).a(0.95).maxw(w * 0.4).go();
            *x += tw;
        };
        let divider = |x: &mut f64| {
            setc(cr, T1, 0.12);
            cr.rectangle(*x + 11.0, (h - 14.0) / 2.0, 1.0, 14.0);
            fill(cr);
            *x += 23.0;
        };
        let t = s.t();
        let v = t.virt.clone();
        let n = t.view.len();
        if s.busy() {
            seg(&mut x, if v.as_ref().map(|v| v.search).unwrap_or(false) { "Searching…" } else { "Loading…" }, T2, UI, 12.0);
        } else {
            let word = if v.as_ref().map(|v| v.search).unwrap_or(false) { "result" } else { "item" };
            let of = if t.filter.is_empty() { String::new() } else { format!(" of {}", t.all.len()) };
            seg(&mut x, &(plural(n, word) + &of), T2, UI, 12.0);
        }
        let sel = s.selection();
        if !sel.is_empty() {
            divider(&mut x);
            let size: u64 = sel.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            let a = if sel.len() == 1 { "1 item selected".to_string() } else { format!("{} items selected", sel.len()) };
            let b = if size > 0 { format!("    {}", hsize(size)) } else { String::new() };
            seg(&mut x, &(a + &b), T2, UI, 12.0);
        }
        if !t.filter.is_empty() {
            divider(&mut x);
            seg(&mut x, &format!("{G_FILTER} "), ACC, NERD, 13.0);
            seg(&mut x, &format!("“{}”   Esc clears", t.filter), ACC, UI, 12.0);
        }
        if let Some((paths, cut)) = &s.clip {
            divider(&mut x);
            seg(&mut x, &format!("{} {}", plural(paths.len(), "item"), if *cut { "cut" } else { "copied" }), T3, UI, 12.0);
        }
        let mut rx = w - 10.0;
        let cur = s.mode();
        let avail = crate::update::available();
        let ux = rx - 24.0;
        let on = *hover == Some(Hit::Update);
        if avail || on {
            rrect(cr, ux, (h - 24.0) / 2.0, 24.0, 24.0, 6.0);
            setc(cr, if avail { ACC } else { T1 }, if avail { 0.14 } else { 0.07 });
            fill(cr);
        }
        pt.glyph(ux + 12.0, 0.0, G_REFRESH, if avail { ACC } else if on { T1 } else { T3 }, 14.0)
            .vbox(h)
            .a(if avail { 1.0 } else if on { 0.85 } else { 0.58 })
            .go();
        if avail {
            cr.arc(ux + 19.5, 8.0, 3.2, 0.0, 2.0 * PI);
            setc(cr, BASE, 1.0);
            fill(cr);
            cr.arc(ux + 19.5, 8.0, 2.1, 0.0, 2.0 * PI);
            setc(cr, ACC, 1.0);
            fill(cr);
        }
        hits.push((Hit::Update, (ux, 2.0, 24.0, h - 4.0)));
        rx = ux - 2.0;
        for mo in Mode::ALL.iter().rev() {
            rx -= 30.0;
            let (act, on) = (cur == *mo, *hover == Some(Hit::Mode(*mo)));
            if act || on {
                rrect(cr, rx, (h - 24.0) / 2.0, 28.0, 24.0, 6.0);
                setc(cr, if act { ACC } else { T1 }, if act { 0.16 } else { 0.07 });
                fill(cr);
            }
            pt.glyph(rx + 14.0, 0.0, mo.glyph(), if act { ACC } else { T1 }, 15.0).vbox(h).a(if act || on { 1.0 } else { 0.6 }).go();
            hits.push((Hit::Mode(*mo), (rx, 2.0, 28.0, h - 4.0)));
        }
        rx -= 14.0;
        let g = &s.t().git;
        if let (Some(branch), None) = (&g.branch, &v) {
            let k = g.changed + g.new;
            let info = branch.clone() + &if k > 0 { format!("   {k} changed") } else { String::new() };
            let tw = pt.w(&info, 12.0);
            rx -= tw;
            pt.text(rx, 0.0, &info).col(T3).px(12.0).vbox(h).go();
            rx -= 20.0;
            pt.glyph(rx + 8.0, 0.0, G_BRANCH, IC_PEACH, 14.0).vbox(h).go();
            rx -= 16.0;
        }
        if self.term.panel.is_visible() {
            let lk = cfg_get(|c| c.link);
            let lab = if lk { "following terminal" } else { "not following terminal" };
            let tw = pt.w(lab, 12.0);
            let on = *hover == Some(Hit::Link);
            rx -= tw;
            pt.text(rx, 0.0, lab).col(if lk { ACC } else { T3 }).px(12.0).vbox(h).a(if on { 0.75 } else { 1.0 }).go();
            pt.glyph(rx - 11.0, 0.0, G_SWAP, if lk { ACC } else { T3 }, 14.0).vbox(h).go();
            hits.push((Hit::Link, (rx - 22.0, 2.0, tw + 24.0, h - 4.0)));
            rx -= 36.0;
        }
        let mx = x + 34.0;
        let jobs = fo::jobs_for(self.id);
        let msg = s.toast.as_ref().filter(|t| t.2.elapsed().as_secs_f64() < 2.6).cloned();
        if !jobs.is_empty() && rx - mx > 160.0 {
            self.draw_job(pt, &jobs, mx, 0.0, (rx - 24.0 - mx).min(620.0), h, hits, hover);
        } else if let Some((m, col, _)) = msg.filter(|_| rx - mx > 60.0) {
            pt.text(mx, 0.0, "●").col(col).px(8.0).vbox(h).go();
            pt.text(mx + 14.0, 0.0, &m).col(col).px(12.0).vbox(h).maxw(rx - 24.0 - mx - 14.0).go();
        }
        let _ = Instant::now();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_job(&self, pt: &Pt, jobs: &[std::sync::Arc<fo::Job>], x: f64, y: f64, w: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) {
        let cr = pt.cr;
        let j = &jobs[0];
        let title = j.title() + &if jobs.len() > 1 { format!("  +{}", jobs.len() - 1) } else { String::new() };
        let (tw, _) = pt.text(x, y, &title).px(12.0).wt(500).vbox(h).maxw(w * 0.38).go();
        let cw = pt.width("Cancel", 12.0, UI, 500) + 16.0;
        let iw = 120.0;
        let bx = x + tw.min(w * 0.38) + 14.0;
        let bw = (x + w - bx - iw - cw - 18.0).max(40.0);
        let (ratio, known) = j.progress();
        bar(cr, bx, y + h / 2.0 - 1.5, bw, ratio, ACC, 3.0);
        let sp = j.speed();
        let info = if known {
            format!("{}%", (ratio * 100.0).round()) + &if sp > 0.0 { format!(" · {}/s", hsize(sp as u64)) } else { String::new() }
        } else {
            "working…".into()
        };
        pt.text(bx + bw + 12.0, y, &info).col(T2).px(12.0).vbox(h).go();
        let hot = *hover == Some(Hit::Job(j.id));
        if hot {
            rrect(cr, x + w - cw, y + 4.0, cw, h - 8.0, 6.0);
            setc(cr, RED, 0.16);
            fill(cr);
        }
        pt.text(x + w - cw / 2.0, y, "Cancel").col(if hot { RED } else { T2 }).px(12.0).wt(500).center().vbox(h).go();
        hits.push((Hit::Job(j.id), (x + w - cw, y + 2.0, cw, h - 4.0)));
    }

    #[allow(clippy::too_many_arguments)]
    fn render_side(&self, s: &S, pt: &Pt, w: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>, scroll: f64) -> f64 {
        let cr = pt.cr;
        setc(cr, T1, 0.07);
        cr.rectangle(w - 1.0, 0.0, 1.0, h);
        fill(cr);
        let mut y = 10.0 - scroll;
        let here = if s.t().virt.is_some() { None } else { Some(s.t().cwd.clone()) };
        let is_here = |p: &Path| here.as_deref() == Some(p);
        let (ix, lx, ind) = (36.0, 58.0, 20.0);
        let bg = |y: f64, rh: f64, active: bool, on: bool| {
            if active || on {
                rrect(cr, 8.0, y, w - 17.0, rh, 6.0);
                setc(cr, if active { ACC } else { T1 }, if active { 0.15 } else { 0.06 });
                fill(cr);
            }
            if active {
                rrect(cr, 8.0, y + rh / 2.0 - 8.0, 3.0, 16.0, 1.5);
                setc(cr, ACC, 1.0);
                fill(cr);
            }
        };
        struct Row<'a> {
            hit: Hit,
            label: &'a str,
            glyph: &'static str,
            col: Col,
            active: bool,
            depth: f64,
            right: Option<String>,
            rcol: Col,
            pin: bool,
            icon: Option<&'a gtk::cairo::Surface>,
        }
        let row = |y: &mut f64, hits: &mut Vec<(Hit, Rect)>, r: Row| {
            let rh = 32.0;
            let on = hover.as_ref() == Some(&r.hit);
            bg(*y, rh, r.active, on);
            let dx = r.depth * ind;
            match r.icon {
                Some(sf) => {
                    let _ = cr.set_source_surface(sf, ix + dx - 8.0, *y + (rh - 16.0) / 2.0);
                    let _ = cr.paint();
                }
                None => {
                    pt.glyph(ix + dx, *y, r.glyph, r.col, 16.0).vbox(rh).go();
                }
            }
            let mut rw = 0.0;
            if let Some(rt) = &r.right {
                rw = pt.text(w - 20.0, *y, rt).col(r.rcol).px(11.5).wt(500).right().vbox(rh).go().0 + 8.0;
            } else if r.pin {
                pt.glyph(w - 24.0, *y, G_PIN, T2, 12.0).vbox(rh).a(if on { 0.6 } else { 0.28 }).go();
                rw = 20.0;
            }
            pt.text(lx + dx, *y, r.label)
                .px(13.0)
                .wt(if r.active { 500 } else { 400 })
                .vbox(rh)
                .maxw(w - lx - dx - 18.0 - rw)
                .a(if r.active || on { 1.0 } else { 0.86 })
                .go();
            hits.push((r.hit, (8.0, *y, w - 17.0, rh)));
            *y += rh + 2.0;
        };
        let sep = |y: &mut f64| {
            *y += 6.0;
            hline(cr, 18.0, w - 18.0, *y, 0.08, T1);
            *y += 8.0;
        };
        let section = |y: &mut f64, hits: &mut Vec<(Hit, Rect)>, key: &'static str, label: &str, glyph: &str, col: Col| -> bool {
            let open = !cfg_get(|c| c.collapsed.iter().any(|k| k == key));
            let rh = 32.0;
            let on = *hover == Some(Hit::Section(key));
            bg(*y, rh, false, on);
            pt.glyph(18.0, *y, if open { G_CHEV_D } else { G_CHEV_R }, T2, 13.0).vbox(rh).a(0.7).go();
            pt.glyph(ix, *y, glyph, col, 16.0).vbox(rh).go();
            pt.text(lx, *y, label).px(13.0).vbox(rh).a(if on { 1.0 } else { 0.86 }).go();
            hits.push((Hit::Section(key), (8.0, *y, w - 17.0, rh)));
            *y += rh + 2.0;
            open
        };
        let plain = |hit: Hit, label: &'static str, glyph: &'static str, col: Col, active: bool| Row { hit, label, glyph, col, active, depth: 0.0, right: None, rcol: T3, pin: false, icon: None };
        let home = model::home();
        let rec = s.t().virt.as_ref().map(|v| !v.search).unwrap_or(false);
        row(&mut y, hits, plain(Hit::Place(home.clone()), "Home", G_HOME, place_col("Home"), is_here(&home)));
        let mut r = plain(Hit::Recent, "Recent", G_RECENT, place_col("Recent"), rec);
        if s.badges.recent > 0 && !rec {
            r.right = Some(format!("{} today", s.badges.recent));
        }
        row(&mut y, hits, r);
        sep(&mut y);
        for (label, path, glyph) in &s.places {
            if *path == home || label == "Trash" {
                continue;
            }
            let (right, rcol) = if label == "Downloads" && s.badges.downloads > 0 { (Some(format!("{} new", s.badges.downloads)), IC_GREEN) } else { (None, T3) };
            row(&mut y, hits, Row { hit: Hit::Place(path.clone()), label, glyph, col: place_col(label), active: is_here(path), depth: 0.0, right, rcol, pin: false, icon: None });
        }
        for (label, path) in &s.bookmarks {
            let (glyph, col) = match label.to_ascii_lowercase().as_str() {
                "desktop" => (G_DESKTOP, place_col("Desktop")),
                "documents" | "document" | "docs" => (G_DOCS, place_col("Documents")),
                "downloads" | "download" => (G_DOWNLOAD, place_col("Downloads")),
                "music" => (G_MUSIC, place_col("Music")),
                "pictures" | "picture" | "photos" => (G_PICS, place_col("Pictures")),
                "videos" | "video" | "movies" => (G_VIDS, place_col("Videos")),
                "projects" | "project" | "code" | "dev" => (G_CODE, IC_MAUVE),
                _ => (G_FOLDER, FOLDER_BOT),
            };
            row(&mut y, hits, Row { hit: Hit::Bookmark(path.clone()), label, glyph, col, active: is_here(path), depth: 0.0, right: None, rcol: T3, pin: true, icon: None });
        }
        sep(&mut y);
        if section(&mut y, hits, "pc", "This PC", G_PC, place_col("This PC")) {
            for d in &s.devices {
                let rh = 48.0;
                let active = is_here(&d.path);
                let on = matches!(hover, Some(Hit::Device(p)) | Some(Hit::Eject(p)) if *p == d.path);
                bg(y, rh, active, on);
                let dx = ind;
                pt.glyph(ix + dx, y + 5.0, if d.removable { G_USB } else { G_DISK }, T2, 16.0).vbox(24.0).go();
                let mut rw = 0.0;
                if d.removable && d.mounted {
                    let eon = *hover == Some(Hit::Eject(d.path.clone()));
                    if eon {
                        cr.arc(w - 28.0, y + 17.0, 11.0, 0.0, 2.0 * PI);
                        setc(cr, T1, 0.10);
                        fill(cr);
                    }
                    pt.glyph(w - 28.0, y + 5.0, G_EJECT, T1, 14.0).vbox(24.0).a(if eon { 0.9 } else { 0.5 }).go();
                    hits.push((Hit::Eject(d.path.clone()), (w - 40.0, y + 5.0, 24.0, 24.0)));
                    rw = 28.0;
                }
                let note = if !d.mounted {
                    "unmounted".to_string()
                } else if !d.removable {
                    format!("{} free", hsize(d.free))
                } else {
                    String::new()
                };
                let fw = if note.is_empty() { 0.0 } else { pt.w(&note, 11.0) };
                pt.text(lx + dx, y + 5.0, &d.label)
                    .px(13.0)
                    .wt(if active { 500 } else { 400 })
                    .vbox(24.0)
                    .maxw(w - lx - dx - 26.0 - rw - fw)
                    .a(if active || on { 1.0 } else { 0.86 })
                    .go();
                if !note.is_empty() {
                    pt.text(w - 20.0, y + 5.0, &note).col(T3).px(11.0).right().vbox(24.0).go();
                }
                if d.mounted {
                    let col = if d.pct > 0.9 { RED } else if d.pct > 0.75 { AMBER } else { IC_BLUE };
                    bar(cr, lx + dx, y + 33.0, w - lx - dx - 20.0, d.pct, col, 4.0);
                }
                hits.push((Hit::Device(d.path.clone()), (8.0, y, w - 17.0, rh)));
                y += rh + 2.0;
            }
        }
        if (!s.network.is_empty() || !s.cloud.is_empty()) && section(&mut y, hits, "net", "Network", G_NET, place_col("Network")) {
            for nm in &s.network {
                row(&mut y, hits, Row { hit: Hit::Net(nm.path.clone()), label: &nm.name, glyph: G_WEB, col: IC_SKY, active: is_here(&nm.path), depth: 1.0, right: None, rcol: T3, pin: false, icon: None });
            }
            for c in &s.cloud {
                let icon = s.icons.get(&c.name).and_then(|i| i.as_ref());
                let right = Win::cloud_running(s, c).map(|_| "open".to_string());
                row(&mut y, hits, Row { hit: Hit::Cloud(c.name.clone()), label: &c.name, glyph: G_CLOUD, col: IC_SKY, active: false, depth: 1.0, right, rcol: IC_GREEN, pin: false, icon });
            }
        }
        sep(&mut y);
        if let Some((_, trash, _)) = s.places.iter().find(|(l, _, _)| l == "Trash") {
            let nt = s.badges.trash;
            row(&mut y, hits, Row { hit: Hit::Place(trash.clone()), label: "Trash", glyph: G_TRASH, col: place_col("Trash"), active: is_here(trash), depth: 0.0, right: (nt > 0).then(|| nt.to_string()), rcol: T3, pin: false, icon: None });
        }
        self.draw_fx(cr, FxArea::Side);
        y + scroll + 12.0
    }

    fn draw_fx(&self, cr: &Context, area: FxArea) {
        let fx = self.fx.borrow();
        let reduced = crate::theme::reduced_motion();
        if let Some(h) = fx.hover.as_ref().filter(|h| h.area == area) {
            if !matches!(h.hit, Hit::Blank) {
                let t = h.since.elapsed().as_secs_f64();
                let enter = if reduced { 1.0 } else { (t / FX_HOVER_DUR).min(1.0) };
                let e = crate::theme::ease_out(enter);
                let (x, y, w, hh) = h.rect;
                let rad = (hh.min(40.0) * 0.19).clamp(6.0, 9.0);
                let dy = if reduced { 0.0 } else { (1.0 - e) * 3.0 };
                let inset = if reduced { 0.0 } else { (1.0 - e) * 1.0 };
                let (hx, hy, hw, hh2) = (x + inset, y + dy + inset, w - 2.0 * inset, hh - 2.0 * inset);
                rrect(cr, hx, hy, hw, hh2, rad);
                setc(cr, h.col, 0.16 * e);
                fill(cr);
                rrect(cr, hx + 0.5, hy + 0.5, (hw - 1.0).max(0.0), (hh2 - 1.0).max(0.0), (rad - 0.5).max(0.0));
                let lw = if matches!(area, FxArea::Canvas(_)) && hh > 60.0 { 1.5 } else { 1.0 };
                setc(cr, h.col, 0.46 * e);
                cr.set_line_width(lw);
                stroke(cr);
                if area == FxArea::Header {
                    if let Hit::Tab(i) = h.hit {
                        if let Some(d) = fx.dwell.as_ref().filter(|d| d.tab == i) {
                            let prog = if reduced { 1.0 } else { (d.start.elapsed().as_secs_f64() / TAB_DWELL_DUR).min(1.0) };
                            let plw = ((w - 18.0) * prog).max(0.0);
                            if plw > 0.5 {
                                rrect(cr, x + 9.0, y + hh - 6.0, plw, 2.0, 1.0);
                                setc(cr, h.col, if reduced { 0.32 } else { 0.85 * e });
                                fill(cr);
                            }
                        }
                    }
                }
            }
        }
        if let Some(p) = fx.pulse.as_ref().filter(|p| p.area == area) {
            let t = p.since.elapsed().as_secs_f64();
            if t < FX_DROP_DUR {
                let k = (t / FX_DROP_DUR).min(1.0);
                let e = crate::theme::ease_out(k);
                let fade = 1.0 - e;
                let (x, y, w, hh) = p.rect;
                let rad = (hh.min(40.0) * 0.19).clamp(6.0, 9.0);
                let grow = if reduced { 0.0 } else { 2.0 * fade };
                let (rx, ry) = (x - grow, y - grow);
                let (rw, rh) = (w + 2.0 * grow, hh + 2.0 * grow);
                rrect(cr, rx, ry, rw, rh, rad + grow * 0.5);
                setc(cr, p.col, 0.22 * fade);
                fill(cr);
                rrect(cr, rx + 0.5, ry + 0.5, (rw - 1.0).max(0.0), (rh - 1.0).max(0.0), rad);
                let lw = if matches!(area, FxArea::Canvas(_)) && hh > 60.0 { 1.5 } else { 1.0 };
                setc(cr, p.col, 0.55 * fade);
                cr.set_line_width(lw);
                stroke(cr);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_preview(&self, s: &mut S, pt: &Pt, w: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>, scroll: f64, mx: f64, content_h: f64) -> f64 {
        let cr = pt.cr;
        setc(cr, T1, 0.07);
        cr.rectangle(0.0, 0.0, 1.0, h);
        fill(cr);
        let p = 18.0;
        let cw = w - 2.0 * p;
        let y = 20.0 - scroll;
        s.pv_codebox = None;
        let y = match s.pv.as_ref().map(|pv| matches!(pv.kind, PvKind::Multi(_))) {
            None => self.pv_folder(s, pt, p, y, cw, hits, hover),
            Some(true) => self.pv_multi(s, pt, p, y, cw, hits, hover),
            Some(false) => self.pv_item(s, pt, p, y, cw, h, hits, hover, mx),
        };
        if content_h > 0.0 && y + scroll > h {
            let content = y + scroll + 18.0;
            let maxs = (content - h).max(1.0);
            let th = (h * h / content).max(32.0);
            let ty = (h - th) * (scroll / maxs).clamp(0.0, 1.0);
            rrect(cr, w - 6.0, ty + 2.0, 3.0, th - 4.0, 1.5);
            setc(cr, T1, 0.18);
            fill(cr);
        }
        y + scroll + 18.0
    }

    fn pv_name(pt: &Pt, x: f64, mut y: f64, cw: f64, name: &str, sub: Option<&str>) -> f64 {
        let (_, th) = pt.text(x, y, name).px(15.0).wt(600).maxw(cw).lines(3).go();
        y += th + 4.0;
        if let Some(sb) = sub {
            let (_, sh) = pt.text(x, y, sb).col(T3).px(12.0).maxw(cw).lines(2).go();
            y += sh;
        }
        y
    }

    fn pv_rows(pt: &Pt, x: f64, mut y: f64, cw: f64, rows: &[(&str, Option<String>)]) -> f64 {
        let lw = 90.0;
        for (k, v) in rows {
            let Some(v) = v.as_ref().filter(|v| !v.is_empty()) else { continue };
            pt.text(x, y, k).col(T3).px(12.0).maxw(lw - 8.0).go();
            let (_, th) = pt.text(x + lw, y, v).px(12.0).maxw(cw - lw).lines(3).go();
            y += th.max(17.0) + 9.0;
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn pv_button(pt: &Pt, x: f64, y: f64, label: &str, glyph: &str, hit: Hit, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) -> f64 {
        let cr = pt.cr;
        let tw = pt.w(label, 12.5);
        let (bw, bh) = (12.0 + 16.0 + 9.0 + tw + 14.0, 32.0);
        let on = hover.as_ref() == Some(&hit);
        rrect(cr, x + 0.5, y + 0.5, bw - 1.0, bh - 1.0, 7.0);
        setc(cr, T1, if on { 0.09 } else { 0.045 });
        fill_p(cr);
        setc(cr, T1, if on { 0.17 } else { 0.10 });
        cr.set_line_width(1.0);
        stroke(cr);
        pt.glyph(x + 12.0 + 8.0, y, glyph, T2, 15.0).vbox(bh).go();
        pt.text(x + 12.0 + 16.0 + 9.0, y, label).px(12.5).vbox(bh).go();
        hits.push((hit, (x, y, bw, bh)));
        bw
    }

    fn pv_heading(pt: &Pt, x: f64, y: f64, s: &str) -> f64 {
        pt.text(x, y, s).px(13.0).wt(600).go();
        y + 27.0
    }

    #[allow(clippy::too_many_arguments)]
    fn pv_folder(&self, s: &S, pt: &Pt, x: f64, mut y: f64, cw: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) -> f64 {
        let cr = pt.cr;
        let (label, glyph, col) = s.tab_face(s.tab);
        let t = s.t();
        let sz = 96.0;
        if t.virt.is_some() {
            pt.glyph(x + cw / 2.0, y, glyph, col, 64.0).vbox(sz).go();
        } else {
            folder_icon(pt, x + (cw - sz) / 2.0, y, sz, s.special.get(&t.cwd).copied(), 1.0);
            if let Some(n) = t.cwd.file_name().and_then(|n| n.to_str()) {
                crate::iconic::folder_badge(pt, n, x + (cw - sz) / 2.0, y, sz, 1.0);
            }
        }
        y += sz + 18.0;
        y = Win::pv_name(pt, x, y, cw, &label, Some(&plural(t.view.len(), "item")));
        y += 14.0;
        rrect(cr, x + 0.5, y + 0.5, cw - 1.0, 50.0, 8.0);
        setc(cr, T1, 0.04);
        fill_p(cr);
        setc(cr, T1, 0.08);
        cr.set_line_width(1.0);
        stroke(cr);
        pt.glyph(x + 20.0, y, G_INFO, T2, 15.0).vbox(51.0).go();
        pt.text(x + 36.0, y, "Select a file to see its details.").col(T2).px(12.0).vbox(51.0).maxw(cw - 46.0).lines(2).go();
        y += 50.0 + 22.0;
        if t.virt.is_some() {
            return y;
        }
        let nd = t.view.iter().filter(|e| e.is_dir).count();
        y = Win::pv_heading(pt, x, y, "Details");
        let mtime = std::fs::metadata(&t.cwd).ok().map(|m| std::os::unix::fs::MetadataExt::mtime(&m));
        let g = &t.git;
        let rows = [
            ("Location", Some(if t.cwd == Path::new("/") { "/".into() } else { pretty(&parent(&t.cwd)) })),
            ("Contains", Some(format!("{}, {}", plural(nd, "folder"), plural(t.view.len() - nd, "file")))),
            ("Free space", t.disk.as_ref().map(|d| format!("{} of {}", hsize(d.free), hsize(d.total)))),
            ("Git", g.branch.as_ref().map(|b| format!("{b}{}", if g.changed + g.new > 0 { format!(" · {} changed", g.changed + g.new) } else { " · clean".into() }))),
            ("Modified", mtime.map(model::fmt_date)),
        ];
        y = Win::pv_rows(pt, x, y, cw, &rows) + 6.0;
        Win::pv_button(pt, x, y, "Properties", G_INFO, Hit::Props, hits, hover);
        y + 32.0
    }

    #[allow(clippy::too_many_arguments)]
    fn pv_multi(&self, s: &S, pt: &Pt, x: f64, mut y: f64, cw: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>) -> f64 {
        let Some(Pv { kind: PvKind::Multi(items), .. }) = &s.pv else { return y };
        let n = items.len();
        let sz = 76.0;
        for (k, e) in items.iter().take(3).enumerate().collect::<Vec<_>>().into_iter().rev() {
            file_icon(pt, e, x + (cw - sz) / 2.0 + (k as f64 - 1.0) * 18.0, y + 6.0 + k as f64 * 4.0, sz, 1.0 - k as f64 * 0.18, s.special(e));
        }
        y += sz + 30.0;
        let size: u64 = items.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
        let nd = items.iter().filter(|e| e.is_dir).count();
        y = Win::pv_name(pt, x, y, cw, &format!("{n} items selected"), None);
        y += 14.0;
        y = Win::pv_heading(pt, x, y, "Details");
        let parents: std::collections::HashSet<PathBuf> = items.iter().map(|e| parent(&e.path)).collect();
        let rows = [
            ("Folders", (nd > 0).then(|| nd.to_string())),
            ("Files", (n - nd > 0).then(|| (n - nd).to_string())),
            ("Total size", (size > 0).then(|| hsize(size))),
            ("Location", Some(if parents.len() == 1 { pretty(parents.iter().next().unwrap()) } else { "several folders".into() })),
        ];
        y = Win::pv_rows(pt, x, y, cw, &rows) + 6.0;
        Win::pv_button(pt, x, y, "Properties", G_INFO, Hit::Props, hits, hover);
        y += 32.0 + 20.0;
        for (k, e) in items.iter().enumerate() {
            if k >= 40 {
                pt.text(x, y, &format!("+ {} more", n - k)).col(T3).px(12.0).go();
                y += 22.0;
                break;
            }
            file_icon(pt, e, x, y + 3.0, 16.0, 1.0, None);
            pt.text(x + 26.0, y, &e.name).px(12.5).maxw(cw - 26.0 - 62.0).vbox(22.0).a(0.9).go();
            pt.text(x + cw, y, &if e.is_dir { String::new() } else { hsize(e.size) }).col(T3).px(11.5).right().vbox(22.0).go();
            y += 24.0;
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn pv_item(&self, s: &mut S, pt: &Pt, x: f64, mut y: f64, cw: f64, h: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>, mx: f64) -> f64 {
        let cr = pt.cr;
        let Some(pv) = &s.pv else { return y };
        let Some(e) = pv.e.clone() else { return y };
        let mi = if matches!(e.kind, Kind::Video | Kind::Audio) { media::meta(&e.path, e.mtime, e.size) } else { None };
        let mut codebox = None;
        match &pv.kind {
            PvKind::Text { .. } => {
                let bh = (h * 0.42).clamp(150.0, 360.0);
                self.render_text(s, pt, x, y, cw, bh);
                codebox = Some((x, y, cw, bh));
                y += bh + 18.0;
            }
            PvKind::Image { pic: Some(pic), .. } => {
                let bh = 260f64.min(cw * 1.1).min(cw * pic.h / pic.w.max(1.0));
                draw_pic(cr, &pic.surf, pic.w, pic.h, x, y, cw, bh, 8.0, false, 1.0);
                y += bh + 18.0;
            }
            _ if e.kind == Kind::Video => {
                let bh = (cw * 9.0 / 16.0).round();
                Win::pv_video(pt, &e, mi.clone().unwrap_or_default(), x, y, cw, bh, hits, hover, mx);
                y += bh + 18.0;
            }
            PvKind::Thumb(pic) => {
                let bh = 240f64.min(cw * pic.h / pic.w.max(1.0));
                let (dx, dy, dw, dh) = draw_pic(cr, &pic.surf, pic.w, pic.h, x, y, cw, bh, 4.0, false, 1.0);
                rrect(cr, dx + 0.5, dy + 0.5, dw - 1.0, dh - 1.0, 4.0);
                setc(cr, T1, 0.14);
                cr.set_line_width(1.0);
                stroke(cr);
                y += bh + 18.0;
            }
            _ => {
                let sz = 96.0;
                file_icon(pt, &e, x + (cw - sz) / 2.0, y, sz, 1.0, s.special(&e));
                y += sz + 20.0;
            }
        }
        if codebox.is_some() {
            s.pv_codebox = codebox;
        }
        let Some(pv) = &s.pv else { return y };
        y = Win::pv_name(pt, x, y, cw, &e.name, None);
        match &pv.kind {
            PvKind::Loading => {
                pt.text(x, y + 8.0, "Reading…").col(T3).px(12.0).go();
                return y + 30.0;
            }
            PvKind::Error(m) => {
                pt.text(x, y + 8.0, m).col(RED).px(12.0).maxw(cw).lines(3).go();
                return y + 50.0;
            }
            _ => {}
        }
        y += 14.0;
        y = Win::pv_heading(pt, x, y, "Details");
        let is_text = matches!(pv.kind, PvKind::Text { .. });
        let typ = model::lang(&e.ext)
            .filter(|_| is_text)
            .map(str::to_string)
            .or_else(|| (!pv.desc.is_empty()).then(|| pv.desc.clone()))
            .unwrap_or_else(|| model::type_label(&e));
        let mut rows: Vec<(&str, Option<String>)> = vec![("Type", Some(if e.is_dir { "Folder".into() } else { model::capitalize(&typ) }))];
        match &pv.kind {
            PvKind::Dir { nd, nf, bytes, .. } => {
                rows.push(("Contains", Some(format!("{}, {}", plural(*nd, "folder"), plural(*nf, "file")))));
                rows.push(("Size", (*bytes > 0).then(|| format!("{} in its files", hsize(*bytes)))));
            }
            PvKind::Image { dims: Some((w, h)), .. } => rows.push(("Dimensions", Some(format!("{w} × {h}")))),
            _ => {}
        }
        if let Some(m) = mi.as_ref().filter(|m| !m.error) {
            rows.push(("Duration", Some(media::clock(m.duration))));
            if let (Some(w), Some(h)) = (m.width, m.height) {
                let q = media::quality(Some(w), Some(h));
                rows.push(("Resolution", Some(format!("{w} × {h}") + &if q.is_empty() { String::new() } else { format!("  ·  {q}") })));
            }
            if let Some(f) = m.fps.filter(|f| *f > 0.0) {
                rows.push(("Frame rate", Some(format!("{} fps", fmt_g3(f)))));
            }
            if let Some(v) = &m.vcodec {
                rows.push(("Video", Some(media::codec(Some(v)))));
            }
            if let Some(a) = &m.acodec {
                let ch = match m.channels {
                    Some(1) => "mono",
                    Some(2) => "stereo",
                    Some(6) => "5.1",
                    Some(8) => "7.1",
                    _ => "",
                };
                let mut s = media::codec(Some(a));
                if !ch.is_empty() {
                    s += &format!(", {ch}");
                }
                if let Some(r) = m.rate.filter(|r| *r > 0) {
                    s += &format!(", {} kHz", fmt_g(r as f64 / 1000.0));
                }
                rows.push(("Audio", Some(s)));
            }
            if let Some(b) = m.bitrate.filter(|b| *b > 0) {
                let b = b as f64;
                rows.push(("Bitrate", Some(if b >= 1e6 { format!("{:.1} Mb/s", b / 1e6) } else { format!("{:.0} kb/s", b / 1e3) })));
            }
        }
        if let PvKind::Text { lines, truncated, .. } = &pv.kind {
            rows.push(("Lines", Some(model::thousands(lines.len() as u64) + if *truncated { "+ (first 256 KB)" } else { "" })));
        }
        if !e.is_dir {
            rows.push(("Size", Some(hsize(e.size) + &if e.size >= 1000 { format!("  ({} bytes)", model::thousands(e.size)) } else { String::new() })));
        }
        let tag = if s.t().virt.is_none() { s.t().git.marks.get(&e.name).copied() } else { None };
        let owner = model::user_name(e.uid);
        rows.push(("Location", Some(pretty(&parent(&e.path)))));
        rows.push(("Links to", pv.target.clone()));
        rows.push(("Modified", Some(model::fmt_date(e.mtime))));
        rows.push(("Created", pv.created.map(model::fmt_date)));
        rows.push(("Permissions", Some(model::filemode(e.mode))));
        rows.push(("Owner", (owner != s.user).then(|| format!("{owner}:{}", model::group_name(e.gid)))));
        rows.push((
            "Git",
            tag.map(|t| {
                match t {
                    'M' => "modified",
                    'A' => "added",
                    'D' => "deleted",
                    'R' => "renamed",
                    _ => "untracked",
                }
                .to_string()
            }),
        ));
        y = Win::pv_rows(pt, x, y, cw, &rows) + 6.0;
        let bw = Win::pv_button(pt, x, y, "Properties", G_INFO, Hit::Props, hits, hover);
        if !e.is_dir {
            Win::pv_button(pt, x + bw + 8.0, y, "Open", G_FWD, Hit::Open(e.path.clone()), hits, hover);
        }
        y += 32.0;
        if let PvKind::Dir { kids, .. } = &pv.kind {
            if !kids.is_empty() {
                y += 22.0;
                y = Win::pv_heading(pt, x, y, "In this folder");
                for k in kids {
                    let rh = 26.0;
                    if *hover == Some(Hit::Child(k.path.clone())) {
                        rrect(cr, x - 6.0, y, cw + 12.0, rh, 5.0);
                        setc(cr, T1, 0.06);
                        fill(cr);
                    }
                    file_icon(pt, k, x, y + 5.0, 16.0, 1.0, None);
                    pt.text(x + 26.0, y, &k.name).px(12.5).vbox(rh).maxw(cw - 26.0 - 60.0).a(0.9).go();
                    pt.text(x + cw, y, &if k.is_dir { String::new() } else { hsize(k.size) }).col(T3).px(11.5).right().vbox(rh).go();
                    hits.push((Hit::Child(k.path.clone()), (x - 6.0, y, cw + 12.0, rh)));
                    y += rh;
                }
            }
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn pv_video(pt: &Pt, e: &Entry, m: media::Meta, x: f64, y: f64, bw: f64, bh: f64, hits: &mut Vec<(Hit, Rect)>, hover: &Option<Hit>, mx: f64) {
        let cr = pt.cr;
        let pic = media::thumb(&e.path, e.mtime, Kind::Video, None);
        rrect(cr, x, y, bw, bh, 8.0);
        setc(cr, CRUST, 0.6);
        fill(cr);
        let hero = Hit::Hero(e.path.clone());
        let on = hover.as_ref() == Some(&hero);
        let mut scrub = None;
        if on {
            if let Some(fr) = media::frames(&e.path, e.mtime, m.duration) {
                let k = (((mx - x) / bw * fr.len() as f64) as i64).clamp(0, fr.len() as i64 - 1) as usize;
                scrub = Some((fr[k].clone().or_else(|| pic.clone()), k, fr.len()));
            }
        }
        let show = match &scrub {
            Some((p, _, _)) => p.clone(),
            None => pic,
        };
        match &show {
            Some(sh) => {
                draw_blur(cr, sh, x, y, bw, bh, 8.0, 0.5);
                rrect(cr, x, y, bw, bh, 8.0);
                setc(cr, CRUST, 0.3);
                fill(cr);
                draw_pic(cr, &sh.surf, sh.w, sh.h, x, y, bw, bh, 8.0, false, 1.0);
            }
            None => page_icon(pt, x + bw / 2.0 - 30.0, y + bh / 2.0 - 30.0, 60.0, IC_PEACH, Some(G_PLAY), None, 0.6),
        }
        if let Some(d) = m.duration.filter(|d| *d > 0.0) {
            badge(pt, x + bw - 8.0, y + bh - 8.0, &media::clock(Some(d)), "br", 11.0, 0.78);
        }
        if let Some((_, k, n)) = scrub {
            rrect(cr, x + 10.0, y + bh - 4.0, bw - 20.0, 2.5, 1.25);
            setc(cr, WHITE, 0.25);
            fill(cr);
            rrect(cr, x + 10.0, y + bh - 4.0, (bw - 20.0) * (k + 1) as f64 / n as f64, 2.5, 1.25);
            setc(cr, ACC, 1.0);
            fill(cr);
        } else {
            play_disc(pt, x + bw / 2.0, y + bh / 2.0, 22.0, if on { 1.0 } else { 0.8 });
        }
        hits.push((hero, (x, y, bw, bh)));
    }

    fn render_text(&self, s: &mut S, pt: &Pt, bx: f64, by: f64, bw: f64, bh: f64) {
        let cr = pt.cr;
        let Some(Pv { kind: PvKind::Text { lines, mode, hl, .. }, .. }) = &s.pv else { return };
        let n = lines.len();
        let lh = 16.0;
        let vis = ((bh - 12.0) / lh) as usize;
        let pv_max = n.saturating_sub(vis) as f64;
        let pv_scroll = s.pv_scroll.clamp(0.0, pv_max);
        let first = pv_scroll as usize;
        let gut = 12.0 + 7.0 * n.to_string().len() as f64;
        rrect(cr, bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 8.0);
        setc(cr, CRUST, 0.45);
        fill_p(cr);
        setc(cr, T1, 0.08);
        cr.set_line_width(1.0);
        stroke(cr);
        let _ = cr.save();
        rrect(cr, bx, by, bw, bh, 8.0);
        cr.clip();
        let mut hl = hl.borrow_mut();
        for i in first..n.min(first + vis + 1) {
            let yy = by + 6.0 + (i - first) as f64 * lh;
            pt.text(bx + gut - 4.0, yy, &(i + 1).to_string()).col(T3).px(9.5).font(MONO).right().flat().a(0.6).go();
            let mk = hl.entry(i).or_insert_with(|| highlight(&lines[i], *mode));
            pt.text(bx + gut + 6.0, yy, mk).px(10.5).font(MONO).markup().go();
        }
        let _ = cr.restore();
        if pv_max > 0.0 {
            let th = (bh * vis as f64 / n as f64).max(24.0);
            let ty = by + (bh - th) * (pv_scroll / pv_max);
            rrect(cr, bx + bw - 5.0, ty + 3.0, 2.5, th - 6.0, 1.25);
            setc(cr, T1, 0.3);
            fill(cr);
        }
        drop(hl);
        s.pv_max = pv_max;
        s.pv_scroll = pv_scroll;
    }
}

pub fn drag_card(entries: &[Rc<Entry>]) -> Option<ImageSurface> {
    let n = entries.len();
    let first = entries.first()?;
    let (name_w, plus_w) = {
        let measure = ImageSurface::create(gtk::cairo::Format::ARgb32, 1, 1).ok()?;
        let mcr = Context::new(&measure).ok()?;
        let mpt = Pt::new(&mcr);
        let name_w = mpt.width(&first.name, 12.5, UI, 500).min(176.0);
        let plus_w = if n > 1 { 8.0 + mpt.width(&format!("+{}", n - 1), 11.0, UI, 500) } else { 0.0 };
        (name_w, plus_w)
    };
    let (cwp, chp) = (12.0, 10.0);
    let card_w = (12.0 + 24.0 + 8.0 + name_w + plus_w + 12.0).max(112.0);
    let card_h = 40.0;
    let surface = ImageSurface::create(gtk::cairo::Format::ARgb32, (card_w + cwp + 14.0).ceil() as i32, 62).ok()?;
    let cr = Context::new(&surface).ok()?;
    let pt = Pt::new(&cr);
    let (x, y, w, h, r) = (cwp, chp, card_w, card_h, 8.0);
    if n > 1 {
        paint_glass_rrect(&cr, x + 6.0, y + 5.0, w, h, r);
        rrect(&cr, x + 6.5, y + 5.5, w - 1.0, h - 1.0, r - 0.5);
        setc(&cr, T1, 0.08);
        cr.set_line_width(1.0);
        stroke(&cr);
        paint_glass_rrect(&cr, x + 3.0, y + 2.5, w, h, r);
        rrect(&cr, x + 3.5, y + 3.0, w - 1.0, h - 1.0, r - 0.5);
        setc(&cr, T1, 0.10);
        cr.set_line_width(1.0);
        stroke(&cr);
    }
    rrect(&cr, x, y + 2.5, w, h, r);
    setc(&cr, CRUST, 0.30);
    fill(&cr);
    paint_glass_rrect(&cr, x, y, w, h, r);
    rrect(&cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, r - 0.5);
    setc(&cr, T1, 0.14);
    cr.set_line_width(1.0);
    stroke(&cr);
    file_icon(&pt, first, x + 12.0, y + (h - 24.0) / 2.0, 24.0, 1.0, None);
    let tx = x + 12.0 + 24.0 + 8.0;
    let maxw = (w - (tx - x) - 12.0 - plus_w).max(16.0);
    pt.text(tx, y, &first.name).px(12.5).wt(500).col(T1).vbox(h).maxw(maxw).flat().go();
    if n > 1 {
        let label = format!("+{}", n - 1);
        pt.text(x + w - 12.0, y, &label).px(11.0).wt(500).col(T3).right().vbox(h).flat().go();
    }
    Some(surface)
}

fn fmt_g(v: f64) -> String {
    let s = format!("{v}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

fn fmt_g3(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let mag = v.abs().log10().floor() as i32;
    let dec = (2 - mag).max(0) as usize;
    let s = format!("{v:.dec$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

#[allow(dead_code)]
fn _unused(_: &Path) -> String {
    file_name(Path::new("/"))
}
