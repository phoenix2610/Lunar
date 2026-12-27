//! Lunar as the desktop's file picker, for the programs listed in `picker_apps` (Brave, Chrome,
//! Chromium, VS Code and Antigravity by default).
//!
//! xdg-desktop-portal sends every FileChooser request to the one backend configured for it.
//! Lunar is that backend: requests from a listed program get a Lunar picker window, everyone
//! else's request goes to the GTK backend unchanged, so other apps see the dialog they always did.
//! The caller is known from the request handle, which carries its D-Bus name; the bus maps that
//! to a pid, and /proc to the executable.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::picker::{Filter, Mode, Pick, Picked};

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.lunar";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.impl.portal.Request";
const GTK: &str = "org.freedesktop.impl.portal.desktop.gtk";

const XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFiles">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
</node>"#;

/// Claim the backend name before anything else touches the bus, and serve it from a thread of
/// its own.
///
/// When the portal needs a backend that isn't running it starts it, waits for the name, then
/// queries the object, answering nobody meanwhile. GLib and GTK make blocking calls to the portal
/// while an app starts (host app registration, the inhibit proxy), so a backend whose main thread
/// owned the object would wait on the portal while the portal waits on it, until both time out.
/// Here a small thread owns the name and the object and is always free to answer; requests are
/// handed to the main thread, where the picker windows live. A second Lunar process (one that
/// will pass its arguments to the running instance and exit) just fails to get the name.
pub fn own_name() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let spawned = std::thread::Builder::new().name("lunar-portal".into()).spawn(move || {
        let ctx = glib::MainContext::new();
        let _ = ctx.with_thread_default(|| {
            let conn = claim();
            let _ = tx.send(());
            if let Some(_conn) = conn {
                glib::MainLoop::new(Some(&ctx), false).run(); // keeps the connection (and name) alive
            }
        });
    });
    if spawned.is_ok() {
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
    }
}

/// A method call handed to the main thread. GLib lets a GDBusMethodInvocation be answered from
/// any thread; gio-rs 0.18 just doesn't mark it Send.
struct Call(gio::DBusConnection, String, glib::Variant, gio::DBusMethodInvocation);
unsafe impl Send for Call {}

fn claim() -> Option<gio::DBusConnection> {
    let conn = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()?;
    let iface = node().lookup_interface(CHOOSER)?;
    let id = conn
        .register_object(
            OBJECT,
            &iface,
            |conn, _sender, _path, _iface, method, params, inv| {
                let call = Call(conn.clone(), method.to_string(), params.clone(), inv);
                glib::MainContext::default().invoke(move || {
                    let whole = call; // move the wrapper itself, not its (non-Send) fields
                    let Call(conn, method, params, inv) = whole;
                    route(conn, method, params, inv);
                });
            },
            |_c, _s, _p, _i, _n| ().to_variant(),
            |_c, _s, _p, _i, _n, _v| false,
        )
        .ok()?;
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    let got = conn
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(BUS_NAME, DO_NOT_QUEUE).to_variant()),
            Some(glib::VariantTy::new("(u)").unwrap()),
            gio::DBusCallFlags::NONE,
            3000,
            None::<&gio::Cancellable>,
        )
        .ok()
        .and_then(|v| v.child_value(0).get::<u32>());
    if got != Some(PRIMARY_OWNER) {
        let _ = conn.unregister_object(id);
        return None;
    }
    Some(conn)
}

fn node() -> gio::DBusNodeInfo {
    gio::DBusNodeInfo::for_xml(XML).expect("portal interface XML")
}

/// The caller's unique bus name from a request handle
/// (`/org/freedesktop/portal/desktop/request/1_42/token` → `:1.42`).
pub fn sender_of(handle: &str) -> Option<String> {
    let rest = handle.strip_prefix("/org/freedesktop/portal/desktop/request/")?;
    let sender = rest.split('/').next().filter(|s| !s.is_empty())?;
    Some(format!(":{}", sender.replace('_', ".")))
}

/// Whether a program (by executable path) is one Lunar picks files for.
pub fn listed(exe: &Path, apps: &[String]) -> bool {
    let name = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    // Electron and Chromium builds sometimes run as name-bin / name-stable.
    let base = name.trim_end_matches("-bin").trim_end_matches("-stable");
    apps.iter().any(|a| {
        let a = a.trim().to_lowercase();
        !a.is_empty() && (a == name || a == base)
    })
}

fn exe_of(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok().or_else(|| {
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        Some(PathBuf::from(comm.trim()))
    })
}

