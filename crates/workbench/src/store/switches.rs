use std::collections::{HashMap, HashSet};

use super::tree::{node, node_mut, path_of};
use super::{FolderMode, Item, ItemKind, Store};

impl Store {
    /// Whether enabling a child of `folder` disables its siblings.
    pub fn single_choice(&self, folder: &Item) -> bool {
        match folder.folder_mode {
            FolderMode::Default => !self.multi_select,
            mode => mode == FolderMode::Single,
        }
    }

    /// Switch an item like SwitchHosts' `setOnStateOfItem` with "sync child
    /// items when toggling folders" enabled: a folder passes the switch down
    /// to its children, ancestor folders follow their children, and turning
    /// an item on under single choice turns its siblings off. Folders in
    /// single mode neither pass the switch down nor follow their children.
    pub fn set_on(&mut self, id: &str, on: bool) {
        let Some(path) = path_of(&self.items, id) else {
            return;
        };
        let item = node_mut(&mut self.items, &path);
        item.on = on;
        cascade(item, on);
        for depth in (1..path.len()).rev() {
            let parent = node_mut(&mut self.items, &path[..depth]);
            if parent.folder_mode == FolderMode::Single {
                break;
            }
            parent.on = on && parent.children.iter().all(|c| c.on);
        }
        if !on {
            return;
        }

        let Some((&ix, parent)) = path.split_last() else {
            return;
        };
        let single = match parent {
            [] => !self.multi_select,
            _ => self.single_choice(node(&self.items, parent)),
        };
        if !single {
            return;
        }
        let siblings = match parent {
            [] => &mut self.items,
            _ => &mut node_mut(&mut self.items, parent).children,
        };
        for (i, sibling) in siblings.iter_mut().enumerate() {
            if i != ix {
                sibling.on = false;
                cascade(sibling, false);
            }
        }
    }

