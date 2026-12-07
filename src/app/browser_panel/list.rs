//! Browser profile list panel and context menu.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    menu::{ContextMenuExt as _, PopupMenu},
    switch::Switch,
    v_flex,
    h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use super::{block_label, mode_short};
use crate::app::tree_row::no_drag;
use crate::app::ui_helpers::{display_title, menu_entry};
use crate::app::{Selection, SwitchHostsApp};
use crate::browser::BrowserProfile;

/// The two text lines' line boxes: (text_sm + text_xs) rems at the 16 px rem,
/// with gpui's default phi (golden ratio) line height. The tile matches them
/// edge to edge.
const TILE_SIZE: f32 = (0.875 + 0.75) * 16. * std::f32::consts::GOLDEN_RATIO;

fn color_u32(color: [u8; 3]) -> u32 {
    let [r, g, b] = color;
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

impl SwitchHostsApp {
    pub(in crate::app) fn render_profile_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        if self.store.profiles.is_empty() {
            return v_flex()
                .size_full()
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .gap_1()
                        .text_sm()
                        .text_color(muted)
                        .child(t!("profile_empty_title"))
                        .child(div().text_xs().text_center().child(t!("profile_empty_hint"))),
                )
                .into_any_element();
        }

        let rows: Vec<AnyElement> = self
            .store
            .profiles
            .iter()
            .map(|profile| self.render_profile_row(profile, cx).into_any_element())
            .collect();

        v_flex()
            .size_full()
            .child(
                v_flex()
                    .id("profile-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py_1p5()
                    .gap_0p5()
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_profile_row(
        &self,
        profile: &BrowserProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, active_bg, hover_bg) = (theme.muted_foreground, theme.list_active, theme.list_hover);
        let success = theme.success;
        let id = profile.id.clone();
        let active = self.selected == Selection::Browser(Some(id.clone()));
        let blocked = self.profile_metrics(profile).block;
        let launching = self.launching.contains(&id);
        let stopping = self.stopping.contains(&id);
        let launchable = blocked.is_none() && !launching;
        let running = self.profile_running(profile);
        let stoppable = self.profile_stoppable(profile);
        let launch_id = id.clone();
        let stop_id = id.clone();
        let actionable = if running {
            stoppable && !stopping
        } else {
            launchable
        };
        let hint = if running {
            SharedString::from(t!("stop"))
        } else {
            blocked.map_or_else(
                || SharedString::from(t!("launch")),
                |b| block_label(b, profile.browser),
            )
        };
        let switch = Switch::new(ElementId::Name(format!("profile-switch-{id}").into()))
            .small()
            .checked(running)
            .when(running, |this| this.color(success))
            .disabled(!actionable)
            .tooltip(hint)
            .on_change(cx.listener(move |this, on: &bool, window, cx| {
                cx.stop_propagation();
                if *on {
                    this.launch_profile_by_id(launch_id.clone(), window, cx);
                } else {
                    this.stop_profile_by_id(stop_id.clone(), window, cx);
                }
            }));

        let select_id = id.clone();
        let icon = crate::tile::ensure(profile);
        // The badge already carries the color, so a dot would repeat it —
        // except on a custom picture (no badge) and where nothing composites an
        // icon at all.
        let composited = cfg!(any(target_os = "macos", windows));
        let dot = profile
            .tile_color
            .filter(|_| !composited || profile.custom_image);
        h_flex()
            .id(ElementId::Name(format!("profile-{id}").into()))
            .flex_shrink_0()
            .h(px(48.))
            .mx(px(6.))
            .px_1p5()
            .gap_1p5()
            .rounded(px(4.))
            .cursor_pointer()
            .when(active, |this| this.bg(active_bg))
            .when(!active, |this| this.hover(|s| s.bg(hover_bg)))
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(TILE_SIZE))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .when_none(&icon, |this| {
                        this.flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Globe).large().text_color(muted))
                    })
                    .when_some(icon, |this, icon| this.child(img(icon).size(px(TILE_SIZE)))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .when_some(dot, |this, color| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(8.))
                                        .rounded_full()
                                        .bg(rgb(color_u32(color))),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(display_title(&profile.name)),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(muted)
                            .child(div().min_w_0().truncate().child(format!(
                                "{} · {}",
                                profile.browser.short(),
                                mode_short(profile.mode)
                            ))),
                    ),
            )
            .child(no_drag(switch))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(Selection::Browser(Some(select_id.clone())), window, cx)
            }))
            .context_menu(self.profile_menu(id, cx))
    }

    fn profile_menu(
        &self,
        id: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = cx.entity();
        move |menu, _, cx| {
            let this = view.read(cx);
            let blocked = this
                .store
                .profile(&id)
                .and_then(|profile| this.profile_metrics(profile).block)
                .is_some();
            let running = this.store.profile(&id).is_some_and(|p| this.profile_running(p));
            let launching = this.launching.contains(&id);
            let stopping = this.stopping.contains(&id);
            let launch_item = menu_entry(&view, t!("launch"), {
                let id = id.clone();
                move |this, window, cx| this.launch_profile_by_id(id.clone(), window, cx)
            })
            .disabled(blocked || launching);
            let action_item =
                if this.store.profile(&id).is_some_and(|profile| this.profile_stoppable(profile)) {
                    menu_entry(&view, t!("stop"), {
                        let id = id.clone();
                        move |this, window, cx| this.stop_profile_by_id(id.clone(), window, cx)
                    })
                    .disabled(stopping)
                } else {
                    launch_item
                };
            let dup_id = id.clone();
            let delete_id = id.clone();
            menu.item(action_item)
                .separator()
                .item(menu_entry(&view, t!("duplicate_profile"), move |this, window, cx| {
                    this.duplicate_profile(dup_id.clone(), window, cx)
                }))
                .separator()
                .item(
                    menu_entry(&view, t!("move_to_trash"), move |this, window, cx| {
                        this.confirm_delete_profile(delete_id.clone(), window, cx)
                    })
                    .disabled(running),
                )
        }
    }
}
