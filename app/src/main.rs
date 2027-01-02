#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod daemon;

use std::io::BufRead as _;

#[cfg(target_os = "macos")]
use gpui_kit::component::TITLE_BAR_HEIGHT;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

use switch_hosts_workbench::*;

fn main() {
    // The helpers that `hosts::write_elevated` and the updater start do their
    // work and exit; they must not start the app.
    #[cfg(windows)]
    {
        hosts::run_as_elevated_helper();
        updater::run_update_installer_helper();
    }

    if daemon::is_ui_mode() {
        run_ui();
    } else {
        daemon::run();
    }
}

fn run_ui() {
    let application = gpui_kit::application().with_assets(AppAssets);
    #[cfg(target_os = "macos")]
    application.on_reopen(activate_main_window);
    application.run(|cx| {
        // Closing the last window exits the `--ui` process completely so the OS
        // reclaims all Metal/GPU/CoreText/AppKit memory while the lightweight
        // tray daemon stays resident.
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        // Before any text is laid out; see `register_mono_font`.
        #[cfg(target_os = "macos")]
        macos::register_mono_font(cx);
        let backend: std::sync::Arc<dyn backend::WorkbenchBackend> =
            std::sync::Arc::new(backend::DesktopBackend);
        gpui_kit::init(cx);
        app::init(std::sync::Arc::clone(&backend), cx);
        #[cfg(all(target_os = "macos", debug_assertions))]
        macos::set_dock_icon();
        app::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| {
            daemon::emit_ui_event(daemon::UiToDaemon::QuitAll);
            cx.quit();
        });

        watch_daemon_commands(cx);
        open_main_window(std::sync::Arc::clone(&backend), cx);
        cx.activate(true);
        updater::init(cx);
    });
}

fn watch_daemon_commands(cx: &mut App) {
    let (tx, mut rx) = futures_channel::mpsc::unbounded::<daemon::DaemonToUi>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else {
                break;
            };
            let Some(command) = daemon::DaemonToUi::parse(&line) else {
                continue;
            };
            if tx.unbounded_send(command).is_err() {
                break;
            }
        }
    });
    cx.spawn(async move |cx| {
        while let Ok(command) = rx.recv().await {
            cx.update(|cx| match command {
                daemon::DaemonToUi::Activate => activate_main_window(cx),
                daemon::DaemonToUi::Quit => cx.quit(),
            });
        }
    })
    .detach();
}

fn activate_main_window(cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().next() {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
    cx.activate(true);
}

fn open_main_window(backend: std::sync::Arc<dyn backend::WorkbenchBackend>, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1000.), px(680.)), cx);
    let titlebar = TitlebarOptions {
        title: Some("SwitchHosts Lite".into()),
        #[cfg(target_os = "macos")]
        traffic_light_position: Some(point(
            px(9.),
            px(9.) + (app::TOP_BAR_HEIGHT - TITLE_BAR_HEIGHT) * 0.5,
        )),
        ..TitleBar::title_bar_options()
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(720.), px(480.))),
        titlebar: Some(titlebar),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("switch-hosts-lite".into()),
        focus: true,
        show: true,
        ..TitleBar::window_options()
    };
    let host_options = app::HostOptions {
        on_locale_change: Some(std::rc::Rc::new(|locale, _| {
            app::apply_locale_direct(locale);
            daemon::emit_ui_event(daemon::UiToDaemon::RefreshTray);
        })),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| {
            app::SwitchHostsApp::new_with_backend(
                std::sync::Arc::clone(&backend),
                host_options.clone(),
                window,
                cx,
            )
        });
        let close_view = view.clone();
        window.on_window_should_close(cx, move |_window, cx| {
            close_view.update(cx, |app, cx| app.flush_save(cx));
            true
        });
        view
    })
    .detach_and_log_err(cx);
}
