//! Browser profile hosts tree and empty placeholder.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use rust_i18n::t;

use super::block_label;
use crate::app::SwitchHostsApp;
use crate::app::tree_row::{self, RowState};
use crate::browser::{BrowserProfile, RevKind};
use crate::store::{self, Item, ItemKind};

impl SwitchHostsApp {
    pub(in crate::app) fn render_profile_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, foreground) = (theme.muted_foreground, theme.foreground);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(Icon::new(IconName::Globe).with_size(px(40.)).text_color(muted))
            .child(
                div()
                    .text_sm()
                    .font_medium()
                    .text_color(foreground)
                    .child(t!("profile_empty_title")),
            )
            .child(
                div()
                    .max_w(px(320.))
                    .text_xs()
                    .text_center()
                    .text_color(muted)
                    .child(t!("profile_empty_hint")),
            )
            .child(
                Button::new("profile-empty-add")
                    .primary()
                    .small()
                    .icon(IconName::Plus)
                    .label(t!("profile_add"))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.add_profile(window, cx))),
            )
    }

    /// The hosts tree the profile's rules come from. Its switches follow the
    /// hosts list rules but are saved per profile: they never touch the
    /// system switches or write the hosts file.
    pub(in crate::app) fn render_profile_tree(
        &self,
        profile: &BrowserProfile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, warning, success) = (
            theme.muted_foreground,
            theme.border,
            theme.warning,
            theme.success,
        );
        let body = if self.store.items.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .p_4()
                .text_sm()
                .text_color(muted)
                .child(t!("profile_tree_empty"))
                .into_any_element()
        } else {
            let mut rows = Vec::new();
            let locked = self.profile_running(profile);
            self.render_switch_rows(&self.store.items, 0, profile, locked, &mut rows, cx);
            v_flex()
                .id("profile-tree")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                // Don't let wheel events scroll the enclosing info-panel.
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .py_1p5()
                .gap_0p5()
                .children(rows)
                .into_any_element()
        };
        let metrics = self.profile_metrics(profile);
        let status = match metrics.block {
            Some(block) => Some(
                h_flex()
                    .child(div().text_color(warning).child(block_label(block, profile.browser)))
                    .into_any_element(),
            ),
            None if self.profile_running(profile) => Some(
                h_flex()
                    .child(div().text_color(success).child(t!("profile_running")))
                    .into_any_element(),
            ),
            None => Some(
                h_flex()
                    .child(div().text_color(success).child(t!("profile_ready")))
                    .into_any_element(),
            ),
        };
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(body)
            .child(
                h_flex()
                    .h(px(24.))
                    .flex_shrink_0()
                    .px_3()
                    .gap_3()
                    .justify_between()
                    .whitespace_nowrap()
                    .border_t_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(muted)
                    .child(t!("mappings_count", count = metrics.mappings))
                    .children(status),
            )
            .into_any_element()
    }

    fn render_switch_rows(
        &self,
        items: &[Item],
        depth: usize,
        profile: &BrowserProfile,
        locked: bool,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for item in items {
            let open = !profile.collapsed.contains(&item.id);
            let checked = profile.switches.contains(&item.id);
            let count = item.kind.has_content().then(|| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("mappings_count", count = store::count_rules(&item.content)))
                    .into_any_element()
            });
            let collapse_id = item.id.clone();
            let switch_id = item.id.clone();
            let row = tree_row::item_row(
                item,
                depth,
                RowState {
                    open,
                    active: false,
                    checked,
                    switch_disabled: locked,
                },
                count,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_profile_collapsed(&collapse_id, cx);
                }),
                cx.listener(move |this, on: &bool, _, cx| {
                    // Keep the row from toggling the switch a second time.
                    cx.stop_propagation();
                    this.switch_profile_item(switch_id.clone(), *on, cx);
                }),
                cx,
            );
            out.push(row.into_any_element());
            if item.kind == ItemKind::Folder && open {
                self.render_switch_rows(&item.children, depth + 1, profile, locked, out, cx);
            }
        }
    }

    /// Switch `id` in the selected profile with the hosts list rules,
    /// recording the previous switches as a revision.
    fn switch_profile_item(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.selected_profile() else {
            return;
        };
        let switches = self.store.set_switched(&profile.switches, &id, on);
        let Some(profile) = self.selected_profile_mut() else {
            return;
        };
        if profile.switches == switches {
            return;
        }
        profile.push_rev(RevKind::Selection);
        profile.switches = switches;
        self.persist(cx);
    }

    fn toggle_profile_collapsed(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(profile) = self.selected_profile_mut() else {
            return;
        };
        match profile.collapsed.iter().position(|c| c == id) {
            Some(ix) => {
                profile.collapsed.remove(ix);
            }
            None => profile.collapsed.push(id.to_string()),
        }
        self.persist(cx);
    }
}