fn route(conn: gio::DBusConnection, method: String, params: glib::Variant, inv: gio::DBusMethodInvocation) {
    let handle = params.child_value(0).str().unwrap_or_default().to_string();
    let Some(sender) = sender_of(&handle) else {
        forward(conn, method, params, inv, handle);
        return;
    };
    let c = conn.clone();
    conn.call(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetConnectionUnixProcessID",
        Some(&(sender,).to_variant()),
        Some(glib::VariantTy::new("(u)").unwrap()),
        gio::DBusCallFlags::NONE,
        3000,
        None::<&gio::Cancellable>,
        move |r| {
            let exe = r.ok().and_then(|v| v.child_value(0).get::<u32>()).and_then(exe_of);
            let apps = crate::sys::cfg_get(|c| c.picker_apps.clone());
            if exe.as_deref().is_some_and(|e| listed(e, &apps)) {
                show(c, method, params, inv, handle);
            } else {
                forward(c, method, params, inv, handle);
            }
        },
    );
}

thread_local! {
    /// What Close does for each open request, by handle (D-Bus handlers must be Send, so they
    /// only carry the handle and run this on the main thread).
    static CLOSERS: RefCell<std::collections::HashMap<String, Rc<dyn Fn()>>> = RefCell::new(Default::default());
}

/// A request object the portal frontend calls Close on while a dialog is up.
struct Request {
    conn: gio::DBusConnection,
    handle: String,
    id: Option<gio::RegistrationId>,
}

impl Request {
    fn export(conn: &gio::DBusConnection, handle: &str, close: impl Fn() + 'static) -> Request {
        CLOSERS.with(|c| c.borrow_mut().insert(handle.to_string(), Rc::new(close)));
        let id = node().lookup_interface(REQUEST).and_then(|iface| {
            let h = handle.to_string();
            conn.register_object(
                handle,
                &iface,
                move |_c, _s, _p, _i, _m, _params, inv| {
                    let h = h.clone();
                    glib::idle_add_once(move || {
                        if let Some(f) = CLOSERS.with(|c| c.borrow().get(&h).cloned()) {
                            f();
                        }
                    });
                    inv.return_value(None);
                },
                |_c, _s, _p, _i, _n| ().to_variant(),
                |_c, _s, _p, _i, _n, _v| false,
            )
            .ok()
        });
        Request { conn: conn.clone(), handle: handle.to_string(), id }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        CLOSERS.with(|c| c.borrow_mut().remove(&self.handle));
        if let Some(id) = self.id.take() {
            let _ = self.conn.unregister_object(id);
        }
    }
}

/// Not one of ours: let the GTK backend answer, exactly as it would without Lunar.
fn forward(conn: gio::DBusConnection, method: String, params: glib::Variant, inv: gio::DBusMethodInvocation, handle: String) {
    let req = (!handle.is_empty()).then(|| {
        let (c, h) = (conn.clone(), handle.clone());
        Request::export(&conn, &handle, move || {
            c.call(Some(GTK), &h, REQUEST, "Close", None, None, gio::DBusCallFlags::NONE, -1, None::<&gio::Cancellable>, |_| {});
        })
    });
    conn.call(
        Some(GTK),
        OBJECT,
        CHOOSER,
        &method,
        Some(&params),
        Some(glib::VariantTy::new("(ua{sv})").unwrap()),
        gio::DBusCallFlags::NONE,
        i32::MAX, // as long as the user takes
        None::<&gio::Cancellable>,
        move |r| {
            drop(req);
            match r {
                Ok(v) => inv.return_value(Some(&v)),
                Err(e) => inv.return_gerror(e),
            }
        },
    );
}

/// What a request asks for, decoded from its options.
#[derive(Debug, PartialEq)]
pub struct Ask {
    pub mode: Mode,
    pub title: String,
    pub accept: Option<String>,
    pub filters: Vec<Filter>,
    /// The filters as sent, to report the chosen one back verbatim.
    pub raw_filters: Vec<glib::Variant>,
    pub current: usize,
    pub folder: Option<PathBuf>,
}

fn bytes_path(v: &glib::Variant) -> Option<PathBuf> {
    let b: Vec<u8> = v.get::<Vec<u8>>()?.into_iter().take_while(|c| *c != 0).collect();
    (!b.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from(String::from_utf8_lossy(&b).into_owned())))
}

fn filter_of(v: &glib::Variant) -> Option<Filter> {
    let (name, rules) = v.get::<(String, Vec<(u32, String)>)>()?;
    let mut f = Filter { name, ..Default::default() };
    for (kind, pat) in rules {
        match kind {
            0 => f.globs.push(pat),
            1 => f.mimes.push(pat),
            _ => {}
        }
    }
    Some(f)
}

