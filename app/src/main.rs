#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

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

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let _instance = match singleton::acquire() {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(err) => {
            eprintln!("failed to acquire app instance lock: {err:#}");
            std::process::exit(1);
        }
    };

    let application = gpui_kit::application().with_assets(AppAssets);
    // A hidden app is restored as a normal Dock app from the tray menu.
    #[cfg(target_os = "macos")]
    application.on_reopen(tray::show);
    application.run(|cx| {
        // Default on macOS is to keep running with no windows, which leaves the Dock icon.
        #[cfg(target_os = "macos")]
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        // Before any text is laid out; see `register_mono_font`.
        #[cfg(target_os = "macos")]
        macos::register_mono_font(cx);
        let backend: std::sync::Arc<dyn backend::WorkbenchBackend> =
            std::sync::Arc::new(backend::DesktopBackend);
        gpui_kit::init(cx);
        themes::load(&*backend, cx);
        app::init(std::sync::Arc::clone(&backend), cx);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        singleton::watch(cx);
        // Started by the login item with "start in tray" on: keep the
        // window closed and, on macOS, drop the Dock tile from the start.
        #[cfg(any(target_os = "macos", windows))]
        let start_hidden = tray::initially_hidden(
            autostart::launched_from_login(),
            settings::Settings::global(cx).start_in_tray,
        );
        #[cfg(not(any(target_os = "macos", windows)))]
        let start_hidden = false;
        #[cfg(target_os = "macos")]
        if start_hidden {
            tray::enter_accessory();
        }
        #[cfg(all(target_os = "macos", debug_assertions))]
        macos::set_dock_icon();
        app::bind_keys(cx);
        browser::clean_stale(&std::env::temp_dir());
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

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
            focus: !start_hidden,
            show: !start_hidden,
            ..TitleBar::window_options()
        };
        let backend = std::sync::Arc::clone(&backend);
        gpui_kit::open_window(options, cx, move |window, cx| {
            #[cfg(any(target_os = "macos", windows))]
            window.on_window_should_close(cx, |window, cx| {
                tray::hide(window, cx);
                false
            });
            #[cfg(any(target_os = "macos", windows))]
            tray::init(window, cx);
            cx.new(|cx| {
                app::SwitchHostsApp::new_with_backend(
                    std::sync::Arc::clone(&backend),
                    app::HostOptions::default(),
                    window,
                    cx,
                )
            })
        })
        .detach_and_log_err(cx);
        if !start_hidden {
            cx.activate(true);
        }
        updater::init(cx);
    });
}
