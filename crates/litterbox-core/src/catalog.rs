//! Knowledge about well-known folders, and the matcher that finds them in a scanned tree.
use crate::{
    places::Places,
    scan::{Dir, Tree, markers},
    volumes,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Cache,
    Build,
    History,
    App,
    Download,
    Trash,
    System,
    Project,
    Personal,
    Model,
    Vm,
    Game,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Safety {
    Safe,
    Check,
    Keep,
    System,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Clear {
    /// Delete what is inside and keep the folder.
    Contents,
    /// Delete the folder.
    Delete,
    Trash,
    /// Let the owner clean up after itself.
    #[serde(untagged)]
    Command(Vec<String>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum System {
    Mac,
    Windows,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    os: Option<System>,
    path: Option<String>,
    folder: Option<String>,
    /// What must be in the folder or its parent. `|` separates alternatives.
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    file: bool,
    pub owner: String,
    pub title: String,
    pub kind: Kind,
    pub safety: Safety,
    pub what: String,
    pub effect: Option<String>,
    pub tip: Option<String>,
    pub clear: Option<Clear>,
    #[serde(default)]
    pub running: Vec<String>,
    pub quiet_days: Option<u32>,
}

impl Rule {
    /// The path or pattern on this computer, or `None` when it does not apply here.
    fn place(&self, places: &Places) -> Option<String> {
        let other_system = match self.os {
            Some(System::Mac) => places.windows,
            Some(System::Windows) => !places.windows,
            None => false,
        };
        let path = self.path.as_deref().filter(|_| !other_system)?;
        expand(path, places)
    }
}

/// Part of a folder-name pattern.
#[derive(Clone, Debug)]
enum Part {
    Text(String),
    Any(Option<String>),
}
type Name = Vec<Part>;
type Captures = Vec<(String, String)>;

fn parse_name(text: &str) -> Name {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['*', '{']) {
        if at > 0 {
            parts.push(Part::Text(rest[..at].into()));
        }
        rest = &rest[at..];
        match rest
            .strip_prefix('{')
            .and_then(|inner| inner.split_once('}'))
        {
            Some((name, after)) => {
                parts.push(Part::Any(Some(name.into())));
                rest = after;
            }
            None => {
                parts.push(Part::Any(None));
                rest = &rest[1..];
            }
        }
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest.into()));
    }
    parts
}

fn matches(parts: &[Part], name: &str, captures: &mut Captures) -> bool {
    match parts {
        [] => name.is_empty(),
        [Part::Text(text), rest @ ..] => {
            name.get(..text.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(text))
                && matches(rest, &name[text.len()..], captures)
        }
        [Part::Any(capture), rest @ ..] => {
            for (end, _) in name.char_indices().chain([(name.len(), ' ')]) {
                let before = captures.len();
                if let Some(capture) = capture {
                    captures.push((capture.clone(), name[..end].into()));
                }
                if matches(rest, &name[end..], captures) {
                    return true;
                }
                captures.truncate(before);
            }
            false
        }
    }
}

struct Pattern {
    rule: usize,
    names: Vec<Name>,
    /// Literal characters; the more specific of two matching patterns wins.
    weight: usize,
    /// Leads to where a link points. That may be anything, so it is explained but never cleared.
    relocated: bool,
}
struct Folder {
    rule: usize,
    name: Name,
}

pub struct Catalog {
    pub rules: Vec<Rule>,
    /// Folder names that stand for a differently named app.
    aliases: HashMap<String, String>,
    patterns: Vec<Pattern>,
    folders: Vec<Folder>,
    by_id: HashMap<String, usize>,
}

/// A rule that applies to a folder or file, with the values of its placeholders.
#[derive(Clone, Debug)]
pub struct Match {
    pub rule: usize,
    captures: Captures,
    pub relocated: bool,
}
impl Match {
    pub fn capture(&self, name: &str) -> Option<&str> {
        self.captures
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
    pub(crate) fn set(&mut self, name: &str, value: String) {
        self.captures.retain(|(key, _)| key != name);
        self.captures.push((name.into(), value));
    }
    pub fn fill(&self, text: &str) -> String {
        self.captures
            .iter()
            .fold(text.into(), |text: String, (key, value)| {
                text.replace(&format!("{{{key}}}"), value)
            })
    }
}

/// Patterns that still match on the way down to a folder.
#[derive(Clone)]
struct Active {
    pattern: usize,
    depth: usize,
    captures: Captures,
}

impl Catalog {
    pub fn load(places: &Places) -> Result<Self> {
        Self::parse(include_str!("catalog.toml"), places)
    }

    fn parse(text: &str, places: &Places) -> Result<Self> {
        #[derive(Deserialize)]
        struct File {
            aliases: HashMap<String, String>,
            rule: Vec<Rule>,
        }
        let file: File = toml::from_str(text).context("The catalog is damaged")?;
        let mut catalog = Self {
            rules: file.rule,
            aliases: file.aliases,
            patterns: Vec::new(),
            folders: Vec::new(),
            by_id: HashMap::new(),
        };
        for (index, rule) in catalog.rules.iter().enumerate() {
            if catalog.by_id.insert(rule.id.clone(), index).is_some() {
                bail!("The catalog has two rules named {}", rule.id);
            }
            if let Some(need) = rule.needs.iter().find(|need| !known_need(need)) {
                bail!("Catalog rule {} has an unknown need: {need}", rule.id);
            }
            if let Some(folder) = &rule.folder {
                catalog.folders.push(Folder {
                    rule: index,
                    name: parse_name(folder),
                });
            }
            let Some(path) = rule.place(places) else {
                continue;
            };
            let moved = relocated(&path).map(|path| (path, true));
            for (path, relocated) in [Some((path, false)), moved].into_iter().flatten() {
                let mut names: Vec<Name> = places.split(&path).map(parse_name).collect();
                if rule.os == Some(System::Windows) {
                    names.insert(0, vec![Part::Any(None)]);
                }
                let weight = names
                    .iter()
                    .flatten()
                    .map(|part| {
                        if let Part::Text(text) = part {
                            text.len() + 1
                        } else {
                            0
                        }
                    })
                    .sum();
                catalog.patterns.push(Pattern {
                    rule: index,
                    names,
                    weight,
                    relocated,
                });
            }
        }
        Ok(catalog)
    }

    /// Where links lead that replace something known, or a folder on the way to it. It was moved
    /// there, so it does not belong to whatever it is in now. Fails when it cannot look everywhere.
    pub(crate) fn moved(&self, places: &Places) -> Result<Vec<PathBuf>> {
        let mut moved = Vec::new();
        // Nobody moves these, and parts of them are closed to everyone.
        let system = |rule: &Rule| rule.os.is_some() && rule.safety == Safety::System;
        for rule in &self.rules {
            let Some(path) = rule.place(places).filter(|_| !system(rule)) else {
                continue;
            };
            let mut names = places.split(&path);
            let mut found: Vec<PathBuf> = if !places.windows {
                vec!["/".into()]
            } else if rule.os.is_some() {
                // These are on any drive.
                let drives = volumes::list()?.into_iter();
                drives.map(|drive| drive.mount.into()).collect()
            } else {
                let drive = names.next().map(|drive| format!("{drive}\\").into());
                drive.into_iter().collect()
            };
            for name in names {
                let name = parse_name(name);
                let mut next = Vec::new();
                for folder in &found {
                    for (path, kind) in entries(folder, &name)? {
                        if kind.is_symlink() {
                            moved.extend(reachable(fs::canonicalize(&path), &path)?);
                        }
                        next.push(path);
                    }
                }
                found = next;
            }
        }
        Ok(moved)
    }

    /// The name people know an app by.
    pub(crate) fn alias<'n>(&'n self, name: &'n str) -> &'n str {
        self.aliases.get(name).map_or(name, String::as_str)
    }

    /// A match for a rule that is not tied to a place, such as `folder`.
    pub(crate) fn named(&self, id: &str) -> Match {
        Match {
            rule: self.by_id[id],
            captures: Vec::new(),
            relocated: false,
        }
    }

    pub(crate) fn walk<'c>(&'c self, tree: &'c Tree, places: &'c Places, root: &Path) -> Walk<'c> {
        let mut active: Vec<Active> = (0..self.patterns.len())
            .map(|pattern| Active {
                pattern,
                depth: 0,
                captures: Vec::new(),
            })
            .collect();
        let root = root.to_string_lossy();
        for name in places.split(&root) {
            active = self.advance(&active, name);
        }
        Walk {
            catalog: self,
            tree,
            states: HashMap::from([(0, active)]),
        }
    }

    fn advance(&self, active: &[Active], name: &str) -> Vec<Active> {
        active
            .iter()
            .filter_map(|state| {
                let part = self.patterns[state.pattern].names.get(state.depth)?;
                let mut captures = state.captures.clone();
                matches(part, name, &mut captures).then_some(Active {
                    pattern: state.pattern,
                    depth: state.depth + 1,
                    captures,
                })
            })
            .collect()
    }

    fn best(&self, active: &[Active], file: bool) -> Option<Match> {
        let complete = || {
            active.iter().filter(|state| {
                let pattern = &self.patterns[state.pattern];
                pattern.names.len() == state.depth && self.rules[pattern.rule].file == file
            })
        };
        // Whatever explains the folder best, something else may have been moved into it.
        let relocated = complete().any(|state| self.patterns[state.pattern].relocated);
        complete()
            .max_by_key(|state| self.patterns[state.pattern].weight)
            .map(|state| Match {
                rule: self.patterns[state.pattern].rule,
                captures: state.captures.clone(),
                relocated,
            })
    }

    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.by_id.get(id).map(|index| &self.rules[*index])
    }
}

