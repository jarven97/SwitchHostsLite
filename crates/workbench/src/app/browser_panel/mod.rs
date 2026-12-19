//! Browser profile inputs, settings mutations, picker async flows, and formatting helpers.

mod info;
mod list;
mod tree;

use std::cell::Cell;

use gpui_kit::component::{
    color_picker::{ColorPickerEvent, ColorPickerState},
    input::{InputEvent, InputState},
};
use gpui_kit::*;
use rust_i18n::t;

use super::{SwitchHostsApp, TILE_REFRESH_DELAY};
use crate::browser::{self, BrowserKind, ProfileMode, ProfileSnapshot, RevKind};

/// The single-line fields of the selected profile. Rebuilt whenever the
/// selection changes, so they never show another profile's text.
pub(in crate::app) struct ProfileInputs {
    pub(super) name: Entity<InputState>,
    pub(super) path: Entity<InputState>,
    pub(super) color: Entity<ColorPickerState>,
    /// A revision was recorded since this field gained focus, so further
    /// typing in the same edit session stays one revision.
    name_rev: bool,
    path_rev: bool,
    /// Same idea for the color picker: slider drags commit on every tick, so
    /// one popover session records one revision. Reset when it opens.
    pub(super) color_rev: Cell<bool>,
    pub(super) picker_open: Cell<bool>,
    /// Whether the pointer is on the profile icon tile. Group hover alone only
    /// repaints when something else in the tile redraws; a real hover listener
    /// notifies on the entry itself.
    pub(super) tile_hovered: Cell<bool>,
    _subscriptions: Vec<Subscription>,
}

pub(in crate::app) fn mode_label(mode: ProfileMode) -> SharedString {
    match mode {
        ProfileMode::Independent => t!("mode_independent"),
        ProfileMode::Ephemeral => t!("mode_ephemeral"),
        ProfileMode::Default => t!("mode_default"),
    }
    .into()
}

pub(in crate::app) fn mode_short(mode: ProfileMode) -> SharedString {
    match mode {
        ProfileMode::Independent => t!("mode_independent_short"),
        ProfileMode::Ephemeral => t!("mode_ephemeral_short"),
        ProfileMode::Default => t!("mode_default_short"),
    }
    .into()
}

pub(super) fn mode_hint(mode: ProfileMode, browser: BrowserKind) -> SharedString {
    match mode {
        ProfileMode::Independent => t!("mode_independent_hint"),
        ProfileMode::Ephemeral => t!("mode_ephemeral_hint"),
        ProfileMode::Default => t!("mode_default_hint", name = browser.short()),
    }
    .into()
}

pub(in crate::app) fn rev_kind_label(kind: RevKind) -> SharedString {
    match kind {
        RevKind::Mode => t!("rev_mode"),
        RevKind::Browser => t!("rev_browser"),
        RevKind::Name => t!("rev_name"),
        RevKind::Path => t!("rev_path"),
        RevKind::Color => t!("rev_color"),
        RevKind::Image => t!("rev_image"),
        RevKind::Selection => t!("rev_selection"),
        RevKind::Restore => t!("rev_restore"),
    }
    .into()
}

pub(in crate::app) fn block_label(block: browser::Block, browser: BrowserKind) -> SharedString {
    match block {
        browser::Block::Missing => t!("block_browser_missing", name = browser.name()),
        browser::Block::TooLong => t!("block_too_long", limit = browser::cmd_limit()),
    }
    .into()
}

