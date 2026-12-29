//! Installing a new version of the app: what was tried, and replacing the programs on Windows.
use crate::{now, store::Store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const FILE: &str = "update.json";
/// What an installation needs. On a Mac also the old version, until the new one runs.
pub const FOLDER: &str = "update";
pub const APP: &str = "litterbox-desktop.exe";
pub const COMMAND: &str = "litterbox.exe";
/// Quitting takes a moment.
const QUIT: Duration = Duration::from_secs(60);
const INSTALL: Duration = Duration::from_secs(180);
/// Slow computers check a new program for a while before it may start.
const STARTUP: Duration = Duration::from_secs(60);

/// The newest installation that was started. That version clears it once it runs, and until then the
/// old one is kept. Released versions rely on this, so it cannot change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub version: String,
    pub at: i64,
    pub error: Option<String>,
}

impl Attempt {
    pub fn load(store: &Store) -> Result<Option<Self>> {
        store.read(FILE)
    }
    pub fn start(store: &Store, version: &str) -> Result<()> {
        let attempt = Self {
            version: version.into(),
            at: now(),
            error: None,
        };
        store.write(FILE, &Some(attempt))
    }
    pub fn fail(store: &Store, error: &anyhow::Error) -> Result<()> {
        let attempt = Self::load(store)?.map(|attempt| Self {
            error: Some(format!("{error:#}")),
            ..attempt
        });
        store.write(FILE, &attempt)
    }
    pub fn clear(store: &Store) -> Result<()> {
        store.write(FILE, &None::<Self>)
    }
}

/// Removes what the last installation left, unless one is still going on.
pub fn tidy(store: &Store) -> Result<()> {
    let busy = store.try_busy()?;
    if busy.is_some() {
        remove_files(store)?;
    }
    Ok(())
}
pub fn remove_files(store: &Store) -> Result<()> {
    match fs::remove_dir_all(store.path(FOLDER)) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).context("Cannot remove the last update's files")
        }
        _ => Ok(()),
    }
}

/// Windows does not let anyone write to a program that runs.
pub fn runs(program: &Path) -> Result<bool> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    match fs::OpenOptions::new().write(true).open(program) {
        Ok(_) => Ok(false),
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(true),
        Err(error) => Err(error).with_context(|| format!("Cannot replace {}", program.display())),
    }
}

/// Installs a new version in `folder` after the app quit, and starts the app again whatever
/// happened. Without that, nobody would warn about a full drive any more. This runs from a copy of
/// the command line program outside of `folder`.
pub fn finish(store: &Store, folder: &Path, setup: &Path, window: bool) -> Result<()> {
    let app = folder.join(APP);
    let ready = wait_for_quit(&app).and_then(|()| {
        // The app's own hold on this ended when it quit.
        let busy = store.busy()?;
        ensure!(
            !runs(&folder.join(COMMAND))?,
            "The litterbox command is in use"
        );
        Ok(busy)
    });
    let result = ready.and_then(|_busy| {
        replace(
            folder,
            || run_setup(setup),
            || confirm(store, &mut start(&app, window)?),
        )
    });
    if let Err(error) = &result {
        let recorded = Attempt::fail(store, error);
        restart(&app, window)?;
        recorded?;
    }
    result
}

