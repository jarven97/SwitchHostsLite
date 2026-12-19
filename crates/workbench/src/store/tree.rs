use super::{DropPosition, Item, ItemKind, Store, TrashItem, now};

impl Store {
    pub fn find(&self, id: &str) -> Option<&Item> {
        fn walk<'a>(items: &'a [Item], id: &str) -> Option<&'a Item> {
            items
                .iter()
                .find_map(|i| if i.id == id { Some(i) } else { walk(&i.children, id) })
        }
        walk(&self.items, id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut Item> {
        fn walk<'a>(items: &'a mut [Item], id: &str) -> Option<&'a mut Item> {
            for item in items {
                if item.id == id {
                    return Some(item);
                }
                if let Some(found) = walk(&mut item.children, id) {
                    return Some(found);
                }
            }
            None
        }
        walk(&mut self.items, id)
    }

    /// `Some(None)` for a top-level item, `None` when the id is unknown.
    pub fn parent_of(&self, id: &str) -> Option<Option<String>> {
        fn walk(items: &[Item], parent: Option<&str>, id: &str) -> Option<Option<String>> {
            for item in items {
                if item.id == id {
                    return Some(parent.map(str::to_string));
                }
                if let Some(found) = walk(&item.children, Some(&item.id), id) {
                    return Some(found);
                }
            }
            None
        }
        walk(&self.items, None, id)
    }

    fn take(&mut self, id: &str) -> Option<Item> {
        fn walk(items: &mut Vec<Item>, id: &str) -> Option<Item> {
            if let Some(ix) = items.iter().position(|i| i.id == id) {
                return Some(items.remove(ix));
            }
            items.iter_mut().find_map(|i| walk(&mut i.children, id))
        }
        walk(&mut self.items, id)
    }

    /// Insert into the folder `parent`, or at the top level when it is not a folder.
    pub fn insert(&mut self, item: Item, parent: Option<&str>) {
        match parent.and_then(|p| self.find_mut(p)) {
            Some(folder) if folder.kind == ItemKind::Folder => {
                folder.collapsed = false;
                folder.children.push(item);
            }
            _ => self.items.push(item),
        }
    }

    pub fn move_to(&mut self, id: &str, parent: Option<&str>) {
        if let (Some(item), Some(parent)) = (self.find(id), parent)
            && item.contains(parent)
        {
            return;
        }
        if let Some(item) = self.take(id) {
            self.insert(item, parent);
        }
    }

    /// Whether `id` can be dropped at `position` relative to `target`: never
    /// onto itself or into its own subtree, and inside folders only.
    pub fn can_drop(&self, id: &str, target: &str, position: DropPosition) -> bool {
        let (Some(item), Some(target)) = (self.find(id), self.find(target)) else {
            return false;
        };
        !item.contains(&target.id) && (position != DropPosition::Inside || target.kind == ItemKind::Folder)
    }

    /// Move `id` next to `target`, or to the end of the folder `target`, like
    /// SwitchHosts' tree drag. Switches stay as they are.
    pub fn move_item(&mut self, id: &str, target: &str, position: DropPosition) -> bool {
        if !self.can_drop(id, target, position) {
            return false;
        }
        let Some(item) = self.take(id) else {
            return false;
        };
        if position == DropPosition::Inside {
            self.insert(item, Some(target));
            return true;
        }
        let Some(path) = path_of(&self.items, target) else {
            return false;
        };
        let (&ix, parent) = path.split_last().expect("paths are never empty");
        let siblings = match parent {
            [] => &mut self.items,
            _ => &mut node_mut(&mut self.items, parent).children,
        };
        let ix = if position == DropPosition::After { ix + 1 } else { ix };
        siblings.insert(ix, item);
        true
    }

    pub fn delete(&mut self, id: &str) {
        let parent_id = self.parent_of(id).flatten();
        if let Some(item) = self.take(id) {
            self.trash.insert(
                0,
                TrashItem {
                    item,
                    parent_id,
                    deleted_at: now(),
                },
            );
        }
    }

    pub fn restore(&mut self, id: &str) -> Option<String> {
        let ix = self.trash.iter().position(|t| t.item.id == id)?;
        let TrashItem {
            mut item,
            parent_id,
            ..
        } = self.trash.remove(ix);
        set_subtree(&mut item, false);
        let id = item.id.clone();
        self.insert(item, parent_id.as_deref());
        Some(id)
    }

    pub fn purge(&mut self, id: &str) {
        self.trash.retain(|t| t.item.id != id);
    }

    /// Permanently delete every trashed item and profile, cleaning up cached
    /// profile images/tiles from disk.
    pub fn purge_all_trash(&mut self) {
        self.trash.clear();
        let profiles = std::mem::take(&mut self.trash_profiles);
        for trashed in profiles {
            crate::tile::remove(&trashed.profile.id);
            crate::tile::remove_image(&trashed.profile.id);
        }
    }

    /// Folders in display order with their depth, excluding `exclude` and its subtree.
    pub fn folders(&self, exclude: &str) -> Vec<(String, String, usize)> {
        fn walk(items: &[Item], depth: usize, exclude: &str, out: &mut Vec<(String, String, usize)>) {
            for item in items {
                if item.kind == ItemKind::Folder && item.id != exclude {
                    out.push((item.id.clone(), item.title.clone(), depth));
                    walk(&item.children, depth + 1, exclude, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.items, 0, exclude, &mut out);
        out
    }

    pub fn locals(&self) -> Vec<(String, String)> {
        fn walk(items: &[Item], out: &mut Vec<(String, String)>) {
            for item in items {
                if item.kind.has_content() {
                    out.push((item.id.clone(), item.title.clone()));
                }
                walk(&item.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut out);
        out
    }

    /// Replace all items with `imported`, moving the current ones to the trash.
    pub fn replace_items(&mut self, imported: Vec<Item>) {
        let current = std::mem::take(&mut self.items);
        let deleted_at = now();
        for item in current.into_iter().rev() {
            self.trash.insert(
                0,
                TrashItem {
                    item,
                    parent_id: None,
                    deleted_at,
                },
            );
        }
        self.items = imported;
    }
}

/// Child indices leading from `items` to the item `id`.
pub(super) fn path_of(items: &[Item], id: &str) -> Option<Vec<usize>> {
    items.iter().enumerate().find_map(|(ix, item)| {
        if item.id == id {
            return Some(vec![ix]);
        }
        let mut path = path_of(&item.children, id)?;
        path.insert(0, ix);
        Some(path)
    })
}

pub(super) fn node<'a>(items: &'a [Item], path: &[usize]) -> &'a Item {
    let item = &items[path[0]];
    path[1..].iter().fold(item, |item, &ix| &item.children[ix])
}

pub(super) fn node_mut<'a>(items: &'a mut [Item], path: &[usize]) -> &'a mut Item {
    let item = &mut items[path[0]];
    path[1..].iter().fold(item, |item, &ix| &mut item.children[ix])
}

