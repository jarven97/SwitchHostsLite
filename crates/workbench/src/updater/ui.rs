use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    notification::Notification,
    progress::Progress,
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Global, InteractiveElement as _, ParentElement as _, Styled as _, Window, div, px};
use rust_i18n::t;

use super::download::{
    Cancelled, download, fetch_manifest, remove_stale_update_dirs, resolve_source, work_dir,
};
use super::install::remove_leftovers;
use super::version::{
    due, evaluate, is_configured, is_trusted_release_page_url, needs_confirm, platform_key,
    url_file_name,
};
use super::{CURRENT_VERSION, PROGRESS_INTERVAL, Release, STARTUP_DELAY, Source};
use crate::i18n::{Localize as _, LocalizedError, error_text};
use crate::settings::Settings;

#[derive(Default)]
struct UpdateState {
    checking: bool,
    confirming: bool,
    job: Option<Job>,
}

impl Global for UpdateState {}

struct Job {
    downloaded: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
    phase: Phase,
    archive: PathBuf,
    /// Scratch directory holding the archive; `None` when it was saved
    /// straight into the folder the user picked on macOS/Linux.
    #[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(dead_code))]
    work: Option<PathBuf>,
    #[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(dead_code))]
    version: String,
    #[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(dead_code))]
    sha256: String,
}

enum Phase {
    Downloading,
    /// Downloaded and verified, waiting for the user's install/reveal click.
    Ready,
    #[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(dead_code))]
    Installing,
    Failed(String),
}

impl Job {
    /// A finished download only counts while its package is still on disk.
    fn ready(&self) -> bool {
        matches!(self.phase, Phase::Ready) && self.archive.exists()
    }
}

impl UpdateState {
    fn busy(&self) -> bool {
        matches!(&self.job, Some(job) if matches!(job.phase, Phase::Downloading | Phase::Installing))
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Run `f` with the active window, or any window.
fn with_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App)) {
    let Some(handle) = cx.active_window().or_else(|| cx.windows().into_iter().next()) else {
        return;
    };
    handle.update(cx, |_, window, cx| f(window, cx)).ok();
}

fn notify(note: Notification, cx: &mut App) {
    with_window(cx, |window, cx| window.push_notification(note.id::<UpdateState>(), cx));
}

/// Clean up after a previous update and schedule the automatic check.
pub fn init(cx: &mut App) {
    cx.set_global(UpdateState::default());
    cx.spawn(async move |cx| {
        cx.background_executor().timer(STARTUP_DELAY).await;
        cx.background_executor()
            .spawn(async {
                remove_leftovers();
                remove_stale_update_dirs();
            })
            .await;
        cx.update(|cx| {
            let settings = Settings::global(cx);
            if settings.check_updates && due(settings.last_update_check, now()) && is_configured() {
                check(false, cx);
            }
        });
    })
    .detach();
}

/// Look for a newer release. A manual check reports every outcome; an
/// automatic one only a found update.
pub fn check(manual: bool, cx: &mut App) {
    if !is_configured() {
        if manual {
            notify(Notification::warning(t!("update_not_configured")), cx);
        }
        return;
    }
    let state = cx.default_global::<UpdateState>();
    if state.checking || state.busy() {
        return;
    }
    state.checking = true;
    Settings::update(cx, |s| s.last_update_check = Some(now()));
    if manual {
        notify(Notification::info(t!("update_checking")), cx);
    }

    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                let source = resolve_source()?;
                let manifest = fetch_manifest(&source.manifest_url)?;
                anyhow::Ok((source, manifest))
            })
            .await;
        cx.update(|cx| {
            cx.default_global::<UpdateState>().checking = false;
            match result.map(|(source, manifest)| (source, evaluate(manifest, CURRENT_VERSION, &platform_key()))) {
                Ok((source, Some(release))) if manual => open_dialog(Rc::new(release), source, cx),
                Ok((source, Some(release))) => notify_available(Rc::new(release), source, cx),
                Ok((_, None)) if manual => {
                    notify(Notification::success(t!("up_to_date", version = CURRENT_VERSION)), cx);
                }
                Ok((_, None)) => {}
                Err(err) if manual => {
                    notify(Notification::error(t!("update_check_failed", error = error_text(&err))), cx);
                }
                Err(err) => eprintln!("update check failed: {err:#}"),
            }
        });
    })
    .detach();
}

