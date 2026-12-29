//! Clears items that the catalog says can be cleared.
//!
//! A scan can be hours old. What it found decides what LitterBox offers, but right before
//! something is removed it must still be recognisable as what was offered.
use crate::{
    catalog::{Catalog, Clear, Rule, Safety},
    identity,
    places::{Places, familiar},
    report::{Item, Knowledge, View, is_recent},
    scan::{self, Gap, Options, Progress, Tree, markers},
    settings::Settings,
    trash,
    volumes::{self, Volume},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Items that free less only add noise.
const SMALLEST: u64 = 1_000_000;

/// An item somebody looked at and chose to clear.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub path: String,
    /// What it was at that moment, and which folder.
    pub rule: String,
    pub identity: Option<String>,
    /// Whether it was shown as used recently. A choice made before that does not cover it.
    pub recent: bool,
}
impl From<&Item> for Choice {
    fn from(item: &Item) -> Self {
        Self {
            path: item.path.clone(),
            rule: item.rule.clone(),
            identity: item.identity.clone(),
            recent: item.recent,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Outcome {
    pub path: String,
    pub title: String,
    pub freed: u64,
    /// Moved to the Trash, where it still uses space.
    pub trashed: u64,
    /// What went wrong. Part of the item may be gone anyway.
    pub error: Option<String>,
}
impl Outcome {
    pub fn failed(path: &str, title: &str, error: &anyhow::Error) -> Self {
        Self {
            path: path.into(),
            title: title.into(),
            error: Some(format!("{error:#}")),
            ..Self::default()
        }
    }
}

struct Program {
    name: String,
    /// The program file, its current folder and the files named on its command line.
    files: Vec<String>,
}

/// What is running, for items that must not be cleared under a program.
pub struct Running(Vec<Program>);
impl Running {
    pub fn now() -> Result<Self> {
        Self::seen_by(Pid::from_u32(std::process::id()))
    }

    /// `own` and the programs that started it name the folder because they are clearing it, so
    /// their command lines do not count.
    fn seen_by(own: Pid) -> Result<Self> {
        let mut system = System::new().context("Cannot list the running programs")?;
        let details = ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always);
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, details);
        let mut callers = vec![own];
        while let Some(parent) = callers
            .last()
            .and_then(|caller| system.process(*caller)?.parent())
            // A number can be used again, which could make this a circle.
            .filter(|parent| !callers.contains(parent))
        {
            callers.push(parent);
        }
        let programs = system.processes().values().map(|process| {
            let folder = process.cwd().unwrap_or(Path::new(""));
            let arguments = if callers.contains(&process.pid()) {
                &[]
            } else {
                process.cmd()
            };
            let named = arguments.iter().map(|argument| folder.join(argument));
            let files = [process.exe(), process.cwd()]
                .into_iter()
                .flatten()
                .map(Path::to_path_buf)
                .chain(named);
            Program {
                name: process
                    .name()
                    .to_string_lossy()
                    .trim_end_matches(".exe")
                    .into(),
                files: files
                    .map(|file| file.to_string_lossy().to_lowercase())
                    .collect(),
            }
        });
        Ok(Self(programs.collect()))
    }

    /// Why the item cannot be cleared right now.
    pub fn blocking(&self, item: &Item) -> Option<String> {
        let folder = item.path.to_lowercase();
        let uses = |program: &&Program| {
            let mut files = program.files.iter();
            files.any(|file| *file == folder || is_inside(file, &folder))
        };
        if let Some(program) = self.0.iter().find(uses) {
            return Some(format!(
                "{} is using this folder. Close it first",
                program.name
            ));
        }
        let named = |name: &&String| {
            self.0
                .iter()
                .any(|program| program.name.eq_ignore_ascii_case(name))
        };
        item.running
            .iter()
            .find(named)
            .map(|name| format!("Close {name} first"))
    }
}

/// Everything that can be cleared, largest first.
pub fn wins(view: &View) -> Vec<&Item> {
    let mut items: Vec<&Item> = view
        .report
        .items
        .iter()
        .filter(|item| item.clear.is_some() && item.freeable >= SMALLEST)
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.freeable));
    items
}

