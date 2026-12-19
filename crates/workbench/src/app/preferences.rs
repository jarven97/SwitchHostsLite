use std::{rc::Rc, time::Duration};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Theme, ThemeMode, ThemeRegistry,
    WindowExt as _,
    button::{Toggle, ToggleGroup, ToggleVariants as _},
    checkbox::Checkbox,
    h_flex,
    highlighter::HighlightTheme,
    input::CursorBlink,
    radio::{Radio, RadioGroup},
    select::{SearchableVec, Select, SelectEvent, SelectState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use super::ui_helpers::form_section;
use super::{SwitchHostsApp, TOP_BAR_HEIGHT};
#[cfg(any(target_os = "macos", windows))]
use crate::autostart;
#[cfg(any(target_os = "macos", windows))]
use gpui_kit::component::notification::Notification;
use crate::i18n::Lang;
#[cfg(any(target_os = "macos", windows))]
use crate::i18n::error_text;
use crate::settings::{LanguagePref, Settings, ThemePref};
use crate::{highlight, themes};

type ColorThemeSelect = Entity<SelectState<SearchableVec<SharedString>>>;

const CARET_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Optional host props and behavior overrides for mounting SwitchHostsLite
/// inside a custom host shell. Unset fields fall back to native default behavior.
#[derive(Clone, Default)]
pub struct HostOptions {
    pub titlebar_height: Option<Pixels>,
    pub titlebar_leading_inset: Option<Pixels>,
    pub titlebar_leading_inset_fn: Option<Rc<dyn Fn() -> Option<Pixels>>>,
    pub window_corner_radius: Option<Pixels>,
    pub on_theme_change: Option<Rc<dyn Fn(WindowAppearance, &mut App)>>,
    pub on_locale_change: Option<Rc<dyn Fn(&'static str, &mut App)>>,
}

impl HostOptions {
    pub fn resolved_titlebar_leading_inset(&self) -> Option<Pixels> {
        if let Some(f) = &self.titlebar_leading_inset_fn {
            return f();
        }
        self.titlebar_leading_inset
    }

    pub fn apply_theme(&self, appearance: WindowAppearance, cx: &mut App) {
        if let Some(on_theme_change) = self.on_theme_change.clone() {
            on_theme_change(appearance, cx);
        } else {
            apply_theme_direct(appearance, cx);
        }
    }

    pub fn apply_locale(&self, locale: &'static str, cx: &mut App) {
        if let Some(on_locale_change) = self.on_locale_change.clone() {
            on_locale_change(locale, cx);
        } else {
            apply_locale_direct(locale);
        }
        cx.refresh_windows();
    }

    /// Runs `f` inside SwitchHostsLite's configured locale when a host manages
    /// per-app locale isolation (`on_locale_change` is set); otherwise executes
    /// `f` directly with zero overhead.
    pub fn with_locale_scope<R>(&self, cx: &App, f: impl FnOnce() -> R) -> R {
        if self.on_locale_change.is_none() {
            return f();
        }
        let locale = Settings::global(cx)
            .language
            .lang()
            .unwrap_or_else(Lang::system)
            .locale();
        with_scoped_locale(locale, f)
    }
}

fn with_scoped_locale<R>(locale: &str, f: impl FnOnce() -> R) -> R {
    struct LocaleGuard(Option<String>);
    impl Drop for LocaleGuard {
        fn drop(&mut self) {
            if let Some(saved) = self.0.take() {
                apply_locale_direct(&saved);
            }
        }
    }
    let saved = rust_i18n::locale().to_string();
    apply_locale_direct(locale);
    let _guard = LocaleGuard(Some(saved));
    f()
}

/// Applies `locale` directly to SwitchHostsLite's i18n globals.
/// Embedded hosts call this inside a render/layout scope to isolate SwitchHostsLite's locale.
pub fn apply_locale_direct(locale: &str) {
    rust_i18n::set_locale(locale);
    gpui_kit::component::set_locale(locale);
}

/// Switch to the preferred mode for `appearance`, the system's light or dark
/// mode, with the preferred color themes.
pub fn apply_theme(appearance: WindowAppearance, cx: &mut App) {
    apply_theme_direct(appearance, cx);
}

/// Applies SwitchHostsLite's configured theme directly to the active GPUI global `Theme`.
/// Embedded hosts invoke this inside a theme-capture scope to build an isolated snapshot.
pub fn apply_theme_direct(appearance: WindowAppearance, cx: &mut App) {
    let settings = Settings::global(cx);
    let mode = settings.theme.mode(appearance);
    let registry = ThemeRegistry::global(cx);
    let themes = registry.themes();
    let light = themes::pick(themes, settings.light_theme.as_deref(), ThemeMode::Light, registry.default_light_theme());
    let dark = themes::pick(themes, settings.dark_theme.as_deref(), ThemeMode::Dark, registry.default_dark_theme());

    let current = cx.theme();
    if current.mode != mode || !Rc::ptr_eq(&current.light_theme, &light) || !Rc::ptr_eq(&current.dark_theme, &dark) {
        let theme = Theme::global_mut(cx);
        reset_theme_file_fields(theme, mode);
        theme.light_theme = light;
        theme.dark_theme = dark;
        Theme::change(mode, None, cx);
    }
    // Sheets otherwise start at the component library's own, shorter title
    // bar height and cover the bottom of ours.
    Theme::update(cx, |theme| {
        theme.sheet.margin_top = TOP_BAR_HEIGHT;
        // A blinking caret repaints the window twice a second, also while the
        // window is in the background, so it stops once the user is idle.
        theme.cursor_blink = CursorBlink::default().with_idle_timeout(CARET_IDLE_TIMEOUT);
    });
    highlight::set_theme_colors(mode.is_dark(), cx.theme().danger);
}

/// A theme file only overrides what it names, so undo whatever the previous
/// one set before applying the next.
fn reset_theme_file_fields(theme: &mut Theme, mode: ThemeMode) {
    let defaults = Theme::default();
    theme.font_family = defaults.font_family;
    theme.font_size = defaults.font_size;
    theme.mono_font_family = defaults.mono_font_family;
    theme.mono_font_size = defaults.mono_font_size;
    theme.radius = defaults.radius;
    theme.radius_lg = defaults.radius_lg;
    theme.shadow = defaults.shadow;
    theme.highlight_theme = if mode.is_dark() {
        HighlightTheme::default_dark()
    } else {
        HighlightTheme::default_light()
    };
}

pub fn apply_language(cx: &mut App) {
    Settings::global(cx).language.lang().unwrap_or_else(Lang::system).apply();
    cx.refresh_windows();
}

fn default_color_theme(mode: ThemeMode, cx: &App) -> &Rc<gpui_kit::component::ThemeConfig> {
    let registry = ThemeRegistry::global(cx);
    if mode.is_dark() {
        registry.default_dark_theme()
    } else {
        registry.default_light_theme()
    }
}

pub fn theme_label(theme: ThemePref) -> SharedString {
    match theme {
        ThemePref::System => t!("follow_system"),
        ThemePref::Light => t!("theme_light"),
        ThemePref::Dark => t!("theme_dark"),
    }
    .into()
}

fn language_label(language: LanguagePref) -> SharedString {
    language.lang().map_or_else(|| t!("follow_system").into(), |lang| lang.native_name().into())
}

fn color_theme_field(label: impl Into<SharedString>, select: &ColorThemeSelect, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(label.into()))
        .child(Select::new(select).menu_max_h(px(220.)).cursor_pointer())
}

impl SwitchHostsApp {
    pub(super) fn set_theme(&self, theme: ThemePref, window: &mut Window, cx: &mut App) {
        Settings::update(cx, |s| s.theme = theme);
        self.host_options.apply_theme(window.appearance(), cx);
    }

    pub(super) fn set_language(&self, language: LanguagePref, cx: &mut App) {
        Settings::update(cx, |s| s.language = language);
        let lang = Settings::global(cx).language.lang().unwrap_or_else(Lang::system);
        self.host_options.apply_locale(lang.locale(), cx);
    }

    fn set_color_theme(
        &self,
        mode: ThemeMode,
        name: &SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        let name = (*name != default_color_theme(mode, cx).name).then(|| name.to_string());
        Settings::update(cx, |s| match mode {
            ThemeMode::Light => s.light_theme = name,
            ThemeMode::Dark => s.dark_theme = name,
        });
        self.host_options.apply_theme(window.appearance(), cx);
    }

    /// A searchable select of the color themes for `mode` that applies the
    /// picked one right away.
    fn color_theme_select(
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (ColorThemeSelect, Subscription) {
        let current = match mode {
            ThemeMode::Light => cx.theme().light_theme.name.clone(),
            ThemeMode::Dark => cx.theme().dark_theme.name.clone(),
        };
        let default = default_color_theme(mode, cx).name.clone();
        let names = themes::names(ThemeRegistry::global(cx).themes(), mode, &default);
        let selected = names.iter().position(|name| *name == current).map(IndexPath::new);
        let select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(names), selected, window, cx).searchable(true)
        });
        let sub = cx.subscribe_in(&select, window, move |this, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(name)) = event {
                this.set_color_theme(mode, name, window, cx);
            }
        });
        (select, sub)
    }

    pub(super) fn open_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let (light_select, light_sub) = Self::color_theme_select(ThemeMode::Light, window, cx);
        let (dark_select, dark_sub) = Self::color_theme_select(ThemeMode::Dark, window, cx);
        self.preferences_subs = vec![light_sub, dark_sub];
        window.open_dialog(cx, move |dialog, _, cx| {
            let host_options = view.read(cx).host_options.clone();
            host_options.with_locale_scope(cx, || {
                let settings = Settings::global(cx);
                let multi = view.read(cx).store.multi_select;
                let (primary, primary_fg) = (cx.theme().primary, cx.theme().primary_foreground);

                let lang_view = view.clone();
                let language = RadioGroup::vertical("pref-language")
                    .selected_index(LanguagePref::ALL.iter().position(|l| *l == settings.language))
                    .children(LanguagePref::ALL.map(|l| {
                        Radio::new(ElementId::Name(format!("pref-language-{l:?}").into()))
                            .label(language_label(l))
                            .cursor_pointer()
                    }))
                    .on_click(move |ix: &usize, _, cx| {
                        let picked = LanguagePref::ALL[*ix];
                        lang_view.update(cx, |this, cx| this.set_language(picked, cx));
                    });

                let current = settings.theme;
                let theme_view = view.clone();
                let theme = ToggleGroup::new("pref-theme")
                    .outline()
                    .segmented()
                    .w_full()
                    .children(ThemePref::ALL.map(|p| {
                        let checked = p == current;
                        Toggle::new(ElementId::Name(format!("pref-theme-{p:?}").into()))
                            .flex_1()
                            .label(theme_label(p))
                            .checked(checked)
                            .cursor_pointer()
                            .when(checked, |this| {
                                this.bg(primary).text_color(primary_fg).border_color(primary)
                            })
                    }))
                    .on_click(move |checks: &Vec<bool>, window, cx| {
                        let picked = checks
                            .iter()
                            .zip(ThemePref::ALL)
                            .find(|(checked, p)| **checked && *p != current)
                            .map(|(_, p)| p);
                        if let Some(picked) = picked {
                            theme_view.update(cx, |this, cx| this.set_theme(picked, window, cx));
                        }
                    });

                let color_themes = h_flex()
                    .gap_3()
                    .child(color_theme_field(t!("light_color_theme"), &light_select, cx))
                    .child(color_theme_field(t!("dark_color_theme"), &dark_select, cx));

                let multi_view = view.clone();
                let multi_select = Checkbox::new("pref-multi")
                    .label(SharedString::from(t!("multi_select")))
                    .checked(multi)
                    .cursor_pointer()
                    .on_click(move |checked: &bool, window, cx| {
                        let checked = *checked;
                        multi_view.update(cx, |this, cx| this.set_multi_select(checked, window, cx));
                    });

                let check_updates = Checkbox::new("pref-check-updates")
                    .label(SharedString::from(t!("auto_check_updates")))
                    .checked(settings.check_updates)
                    .cursor_pointer()
                    .on_click(|checked: &bool, _, cx| {
                        let checked = *checked;
                        Settings::update(cx, |s| s.check_updates = checked);
                    });

                let mut general = v_flex().gap_3().child(multi_select).child(check_updates);
                #[cfg(any(target_os = "macos", windows))]
                {
                    let start_in_tray = Checkbox::new("pref-start-in-tray")
                        .label(SharedString::from(t!("start_in_tray")))
                        .checked(settings.start_in_tray)
                        .disabled(!settings.launch_at_login)
                        .when(settings.launch_at_login, |this| this.cursor_pointer())
                        .on_click(|checked: &bool, _, cx| {
                            let checked = *checked;
                            Settings::update(cx, |s| s.start_in_tray = checked);
                        });
                    general = general
                        .child(
                            Checkbox::new("pref-launch-at-login")
                                .label(SharedString::from(t!("launch_at_login")))
                                .checked(settings.launch_at_login)
                                .cursor_pointer()
                                .on_click(|checked: &bool, window, cx| {
                                    let checked = *checked;
                                    if let Err(err) = autostart::set(checked) {
                                        window.push_notification(
                                            Notification::error(error_text(&err)),
                                            cx,
                                        );
                                        return;
                                    }
                                    Settings::update(cx, |s| s.launch_at_login = checked);
                                    // Toggle the tray option's enabled state with it.
                                    cx.refresh_windows();
                                }),
                        )
                        .child(start_in_tray);
                }

                let fg = cx.theme().foreground;
                dialog.title(t!("preferences")).w(px(420.)).child(
                    v_flex()
                        .gap_5()
                        .pb_2()
                        .child(form_section(t!("language"), fg).child(language))
                        .child(form_section(t!("theme"), fg).child(theme).child(color_themes))
                        .child(general),
                )
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{HostOptions, apply_locale_direct, with_scoped_locale};
    use gpui_kit::px;
    use std::rc::Rc;

    #[::core::prelude::v1::test]
    fn host_options_resolves_dynamic_inset_over_static() {
        let opts = HostOptions {
            titlebar_leading_inset: Some(px(76.)),
            titlebar_leading_inset_fn: Some(Rc::new(|| Some(px(12.)))),
            ..Default::default()
        };
        assert_eq!(opts.resolved_titlebar_leading_inset(), Some(px(12.)));

        let static_only = HostOptions {
            titlebar_leading_inset: Some(px(76.)),
            ..Default::default()
        };
        assert_eq!(static_only.resolved_titlebar_leading_inset(), Some(px(76.)));
        assert_eq!(HostOptions::default().resolved_titlebar_leading_inset(), None);
    }

    #[::core::prelude::v1::test]
    fn scoped_locale_restores_previous_locale() {
        apply_locale_direct("en");
        let inside = with_scoped_locale("zh-CN", || rust_i18n::locale().to_string());
        assert_eq!(inside, "zh-CN");
        assert_eq!(&*rust_i18n::locale(), "en");
    }
}
