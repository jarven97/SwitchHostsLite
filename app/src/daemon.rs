//! Lightweight resident tray daemon and IPC protocol for the on-demand `--ui`
//! GPUI window process.
//!
//! Keeping the tray icon and single-instance watcher in a GPUI-free daemon lets
//! closing the main window terminate the UI process completely, releasing all
//! GPU/Metal/CoreText/AppKit memory back to the OS.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use switch_hosts_workbench::tray::{EventLoopProxy, TrayCommand, TrayHost};
use switch_hosts_workbench::{autostart, backend, browser, i18n, settings, singleton, tray};

/// Internal CLI flag that runs the on-demand GPUI window process.
pub const UI_ARG: &str = "--ui";

/// How long the daemon waits for `--ui` to flush pending edits on tray Quit.
const UI_QUIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Commands sent from the parent tray daemon to the `--ui` child over `stdin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonToUi {
    Activate,
    Quit,
}

impl DaemonToUi {
    pub fn as_line(self) -> &'static str {
        match self {
            Self::Activate => "activate\n",
            Self::Quit => "quit\n",
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        match line.trim() {
            "activate" => Some(Self::Activate),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Notifications sent from the `--ui` child to the parent tray daemon over `stdout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiToDaemon {
    RefreshTray,
    QuitAll,
}

impl UiToDaemon {
    pub fn as_line(self) -> &'static str {
        match self {
            Self::RefreshTray => "refresh-tray\n",
            Self::QuitAll => "quit-all\n",
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        match line.trim() {
            "refresh-tray" => Some(Self::RefreshTray),
            "quit-all" => Some(Self::QuitAll),
            _ => None,
        }
    }
}

/// Write a control event from `--ui` to the parent daemon over `stdout`.
pub fn emit_ui_event(event: UiToDaemon) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(event.as_line().as_bytes());
    let _ = stdout.flush();
}

/// Whether this invocation was launched as the on-demand `--ui` window process.
pub fn is_ui_mode() -> bool {
    std::env::args().any(|arg| arg == UI_ARG)
}

enum DaemonEvent {
    Show,
    RefreshTray,
    UiRequestedQuit(u64),
    UiExited { generation: u64 },
    Quit,
}

struct UiSession {
    generation: u64,
    stdin: ChildStdin,
    exited_rx: mpsc::Receiver<()>,
}

impl UiSession {
    fn send(&mut self, command: DaemonToUi) -> std::io::Result<()> {
        self.stdin.write_all(command.as_line().as_bytes())?;
        self.stdin.flush()
    }
}

struct DaemonState {
    _watch: singleton::WatchGuard,
    tray: Option<TrayHost>,
    ui: Option<UiSession>,
    next_generation: u64,
    quit_on_ui_exit: bool,
}

impl DaemonState {
    fn show_ui(&mut self, proxy: &EventLoopProxy<DaemonEvent>) {
        if let Some(session) = self.ui.as_mut() {
            if session.send(DaemonToUi::Activate).is_ok() {
                return;
            }
            self.ui = None;
        }
        if let Err(err) = self.spawn_ui(proxy) {
            eprintln!("failed to launch UI process: {err:#}");
            if self.tray.is_none() {
                proxy.quit();
            }
        }
    }

    fn spawn_ui(&mut self, proxy: &EventLoopProxy<DaemonEvent>) -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let mut child = Command::new(exe)
            .arg(UI_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("missing UI child stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("missing UI child stdout"))?;

        let generation = self.next_generation;
        self.next_generation += 1;

        let reader_proxy = proxy.clone();
        let stdout_thread = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                match UiToDaemon::parse(&line) {
                    Some(UiToDaemon::RefreshTray) => reader_proxy.send(DaemonEvent::RefreshTray),
                    Some(UiToDaemon::QuitAll) => {
                        reader_proxy.send(DaemonEvent::UiRequestedQuit(generation));
                    }
                    None => {}
                }
            }
        });

        let (exited_tx, exited_rx) = mpsc::channel();
        let waiter_proxy = proxy.clone();
        std::thread::spawn(move || {
            let _ = child.wait();
            // Join the stdout reader before posting `UiExited` so any final
            // `QuitAll` line is always processed first.
            let _ = stdout_thread.join();
            let _ = exited_tx.send(());
            waiter_proxy.send(DaemonEvent::UiExited { generation });
        });

        self.ui = Some(UiSession {
            generation,
            stdin,
            exited_rx,
        });
        Ok(())
    }

    fn shutdown(&mut self, proxy: &EventLoopProxy<DaemonEvent>) {
        if let Some(mut session) = self.ui.take() {
            let _ = session.send(DaemonToUi::Quit);
            drop(session.stdin);
            let _ = session.exited_rx.recv_timeout(UI_QUIT_TIMEOUT);
        }
        proxy.quit();
    }
}

