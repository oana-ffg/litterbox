//! Tells whether something is still the same thing, and not another one that took its place.
use crate::{scan, snapshot::scan_root, volumes::Volume};
use anyhow::{Context, Result, ensure};
use std::path::Path;

/// Names a file or folder for as long as it exists, also when it is renamed.
pub(crate) fn of(volume: &Volume, path: &Path) -> Result<String> {
    let place = scan::place_of(path).context("It is already gone")?;
    ensure!(
        place.device == scan::place_of(&scan_root(volume))?.device,
        "It is not on {}",
        volume.name
    );
    Ok(name(volume, place.file))
}

pub(crate) fn name(volume: &Volume, file: u64) -> String {
    format!("{}:{file}", volume.id)
}
