use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _,
    input::{EditorState, InputEvent},
    notification::Notification,
    v_flex,
};
use gpui_kit::*;

use crate::backend::{WorkbenchBackend, WorkbenchService};
use crate::browser::{self, BrowserProfile};
use crate::settings::{Settings, ThemePref};
use crate::store::{History, Item, ItemKind, Store, StoreWriteGate, TrashItem};
#[cfg(any(target_os = "macos", windows))]
use crate::tray;
use crate::{editor_ops, highlight, hosts, panels, store};

mod backup;
mod browser_actions;
mod browser_panel;
mod edit_sheet;
mod history_sheet;
mod hosts_actions;
mod icon_sidebar;
mod list_panel;
mod main_panel;
mod preferences;
mod right_panel;
mod splitter;
mod tree_row;
mod ui_helpers;

pub use preferences::{HostOptions, apply_locale_direct, apply_theme_direct};

/// Lightweight snapshot of a hosts entry for host-level system trays (such as Playground Web OS).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayHostItem {
    pub id: String,
    pub title: String,
    pub on: bool,
    pub is_folder: bool,
    pub depth: usize,
}

use edit_sheet::EditDraft;
use splitter::PanelEdge;
use ui_helpers::item_icon;

actions!(
    switch_hosts,
    [ToggleComment, MoveLineUp, MoveLineDown, DuplicateLine, DeleteLine]
);

/// Key context of the code editor, excluding single-line inputs.
const EDITOR_CONTEXT: &str = "Input && mode == editor";
const AUTO_APPLY_DELAY: Duration = Duration::from_millis(1000);
/// Typing is written to disk once it pauses this long.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// Profile icon recomposition waits this long after the last color tick.
const TILE_REFRESH_DELAY: Duration = Duration::from_millis(150);
/// How often the open browser view re-probes browser processes.
const RUNNING_POLL: Duration = Duration::from_secs(2);
/// How often remote items are scanned for a due refresh.
const REMOTE_POLL: Duration = Duration::from_secs(60);
/// Height of the window title bar, which doubles as the main toolbar.
pub const TOP_BAR_HEIGHT: Pixels = px(44.);

/// Load the preferences and apply their language and theme.
pub fn init(backend: Arc<dyn WorkbenchBackend>, cx: &mut App) {
    cx.set_global(WorkbenchService::new(Arc::clone(&backend)));
    cx.set_global(Settings::load(&*backend));
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    if Settings::global(cx).launch_at_login {
        crate::autostart::repair();
    }
    preferences::apply_language(cx);
    let appearance = cx.window_appearance();
    preferences::apply_theme(appearance, cx);
}

pub fn bind_keys(cx: &mut App) {
    let editor = Some(EDITOR_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("ctrl-/", ToggleComment, editor),
        KeyBinding::new("alt-up", MoveLineUp, editor),
        KeyBinding::new("alt-down", MoveLineDown, editor),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-/", ToggleComment, editor),
        KeyBinding::new("cmd-shift-d", DuplicateLine, editor),
        KeyBinding::new("cmd-shift-k", DeleteLine, editor),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-d", DuplicateLine, editor),
        KeyBinding::new("ctrl-shift-k", DeleteLine, editor),
    ]);
}

#[derive(Clone, PartialEq)]
enum Selection {
    System,
    Item(String),
    /// The browser profile view, with the selected profile.
    Browser(Option<String>),
    /// The trash view, with the selected trash entry.
    Trash(Option<String>),
}

