#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod columns;
mod commands;
mod folder_stats;
mod fsutil;
mod i18n;
mod icons;
mod inspector;
mod layout;
mod ops;
mod palette;
mod platform;
mod settings;
mod shell;
mod shell_block;
mod shell_menu;
mod tab;
#[cfg(test)]
mod ui_tests;
/// Shell extensions are not safe to load from several test threads at once.
#[cfg(test)]
pub static SHELL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The saved folder views are shared by the whole process.
#[cfg(test)]
static VIEWS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
pub fn views_test_lock() -> std::sync::MutexGuard<'static, ()> {
    VIEWS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
#[cfg(test)]
pub fn crash_reporter() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AddVectoredExceptionHandler(first: u32, handler: Option<unsafe extern "system" fn(*mut *mut u32) -> i32>) -> *mut u8;
        fn GetModuleHandleExW(flags: u32, addr: *const u8, out: *mut isize) -> i32;
        fn GetModuleFileNameW(m: isize, buf: *mut u16, n: u32) -> u32;
        fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut *const u8, hash: *mut u32) -> u16;
    }
    fn module_of(addr: *const u8) -> String {
        let mut h = 0isize;
        let mut buf = [0u16; 260];
        unsafe {
            if GetModuleHandleExW(4 | 2, addr, &mut h) == 0 {
                return "?".into();
            }
            let n = GetModuleFileNameW(h, buf.as_mut_ptr(), 260);
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }
    unsafe extern "system" fn handler(info: *mut *mut u32) -> i32 {
        let code = unsafe { **info };
        if code as u32 == 0xC0000005 {
            let rec = unsafe { *info } as *const u8;
            let at = unsafe { *(rec.add(16) as *const *const u8) };
            eprintln!("AV MODULE {} at {:?}", module_of(at), at);
            let mut frames = [std::ptr::null::<u8>(); 32];
            let n = unsafe { RtlCaptureStackBackTrace(0, 32, frames.as_mut_ptr(), std::ptr::null_mut()) };
            for f in &frames[..n as usize] {
                eprintln!("AV FRAME {} {:?}", module_of(*f), f);
            }
            eprintln!("ACCESS VIOLATION on {:?}
{}", std::thread::current().name(), std::backtrace::Backtrace::force_capture());
        }
        0
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        AddVectoredExceptionHandler(1, Some(handler));
    });
}
mod textload;
mod theme;
mod ui_chrome;
mod ui_panel;
mod ui_popups;
mod views;
mod widgets;
mod wins;

use std::path::PathBuf;

/// Loads the saved folder views. The first time, the folders whose sort was
/// remembered before become folders with a saved view, and the columns
/// shown so far become the default view.
fn load_views(state: &settings::State) {
    let mut default = state.default_view.clone().unwrap_or_else(|| {
        let mut v = views::View::default();
        if let Some(o) = state.column_order.clone().filter(|o| columns::valid_order(o)) {
            v.columns = o;
        }
        if let Some(w) = &state.column_widths {
            v.widths = columns::widths_from(w).to_vec();
        }
        v
    });
    default.widths = columns::widths_from(&default.widths).to_vec();
    let mut saved = state.saved_views.clone();
    if saved.is_empty() {
        for (k, old) in &state.folder_views {
            let view = views::View { sort: old.sort, ascending: old.ascending, order: old.order, ..default.clone() };
            saved.insert(k.clone(), (PathBuf::from(k), views::Saved { view, recursive: false }));
        }
    }
    views::load(&saved, Some(default));
}

fn main() -> eframe::Result {
    platform::init_process();

    let opts = settings::Options::load();
    shell_block::configure(&opts.ignored_shell_extensions);
    let state = settings::State::load();
    load_views(&state);
    i18n::init(settings::config_dir().map(|d| d.join("locales")));
    i18n::set_language(&opts.language);

    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let start = args.get(1).map(PathBuf::from).filter(|p| p.is_dir());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FileR")
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([520.0, 320.0])
            .with_decorations(false)
            .with_resizable(true)
            .with_drag_and_drop(true),
        ..Default::default()
    };


    eframe::run_native(
        "FileR",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, opts, state, start)))),
    )
}
