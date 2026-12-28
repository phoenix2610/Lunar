mod app;
mod archive;
mod convert;
mod iconic;
mod dialogs;
mod draw;
mod fileops;
mod input;
mod media;
mod media_process;
mod model;
mod paint;
mod picker;
mod portal;
mod sys;
mod term;
mod theme;
mod update;
mod win;

use std::cell::Cell;
use std::time::Duration;

thread_local! {
    static TRIM_PENDING: Cell<bool> = const { Cell::new(false) };
}

pub fn trim_soon() {
    if TRIM_PENDING.with(|p| p.replace(true)) {
        return;
    }
    gtk::glib::timeout_add_local_once(Duration::from_millis(1500), || {
        TRIM_PENDING.with(|p| p.set(false));
        unsafe {
            libc::malloc_trim(0);
        }
    });
}

fn main() -> gtk::glib::ExitCode {
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    gtk::glib::set_prgname(Some("lunar"));
    app::run()
}