/// What the main panel currently shows.
enum Current<'a> {
    System,
    Item(&'a Item),
    Browser(&'a BrowserProfile),
    Trash(&'a TrashItem),
    TrashProfile(&'a crate::store::TrashedProfile),
    None,
}

/// Which revisions the history sheet lists.
#[derive(Clone, PartialEq)]
enum HistoryScope {
    Hosts,
    Profile(String),
}

/// One row of the unified trash list, newest first.
pub(super) struct TrashRow {
    pub id: String,
    pub profile: bool,
    pub icon: IconName,
    pub title: String,
    pub deleted_at: i64,
}

#[derive(Clone, Copy)]
pub(super) struct ProfileMetrics {
    pub mappings: usize,
    pub block: Option<browser::Block>,
}

pub struct SwitchHostsApp {
    store: Store,
    /// Loaded only while the history sheet is open.
    history: Option<History>,
    selected: Selection,
    /// Selection to return to when leaving the trash view.
    last_list_selection: Selection,
    /// Selection to return to when leaving the browser or trash view.
    last_hosts_selection: Selection,
    show_list: bool,
    show_info: bool,
    list_width: f32,
    browser_list_width: f32,
    tree_width: f32,
    info_width: f32,
    /// The divider being dragged, if any.
    resize: Option<splitter::PanelResize>,
    history_selected: Option<String>,
    history_scope: HistoryScope,
    /// Profiles this app launched, by id, with the browser's pid.
    launched: HashMap<String, u32>,
    /// Profiles whose own browser instance is detected externally.
    profile_procs: HashSet<String>,
    /// Whether the main window is currently active (foreground/focused).
    window_active: bool,
    /// Bumped when the browser view opens or polling pauses, so older loops stop.
    running_generation: u64,
    /// Remote items with a fetch in flight.
    refreshing: HashSet<String>,
    /// Profiles currently starting up.
    launching: HashSet<String>,
    /// Profiles currently shutting down.
    stopping: HashSet<String>,
    profile_inputs: Option<browser_panel::ProfileInputs>,
    system_hosts: String,
    /// Modification stamp of the system hosts when it was last read.
    system_stamp: Option<hosts::Stamp>,
    editor: Entity<EditorState>,
    /// Exists only while the history sheet is open.
    history_editor: Option<Entity<EditorState>>,
    edit_draft: Option<EditDraft>,
    /// The item being dragged in the list; stale once no drag is active.
    drag: Option<list_panel::DragState>,
    applying: bool,
    apply_queued: bool,
    /// Whether the system hosts reflects the enabled items; `None` once
    /// either changed. Rendering reads it on every frame.
    applied: Cell<Option<bool>>,
    /// Rule count of the current selection, `None` once it may have changed.
    rules: Cell<Option<usize>>,
    /// Cached per-profile mapping count and launch block status.
    profile_metrics: RefCell<HashMap<String, ProfileMetrics>>,
    /// Cached per-item non-comment rule count.
    item_rules: RefCell<HashMap<String, usize>>,
    /// Cached `tile::ensure` paths per profile (including `None` on missing browser).
    tile_paths: RefCell<HashMap<String, Option<PathBuf>>>,
    /// Whether the local editor has unsynced text not yet copied to `self.store`.
    editor_dirty: bool,
    /// Whether the store has edits not yet written to disk.
    save_pending: bool,
    /// Monotonic counter so background saves never overwrite newer snapshots.
    save_seq: u64,
    /// Per-instance write gate coordinating background saves and quit flushes.
    save_gate: StoreWriteGate,
    /// Bumped on every deferred save so only the last timer writes.
    save_generation: u64,
    /// Profiles waiting for a debounced icon recomposite after color drags.
    dirty_tiles: HashSet<String>,
    /// Bumped when scheduling a debounced tile refresh.
    tile_refresh_generation: u64,
    /// Bumped on every edit so stale auto-apply timers do nothing.
    edit_generation: u64,
    /// Bumped on every store change, so a failed write only rolls back when
    /// nothing changed meanwhile.
    revision: u64,
    focus_handle: FocusHandle,
    backend: Arc<dyn WorkbenchBackend>,
    host_options: HostOptions,
    /// Replaced whenever the Preferences dialog opens so selects never leak.
    preferences_subs: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl SwitchHostsApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_backend(
            WorkbenchService::from_app(cx),
            HostOptions::default(),
            window,
            cx,
        )
    }

    pub fn new_with_backend(
        backend: Arc<dyn WorkbenchBackend>,
        host_options: HostOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = Store::load(&*backend);
        let system_stamp = hosts::system_stamp(&*backend);
        let system_hosts = hosts::read_system(&*backend);

        let editor = Self::new_editor(system_hosts.clone(), window, cx);

        // Re-apply once the window exists, since it knows the current appearance.
        if Settings::global(cx).theme == ThemePref::System {
            host_options.apply_theme(window.appearance(), cx);
        }

        #[cfg_attr(not(any(target_os = "macos", windows)), allow(unused_mut))]
        let mut subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _editor, event, window, cx| {
                if let InputEvent::Change = event
                    && let Some(item) = this.selected_item()
                    && item.kind == ItemKind::Local
                {
                    let id = item.id.clone();
                    this.editor_dirty = true;
                    this.revision += 1;
                    this.persist_later(cx);
                    this.schedule_auto_apply(id, window, cx);
                }
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                if Settings::global(cx).theme == ThemePref::System {
                    this.host_options.apply_theme(window.appearance(), cx);
                }
            }),
            // Pick up changes other programs made to the system hosts, and pause
            // browser process polling while the window is in the background.
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                if this.window_active {
                    if this.in_browser_view() {
                        this.start_running_poll(cx);
                    }
                    if this.reload_system_hosts(false) {
                        if this.selected == Selection::System {
                            this.refresh_editor(window, cx);
                        }
                        cx.notify();
                    }
                } else {
                    this.running_generation += 1;
                }
            }),
            cx.on_app_quit(|this, cx| {
                this.flush_save(cx);
                async {}
            }),
        ];

        #[cfg(any(target_os = "macos", windows))]
        subscriptions.push(cx.observe_global::<tray::HiddenState>(|this, cx| {
            if tray::is_hidden(cx) {
                this.running_generation += 1;
            } else {
                this.start_running_poll(cx);
            }
        }));
        let settings = Settings::global(cx);
        let window_active = window.is_window_active();

        let mut app = Self {
            store,
            backend,
            history: None,
            selected: Selection::System,
            last_list_selection: Selection::System,
            last_hosts_selection: Selection::System,
            show_list: true,
            show_info: false,
            list_width: panels::initial_width(settings.list_width),
            browser_list_width: panels::initial_width(settings.browser_list_width),
            tree_width: panels::initial_width(settings.tree_width),
            info_width: panels::initial_width(settings.info_width),
            resize: None,
            history_selected: None,
            history_scope: HistoryScope::Hosts,
            launched: HashMap::new(),
            profile_procs: HashSet::new(),
            window_active,
            running_generation: 0,
            refreshing: HashSet::new(),
            launching: HashSet::new(),
            stopping: HashSet::new(),
            profile_inputs: None,
            system_hosts,
            system_stamp,
            editor,
            history_editor: None,
            edit_draft: None,
            drag: None,
            applying: false,
            apply_queued: false,
            applied: Cell::new(None),
            rules: Cell::new(None),
            profile_metrics: RefCell::new(HashMap::new()),
            item_rules: RefCell::new(HashMap::new()),
            tile_paths: RefCell::new(HashMap::new()),
            editor_dirty: false,
            save_pending: false,
            save_seq: 0,
            save_gate: StoreWriteGate::default(),
            save_generation: 0,
            dirty_tiles: HashSet::new(),
            tile_refresh_generation: 0,
            edit_generation: 0,
            revision: 0,
            focus_handle: cx.focus_handle(),
            host_options,
            preferences_subs: Vec::new(),
            _subscriptions: subscriptions,
        };
        app.start_remote_poll(window, cx);
        app
    }

    fn new_editor(value: String, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("hosts")
                .soft_wrap(false)
                .default_value(value);
            state.set_highlighter_factory(highlight::factory(), cx);
            state
        })
    }

    // -- state helpers -------------------------------------------------------

    fn selected_id(&self) -> Option<&str> {
        match &self.selected {
            Selection::Item(id) => Some(id),
            _ => None,
        }
    }

    fn selected_item(&self) -> Option<&Item> {
        self.selected_id().and_then(|id| self.store.find(id))
    }

    fn selected_item_mut(&mut self) -> Option<&mut Item> {
        let id = self.selected_id()?.to_string();
        self.store.find_mut(&id)
    }

    fn trash_item(&self, id: &str) -> Option<&TrashItem> {
        self.store.trash.iter().find(|t| t.item.id == id)
    }

    fn selected_profile(&self) -> Option<&BrowserProfile> {
        match &self.selected {
            Selection::Browser(Some(id)) => self.store.profile(id),
            _ => None,
        }
    }

    fn selected_profile_mut(&mut self) -> Option<&mut BrowserProfile> {
        let id = match &self.selected {
            Selection::Browser(Some(id)) => id.clone(),
            _ => return None,
        };
        self.store.profile_mut(&id)
    }

    fn in_browser_view(&self) -> bool {
        matches!(self.selected, Selection::Browser(_))
    }

    /// Both kinds of deleted entries, newest first.
    fn trash_rows(&self) -> Vec<TrashRow> {
        let mut rows: Vec<TrashRow> = self
            .store
            .trash
            .iter()
            .map(|t| TrashRow {
                id: t.item.id.clone(),
                profile: false,
                icon: item_icon(&t.item),
                title: t.item.title.clone(),
                deleted_at: t.deleted_at,
            })
            .chain(self.store.trash_profiles.iter().map(|t| TrashRow {
                id: t.profile.id.clone(),
                profile: true,
                icon: IconName::Globe,
                title: t.profile.name.clone(),
                deleted_at: t.deleted_at,
            }))
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.deleted_at));
        rows
    }

    fn trash_first_id(&self) -> Option<String> {
        self.trash_rows().first().map(|row| row.id.clone())
    }

    fn current(&self) -> Current<'_> {
        match &self.selected {
            Selection::System => Current::System,
            Selection::Item(id) => self.store.find(id).map_or(Current::None, Current::Item),
            Selection::Browser(Some(id)) => self.store.profile(id).map_or(Current::None, Current::Browser),
            Selection::Browser(None) => Current::None,
            Selection::Trash(Some(id)) => match self.trash_item(id) {
                Some(trash) => Current::Trash(trash),
                None => self
                    .store
                    .trashed_profile(id)
                    .map_or(Current::None, Current::TrashProfile),
            },
            Selection::Trash(None) => Current::None,
        }
    }

    fn in_trash_view(&self) -> bool {
        matches!(self.selected, Selection::Trash(_))
    }

    /// Only local items are edited in the main editor.
    fn editor_readonly(&self) -> bool {
        self.in_browser_view()
            || !matches!(self.current(), Current::Item(item) if item.kind == ItemKind::Local)
    }

    fn is_applied(&self) -> bool {
        if let Some(applied) = self.applied.get() {
            return applied;
        }
        let applied = hosts::is_applied(&self.system_hosts, &self.store.enabled_content());
        self.applied.set(Some(applied));
        applied
    }

    /// Cached non-comment rule count for `item`.
    pub(super) fn item_rule_count(&self, item: &Item) -> usize {
        if let Some(&count) = self.item_rules.borrow().get(&item.id) {
            return count;
        }
        let count = store::count_rules(&item.content);
        self.item_rules.borrow_mut().insert(item.id.clone(), count);
        count
    }

    /// Cached profile picture path (`None` when the browser executable is missing).
    pub(super) fn profile_tile(&self, profile: &BrowserProfile) -> Option<PathBuf> {
        if let Some(cached) = self.tile_paths.borrow().get(&profile.id) {
            return cached.clone();
        }
        let path = crate::tile::ensure(profile);
        self.tile_paths.borrow_mut().insert(profile.id.clone(), path.clone());
        path
    }

    /// Number of rules in what the current selection stands for.
    fn rule_count(&self) -> usize {
        if let Some(rules) = self.rules.get() {
            return rules;
        }
        let rules = match self.current() {
            Current::System => store::count_rules(&self.system_hosts),
            Current::Item(item) if item.kind.has_content() => self.item_rule_count(item),
            Current::Item(item) => store::count_rules(&self.store.content_of(item, false)),
            Current::Browser(profile) => self.profile_metrics(profile).mappings,
            Current::TrashProfile(trash) => {
                browser::mappings(&self.store.switched_content(&trash.profile.switches)).len()
            }
            Current::Trash(_) | Current::None => 0,
        };
        self.rules.set(Some(rules));
        rules
    }

    /// Forget everything derived from the store or the system hosts.
    fn invalidate(&self) {
        self.applied.set(None);
        self.rules.set(None);
        self.profile_metrics.borrow_mut().clear();
        self.item_rules.borrow_mut().clear();
    }

    /// Copy any pending local-editor text into `self.store` before reading or
    /// saving the store.
    pub(super) fn sync_editor(&mut self, cx: &App) {
        if !self.editor_dirty {
            return;
        }
        self.editor_dirty = false;
        let text = self.editor.read(cx).text().to_string();
        if let Some(item) = self.selected_item_mut()
            && item.kind == ItemKind::Local
            && item.content != text
        {
            let id = item.id.clone();
            item.content = text;
            self.rules.set(None);
            self.item_rules.borrow_mut().remove(&id);
            self.profile_metrics.borrow_mut().clear();
            if self.store.is_effective(&id) {
                self.applied.set(None);
            }
        }
    }

    /// Snapshot the store and write it on the background executor.
    fn spawn_save(&mut self, cx: &mut Context<Self>) {
        self.save_seq += 1;
        let seq = self.save_seq;
        let snapshot = self.store.clone();
        let backend = Arc::clone(&self.backend);
        let gate = self.save_gate.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = gate.save_if_latest(&snapshot, &*backend, seq) {
                    eprintln!("save failed: {err:#}");
                }
            })
            .detach();
    }

    /// Write the store to disk asynchronously.
    fn persist(&mut self, cx: &mut Context<Self>) {
        self.sync_editor(cx);
        self.save_pending = false;
        self.spawn_save(cx);
        self.invalidate();
        cx.notify();
    }

    /// Write the store to disk once edits pause.
    fn persist_later(&mut self, cx: &mut Context<Self>) {
        self.save_pending = true;
        self.save_generation += 1;
        let generation = self.save_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| {
                if this.save_generation == generation {
                    this.flush_save_async(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn flush_save_async(&mut self, cx: &mut Context<Self>) {
        self.sync_editor(cx);
        if !self.save_pending {
            return;
        }
        self.save_pending = false;
        self.spawn_save(cx);
    }

    fn flush_save(&mut self, cx: &App) {
        self.sync_editor(cx);
        for id in self.dirty_tiles.drain() {
            crate::tile::remove(&id);
        }
        if self.save_pending {
            self.save_pending = false;
            self.save_seq += 1;
            if let Err(err) = self.save_gate.save_sync(&self.store, &*self.backend, self.save_seq) {
                eprintln!("save failed: {err:#}");
            }
        } else {
            self.save_gate.wait_pending();
        }
    }

    /// Re-read the system hosts when `force` is set or its modification
    /// stamp changed. Returns whether its content changed.
    fn reload_system_hosts(&mut self, force: bool) -> bool {
        let stamp = hosts::system_stamp(&*self.backend);
        if !force && stamp.is_some() && stamp == self.system_stamp {
            return false;
        }
        self.system_stamp = stamp;
        let text = hosts::read_system(&*self.backend);
        if text == self.system_hosts {
            return false;
        }
        self.system_hosts = text;
        self.invalidate();
        true
    }

    fn notify_error(window: &mut Window, message: impl Into<SharedString>, cx: &mut App) {
        window.push_notification(Notification::error(message.into()), cx);
    }

    /// Mutate the store. A change of the enabled content is written right
    /// away, asking for privileges when needed.
    fn mutate(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Store)) {
        self.sync_editor(cx);
        let before = self.store.enabled_content();
        f(&mut self.store);
        self.store_changed(window, cx);
        let after = self.store.enabled_content();
        if after != before {
            self.apply(Some(after), None, true, window, cx);
        }
    }

    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revision += 1;
        self.persist(cx);
        self.validate_selection(window, cx);
        self.refresh_preview(window, cx);
    }

    // -- selection -----------------------------------------------------------

    fn select(&mut self, selection: Selection, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == selection {
            return;
        }
        self.sync_editor(cx);
        if !matches!(selection, Selection::Trash(_)) {
            self.last_list_selection = selection.clone();
        }
        if matches!(selection, Selection::System | Selection::Item(_)) {
            self.last_hosts_selection = selection.clone();
        }
        let was_browser = self.in_browser_view();
        self.selected = selection;
        self.rules.set(None);
        if self.in_browser_view() {
            self.window_active = window.is_window_active();
            self.refresh_profile_inputs(window, cx);
            if !was_browser {
                self.start_running_poll(cx);
            }
        } else {
            self.profile_inputs = None;
        }
        self.refresh_editor(window, cx);
    }

    /// Fall back to a valid selection after items were removed.
    fn validate_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = match &self.selected {
            Selection::Item(id) if self.store.find(id).is_none() => Selection::System,
            Selection::Browser(Some(id)) if self.store.profile(id).is_none() => {
                Selection::Browser(self.store.profiles.first().map(|p| p.id.clone()))
            }
            Selection::Trash(Some(id))
                if self.trash_item(id).is_none() && self.store.trashed_profile(id).is_none() =>
            {
                Selection::Trash(self.trash_first_id())
            }
            _ => return,
        };
        self.select(selection, window, cx);
    }

    fn leave_trash_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select(self.last_list_selection.clone(), window, cx);
        self.validate_selection(window, cx);
    }

    /// Show the item list, or hide it when it is already shown.
    fn toggle_list_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_trash_view() {
            self.show_list = true;
            self.leave_trash_view(window, cx);
        } else {
            self.show_list = !self.show_list;
            cx.notify();
        }
    }

    fn toggle_trash_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_trash_view() {
            self.leave_trash_view(window, cx);
        } else {
            self.show_list = true;
            let first = self.trash_first_id();
            self.select(Selection::Trash(first), window, cx);
        }
    }

    fn enter_hosts_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_list = true;
        self.select(self.last_hosts_selection.clone(), window, cx);
        self.validate_selection(window, cx);
    }

    fn enter_browser_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_list = true;
        if self.in_browser_view() {
            cx.notify();
            return;
        }
        let first = self.store.profiles.first().map(|p| p.id.clone());
        self.select(Selection::Browser(first), window, cx);
    }

    /// The text the editor should show for the current selection.
    fn editor_text(&self) -> String {
        match self.current() {
            Current::System => self.system_hosts.clone(),
            Current::Item(item) => self.store.content_of(item, false),
            Current::Trash(trash) => self.store.content_of(&trash.item, true),
            // Profiles inject the hosts items they check themselves; this
            // preview is only used outside the browser view.
            Current::Browser(profile) => self.store.switched_content(&profile.switches),
            Current::TrashProfile(trash) => self.store.switched_content(&trash.profile.switches),
            Current::None => String::new(),
        }
    }

    /// Load the editor for the current selection, resetting cursor and undo
    /// history so they never carry over to another item.
    fn refresh_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == Selection::System {
            self.reload_system_hosts(false);
        }
        let content = self.editor_text();
        self.editor
            .update(cx, |state, cx| state.set_value(content, window, cx));
        cx.notify();
    }

    /// Reload a read-only preview (folder, group, …) whose text depends on
    /// other items. Editable items are the editor's own text and stay as is.
    fn refresh_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editor_readonly() {
            return;
        }
        let content = self.editor_text();
        if *self.editor.read(cx).text() != *content {
            self.editor
                .update(cx, |state, cx| state.set_value(content, window, cx));
        }
    }

    // -- editor commands -----------------------------------------------------

    fn run_editor_op(
        &mut self,
        op: fn(&str, Range<usize>) -> Option<editor_ops::Edit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.editor.read(cx);
        if self.editor_readonly()
            || !state.is_editable()
            || !state.focus_handle(cx).is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.editor.update(cx, |state, cx| {
            let text = state.text().to_string();
            let Some(edit) = op(&text, state.selected_range()) else {
                return;
            };
            let reversed = state.is_selection_reversed();
            let utf16 = |byte: usize| text[..byte].encode_utf16().count();
            let range = utf16(edit.range.start)..utf16(edit.range.end);
            state.replace_text_in_range(Some(range), &edit.new_text, window, cx);
            state.set_selected_range_with_direction(edit.selection, reversed, cx);
        });
    }

    /// The title bar's add button: a hosts item, or a profile in the browser view.
    fn add_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_browser_view() {
            self.add_profile(window, cx);
        } else if !self.in_trash_view() {
            self.open_add_sheet(window, cx);
        }
    }

    /// Flat list of hosts items in display order for external tray menus.
    pub fn tray_items(&self) -> Vec<TrayHostItem> {
        let mut out = Vec::new();
        fn walk(items: &[Item], depth: usize, out: &mut Vec<TrayHostItem>) {
            for item in items {
                out.push(TrayHostItem {
                    id: item.id.clone(),
                    title: ui_helpers::display_title(&item.title).to_string(),
                    on: item.on,
                    is_folder: item.kind == ItemKind::Folder,
                    depth,
                });
                if !item.children.is_empty() {
                    walk(&item.children, depth + 1, out);
                }
            }
        }
        walk(&self.store.items, 0, &mut out);
        out
    }

    /// Count of currently enabled non-folder hosts items.
    pub fn enabled_item_count(&self) -> usize {
        fn count(items: &[Item]) -> usize {
            items
                .iter()
                .map(|item| {
                    let self_on = usize::from(item.on && item.kind != ItemKind::Folder);
                    self_on + count(&item.children)
                })
                .sum()
        }
        count(&self.store.items)
    }

    /// Toggle a hosts item by its ID (used by external tray menus).
    pub fn toggle_item_by_id(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(current_on) = self.store.find(&id).map(|item| item.on) {
            self.toggle(id, !current_on, window, cx);
        }
    }
}