/// Whether an agent may clear these items without a person.
pub fn agent_may_clear(settings: &Settings, items: &[&Item]) -> Result<()> {
    ensure!(
        settings.agents_may_clean,
        "Clearing from the command line is off in the app's settings. Use `litterbox open --select <paths>` to tick the items in the app for a person to clear"
    );
    if let Some(item) = items.iter().find(|item| !item.suggested) {
        bail!(
            "{} needs a person to check it first. Use `litterbox open --select` instead",
            item.path
        );
    }
    Ok(())
}

/// Clears what was chosen, calling `done` after each item. Items inside another one are left
/// out, because they go with it.
pub fn clear(
    view: &View,
    choices: &[Choice],
    knowledge: &Knowledge,
    mut done: impl FnMut(&Outcome),
) -> Vec<Outcome> {
    let mut outcomes = Vec::new();
    for choice in choices.iter().filter(|choice| {
        !choices
            .iter()
            .any(|other| is_inside(&choice.path, &other.path))
    }) {
        let item = view.item(&choice.path);
        let title = item.map_or(choice.path.clone(), |item| {
            format!("{}: {}", item.owner, item.title)
        });
        let outcome = item
            .filter(|item| Choice::from(*item) == *choice)
            .context("A newer scan found something else here. Look at the list again")
            .and_then(|item| {
                let volume = connected(&view.snapshot.volume)?;
                clear_one(item, &volume, Running::now, knowledge)
            })
            .map(|cleared| Outcome {
                path: choice.path.clone(),
                title: title.clone(),
                ..cleared
            })
            .unwrap_or_else(|error| Outcome::failed(&choice.path, &title, &error));
        done(&outcome);
        outcomes.push(outcome);
    }
    outcomes
}

/// The drive, if it still is where it was during the scan.
fn connected(scanned: &Volume) -> Result<Volume> {
    volumes::list()?
        .into_iter()
        .find(|volume| (&volume.id, &volume.mount) == (&scanned.id, &scanned.mount))
        .with_context(|| format!("{} is no longer connected", scanned.name))
}

fn is_inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with(['/', '\\']))
}

/// Clears an item. An error means that nothing was touched.
fn clear_one(
    item: &Item,
    volume: &Volume,
    running: impl Fn() -> Result<Running>,
    knowledge: &Knowledge,
) -> Result<Outcome> {
    let clear = item
        .clear
        .as_ref()
        .context("LitterBox does not know how to clear this")?;
    ensure!(
        matches!(item.safety, Safety::Safe | Safety::Check),
        "This is not safe to clear"
    );
    let path = Path::new(&item.path);
    ensure_same(item, volume)?;
    let tree = inspect(path)?;
    recognise(item, &tree, knowledge)?;
    // Looking through a big folder takes a while, so these come last.
    if let Some(reason) = running()?.blocking(item) {
        bail!(reason);
    }
    ensure_same(item, volume)?;

    let before = tree.dirs[0].freeable;
    let result = match clear {
        Clear::Trash => {
            trash::put(path, tree.dirs[0].size)?;
            return Ok(Outcome {
                trashed: before,
                ..Outcome::default()
            });
        }
        Clear::Delete => fs::remove_dir_all(path).context("Cannot delete everything in it"),
        Clear::Contents => empty(path),
        Clear::Command(command) => run(command, path, &knowledge.places),
    };
    let left = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(0),
        _ => scan_folder(path).map(|tree| tree.dirs[0].freeable),
    };
    let (freed, unknown) = match left {
        // Windows cannot tell a small scan that a file has another name elsewhere, but the scan
        // of the whole drive knew.
        Ok(left) => (before.saturating_sub(left).min(item.freeable), None),
        Err(error) => (0, Some(error.context("Cannot tell how much it freed"))),
    };
    Ok(Outcome {
        freed,
        error: result.err().or(unknown).map(|error| format!("{error:#}")),
        ..Outcome::default()
    })
}

