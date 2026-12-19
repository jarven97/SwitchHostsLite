//! macOS `NSStatusItem` tray menu and Dock visibility toggling.

use std::cell::RefCell;

use gpui_kit::{App, AsyncApp, ForegroundExecutor};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread as _, DefinedClass as _, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObjectProtocol, NSSize, NSString};
use rust_i18n::t;

/// A template image: only the alpha channel (the shape) is used; AppKit
/// tints it black in light mode and white in dark mode. The PNG is 36 px
/// (@2x) for the ~18 pt menu bar.
const ICON_PNG: &[u8] = include_bytes!("../../../../assets/tray-template.png");
const ICON_SIZE: f64 = 18.;

struct Ivars {
    app: AsyncApp,
    executor: ForegroundExecutor,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the ivars do
    // not implement Drop; MainThreadOnly keeps every access on the thread
    // the App lives on.
    #[unsafe(super = objc2::runtime::NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct TrayTarget;

    unsafe impl NSObjectProtocol for TrayTarget {}

    impl TrayTarget {
        #[unsafe(method(showWindow:))]
        fn show_window(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let app = ivars.app.clone();
            ivars
                .executor
                .spawn(async move {
                    app.update(super::show);
                })
                .detach();
        }

        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let app = ivars.app.clone();
            ivars
                .executor
                .spawn(async move {
                    app.update(|cx| cx.quit());
                })
                .detach();
        }
    }
);

impl TrayTarget {
    fn new(mtm: objc2::MainThreadMarker, ivars: Ivars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSObject's init takes no arguments and returns self.
        unsafe { msg_send![super(this), init] }
    }
}

// NSMenuItem's target is weak, and the status bar item must outlive init;
// both live until the process ends.
thread_local! {
    static KEEP: RefCell<Option<(Retained<TrayTarget>, Retained<NSStatusItem>)>> =
        const { RefCell::new(None) };
}

pub fn init(cx: &mut App) {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let target = TrayTarget::new(
        mtm,
        Ivars {
            app: cx.to_async(),
            executor: cx.foreground_executor().clone(),
        },
    );

    let menu = NSMenu::new(mtm);
    // SAFETY: the selectors exist on TrayTarget, the strings are valid,
    // and the target outlives the menu through KEEP.
    unsafe {
        let show = menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(&t!("tray_show")),
            Some(sel!(showWindow:)),
            &NSString::from_str(""),
        );
        show.setTarget(Some(&target));
        let quit = menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(&t!("tray_quit")),
            Some(sel!(quitApp:)),
            &NSString::from_str(""),
        );
        quit.setTarget(Some(&target));
    }

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let data = NSData::with_bytes(ICON_PNG);
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            image.setSize(NSSize::new(ICON_SIZE, ICON_SIZE));
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
    }
    item.setMenu(Some(&menu));
    KEEP.with(|keep| *keep.borrow_mut() = Some((target, item)));
}

pub fn show(cx: &mut App) {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        // A hidden app is menu-bar only; a visible window is a normal Dock app.
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.unhide(None);
    }
    // A window created hidden at login was never ordered on-screen; bring it
    // front so the tray's Show entry makes it visible too.
    if let Some(handle) = cx.windows().into_iter().next() {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
    cx.activate(true);
}

/// Drop the Dock tile while the window is closed, leaving the app in the
/// menu bar only.
pub fn enter_accessory() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm)
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
}
