//! Keeps the app up to date with the signed releases on GitHub.
use crate::{
    reports, scanner,
    state::{self, App, Area, lock},
    windows,
};
use anyhow::{Context, Result, bail};
use litterbox_core::{
    DAY, now,
    settings::Settings,
    update::{self, Attempt},
};
use semver::Version;
use serde::Serialize;
#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const INTERVAL: Duration = Duration::from_secs(60);
/// Enough for the few megabytes of an update on a slow connection.
const TIMEOUT: Duration = Duration::from_secs(300);
/// Computers are often offline, so a failed check is tried again without bothering anyone.
const RETRY: i64 = 3600;
const WORRY: i64 = 3 * DAY;
/// Since when checks fail. Kept in a file, because many computers are turned off every day.
const FAILING: &str = "update-failing.json";

#[derive(Default)]
pub struct Updates {
    found: Mutex<Option<Update>>,
    checked: Mutex<Option<Checked>>,
    installing: AtomicBool,
}

#[derive(Clone, Serialize)]
pub struct Checked {
    at: i64,
    error: Option<String>,
}
#[derive(Serialize)]
pub struct Status {
    version: String,
    /// A newer version that can be installed.
    update: Option<String>,
    /// Someone asked for it, and a restart follows. Windows may open and close meanwhile.
    pub installing: bool,
    checked: Option<Checked>,
}

pub fn status(app: &AppHandle) -> Status {
    let updates = &app.state::<App>().updates;
    Status {
        version: app.package_info().version.to_string(),
        update: lock(&updates.found)
            .as_ref()
            .map(|update| update.version.clone()),
        installing: updates.installing.load(Ordering::Relaxed),
        checked: lock(&updates.checked).clone(),
    }
}

pub fn start(app: &AppHandle) {
    state::settle(app, Area::Update, finished(app));
    // A development build would replace itself with a release.
    if cfg!(debug_assertions) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(INTERVAL);
            if let Err(error) = tick(&app) {
                state::settle(&app, Area::Update, Err::<(), _>(error));
            }
        }
    });
}

/// Looks at how the last installation went. Clearing it tells the old version that this one runs.
fn finished(app: &AppHandle) -> Result<()> {
    let store = &app.state::<App>().store;
    let Some(Attempt { version, error, .. }) = Attempt::load(store)? else {
        return Ok(());
    };
    if app.package_info().version >= Version::parse(&version)? {
        return Attempt::clear(store);
    }
    let error = error.unwrap_or_else(|| "the installation did not finish".into());
    bail!("Could not update to LitterBox {version}: {error}")
}

fn tick(app: &AppHandle) -> Result<()> {
    let state = app.state::<App>();
    if !Settings::load(&state.store)?.update_automatically {
        return Ok(());
    }
    let due = lock(&state.updates.checked).as_ref().is_none_or(|last| {
        let wait = if last.error.is_some() { RETRY } else { DAY };
        now() - last.at >= wait
    });
    if due {
        update::tidy(&state.store)?;
        // The outcome is kept with the check.
        let _ = check(app);
    }
    let Some(version) = status(app).update else {
        return Ok(());
    };
    let failed = Attempt::load(&state.store)?
        .is_some_and(|attempt| attempt.version == version && now() - attempt.at < DAY);
    if failed || !idle(app)? {
        return Ok(());
    }
    install(app, false)
}

/// Nobody uses the app or its command, and updating was not turned off.
fn idle(app: &AppHandle) -> Result<bool> {
    let state = app.state::<App>();
    Ok(Settings::load(&state.store)?.update_automatically
        && windows::closed(app)?
        && lock(&state.scan).is_none()
        && !command_runs()?)
}

/// Asks GitHub for the newest release.
pub fn check(app: &AppHandle) -> Result<()> {
    let result = tauri::async_runtime::block_on(async {
        let updater = app.updater_builder().timeout(TIMEOUT).build()?;
        updater.check().await
    });
    let state = app.state::<App>();
    let updates = &state.updates;
    let result = result
        .map(|found| *lock(&updates.found) = found)
        .context("Cannot check for a new version");
    let at = now();
    *lock(&updates.checked) = Some(Checked {
        at,
        error: result.as_ref().err().map(|error| format!("{error:#}")),
    });
    let failing = || {
        let before: Option<i64> = state.store.read(FAILING)?;
        let since = result.is_err().then(|| before.unwrap_or(at));
        if since != before {
            state.store.write(FAILING, &since)?;
        }
        match (&result, since) {
            (Err(error), Some(since)) if at - since >= WORRY => {
                bail!("{error:#}. This has not worked for days")
            }
            _ => Ok(()),
        }
    };
    state::settle(app, Area::UpdateCheck, failing());
    state::changed(app);
    result
}

/// Installs the new version because someone asked for it.
pub fn install_now(app: &AppHandle) -> Result<()> {
    let installing = |now| {
        let updates = &app.state::<App>().updates;
        updates.installing.store(now, Ordering::Relaxed);
        state::changed(app);
    };
    installing(true);
    let result = install(app, true);
    installing(false);
    result
}