impl Render for SwitchHostsApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Without any focus, key bindings dispatch from the window root and
        // never reach the actions handled here.
        if window.focused(cx).is_none() {
            self.focus_handle.focus(window, cx);
        }
        let total = f32::from(window.bounds().size.width);
        let browser = self.in_browser_view();
        if browser {
            // With the info panel open the tree keeps its own width and the
            // info panel takes the rest; closed, the tree fills like an editor.
            let (list, tree) = panels::fit_widths(
                total,
                self.show_list.then_some(self.browser_list_width),
                (self.show_info && self.selected_profile().is_some()).then_some(self.tree_width),
            );
            if let Some(width) = list {
                self.browser_list_width = width;
            }
            if let Some(width) = tree {
                self.tree_width = width;
            }
        } else {
            let (list, info) = panels::fit_widths(
                total,
                self.show_list.then_some(self.list_width),
                self.show_info.then_some(self.info_width),
            );
            if let Some(width) = list {
                self.list_width = width;
            }
            if let Some(width) = info {
                self.info_width = width;
            }
        }
        let list_panel = self.show_list.then(|| self.render_list_panel(cx).into_any_element());
        let list_divider = self.show_list.then(|| self.render_panel_divider(PanelEdge::List, cx));
        let info_divider = (self.show_info && !browser).then(|| self.render_panel_divider(PanelEdge::Info, cx));
        let right_panel = (self.show_info && !browser).then(|| self.render_right_panel(false, cx).into_any_element());
        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("SwitchHostsApp")
            .on_action(cx.listener(|this, _: &ToggleComment, window, cx| {
                this.run_editor_op(editor_ops::toggle_comment, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, window, cx| {
                this.run_editor_op(editor_ops::move_line_up, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, window, cx| {
                this.run_editor_op(editor_ops::move_line_down, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DuplicateLine, window, cx| {
                this.run_editor_op(editor_ops::duplicate_line, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, window, cx| {
                this.run_editor_op(editor_ops::delete_line, window, cx)
            }))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_mouse_move(cx.listener(Self::resize_panels))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.finish_resize(cx)))
            .child(self.render_top_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_icon_sidebar(cx))
                    .children(list_panel)
                    .children(list_divider)
                    .child(self.render_main_panel(cx))
                    .children(info_divider)
                    .children(right_panel),
            )
    }
}
