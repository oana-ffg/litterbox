//! Turns a scan into an explained list of what uses the space.
use crate::{
    DAY,
    apps::Apps,
    catalog::{Catalog, Clear, Kind, Match, Rule, Safety},
    cleanup::may_be_work,
    identity,
    notes::{self, Note, Notes},
    places::{Places, familiar},
    scan::{self, Gap, LargeFile},
    snapshot::{SMALLEST, Snapshot},
    store::Store,
    volumes::Reserved,
};
use anyhow::Result;
use serde::Serialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Something on the drive that LitterBox can explain.
#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub path: String,
    /// Tells this folder apart from another one that takes its place. Files have none.
    pub identity: Option<String>,
    pub rule: String,
    /// The title without the name of this particular folder.
    pub group: String,
    pub owner: String,
    pub title: String,
    pub kind: Kind,
    pub safety: Safety,
    pub what: String,
    pub effect: Option<String>,
    pub tip: Option<String>,
    /// Size without the items inside it, so that all items add up to the drive's contents.
    pub size: u64,
    /// Size of the whole folder.
    pub total: u64,
    /// What removing the whole folder frees. Less than `total` when other files share its blocks.
    pub freeable: u64,
    pub modified: i64,
    pub clear: Option<Clear>,
    pub running: Vec<String>,
    /// Changed so recently that it is probably in use.
    pub recent: bool,
    /// Clearing it is safe and it is not in use, so it can be offered without a review.
    pub suggested: bool,
    pub note: Option<Note>,
    #[serde(skip)]
    pub(crate) dir: Option<u32>,
}
impl Item {
    /// For things LitterBox can explain but not vouch for.
    fn only_explain(&mut self, reason: &str) {
        self.safety = Safety::Keep;
        self.clear = None;
        self.effect = None;
        self.suggested = false;
        self.tip = Some(reason.into());
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Owner {
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Unread {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub mount: String,
    pub name: String,
    pub total: u64,
    pub free: u64,
    pub used: u64,
    pub scanned_at: i64,
    pub scan_seconds: i64,
    pub complete_access: bool,
    pub owners: Vec<Owner>,
    /// Largest first.
    pub items: Vec<Item>,
    pub reserved: Vec<Reserved>,
    /// Used space that neither the scan nor the operating system accounts for.
    pub unexplained: u64,
    pub unread: Vec<Unread>,
}

/// Everything needed to explain a scan.
pub struct Knowledge {
    pub places: Places,
    pub catalog: Catalog,
    pub apps: Apps,
    pub notes: Notes,
}

impl Knowledge {
    pub fn load(store: &Store) -> Result<Self> {
        scan::never_download()?;
        let places = Places::current()?;
        Ok(Self {
            catalog: Catalog::load(&places)?,
            apps: Apps::installed(&places),
            notes: notes::load(store)?,
            places,
        })
    }
}

/// A line in the folder browser.
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub folder: bool,
    pub size: u64,
    pub freeable: u64,
    pub modified: i64,
    pub title: Option<String>,
    pub safety: Option<Safety>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Explanation {
    pub path: String,
    pub size: u64,
    pub freeable: u64,
    pub modified: i64,
    /// What this folder or file is, or the known folder it is in.
    pub item: Item,
    pub is_item: bool,
    pub note: Option<Note>,
    pub entries: Vec<Entry>,
    /// Everything too small to list.
    pub smaller: u64,
}

/// A scan together with its explanation.
pub struct View {
    pub snapshot: Snapshot,
    pub report: Report,
    children: HashMap<u32, Vec<u32>>,
    files: HashMap<u32, Vec<usize>>,
    /// The innermost item each folder belongs to, as an index into the report.
    item_of: Vec<usize>,
}

impl View {
    pub fn new(snapshot: Snapshot, knowledge: &Knowledge) -> Self {
        let mut builder = Builder {
            snapshot: &snapshot,
            knowledge,
            items: Vec::new(),
            outer: Vec::new(),
        };
        let owner = builder.classify();
        builder.protect_work(&owner);
        builder.protect_contents();
        let (report, order) = finish(&snapshot, builder.items);
        let item_of = owner.into_iter().map(|index| order[index]).collect();
        let tree = &snapshot.tree;
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (index, dir) in tree.dirs.iter().enumerate().skip(1) {
            children.entry(dir.parent).or_default().push(index as u32);
        }
        let mut files: HashMap<u32, Vec<usize>> = HashMap::new();
        for (index, file) in tree.files.iter().enumerate() {
            files.entry(file.dir).or_default().push(index);
        }
        Self {
            snapshot,
            report,
            children,
            files,
            item_of,
        }
    }

    pub(crate) fn children(&self, dir: u32) -> &[u32] {
        self.children.get(&dir).map_or(&[], Vec::as_slice)
    }
    pub(crate) fn item_index(&self, dir: u32) -> usize {
        self.item_of[dir as usize]
    }

    pub fn explain(&self, path: &str, knowledge: &Knowledge) -> Option<Explanation> {
        let target = Path::new(path);
        let tree = &self.snapshot.tree;
        let own_note = knowledge.notes.get(path).cloned();
        if let Some(dir) = self.snapshot.find(target, &knowledge.places) {
            let node = &tree.dirs[dir as usize];
            let item = &self.report.items[self.item_index(dir)];
            let folder = familiar(&tree.path(dir));
            let entry = |name: &str, item: Option<&Item>| {
                let path = folder.join(name).to_string_lossy().into_owned();
                let note = knowledge.notes.get(&path);
                let title = note
                    .map(|note| note.title.clone())
                    .or(item.map(|item| item.title.clone()));
                (path, title)
            };
            let mut entries: Vec<Entry> = self
                .children(dir)
                .iter()
                .map(|child| {
                    let node = &tree.dirs[*child as usize];
                    let item = &self.report.items[self.item_index(*child)];
                    let item = (item.dir == Some(*child)).then_some(item);
                    let (path, title) = entry(&node.name, item);
                    Entry {
                        name: node.name.to_string(),
                        path,
                        folder: true,
                        size: node.size,
                        freeable: node.freeable,
                        modified: node.modified,
                        title,
                        safety: item.map(|item| item.safety),
                    }
                })
                .chain(self.files.get(&dir).into_iter().flatten().map(|index| {
                    let file = &tree.files[*index];
                    let (path, title) = entry(&file.name, None);
                    Entry {
                        name: file.name.to_string(),
                        path,
                        folder: false,
                        size: file.size,
                        freeable: file.freeable,
                        modified: file.modified,
                        title: title.or(describe_file(&file.name).map(Into::into)),
                        safety: None,
                    }
                }))
                .collect();
            entries.sort_by_key(|entry| std::cmp::Reverse(entry.size));
            let listed: u64 = entries.iter().map(|entry| entry.size).sum();
            return Some(Explanation {
                path: folder.to_string_lossy().into_owned(),
                size: node.size,
                freeable: node.freeable,
                modified: node.modified,
                is_item: item.dir == Some(dir),
                item: item.clone(),
                note: own_note,
                entries,
                smaller: node.size.saturating_sub(listed),
            });
        }
        let dir = self.snapshot.find(target.parent()?, &knowledge.places)?;
        let name = target.file_name()?.to_string_lossy();
        let file = self
            .files
            .get(&dir)?
            .iter()
            .map(|index| &tree.files[*index])
            .find(|file| *file.name == *name)?;
        let own = self.report.items.iter().find(|item| item.path == path);
        Some(Explanation {
            path: path.into(),
            size: file.size,
            freeable: file.freeable,
            modified: file.modified,
            is_item: own.is_some(),
            item: own
                .unwrap_or(&self.report.items[self.item_index(dir)])
                .clone(),
            note: own_note,
            entries: Vec::new(),
            smaller: 0,
        })
    }

    pub fn item(&self, path: &str) -> Option<&Item> {
        self.report.items.iter().find(|item| item.path == path)
    }
}

struct Builder<'a> {
    snapshot: &'a Snapshot,
    knowledge: &'a Knowledge,
    items: Vec<Item>,
    /// The item around each item, as an index. The first item is around itself.
    outer: Vec<usize>,
}

impl Builder<'_> {
    /// Creates the items and returns the item index of every folder.
    fn classify(&mut self) -> Vec<usize> {
        let Knowledge {
            places, catalog, ..
        } = self.knowledge;
        let tree = &self.snapshot.tree;
        // Patterns use familiar paths, where the Mac's data volume is simply `/`.
        let root = if tree.root == Path::new(crate::places::MAC_DATA) {
            PathBuf::from("/")
        } else {
            tree.root.clone()
        };
        let mut walk = catalog.walk(tree, places, &root);
        let mut item_of: Vec<usize> = Vec::with_capacity(tree.dirs.len());
        let top = walk.root().unwrap_or_else(|| catalog.named("root"));
        self.add_folder(0, top, 0);
        item_of.push(0);
        for dir in 1..tree.dirs.len() as u32 {
            let node = &tree.dirs[dir as usize];
            let outer = item_of[node.parent as usize];
            let found = walk
                .enter(dir)
                .or_else(|| {
                    let kind = self.items[outer].kind;
                    walk.by_contents(dir).filter(|found| {
                        let rule = &catalog.rules[found.rule];
                        match rule.kind {
                            Kind::Game => true,
                            Kind::Project => kind == Kind::Personal,
                            _ => matches!(kind, Kind::Personal | Kind::Project),
                        }
                    })
                })
                .or_else(|| {
                    (node.parent == 0 && self.items[0].rule == "root").then(|| {
                        let mut found = catalog.named("folder");
                        found.set("name", node.name.to_string());
                        found
                    })
                });
            item_of.push(match found {
                Some(found) if node.size >= SMALLEST => {
                    self.items[outer].size = self.items[outer].size.saturating_sub(node.size);
                    self.add_folder(dir, found, outer);
                    self.items.len() - 1
                }
                _ => outer,
            });
        }
        for file in &tree.files {
            if let Some(found) = walk.file(file.dir, &file.name) {
                let outer = item_of[file.dir as usize];
                self.items[outer].size = self.items[outer].size.saturating_sub(file.size);
                self.add_file(file, found, outer);
            }
        }
        item_of
    }

    /// Leaves out what cleaning would refuse anyway. It looks again, because small folders are
    /// missing here.
    fn protect_work(&mut self, item_of: &[usize]) {
        let tree = &self.snapshot.tree;
        let catalog = &self.knowledge.catalog;
        for (dir, item) in item_of.iter().enumerate() {
            if tree.dirs[dir].markers == 0 {
                continue;
            }
            let mut at = *item;
            while at != 0 {
                let item = &mut self.items[at];
                if !matches!(item.clear, None | Some(Clear::Trash))
                    && let (Some(top), Some(rule)) = (item.dir, catalog.rule(&item.rule))
                    && may_be_work(rule, tree, top, dir as u32)
                {
                    let place = familiar(&tree.path(dir as u32));
                    item.only_explain(&format!(
                        "{} may hold somebody's work, so LitterBox leaves it alone.",
                        place.display()
                    ));
                }
                at = self.outer[at];
            }
        }
    }

    /// Something that must stay can be inside something that may go.
    fn protect_contents(&mut self) {
        for index in 1..self.items.len() {
            if self.items[index].safety == Safety::Safe {
                continue;
            }
            let mut at = index;
            while at != 0 {
                at = self.outer[at];
                if !matches!(self.items[at].clear, None | Some(Clear::Trash)) {
                    let reason = format!("{} is inside it.", self.items[index].path);
                    self.items[at].only_explain(&reason);
                }
            }
        }
    }

    fn add_folder(&mut self, dir: u32, found: Match, outer: usize) {
        self.outer.push(outer);
        let node = &self.snapshot.tree.dirs[dir as usize];
        let path = familiar(&self.snapshot.tree.path(dir));
        self.add(
            path,
            found,
            Some(dir),
            (node.size, node.freeable, node.modified),
        );
    }
    fn add_file(&mut self, file: &LargeFile, found: Match, outer: usize) {
        self.outer.push(outer);
        let path = familiar(&self.snapshot.tree.path(file.dir)).join(&*file.name);
        self.add(path, found, None, (file.size, file.freeable, file.modified));
    }

    fn add(
        &mut self,
        path: PathBuf,
        mut found: Match,
        dir: Option<u32>,
        (size, freeable, modified): (u64, u64, i64),
    ) {
        let rule = &self.knowledge.catalog.rules[found.rule];
        let mut tip = rule.tip.clone();
        let mut title = None;
        if let Some(folder) = found.capture("app").map(str::to_string) {
            let apps = &self.knowledge.apps;
            if apps.is_leftover(&folder) {
                tip = Some(
                    "No installed app has this name, so it may be left over from one you removed."
                        .into(),
                );
            }
            match apps.name(&folder) {
                Some(name) => found.set("app", self.knowledge.catalog.alias(name).into()),
                None if folder
                    .trim_start_matches("group.")
                    .starts_with("com.apple.") =>
                {
                    title = Some(format!("{}: {folder}", rule.title));
                    found.set("app", "macOS".into());
                }
                None => found.set("app", self.knowledge.catalog.alias(&folder).into()),
            }
        }
        #[cfg(target_os = "macos")]
        if rule.id == "simulator.device"
            && let Some(name) = simulator_name(&path)
        {
            // Commands in the tip need the identifier, so it is filled in first.
            tip = tip.map(|tip| found.fill(&tip));
            found.set("device", name);
        }
        let recent = is_recent(rule, modified, self.snapshot.finished);
        let path = path.to_string_lossy().into_owned();
        let tree = &self.snapshot.tree;
        self.items.push(Item {
            identity: dir
                .map(|dir| identity::name(&self.snapshot.volume, tree.dirs[dir as usize].file)),
            rule: rule.id.clone(),
            owner: found.fill(&rule.owner),
            title: found.fill(title.as_ref().unwrap_or(&rule.title)),
            group: rule.title.split(':').next().unwrap_or(&rule.title).into(),
            kind: rule.kind,
            safety: rule.safety,
            what: rule.what.clone(),
            effect: rule.effect.clone(),
            tip: tip.map(|tip| found.fill(&tip)),
            size,
            total: size,
            freeable,
            modified,
            clear: rule.clear.clone(),
            running: rule.running.clone(),
            recent,
            suggested: rule.safety == Safety::Safe && !recent,
            note: self.knowledge.notes.get(&path).cloned(),
            path,
            dir,
        });
        if found.relocated
            && rule.clear.is_some()
            && let Some(item) = self.items.last_mut()
        {
            item.only_explain("It was moved here from its usual place and replaced by a link. LitterBox leaves it alone, because it cannot tell what else is in it.");
        }
    }
}

pub(crate) fn is_recent(rule: &Rule, modified: i64, now: i64) -> bool {
    rule.quiet_days
        .is_some_and(|days| now - modified < i64::from(days) * DAY)
}

#[cfg(target_os = "macos")]
fn simulator_name(folder: &Path) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Device {
        name: String,
        runtime: String,
    }
    // The identifier is an acceptable name when Apple changes this file.
    let device: Device = plist::from_file(folder.join("device.plist")).ok()?;
    let system = device
        .runtime
        .rsplit('.')
        .next()?
        .replacen('-', " ", 1)
        .replace('-', ".");
    Some(format!("{} ({system})", device.name))
}