pub fn decode(method: &str, title: &str, options: &glib::Variant) -> Ask {
    let d = glib::VariantDict::new(Some(options));
    let get = |k: &str| d.lookup_value(k, None);
    let flag = |k: &str| get(k).and_then(|v| v.get::<bool>()).unwrap_or(false);
    let accept = get("accept_label").and_then(|v| v.get::<String>());
    let mut raw_filters: Vec<glib::Variant> = get("filters").map(|v| v.iter().collect()).unwrap_or_default();
    let mut filters: Vec<Filter> = raw_filters.iter().filter_map(filter_of).collect();
    if filters.len() != raw_filters.len() {
        raw_filters.clear(); // malformed: don't report anything back
        filters.clear();
    }
    let mut current = 0;
    if let Some(cf) = get("current_filter") {
        match raw_filters.iter().position(|f| *f == cf) {
            Some(i) => current = i,
            None if filters.is_empty() => {
                if let Some(f) = filter_of(&cf) {
                    filters.push(f);
                    raw_filters.push(cf);
                }
            }
            None => {}
        }
    }
    let mut folder = get("current_folder").as_ref().and_then(bytes_path);
    let mode = match method {
        "SaveFile" => {
            let file = get("current_file").as_ref().and_then(bytes_path);
            if folder.is_none() {
                folder = file.as_ref().map(|f| crate::model::parent(f));
            }
            let name = get("current_name")
                .and_then(|v| v.get::<String>())
                .filter(|n| !n.is_empty())
                .or_else(|| file.as_ref().map(|f| crate::model::file_name(f)))
                .unwrap_or_default();
            Mode::Save { name }
        }
        "SaveFiles" => {
            let names = get("files")
                .and_then(|v| v.get::<Vec<Vec<u8>>>())
                .unwrap_or_default()
                .into_iter()
                .map(|b| String::from_utf8_lossy(&b.into_iter().take_while(|c| *c != 0).collect::<Vec<u8>>()).into_owned())
                .filter(|n| !n.is_empty())
                .collect();
            Mode::SaveFiles { names }
        }
        _ if flag("directory") => Mode::Folder,
        _ => Mode::Open { multiple: flag("multiple") },
    };
    Ask { mode, title: title.to_string(), accept, filters, raw_filters, current, folder: folder.filter(|f| f.is_dir()) }
}

/// The (ua{sv}) reply: 0 with uris (and the filter in use), or 1 for cancelled.
pub fn reply(picked: Option<&Picked>, raw_filters: &[glib::Variant]) -> glib::Variant {
    let d = glib::VariantDict::new(None);
    let code: u32 = match picked {
        Some(p) => {
            let uris: Vec<String> = p.paths.iter().map(|p| gio::File::for_path(p).uri().to_string()).collect();
            d.insert_value("uris", &uris.to_variant());
            if let Some(f) = p.filter.and_then(|i| raw_filters.get(i)) {
                d.insert_value("current_filter", f);
            }
            0
        }
        None => 1,
    };
    glib::Variant::tuple_from_iter([code.to_variant(), d.end()])
}