fn notify_available(release: Rc<Release>, source: Source, cx: &mut App) {
    let note = Notification::info(t!("update_available", version = release.version)).action(move |_, _, cx| {
        let (release, source, note) = (release.clone(), source.clone(), cx.entity());
        Button::new("update-view")
            .primary()
            .label(t!("update_view"))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                note.update(cx, |note, cx| note.dismiss(window, cx));
                open_dialog(release.clone(), source.clone(), cx);
            })
    });
    notify(note, cx);
}

/// Stop a running download, or forget a failed update.
fn dismiss_job(cx: &mut App) {
    let state = cx.default_global::<UpdateState>();
    match &state.job {
        Some(job) if matches!(job.phase, Phase::Downloading) => job.cancel.store(true, Ordering::Relaxed),
        Some(job) if matches!(job.phase, Phase::Failed(_)) => state.job = None,
        _ => {}
    }
}

fn format_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.)
}

fn open_dialog(release: Rc<Release>, source: Source, cx: &mut App) {
    if cx
        .default_global::<UpdateState>()
        .job
        .as_ref()
        .is_some_and(|job| matches!(job.phase, Phase::Failed(_)))
    {
        cx.global_mut::<UpdateState>().job = None;
    }
    cx.default_global::<UpdateState>().confirming = false;
    with_window(cx, move |window, cx| {
        window.open_dialog(cx, move |dialog, _, cx| {
            let theme = cx.theme();
            let (muted, muted_bg, border, danger, warning, success) = (
                theme.muted_foreground,
                theme.muted,
                theme.border,
                theme.danger,
                theme.warning,
                theme.success,
            );
            let state = cx.global::<UpdateState>();
            let busy = state.busy();
            let confirming = state.confirming;
            let ask_confirm = needs_confirm(CURRENT_VERSION, &release.version);
            // A job left over from an older release is not this dialog's download.
            let job = state.job.as_ref().filter(|job| job.version == release.version);
            let status = match job {
                Some(job) => match &job.phase {
                    Phase::Downloading => {
                        let done = job.downloaded.load(Ordering::Relaxed);
                        let percent = done as f32 * 100. / job.total.max(1) as f32;
                        let label = t!("update_downloading", done = format_mb(done), total = format_mb(job.total));
                        v_flex()
                            .gap_1()
                            .child(Progress::new("update-progress").value(percent))
                            .child(div().text_xs().text_color(muted).child(label))
                    }
                    Phase::Installing => v_flex()
                        .gap_1()
                        .child(Progress::new("update-progress").loading(true))
                        .child(div().text_xs().text_color(muted).child(t!("update_installing"))),
                    Phase::Ready => {
                        if job.ready() {
                            let name = job.archive.file_name().unwrap_or_default().to_string_lossy().to_string();
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(success)
                                        .child(t!("update_downloaded", name = name.clone())),
                                )
                                .when(cfg!(target_os = "macos"), |this| {
                                    this.child(div().text_xs().text_color(muted).child(t!("update_manual_hint")))
                                })
                                .when(cfg!(target_os = "linux"), |this| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(t!("update_manual_hint_linux", name = name)),
                                    )
                                })
                        } else {
                            v_flex().text_sm().text_color(muted).child(t!("update_package_gone"))
                        }
                    }
                    Phase::Failed(message) => v_flex()
                        .text_sm()
                        .text_color(danger)
                        .child(t!("update_failed", error = message)),
                },
                None if release.asset.is_none() => v_flex()
                    .text_sm()
                    .text_color(muted)
                    .child(t!("err_update_no_asset")),
                None => v_flex(),
            };
            let notes = if release.notes.is_empty() {
                t!("update_no_notes").to_string()
            } else {
                release.notes.clone()
            };

            let page_url = source.page_url.clone();
            let update_release = release.clone();
            let ready = job.is_some_and(Job::ready);
            let ready_button = {
                #[cfg(target_os = "macos")]
                {
                    Button::new("update-ready")
                        .primary()
                        .label(t!("update_reveal"))
                        .cursor_pointer()
                        .on_click(|_, _, cx| reveal_ready(cx))
                }
                #[cfg(target_os = "linux")]
                {
                    Button::new("update-ready")
                        .primary()
                        .label(t!("update_reveal_linux"))
                        .cursor_pointer()
                        .on_click(|_, _, cx| reveal_ready(cx))
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                {
                    Button::new("update-ready")
                        .primary()
                        .label(t!("update_restart"))
                        .cursor_pointer()
                        .on_click(|_, _, cx| install_ready(cx))
                }
            };
            let footer = h_flex()
                .w_full()
                .justify_between()
                .child(
                    Button::new("update-page")
                        .link()
                        .label(t!("open_download_page"))
                        .on_click(move |_, _, cx| {
                            if is_trusted_release_page_url(&page_url) {
                                cx.open_url(&page_url);
                            }
                        }),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(Button::new("update-later").label(t!("update_later")).cursor_pointer().on_click(
                            |_, window, cx| {
                                cx.default_global::<UpdateState>().confirming = false;
                                dismiss_job(cx);
                                window.close_dialog(cx);
                            },
                        ))
                        .child(if ready {
                            ready_button
                        } else {
                            Button::new("update-now")
                                .primary()
                                .label(if confirming { t!("update_anyway") } else { t!("update_now") })
                                .loading(busy)
                                .disabled(busy || release.asset.is_none())
                                .when(!busy && release.asset.is_some(), |this| this.cursor_pointer())
                                .on_click(move |_, _, cx| {
                                    if ask_confirm && !cx.default_global::<UpdateState>().confirming {
                                        cx.default_global::<UpdateState>().confirming = true;
                                        cx.refresh_windows();
                                    } else {
                                        cx.default_global::<UpdateState>().confirming = false;
                                        begin_update(update_release.clone(), cx);
                                    }
                                })
                        }),
                );

            dialog
                .title(t!("update_available", version = release.version))
                .w(px(480.))
                .on_cancel(|_, _, cx| {
                    cx.default_global::<UpdateState>().confirming = false;
                    dismiss_job(cx);
                    true
                })
                .child(
                    v_flex()
                        .gap_3()
                        .child(div().text_sm().text_color(muted).child(t!(
                            "update_current_version",
                            version = CURRENT_VERSION
                        )))
                        .when(confirming, |this| {
                            this.child(
                                div()
                                    .text_sm()
                                    .text_color(warning)
                                    .child(t!("update_beta_warning", version = release.version.clone())),
                            )
                        })
                        .child(
                            div()
                                .id("update-notes")
                                .max_h(px(240.))
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(border)
                                .bg(muted_bg)
                                .text_sm()
                                .overflow_y_scrollbar()
                                .child(notes),
                        )
                        .child(status),
                )
                .footer(footer)
        });
    });
}