fn apply_daemon_locale(desktop: &backend::DesktopBackend) {
    let loaded = settings::Settings::load(desktop);
    loaded
        .language
        .lang()
        .unwrap_or_else(|| i18n::Lang::system(desktop))
        .apply();
}

/// Entry point for the resident tray daemon process (default mode without `--ui`).
pub fn run() {
    let _instance = match singleton::acquire() {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(err) => {
            eprintln!("failed to acquire app instance lock: {err:#}");
            std::process::exit(1);
        }
    };

    let desktop = backend::DesktopBackend;
    let initial_settings = settings::Settings::load(&desktop);
    apply_daemon_locale(&desktop);
    if initial_settings.launch_at_login {
        autostart::repair();
    }
    browser::clean_stale(&std::env::temp_dir());

    let start_hidden = tray::initially_hidden(
        autostart::launched_from_login(),
        initial_settings.start_in_tray,
    );

    tray::run_event_loop(
        |proxy| proxy.send(DaemonEvent::Show),
        |proxy| {
            let tray_proxy = proxy.clone();
            let tray = match TrayHost::new(move |command| match command {
                TrayCommand::Show => tray_proxy.send(DaemonEvent::Show),
                TrayCommand::Quit => tray_proxy.send(DaemonEvent::Quit),
            }) {
                Ok(tray) => Some(tray),
                Err(err) => {
                    eprintln!("tray icon unavailable: {err:#}");
                    None
                }
            };

            let show_proxy = proxy.clone();
            let quit_proxy = proxy.clone();
            let watch = singleton::watch(
                move || show_proxy.send(DaemonEvent::Show),
                move || quit_proxy.send(DaemonEvent::Quit),
            );

            // If no tray host is available, open the window immediately and
            // exit when it closes so the app is never stranded headless.
            let quit_on_ui_exit = tray.is_none();
            if !start_hidden || quit_on_ui_exit {
                proxy.send(DaemonEvent::Show);
            }

            DaemonState {
                _watch: watch,
                tray,
                ui: None,
                next_generation: 1,
                quit_on_ui_exit,
            }
        },
        move |state, event, proxy| match event {
            DaemonEvent::Show => state.show_ui(proxy),
            DaemonEvent::RefreshTray => {
                apply_daemon_locale(&desktop);
                if let Some(tray) = &state.tray {
                    tray.refresh();
                }
            }
            DaemonEvent::UiRequestedQuit(generation) => {
                if state.ui.as_ref().is_some_and(|u| u.generation == generation) {
                    state.quit_on_ui_exit = true;
                }
            }
            DaemonEvent::UiExited { generation } => {
                if state.ui.as_ref().is_some_and(|u| u.generation == generation) {
                    state.ui = None;
                    if state.quit_on_ui_exit {
                        proxy.quit();
                    }
                }
            }
            DaemonEvent::Quit => state.shutdown(proxy),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_to_ui_protocol_round_trips() {
        for command in [DaemonToUi::Activate, DaemonToUi::Quit] {
            assert_eq!(DaemonToUi::parse(command.as_line()), Some(command));
        }
        assert_eq!(DaemonToUi::parse("  activate \r\n"), Some(DaemonToUi::Activate));
        assert_eq!(DaemonToUi::parse("unknown"), None);
        assert_eq!(DaemonToUi::parse(""), None);
    }

    #[test]
    fn ui_to_daemon_protocol_round_trips() {
        for event in [UiToDaemon::RefreshTray, UiToDaemon::QuitAll] {
            assert_eq!(UiToDaemon::parse(event.as_line()), Some(event));
        }
        assert_eq!(
            UiToDaemon::parse(" refresh-tray \r\n"),
            Some(UiToDaemon::RefreshTray)
        );
        assert_eq!(UiToDaemon::parse("quit-all\n"), Some(UiToDaemon::QuitAll));
        assert_eq!(UiToDaemon::parse("noop"), None);
    }
}