/// One of ours: open a Lunar picker window and answer when it closes.
fn show(conn: gio::DBusConnection, method: String, params: glib::Variant, inv: gio::DBusMethodInvocation, handle: String) {
    let Some(app) = crate::app::app() else {
        forward(conn, method, params, inv, handle);
        return;
    };
    let title = params.child_value(3).str().unwrap_or_default().to_string();
    let ask = decode(&method, &title, &params.child_value(4));
    let win: Rc<RefCell<Option<glib::WeakRef<gtk::Window>>>> = Rc::new(RefCell::new(None));
    let req = {
        let win = win.clone();
        Request::export(&conn, &handle, move || {
            let w = win.borrow().as_ref().and_then(|w| w.upgrade());
            if let Some(w) = w {
                unsafe { w.destroy() }; // the app gave up waiting: close (answers "cancelled")
            }
        })
    };
    let raw = ask.raw_filters.clone();
    let done = Box::new(move |picked: Option<Picked>| {
        drop(req);
        inv.return_value(Some(&reply(picked.as_ref(), &raw)));
    });
    let open_recent = ask.folder.is_none() && matches!(ask.mode, Mode::Open { .. });
    let start = ask.folder.clone().unwrap_or_else(|| {
        crate::sys::cfg_get(|c| c.pick_dir.clone()).map(PathBuf::from).filter(|d| d.is_dir()).unwrap_or_else(crate::model::home)
    });
    let pick = Pick::new(ask.mode, &ask.title, ask.accept.as_deref(), ask.filters, ask.current, done);
    let w = crate::app::new_window(&app, start, None, Some(pick));
    *win.borrow_mut() = Some(w.window.downgrade());
    if open_recent {
        w.open_recent(); // uploads usually want something used lately
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn senders_and_programs() {
        assert_eq!(sender_of("/org/freedesktop/portal/desktop/request/1_42/t123").as_deref(), Some(":1.42"));
        assert_eq!(sender_of("/elsewhere/1_42/t"), None);
        let apps: Vec<String> = crate::sys::PICKER_APPS.iter().map(|s| s.to_string()).collect();
        for exe in ["/opt/brave-bin/brave", "/opt/google/chrome/chrome", "/usr/lib/chromium/chromium", "/usr/share/code/code", "/home/u/.local/opt/antigravity-ide-app/antigravity-ide"] {
            assert!(listed(Path::new(exe), &apps), "{exe}");
        }
        for exe in ["/usr/bin/firefox", "/usr/bin/gimp", "/usr/bin/python3", "/usr/bin/codeblocks", "/usr/bin/brave-sync-helper"] {
            assert!(!listed(Path::new(exe), &apps), "{exe}");
        }
    }

    fn opts(pairs: &[(&str, glib::Variant)]) -> glib::Variant {
        let d = glib::VariantDict::new(None);
        for (k, v) in pairs {
            d.insert_value(k, v);
        }
        d.end()
    }

    fn cstr(s: &str) -> glib::Variant {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        b.to_variant()
    }

    #[test]
    fn requests_decode() {
        let images = ("Images".to_string(), vec![(0u32, "*.png".to_string()), (1u32, "image/jpeg".to_string())]).to_variant();
        let all = ("All files".to_string(), vec![(0u32, "*".to_string())]).to_variant();
        let filters = glib::Variant::array_from_iter_with_type(images.type_(), [images.clone(), all.clone()]);
        let tmp = std::env::temp_dir();
        let o = opts(&[("multiple", true.to_variant()), ("filters", filters), ("current_filter", all.clone()), ("accept_label", "_Upload".to_variant()), ("current_folder", cstr(tmp.to_str().unwrap()))]);
        let a = decode("OpenFile", "gemini.google.com wants to open", &o);
        assert_eq!(a.mode, Mode::Open { multiple: true });
        assert_eq!(a.filters.len(), 2);
        assert_eq!(a.filters[0].globs, vec!["*.png"]);
        assert_eq!(a.filters[0].mimes, vec!["image/jpeg"]);
        assert_eq!(a.current, 1);
        assert_eq!(a.accept.as_deref(), Some("_Upload"));
        assert_eq!(a.folder.as_deref(), Some(tmp.as_path()));

        let d = decode("OpenFile", "", &opts(&[("directory", true.to_variant())]));
        assert_eq!(d.mode, Mode::Folder);
        assert_eq!(d.folder, None);

        let s = decode("SaveFile", "Save", &opts(&[("current_name", "report.pdf".to_variant())]));
        assert_eq!(s.mode, Mode::Save { name: "report.pdf".into() });
        let names = vec![b"a.txt\0".to_vec(), b"b.txt\0".to_vec()].to_variant();
        let m = decode("SaveFiles", "", &opts(&[("files", names)]));
        assert_eq!(m.mode, Mode::SaveFiles { names: vec!["a.txt".into(), "b.txt".into()] });
        // A current filter with no list applies on its own.
        let only = decode("OpenFile", "", &opts(&[("current_filter", images.clone())]));
        assert_eq!(only.filters.len(), 1);
    }

    #[test]
    fn replies() {
        let all = ("All files".to_string(), vec![(0u32, "*".to_string())]).to_variant();
        let ok = reply(Some(&Picked { paths: vec![PathBuf::from("/tmp/a b.txt")], filter: Some(0) }), &[all.clone()]);
        assert_eq!(ok.type_().as_str(), "(ua{sv})");
        assert_eq!(ok.child_value(0).get::<u32>(), Some(0));
        let d = glib::VariantDict::new(Some(&ok.child_value(1)));
        assert_eq!(d.lookup_value("uris", None).and_then(|v| v.get::<Vec<String>>()), Some(vec!["file:///tmp/a%20b.txt".to_string()]));
        assert_eq!(d.lookup_value("current_filter", None), Some(all));
        let no = reply(None, &[]);
        assert_eq!(no.child_value(0).get::<u32>(), Some(1));
    }
}
