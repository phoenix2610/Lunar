
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::model::{self, file_name, parent};
use crate::sys;
use crate::win::{self, Win};

const FM1_XML: &str = r#"<node><interface name="org.freedesktop.FileManager1">
  <method name="ShowFolders"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  <method name="ShowItems"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  <method name="ShowItemProperties"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
</interface></node>"#;

thread_local! {
    static APP: RefCell<Option<gtk::Application>> = const { RefCell::new(None) };
    static SERVICE: RefCell<bool> = const { RefCell::new(false) };
    static SERVICE_HOLD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static PICK: RefCell<Option<(PathBuf, PathBuf)>> = const { RefCell::new(None) };
}

fn bytes_arg(v: &glib::Variant) -> Option<PathBuf> {
    let b = v.data();
    let b: Vec<u8> = b.iter().copied().take_while(|c| *c != 0).collect();
    (!b.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from(String::from_utf8_lossy(&b).into_owned())))
}

pub fn run() -> glib::ExitCode {
    crate::portal::own_name(); // first: see the note there
    let app = gtk::Application::new(Some("org.lunar.Lunar"), gio::ApplicationFlags::HANDLES_OPEN);
    app.add_main_option("service", glib::Char::from(0), glib::OptionFlags::NONE, glib::OptionArg::None, "Run in the background, answering org.freedesktop.FileManager1", None);
    app.add_main_option(
        "pick-folder",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::Filename,
        "Ask for a folder: write the chosen path (or nothing, if cancelled) to FILE",
        Some("FILE"),
    );
    app.add_main_option("pick-start", glib::Char::from(0), glib::OptionFlags::NONE, glib::OptionArg::Filename, "Folder the picker starts in (with --pick-folder)", Some("DIR"));

    app.connect_handle_local_options(|app, opts| {
        if opts.contains("service") {
            let _ = app.register(None::<&gio::Cancellable>);
            if app.is_remote() {
                return 0;
            }
            SERVICE.with(|s| *s.borrow_mut() = true);
        }
        if let Some(out) = opts.lookup_value("pick-folder", None).as_ref().and_then(bytes_arg) {
            let start = opts.lookup_value("pick-start", None).as_ref().and_then(bytes_arg).unwrap_or_else(model::home);
            let _ = app.register(None::<&gio::Cancellable>);
            if app.is_remote() {
                let v = (out.display().to_string(), start.display().to_string()).to_variant();
                app.activate_action("pick-folder", Some(&v));
                return 0;
            }
            PICK.with(|p| *p.borrow_mut() = Some((out, start)));
        }
        -1
    });

    app.connect_startup(|app| {
        APP.with(|a| *a.borrow_mut() = Some(app.clone()));
        let css = gtk::CssProvider::new();
        let _ = css.load_from_data(crate::theme::css().as_bytes());
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(&screen, &css, gtk::STYLE_PROVIDER_PRIORITY_USER);
        }
        if let Some(s) = gtk::Settings::default() {
            s.set_gtk_application_prefer_dark_theme(true);
        }
        own_file_manager_name();
        let act = gio::SimpleAction::new("pick-folder", Some(glib::VariantTy::new("(ss)").unwrap()));
        let a = app.clone();
        act.connect_activate(move |_, v| {
            if let Some((out, start)) = v.and_then(|v| v.get::<(String, String)>()) {
                open_picker(&a, PathBuf::from(out), PathBuf::from(start));
            }
        });
        app.add_action(&act);
        win::install_job_handlers(app);
        sys::import_legacy_actions();
        quit_cleanly_on_signals(app);
        std::thread::spawn(crate::convert::sweep_stale);
    });

    app.connect_activate(|app| {
        if let Some((out, start)) = PICK.with(|p| p.borrow_mut().take()) {
            open_picker(app, out, start);
            return;
        }
        if SERVICE.with(|s| std::mem::take(&mut *s.borrow_mut())) {
            SERVICE_HOLD.with(|h| *h.borrow_mut() = Some(app.hold()));
            glib::timeout_add_seconds_local_once(30, || {
                SERVICE_HOLD.with(|h| h.borrow_mut().take());
            });
            return;
        }
        new_window(app, model::home(), None, None);
    });

    app.connect_open(|app, files, _hint| {
        for f in files {
            let arg = f.path().map(|p| p.display().to_string()).unwrap_or_else(|| f.uri().to_string());
            let (folder, sel) = sys::start_for(&arg);
            new_window(app, folder, sel, None);
        }
    });

    app.run()
}

