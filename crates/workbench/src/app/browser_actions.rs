//! Browser profile lifecycle actions: cached metrics, process polling, launch,
//! Windows relaunch follow-through, graceful stop, and identity read-back.

use std::collections::HashSet;

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;
use rust_i18n::t;

use super::ui_helpers::display_title;
use super::{ProfileMetrics, RUNNING_POLL, Selection, SwitchHostsApp};
use crate::browser::{self, BrowserProfile};
use crate::i18n::error_text;
#[cfg(any(target_os = "macos", windows))]
use crate::tray;
use crate::tile;

#[cfg(not(any(target_os = "macos", windows)))]
fn tray_is_hidden(_cx: &App) -> bool {
    false
}

#[cfg(any(target_os = "macos", windows))]
fn tray_is_hidden(cx: &App) -> bool {
    tray::is_hidden(cx)
}

/// Probe which profiles have a browser open. Runs off the render path.
fn probe_running(profiles: Vec<BrowserProfile>, data_dir: std::path::PathBuf) -> HashSet<String> {
    browser::running_profiles(&profiles, &data_dir, &std::env::temp_dir())
}

/// Wait for a spawned browser (plus any Windows relaunch) on a dedicated OS
/// thread so GPUI's background executor stays free, then read back its identity
/// and remove any ephemeral directory.
fn wait_for_browser_exit(
    profile: BrowserProfile,
    mut child: std::process::Child,
    data_dir: std::path::PathBuf,
    udd: Option<std::path::PathBuf>,
    cleanup: Option<std::path::PathBuf>,
    pipe: Option<crate::dock::Pipe>,
) -> (Option<String>, Option<[u8; 3]>) {
    let started = std::time::Instant::now();
    // Chrome quits when the debugging pipe reaches EOF.
    let _pipe = pipe;
    let _ = child.wait();
    // Windows Edge/Chromium shims may exit immediately while handing off to a
    // new process owning the user-data-dir.
    #[cfg(windows)]
    if let Some(dir) = udd.as_deref() {
        let mut prev_pid = child.id();
        let mut relaunched_pid = crate::windows::singleton_pid(dir);
        if relaunched_pid.is_none() && started.elapsed() < std::time::Duration::from_secs(5) {
            for _ in 0..15 {
                std::thread::sleep(std::time::Duration::from_millis(200));
                relaunched_pid = crate::windows::singleton_pid(dir);
                if relaunched_pid.is_some() {
                    break;
                }
            }
        }
        for _ in 0..3 {
            let Some(next_pid) = relaunched_pid.filter(|pid| *pid != prev_pid) else {
                break;
            };
            prev_pid = next_pid;
            crate::windows::wait_for_exit_forever(next_pid);
            relaunched_pid = crate::windows::singleton_pid(dir);
        }
    }
    #[cfg(not(windows))]
    let _ = (&started, &udd);
    // Read back the identity the browser now holds, so a rename or recolor done
    // inside it can be adopted. Only an independent profile keeps a directory
    // to read; an ephemeral one is removed below.
    let identity = if profile.mode == browser::ProfileMode::Independent {
        browser::user_data_dir(&profile, &data_dir, &std::env::temp_dir())
            .map(|dir| browser::read_identity(&dir))
            .unwrap_or((None, None))
    } else {
        (None, None)
    };
    if let Some(dir) = cleanup {
        let _ = std::fs::remove_dir_all(dir);
    }
    identity
}

impl SwitchHostsApp {
    /// Cached mapping count and block status for `profile`.
    pub(super) fn profile_metrics(&self, profile: &BrowserProfile) -> ProfileMetrics {
        if let Some(cached) = self.profile_metrics.borrow().get(&profile.id).copied() {
            return cached;
        }
        let maps = browser::mappings(&self.store.switched_content(&profile.switches));
        let mark = browser::mark_color(profile);
        let cmd = browser::build_cmd(
            profile,
            &maps,
            &self.backend.data_dir(),
            &std::env::temp_dir(),
            mark,
        );
        let metrics = ProfileMetrics {
            mappings: maps.len(),
            block: browser::block_reason(profile, cmd.len()),
        };
        self.profile_metrics.borrow_mut().insert(profile.id.clone(), metrics);
        metrics
    }

    pub(super) fn profile_block(&self) -> Option<browser::Block> {
        let profile = self.selected_profile()?;
        self.profile_metrics(profile).block
    }

    /// Whether the profile's browser is open, as far as this app can tell.
    /// `Default` profiles are the everyday instance; independent and ephemeral
    /// ones are detected by their own `--user-data-dir`, so instances started
    /// outside this app or in an earlier session still count.
    pub(super) fn profile_running(&self, profile: &BrowserProfile) -> bool {
        self.launched.contains_key(&profile.id)
            || self.launching.contains(&profile.id)
            || self.profile_procs.contains(&profile.id)
    }

    pub(super) fn profile_stoppable(&self, profile: &BrowserProfile) -> bool {
        self.profile_running(profile)
    }

