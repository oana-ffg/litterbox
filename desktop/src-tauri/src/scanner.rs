//! Runs scans in a separate process, which gives them their own priority and returns their
//! memory when they are done.
use crate::state::{self, App, Area, RunningScan, ScanStatus, lock};
use anyhow::{Context, Result, ensure};
use litterbox_core::volumes::Volume;
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Command, Stdio},
};
use tauri::{AppHandle, Manager};

/// The command line program that ships inside the app.
pub fn cli() -> Result<PathBuf> {
    let own = std::env::current_exe().context("Cannot find the app's folder")?;
    let cli = own.with_file_name(if cfg!(windows) {
        "litterbox.exe"
    } else {
        "litterbox"
    });
    ensure!(
        cli.exists(),
        "{} is missing. Install LitterBox again",
        cli.display()
    );
    Ok(cli)
}

/// Starts a scan and returns at once. `done` runs when it finished, whatever the outcome.
pub fn start(
    app: &AppHandle,
    volume: &Volume,
    background: bool,
    done: impl FnOnce(&AppHandle, bool) + Send + 'static,
) -> Result<()> {
    let state = app.state::<App>();
    {
        let mut scan = lock(&state.scan);
        ensure!(scan.is_none(), "A scan is already running");
        let status = ScanStatus {
            mount: volume.mount.clone(),
            name: volume.name.clone(),
            background,
            files: 0,
            bytes: 0,
            expected: volume.used(),
        };
        state::emit(app, "scan", Some(&status));
        *scan = Some(RunningScan {
            status,
            child: None,
            cancelled: false,
        });
    }
    let (app, mount) = (app.clone(), volume.mount.clone());
    std::thread::spawn(move || {
        let result = run(&app, &mount, background);
        let cancelled = lock(&app.state::<App>().scan)
            .take()
            .is_some_and(|scan| scan.cancelled);
        let result = if cancelled { Ok(()) } else { result };
        let succeeded = result.is_ok() && !cancelled;
        state::settle(&app, Area::Scan, result);
        state::emit(&app, "scan", None::<ScanStatus>);
        state::changed(&app);
        done(&app, succeeded);
    });
    Ok(())
}

fn run(app: &AppHandle, mount: &str, background: bool) -> Result<()> {
    #[derive(Deserialize)]
    struct Progress {
        files: u64,
        bytes: u64,
    }
    let mut command = Command::new(cli()?);
    command.args(["scan", mount, "--progress"]);
    if background {
        command.arg("--background");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Cannot start the scan")?;
    let output = child.stdout.take().context("The scan has no output")?;
    let mut errors = child
        .stderr
        .take()
        .context("The scan has no error output")?;
    let state = app.state::<App>();
    if let Some(scan) = &mut *lock(&state.scan) {
        if scan.cancelled {
            child.kill().context("Cannot stop the scan")?;
        }
        scan.child = Some(child);
    }
    for line in BufReader::new(output).lines() {
        let progress: Progress = serde_json::from_str(&line?).context("Unexpected scan output")?;
        let status = lock(&state.scan).as_mut().map(|scan| {
            (scan.status.files, scan.status.bytes) = (progress.files, progress.bytes);
            scan.status.clone()
        });
        state::emit(app, "scan", status);
    }
    let mut message = String::new();
    errors.read_to_string(&mut message)?;
    let child = lock(&state.scan)
        .as_mut()
        .and_then(|scan| scan.child.take());
    let status = child.context("The scan is gone")?.wait()?;
    ensure!(
        status.success(),
        "{}",
        message.trim().trim_start_matches("litterbox: ")
    );
    Ok(())
}

pub fn cancel(app: &AppHandle) -> Result<()> {
    if let Some(scan) = &mut *lock(&app.state::<App>().scan) {
        scan.cancelled = true;
        if let Some(child) = &mut scan.child {
            child.kill().context("Cannot stop the scan")?;
        }
    }
    Ok(())
}