/// Matches folders against path rules in tree order.
pub(crate) struct Walk<'c> {
    catalog: &'c Catalog,
    tree: &'c Tree,
    states: HashMap<u32, Vec<Active>>,
}
impl Walk<'_> {
    pub fn root(&self) -> Option<Match> {
        self.catalog.best(&self.states[&0], false)
    }
    /// Must be called for a folder's parent first.
    pub fn enter(&mut self, dir: u32) -> Option<Match> {
        let node = &self.tree.dirs[dir as usize];
        let state = self
            .catalog
            .advance(self.states.get(&node.parent)?, &node.name);
        let found = self.catalog.best(&state, false);
        if !state.is_empty() {
            self.states.insert(dir, state);
        }
        found
    }
    pub fn file(&self, dir: u32, name: &str) -> Option<Match> {
        self.catalog
            .best(&self.catalog.advance(self.states.get(&dir)?, name), true)
    }
    /// Recognises a folder by its contents.
    pub fn by_contents(&self, dir: u32) -> Option<Match> {
        let node = &self.tree.dirs[dir as usize];
        self.catalog.folders.iter().find_map(|folder| {
            let rule = &self.catalog.rules[folder.rule];
            let parent = &self.tree.dirs[node.parent as usize];
            let fits = matches(&folder.name, &node.name, &mut Vec::new())
                && (!rule.needs.iter().any(|need| need == STEAM) || in_steam(self.tree, parent))
                && rule.fits(node.markers, parent.markers);
            fits.then(|| {
                let mut found = Match {
                    rule: folder.rule,
                    captures: Vec::new(),
                    relocated: false,
                };
                found.set("name", node.name.to_string());
                found.set("project", project(self.tree, dir));
                found
            })
        })
    }
}

