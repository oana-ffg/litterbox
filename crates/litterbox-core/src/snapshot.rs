//! Saved scan results. Keeping older ones is what answers "where did my space go this time?".
use crate::{
    DAY,
    places::{self, Places},
    scan::{self, Options, Progress, Tree},
    store::{Store, write_atomically},
    volumes::Volume,
};
use anyhow::{Context, Result};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, ErrorKind},
    path::{Path, PathBuf},
};

const VERSION: u32 = 2;
/// Smaller folders only count towards the folder they are in.
pub(crate) const SMALLEST: u64 = 4 << 20;
const DAILY: i64 = 14;
const WEEKLY: i64 = 12;

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    version: u32,
    /// The drive as it was when the scan finished.
    pub volume: Volume,
    pub started: i64,
    pub finished: i64,
    /// False when macOS privacy settings kept LitterBox out of personal folders.
    pub complete_access: bool,
    pub tree: Tree,
}

pub fn take(
    volume: &Volume,
    places: &Places,
    background: bool,
    progress: &Progress,
) -> Result<Snapshot> {
    let started = crate::now();
    let root = scan_root(volume);
    let complete_access = places::full_disk_access();
    let private = if complete_access {
        Vec::new()
    } else {
        places.private()
    };
    let private: Vec<_> = private
        .iter()
        .map(|path| scanned_path(&root, path))
        .collect();
    let options = Options {
        root: &root,
        background,
        private: &private,
        extra: &own_trash(&root),
    };
    let tree = scan::scan(&options, progress)?.prune(SMALLEST);
    let volume = crate::volumes::list()?
        .into_iter()
        .find(|now| (&now.id, &now.mount) == (&volume.id, &volume.mount))
        .with_context(|| format!("{} was disconnected during the scan", volume.name))?;
    let finished = crate::now();
    Ok(Snapshot {
        version: VERSION,
        volume,
        started,
        finished,
        complete_access,
        tree,
    })
}

pub(crate) fn scan_root(volume: &Volume) -> PathBuf {
    if cfg!(target_os = "macos") && volume.mount == "/" {
        places::MAC_DATA.into()
    } else {
        (&volume.mount).into()
    }
}

/// Where the scanner sees a path that people know by a shorter name.
fn scanned_path(root: &Path, path: &Path) -> PathBuf {
    match path.strip_prefix("/") {
        Ok(rest) if root == Path::new(places::MAC_DATA) => root.join(rest),
        _ => path.into(),
    }
}

/// macOS hides the list of Trash folders on other drives, but not your own Trash in it.
#[cfg(unix)]
fn own_trash(root: &Path) -> Vec<PathBuf> {
    // SAFETY: always succeeds.
    let user = unsafe { libc::getuid() }.to_string();
    let trash = root.join(".Trashes").join(user);
    if trash.is_dir() {
        vec![trash]
    } else {
        Vec::new()
    }
}
#[cfg(not(unix))]
fn own_trash(_: &Path) -> Vec<PathBuf> {
    Vec::new()
}

impl Snapshot {
    /// The scanned folder a path refers to.
    pub fn find(&self, path: &Path, places: &Places) -> Option<u32> {
        let root = self.tree.root.to_string_lossy();
        let path = scanned_path(&self.tree.root, path);
        let path = path.to_string_lossy();
        let mut names = places.split(&path);
        for part in places.split(&root) {
            if !names.next()?.eq_ignore_ascii_case(part) {
                return None;
            }
        }
        names.try_fold(0, |parent, name| {
            let fits =
                |dir: &scan::Dir| dir.parent == parent && dir.name.eq_ignore_ascii_case(name);
            let start = parent as usize + 1;
            Some((start + self.tree.dirs.get(start..)?.iter().position(fits)?) as u32)
        })
    }
}

fn folder(store: &Store, volume: &Volume) -> PathBuf {
    store.path("snapshots").join(&volume.id)
}

/// Finish times of the saved scans of a drive, oldest first.
pub fn history(store: &Store, volume: &Volume) -> Result<Vec<i64>> {
    let folder = folder(store, volume);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot read {}", folder.display()));
        }
    };
    let mut times = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        times.extend(
            name.to_str()
                .and_then(|name| name.strip_suffix(".json.gz")?.parse::<i64>().ok()),
        );
    }
    times.sort_unstable();
    Ok(times)
}

/// `None` when the drive was connected in another place then, so none of the paths fit.
pub fn load(store: &Store, volume: &Volume, finished: i64) -> Result<Option<Snapshot>> {
    let path = folder(store, volume).join(format!("{finished}.json.gz"));
    let file = File::open(&path).with_context(|| format!("Cannot open {}", path.display()))?;
    let snapshot: Snapshot = serde_json::from_reader(BufReader::new(GzDecoder::new(file)))
        .with_context(|| format!("{} is damaged. Scan again to replace it", path.display()))?;
    anyhow::ensure!(
        snapshot.version == VERSION,
        "{} was saved by a different version of LitterBox",
        path.display()
    );
    Ok((snapshot.volume.mount == volume.mount).then_some(snapshot))
}

pub fn latest(store: &Store, volume: &Volume) -> Result<Option<Snapshot>> {
    match history(store, volume)?.pop() {
        Some(finished) => load(store, volume, finished),
        None => Ok(None),
    }
}

pub fn save(store: &Store, snapshot: &Snapshot) -> Result<()> {
    let folder = folder(store, &snapshot.volume);
    fs::create_dir_all(&folder).with_context(|| format!("Cannot create {}", folder.display()))?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut encoder, snapshot)?;
    write_atomically(
        &folder.join(format!("{}.json.gz", snapshot.finished)),
        &encoder.finish()?,
    )?;
    let times = history(store, &snapshot.volume)?;
    let kept = keep(&times, snapshot.finished);
    for time in times.iter().filter(|time| !kept.contains(time)) {
        let path = folder.join(format!("{time}.json.gz"));
        fs::remove_file(&path).with_context(|| format!("Cannot remove {}", path.display()))?;
    }
    Ok(())
}

/// The two newest scans, the first of each day for two weeks, and the first of each week for
/// twelve weeks.
fn keep(times: &[i64], now: i64) -> HashSet<i64> {
    let mut kept: HashSet<i64> = times.iter().rev().take(2).copied().collect();
    let mut periods = HashSet::new();
    for time in times {
        let age = (now - time) / DAY;
        let daily = age < DAILY && periods.insert((DAY, time / DAY));
        let weekly = age < WEEKLY * 7 && periods.insert((7 * DAY, time / (7 * DAY)));
        if daily || weekly {
            kept.insert(*time);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thins_out_older_scans() {
        let now = 1_000 * DAY;
        let times: Vec<i64> = (0..200 * 4)
            .map(|quarter| now - quarter * DAY / 4)
            .rev()
            .collect();
        let kept = keep(&times, now);
        assert!(kept.contains(&now) && kept.contains(&(now - DAY / 4)));
        let within = |days| {
            kept.iter()
                .filter(|time| now - **time <= days * DAY)
                .count()
        };
        assert!((14..=20).contains(&within(14)), "{}", within(14));
        assert!((24..=30).contains(&kept.len()), "{}", kept.len());
        assert!(kept.iter().all(|time| now - time <= 12 * 7 * DAY));
    }
}