/// Sorts the items and adds the totals. Also returns the new position of every item.
fn finish(snapshot: &Snapshot, items: Vec<Item>) -> (Report, Vec<usize>) {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|index| std::cmp::Reverse(items[*index].size));
    let mut position = vec![0; items.len()];
    for (new, old) in order.iter().enumerate() {
        position[*old] = new;
    }
    let mut sorted: Vec<Option<Item>> = items.into_iter().map(Some).collect();
    let items: Vec<Item> = order
        .iter()
        .filter_map(|index| sorted[*index].take())
        .collect();
    let mut sizes: HashMap<&str, u64> = HashMap::new();
    for item in &items {
        *sizes.entry(&item.owner).or_default() += item.size;
    }
    let mut owners: Vec<Owner> = sizes
        .into_iter()
        .map(|(name, size)| Owner {
            name: name.into(),
            size,
        })
        .collect();
    owners.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));

    let volume = &snapshot.volume;
    let tree = &snapshot.tree;
    let known = tree.dirs[0].size + volume.reserved.iter().map(|part| part.size).sum::<u64>();
    let unread = tree
        .dirs
        .iter()
        .enumerate()
        .filter_map(|(index, dir)| {
            let reason = match dir.gap.as_ref()? {
                Gap::Denied => "The system does not allow access".into(),
                Gap::Private => "Needs Full Disk Access".into(),
                Gap::Elsewhere => return None,
                Gap::Failed(error) => error.clone(),
            };
            Some(Unread {
                path: familiar(&tree.path(index as u32)).to_string_lossy().into(),
                reason,
            })
        })
        .collect();
    let report = Report {
        mount: volume.mount.clone(),
        name: volume.name.clone(),
        total: volume.total,
        free: volume.free,
        used: volume.used(),
        scanned_at: snapshot.finished,
        scan_seconds: snapshot.finished - snapshot.started,
        complete_access: snapshot.complete_access,
        owners,
        items,
        reserved: volume.reserved.clone(),
        unexplained: volume.used().saturating_sub(known),
        unread,
    };
    (report, position)
}

