//! Browser profile info panel: settings controls, tile/color pickers, and trash info.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Colorize as _, Disableable as _, Icon, Sizable as _,
    attachment::{Attachment, AttachmentMedia},
    button::{Button, ButtonVariants as _},
    color_picker::ColorPicker,
    h_flex,
    input::Input,
    menu::{DropdownMenu as _, PopupMenuItem},
    radio::{Radio, RadioGroup},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use super::{mode_hint, mode_label};
use crate::app::SwitchHostsApp;
use crate::app::right_panel::{field, heading};
use crate::app::ui_helpers::{display_title, labeled, trash_action_buttons};
use crate::browser::{self, BrowserKind, BrowserProfile, ProfileMode};
use crate::store::{self, TrashedProfile};

const MODES: [ProfileMode; 3] = [ProfileMode::Independent, ProfileMode::Ephemeral, ProfileMode::Default];

impl SwitchHostsApp {
    fn image_controls(
        &self,
        profile: &BrowserProfile,
        locked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let tile = self.profile_tile(profile);
        let hovered = self
            .profile_inputs
            .as_ref()
            .is_some_and(|inputs| inputs.tile_hovered.get());

        let media = AttachmentMedia::new()
            .when_some(tile.clone(), |this, tile| this.src(tile))
            .when_none(&tile, |this| {
                this.child(Icon::new(IconName::Globe).text_color(muted))
            });
        let attachment = Attachment::new()
            .with_size(gpui_kit::component::Size::Small)
            .axis(Axis::Vertical)
            .media(media);

        const TILE: f32 = 48.;
        const RING: f32 = 4.;

        div()
            .id("profile-icon-tile")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .size(px(TILE + RING * 2.))
            .ml(px(-RING))
            .mt(px(-RING))
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                let Some(inputs) = &this.profile_inputs else {
                    return;
                };
                if inputs.tile_hovered.replace(*hovered) != *hovered {
                    cx.notify();
                }
            }))
            .child(attachment)
            .when(cfg!(any(target_os = "macos", windows)) && hovered && !locked, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset(px(RING))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(gpui_kit::black().opacity(0.55))
                        .child(
                            div()
                                .id("profile-icon-replace")
                                .size(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .child(
                                    Icon::new(IconName::PencilLine)
                                        .with_size(px(14.))
                                        .text_color(gpui_kit::white()),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.choose_profile_image(cx)
                                })),
                        ),
                )
            })
            .when(hovered && !locked && profile.custom_image, |this| {
                this.child(
                    div()
                        .id("profile-icon-clear")
                        .absolute()
                        .top(px(0.))
                        .right(px(0.))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(gpui_kit::black().opacity(0.65))
                        .hover(|this| this.bg(gpui_kit::black().opacity(0.85)))
                        .cursor_pointer()
                        .child(
                            Icon::new(IconName::Close)
                                .with_size(px(11.))
                                .text_color(gpui_kit::white()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.reset_profile_image(cx))),
                )
            })
            .into_any_element()
    }

    fn color_controls(&self, locked: bool, cx: &Context<Self>) -> AnyElement {
        let Some(inputs) = &self.profile_inputs else {
            return div().into_any_element();
        };
        let open = inputs.color.read(cx).is_open();
        if !inputs.picker_open.replace(open) && open {
            inputs.color_rev.set(false);
        }
        let marked = inputs.color.read(cx).value().is_some();
        let theme = cx.theme();
        let (bg, fg) = (theme.input_background(), theme.foreground);

        if locked {
            let value = inputs.color.read(cx).value();
            return h_flex()
                .id("profile-color-field")
                .w_full()
                .h(px(30.))
                .items_center()
                .gap_2()
                .px_2()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .border_1()
                .border_color(theme.input)
                .rounded(theme.radius)
                .when_some(value, |this, c| {
                    this.child(div().flex_shrink_0().size(px(14.)).rounded(px(3.)).bg(c))
                })
                .child(div().flex_1().min_w_0().truncate().child(match value {
                    Some(c) => SharedString::from(c.to_hex()),
                    None => t!("profile_color_placeholder").into(),
                }))
                .into_any_element();
        }

        h_flex()
            .id("profile-color-field")
            .w_full()
            .h(px(30.))
            .items_center()
            .gap_2()
            .px_2()
            .bg(bg)
            .text_color(fg)
            .border_1()
            .border_color(if open { theme.ring } else { theme.input })
            .rounded(theme.radius)
            .child(
                div().flex_1().min_w_0().overflow_hidden().child(
                    ColorPicker::new(&inputs.color)
                        .featured_colors(browser::TILE_PALETTE.map(browser::color_to_hsla).to_vec())
                        .when(marked, |this| {
                            this.label(
                                inputs
                                    .color
                                    .read(cx)
                                    .value()
                                    .map(|c| c.to_hex())
                                    .unwrap_or_default(),
                            )
                        })
                        .when(!marked, |this| this.label(t!("profile_color_placeholder")))
                        .with_size(gpui_kit::component::Size::Small),
                ),
            )
            .when(!marked, |this| {
                this.child(
                    Icon::new(IconName::ChevronDown)
                        .xsmall()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground),
                )
            })
            .when(marked, |this| {
                this.child(
                    div()
                        .id("tile-color-clear")
                        .flex_shrink_0()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .rounded(theme.radius / 2.)
                        .hover(|this| this.bg(theme.muted))
                        .child(Icon::new(IconName::Close).xsmall().text_color(theme.muted_foreground))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(inputs) = &this.profile_inputs {
                                inputs.color_rev.set(false);
                                let color = inputs.color.clone();
                                color.update(cx, |state, cx| state.clear_value(window, cx));
                            }
                            this.set_profile_color(None, cx);
                        })),
                )
            })
            .into_any_element()
    }

    pub(in crate::app) fn render_profile_right(
        &self,
        profile: &BrowserProfile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        // A running browser holds the identity it was launched with; editing
        // the profile now would desync it, so the whole panel is read-only
        // until it is stopped.
        let locked = self.profile_running(profile);
        let name = self
            .profile_inputs
            .as_ref()
            .map(|inputs| Input::new(&inputs.name).disabled(locked));
        let path = self
            .profile_inputs
            .as_ref()
            .map(|inputs| Input::new(&inputs.path).disabled(locked));
        let color_controls = self.color_controls(locked, cx);
        let image_controls = Some(self.image_controls(profile, locked, cx));

        let browser_view = cx.entity();
        let browser_menu = Button::new("profile-browser")
            .outline()
            .small()
            .w_full()
            .label(profile.browser.name())
            .dropdown_caret(true)
            .disabled(locked)
            .cursor_pointer()
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
                let current = browser_view.read(cx).selected_profile().map(|p| p.browser);
                let mut menu = menu;
                for kind in BrowserKind::ALL {
                    let view = browser_view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(kind.name())
                            .checked(current == Some(kind))
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| this.set_profile_browser(kind, cx))
                            }),
                    );
                }
                menu
            });

        let mode_view = cx.entity();
        let radios = RadioGroup::vertical("profile-mode")
            .selected_index(MODES.iter().position(|m| *m == profile.mode))
            .disabled(locked)
            .children(MODES.map(|mode| {
                Radio::new(ElementId::Name(format!("profile-mode-{mode:?}").into()))
                    .label(mode_label(mode))
                    .cursor_pointer()
            }))
            .on_click(move |ix: &usize, _, cx| {
                let mode = MODES[*ix];
                mode_view.update(cx, |this, cx| this.set_profile_mode(mode, cx));
            });

        v_flex()
            .gap_4()
            .child(heading(IconName::Globe, display_title(&profile.name)))
            .child(labeled(t!("profile_name"), div().children(name), cx))
            .child(labeled(t!("profile_browser"), browser_menu, cx))
            .child(
                labeled(
                    t!("profile_path"),
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().flex_1().min_w_0().children(path))
                        .child(
                            Button::new("profile-path-choose")
                                .outline()
                                .small()
                                .icon(IconName::FolderOpen)
                                .tooltip(t!("choose_path"))
                                .disabled(locked)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.choose_profile_path(cx))),
                        ),
                    cx,
                )
                .child(div().text_xs().text_color(muted).child(t!("profile_path_hint"))),
            )
            .child(labeled(t!("profile_mode"), radios, cx))
            .child(div().text_xs().text_color(muted).child(mode_hint(profile.mode, profile.browser)))
            .when(profile.mode != ProfileMode::Default, |this| {
                this.child(labeled(t!("profile_color"), color_controls, cx))
                    .child(div().text_xs().text_color(muted).child(t!("profile_color_hint")))
                    .when_some(image_controls, |this, controls| {
                        this.child(labeled(t!("profile_image"), controls, cx))
                            .child(div().text_xs().text_color(muted).child(t!("profile_image_hint")))
                    })
            })
            .child(
                Button::new("profile-delete")
                    .ghost()
                    .small()
                    .when(!locked, |this| this.text_color(theme.danger))
                    .icon(IconName::Trash)
                    .label(t!("move_to_trash"))
                    .disabled(locked)
                    .cursor_pointer()
                    .on_click(cx.listener({
                        let id = profile.id.clone();
                        move |this, _, window, cx| this.confirm_delete_profile(id.clone(), window, cx)
                    })),
            )
            .into_any_element()
    }

    pub(in crate::app) fn render_trash_profile_info(
        &self,
        trash: &TrashedProfile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let profile = &trash.profile;
        let (restore_id, purge_id) = (profile.id.clone(), profile.id.clone());
        v_flex()
            .gap_3()
            .child(heading(IconName::Globe, display_title(&profile.name)))
            .child(field(t!("profile_browser"), profile.browser.name(), cx))
            .child(field(t!("profile_mode"), mode_label(profile.mode), cx))
            .child(field(t!("deleted_at"), store::format_time(trash.deleted_at), cx))
            .child(trash_action_buttons("trash-profile", restore_id, purge_id, cx))
            .into_any_element()
    }
}