const CHANGED: &str = "This is no longer the folder that was scanned. Scan again";

/// Refuses anything but the very folder that was scanned.
fn ensure_same(item: &Item, volume: &Volume) -> Result<()> {
    let path = Path::new(&item.path);
    ensure_plain(path)?;
    ensure!(item.identity == Some(identity::of(volume, path)?), CHANGED);
    Ok(())
}

/// The same text for every way to write a path.
fn plain(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .trim_end_matches(['/', '\\'])
        .to_lowercase()
}

/// Refuses links, and folders that are reached through one. A link can lead to anything.
pub(crate) fn ensure_plain(path: &Path) -> Result<()> {
    let kind = fs::symlink_metadata(path).context("It is already gone")?;
    ensure!(kind.is_dir(), CHANGED);
    ensure!(plain(&fs::canonicalize(path)?) == plain(path), CHANGED);
    Ok(())
}

fn scan_folder(path: &Path) -> Result<Tree> {
    let options = Options {
        root: path,
        background: false,
        private: &[],
        extra: &[],
    };
    scan::scan(&options, &Progress::default())
}

/// Everything in a folder. Refuses when a part cannot be seen or is stored elsewhere, because
/// deleting the folder would reach into it.
pub(crate) fn inspect(path: &Path) -> Result<Tree> {
    let tree = scan_folder(path)?;
    let unseen = tree.dirs.iter().enumerate().find_map(|(index, dir)| {
        let reason = match dir.gap.as_ref()? {
            Gap::Elsewhere => "is on another drive or only in the cloud".into(),
            Gap::Denied | Gap::Private => "cannot be read".into(),
            Gap::Failed(error) => format!("cannot be read ({error})"),
        };
        Some(format!("{} {reason}", tree.path(index as u32).display()))
    });
    match unseen {
        Some(unseen) => bail!("LitterBox leaves it alone, because {unseen}"),
        None => Ok(tree),
    }
}

/// Checks that a folder still is what the scan said it is, and that nothing in it must stay.
fn recognise(item: &Item, tree: &Tree, knowledge: &Knowledge) -> Result<()> {
    let catalog = Catalog::load(&knowledge.places)?;
    let own = plain(Path::new(&item.path));
    for moved in catalog.moved(&knowledge.places)? {
        let place = plain(&moved);
        ensure!(
            place != own && !is_inside(&place, &own),
            "LitterBox leaves it alone, because {} was moved here from its usual place",
            moved.display()
        );
    }
    let rule = catalog
        .rule(&item.rule)
        .context("LitterBox does not know how to clear this")?;
    if rule.by_contents() {
        let parent = Path::new(&item.path).parent().context("It is a drive")?;
        ensure!(
            rule.fits(tree.dirs[0].markers, markers::within(parent)?),
            "This no longer looks like {}. Scan again",
            item.group
        );
    }
    if let Some((kept, reason)) = must_stay(item, rule, tree, &catalog, &knowledge.places) {
        bail!(
            "LitterBox leaves it alone, because {} {reason}",
            tree.path(kept).display()
        );
    }
    ensure!(
        item.recent || !is_recent(rule, tree.dirs[0].modified, crate::now()),
        "Something in it changed since the scan, so it may be in use. Scan again"
    );
    Ok(())
}

/// Something in the folder that does not belong to its owner, however small it is. Folder 0 is the
/// item itself.
fn must_stay(
    item: &Item,
    rule: &Rule,
    tree: &Tree,
    catalog: &Catalog,
    places: &Places,
) -> Option<(u32, &'static str)> {
    let mut walk = catalog.walk(tree, places, &familiar(&tree.root));
    (0..tree.dirs.len() as u32).find_map(|dir| {
        let known = if dir == 0 {
            walk.root()
        } else {
            walk.enter(dir)
        };
        let known = known.map(|known| &catalog.rules[known.rule]);
        let expected = (!rule.by_contents()).then_some(&rule.id);
        if dir == 0 && known.map(|known| &known.id) != expected {
            return Some((dir, "is something else now"));
        }
        // What goes to the Trash can be put back.
        if item.clear == Some(Clear::Trash) {
            return None;
        }
        if may_be_work(rule, tree, 0, dir) {
            return Some((dir, "may hold somebody's work"));
        }
        known
            .is_some_and(|known| dir != 0 && known.safety != Safety::Safe)
            .then_some((dir, "has to stay"))
    })
}