/// Installs the version that was found, and starts it. `asked` means that a person is waiting for it,
/// so its window opens too.
fn install(app: &AppHandle, asked: bool) -> Result<()> {
    let state = app.state::<App>();
    let update = lock(&state.updates.found)
        .clone()
        .context("There is no new version")?;
    // This also checks the signature.
    let bytes = tauri::async_runtime::block_on(update.download(|_, _| {}, || {}));
    // This waits for a report that is on its way.
    let _reports = reports::hold();
    // Nothing may scan or clear while the programs are replaced.
    let _busy = if asked {
        state.store.busy()?
    } else {
        // The download took a while, and someone may use the app again.
        match state.store.try_busy()? {
            Some(busy) if idle(app)? => busy,
            _ => return Ok(()),
        }
    };
    Attempt::start(&state.store, &update.version)?;
    let result = bytes.context("Cannot download it").and_then(|bytes| {
        ensure_replaceable()?;
        replace(app, &update, &bytes, asked)
    });
    if let Err(error) = result {
        Attempt::fail(&state.store, &error)?;
        return Err(error.context(format!("Could not update to LitterBox {}", update.version)));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn command_runs() -> Result<bool> {
    Ok(false)
}
#[cfg(target_os = "macos")]
fn bundle() -> Result<PathBuf> {
    let program = scanner::cli()?;
    let bundle = program.ancestors().nth(3).filter(|bundle| {
        bundle
            .extension()
            .is_some_and(|extension| extension == "app")
    });
    Ok(bundle
        .context("LitterBox does not run from its app")?
        .to_path_buf())
}
/// The updater could ask for an administrator's password, but putting the old version back could not.
#[cfg(target_os = "macos")]
fn ensure_replaceable() -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let bundle = bundle()?;
    let folder = bundle.parent().context("The app is in no folder")?;
    for path in [folder, &bundle] {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: the name ends with a zero byte and outlives the call.
        if unsafe { libc::access(name.as_ptr(), libc::W_OK) } != 0 {
            return Err(std::io::Error::last_os_error()).with_context(|| {
                format!(
                    "This account cannot change {}. Download the new version from GitHub",
                    path.display()
                )
            });
        }
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn replace(app: &AppHandle, new: &Update, bytes: &[u8], window: bool) -> Result<()> {
    let store = &app.state::<App>().store;
    let bundle = bundle()?;
    let old = store.path(update::FOLDER).join("old");
    update::remove_files(store)?;
    copy(&bundle, &old)?;
    new.install(bytes).context("Cannot replace the app")?;
    // The new one would otherwise hand over to this one and quit.
    tauri_plugin_single_instance::destroy(app);
    // This one keeps watching the drives until the new one does.
    let started = open(&bundle, window).and_then(|mut opened| {
        update::confirm(store, &mut opened)?;
        // Only `open`, which would otherwise wait as long as the app runs.
        opened
            .kill()
            .context("Cannot stop waiting for the new version")
    });
    if let Err(error) = started {
        stop_others(app);
        std::fs::remove_dir_all(&bundle)
            .map_err(Into::into)
            .and_then(|()| copy(&old, &bundle))
            .with_context(|| {
                format!("{error:#}. The old version could not be put back. Install LitterBox again")
            })?;
        return Err(error);
    }
    app.cleanup_before_exit();
    // Not `app.exit`, which would also remove what tells a second launch about the new one.
    std::process::exit(0);
}
/// Opens another LitterBox while this one still runs. The process ends when that one does.
#[cfg(target_os = "macos")]
fn open(bundle: &Path, window: bool) -> Result<std::process::Child> {
    let mut open = std::process::Command::new("/usr/bin/open");
    open.args(["-n", "-W"]);
    if !window {
        open.arg("-g");
    }
    open.arg(bundle);
    if !window {
        open.args(["--args", crate::BACKGROUND]);
    }
    open.spawn().context("Cannot start the new version")
}
/// A new version that hangs could otherwise wake up later and run next to this one.
#[cfg(target_os = "macos")]
fn stop_others(app: &AppHandle) {
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;
    let identifier = NSString::from_str(&app.config().identifier);
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&identifier);
    for other in running {
        if other.processIdentifier().cast_unsigned() != std::process::id() {
            // Nothing survives this, and one that just ended is fine too.
            other.forceTerminate();
        }
    }
}
/// Copies an app with everything its signature covers.
#[cfg(target_os = "macos")]
fn copy(from: &Path, to: &Path) -> Result<()> {
    let output = std::process::Command::new("/usr/bin/ditto")
        .args([from, to])
        .output()
        .context("Cannot copy the app")?;
    if !output.status.success() {
        let problem = String::from_utf8_lossy(&output.stderr);
        bail!("Cannot copy the app: {}", problem.trim());
    }
    Ok(())
}

/// An agent may be using the command, and then it cannot be replaced.
#[cfg(windows)]
fn command_runs() -> Result<bool> {
    litterbox_core::update::runs(&scanner::cli()?)
}
#[cfg(windows)]
fn ensure_replaceable() -> Result<()> {
    if command_runs()? {
        bail!("The litterbox command is in use");
    }
    Ok(())
}
/// A program cannot replace itself while it runs, so a copy of the command does it after this quits.
#[cfg(windows)]
fn replace(app: &AppHandle, _: &Update, bytes: &[u8], window: bool) -> Result<()> {
    use std::{os::windows::process::CommandExt, process::Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let cli = scanner::cli()?;
    let folder = app.state::<App>().store.path(update::FOLDER);
    let save = || -> std::io::Result<_> {
        std::fs::create_dir_all(&folder)?;
        let (helper, setup) = (folder.join("finish-update.exe"), folder.join("setup.exe"));
        std::fs::copy(&cli, &helper)?;
        std::fs::write(&setup, bytes)?;
        Ok((helper, setup))
    };
    let (helper, setup) = save().context("Cannot save the update")?;
    let mut command = std::process::Command::new(helper);
    command
        .arg("finish-update")
        .arg(cli.parent().context("The app is in no folder")?)
        .arg(setup);
    if window {
        command.arg("--window");
    }
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start the update")?;
    app.exit(0);
    Ok(())
}