fn set_subtree(item: &mut Item, on: bool) {
    item.on = on;
    for child in &mut item.children {
        set_subtree(child, on);
    }
}

#[cfg(test)]
mod tests {
    use super::super::FolderMode;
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

    fn tree(store: &Store) -> String {
        fn walk(items: &[Item]) -> String {
            let titles: Vec<String> = items
                .iter()
                .map(|i| match i.kind {
                    ItemKind::Folder => format!("{}[{}]", i.title, walk(&i.children)),
                    _ => i.title.clone(),
                })
                .collect();
            titles.join(" ")
        }
        walk(&store.items)
    }

    fn drag(store: &mut Store, title: &str, target: &str, position: DropPosition) -> bool {
        let (id, target) = (id_of(store, title), id_of(store, target));
        store.move_item(&id, &target, position)
    }

    fn drag_store() -> Store {
        let inner = folder("inner", FolderMode::Default, false, vec![local("c", "", false)]);
        let f = folder("f", FolderMode::Default, false, vec![local("b", "", false), inner]);
        let empty = folder("empty", FolderMode::Default, false, Vec::new());
        make_store(vec![local("a", "", false), f, empty, local("d", "", false)], true)
    }

    #[test]
    fn trash_roundtrip_restores_switched_off() {
        let f = folder("f", FolderMode::Multi, true, vec![local("a", "", true)]);
        let mut store = make_store(vec![f, local("b", "", true)], true);
        let (fid, aid) = (id_of(&store, "f"), id_of(&store, "a"));

        store.delete(&aid);
        assert!(store.has_trash());
        assert!(store.find(&aid).is_none());
        store.delete(&fid);
        store.restore(&aid);
        assert_eq!(store.parent_of(&aid), Some(None), "the old parent is gone");
        store.restore(&fid);
        assert_eq!(on_titles(&store), ["b"]);

        store.move_to(&fid, Some(&aid));
        assert_eq!(store.parent_of(&fid), Some(None));
        store.move_to(&aid, Some(&fid));
        assert_eq!(store.parent_of(&aid), Some(Some(fid)));
    }