fn marker(name: &str) -> Option<u16> {
    Some(match name {
        "git" => markers::GIT,
        "node" => markers::NODE,
        "node-installed" => markers::NODE_INSTALLED,
        "venv" => markers::VENV,
        "cache-tag" => markers::CACHE_TAG,
        "dotnet" => markers::DOTNET,
        "dotnet-assets" => markers::DOTNET_ASSETS,
        "rustc" => markers::RUSTC,
        "swift" => markers::SWIFT,
        _ => return None,
    })
}
const STEAM: &str = "parent:steam-common";
fn known_need(need: &str) -> bool {
    need == STEAM
        || need.split('|').all(|need| {
            need.split_once(':').is_some_and(|(place, name)| {
                ["self", "parent"].contains(&place) && marker(name).is_some()
            })
        })
}
fn in_steam(tree: &Tree, parent: &Dir) -> bool {
    // The top folder of the drive has no parent.
    let library = tree.dirs.get(parent.parent as usize);
    parent.name.eq_ignore_ascii_case("common")
        && library.is_some_and(|library| library.name.eq_ignore_ascii_case("steamapps"))
}

impl Rule {
    /// Whether the rule recognises folders by what is in and around them, anywhere on the drive.
    pub fn by_contents(&self) -> bool {
        self.folder.is_some()
    }
    /// Whether a folder with these [`markers`] is what the rule describes. Must hold when the
    /// folder is scanned and again when it is cleared.
    pub fn fits(&self, own: u16, parent: u16) -> bool {
        // Tools can be told to build into the project itself.
        if self.clear.is_some() && own & markers::PROJECT != 0 {
            return false;
        }
        self.needs.iter().filter(|need| *need != STEAM).all(|need| {
            need.split('|').any(|need| match need.split_once(':') {
                Some(("self", name)) => marker(name).is_some_and(|marker| own & marker != 0),
                Some((_, name)) => marker(name).is_some_and(|marker| parent & marker != 0),
                None => false,
            })
        })
    }
}

/// Names that say nothing about the project.
const GENERIC: [&str; 7] = [
    "target",
    "node_modules",
    ".build",
    "obj",
    "DerivedData",
    ".venv",
    "venv",
];

/// The repository a folder is in. Without one, the closest name that means something.
fn project(tree: &Tree, dir: u32) -> String {
    let mut at = dir;
    while at != 0 {
        let node = &tree.dirs[at as usize];
        if node.markers & markers::GIT != 0 {
            return node.name.to_string();
        }
        at = node.parent;
    }
    let node = &tree.dirs[dir as usize];
    let named = if GENERIC.contains(&&*node.name) && node.parent != 0 {
        &tree.dirs[node.parent as usize]
    } else {
        node
    };
    named.name.to_string()
}