    /// Probe browser processes off the render path; results are cached.
    pub(super) fn refresh_running(&mut self, cx: &mut Context<Self>) {
        if self.store.profiles.is_empty() {
            if !self.profile_procs.is_empty() {
                self.profile_procs.clear();
                cx.notify();
            }
            return;
        }
        let profiles = self.store.profiles.clone();
        let data_dir = self.backend.data_dir();
        cx.spawn(async move |this, cx| {
            let procs = cx
                .background_executor()
                .spawn(async move { probe_running(profiles, data_dir) })
                .await;
            this.update(cx, |this, cx| {
                if this.profile_procs != procs {
                    this.profile_procs = procs;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Keep probing while the visible, active browser view is open, so quitting
    /// a browser outside the app shows up without switching windows first.
    pub(super) fn start_running_poll(&mut self, cx: &mut Context<Self>) {
        if !self.in_browser_view() || !self.window_active || tray_is_hidden(cx) {
            return;
        }
        self.refresh_running(cx);
        self.running_generation += 1;
        let generation = self.running_generation;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(RUNNING_POLL).await;
                let Ok((active, profiles, data_dir)) = cx.update(|cx| {
                    let hidden = tray_is_hidden(cx);
                    this.update(cx, |this, _| {
                        let active = this.in_browser_view()
                            && this.window_active
                            && this.running_generation == generation
                            && !hidden;
                        // Superseded loops only exit; starting a poll owns the generation.
                        let profiles = if active {
                            this.store.profiles.clone()
                        } else {
                            Vec::new()
                        };
                        let data_dir = this.backend.data_dir().to_path_buf();
                        (active, profiles, data_dir)
                    })
                }) else {
                    break;
                };
                if !active || profiles.is_empty() {
                    if !active {
                        break;
                    }
                    continue;
                }
                let procs = cx
                    .background_executor()
                    .spawn(async move { probe_running(profiles, data_dir) })
                    .await;
                let Ok(still_active) = this.update(cx, |this, cx| {
                    let active = this.in_browser_view()
                        && this.window_active
                        && this.running_generation == generation
                        && !tray_is_hidden(cx);
                    if active && this.profile_procs != procs {
                        this.profile_procs = procs;
                        cx.notify();
                    }
                    active
                }) else {
                    break;
                };
                if !still_active {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn mutate_profile(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut BrowserProfile),
    ) {
        if let Some(profile) = self.selected_profile_mut() {
            f(profile);
        }
        self.persist(cx);
    }

    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    pub(super) fn mutate_profile_by_id(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut BrowserProfile),
    ) {
        if let Some(profile) = self.store.profile_mut(id) {
            f(profile);
        }
        self.persist(cx);
    }

    pub(super) fn add_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.store.add_profile(t!("profile_default_name"));
        if let Some(profile) = self.store.profile(&id) {
            tile::refresh(profile);
        }
        self.tile_paths.borrow_mut().remove(&id);
        self.store_changed(window, cx);
        self.select(Selection::Browser(Some(id)), window, cx);
        // Like the list's other add flows, the new name is visible and ready to
        // be typed over.
        self.show_info = true;
        self.focus_profile_name(window, cx);
        cx.notify();
    }

    /// Launch from a list row, selecting it first.
    pub(super) fn launch_profile_by_id(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(Selection::Browser(Some(id)), window, cx);
        self.launch_profile(window, cx);
    }

    pub(super) fn duplicate_profile(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(copy) = self.store.duplicate_profile(&id) {
            self.tile_paths.borrow_mut().remove(&copy);
            self.store_changed(window, cx);
            self.select(Selection::Browser(Some(copy)), window, cx);
        }
    }

    pub(super) fn confirm_delete_profile(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.store.profile(&id) else {
            return;
        };
        let title = display_title(&profile.name);
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, id) = (view.clone(), id.clone());
            alert
                .confirm()
                .title(t!("move_to_trash"))
                .description(t!("move_to_trash_confirm", title = title))
                .on_ok(move |_, window, cx| {
                    let id = id.clone();
                    view.update(cx, |this, cx| {
                        this.store.delete_profile(&id);
                        this.tile_paths.borrow_mut().remove(&id);
                        this.store_changed(window, cx);
                    });
                    true
                })
        });
    }

    pub(super) fn launch_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.selected_profile().cloned() else {
            return;
        };
        let id = profile.id.clone();
        if self.launching.contains(&id)
            || self.stopping.contains(&id)
            || self.profile_metrics(&profile).block.is_some()
        {
            return;
        }
        self.launching.insert(id.clone());
        cx.notify();
        let maps = browser::mappings(&self.store.switched_content(&profile.switches));
        let mark = browser::mark_color(&profile);
        let has_mark = browser::has_tile_mark(&profile);
        if self.dirty_tiles.contains(&id) {
            self.refresh_profile_tile_for(&id, cx);
        }
        // Composite on the main thread; launching only reads the cached picture.
        let tile = has_mark.then(|| tile::ensure(&profile)).flatten();
        if has_mark {
            self.tile_paths.borrow_mut().insert(id.clone(), tile.clone());
        }
        let launch_data_dir = self.backend.data_dir();
        let wait_data_dir = launch_data_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let launch_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Re-probe: the cached state may predate a quit or start.
                    let data_dir = launch_data_dir;
                    let tmp = std::env::temp_dir();
                    let busy = match profile.mode {
                        browser::ProfileMode::Default => browser::default_running(profile.browser),
                        _ => !browser::running_profiles(
                            std::slice::from_ref(&profile),
                            &data_dir,
                            &tmp,
                        )
                        .is_empty(),
                    };
                    if busy {
                        return Err(crate::i18n::LocalizedError::new("err_browser_running")
                            .arg("name", profile.browser.name())
                            .into());
                    }
                    let udd = browser::user_data_dir(&profile, &data_dir, &tmp);
                    #[cfg(any(target_os = "macos", windows))]
                    if let (Some(color), Some(dir)) = (mark, udd.as_deref()) {
                        let _ = browser::sync_prefs(&profile, color, dir);
                    }
                    let (child, mut pipe) = browser::spawn(&profile, &maps, &data_dir, &tmp, mark)
                        .map_err(|err| {
                            crate::i18n::LocalizedError::new("err_launch_browser").detail(err)
                        })?;
                    if let (Some(pipe), Some(tile)) = (pipe.as_mut(), tile.as_ref())
                        && let Ok(png) = std::fs::read(tile)
                    {
                        pipe.set_tile(&png);
                    }
                    // Windows has no debugging pipe: attach custom AppID + relaunch
                    // icon properties and WM_SETICON to the browser window(s).
                    #[cfg(windows)]
                    if has_mark {
                        crate::windows::hand_off_window_icon(
                            child.id(),
                            udd.clone(),
                            tile.clone(),
                            &tile::ico_path(&profile.id),
                            &profile.id,
                            &profile.name,
                        );
                    }
                    let cleanup = (profile.mode == browser::ProfileMode::Ephemeral)
                        .then(|| browser::ephemeral_dir(&profile, &tmp));
                    Ok::<_, anyhow::Error>((profile, child, udd, cleanup, pipe))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.launching.remove(&launch_id);
                match &result {
                    Ok((profile, child, _, _, _)) => {
                        window.push_notification(
                            Notification::success(t!(
                                "launched",
                                name = profile.browser.name(),
                                profile = profile.name
                            )),
                            cx,
                        );
                        this.launched.insert(profile.id.clone(), child.id());
                        // Remember what was pushed, so the exit read-back can
                        // tell a browser-side edit from the app's own.
                        #[cfg(any(target_os = "macos", windows))]
                        if let Some(color) = mark {
                            if let Some(p) = this.store.profile_mut(&profile.id) {
                                p.last_synced_name = Some(profile.name.clone());
                                p.last_synced_color = Some(color);
                            }
                            this.persist(cx);
                        }
                        this.refresh_running(cx);
                    }
                    Err(err) => Self::notify_error(window, error_text(err), cx),
                }
                cx.notify();
            })
            .ok();
            // Wait for the browser itself on a dedicated OS thread so GPUI's
            // background executor is never occupied by long-lived browsers.
            if let Ok((profile, child, udd, cleanup, pipe)) = result {
                let id = profile.id.clone();
                let (tx, rx) = futures_channel::oneshot::channel();
                if let Err(err) = std::thread::Builder::new()
                    .name("browser-wait".into())
                    .spawn(move || {
                        let _ = tx.send(wait_for_browser_exit(
                            profile,
                            child,
                            wait_data_dir,
                            udd,
                            cleanup,
                            pipe,
                        ));
                    })
                {
                    eprintln!("browser wait thread failed: {err}");
                }
                let identity = rx.await.unwrap_or((None, None));
                this.update_in(cx, |this, window, cx| {
                    this.launched.remove(&id);
                    let (name, color) = identity;
                    if name.is_some() || color.is_some() {
                        this.adopt_browser_identity(window, &id, name, color, cx);
                    }
                    this.refresh_running(cx);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn stop_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.selected_profile() else {
            return;
        };
        let id = profile.id.clone();
        self.stop_profile_by_id(id, window, cx);
    }

    pub(super) fn stop_profile_by_id(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.store.profile(&id).cloned() else {
            return;
        };
        let pid = self.launched.get(&id).copied();
        if self.stopping.contains(&id) {
            return;
        }
        self.stopping.insert(id.clone());
        cx.notify();
        let stop_data_dir = self.backend.data_dir();
        cx.spawn_in(window, async move |this, cx| {
            let name = profile.browser.name();
            let stop_id = id.clone();
            let stopped = cx
                .background_executor()
                .spawn(async move {
                    browser::stop(&profile, &stop_data_dir, &std::env::temp_dir(), pid)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.stopping.remove(&stop_id);
                if stopped {
                    window.push_notification(
                        Notification::success(t!("browser_stopped", name = name)),
                        cx,
                    );
                    this.refresh_running(cx);
                } else {
                    Self::notify_error(window, t!("err_stop_browser", name = name), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