fn set_phase(phase: Phase, cx: &mut App) {
    if let Some(job) = &mut cx.default_global::<UpdateState>().job {
        job.phase = phase;
    }
    cx.refresh_windows();
}

fn fail(err: anyhow::Error, cx: &mut App) {
    if err.is::<Cancelled>() {
        cx.default_global::<UpdateState>().job = None;
        cx.refresh_windows();
        return;
    }
    let message = error_text(&err);
    set_phase(Phase::Failed(message.clone()), cx);
    notify(Notification::error(t!("update_failed", error = message)), cx);
}

/// macOS and Linux first ask where to save the package; Windows downloads
/// straight into its scratch directory.
fn begin_update(release: Rc<Release>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let prompt = t!("update_folder_prompt").to_string();
        let picked = crate::platform::prompt_for_directory(&prompt);
        cx.spawn(async move |cx| {
            let Some(dir) = picked.await else {
                return;
            };
            cx.update(|cx| start_update(release, Some(dir), cx));
        })
        .detach();
    }
    #[cfg(target_os = "linux")]
    {
        let prompt = t!("update_folder_prompt").to_string();
        let picked = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |cx| {
            let dir = match picked.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(dir) => Some(dir),
                    None => return,
                },
                Ok(Ok(None)) => return,
                _ => dirs::download_dir().or_else(dirs::home_dir),
            };
            cx.update(|cx| match dir {
                Some(dir) => start_update(release, Some(dir), cx),
                None => notify(
                    Notification::error(t!("update_failed", error = "no download directory")),
                    cx,
                ),
            });
        })
        .detach();
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    start_update(release, None, cx);
}

