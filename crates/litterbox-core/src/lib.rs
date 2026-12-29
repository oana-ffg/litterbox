//! Finds out what fills a drive, explains it, and clears what is safe to clear.
pub mod alerts;
pub mod apps;
pub mod catalog;
pub mod changes;
pub mod cleanup;
pub(crate) mod identity;
pub mod investigate;
pub mod notes;
pub mod places;
pub mod report;
pub mod request;
pub mod scan;
pub mod settings;
pub mod snapshot;
pub mod store;
pub mod trash;
pub mod update;
pub mod volumes;

/// Seconds since 1970.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Name and version of the operating system, and the kind of processor.
pub fn system() -> String {
    let name = sysinfo::System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into());
    format!("{} ({})", name.trim(), std::env::consts::ARCH)
}

pub const DAY: i64 = 86_400;

/// Sizes use the units each system's own file manager uses, so the numbers can be compared.
pub fn human(bytes: u64) -> String {
    let base = if cfg!(windows) { 1024.0 } else { 1000.0 };
    let mut value = bytes as f64;
    let mut unit = "bytes";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < base {
            break;
        }
        value /= base;
        unit = next;
    }
    match unit {
        "bytes" | "KB" => format!("{value:.0} {unit}"),
        _ if value >= 100.0 => format!("{value:.0} {unit}"),
        _ => format!("{value:.1} {unit}"),
    }
}