/// What a large file probably is, judged by its name.
fn describe_file(name: &str) -> Option<&'static str> {
    let extension = name.rsplit_once('.')?.1.to_lowercase();
    Some(match extension.as_str() {
        "dmg" | "pkg" | "msi" | "msix" => "Installer",
        "iso" | "img" => "Disk image",
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => "Video",
        "wav" | "flac" | "mp3" | "m4a" | "aiff" => "Audio",
        "zip" | "7z" | "rar" | "gz" | "tgz" | "xz" | "zst" | "tar" => "Archive",
        "vmdk" | "vhd" | "vhdx" | "qcow2" | "vdi" => "Virtual machine disk",
        "gguf" | "safetensors" | "onnx" | "pt" | "ckpt" => "AI model",
        "sqlite" | "db" | "sqlite3" => "Database",
        "log" => "Log",
        "jsonl" => "Log or conversation transcript",
        "rlib" | "rmeta" | "pdb" | "dsym" | "o" | "a" => "Compiled code",
        "dmp" | "mdmp" => "Crash dump",
        "psd" | "blend" | "aep" | "prproj" => "Creative project",
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        scan::{Dir, Tree},
        volumes::{Volume, VolumeKind},
    };

    pub const GB: u64 = 1_000_000_000;
    const NOW: i64 = 1_000 * DAY;

    /// Builds a view from `(path below the root, own bytes, markers, age in days)`.
    pub fn view(root: &str, folders: &[(&str, u64, u16, i64)], knowledge: &Knowledge) -> View {
        let dir = |parent, name: &str| Dir {
            parent,
            name: name.into(),
            file: 0,
            size: 0,
            freeable: 0,
            files: 0,
            modified: 0,
            markers: 0,
            gap: None,
        };
        let mut dirs = vec![dir(scan::NONE, "")];
        for (path, size, markers, age) in folders {
            let mut chain = vec![0];
            for name in path.split('/') {
                let parent = *chain.last().unwrap();
                let known = dirs
                    .iter()
                    .skip(1)
                    .position(|dir| dir.parent == parent && *dir.name == *name);
                chain.push(known.map_or(dirs.len() as u32, |index| index as u32 + 1));
                if known.is_none() {
                    dirs.push(dir(parent, name));
                }
            }
            dirs[*chain.last().unwrap() as usize].markers = *markers;
            for id in chain {
                let node = &mut dirs[id as usize];
                node.size += size;
                node.freeable += size;
                node.modified = node.modified.max(NOW - age * DAY);
            }
        }
        let used = dirs[0].size;
        let volume = Volume {
            id: "disk".into(),
            mount: root.into(),
            name: "Disk".into(),
            kind: VolumeKind::Startup,
            total: 1000 * GB,
            free: 1000 * GB - used - 7 * GB,
            reserved: vec![Reserved {
                title: "macOS".into(),
                what: String::new(),
                size: 5 * GB,
            }],
        };
        let snapshot = serde_json::json!({
            "version": 2,
            "volume": volume,
            "started": NOW - 30,
            "finished": NOW,
            "complete_access": true,
            "tree": Tree { root: root.into(), dirs, files: Vec::new() },
        });
        View::new(serde_json::from_value(snapshot).unwrap(), knowledge)
    }

    pub fn mac() -> Knowledge {
        let places = Places {
            home: "/Users/me".into(),
            variables: Vec::new(),
            windows: false,
        };
        knowledge(places)
    }
    fn knowledge(places: Places) -> Knowledge {
        Knowledge {
            catalog: Catalog::load(&places).unwrap(),
            apps: Apps::default(),
            notes: Notes::new(),
            places,
        }
    }

    #[cfg(unix)]
    #[test]
    fn explains_a_mac() {
        let knowledge = mac();
        let view = view(
            "/",
            &[
                ("Users/me/.npm/_cacache/content", 3 * GB, 0, 0),
                ("Users/me/.codex/sessions/2026", 30 * GB, 0, 0),
                ("Users/me/.codex/other", GB, 0, 0),
                (
                    "Users/me/code/app",
                    GB,
                    crate::scan::markers::GIT | crate::scan::markers::CARGO,
                    1,
                ),
                (
                    "Users/me/code/odd",
                    GB,
                    crate::scan::markers::GIT
                        | crate::scan::markers::RUSTC
                        | crate::scan::markers::CACHE_TAG,
                    30,
                ),
                ("Users/me/Library/Caches/pip/http", GB, 0, 0),
                (
                    "Users/me/code/app/target",
                    9 * GB,
                    crate::scan::markers::RUSTC | crate::scan::markers::CACHE_TAG,
                    1,
                ),
                (
                    "Users/me/code/old/target",
                    8 * GB,
                    crate::scan::markers::RUSTC | crate::scan::markers::CACHE_TAG,
                    30,
                ),
                (
                    "Users/me/Library/Caches/Google/Chrome/Default",
                    2 * GB,
                    0,
                    0,
                ),
                ("Users/me/Library/Caches/Unknown", GB, 0, 0),
                (
                    "Users/me/.cache/uv/project/node_modules",
                    GB,
                    crate::scan::markers::VENV,
                    0,
                ),
            ],
            &knowledge,
        );
        let item = |path: &str| {
            view.item(path)
                .unwrap_or_else(|| panic!("{path} is not an item"))
        };
        assert_eq!(item("/Users/me/.npm/_cacache").rule, "npm.cache");
        let codex = item("/Users/me/.codex");
        assert_eq!((codex.size, codex.total), (GB, 31 * GB));
        let active = item("/Users/me/code/app/target");
        assert_eq!(
            (active.title.as_str(), active.recent, active.suggested),
            ("Rust build output: app", true, false)
        );
        let old = item("/Users/me/code/old/target");
        assert_eq!(
            (old.title.as_str(), old.suggested),
            ("Rust build output: old", true)
        );
        assert_eq!(
            item("/Users/me/code/odd").safety,
            Safety::Keep,
            "a project that is built into its own folder is still a project"
        );
        assert_eq!(
            item("/Users/me/Library/Caches/Google/Chrome").rule,
            "chrome.cache"
        );
        assert_eq!(
            item("/Users/me/Library/Caches/Unknown").safety,
            Safety::Check
        );
        assert!(
            view.item("/Users/me/.cache/uv/project").is_none(),
            "caches are not searched for projects"
        );

        let report = &view.report;
        assert_eq!(
            report.items.iter().map(|item| item.size).sum::<u64>(),
            58 * GB,
            "items add up"
        );
        assert_eq!(report.unexplained, 2 * GB);
        assert_eq!(report.owners[0].name, "Codex");
    }

    #[cfg(unix)]
    #[test]
    fn does_not_offer_what_holds_a_repository() {
        use crate::scan::markers::{BARE_GIT, CARGO, GIT, NODE};
        let folders = [
            ("Users/me/.npm/_cacache/content", GB, NODE, 0),
            ("Users/me/.cargo/registry", GB, GIT, 0),
            ("Users/me/.cache/uv/project", GB, CARGO | GIT, 0),
            ("Users/me/go/pkg/mod/cache/vcs/1f", GB, BARE_GIT, 0),
            ("Users/me/Library/Caches/pip/vcs/1f", GB, BARE_GIT, 0),
        ];
        let view = view("/", &folders, &mac());
        let offered = |path: &str| view.item(path).unwrap().suggested;
        assert!(offered("/Users/me/.npm/_cacache") && offered("/Users/me/go/pkg/mod"));
        for kept in [".cargo/registry", ".cache/uv", "Library/Caches/pip"] {
            assert!(!offered(&format!("/Users/me/{kept}")), "{kept}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn never_clears_what_a_link_leads_to_or_what_holds_something_else() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(home.join("unrelated")).unwrap();
        std::fs::create_dir_all(home.join(".npm")).unwrap();
        std::os::unix::fs::symlink(home.join("unrelated"), home.join(".npm/_cacache")).unwrap();
        let knowledge = knowledge(Places {
            home: home.clone(),
            variables: Vec::new(),
            windows: false,
        });
        let below = home.strip_prefix("/").unwrap().to_str().unwrap();
        let unrelated = format!("{below}/unrelated");
        let derived = format!("{below}/Library/Developer/Xcode/DerivedData");
        let folders = [(unrelated.as_str(), GB, 0, 0), (derived.as_str(), GB, 0, 0)];
        let view = view("/", &folders, &knowledge);
        let moved = view.item(home.join("unrelated").to_str().unwrap()).unwrap();
        assert_eq!((moved.rule.as_str(), moved.suggested), ("npm.cache", false));
        assert_eq!((moved.safety, &moved.clear), (Safety::Keep, &None));

        let item = |safety, clear| Item {
            safety,
            clear,
            ..moved.clone()
        };
        let mut builder = Builder {
            snapshot: &view.snapshot,
            knowledge: &knowledge,
            items: vec![
                item(Safety::Keep, None),
                item(Safety::Safe, Some(Clear::Contents)),
                item(Safety::Safe, Some(Clear::Delete)),
                item(Safety::Check, Some(Clear::Trash)),
                item(Safety::Keep, None),
            ],
            outer: vec![0, 0, 1, 0, 1],
        };
        builder.protect_contents();
        let clears: Vec<_> = builder.items.iter().map(|item| &item.clear).collect();
        let (delete, trash) = (Some(Clear::Delete), Some(Clear::Trash));
        assert_eq!(clears, [&None, &None, &delete, &trash, &None]);
    }

    #[test]
    fn explains_a_windows_pc() {
        let knowledge = knowledge(Places {
            home: r"C:\Users\me".into(),
            variables: vec![
                ("%LOCALAPPDATA%", r"C:\Users\me\AppData\Local".into()),
                ("%PROGRAMFILES(X86)%", r"C:\Program Files (x86)".into()),
                ("%SYSTEMROOT%", r"C:\WINDOWS".into()),
            ],
            windows: true,
        });
        let view = view(
            r"C:\",
            &[
                ("Users/me/AppData/Local/npm-cache/_cacache", 2 * GB, 0, 0),
                ("Users/me/AppData/Local/Temp/build123", GB, 0, 30),
                (
                    "Program Files (x86)/Steam/steamapps/common/Factorio",
                    5 * GB,
                    0,
                    0,
                ),
                ("Windows/WinSxS", 8 * GB, 0, 0),
                ("Projects/tool/obj", GB, 0, 10),
            ],
            &knowledge,
        );
        let mut found: Vec<&str> = view
            .report
            .items
            .iter()
            .filter(|item| item.size > 0)
            .map(|item| item.rule.as_str())
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                "folder",
                "npm.cache.windows",
                "steam.game",
                "win.temp",
                "win.winsxs"
            ]
        );
        assert_eq!(
            view.report.items.iter().map(|item| item.size).sum::<u64>(),
            17 * GB
        );
    }

    #[cfg(unix)]
    #[test]
    fn explains_any_folder() {
        let mut knowledge = mac();
        knowledge.notes.insert(
            "/Users/me/data".into(),
            Note {
                title: "Test data".into(),
                what: "Made by a script.".into(),
                safety: None,
                by: "Agent".into(),
                at: 0,
            },
        );
        let view = view(
            "/",
            &[
                ("Users/me/data/a", 2 * GB, 0, 0),
                ("Users/me/data/b", 3 * GB, 0, 0),
            ],
            &knowledge,
        );
        let home = view.explain("/Users/me", &knowledge).unwrap();
        assert!(home.is_item && home.item.rule == "home");
        assert_eq!(home.entries[0].title.as_deref(), Some("Test data"));
        let data = view.explain("/Users/me/data", &knowledge).unwrap();
        assert!(!data.is_item);
        assert_eq!(data.note.unwrap().by, "Agent");
        assert_eq!(
            data.entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        assert!(view.explain("/Users/me/missing", &knowledge).is_none());
    }
}