    /// Snapshot every item's own `on` flag for lightweight rollback.
    pub fn switch_snapshot(&self) -> Vec<(String, bool)> {
        fn walk(items: &[Item], out: &mut Vec<(String, bool)>) {
            for item in items {
                out.push((item.id.clone(), item.on));
                walk(&item.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut out);
        out
    }

    /// Restore `on` flags captured by [`Store::switch_snapshot`].
    pub fn restore_switches(&mut self, snapshot: &[(String, bool)]) {
        fn walk(items: &mut [Item], states: &HashMap<&str, bool>) {
            for item in items {
                if let Some(&on) = states.get(item.id.as_str()) {
                    item.on = on;
                }
                walk(&mut item.children, states);
            }
        }
        let states: HashMap<&str, bool> = snapshot.iter().map(|(id, on)| (id.as_str(), *on)).collect();
        walk(&mut self.items, &states);
    }

    /// Content contributed by a group: its included items, in order.
    pub fn group_content(&self, group: &Item) -> String {
        let mut seen = HashSet::new();
        let mut parts = Vec::new();
        for id in &group.include {
            if let Some(item) = self.find(id)
                && item.kind.has_content()
                && seen.insert(item.id.clone())
            {
                parts.push(section(item));
            }
        }
        parts.join("\n")
    }

    /// Content of every local or remote item that is on or included by a group
    /// that is on, in tree order. A folder's own switch contributes nothing.
    pub fn enabled_content(&self) -> String {
        self.collect(&self.items, true)
    }

    /// Sections contributed by `items`, recursing into folders and groups.
    /// With `only_on`, items that are switched off are skipped.
    fn collect(&self, items: &[Item], only_on: bool) -> String {
        self.collect_with(items, |item| item.on || !only_on)
    }

    /// Sections contributed by `items` whose switch `on` reports as on; a
    /// switched-on group adds the content items it includes.
    fn collect_with(&self, items: &[Item], on: impl Fn(&Item) -> bool) -> String {
        fn walk<'a>(
            store: &'a Store,
            items: &'a [Item],
            on: &dyn Fn(&Item) -> bool,
            seen: &mut HashSet<&'a str>,
            out: &mut Vec<String>,
        ) {
            for item in items {
                match item.kind {
                    ItemKind::Local | ItemKind::Remote => {
                        if on(item) && seen.insert(&item.id) {
                            out.push(section(item));
                        }
                    }
                    ItemKind::Folder => walk(store, &item.children, on, seen, out),
                    ItemKind::Group if on(item) => {
                        for id in &item.include {
                            if let Some(local) = store.find(id)
                                && local.kind.has_content()
                                && seen.insert(&local.id)
                            {
                                out.push(section(local));
                            }
                        }
                    }
                    ItemKind::Group => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(self, items, &on, &mut HashSet::new(), &mut out);
        out.join("\n")
    }

    /// The text an item stands for: a content item's own text, what the
    /// enabled items inside a folder contribute (every item with
    /// `whole_folder`), or a group's included items.
    pub fn content_of(&self, item: &Item, whole_folder: bool) -> String {
        match item.kind {
            ItemKind::Local | ItemKind::Remote => item.content.clone(),
            ItemKind::Folder => self.collect(&item.children, !whole_folder),
            ItemKind::Group => self.group_content(item),
        }
    }

    /// Enabled remote items whose refresh interval has elapsed: `(id, url)`
    /// pairs in tree order. Disabled remote items are skipped so importing a
    /// switched-off backup never triggers unsolicited background network calls.
    pub fn due_remotes(&self, now: i64) -> Vec<(String, String)> {
        fn walk(items: &[Item], now: i64, out: &mut Vec<(String, String)>) {
            for item in items {
                if item.kind == ItemKind::Remote
                    && item.on
                    && item.refresh_interval > 0
                    && crate::remote::valid_url(&item.url)
                    && item.last_refresh.is_none_or(|t| now - t >= item.refresh_interval as i64)
                {
                    out.push((item.id.clone(), item.url.clone()));
                }
                walk(&item.children, now, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.items, now, &mut out);
        out
    }

    // -- browser profile switches -------------------------------------------

    /// The hosts content a profile's switches stand for: the content items that
    /// are on, or included by a group that is on, in tree order.
    pub fn switched_content(&self, switches: &[String]) -> String {
        let on: HashSet<&str> = switches.iter().map(String::as_str).collect();
        self.collect_with(&self.items, |item| on.contains(item.id.as_str()))
    }

    /// Switch `id` in a profile's own switch list, following the same rules
    /// as `set_on`: a folder passes the switch down, ancestor folders follow,
    /// and single choice turns the siblings off. The result is stored in tree
    /// order and unknown ids are dropped.
    pub fn set_switched(&self, switches: &[String], id: &str, on: bool) -> Vec<String> {
        let Some(path) = path_of(&self.items, id) else {
            return switches.to_vec();
        };
        let mut set: HashSet<String> = switches.iter().cloned().collect();
        set_member(&mut set, id, on);
        let item = node(&self.items, &path);
        cascade_members(item, &mut set, on);
        for depth in (1..path.len()).rev() {
            let parent = node(&self.items, &path[..depth]);
            if parent.folder_mode == FolderMode::Single {
                break;
            }
            let all = on && parent.children.iter().all(|c| set.contains(&c.id));
            set_member(&mut set, &parent.id, all);
        }
        if on {
            let Some((&ix, parent)) = path.split_last() else {
                return switches.to_vec();
            };
            let single = match parent {
                [] => !self.multi_select,
                _ => self.single_choice(node(&self.items, parent)),
            };
            if single {
                let siblings = match parent {
                    [] => &self.items,
                    _ => &node(&self.items, parent).children,
                };
                for (i, sibling) in siblings.iter().enumerate() {
                    if i != ix {
                        remove_subtree(sibling, &mut set);
                    }
                }
            }
        }
        let mut out = Vec::new();
        emit_members(&self.items, &set, &mut out);
        out
    }

    /// Whether the item's content currently ends up in the system hosts:
    /// it is on, or a group that is on includes it.
    pub fn is_effective(&self, id: &str) -> bool {
        fn included(items: &[Item], id: &str) -> bool {
            items.iter().any(|item| {
                (item.kind == ItemKind::Group && item.on && item.include.iter().any(|i| i == id))
                    || included(&item.children, id)
            })
        }
        self.find(id).is_some_and(|item| item.on) || included(&self.items, id)
    }
}

/// Pass a folder's switch down to its children, except in single mode.
fn cascade(item: &mut Item, on: bool) {
    if item.kind != ItemKind::Folder || item.folder_mode == FolderMode::Single {
        return;
    }
    for child in &mut item.children {
        child.on = on;
        cascade(child, on);
    }
}

fn set_member(set: &mut HashSet<String>, id: &str, on: bool) {
    if on {
        set.insert(id.to_string());
    } else {
        set.remove(id);
    }
}

/// Pass a folder's switch down to a profile's switch set, except in single mode.
fn cascade_members(item: &Item, set: &mut HashSet<String>, on: bool) {
    if item.kind != ItemKind::Folder || item.folder_mode == FolderMode::Single {
        return;
    }
    for child in &item.children {
        set_member(set, &child.id, on);
        cascade_members(child, set, on);
    }
}

fn remove_subtree(item: &Item, set: &mut HashSet<String>) {
    set.remove(&item.id);
    // Like `cascade`, a single-mode folder does not pass the switch down, so
    // single choice leaves its children's switches alone.
    if item.kind == ItemKind::Folder && item.folder_mode == FolderMode::Single {
        return;
    }
    for child in &item.children {
        remove_subtree(child, set);
    }
}

fn emit_members(items: &[Item], set: &HashSet<String>, out: &mut Vec<String>) {
    for item in items {
        if set.contains(&item.id) {
            out.push(item.id.clone());
        }
        emit_members(&item.children, set, out);
    }
}

/// Pasted text may bring CRLF line ends, which would end up in host names.
fn section(item: &Item) -> String {
    let content = item.content.trim_end().replace("\r\n", "\n");
    format!("# --- {} ---\n{content}\n", item.title)
}

#[cfg(test)]
mod tests {
    use super::super::count_rules;
    use super::super::test_helpers::{folder, id_of, local, make_store};
    use super::*;

    fn on_titles(store: &Store) -> Vec<&str> {
        fn walk<'a>(items: &'a [Item], out: &mut Vec<&'a str>) {
            for item in items {
                if item.on {
                    out.push(&item.title);
                }
                walk(&item.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&store.items, &mut out);
        out
    }

    fn switched_titles<'a>(store: &'a Store, ids: &'a [String]) -> Vec<&'a str> {
        ids.iter()
            .filter_map(|id| store.find(id).map(|item| item.title.as_str()))
            .collect()
    }

    fn switch(store: &mut Store, title: &str, on: bool) {
        let id = id_of(store, title);
        store.set_on(&id, on);
    }

    fn remote(title: &str, url: &str, interval: u64, on: bool) -> Item {
        let mut item = Item::new(ItemKind::Remote, title);
        item.url = url.into();
        item.refresh_interval = interval;
        item.content = "1.1.1.1 remote".into();
        item.on = on;
        item
    }

    #[test]
    fn switch_snapshot_restores_nested_on_flags() {
        let mut store = make_store(
            vec![
                local("a", "1.1.1.1 a\n", true),
                folder(
                    "f",
                    FolderMode::Multi,
                    false,
                    vec![local("b", "1.1.1.1 b\n", false), local("c", "1.1.1.1 c\n", true)],
                ),
            ],
            true,
        );
        let snapshot = store.switch_snapshot();
        switch(&mut store, "a", false);
        switch(&mut store, "b", true);
        assert_eq!(on_titles(&store), ["f", "b", "c"]);

        store.restore_switches(&snapshot);
        assert_eq!(on_titles(&store), ["a", "c"]);
    }

    #[test]
    fn every_item_that_is_on_applies_whatever_its_folder() {
        let a = local("a", "1.1.1.1 a", false);
        let mut group = Item::new(ItemKind::Group, "g");
        group.include = vec![a.id.clone()];
        group.on = true;
        let f = folder("f", FolderMode::Multi, false, vec![local("b", "2.2.2.2 b", true)]);
        let mut store = make_store(vec![a, f, group], true);

        let content = store.enabled_content();
        assert!(content.contains("1.1.1.1 a") && content.contains("2.2.2.2 b"));
        assert!(store.is_effective(&id_of(&store, "a")) && store.is_effective(&id_of(&store, "b")));

        store.find_mut(&id_of(&store, "f")).unwrap().on = true;
        assert_eq!(store.enabled_content(), content);
        store.find_mut(&id_of(&store, "b")).unwrap().on = false;
        assert!(!store.enabled_content().contains("2.2.2.2"));
    }

    #[test]
    fn folder_switch_reaches_every_descendant_and_ancestors_follow() {
        let inner = folder("inner", FolderMode::Multi, false, vec![local("c", "", false)]);
        let f = folder("f", FolderMode::Default, false, vec![local("a", "", false), inner]);
        let mut store = make_store(vec![f, local("x", "", true)], true);

        switch(&mut store, "f", true);
        assert_eq!(on_titles(&store), ["f", "a", "inner", "c", "x"]);

        switch(&mut store, "c", false);
        assert_eq!(on_titles(&store), ["a", "x"], "every ancestor follows a child off");

        switch(&mut store, "c", true);
        assert_eq!(on_titles(&store), ["f", "a", "inner", "c", "x"], "all children on: ancestors on");

        switch(&mut store, "a", false);
        switch(&mut store, "inner", false);
        assert_eq!(on_titles(&store), ["x"]);
        switch(&mut store, "a", true);
        assert_eq!(on_titles(&store), ["a", "x"], "a parent stays off while a child is off");
    }

    #[test]
    fn single_mode_folders_neither_pass_down_nor_follow() {
        let f = folder(
            "f",
            FolderMode::Single,
            false,
            vec![local("a", "", true), local("b", "", false)],
        );
        let mut store = make_store(vec![f], true);

        switch(&mut store, "f", true);
        assert_eq!(on_titles(&store), ["f", "a"]);
        switch(&mut store, "b", true);
        assert_eq!(on_titles(&store), ["f", "b"], "siblings are mutually exclusive");
        switch(&mut store, "b", false);
        assert_eq!(on_titles(&store), ["f"], "the folder does not follow its children");
        switch(&mut store, "f", false);
        assert!(on_titles(&store).is_empty());
    }

    #[test]
    fn default_folder_mode_follows_the_top_level_choice_mode() {
        let items = || {
            vec![folder(
                "f",
                FolderMode::Default,
                false,
                vec![local("a", "", true), local("b", "", false)],
            )]
        };
        let mut multi = make_store(items(), true);
        switch(&mut multi, "b", true);
        assert_eq!(on_titles(&multi), ["f", "a", "b"]);

        let mut single = make_store(items(), false);
        switch(&mut single, "b", true);
        assert_eq!(on_titles(&single), ["f", "b"]);
        assert!(single.single_choice(single.find(&id_of(&single, "f")).unwrap()));

        let mut explicit = make_store(items(), false);
        explicit.items[0].folder_mode = FolderMode::Multi;
        switch(&mut explicit, "b", true);
        assert_eq!(on_titles(&explicit), ["f", "a", "b"]);
    }

    #[test]
    fn top_level_single_choice_switches_other_top_level_trees_off() {
        let items = || {
            vec![
                folder("f", FolderMode::Multi, true, vec![local("a", "", true)]),
                folder("s", FolderMode::Single, true, vec![local("b", "", true)]),
                local("x", "", false),
                local("y", "", true),
            ]
        };
        let mut multi = make_store(items(), true);
        switch(&mut multi, "x", true);
        assert_eq!(on_titles(&multi), ["f", "a", "s", "b", "x", "y"]);

        let mut single = make_store(items(), false);
        switch(&mut single, "x", true);
        assert_eq!(on_titles(&single), ["b", "x"], "single-mode folders keep their children");
        switch(&mut single, "x", false);
        assert_eq!(on_titles(&single), ["b"], "switching off never switches anything on");
    }

    #[test]
    fn switched_content_follows_folders_and_groups() {
        let a = local("a", "1.1.1.1 a", false);
        let inner = folder("inner", FolderMode::Multi, false, vec![local("c", "3.3.3.3 c", false)]);
        let f = folder(
            "f",
            FolderMode::Multi,
            false,
            vec![local("b", "2.2.2.2 b", false), inner],
        );
        let mut group = Item::new(ItemKind::Group, "g");
        group.include = vec![a.id.clone()];
        let store = make_store(vec![a, f, group], true);
        let (fid, gid) = (id_of(&store, "f"), id_of(&store, "g"));

        let content = store.switched_content(&store.set_switched(&[], &fid, true));
        assert!(content.contains("2.2.2.2 b") && content.contains("3.3.3.3 c"));
        assert!(!content.contains("1.1.1.1 a"));

        let content = store.switched_content(&store.set_switched(&[], &gid, true));
        assert!(content.contains("1.1.1.1 a"));

        assert!(store.switched_content(&[]).is_empty());
        assert!(store.switched_content(&["missing".into()]).is_empty());
    }

    #[test]
    fn profile_switches_cascade_and_follow_like_the_hosts_list() {
        let a = local("a", "1.1.1.1 a", false);
        let f = folder(
            "f",
            FolderMode::Multi,
            false,
            vec![local("b", "2.2.2.2 b", false), local("c", "3.3.3.3 c", false)],
        );
        let store = make_store(vec![a, f], true);
        let (aid, fid, bid) = (id_of(&store, "a"), id_of(&store, "f"), id_of(&store, "b"));

        let sw = store.set_switched(&[], &fid, true);
        assert_eq!(switched_titles(&store, &sw), ["f", "b", "c"]);
        let sw = store.set_switched(&sw, &bid, false);
        assert_eq!(switched_titles(&store, &sw), ["c"], "one child off turns the folder off");
        let sw = store.set_switched(&sw, &bid, true);
        assert_eq!(
            switched_titles(&store, &sw),
            ["f", "b", "c"],
            "the folder follows once all children are on"
        );
        assert!(store.set_switched(&sw, &fid, false).is_empty());
        let sw = store.set_switched(&[], &aid, true);
        assert_eq!(switched_titles(&store, &sw), ["a"]);
        assert_eq!(
            store.set_switched(&sw, "missing", true),
            sw,
            "unknown ids leave the switches alone"
        );
    }

    #[test]
    fn profile_switches_follow_single_choice_and_groups() {
        let a = local("a", "1.1.1.1 a", false);
        let b = local("b", "2.2.2.2 b", false);
        let mut group = Item::new(ItemKind::Group, "g");
        group.include = vec![a.id.clone(), b.id.clone()];
        let grouped = make_store(vec![a, b, group], false);
        let (aid, gid) = (id_of(&grouped, "a"), id_of(&grouped, "g"));

        let sw = grouped.set_switched(&[], &aid, true);
        assert_eq!(switched_titles(&grouped, &sw), ["a"]);
        let sw = grouped.set_switched(&sw, &gid, true);
        assert_eq!(
            switched_titles(&grouped, &sw),
            ["g"],
            "top-level single choice turns the sibling off"
        );
        let content = grouped.switched_content(&sw);
        assert!(content.contains("1.1.1.1 a") && content.contains("2.2.2.2 b"));
        let sw = grouped.set_switched(&sw, &aid, true);
        assert_eq!(switched_titles(&grouped, &sw), ["a"]);

        let inner = folder(
            "single",
            FolderMode::Single,
            false,
            vec![local("x", "4.4.4.4 x", false), local("y", "5.5.5.5 y", false)],
        );
        let single = make_store(vec![inner], true);
        let (sid, xid) = (id_of(&single, "single"), id_of(&single, "x"));
        let sw = single.set_switched(&[], &sid, true);
        assert_eq!(
            switched_titles(&single, &sw),
            ["single"],
            "a single-mode folder does not pass the switch down"
        );
        let sw = single.set_switched(&[], &xid, true);
        assert_eq!(
            switched_titles(&single, &sw),
            ["x"],
            "a single-mode folder does not follow its children"
        );
    }

    #[test]
    fn single_choice_spares_a_single_mode_folders_children_like_set_on() {
        let make = || {
            let a = local("a", "1.1.1.1 a", false);
            let x = local("x", "4.4.4.4 x", true);
            let f = folder("f", FolderMode::Single, false, vec![x]);
            make_store(vec![a, f], false)
        };
        let mut hosts = make();
        let aid = id_of(&hosts, "a");
        hosts.set_on(&aid, true);
        assert!(hosts.enabled_content().contains("4.4.4.4 x"));

        let profiles = make();
        let (aid, xid) = (id_of(&profiles, "a"), id_of(&profiles, "x"));
        let sw = profiles.set_switched(&[xid], &aid, true);
        assert_eq!(switched_titles(&profiles, &sw), ["a", "x"]);
        assert!(profiles.switched_content(&sw).contains("4.4.4.4 x"));
    }

    #[test]
    fn previews_of_folders_and_groups() {
        let a = local("a", "1.1.1.1 a\n# note", true);
        let b = local("b", "2.2.2.2 b", false);
        let idb = b.id.clone();
        let f = folder("f", FolderMode::Multi, false, vec![a, b]);
        let mut group = Item::new(ItemKind::Group, "g");
        group.include = vec![idb.clone()];
        let mut store = make_store(vec![f, group], true);

        assert!(!store.is_effective(&idb));
        store.find_mut(&id_of(&store, "g")).unwrap().on = true;
        assert!(store.is_effective(&idb));

        let f = store.find(&id_of(&store, "f")).unwrap();
        assert!(store.content_of(f, false).contains("1.1.1.1 a"));
        assert!(!store.content_of(f, false).contains("2.2.2.2"));
        assert!(store.content_of(f, true).contains("2.2.2.2"));
        assert_eq!(count_rules(&store.content_of(f, true)), 2);
        let g = store.find(&id_of(&store, "g")).unwrap();
        assert_eq!(store.content_of(g, false), "# --- b ---\n2.2.2.2 b\n");
    }

    #[test]
    fn enabled_content_has_no_crlf() {
        let store = Store {
            items: vec![local("a", "1.1.1.1 a\r\n2.2.2.2 b\r\n", true)],
            ..Default::default()
        };
        assert_eq!(store.enabled_content(), "# --- a ---\n1.1.1.1 a\n2.2.2.2 b\n");
    }

    #[test]
    fn remote_items_contribute_like_local_ones() {
        let r = remote("r", "https://x/hosts", 60, true);
        let rid = r.id.clone();
        let mut group = Item::new(ItemKind::Group, "g");
        group.include = vec![rid.clone()];
        group.on = true;
        let store = make_store(vec![r, group], true);
        assert_eq!(store.enabled_content(), "# --- r ---\n1.1.1.1 remote\n");
        assert!(store.is_effective(&rid));
        assert_eq!(store.locals().len(), 1);
        assert_eq!(store.switched_content(std::slice::from_ref(&rid)), "# --- r ---\n1.1.1.1 remote\n");
    }

    #[test]
    fn due_remotes_respect_interval_and_last_attempt() {
        let mut never = remote("never", "https://x/a", 0, true);
        never.last_refresh = None;
        let mut fresh = remote("fresh", "https://x/b", 60, true);
        fresh.last_refresh = Some(1000);
        let mut due = remote("due", "https://x/c", 60, true);
        due.last_refresh = Some(940);
        let mut first = remote("first", "https://x/d", 300, true);
        first.last_refresh = None;
        let mut disabled = remote("disabled", "https://x/off", 60, false);
        disabled.last_refresh = None;
        let bad = remote("bad", "not a url", 60, true);
        let store = make_store(
            vec![folder("f", FolderMode::Multi, false, vec![never, fresh, due, first, disabled, bad])],
            true,
        );
        let due_ids: Vec<String> = store.due_remotes(1000).into_iter().map(|(id, _)| id).collect();
        assert_eq!(due_ids, [id_of(&store, "due"), id_of(&store, "first")]);
        let mut store = store;
        store.find_mut(&id_of(&store, "due")).unwrap().last_refresh = Some(1000);
        assert!(store.due_remotes(1059).iter().all(|(id, _)| *id != id_of(&store, "due")));
        assert!(store.due_remotes(1060).iter().any(|(id, _)| *id == id_of(&store, "due")));
    }

    #[test]
    fn remote_fields_survive_json_round_trip_with_defaults() {
        let r = remote("r", "https://x/hosts", 300, true);
        let text = serde_json::to_string(&r).unwrap();
        let back: Item = serde_json::from_str(&text).unwrap();
        assert_eq!(back.kind, ItemKind::Remote);
        assert_eq!(back.url, "https://x/hosts");
        assert_eq!(back.refresh_interval, 300);
        let old: Item = serde_json::from_str(r#"{"id":"a","title":"A","kind":"local"}"#).unwrap();
        assert_eq!(old.kind, ItemKind::Local);
        assert!(old.url.is_empty() && old.refresh_interval == 0 && old.last_refresh.is_none());
        let plain = serde_json::to_string(&old).unwrap();
        assert!(!plain.contains("url") && !plain.contains("refresh_interval") && !plain.contains("last_refresh"));
    }
}
