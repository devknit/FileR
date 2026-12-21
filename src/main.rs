#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod background;
mod bookmarks;
mod columns;
mod commands;
mod csv;
mod event_target;
mod exec;
mod folder_stats;
mod gdrive_desktop;
mod fsutil;
mod i18n;
mod icons;
mod explorer_menu;
mod input;
mod inspector;
mod markdown;
mod instance;
mod layout;
mod listing;
mod ops;
mod overlay;
mod palette;
mod persist;
mod pdf;
mod platform;
mod probe;
mod psd;
mod render;
mod repaint;
mod settings;
mod shell;
mod shell_block;
mod shell_menu;
mod tab;
#[cfg(test)]
mod ui_tests;
/// One lock for what the tests share across the whole process: shell
/// extensions (not safe to load from several test threads at once), the
/// saved folder views, the language and the config files kept in memory.
/// Separate locks let a test change one of them under another holding its
/// own (an app's frame remembering a folder's view, an app started setting
/// the language back).
#[cfg(test)]
pub static SHELL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    crash_reporter();
    SHELL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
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
mod scheme;
mod svg;
mod theme;
mod ui_chrome;
mod ui_panel;
mod ui_popups;
mod update;
mod video;
mod views;
mod widgets;
mod win;
mod wins;

use std::path::PathBuf;

/// Loads the saved folder views. The first time, the folders whose sort was
/// remembered before become folders with a saved view, and the columns
/// shown so far become the default view.
fn load_views(state: &settings::State) {
    let default = state.default_view.clone().or_else(|| {
        if state.column_order.is_none() && state.column_widths.is_none() {
            return None;
        }
        let mut v = views::View::default();
        if let Some(o) = state.column_order.clone().filter(|o| columns::valid_order(o)) {
            v.columns = o;
        }
        if let Some(w) = &state.column_widths {
            v.widths = columns::widths_from(w).to_vec();
        }
        Some(v)
    });
    let default = views::chosen_default(default).map(|mut d| {
        d.widths = columns::widths_from(&d.widths).to_vec();
        d
    });
    let base = default.clone().unwrap_or_default();
    let mut saved = state.saved_views.clone();
    if saved.is_empty() {
        for (k, old) in &state.folder_views {
            let view = views::View { sort: old.sort, ascending: old.ascending, order: old.order, ..base.clone() };
            saved.insert(k.clone(), (PathBuf::from(k), views::Saved { view, recursive: false }));
        }
    }
    views::load(&saved, default);
}

/// Turns off egui's own keys that would act on the whole app. Ctrl+Plus,
/// Ctrl+Minus, Ctrl+Equals and Ctrl+0 left over by a popup or a text field
/// would otherwise zoom every window (FileR changes its font size instead,
/// and keeps the window size in pixels at a zoom of 1).
fn configure_egui(ctx: &egui::Context) {
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

/// The window icon (the same picture as the executable's).
pub fn app_icon() -> std::sync::Arc<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/filer.png")).map(|i| i.to_rgba8());
    std::sync::Arc::new(match img {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    })
}

