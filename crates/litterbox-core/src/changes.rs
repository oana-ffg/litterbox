//! What grew and shrank between two scans.
use crate::{
    DAY,
    places::familiar,
    report::{Knowledge, View},
    snapshot,
    store::Store,
};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;

/// Smaller differences are noise.
const SMALLEST: i64 = 20 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub owner: String,
    pub title: String,
    pub before: u64,
    pub after: u64,
    pub delta: i64,
    /// The folder inside this item where most of the growth happened.
    pub mostly_in: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Changes {
    pub from: i64,
    pub to: i64,
    /// Change in used space on the whole drive.
    pub used_delta: i64,
    /// Largest difference first.
    pub items: Vec<Change>,
}

/// Compares the newest scan with the one from about `days` ago, or with the oldest there is.
/// `None` while there is only one scan.
pub fn since(
    store: &Store,
    new: &View,
    days: u32,
    knowledge: &Knowledge,
) -> Result<Option<Changes>> {
    let volume = &new.snapshot.volume;
    let latest = new.report.scanned_at;
    let mut earlier = snapshot::history(store, volume)?;
    earlier.retain(|time| *time < latest);
    // Allow a few hours of slack, because daily scans do not start on the second.
    let wanted = latest - i64::from(days) * DAY + DAY / 4;
    let Some(time) = earlier
        .iter()
        .rev()
        .find(|time| **time <= wanted)
        .or(earlier.first())
    else {
        return Ok(None);
    };
    let old = snapshot::load(store, volume, *time)?;
    Ok(old.map(|old| between(&View::new(old, knowledge), new)))
}

pub fn between(old: &View, new: &View) -> Changes {
    let before: HashMap<&str, _> = old
        .report
        .items
        .iter()
        .map(|item| (item.path.as_str(), item))
        .collect();
    let after: HashMap<&str, _> = new
        .report
        .items
        .iter()
        .map(|item| (item.path.as_str(), item))
        .collect();
    let gone = old
        .report
        .items
        .iter()
        .filter(|item| !after.contains_key(item.path.as_str()));
    let mut items: Vec<Change> = new
        .report
        .items
        .iter()
        .chain(gone)
        .filter_map(|item| {
            let size = |side: &HashMap<&str, &crate::report::Item>| {
                side.get(item.path.as_str()).map_or(0, |item| item.size)
            };
            let (was, is) = (size(&before), size(&after));
            let delta = is as i64 - was as i64;
            (delta.abs() >= SMALLEST).then(|| Change {
                path: item.path.clone(),
                owner: item.owner.clone(),
                title: item.title.clone(),
                before: was,
                after: is,
                delta,
                mostly_in: item
                    .dir
                    .filter(|_| delta > 0 && was > 0)
                    .and_then(|dir| concentrated(old, new, dir, delta)),
            })
        })
        .collect();
    items.sort_by_key(|change| std::cmp::Reverse(change.delta.abs()));
    Changes {
        from: old.report.scanned_at,
        to: new.report.scanned_at,
        used_delta: new.report.used as i64 - old.report.used as i64,
        items,
    }
}

/// Follows the growth down for as long as one subfolder is responsible for most of it.
fn concentrated(old: &View, new: &View, start: u32, growth: i64) -> Option<String> {
    let item = new.item_index(start);
    let same_name = |parent: u32, name: &str| {
        old.children(parent)
            .iter()
            .copied()
            .find(|dir| *old.snapshot.tree.dirs[*dir as usize].name == *name)
    };
    let tree = &new.snapshot.tree;
    let mut at = start;
    let mut was = {
        let path = &old
            .report
            .items
            .iter()
            .find(|entry| entry.path == new.report.items[item].path)?;
        path.dir
    };
    loop {
        let next = new
            .children(at)
            .iter()
            .copied()
            .filter(|child| new.item_index(*child) == item)
            .map(|child| {
                let node = &tree.dirs[child as usize];
                let earlier = was.and_then(|parent| same_name(parent, &node.name));
                let size = earlier.map_or(0, |dir| old.snapshot.tree.dirs[dir as usize].size);
                (node.size as i64 - size as i64, child, earlier)
            })
            .max_by_key(|(delta, ..)| *delta)
            .filter(|(delta, ..)| *delta * 10 >= growth * 6);
        let Some((_, child, earlier)) = next else {
            break;
        };
        at = child;
        was = earlier;
    }
    (at != start).then(|| familiar(&tree.path(at)).to_string_lossy().into_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::report::tests::{GB, mac, view};

    #[test]
    fn points_at_the_folder_that_grew() {
        let knowledge = mac();
        let old = view(
            "/",
            &[
                ("Users/me/.codex/sessions/2026/11", 5 * GB, 0, 0),
                ("Users/me/.codex/sessions/2026/12", GB, 0, 0),
                ("Users/me/.npm/_cacache", 4 * GB, 0, 0),
            ],
            &knowledge,
        );
        let new = view(
            "/",
            &[
                ("Users/me/.codex/sessions/2026/11", 5 * GB, 0, 0),
                ("Users/me/.codex/sessions/2026/12", 9 * GB, 0, 0),
                ("Users/me/.ollama/models", 2 * GB, 0, 0),
            ],
            &knowledge,
        );
        let changes = between(&old, &new);
        let found: Vec<_> = changes
            .items
            .iter()
            .map(|change| {
                (
                    change.path.as_str(),
                    change.delta / GB as i64,
                    change.mostly_in.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "/Users/me/.codex/sessions",
                    8,
                    Some("/Users/me/.codex/sessions/2026/12")
                ),
                ("/Users/me/.npm/_cacache", -4, None),
                ("/Users/me/.ollama/models", 2, None),
            ]
        );
        assert_eq!(changes.used_delta, 6 * GB as i64);
    }
}
