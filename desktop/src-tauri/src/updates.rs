//! Keeps the app up to date with the signed releases on GitHub.
use crate::{
    scanner,
    state::{self, App, Area, lock},
    windows,
};
use anyhow::{Context, Result, bail};
use litterbox_core::{DAY, now, settings::Settings, update::Attempt};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const INTERVAL: Duration = Duration::from_secs(60);
/// Enough for the few megabytes of an update on a slow connection.
const TIMEOUT: Duration = Duration::from_secs(300);
/// Computers are often offline, so a failed check is tried again without bothering anyone.
const RETRY: i64 = 3600;
const WORRY: i64 = 3 * DAY;
const CHECKED: &str = "update-check.json";

#[derive(Default)]
pub struct Updates {
    found: Mutex<Option<Update>>,
    checked: Mutex<Option<Checked>>,
}

/// Kept in a file, because many computers are turned off every day.
#[derive(Clone, Serialize, Deserialize)]
pub struct Checked {
    at: i64,
    error: Option<String>,
    failing_since: Option<i64>,
}
#[derive(Serialize)]
pub struct Status {
    version: String,
    /// A newer version that can be installed.
    update: Option<String>,
    checked: Option<Checked>,
}

pub fn status(app: &AppHandle) -> Status {
    let updates = &app.state::<App>().updates;
    Status {
        version: app.package_info().version.to_string(),
        update: lock(&updates.found)
            .as_ref()
            .map(|update| update.version.clone()),
        checked: lock(&updates.checked).clone(),
    }
}

pub fn start(app: &AppHandle) {
    state::settle(app, Area::Update, finished(app));
    let state = app.state::<App>();
    let checked = state::settle(app, Area::UpdateCheck, state.store.read(CHECKED));
    *lock(&state.updates.checked) = checked.flatten();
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

/// Looks at how the last installation went.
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
        remove_leftovers(app)?;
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
    let since = lock(&updates.checked)
        .as_ref()
        .and_then(|last| last.failing_since);
    let failing_since = result.is_err().then(|| since.unwrap_or(at));
    let checked = Some(Checked {
        at,
        error: result.as_ref().err().map(|error| format!("{error:#}")),
        failing_since,
    });
    let saved = state.store.write(CHECKED, &checked);
    *lock(&updates.checked) = checked;
    let worry = match (&result, failing_since) {
        (Err(error), Some(since)) if at - since >= WORRY => {
            Err(anyhow::anyhow!("{error:#}. This has not worked for days"))
        }
        _ => saved,
    };
    state::settle(app, Area::UpdateCheck, worry);
    state::changed(app);
    result
}

/// Installs the version that was found, and starts it. `asked` means that a person is waiting for it,
/// so its window opens too.
pub fn install(app: &AppHandle, asked: bool) -> Result<()> {
    let state = app.state::<App>();
    let update = lock(&state.updates.found)
        .clone()
        .context("There is no new version")?;
    // This also checks the signature.
    let bytes = tauri::async_runtime::block_on(update.download(|_, _| {}, || {}));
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
        ensure_replaceable(asked)?;
        replace(app, &update, &bytes, asked)
    });
    if let Err(error) = result {
        Attempt::fail(&state.store, &error)?;
        return Err(error.context(format!("Could not update to LitterBox {}", update.version)));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn remove_leftovers(_: &AppHandle) -> Result<()> {
    Ok(())
}
#[cfg(target_os = "macos")]
fn command_runs() -> Result<bool> {
    Ok(false)
}
#[cfg(target_os = "macos")]
fn bundle() -> Result<std::path::PathBuf> {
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
/// The updater asks for an administrator's password when it may not replace the app. That would be
/// a surprise unless a person just asked for the update.
#[cfg(target_os = "macos")]
fn ensure_replaceable(asked: bool) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let bundle = bundle()?;
    let folder = bundle.parent().context("The app is in no folder")?;
    for path in [folder, &bundle] {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: the name ends with a zero byte and outlives the call.
        if !asked && unsafe { libc::access(name.as_ptr(), libc::W_OK) } != 0 {
            return Err(std::io::Error::last_os_error()).with_context(|| {
                format!(
                    "{} cannot be changed. Move LitterBox to Applications, or update it in its settings",
                    path.display()
                )
            });
        }
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn replace(app: &AppHandle, update: &Update, bytes: &[u8], window: bool) -> Result<()> {
    update.install(bytes).context("Cannot replace the app")?;
    let mut open = std::process::Command::new("/usr/bin/open");
    // This one still runs, so ask for another.
    open.arg("-n").arg(bundle()?);
    if !window {
        open.args(["-g", "--args", crate::BACKGROUND]);
    }
    // The new one would otherwise hand over to this one and quit.
    tauri_plugin_single_instance::destroy(app);
    if !open.status().is_ok_and(|status| status.success()) {
        // Without `open` the new version starts too, only less neatly.
        std::process::Command::new(std::env::current_exe()?)
            .args((!window).then_some(crate::BACKGROUND))
            .spawn()
            .context("It is installed, but did not start. Quit LitterBox and open it again")?;
    }
    app.cleanup_before_exit();
    // Not `app.exit`, which would also remove what tells a second launch about the new one.
    std::process::exit(0);
}

#[cfg(windows)]
const FOLDER: &str = "update";
#[cfg(windows)]
fn remove_leftovers(app: &AppHandle) -> Result<()> {
    match std::fs::remove_dir_all(app.state::<App>().store.path(FOLDER)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).context("Cannot remove the last update's files")
        }
        _ => Ok(()),
    }
}
/// An agent may be using the command, and then it cannot be replaced.
#[cfg(windows)]
fn command_runs() -> Result<bool> {
    litterbox_core::update::runs(&scanner::cli()?)
}
#[cfg(windows)]
fn ensure_replaceable(_: bool) -> Result<()> {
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
    let folder = app.state::<App>().store.path(FOLDER);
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