fn wait_for_quit(app: &Path) -> Result<()> {
    let started = Instant::now();
    while runs(app)? {
        ensure!(started.elapsed() < QUIT, "LitterBox did not quit");
        sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn start(app: &Path, window: bool) -> Result<Child> {
    let mut command = Command::new(app);
    if !window {
        command.arg("--background");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start LitterBox")
}

/// Waits until the new version runs, and stops it if it does not get there.
pub fn confirm(store: &Store, new: &mut Child) -> Result<()> {
    let started = Instant::now();
    let result = loop {
        if Attempt::load(store)?.is_none() {
            return Ok(());
        }
        // One that ends well handed over to another launch, which then has to get there.
        if let Some(status) = new.try_wait()?.filter(|status| !status.success()) {
            break Err(anyhow::anyhow!("The new version stopped ({status})"));
        }
        if started.elapsed() > STARTUP {
            break Err(anyhow::anyhow!("The new version did not start"));
        }
        sleep(Duration::from_millis(200));
    };
    if new.try_wait()?.is_none() {
        new.kill().context("Cannot stop the new version")?;
        new.wait()?;
    }
    result
}

/// Starts the version that ran before, which does not have to confirm anything. Watching the drives
/// comes first, because a window may fail and take its app along.
fn restart(app: &Path, window: bool) -> Result<()> {
    let mut old = start(app, false)?;
    sleep(Duration::from_secs(5));
    if let Some(status) = old.try_wait()? {
        ensure!(status.success(), "LitterBox stopped ({status})");
    }
    if window {
        // This only asks the running one to open it.
        start(app, true)?;
    }
    Ok(())
}

/// A failed installation can leave one new and one old program, so the old ones are put back.
fn replace(
    folder: &Path,
    install: impl FnOnce() -> Result<()>,
    check: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let programs =
        [APP, COMMAND].map(|name| (folder.join(name), folder.join(format!("{name}.old"))));
    for (program, old) in &programs {
        fs::copy(program, old).with_context(|| format!("Cannot back up {}", program.display()))?;
    }
    let result = install().and_then(|()| check());
    if let Err(error) = &result {
        for (program, old) in &programs {
            // One that is in use cannot be written, but then the installer did not change it either.
            if fs::read(program).is_ok_and(|now| fs::read(old).is_ok_and(|before| now == before)) {
                continue;
            }
            fs::copy(old, program).with_context(|| {
                format!(
                    "{error:#}. {} could not be put back. Install LitterBox again",
                    program.display()
                )
            })?;
        }
    }
    for (_, old) in &programs {
        fs::remove_file(old).with_context(|| format!("Cannot remove {}", old.display()))?;
    }
    result
}

fn run_setup(setup: &Path) -> Result<()> {
    let mut child = Command::new(setup)
        .args(["/S", "/UPDATE"])
        .spawn()
        .context("Cannot start the installer")?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "The installer stopped ({status})");
            return Ok(());
        }
        if started.elapsed() > INSTALL {
            child.kill().context("Cannot stop the installer")?;
            child.wait()?;
            anyhow::bail!("The installer took too long");
        }
        sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_update_leaves_the_old_programs() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, contents: &str| fs::write(folder.path().join(name), contents);
        let read = |name: &str| fs::read_to_string(folder.path().join(name)).unwrap();
        write(APP, "old app").unwrap();
        write(COMMAND, "old command").unwrap();

        let failed = replace(
            folder.path(),
            || {
                write(APP, "new app")?;
                anyhow::bail!("The command is in use")
            },
            || Ok(()),
        );
        assert!(failed.unwrap_err().to_string().contains("in use"));
        assert_eq!((&*read(APP), &*read(COMMAND)), ("old app", "old command"));

        let install = || {
            write(APP, "new app")?;
            Ok(write(COMMAND, "new command")?)
        };
        let failed = replace(folder.path(), install, || {
            anyhow::bail!("It does not start")
        });
        assert!(failed.unwrap_err().to_string().contains("not start"));
        assert_eq!((&*read(APP), &*read(COMMAND)), ("old app", "old command"));

        replace(folder.path(), install, || Ok(())).unwrap();
        assert_eq!((&*read(APP), &*read(COMMAND)), ("new app", "new command"));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn keeps_the_old_version_while_an_update_needs_it() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store {
            folder: folder.path().into(),
        };
        let old = store.path(FOLDER).join("old");
        fs::create_dir_all(&old).unwrap();
        let installing = store.busy().unwrap();
        tidy(&store).unwrap();
        assert!(old.exists());
        drop(installing);
        // A program that another test starts right now holds a copy of the lock for a moment.
        let released = Instant::now();
        while store.path(FOLDER).exists() {
            assert!(released.elapsed() < Duration::from_secs(10));
            tidy(&store).unwrap();
        }
        tidy(&store).unwrap();
    }

    #[test]
    fn remembers_why_an_update_failed() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store {
            folder: folder.path().into(),
        };
        assert_eq!(Attempt::load(&store).unwrap(), None);
        Attempt::start(&store, "1.2.3").unwrap();
        Attempt::fail(
            &store,
            &anyhow::anyhow!("No space").context("Cannot install"),
        )
        .unwrap();
        let attempt = Attempt::load(&store).unwrap().unwrap();
        assert_eq!(attempt.version, "1.2.3");
        assert_eq!(attempt.error.unwrap(), "Cannot install: No space");
        Attempt::clear(&store).unwrap();
        assert_eq!(Attempt::load(&store).unwrap(), None);
    }

    #[test]
    fn a_new_version_has_to_say_that_it_runs() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store {
            folder: folder.path().into(),
        };
        let launch = |code: &str| {
            let (shell, flag) = if cfg!(windows) {
                ("cmd", "/C")
            } else {
                ("sh", "-c")
            };
            Command::new(shell).args([flag, code]).spawn().unwrap()
        };
        Attempt::start(&store, "1.2.3").unwrap();
        let error = confirm(&store, &mut launch("exit 3")).unwrap_err();
        assert!(error.to_string().contains("stopped"), "{error}");
        // The attempt is still there, so what went wrong can be kept.
        Attempt::fail(&store, &error).unwrap();
        assert!(Attempt::load(&store).unwrap().unwrap().error.is_some());

        // Another launch was faster, and that one gets there.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                sleep(Duration::from_millis(500));
                Attempt::clear(&store).unwrap();
            });
            confirm(&store, &mut launch("exit 0")).unwrap();
        });
    }

    #[cfg(windows)]
    #[test]
    fn notices_a_running_program() {
        assert!(runs(&std::env::current_exe().unwrap()).unwrap());
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(!runs(file.path()).unwrap());
    }
}
