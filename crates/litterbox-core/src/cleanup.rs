//! Clears items that the catalog says can be cleared.
use crate::{
    catalog::{Clear, Safety},
    places::Places,
    report::{Item, Knowledge, View, is_recent},
    scan::{self, Options, Progress},
    trash,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    pub path: String,
    pub title: String,
    /// Bytes freed, or moved to the Trash.
    pub freed: u64,
    pub error: Option<String>,
}

struct Program {
    name: String,
    /// The program file and the files named on its command line.
    files: Vec<String>,
}

/// What is running, for items that must not be cleared under a program.
pub struct Running(Vec<Program>);
impl Running {
    pub fn now() -> Result<Self> {
        let mut system = System::new().context("Cannot list the running programs")?;
        let details = ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always);
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, details);
        let programs = system.processes().values().map(|process| {
            let folder = process.cwd().unwrap_or(Path::new(""));
            let named = process.cmd().iter().map(|argument| folder.join(argument));
            let files = process
                .exe()
                .map(Path::to_path_buf)
                .into_iter()
                .chain(named);
            Program {
                name: process
                    .name()
                    .to_string_lossy()
                    .trim_end_matches(".exe")
                    .into(),
                files: files
                    .map(|file| file.to_string_lossy().into_owned())
                    .collect(),
            }
        });
        Ok(Self(programs.collect()))
    }

    /// Why the item cannot be cleared right now.
    pub fn blocking(&self, item: &Item) -> Option<String> {
        let uses =
            |program: &&Program| program.files.iter().any(|file| is_inside(file, &item.path));
        if let Some(program) = self.0.iter().find(uses) {
            return Some(format!(
                "{} is running from this folder. Close it first",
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
        .filter(|item| item.clear.is_some())
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.freeable));
    items
}

/// Clears the items at `paths`, calling `done` after each one. Paths inside another one are
/// left out, because they go with it.
pub fn clear(
    view: &View,
    paths: &[String],
    knowledge: &Knowledge,
    mut done: impl FnMut(&Outcome),
) -> Result<Vec<Outcome>> {
    let running = Running::now()?;
    let mut outcomes = Vec::new();
    for path in paths
        .iter()
        .filter(|path| !paths.iter().any(|other| is_inside(path, other)))
    {
        let item = view.item(path);
        let result = item
            .context("LitterBox does not know how to clear this")
            .and_then(|item| clear_one(item, &running, knowledge));
        let (freed, error) = match result {
            Ok(Cleared { freed, problem }) => (freed, problem),
            Err(error) => (0, Some(format!("{error:#}"))),
        };
        let title = item.map_or(path.clone(), |item| {
            format!("{}: {}", item.owner, item.title)
        });
        let outcome = Outcome {
            path: path.clone(),
            title,
            freed,
            error,
        };
        done(&outcome);
        outcomes.push(outcome);
    }
    Ok(outcomes)
}

fn is_inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with(['/', '\\']))
}

struct Cleared {
    freed: u64,
    /// Something could not be removed, although the rest was.
    problem: Option<String>,
}

fn clear_one(item: &Item, running: &Running, knowledge: &Knowledge) -> Result<Cleared> {
    let clear = item
        .clear
        .as_ref()
        .context("LitterBox does not know how to clear this")?;
    ensure!(
        matches!(item.safety, Safety::Safe | Safety::Check),
        "This is not safe to clear"
    );
    if let Some(reason) = running.blocking(item) {
        anyhow::bail!(reason);
    }
    let path = Path::new(&item.path);
    ensure!(
        is_plain_folder(path)?,
        "This is no longer the folder that was scanned. Scan again"
    );
    let before = measure(path)?;
    let rule = knowledge
        .catalog
        .rules
        .iter()
        .find(|rule| rule.id == item.rule);
    let rule = rule.context("LitterBox does not know how to clear this")?;
    ensure!(
        item.recent || !is_recent(rule, before.modified, crate::now()),
        "Something in it changed since the scan, so it may be in use. Scan again"
    );
    let mut problem = None;
    match clear {
        Clear::Trash => {
            trash::put(path)?;
            return Ok(Cleared {
                freed: before.freeable,
                problem,
            });
        }
        Clear::Delete => fs::remove_dir_all(path).context("Cannot delete everything in it")?,
        Clear::Contents => problem = empty(path)?,
        Clear::Command(command) => run(command, &knowledge.places)?,
    }
    let left = if path.exists() {
        measure(path)?.freeable
    } else {
        0
    };
    Ok(Cleared {
        freed: before.freeable.saturating_sub(left),
        problem,
    })
}

/// Guards against a folder that became a link to somewhere else after the scan.
fn is_plain_folder(path: &Path) -> Result<bool> {
    if !fs::symlink_metadata(path)
        .context("It is already gone")?
        .is_dir()
    {
        return Ok(false);
    }
    let real = fs::canonicalize(path)?;
    let plain = |path: &Path| {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .trim_end_matches(['/', '\\'])
            .to_lowercase()
    };
    Ok(plain(&real) == plain(path))
}

