//! Installing a new version of the app: what was tried, and replacing the programs on Windows.
use crate::{now, store::Store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const FILE: &str = "update.json";
pub const APP: &str = "litterbox-desktop.exe";
pub const COMMAND: &str = "litterbox.exe";
/// Quitting takes a moment.
const QUIT: Duration = Duration::from_secs(60);
const INSTALL: Duration = Duration::from_secs(180);

/// The newest installation that was started. It stays until that version runs.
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
    let result = wait_for_quit(&app).and_then(|()| replace(folder, || run_setup(setup)));
    let recorded = match &result {
        Ok(()) => Ok(()),
        Err(error) => Attempt::fail(store, error),
    };
    let mut start = Command::new(&app);
    if !window {
        start.arg("--background");
    }
    start
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start LitterBox again")?;
    recorded?;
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

/// A failed installer can leave one new and one old program, so the old ones are put back.
fn replace(folder: &Path, install: impl FnOnce() -> Result<()>) -> Result<()> {
    let programs =
        [APP, COMMAND].map(|name| (folder.join(name), folder.join(format!("{name}.old"))));
    for (program, old) in &programs {
        fs::copy(program, old).with_context(|| format!("Cannot back up {}", program.display()))?;
    }
    let result = install();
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
    fn a_failed_installer_leaves_the_old_programs() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, contents: &str| fs::write(folder.path().join(name), contents);
        let read = |name: &str| fs::read_to_string(folder.path().join(name)).unwrap();
        write(APP, "old app").unwrap();
        write(COMMAND, "old command").unwrap();

        let failed = replace(folder.path(), || {
            write(APP, "new app")?;
            anyhow::bail!("The command is in use")
        });
        assert!(failed.unwrap_err().to_string().contains("in use"));
        assert_eq!((&*read(APP), &*read(COMMAND)), ("old app", "old command"));

        replace(folder.path(), || {
            write(APP, "new app")?;
            Ok(write(COMMAND, "new command")?)
        })
        .unwrap();
        assert_eq!((&*read(APP), &*read(COMMAND)), ("new app", "new command"));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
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

    #[cfg(windows)]
    #[test]
    fn notices_a_running_program() {
        assert!(runs(&std::env::current_exe().unwrap()).unwrap());
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(!runs(file.path()).unwrap());
    }
}