/// Fills in `~` and tokens. `None` when the token means nothing on this computer.
fn expand(path: &str, places: &Places) -> Option<String> {
    if let Some(rest) = path.strip_prefix('~') {
        return Some(format!("{}{rest}", places.home.to_string_lossy()));
    }
    if path.starts_with('%') {
        let (token, folder) = places
            .variables
            .iter()
            .find(|(token, _)| path.starts_with(token))?;
        return Some(format!(
            "{}{}",
            folder.to_string_lossy(),
            &path[token.len()..]
        ));
    }
    Some(path.into())
}

/// What a folder has under a name or a pattern for names.
fn entries(folder: &Path, name: &Name) -> Result<Vec<(PathBuf, fs::FileType)>> {
    if let [Part::Text(name)] = &name[..] {
        let path = folder.join(name);
        let found = reachable(fs::symlink_metadata(&path), &path)?;
        return Ok(found
            .map(|data| (path, data.file_type()))
            .into_iter()
            .collect());
    }
    let mut found = Vec::new();
    for entry in reachable(fs::read_dir(folder), folder)?
        .into_iter()
        .flatten()
    {
        let entry = entry.with_context(|| folder.display().to_string())?;
        if matches(name, &entry.file_name().to_string_lossy(), &mut Vec::new()) {
            let path = entry.path();
            // It can be gone by now.
            let kind = reachable(entry.file_type(), &path)?;
            found.extend(kind.map(|kind| (path, kind)));
        }
    }
    Ok(found)
}

/// `None` for what does not exist. Something that LitterBox may not look at could be a link that
/// works for others, so that is an error.
fn reachable<T>(result: io::Result<T>, path: &Path) -> Result<Option<T>> {
    use io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    let error = match result {
        Ok(found) => return Ok(Some(found)),
        Err(error) => error,
    };
    match error.kind() {
        NotADirectory | NotFound => Ok(None),
        PermissionDenied => {
            // macOS has another error for its privacy settings than for the permissions of a folder.
            const EPERM: i32 = 1;
            let private = cfg!(target_os = "macos") && error.raw_os_error() == Some(EPERM);
            let hint = if private {
                "Give LitterBox Full Disk Access in System Settings"
            } else {
                "Your account has no permission to open it"
            };
            bail!(
                "LitterBox cannot look for moved folders in {}. {hint}",
                path.display()
            )
        }
        _ => Err(error).with_context(|| path.display().to_string()),
    }
}

/// Where a known folder really is when it was moved elsewhere and replaced by a symlink.
fn relocated(path: &str) -> Option<String> {
    let fixed = path
        .find(['*', '{'])
        .map_or(path.len(), |at| path[..at].rfind('/').unwrap_or(at));
    let (fixed, rest) = path.split_at(fixed);
    let real = std::fs::canonicalize(fixed).ok()?;
    let real = real.to_string_lossy();
    let real = real.strip_prefix(r"\\?\").unwrap_or(&real);
    let plain = |path: &str| path.replace('\\', "/").to_lowercase();
    (plain(real) != plain(fixed)).then(|| format!("{real}{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_explains_itself() {
        let mac = Places {
            home: "/Users/me".into(),
            variables: Vec::new(),
            windows: false,
        };
        for rule in Catalog::load(&mac).unwrap().rules {
            let id = &rule.id;
            assert!(
                rule.path.is_some() != rule.folder.is_some() || ["folder", "root"].contains(&&**id),
                "{id}"
            );
            let clearable = matches!(rule.safety, Safety::Safe | Safety::Check);
            assert_eq!(
                rule.clear.is_some(),
                clearable,
                "{id}: only safe and check items can be cleared"
            );
            assert_eq!(
                rule.effect.is_some(),
                clearable,
                "{id}: say what clearing it does"
            );
            if rule.safety == Safety::Check {
                assert_eq!(
                    rule.clear,
                    Some(Clear::Trash),
                    "{id}: uncertain items must stay recoverable"
                );
            }
        }
    }

    #[test]
    fn names_match_with_wildcards() {
        let check = |pattern: &str, name: &str| {
            let mut captures = Vec::new();
            matches(&parse_name(pattern), name, &mut captures).then_some(captures)
        };
        assert!(check("state*.sqlite*", "statev2.sqlite").is_some());
        assert!(check("state*.sqlite*", "STATEv2.sqlite-wal").is_some());
        assert!(check("state*.sqlite*", "settings.json").is_none());
        assert_eq!(
            check("{app}.app", "Ünï.app").unwrap(),
            [("app".into(), "Ünï".into())]
        );
        assert_eq!(
            check("{app}.ShipIt", "a.ShipIt.ShipIt").unwrap()[0].1,
            "a.ShipIt"
        );
    }
}