fn start_update(release: Rc<Release>, dir: Option<PathBuf>, cx: &mut App) {
    let Some(asset) = release.asset.clone() else {
        return;
    };
    let state = cx.default_global::<UpdateState>();
    if state.busy() {
        return;
    }
    let (work, archive, dest) = match dir {
        Some(dir) => {
            if let Err(err) = fs::create_dir_all(&dir) {
                notify(
                    Notification::error(t!("update_failed", error = error_text(&err.into()))),
                    cx,
                );
                return;
            }
            let archive = dir.join(url_file_name(&asset.url));
            // Stage beside the target: a cancelled run must not truncate or
            // delete a same-named package the user already had there.
            let dest = dir.join(format!(".{}.part", url_file_name(&asset.url)));
            (None, archive, dest)
        }
        None => match work_dir(&release.version) {
            Ok(work) => {
                let archive = work.join(url_file_name(&asset.url));
                (Some(work), archive.clone(), archive)
            }
            Err(err) => {
                notify(Notification::error(t!("update_failed", error = error_text(&err))), cx);
                return;
            }
        },
    };
    let downloaded = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    state.job = Some(Job {
        downloaded: downloaded.clone(),
        total: asset.size,
        cancel: cancel.clone(),
        phase: Phase::Downloading,
        archive: archive.clone(),
        work: work.clone(),
        version: release.version.clone(),
        sha256: asset.sha256.clone(),
    });
    cx.refresh_windows();

    let finished = Arc::new(AtomicBool::new(false));
    let poll_finished = finished.clone();
    cx.spawn(async move |cx| {
        while !poll_finished.load(Ordering::Relaxed) {
            cx.background_executor().timer(PROGRESS_INTERVAL).await;
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        let target = dest.clone();
        let result = cx
            .background_executor()
            .spawn(async move { download(&asset, &target, &downloaded, &cancel) })
            .await;
        finished.store(true, Ordering::Relaxed);
        if let Err(err) = result {
            if work.is_none() {
                let _ = fs::remove_file(&dest);
            }
            cx.update(|cx| fail(err, cx));
            return;
        }
        if work.is_none()
            && let Err(err) = fs::rename(&dest, &archive).localize("err_update_install")
        {
            let _ = fs::remove_file(&dest);
            cx.update(|cx| fail(err, cx));
            return;
        }
        cx.update(|cx| {
            set_phase(Phase::Ready, cx);
            notify_ready(cx);
        });
    })
    .detach();
}

/// The package was moved or deleted after the download: drop the job so the
/// dialog offers a fresh download, and replace the stale success notification.
fn forget_stale_package(cx: &mut App) {
    cx.default_global::<UpdateState>().job = None;
    cx.refresh_windows();
    with_window(cx, |window, cx| {
        window.remove_notification::<UpdateState>(cx);
        window.push_notification(Notification::info(t!("update_package_gone")).id::<UpdateState>(), cx);
    });
}

/// The download finished: offer the one click that completes the update.
fn notify_ready(cx: &mut App) {
    let Some(job) = &cx.default_global::<UpdateState>().job else {
        return;
    };
    let name = job.archive.file_name().unwrap_or_default().to_string_lossy().to_string();
    let note = Notification::success(t!("update_downloaded", name = name));
    #[cfg(target_os = "macos")]
    let note = note.action(move |_, _, _| {
        Button::new("update-reveal")
            .primary()
            .label(t!("update_reveal"))
            .cursor_pointer()
            .on_click(move |_, _, cx| reveal_ready(cx))
    });
    #[cfg(target_os = "linux")]
    let note = note.action(move |_, _, _| {
        Button::new("update-reveal")
            .primary()
            .label(t!("update_reveal_linux"))
            .cursor_pointer()
            .on_click(move |_, _, cx| reveal_ready(cx))
    });
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let note = note.action(move |_, _, _| {
        Button::new("update-restart")
            .primary()
            .label(t!("update_restart"))
            .cursor_pointer()
            .on_click(move |_, _, cx| install_ready(cx))
    });
    notify(note, cx);
}

/// Windows: install the verified package and restart, on the user's click.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn install_ready(cx: &mut App) {
    let state = cx.default_global::<UpdateState>();
    let Some(job) = &state.job else {
        return;
    };
    if !matches!(job.phase, Phase::Ready) {
        return;
    }
    let (archive, version, sha256, total) = (
        job.archive.clone(),
        job.version.clone(),
        job.sha256.clone(),
        job.total,
    );
    if !archive.exists() {
        forget_stale_package(cx);
        return;
    }
    let Some(work) = job.work.clone() else {
        return;
    };
    set_phase(Phase::Installing, cx);
    cx.spawn(async move |cx| {
        let installed = cx
            .background_executor()
            .spawn(async move {
                let relaunch = super::install::install(&archive, &work, &version, &sha256, total);
                if relaunch.is_err() {
                    let _ = fs::remove_dir_all(&work);
                }
                relaunch
            })
            .await;
        cx.update(|cx| match installed {
            Ok(relaunch) => restart(relaunch, cx),
            Err(err) => fail(err, cx),
        });
    })
    .detach();
}