/// Whether a folder in an item could be something that its owner did not make. `top` is the folder
/// of the item.
pub(crate) fn may_be_work(rule: &Rule, tree: &Tree, top: u32, dir: u32) -> bool {
    let found = tree.dirs[dir as usize].markers;
    if found & markers::BARE_GIT == markers::BARE_GIT && !is_mirror(rule, tree, top, dir) {
        return true;
    }
    // Downloaded packages are full of project files.
    let work = found
        & if rule.by_contents() {
            markers::PROJECT
        } else {
            markers::REPOSITORY
        };
    work != 0 && (work != markers::GIT || !is_placeholder(&tree.path(dir)))
}

fn is_mirror(rule: &Rule, tree: &Tree, top: u32, dir: u32) -> bool {
    let Some(mirrors) = &rule.mirrors else {
        return false;
    };
    let mut at = tree.dirs[dir as usize].parent;
    for name in mirrors.rsplit('/') {
        if at == top || *tree.dirs[at as usize].name != *name {
            return false;
        }
        at = tree.dirs[at as usize].parent;
    }
    at == top && dir != top
}

/// uv puts an empty `.git` file in its cache, so that other tools do not look further up.
fn is_placeholder(folder: &Path) -> bool {
    fs::symlink_metadata(folder.join(".git")).is_ok_and(|data| data.is_file() && data.len() == 0)
}

/// Deletes as much as possible and describes what was left.
fn empty(folder: &Path) -> Result<()> {
    let mut failed = 0;
    let mut first = None;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let result = if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(error) = result {
            failed += 1;
            first.get_or_insert_with(|| format!("{}: {error}", path.display()));
        }
    }
    match (first, failed) {
        (None, _) => Ok(()),
        (Some(first), 1) => bail!("Could not remove {first}"),
        (Some(first), _) => bail!("Could not remove {failed} items. The first was {first}"),
    }
}

