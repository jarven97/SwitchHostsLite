//! Shared UI formatting, icon mapping, and layout primitives across app views.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::PopupMenuItem,
    v_flex,
};
use gpui_kit::*;
use rust_i18n::t;

use super::SwitchHostsApp;
use crate::store::{FolderMode, Item, ItemKind};

pub(super) fn menu_entry(
    view: &Entity<SwitchHostsApp>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut SwitchHostsApp, &mut Window, &mut Context<SwitchHostsApp>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .on_click(move |_, window, cx| view.update(cx, |this, cx| f(this, window, cx)))
}

pub(super) fn labeled(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(control)
}

/// A labelled form block; callers append controls and hints.
pub(super) fn form_section(label: impl Into<SharedString>, color: Hsla) -> Div {
    v_flex()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(color)
                .child(label.into()),
        )
}

pub(super) fn badge_pill(
    text: impl Into<SharedString>,
    border: Hsla,
    muted: Hsla,
) -> Div {
    div()
        .flex_shrink_0()
        .px_1p5()
        .rounded(px(4.))
        .border_1()
        .border_color(border)
        .text_xs()
        .text_color(muted)
        .child(text.into())
}

pub(super) fn trash_action_buttons(
    prefix: &'static str,
    restore_id: String,
    purge_id: String,
    cx: &mut Context<SwitchHostsApp>,
) -> Div {
    h_flex()
        .gap_2()
        .child(
            Button::new(ElementId::Name(format!("{prefix}-restore").into()))
                .small()
                .icon(IconName::RotateCcw)
                .label(t!("restore"))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.restore_trash(restore_id.clone(), window, cx)
                })),
        )
        .child(
            Button::new(ElementId::Name(format!("{prefix}-purge").into()))
                .danger()
                .small()
                .label(t!("delete_permanently"))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.purge_trash(Some(purge_id.clone()), window, cx)
                })),
        )
}

pub(super) fn display_title(title: &str) -> SharedString {
    if title.trim().is_empty() {
        t!("untitled").into()
    } else {
        title.to_string().into()
    }
}

/// Width of a sheet: `preferred`, leaving part of a narrow window uncovered.
pub(super) fn sheet_width(preferred: Pixels, window: &Window) -> Pixels {
    preferred.min(window.viewport_size().width * 0.9)
}

/// Footer row of a sheet, spanning the full sheet width below a divider.
pub(super) fn sheet_footer(cx: &App) -> Div {
    // `Sheet` wraps its footer in 16px / 12px padding; cancel it so the divider reaches both edges.
    h_flex()
        .flex_1()
        .mx(px(-16.))
        .my(px(-12.))
        .px_4()
        .py_3()
        .justify_between()
        .border_t_1()
        .border_color(cx.theme().border)
}

pub(super) fn item_icon(item: &Item) -> IconName {
    match item.kind {
        ItemKind::Local => IconName::FileText,
        ItemKind::Remote => IconName::Globe,
        ItemKind::Folder if item.collapsed => IconName::Folder,
        ItemKind::Folder => IconName::FolderOpen,
        ItemKind::Group => IconName::Layers,
    }
}

pub(super) fn kind_icon(kind: ItemKind) -> IconName {
    match kind {
        ItemKind::Local => IconName::FileText,
        ItemKind::Remote => IconName::Globe,
        ItemKind::Group => IconName::Layers,
        ItemKind::Folder => IconName::Folder,
    }
}

pub(super) fn kind_label(kind: ItemKind) -> SharedString {
    match kind {
        ItemKind::Local => t!("kind_local"),
        ItemKind::Remote => t!("kind_remote"),
        ItemKind::Group => t!("kind_group"),
        ItemKind::Folder => t!("kind_folder"),
    }
    .into()
}

pub(super) fn folder_mode_label(mode: FolderMode) -> SharedString {
    match mode {
        FolderMode::Default => t!("choice_default"),
        FolderMode::Single => t!("choice_single"),
        FolderMode::Multi => t!("choice_multi"),
    }
    .into()
}
