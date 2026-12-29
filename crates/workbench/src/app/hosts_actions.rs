//! Hosts item operations, system hosts writes, history recording, and remote polling.

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;
use rust_i18n::t;

use super::ui_helpers::display_title;
use super::{AUTO_APPLY_DELAY, REMOTE_POLL, Selection, SwitchHostsApp};
use crate::i18n::error_text;
use crate::store::{History, ItemKind};
use crate::{hosts, remote, store};

impl SwitchHostsApp {
    /// Switch an item and write the hosts right away, asking for privileges
    /// when needed. The switch is reverted when writing fails.
    pub(super) fn toggle(&mut self, id: String, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_editor(cx);
        let snapshot = self.store.switch_snapshot();
        let before = self.store.enabled_content();
        self.store.set_on(&id, on);
        self.store_changed(window, cx);
        let after = self.store.enabled_content();
        if after != before {
            self.apply(Some(after), Some(snapshot), false, window, cx);
        }
    }

    pub(super) fn toggle_collapsed(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(item) = self.store.find_mut(id) {
            item.collapsed = !item.collapsed;
            self.persist_later(cx);
        }
    }

    pub(super) fn move_item(
        &mut self,
        id: String,
        parent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mutate(window, cx, |store| store.move_to(&id, parent.as_deref()));
    }

    pub(super) fn set_multi_select(
        &mut self,
        multi: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mutate(window, cx, |store| store.multi_select = multi);
    }

    /// Ask, then move the item to the trash. Closes the edit sheet when asked.
    pub(super) fn confirm_delete(
        &mut self,
        id: String,
        close_sheet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.store.find(&id) else {
            return;
        };
        let title = display_title(&item.title);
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
                        this.mutate(window, cx, |store| store.delete(&id));
                        if close_sheet {
                            this.edit_draft = None;
                            window.close_sheet(cx);
                        }
                    });
                    true
                })
        });
    }

    /// Write the enabled items to the system hosts. `quiet` suppresses the
    /// success notification.
    pub(super) fn apply(
        &mut self,
        prepared_content: Option<String>,
        rollback: Option<Vec<(String, bool)>>,
        quiet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.applying {
            self.apply_queued = true;
            return;
        }
        self.applying = true;
        self.apply_queued = false;
        self.flush_save_async(cx);
        cx.notify();

        let content = prepared_content.unwrap_or_else(|| self.store.enabled_content());
        let revision = self.revision;
        let backend = std::sync::Arc::clone(&self.backend);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (previous, written) = hosts::apply(&*backend, &content)?;
                    if previous != written
                        && let Err(err) = History::record_on_disk(&*backend, &previous, &written)
                    {
                        eprintln!("save history failed: {err:#}");
                    }
                    Ok::<_, anyhow::Error>((previous, written))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.applying = false;
                match result {
                    Ok((previous, written)) => {
                        if let Some(history) = &mut this.history {
                            history.record_change(&previous, &written);
                        }
                        if !quiet {
                            window.push_notification(Notification::success(t!("hosts_updated")), cx);
                        }
                    }
                    Err(err) => {
                        if let Some(snapshot) = rollback
                            && this.revision == revision
                        {
                            this.store.restore_switches(&snapshot);
                            this.store_changed(window, cx);
                        }
                        Self::notify_error(window, error_text(&err), cx);
                    }
                }
                this.after_write(window, cx);
                if std::mem::take(&mut this.apply_queued) && !this.is_applied() {
                    this.apply(None, None, true, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Apply edits of an effective item once typing pauses.
    pub(super) fn schedule_auto_apply(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_generation += 1;
        let generation = self.edit_generation;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(AUTO_APPLY_DELAY).await;
            this.update_in(cx, |this, window, cx| {
                if this.edit_generation != generation {
                    return;
                }
                this.sync_editor(cx);
                if !this.store.is_effective(&id) || this.is_applied() {
                    return;
                }
                if this.applying {
                    this.schedule_auto_apply(id, window, cx);
                } else {
                    this.apply(None, None, true, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Fetch a remote item's content in the background. A manual refresh
    /// reports the outcome; an automatic one stays silent unless it fails to
    /// even start. The attempt stamps `last_refresh` either way, so a failing
    /// URL is retried once per interval, not once per scan.
    pub(super) fn refresh_remote(
        &mut self,
        id: String,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refreshing.contains(&id) {
            return;
        }
        let Some(item) = self.store.find(&id) else {
            return;
        };
        if item.kind != ItemKind::Remote {
            return;
        }
        if !remote::valid_url(&item.url) {
            if manual {
                Self::notify_error(window, t!("err_remote_url"), cx);
            }
            return;
        }
        let url = item.url.clone();
        self.refreshing.insert(id.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let fetch_url = url.clone();
            let result = cx
                .background_executor()
                .spawn(async move { remote::fetch(&fetch_url) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.refreshing.remove(&id);
                let now = store::now();
                match result {
                    Ok(content) => {
                        // The item may have been deleted or its URL edited
                        // while the fetch ran; such a result is discarded.
                        let content_changed = this
                            .store
                            .find(&id)
                            .filter(|i| i.kind == ItemKind::Remote && i.url == url)
                            .map(|i| i.content != content);
                        match content_changed {
                            Some(true) => {
                                this.mutate(window, cx, |store| {
                                    if let Some(item) = store.find_mut(&id) {
                                        item.content = content;
                                        item.last_refresh = Some(now);
                                    }
                                });
                            }
                            Some(false) => {
                                if let Some(item) = this.store.find_mut(&id) {
                                    item.last_refresh = Some(now);
                                }
                                this.persist_later(cx);
                            }
                            None => {}
                        }
                        if content_changed.is_some() && manual {
                            window.push_notification(
                                Notification::success(t!("remote_refreshed")),
                                cx,
                            );
                        }
                    }
                    Err(err) => {
                        if let Some(item) = this.store.find_mut(&id) {
                            item.last_refresh = Some(now);
                        }
                        this.persist_later(cx);
                        if manual {
                            Self::notify_error(window, error_text(&err), cx);
                        } else {
                            eprintln!("remote refresh failed: {err:#}");
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Refresh due remote items every minute, starting right away so items
    /// overdue while the app was closed catch up at startup. The loop ends
    /// when the view is gone (app quit).
    pub(super) fn start_remote_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let ok = this
                    .update_in(cx, |this, window, cx| {
                        for (id, _) in this.store.due_remotes(store::now()) {
                            this.refresh_remote(id, false, window, cx);
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
                cx.background_executor().timer(REMOTE_POLL).await;
            }
        })
        .detach();
    }

    pub(super) fn after_write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_system_hosts(true);
        if self.selected == Selection::System {
            self.refresh_editor(window, cx);
        }
        cx.notify();
    }
}