/// SIGTERM / SIGINT / SIGHUP (logout, `kill`, Ctrl+C in a terminal) cancel running jobs and quit
/// once they've stopped, so conversions remove their work folders and kill their tools. Jobs get a
/// few seconds; a second signal quits at once (the next start sweeps whatever is left).
fn quit_cleanly_on_signals(app: &gtk::Application) {
    thread_local! {
        static STOPPING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let app = app.clone();
        glib::unix_signal_add_local(sig, move || {
            if STOPPING.with(|s| s.replace(true)) {
                std::process::exit(128 + sig);
            }
            crate::fileops::cancel_all();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let app = app.clone();
            glib::timeout_add_local(Duration::from_millis(50), move || {
                if crate::fileops::any_running() && std::time::Instant::now() < deadline {
                    return glib::ControlFlow::Continue;
                }
                app.quit();
                glib::ControlFlow::Break
            });
            glib::ControlFlow::Continue
        });
    }
}

pub fn app() -> Option<gtk::Application> {
    APP.with(|a| a.borrow().clone())
}

/// `--pick-folder FILE`: choose a folder and write its path to FILE (nothing, if cancelled).
fn open_picker(app: &gtk::Application, out: PathBuf, start: PathBuf) {
    let start = if start.is_dir() { start } else { model::home() };
    let done = Box::new(move |picked: Option<crate::picker::Picked>| {
        let text = picked.and_then(|p| p.paths.into_iter().next()).map(|p| p.display().to_string()).unwrap_or_default();
        let tmp = PathBuf::from(format!("{}.tmp", out.display()));
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &out);
        }
    });
    let pick = crate::picker::Pick::new(crate::picker::Mode::Folder, "Choose a folder to open in cide", Some("Choose"), vec![], 0, done);
    new_window(app, start, None, Some(pick));
}

pub fn new_window(app: &gtk::Application, folder: PathBuf, select: Option<String>, pick: Option<Rc<crate::picker::Pick>>) -> Rc<Win> {
    let w = Win::new(app, (folder, select), pick);
    SERVICE_HOLD.with(|h| h.borrow_mut().take());
    w.window.present();
    crate::update::check_on_launch();
    w
}

fn own_file_manager_name() {
    gio::bus_own_name(
        gio::BusType::Session,
        "org.freedesktop.FileManager1",
        gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
        |_, _| {},
        |conn, _| {
            let Ok(node) = gio::DBusNodeInfo::for_xml(FM1_XML) else { return };
            let Some(iface) = node.lookup_interface("org.freedesktop.FileManager1") else { return };
            let _ = conn.register_object(
                "/org/freedesktop/FileManager1",
                &iface,
                |_c, _sender, _path, _iface, method, params, inv| {
                    let uris = params.get::<(Vec<String>, String)>().map(|p| p.0).unwrap_or_default();
                    let method = method.to_string();
                    glib::idle_add_once(move || fm1_open(&method, uris));
                    inv.return_value(None);
                },
                |_c, _s, _p, _i, _n| ().to_variant(),
                |_c, _s, _p, _i, _n, _v| false,
            );
        },
        |_, _| {},
    );
}

fn fm1_open(method: &str, uris: Vec<String>) {
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    let paths: Vec<PathBuf> = uris.iter().filter_map(|u| gio::File::for_uri(u).path()).collect();
    match method {
        "ShowFolders" => {
            for p in paths {
                let (folder, sel) = if p.is_dir() { sys::start_for(&p.display().to_string()) } else { (parent(&p), None) };
                new_window(&app, folder, sel, None);
            }
        }
        "ShowItems" => {
            let mut seen = std::collections::HashSet::new();
            for p in paths {
                if seen.insert(parent(&p)) {
                    new_window(&app, parent(&p), Some(file_name(&p)), None);
                }
            }
        }
        "ShowItemProperties" if !paths.is_empty() => {
            let parent_win = app.active_window();
            crate::dialogs::properties(parent_win.as_ref(), &paths, None, sys::best_app_id);
        }
        _ => {}
    }
    let _ = Duration::ZERO;
}
