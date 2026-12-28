
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Col(pub u32);

impl Col {
    pub fn rgb(self) -> (f64, f64, f64) {
        let v = self.0;
        (((v >> 16) & 255) as f64 / 255.0, ((v >> 8) & 255) as f64 / 255.0, (v & 255) as f64 / 255.0)
    }
    pub fn hex(self) -> String {
        format!("#{:06x}", self.0)
    }
    pub fn mix(self, o: Col, t: f64) -> Col {
        let (a, b) = (self.rgb(), o.rgb());
        let f = |x: f64, y: f64| ((x + (y - x) * t) * 255.0).round().clamp(0.0, 255.0) as u32;
        Col((f(a.0, b.0) << 16) | (f(a.1, b.1) << 8) | f(a.2, b.2))
    }
    pub fn luma(self) -> f64 {
        let (r, g, b) = self.rgb();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
    pub fn rgba(self, a: f64) -> gtk::gdk::RGBA {
        let (r, g, b) = self.rgb();
        gtk::gdk::RGBA::new(r, g, b, a)
    }
}

pub const CRUST: Col = Col(0x11111b);
pub const MANTLE: Col = Col(0x181825);
pub const BASE: Col = Col(0x1e1e2e);
pub const SURFACE0: Col = Col(0x313244);
pub const SURFACE1: Col = Col(0x45475a);
pub const SURFACE2: Col = Col(0x585b70);
pub const MAUVE: Col = Col(0xcba6f7);
pub const LAVENDER: Col = Col(0xb4befe);
pub const PINK: Col = Col(0xf5c2e7);
pub const BLUE: Col = Col(0x89b4fa);
pub const SKY: Col = Col(0x89dceb);
pub const TEAL: Col = Col(0x94e2d5);
pub const GREEN_: Col = Col(0xa6e3a1);
pub const YELLOW_: Col = Col(0xf9e2af);
pub const PEACH: Col = Col(0xfab387);
pub const RED_: Col = Col(0xf38ba8);

pub const MENU: Col = Col(0x3f3d56);

pub const GLASS: Col = BASE;
pub const WASH: Col = MAUVE;
pub const LINE: Col = LAVENDER;
pub const ACC: Col = MAUVE;
pub const T1: Col = Col(0xeff1f5);
pub const T2: Col = Col(0xbac2de);
pub const T3: Col = Col(0x9399b2);
pub const AMBER: Col = YELLOW_;
pub const RED: Col = RED_;
pub const GREEN: Col = GREEN_;
pub const VIOLET: Col = PINK;
pub const WHITE: Col = Col(0xffffff);

pub const UI: &str = "Adwaita Sans";
pub const MONO: &str = "Adwaita Mono";
pub const NERD: &str = "JetBrainsMono Nerd Font";

pub const TERM_PALETTE: [Col; 16] = [
    SURFACE1, RED_, GREEN_, YELLOW_, BLUE, PINK, TEAL, Col(0xbac2de),
    SURFACE2, RED_, GREEN_, YELLOW_, BLUE, PINK, TEAL, Col(0xa6adc8),
];
pub const TERM_FG: Col = Col(0xcdd6f4);

pub const IC_BLUE: Col = Col(0x72a7fb);
pub const IC_GREEN: Col = Col(0x5ccf8a);
pub const IC_PEACH: Col = Col(0xf7a25f);
pub const IC_RED: Col = Col(0xf2728f);
pub const IC_MAUVE: Col = Col(0xb68cf8);
pub const IC_SKY: Col = Col(0x4fc4e8);
pub const IC_YELLOW: Col = Col(0xf0c35e);
pub const IC_PINK: Col = Col(0xf08bd0);
pub const IC_TEAL: Col = Col(0x4ccfb6);
pub const IC_GRAY: Col = Col(0x949cbb);
pub const IC_ROSE: Col = Col(0xef8098);
pub const IC_TAN: Col = Col(0xd6a46e);
pub const FOLDER_TOP: Col = Col(0xfcda92);
pub const FOLDER_BOT: Col = Col(0xf3b953);
pub const FOLDER_BACK: Col = Col(0xd89a42);
pub const FOLDER_EMB: Col = Col(0xa5701f);
pub const PAPER: Col = Col(0xf5f4f9);

pub const SHEET_EXT: &[&str] = &["xls", "xlsx", "ods", "csv", "tsv", "numbers"];
pub const SLIDES_EXT: &[&str] = &["ppt", "pptx", "odp", "key"];

pub fn place_col(label: &str) -> Col {
    match label {
        "Home" | "Documents" => IC_BLUE,
        "Recent" => IC_MAUVE,
        "Desktop" | "This PC" => IC_SKY,
        "Downloads" => IC_GREEN,
        "Music" => IC_ROSE,
        "Pictures" => IC_PINK,
        "Videos" => IC_PEACH,
        "Trash" => IC_GRAY,
        "Network" => IC_TEAL,
        _ => T2,
    }
}

pub const SX_KW: Col = MAUVE;
pub const SX_STR: Col = GREEN_;
pub const SX_NUM: Col = PEACH;
pub const SX_COM: Col = Col(0x7f849c);
pub const SX_CALL: Col = BLUE;
pub const SX_TYPE: Col = YELLOW_;
pub const SX_OP: Col = SKY;
pub const SX_TXT: Col = Col(0xcdd6f4);

fn paint_glass_layers(cr: &gtk::cairo::Context) {
    let _ = cr.set_operator(gtk::cairo::Operator::Source);
    crate::draw::setc(cr, GLASS, crate::sys::cfg_get(|c| c.glass));
    let _ = cr.paint();
    let _ = cr.set_operator(gtk::cairo::Operator::Over);
    crate::draw::setc(cr, WASH, 0.035);
    let _ = cr.paint();
}

pub fn paint_glass(cr: &gtk::cairo::Context) {
    paint_glass_layers(cr);
}

pub fn paint_glass_rrect(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let _ = cr.save();
    crate::draw::rrect(cr, x, y, w, h, r);
    let _ = cr.clip();
    paint_glass_layers(cr);
    let _ = cr.restore();
}

pub fn reduced_motion() -> bool {
    use gtk::prelude::GtkSettingsExt;
    gtk::Settings::default().is_some_and(|s| !s.is_gtk_enable_animations())
}

/// cubic-bezier(0.23, 1, 0.32, 1) — strong ease-out for UI motion.
pub fn ease_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    let bez = |a: f64, b: f64, u: f64| {
        let v = 1.0 - u;
        3.0 * v * v * u * a + 3.0 * v * u * u * b + u * u * u
    };
    let (mut lo, mut hi, mut u) = (0.0, 1.0, t);
    for _ in 0..12 {
        if bez(0.23, 0.32, u) < t {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    bez(1.0, 1.0, u)
}

const CSS_TPL: &str = r#"
window.lunar, window.lunar > *, window.lunar-dialog, window.lunar-dialog > * { background: transparent; }
.lunar-paned > separator { background: {T1@0.07}; background-image: none; border: none;
                           box-shadow: none; min-height: 1px; margin: 0; }
.lunar-paned > separator:hover { background-color: {MAUVE@0.45}; }
.lunar-split > separator { min-width: 1px; min-height: 0; margin: 0 -8px 0 0; padding: 0 8px 0 0;
                           background-color: transparent; background-image: image({T1@0.08});
                           background-size: 1px 1px; background-repeat: repeat-y; background-position: left; }
.lunar-split > separator:hover { background-color: transparent; background-image: image({MAUVE@0.55}); }

entry.lunar-search, entry.lunar-loc {
    background: {BASE@0.55}; background-image: none; color: {T1}; border: 1px solid {T1@0.09};
    border-radius: 7px; box-shadow: none; font-family: '{UI}'; font-size: 13px;
    padding: 0 10px; min-height: 32px; caret-color: {MAUVE}; }
entry.lunar-search:hover { border-color: {T1@0.15}; }
entry.lunar-search:focus, entry.lunar-loc:focus {
    border-color: {MAUVE@0.55}; background: {MANTLE@0.88}; box-shadow: inset 0 -2px {MAUVE}; }
entry.lunar-search image { color: {T2@0.6}; }
entry.lunar-search selection, entry.lunar-loc selection { background-color: {MAUVE@0.40}; color: {T1}; }

.lunar-pick { background: {MAUVE@0.16}; border: 1px solid {MAUVE@0.35}; border-radius: 10px; padding: 7px 10px; }
.lunar-pick label { color: {T1}; font-family: '{UI}'; font-size: 12px; }
.lunar-pick label.dim { color: {T2@0.7}; }
.lunar-pick button { background: {S0}; background-image: none; color: {T1}; border: none; border-radius: 7px;
                     box-shadow: none; padding: 4px 14px; font-family: '{UI}'; font-size: 12px; }
.lunar-pick button:hover { background: {S1}; }
.lunar-pick button.suggested-action { background: {MAUVE}; color: {BASE}; font-weight: 600; }
.lunar-pick button.suggested-action:hover { background: {LAV}; }

menu, .context-menu { background-color: {MENU@0.97}; border: 1px solid {MAUVE@0.18}; border-radius: 12px;
                      padding: 6px; box-shadow: 0 6px 22px {CRUST@0.55}; }
menu menuitem { color: {T1}; padding: 6px 10px; border-radius: 6px; margin: 1px 0;
                font-family: '{UI}'; font-size: 12px; }
menu menuitem:hover { background-color: {MAUVE@0.20}; }
menu menuitem:disabled label { color: {T1@0.35}; }
menu menuitem .accel { color: {T1@0.42}; font-family: '{MONO}'; font-size: 10px; }
menu separator { background-color: {T1@0.09}; margin: 5px 4px; min-height: 1px; }
menu arrow { color: {T1@0.5}; }

.lunar-dialog { background-color: transparent; color: {T1}; }
.lunar-dialog headerbar, .lunar-dialog .titlebar { background: {S0@0.34}; background-image: none;
                                                    border: none; box-shadow: none; color: {T1}; }
.lunar-dialog headerbar .title { color: {T1}; font-weight: 600; }
.lunar-dialog label { color: {T1}; font-family: '{UI}'; }
.lunar-dialog label.dim { color: {T2@0.65}; }
.lunar-dialog label.heading { color: {T2@0.65}; font-family: '{MONO}'; font-size: 10px;
                              letter-spacing: 1.5px; }
.lunar-dialog label.err { color: {RED}; }
.lunar-dialog button label { color: inherit; }
.lunar-dialog label.big { font-size: 15px; font-weight: 600; }
.lunar-dialog entry, .lunar-dialog spinbutton {
    background: {MANTLE}; background-image: none; color: {T1}; border: 1px solid {S1};
    border-radius: 8px; box-shadow: none; padding: 6px 10px; caret-color: {MAUVE}; }
.lunar-dialog entry:focus, .lunar-dialog spinbutton:focus { border-color: {MAUVE}; }
.lunar-dialog entry selection, .lunar-dialog spinbutton selection {
    background-color: {MAUVE@0.45}; color: {T1}; }
.lunar-dialog button { background: {S0}; background-image: none; color: {T1}; border: none;
                       border-radius: 8px; box-shadow: none; padding: 6px 14px; text-shadow: none; }
.lunar-dialog button:hover { background: {S1}; }
.lunar-dialog button:disabled { color: {T1@0.35}; background: {S0@0.55}; }
.lunar-dialog button.suggested-action { background: {MAUVE}; color: {BASE}; }
.lunar-dialog button.suggested-action:hover { background: {LAV}; }
.lunar-dialog button.suggested-action:disabled { background: {MAUVE@0.35}; color: {BASE@0.6}; }
.lunar-dialog button.destructive-action { background: {RED}; color: {BASE}; }
.lunar-dialog button.titlebutton { background: transparent; padding: 4px; border-radius: 99px; }
.lunar-dialog check, .lunar-dialog radio { background: {S0}; background-image: none;
                                           border: 1px solid {S2}; color: {BASE}; box-shadow: none; }
.lunar-dialog check:checked, .lunar-dialog radio:checked { background: {MAUVE}; background-image: none;
                                                           border-color: {MAUVE}; color: {BASE}; }
.lunar-dialog combobox button, .lunar-dialog combobox { color: {T1}; }
.lunar-dialog scrolledwindow { border: 1px solid {T1@0.08}; border-radius: 8px; }
.lunar-dialog treeview.view { background: {MANTLE}; color: {T1}; font-family: '{UI}'; }
.lunar-dialog treeview.view:selected { background: {MAUVE@0.28}; color: {T1}; }
.lunar-dialog treeview.view header button { background: {BASE}; border-radius: 0; color: {T2}; }
.lunar-dialog separator { background: {T1@0.08}; min-height: 1px; }
.lunar-dialog progressbar trough { background: {S0}; min-height: 6px; border-radius: 99px; }
.lunar-dialog progressbar progress { background: {MAUVE}; min-height: 6px; border-radius: 99px; }
.lunar-dialog notebook > header { background: {MANTLE}; }
.lunar-dialog frame > border { border-color: {T1@0.08}; }
"#;

pub fn css() -> String {
    let lookup = |name: &str| -> Option<String> {
        Some(match name {
            "CRUST" => CRUST.hex(),
            "MANTLE" => MANTLE.hex(),
            "BASE" => BASE.hex(),
            "S0" => SURFACE0.hex(),
            "S1" => SURFACE1.hex(),
            "S2" => SURFACE2.hex(),
            "MAUVE" => MAUVE.hex(),
            "LAV" => LAVENDER.hex(),
            "RED" => RED_.hex(),
            "T1" => T1.hex(),
            "T2" => T2.hex(),
            "MENU" => MENU.hex(),
            "UI" => UI.to_string(),
            "MONO" => MONO.to_string(),
            _ => return None,
        })
    };
    let col = |name: &str| -> Option<Col> {
        Some(match name {
            "CRUST" => CRUST,
            "MANTLE" => MANTLE,
            "BASE" => BASE,
            "S0" => SURFACE0,
            "S1" => SURFACE1,
            "S2" => SURFACE2,
            "MAUVE" => MAUVE,
            "LAV" => LAVENDER,
            "RED" => RED_,
            "T1" => T1,
            "T2" => T2,
            "MENU" => MENU,
            _ => return None,
        })
    };
    let mut out = String::with_capacity(CSS_TPL.len() + 2048);
    let mut rest = CSS_TPL;
    while let Some(i) = rest.find('{') {
        let tail = &rest[i + 1..];
        let end = tail.find('}');
        let slot = end.map(|e| &tail[..e]).filter(|s| {
            !s.is_empty() && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '@' || c == '.')
        });
        match slot {
            Some(s) => {
                out.push_str(&rest[..i]);
                let (name, alpha) = match s.split_once('@') {
                    Some((n, a)) => (n, Some(a)),
                    None => (s, None),
                };
                match (alpha, col(name)) {
                    (Some(a), Some(c)) => {
                        let (r, g, b) = c.rgb();
                        out.push_str(&format!(
                            "rgba({},{},{},{})",
                            (r * 255.0).round(),
                            (g * 255.0).round(),
                            (b * 255.0).round(),
                            a
                        ));
                    }
                    _ => out.push_str(&lookup(name).unwrap_or_default()),
                }
                rest = &tail[s.len() + 1..];
            }
            None => {
                out.push_str(&rest[..=i]);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}
