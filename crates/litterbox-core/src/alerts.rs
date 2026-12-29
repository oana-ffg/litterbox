//! Low-space warnings and the free-space history behind the forecast.
use crate::{DAY, settings::Settings, store::Store, volumes::Volume};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const LEVELS: &str = "alerts.json";
const SAMPLES: &str = "space.json";
/// Free space must rise this many points above a level before it can warn again.
const REARM: f64 = 2.0;
const KEEP: i64 = 90 * DAY;

/// The lowest level already reported for each drive.
pub type Reported = BTreeMap<String, u8>;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Alert {
    pub mount: String,
    pub name: String,
    pub level: u8,
    pub free: u64,
    pub free_percent: f64,
}

pub fn reported(store: &Store) -> Result<Reported> {
    store.read(LEVELS)
}
/// Call after the warnings were shown, so a failed notification is tried again.
pub fn save_reported(store: &Store, reported: &Reported) -> Result<()> {
    store.write(LEVELS, reported)
}

/// Returns new warnings and updates which levels were reported.
pub fn evaluate(reported: &mut Reported, volumes: &[Volume], settings: &Settings) -> Vec<Alert> {
    let mut alerts = Vec::new();
    for volume in volumes {
        if !settings.watches(volume) {
            reported.remove(&volume.mount);
            continue;
        }
        let free = volume.free_percent();
        let before = reported.get(&volume.mount).copied();
        let reached = settings
            .warn_at
            .iter()
            .copied()
            .filter(|level| free <= f64::from(*level))
            .min();
        if let Some(level) = reached
            && before.is_none_or(|before| level < before)
        {
            reported.insert(volume.mount.clone(), level);
            alerts.push(Alert {
                mount: volume.mount.clone(),
                name: volume.name.clone(),
                level,
                free: volume.free,
                free_percent: free,
            });
        } else if let Some(before) = before
            && free > f64::from(before) + REARM
        {
            let still = settings
                .warn_at
                .iter()
                .copied()
                .filter(|level| *level > before && free <= f64::from(*level) + REARM)
                .min();
            match still {
                Some(level) => reported.insert(volume.mount.clone(), level),
                None => reported.remove(&volume.mount),
            };
        }
    }
    alerts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub at: i64,
    pub free: u64,
}
pub type Samples = BTreeMap<String, Vec<Sample>>;

pub fn samples(store: &Store) -> Result<Samples> {
    store.read(SAMPLES)
}

/// Records free space once an hour.
pub fn record(store: &Store, volumes: &[Volume], now: i64) -> Result<()> {
    let _lock = store.exclusive()?;
    let mut all = samples(store)?;
    let mut changed = false;
    for volume in volumes {
        let samples = all.entry(volume.mount.clone()).or_default();
        if samples.last().is_none_or(|last| now - last.at >= 3600) {
            samples.push(Sample {
                at: now,
                free: volume.free,
            });
            samples.retain(|sample| now - sample.at <= KEEP);
            changed = true;
        }
    }
    if changed {
        store.write(SAMPLES, &all)
    } else {
        Ok(())
    }
}

/// Days until only `floor` bytes are free, going by a typical day in the last two weeks.
/// `None` without enough history or when the drive is not filling up.
pub fn days_left(samples: &[Sample], floor: u64) -> Option<u32> {
    let last = samples.last()?;
    let mut daily: BTreeMap<i64, u64> = BTreeMap::new();
    for sample in samples
        .iter()
        .filter(|sample| last.at - sample.at <= 14 * DAY)
    {
        daily.insert(sample.at / DAY, sample.free);
    }
    let days: Vec<(i64, u64)> = daily.into_iter().collect();
    // The median ignores days with a big cleanup or a big download.
    let mut losses: Vec<i64> = days
        .windows(2)
        .map(|pair| (pair[0].1 as i64 - pair[1].1 as i64) / (pair[1].0 - pair[0].0))
        .collect();
    if losses.len() < 4 {
        return None;
    }
    losses.sort_unstable();
    let loss = losses[losses.len() / 2];
    let room = last.free.saturating_sub(floor);
    (loss > 0).then(|| (room / loss as u64).min(9999) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volumes::VolumeKind;

    fn drive(free: u64) -> [Volume; 1] {
        [Volume {
            mount: "/".into(),
            name: "Disk".into(),
            kind: VolumeKind::Startup,
            total: 1_000_000_000_000,
            free: free * 10_000_000_000,
            reserved: Vec::new(),
        }]
    }

    #[test]
    fn warns_once_per_level_and_again_after_recovery() {
        let settings = Settings::default();
        let mut reported = Reported::new();
        let mut levels = |free| -> String {
            let alerts = evaluate(&mut reported, &drive(free), &settings);
            alerts
                .iter()
                .map(|alert| format!("{} ", alert.level))
                .collect()
        };
        assert_eq!(levels(25), "");
        assert_eq!(levels(20), "20 ");
        assert_eq!(levels(19), "");
        assert_eq!(
            levels(21),
            "",
            "a small recovery does not re-arm the warning"
        );
        assert_eq!(levels(20), "");
        assert_eq!(levels(9), "10 ");
        assert_eq!(
            levels(15),
            "",
            "still below 20%, which was already reported"
        );
        assert_eq!(levels(10), "10 ");
        assert_eq!(levels(30), "");
        assert_eq!(
            levels(5),
            "10 ",
            "one warning when both levels are crossed at once"
        );
    }

    #[test]
    fn muted_drives_stay_quiet() {
        let settings = Settings {
            watch: [("/".into(), false)].into(),
            ..Settings::default()
        };
        assert!(evaluate(&mut Reported::new(), &drive(5), &settings).is_empty());
    }

    #[test]
    fn forecast_ignores_a_single_cleanup() {
        let free = [100, 98, 96, 130, 128, 126, 124];
        let samples: Vec<Sample> = free
            .iter()
            .enumerate()
            .map(|(day, free)| Sample {
                at: day as i64 * DAY,
                free: *free,
            })
            .collect();
        assert_eq!(days_left(&samples, 100), Some(12));
        assert_eq!(days_left(&samples[..3], 0), None);
    }
}