struct Measured {
    freeable: u64,
    modified: i64,
}
fn measure(path: &Path) -> Result<Measured> {
    let options = Options {
        root: path,
        background: false,
        private: &[],
        extra: &[],
    };
    let tree = scan::scan(&options, &Progress::default())?;
    Ok(Measured {
        freeable: tree.dirs[0].freeable,
        modified: tree.dirs[0].modified,
    })
}

/// Deletes as much as possible and describes what was left.
fn empty(folder: &Path) -> Result<Option<String>> {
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
    Ok(first.map(|first| match failed {
        1 => format!("Could not remove {first}"),
        _ => format!("Could not remove {failed} items. The first was {first}"),
    }))
}

fn run(command: &[String], places: &Places) -> Result<()> {
    let [program, arguments @ ..] = command else {
        anyhow::bail!("The cleanup command is empty")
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
    let search: OsString = std::env::join_paths(std::env::split_paths(&inherited).chain(usual))?;
    let found = which::which_in(program, Some(&search), &places.home)
        .with_context(|| format!("Cannot find {program}, which has to clear this itself"))?;
    let output = Command::new(found)
        .args(arguments)
        .env("PATH", &search)
        // Outside any project, so project settings do not apply.
        .current_dir(&places.home)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Cannot run {program}"))?;
    ensure!(
        output.status.success(),
        "{} failed: {}",
        command.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Kind;

    fn item(path: &Path, rule: &str, clear: Clear) -> Item {
        Item {
            path: path.to_string_lossy().into_owned(),
            rule: rule.into(),
            group: String::new(),
            owner: String::new(),
            title: String::new(),
            kind: Kind::Cache,
            safety: Safety::Safe,
            what: String::new(),
            effect: None,
            tip: None,
            size: 0,
            total: 0,
            freeable: 0,
            modified: 0,
            clear: Some(clear),
            running: Vec::new(),
            recent: false,
            suggested: true,
            note: None,
            dir: None,
        }
    }
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap().join("cache");
        fs::create_dir_all(path.join("inner")).unwrap();
        fs::write(path.join("inner/file"), vec![1; 100_000]).unwrap();
        (temp, path)
    }

    #[test]
    fn empties_a_cache_but_keeps_the_folder() {
        let (_temp, path) = folder();
        let running = Running(Vec::new());
        let cleared = clear_one(
            &item(&path, "npm.cache", Clear::Contents),
            &running,
            &crate::report::tests::mac(),
        )
        .unwrap();
        assert!(cleared.freed >= 100_000 && cleared.problem.is_none());
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    }

    #[test]
    fn refuses_what_is_in_use_or_protected() {
        let (_temp, path) = folder();
        let knowledge = crate::report::tests::mac();
        let refuse = |item: &Item, running: &[&str]| {
            let program = |name: &&str| Program {
                name: name.rsplit('/').next().unwrap_or(name).into(),
                files: vec![name.to_string()],
            };
            let running = Running(running.iter().map(program).collect());
            clear_one(item, &running, &knowledge)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default()
        };
        // Changed after a scan that had found it untouched for weeks.
        assert!(
            refuse(&item(&path, "build.cargo", Clear::Delete), &[])
                .contains("changed since the scan")
        );
        let mut blocked = item(&path, "npm.cache", Clear::Contents);
        blocked.running = vec!["Xcode".into()];
        assert_eq!(refuse(&blocked, &["xcode"]), "Close Xcode first");
        let tool = path.join("tool").to_string_lossy().replace('\\', "/");
        let mut used = item(&path, "npm.cache", Clear::Contents);
        used.path = used.path.replace('\\', "/");
        assert!(refuse(&used, &[&tool]).contains("is running from this folder"));
        let mut kept = item(&path, "npm.cache", Clear::Contents);
        kept.safety = Safety::Keep;
        assert_eq!(refuse(&kept, &[]), "This is not safe to clear");
        assert!(path.join("inner/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_a_link_that_replaced_the_folder() {
        let (temp, path) = folder();
        let link = temp.path().canonicalize().unwrap().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        for target in [link.clone(), link.join("inner")] {
            let item = item(&target, "npm.cache", Clear::Contents);
            assert!(clear_one(&item, &Running(Vec::new()), &crate::report::tests::mac()).is_err());
        }
        assert!(path.join("inner/file").exists());
    }

    #[test]
    fn knows_which_paths_are_inside_another() {
        assert!(is_inside("/a/b/c", "/a/b") && is_inside(r"C:\a\b", r"C:\a"));
        assert!(!is_inside("/a/bc", "/a/b") && !is_inside("/a/b", "/a/b"));
    }
}