/// macOS/Linux: reveal the saved package in the file manager; installing it is
/// the user's job.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn reveal_ready(cx: &mut App) {
    let Some(job) = &cx.default_global::<UpdateState>().job else {
        return;
    };
    if !matches!(job.phase, Phase::Ready) {
        return;
    }
    let archive = job.archive.clone();
    if !archive.exists() {
        forget_stale_package(cx);
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = Command::new("/usr/bin/open").arg("-R").arg(&archive).spawn();
    #[cfg(target_os = "linux")]
    cx.reveal_path(&archive);
}

/// Start the installed version and quit this one through the app's own quit
/// path, which writes out pending state.
#[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(dead_code))]
fn restart(mut relaunch: Command, cx: &mut App) {
    if let Err(err) = relaunch.spawn() {
        let err = LocalizedError::new("err_update_relaunch").detail(err);
        set_phase(Phase::Failed(err.message()), cx);
        return;
    }
    let backend = crate::backend::WorkbenchService::from_app(cx);
    if let Err(err) = Settings::global(cx).save(&*backend) {
        eprintln!("save settings failed: {err:#}");
    }
    cx.dispatch_action(&crate::Quit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_requires_the_package_on_disk() {
        let dir = std::env::temp_dir().join(format!("shl-ready-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("app.dmg");
        fs::write(&archive, "pkg").unwrap();
        let job = Job {
            downloaded: Arc::new(AtomicU64::new(3)),
            total: 3,
            cancel: Arc::new(AtomicBool::new(false)),
            phase: Phase::Ready,
            archive: archive.clone(),
            sha256: String::new(),
            work: None,
            version: String::new(),
        };
        assert!(job.ready());
        fs::remove_file(&archive).unwrap();
        assert!(!job.ready());
        fs::remove_dir_all(&dir).unwrap();
    }
}