/// The settings a revision stands for, one per line.
pub(in crate::app) fn profile_rev_text(snapshot: &ProfileSnapshot, mappings: usize) -> String {
    let mut lines = vec![
        format!("{}: {}", t!("profile_name"), snapshot.name),
        format!("{}: {}", t!("profile_browser"), snapshot.browser.name()),
        format!("{}: {}", t!("profile_mode"), mode_label(snapshot.mode)),
        format!("{}: {}", t!("profile_mappings"), t!("mappings_count", count = mappings)),
    ];
    if !snapshot.path.is_empty() {
        lines.push(format!("{}: {}", t!("profile_path"), snapshot.path));
    }
    if let Some([r, g, b]) = snapshot.tile_color {
        lines.push(format!("{}: #{r:02x}{g:02x}{b:02x}", t!("profile_color")));
    }
    if snapshot.custom_image {
        lines.push(format!("{}: {}", t!("profile_image"), t!("image_custom")));
    }
    lines.join("\n")
}

impl SwitchHostsApp {
    /// Rebuild the name and path fields for the selected profile.
    pub(in crate::app) fn refresh_profile_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.selected_profile() else {
            self.profile_inputs = None;
            return;
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("profile_name"))
                .default_value(profile.name.clone())
        });
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("profile_path_placeholder"))
                .default_value(profile.path.clone())
        });
        let name_sub = cx.subscribe_in(&name, window, |this, input, event, _window, cx| match event {
            InputEvent::Change => {
                let value = input.read(cx).value().to_string();
                this.edit_profile_field(RevKind::Name, value, cx);
            }
            InputEvent::Blur => {
                if let Some(inputs) = &mut this.profile_inputs {
                    inputs.name_rev = false;
                }
                // The badge letter follows the name; recomposite once per
                // edit session instead of on every keystroke.
                this.refresh_profile_tile(cx);
            }
            _ => {}
        });
        let path_sub = cx.subscribe_in(&path, window, |this, input, event, _window, cx| match event {
            InputEvent::Change => {
                let value = input.read(cx).value().to_string();
                this.edit_profile_field(RevKind::Path, value, cx);
            }
            InputEvent::Blur => {
                if let Some(inputs) = &mut this.profile_inputs {
                    inputs.path_rev = false;
                }
                // The mark's browser icon follows the path.
                this.refresh_profile_tile(cx);
            }
            _ => {}
        });
        let color = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match profile.tile_color {
                Some(color) => state.default_value(browser::color_to_hsla(color)),
                None => state,
            }
        });
        let color_sub = cx.subscribe_in(
            &color,
            window,
            |this, _, ColorPickerEvent::Change(value), _window, cx| {
                this.set_profile_color(value.map(browser::hsla_to_color), cx);
            },
        );
        self.profile_inputs = Some(ProfileInputs {
            name,
            path,
            color,
            name_rev: false,
            path_rev: false,
            color_rev: Cell::new(false),
            picker_open: Cell::new(false),
            tile_hovered: Cell::new(false),
            _subscriptions: vec![name_sub, path_sub, color_sub],
        });
    }

    /// Focus the name field with its text selected, so typing replaces the
    /// default name of a freshly added profile.
    pub(in crate::app) fn focus_profile_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(inputs) = &self.profile_inputs {
            let name = inputs.name.clone();
            name.update(cx, |state, cx| state.select_all(window, cx));
            let handle = name.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// Write one field of the selected profile, recording the value it had
    /// before the first edit of this focus session as a revision.
    fn edit_profile_field(&mut self, kind: RevKind, value: String, cx: &mut Context<Self>) {
        let Some(id) = self.selected_profile().map(|p| p.id.clone()) else {
            return;
        };
        let recorded = match kind {
            RevKind::Path => self.profile_inputs.as_ref().is_some_and(|i| i.path_rev),
            _ => self.profile_inputs.as_ref().is_some_and(|i| i.name_rev),
        };
        if self.edit_profile_field_by_id(&id, kind, value, !recorded, cx)
            && let Some(inputs) = &mut self.profile_inputs
        {
            match kind {
                RevKind::Path => inputs.path_rev = true,
                _ => inputs.name_rev = true,
            }
        }
    }

    fn edit_profile_field_by_id(
        &mut self,
        id: &str,
        kind: RevKind,
        value: String,
        record_rev: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(profile) = self.store.profile_mut(id) else {
            return false;
        };
        let current = match kind {
            RevKind::Path => &profile.path,
            _ => &profile.name,
        };
        if *current == value {
            return false;
        }
        if record_rev {
            let snapshot = profile.snapshot();
            profile.push_rev_snapshot(kind, snapshot);
        }
        match kind {
            RevKind::Path => profile.path = value,
            _ => profile.name = value,
        }
        self.invalidate();
        self.persist_later(cx);
        true
    }

    fn set_profile_mode(&mut self, mode: ProfileMode, cx: &mut Context<Self>) {
        if self.selected_profile().is_some_and(|p| p.mode == mode) {
            return;
        }
        self.mutate_profile(cx, |profile| {
            profile.push_rev(RevKind::Mode);
            profile.mode = mode;
        });
        // The badge turns neutral for a default-mode profile, so recomposite.
        self.refresh_profile_tile(cx);
    }

    fn set_profile_browser(&mut self, browser: BrowserKind, cx: &mut Context<Self>) {
        if self.selected_profile().is_some_and(|p| p.browser == browser) {
            return;
        }
        self.mutate_profile(cx, |profile| {
            profile.push_rev(RevKind::Browser);
            profile.browser = browser;
            profile.last_synced_name = None;
            profile.last_synced_color = None;
        });
        self.refresh_profile_tile(cx);
    }

    fn set_profile_color(&mut self, color: Option<[u8; 3]>, cx: &mut Context<Self>) {
        let Some(id) = self
            .selected_profile()
            .filter(|p| p.tile_color != color)
            .map(|p| p.id.clone())
        else {
            return;
        };
        let recorded = self.profile_inputs.as_ref().is_some_and(|i| i.color_rev.get());
        if let Some(profile) = self.store.profile_mut(&id) {
            if !recorded {
                profile.push_rev(RevKind::Color);
            }
            profile.tile_color = color;
        }
        if let Some(inputs) = &self.profile_inputs {
            inputs.color_rev.set(true);
        }
        self.invalidate();
        self.persist_later(cx);
        self.schedule_profile_tile_refresh(id, cx);
    }

    /// Recomposite the profile's picture after a short pause so dragging a
    /// color slider stays smooth.
    fn schedule_profile_tile_refresh(&mut self, id: String, cx: &mut Context<Self>) {
        self.dirty_tiles.insert(id);
        self.tile_refresh_generation += 1;
        let generation = self.tile_refresh_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TILE_REFRESH_DELAY).await;
            this.update(cx, |this, cx| {
                if this.tile_refresh_generation != generation {
                    return;
                }
                let ids: Vec<String> = this.dirty_tiles.drain().collect();
                for id in ids {
                    this.refresh_profile_tile_for(&id, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Recomposite the mark and drop the info panel's cached preview of it.
    pub(in crate::app) fn refresh_profile_tile(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_profile().map(|p| p.id.clone()) else {
            return;
        };
        self.refresh_profile_tile_for(&id, cx);
    }

    pub(in crate::app) fn refresh_profile_tile_for(&mut self, id: &str, cx: &mut Context<Self>) {
        self.dirty_tiles.remove(id);
        let Some(profile) = self.store.profile(id) else {
            return;
        };
        crate::tile::refresh(profile);
        crate::tile::invalidate_preview(id, cx);
        self.tile_paths.borrow_mut().remove(id);
    }

    /// Adopt a name or color the user changed inside the browser, read back on
    /// exit. A field is taken only when it differs from what the last launch
    /// pushed (`last_synced_*`), so edits the app made while the browser ran
    /// are kept; each adoption is its own undoable revision.
    pub(in crate::app) fn adopt_browser_identity(
        &mut self,
        window: &mut Window,
        id: &str,
        name: Option<String>,
        color: Option<[u8; 3]>,
        cx: &mut Context<Self>,
    ) {
        let selected = self.selected_profile().is_some_and(|p| p.id == id);
        let mut changed = false;
        if let Some(profile) = self.store.profile_mut(id) {
            if let Some(name) = name
                && let Some(last) = profile.last_synced_name.clone()
                && last != name
                && profile.name != name
            {
                profile.push_rev(RevKind::Name);
                profile.name = name.clone();
                profile.last_synced_name = Some(name);
                changed = true;
            }
            if let Some(color) = color
                && let Some(last) = profile.last_synced_color
                && last != color
                && profile.tile_color != Some(color)
            {
                profile.push_rev(RevKind::Color);
                profile.tile_color = Some(color);
                profile.last_synced_color = Some(color);
                changed = true;
            }
            if changed {
                crate::tile::refresh(profile);
            }
        }
        if changed {
            crate::tile::invalidate_preview(id, cx);
            self.dirty_tiles.remove(id);
            self.tile_paths.borrow_mut().remove(id);
            if selected {
                self.refresh_profile_inputs(window, cx);
            }
            self.persist(cx);
        }
    }

    /// Pick the browser executable; a macOS `.app` bundle resolves to the
    /// executable inside it, which is what `path` stores.
    fn choose_profile_path(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_profile().map(|p| p.id.clone()) else {
            return;
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("choose_path").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let exe = if path.extension().is_some_and(|e| e == "app") {
                    match browser::app_executable(&path) {
                        Some(exe) => exe,
                        None => {
                            let err: anyhow::Error =
                                crate::i18n::LocalizedError::new("err_app_executable")
                                    .detail(path.display().to_string())
                                    .into();
                            Self::notify_error(window, crate::i18n::error_text(&err), cx);
                            return;
                        }
                    }
                } else {
                    path
                };
                let value = exe.to_string_lossy().to_string();
                let still_selected = this.selected_profile().is_some_and(|p| p.id == id);
                if still_selected && let Some(inputs) = &this.profile_inputs {
                    let input = inputs.path.clone();
                    input.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
                }
                this.edit_profile_field_by_id(&id, RevKind::Path, value, true, cx);
                this.refresh_profile_tile_for(&id, cx);
                this.persist(cx);
            })
            .ok();
        })
        .detach();
    }

    #[cfg(any(target_os = "macos", windows))]
    fn choose_profile_image(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_profile().map(|p| p.id.clone()) else {
            return;
        };
        let picked = crate::platform::prompt_for_image(&t!("choose_image"));
        cx.spawn(async move |this, cx| {
            let Some(source) = picked.await else {
                return;
            };
            #[cfg(windows)]
            let saved = {
                let id = id.clone();
                let source = source.clone();
                cx.background_executor()
                    .spawn(async move { crate::tile::save_image(&id, &source).is_some() })
                    .await
            };
            this.update_in(cx, |this, window, cx| {
                #[cfg(not(windows))]
                let saved = crate::tile::save_image(&id, &source).is_some();
                if !saved {
                    let err: anyhow::Error = crate::i18n::LocalizedError::new("err_image_load")
                        .detail(source.display().to_string())
                        .into();
                    Self::notify_error(window, crate::i18n::error_text(&err), cx);
                    return;
                }
                this.mutate_profile_by_id(&id, cx, |profile| {
                    profile.push_rev(RevKind::Image);
                    profile.custom_image = true;
                });
                this.refresh_profile_tile_for(&id, cx);
            })
            .ok();
        })
        .detach();
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn choose_profile_image(&mut self, _cx: &mut Context<Self>) {}

    fn reset_profile_image(&mut self, cx: &mut Context<Self>) {
        if self.selected_profile().is_some_and(|p| !p.custom_image) {
            return;
        }
        // The picture file survives, so restoring the revision brings it back;
        // only purging the profile deletes it.
        self.mutate_profile(cx, |profile| {
            profile.push_rev(RevKind::Image);
            profile.custom_image = false;
        });
        self.refresh_profile_tile(cx);
    }
}