    #[test]
    fn purge_all_trash_clears_items_and_profiles() {
        let mut store = make_store(vec![local("a", "", false)], true);
        let aid = id_of(&store, "a");
        let pid = store.add_profile("Work");
        store.delete(&aid);
        store.delete_profile(&pid);
        assert!(store.has_trash());
        store.purge_all_trash();
        assert!(!store.has_trash());
        assert!(store.trash.is_empty() && store.trash_profiles.is_empty());
    }

    #[test]
    fn drop_position_follows_switchhosts_zones() {
        use DropPosition::*;
        let at = |y, folder| DropPosition::at(y, 32., folder);
        let items = [at(0., false), at(16., false), at(17., false), at(32., false)];
        assert_eq!(items, [Before, Before, After, After]);
        let folders = [at(8., true), at(9., true), at(23., true), at(24., true)];
        assert_eq!(folders, [Before, Inside, Inside, After]);
    }

    #[test]
    fn move_item_reorders_and_reparents() {
        use DropPosition::*;
        let mut store = drag_store();
        assert!(drag(&mut store, "d", "a", Before));
        assert_eq!(tree(&store), "d a f[b inner[c]] empty[]");
        assert!(drag(&mut store, "d", "a", After));
        assert_eq!(tree(&store), "a d f[b inner[c]] empty[]");
        assert!(drag(&mut store, "a", "c", After), "into a nested folder");
        assert_eq!(tree(&store), "d f[b inner[c a]] empty[]");
        assert!(drag(&mut store, "c", "d", Before), "out to the top level");
        assert_eq!(tree(&store), "c d f[b inner[a]] empty[]");
        assert!(drag(&mut store, "d", "f", Inside), "appended to the folder");
        assert_eq!(tree(&store), "c f[b inner[a] d] empty[]");
        assert!(drag(&mut store, "inner", "empty", Inside));
        assert_eq!(tree(&store), "c f[b d] empty[inner[a]]");
        assert!(drag(&mut store, "f", "inner", Before), "folders move with their subtree");
        assert_eq!(tree(&store), "c empty[f[b d] inner[a]]");
    }

    #[test]
    fn move_item_rejects_invalid_drops() {
        use DropPosition::*;
        let mut store = drag_store();
        let before = tree(&store);
        assert!(!drag(&mut store, "f", "f", After), "onto itself");
        assert!(!drag(&mut store, "f", "c", Before), "into its own subtree");
        assert!(!drag(&mut store, "f", "inner", Inside), "into a descendant folder");
        assert!(!drag(&mut store, "a", "d", Inside), "inside an item");
        assert!(!store.move_item("missing", &id_of(&store, "a"), Before));
        assert!(!store.move_item(&id_of(&store, "a"), "missing", Before));
        assert_eq!(tree(&store), before);
    }

    #[test]
    fn move_item_keeps_switches_and_content_follows_tree_order() {
        use DropPosition::*;
        let mut store = make_store(
            vec![
                local("a", "1.1.1.1 a", true),
                folder("f", FolderMode::Multi, true, vec![local("b", "2.2.2.2 b", true)]),
                local("c", "3.3.3.3 c", false),
            ],
            true,
        );
        let fid = id_of(&store, "f");
        store.find_mut(&fid).unwrap().collapsed = true;
        assert!(drag(&mut store, "a", "f", Inside));
        assert!(!store.find(&fid).unwrap().collapsed, "the folder opens to show the item");
        assert_eq!(on_titles(&store), ["f", "b", "a"]);
        let content = store.enabled_content();
        assert!(content.find("2.2.2.2 b").unwrap() < content.find("1.1.1.1 a").unwrap());

        assert!(drag(&mut store, "c", "f", Before));
        assert_eq!(on_titles(&store), ["f", "b", "a"], "an item switched off stays off");
        assert!(drag(&mut store, "b", "c", Before));
        let content = store.enabled_content();
        assert!(content.find("2.2.2.2 b").unwrap() < content.find("1.1.1.1 a").unwrap());
        assert_eq!(on_titles(&store), ["b", "f", "a"]);
    }
}