/// Runs an owner's cleanup command. `{path}` is the folder to clear, so the owner's own settings
/// cannot point the command at another one, and `NAME=value` in front sets a variable.
fn run(command: &[String], path: &Path, places: &Places) -> Result<()> {
    let filled: Vec<String> = command
        .iter()
        .map(|part| part.replace("{path}", &path.to_string_lossy()))
        .collect();
    let variables: Vec<(&str, &str)> = filled
        .iter()
        .map_while(|part| part.split_once('='))
        .collect();
    let [program, arguments @ ..] = &filled[variables.len()..] else {
        bail!("The cleanup command is empty")
    };
    // Apps do not inherit the PATH that a terminal has.
    let usual: [PathBuf; 7] = [
        places.home.join(".local/bin"),
        places.home.join(".cargo/bin"),
        places.home.join("Library/pnpm"),
        places.home.join(".local/share/fnm/aliases/default/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/local/go/bin".into(),
    ];
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let search = std::env::join_paths(std::env::split_paths(&inherited).chain(usual))?;
    let found = which::which_in(program, Some(&search), &places.home)
        .with_context(|| format!("Cannot find {program}, which has to clear this itself"))?;
    let output = Command::new(found)
        .args(arguments)
        .env("PATH", &search)
        .envs(variables)
        // Outside any project, so project settings do not apply.
        .current_dir(&places.home)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Cannot run {program}"))?;
    ensure!(
        output.status.success(),
        "{} failed: {}",
        filled.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::Kind, report::tests::mac};

    /// The rule for the folder that [`folder`] makes, and what that is in.
    const CACHE: &str = if cfg!(windows) {
        "npm.cache.windows"
    } else {
        "npm.cache"
    };
    const PARENT: &str = if cfg!(windows) { "npm-cache" } else { ".npm" };

    fn item(path: &Path, rule: &str, clear: Clear) -> Item {
        Item {
            path: path.to_string_lossy().into_owned(),
            identity: identity::of(&drive(), path).ok(),
            rule: rule.into(),
            group: "a cache".into(),
            owner: String::new(),
            title: String::new(),
            kind: Kind::Cache,
            safety: Safety::Safe,
            what: String::new(),
            effect: None,
            tip: None,
            size: 0,
            total: 0,
            freeable: u64::MAX,
            modified: 0,
            clear: Some(clear),
            running: Vec::new(),
            recent: false,
            suggested: true,
            note: None,
            dir: None,
        }
    }
    fn drive() -> Volume {
        let volumes = volumes::list().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        let temp = temp.to_string_lossy();
        let temp = temp.trim_start_matches(r"\\?\");
        volumes::containing(&volumes, temp).unwrap().clone()
    }
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().canonicalize().unwrap();
        let real = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        let path = real.join(PARENT).join("_cacache");
        fs::create_dir_all(path.join("inner")).unwrap();
        fs::write(path.join("inner/file"), vec![1; 100_000]).unwrap();
        (temp, path)
    }
    /// Clears while nothing or only the given programs run.
    fn attempt(item: &Item, running: &[(&str, &str)]) -> Result<Outcome> {
        let running = || {
            let programs = running.iter().map(|(name, file)| Program {
                name: (*name).into(),
                files: vec![file.to_lowercase()],
            });
            Ok(Running(programs.collect()))
        };
        clear_one(item, &drive(), running, &at_home(&item.path))
    }
    /// What LitterBox knows when a folder like the one that [`folder`] makes is npm's cache.
    fn at_home(path: &str) -> Knowledge {
        let home = Path::new(path).ancestors().nth(2).unwrap();
        let places = Places {
            home: home.into(),
            variables: vec![("%LOCALAPPDATA%", home.into())],
            windows: cfg!(windows),
        };
        Knowledge {
            catalog: Catalog::load(&places).unwrap(),
            places,
            ..mac()
        }
    }
    fn refusal(item: &Item, running: &[(&str, &str)]) -> String {
        format!("{:#}", attempt(item, running).unwrap_err())
    }

    #[test]
    fn empties_a_cache_but_keeps_the_folder() {
        let (_temp, path) = folder();
        let cleared = attempt(&item(&path, CACHE, Clear::Contents), &[]).unwrap();
        assert!(cleared.freed >= 100_000 && cleared.error.is_none());
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    }

    #[test]
    fn deletes_build_output_only_while_it_looks_like_it() {
        let (_temp, cache) = folder();
        let path = cache.with_file_name("target");
        fs::rename(&cache, &path).unwrap();
        let mut build = item(&path, "build.cargo", Clear::Delete);
        // The files are new, which only a person can decide to ignore.
        build.recent = true;
        let write = |name: &str| fs::write(path.join(name), "").unwrap();
        write(".rustc_info.json");
        assert!(refusal(&build, &[]).contains("no longer looks like"));
        write("CACHEDIR.TAG");
        write("Cargo.toml");
        assert!(
            refusal(&build, &[]).contains("no longer looks like"),
            "a project that is built into its own folder"
        );
        fs::remove_file(path.join("Cargo.toml")).unwrap();
        fs::create_dir_all(path.join("inner/copy/.git")).unwrap();
        assert!(refusal(&build, &[]).contains("somebody's work"));
        fs::remove_dir_all(path.join("inner/copy")).unwrap();
        for project in [
            "cargo.toml",
            "Demo.vbproj",
            "deno.jsonc",
            "build.zig",
            ".hg",
        ] {
            let project = Path::new("inner").join(project);
            fs::write(path.join(&project), "").unwrap();
            assert!(refusal(&build, &[]).contains("somebody's work"));
            fs::remove_file(path.join(&project)).unwrap();
        }
        build.recent = false;
        assert!(refusal(&build, &[]).contains("changed since the scan"));
        build.recent = true;
        assert!(attempt(&build, &[]).unwrap().error.is_none());
        assert!(!path.exists());
    }

    #[test]
    fn never_clears_another_folder_that_took_its_place() {
        let (_temp, path) = folder();
        let cache = item(&path, CACHE, Clear::Contents);
        fs::rename(&path, path.with_file_name("moved")).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("thesis.txt"), "x").unwrap();
        assert_eq!(refusal(&cache, &[]), CHANGED);
        let mut elsewhere = item(&path, CACHE, Clear::Contents);
        elsewhere.identity = elsewhere.identity.map(|own| format!("other{own}"));
        assert_eq!(refusal(&elsewhere, &[]), CHANGED);
        assert!(path.join("thesis.txt").exists());
    }

    #[test]
    fn keeps_repositories_in_caches() {
        let (_temp, path) = folder();
        let cache = item(&path, CACHE, Clear::Contents);
        for repository in [".GIT", "inner/.GIT", "inner/.svn"] {
            let repository = path.join(repository);
            fs::create_dir(&repository).unwrap();
            assert!(refusal(&cache, &[]).contains("somebody's work"));
            fs::remove_dir(&repository).unwrap();
        }
        for part in ["objects", "refs"] {
            fs::create_dir(path.join("inner").join(part)).unwrap();
        }
        fs::write(path.join("inner/HEAD"), "").unwrap();
        assert!(refusal(&cache, &[]).contains("somebody's work"));
        fs::remove_file(path.join("inner/HEAD")).unwrap();
        // Like the one that uv makes.
        fs::write(path.join("inner/.git"), "").unwrap();
        assert!(attempt(&cache, &[]).unwrap().error.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_known_folders_that_were_moved_into_a_cache() {
        let (_temp, path) = folder();
        let cache = item(&path, CACHE, Clear::Contents);
        let home = path.ancestors().nth(2).unwrap();
        for (link, target) in [
            (".cargo/registry", path.join("inner")),
            (".codex", path.clone()),
            (".t3/worktrees/demo", path.join("inner")),
            (".t3/worktrees/demo/development", path.join("inner")),
            (
                "Library/Application Support/Editor",
                path.join("inner/file"),
            ),
            ("Pictures/Old.photoslibrary", path.join("inner")),
        ] {
            let link = home.join(link);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(target, &link).unwrap();
            let reason = refusal(&cache, &[]);
            assert!(reason.contains("was moved here"), "{reason}");
            let trash = item(&path, CACHE, Clear::Trash);
            assert!(refusal(&trash, &[]).contains("was moved here"));
            fs::remove_file(link).unwrap();
        }
        assert!(attempt(&cache, &[]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_everything_when_a_link_could_be_hidden() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (_temp, path) = folder();
        let cache = item(&path, CACHE, Clear::Contents);
        let hidden = path.ancestors().nth(2).unwrap().join(".t3/worktrees");
        fs::create_dir_all(&hidden).unwrap();
        symlink(path.join("inner"), hidden.join("demo")).unwrap();
        // At first, the link works for programs that know its name.
        for (closed, mode) in [(&*hidden, 0o311), (hidden.parent().unwrap(), 0o600)] {
            fs::set_permissions(closed, fs::Permissions::from_mode(mode)).unwrap();
            let reason = refusal(&cache, &[]);
            fs::set_permissions(closed, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(reason.contains("cannot look"), "{reason}");
        }
        assert!(path.join("inner/file").exists());
    }

    #[test]
    fn a_choice_does_not_cover_later_use() {
        let (_temp, path) = folder();
        let old = item(&path, CACHE, Clear::Contents);
        let used = Item {
            recent: true,
            ..old.clone()
        };
        assert!(Choice::from(&old) != Choice::from(&used));
    }

    #[cfg(unix)]
    #[test]
    fn only_other_programs_block_a_folder_by_naming_it() {
        let (_temp, path) = folder();
        let mut reader = Command::new("tail")
            .args(["-f".as_ref(), path.join("inner/file").as_os_str()])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let item = item(&path, CACHE, Clear::Contents);
        let own = Running::now().unwrap().blocking(&item);
        let its = Running::seen_by(Pid::from_u32(reader.id())).unwrap();
        reader.kill().unwrap();
        reader.wait().unwrap();
        assert!(own.is_some_and(|reason| reason.contains("tail")));
        assert_eq!(its.blocking(&item), None);
    }
    #[test]
    fn refuses_what_is_in_use_or_protected() {
        let (_temp, path) = folder();
        let mut blocked = item(&path, CACHE, Clear::Contents);
        blocked.running = vec!["Xcode".into()];
        assert_eq!(refusal(&blocked, &[("xcode", "/x")]), "Close Xcode first");
        let used = item(&path, CACHE, Clear::Contents);
        let tool = path.join("Tool");
        for place in [&path, &tool] {
            let running = [("tool", place.to_str().unwrap())];
            assert!(refusal(&used, &running).contains("tool is using this folder"));
        }
        let mut kept = item(&path, CACHE, Clear::Contents);
        kept.safety = Safety::Keep;
        assert_eq!(refusal(&kept, &[]), "This is not safe to clear");
        assert!(path.join("inner/file").exists());
    }

    #[test]
    fn agents_need_permission_and_only_get_what_is_suggested() {
        let suggested = item(Path::new("/x"), CACHE, Clear::Contents);
        let mut uncertain = suggested.clone();
        uncertain.suggested = false;
        let mut settings = Settings::default();
        assert!(agent_may_clear(&settings, &[&suggested]).is_err());
        settings.agents_may_clean = true;
        assert!(agent_may_clear(&settings, &[&suggested]).is_ok());
        assert!(agent_may_clear(&settings, &[&suggested, &uncertain]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_a_link_that_replaced_the_folder() {
        let (temp, path) = folder();
        let link = temp.path().canonicalize().unwrap().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        for target in [link.clone(), link.join("inner")] {
            assert!(attempt(&item(&target, CACHE, Clear::Contents), &[]).is_err());
        }
        assert!(path.join("inner/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn leaves_folders_alone_that_it_cannot_look_into() {
        use std::os::unix::fs::PermissionsExt;
        let (_temp, path) = folder();
        let lock = |mode| {
            let permissions = fs::Permissions::from_mode(mode);
            fs::set_permissions(path.join("inner"), permissions).unwrap();
        };
        lock(0o000);
        let reason = refusal(&item(&path, CACHE, Clear::Contents), &[]);
        lock(0o700);
        assert!(reason.contains("cannot be read"), "{reason}");
        assert!(path.join("inner/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn owner_commands_get_the_folder_and_variables() {
        let (_temp, path) = folder();
        let script = r#"[ "$TARGET" = "$0" ] && rm -r "$0/inner""#;
        let command = ["TARGET={path}", "sh", "-c", script, "{path}"];
        let command = Clear::Command(command.map(String::from).to_vec());
        let cleared = attempt(&item(&path, CACHE, command), &[]).unwrap();
        assert!(cleared.error.is_none(), "{:?}", cleared.error);
        assert!(cleared.freed >= 100_000 && !path.join("inner").exists());
        let failing = Clear::Command(vec!["false".into()]);
        let failed = attempt(&item(&path, CACHE, failing), &[]).unwrap();
        assert!(failed.error.unwrap().contains("false failed"));
    }

    #[test]
    fn knows_which_paths_are_inside_another() {
        assert!(is_inside("/a/b/c", "/a/b") && is_inside(r"C:\a\b", r"C:\a"));
        assert!(!is_inside("/a/bc", "/a/b") && !is_inside("/a/b", "/a/b"));
    }
}