fn main() -> eframe::Result {
    // Started by FileR to draw its pictures (see `render`): nothing else
    // (no window, no session, no other FileR asked).
    if std::env::args_os().nth(1).is_some_and(|a| a == render::WORKER_ARG) {
        std::process::exit(render::serve());
    }
    // Started by FileR to play a video in the inspector (see `render::play`).
    if std::env::args_os().nth(1).is_some_and(|a| a == render::play::PLAY_ARG) {
        std::process::exit(render::play::serve());
    }
    platform::init_process();
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let (request, wait, handed) = instance::parse_args(&args, fsutil::is_folder);
    // Restarting after an update: the pipe handed over (see
    // `instance::PIPE_ARG`), served once the old version has ended.
    let handed = if handed { instance::handed_pipe() } else { None };
    let ended = wait.is_none_or(|pid| instance::wait_for_exit(pid, 15_000));
    let mut server = handed.and_then(|h| instance::take_over(h, ended));
    // A FileR already running takes the request (brings its window forward,
    // opens a new window) instead of a second one opening the same session.
    for _ in 0..5 {
        if server.is_some() {
            break;
        }
        server = instance::claim();
        if server.is_some() {
            break;
        }
        if instance::forward(&request) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    update::remove_leftovers();
    // What a FileR ended in the middle of a drop's job held (#595).
    shell::remove_held_leftovers();

    let opts = settings::Options::load();
    shell_block::configure(&opts.ignored_shell_extensions, opts.load_work_folders_extension);
    commands::set_user_keys(&opts.key_bindings);
    let mut state = settings::State::load();
    // Bookmarks from before folders existed become the top level of the tree.
    if state.bookmark_tree.is_none() {
        state.bookmark_tree = Some(state.bookmarks.iter().cloned().map(|p| bookmarks::Bm::Path(bookmarks::Link::new(p))).collect());
    }
    load_views(&state);
    i18n::init(settings::config_dir().map(|d| d.join("locales")));
    scheme::init(settings::config_dir().map(|d| d.join("themes")));
    i18n::set_language(&opts.language);

    let start = match request {
        instance::Request::Open(p) => Some(p),
        _ => None,
    };
    instance::set_jump_list(i18n::tr("taskbar.new_window"));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FileR")
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([520.0, 320.0])
            .with_decorations(false)
            .with_resizable(true)
            // Drops are FileR's own (see `shell::accept_drops`).
            .with_drag_and_drop(false)
            .with_icon(app_icon()),
        // The keys the IME takes are its alone (see `platform::ime_takes`).
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::windows::EventLoopBuilderExtWindows;
            builder.with_msg_hook(platform::ime_takes);
        })),
        ..Default::default()
    };
    // Back where it was when last closed, if that is still on a screen:
    // created near there, then moved in pixels before it shows (see
    // `wins::Place`), and maximized there.
    let mut options = options;
    // Saved by an older version (in points): placed by egui as it did.
    let scale = platform::primary_scale();
    // Maximized by the app while still hidden (see `platform::maximize_hidden`).
    let mut place = (None, false);
    if let Some(g) = state.window.filter(|g| g.size[0] >= 200.0 && g.size[1] >= 150.0) {
        match g.restore_at() {
            settings::RestoreAt::Pixels(px) if platform::on_a_monitor(px, g.size) => {
                let at = wins::Place::at(px);
                options.viewport = options.viewport.with_position(at.create_at(scale)).with_inner_size(g.size);
                place = (Some(px), g.maximized);
            }
            settings::RestoreAt::Points(p) if platform::on_a_monitor(settings::points_to_px(p, scale), g.size) => {
                options.viewport = options.viewport.with_position(p).with_inner_size(g.size);
                place = (None, g.maximized);
            }
            _ => {}
        }
    }
    // OLE for the windows' thread, which winit no longer initializes, not
    // taking the drops.
    shell::ole_init();

    eframe::run_native(
        "FileR",
        options,
        Box::new(move |cc| {
            configure_egui(&cc.egui_ctx);
            // winit's window for the thread's events, made with the event
            // loop: asked to close, it closes FileR's windows (#531).
            event_target::guard();
            Ok(Box::new(app::App::new(cc, opts, state, start, server, place)))
        }),
    )
}

#[cfg(test)]
mod egui_options_tests {
    use egui::{Event, Key, Modifiers, RawInput};

    fn press(ctx: &egui::Context, key: Key) {
        let input = RawInput {
            events: vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }],
            modifiers: Modifiers::COMMAND,
            ..Default::default()
        };
        let _ = ctx.run(input, |_| {});
        let _ = ctx.run(RawInput::default(), |_| {});
    }

    /// Ctrl+Plus and the like that no one took leave egui's zoom alone (#389).
    #[test]
    fn zoom_keys_left_over_do_not_zoom_the_ui() {
        let ctx = egui::Context::default();
        super::configure_egui(&ctx);
        for key in [Key::Plus, Key::Equals, Key::Minus, Key::Minus, Key::Num0] {
            press(&ctx, key);
            assert_eq!(ctx.zoom_factor(), 1.0, "{key:?}");
            assert_eq!(ctx.pixels_per_point(), 1.0, "{key:?}");
        }
    }
}
