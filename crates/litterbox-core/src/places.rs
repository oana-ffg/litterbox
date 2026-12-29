//! Where things are on this computer, and how scanned paths map to the paths people use.
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Folders that catalog paths refer to. Tests construct their own.
#[derive(Clone, Debug)]
pub struct Places {
    pub home: PathBuf,
    /// Values for tokens such as `%LOCALAPPDATA%`; empty on macOS.
    pub variables: Vec<(&'static str, PathBuf)>,
    pub windows: bool,
}

const VARIABLES: [(&str, &str); 6] = [
    ("%LOCALAPPDATA%", "LOCALAPPDATA"),
    ("%APPDATA%", "APPDATA"),
    ("%PROGRAMDATA%", "PROGRAMDATA"),
    ("%PROGRAMFILES%", "ProgramFiles"),
    ("%PROGRAMFILES(X86)%", "ProgramFiles(x86)"),
    ("%SYSTEMROOT%", "SystemRoot"),
];

impl Places {
    pub fn current() -> Result<Self> {
        let windows = cfg!(windows);
        let variables = if windows {
            VARIABLES
                .into_iter()
                .filter_map(|(token, name)| Some((token, std::env::var_os(name)?.into())))
                .collect()
        } else {
            Vec::new()
        };
        Ok(Self {
            home: std::env::home_dir().context("Cannot find your home folder")?,
            variables,
            windows,
        })
    }

    /// Splits a path into names. The drive letter is the first name on Windows.
    pub fn split<'p>(&self, path: &'p str) -> impl Iterator<Item = &'p str> {
        let windows = self.windows;
        path.split(move |separator| separator == '/' || (windows && separator == '\\'))
            .filter(|name| !name.is_empty())
    }

    /// Folders macOS guards with a privacy prompt for each app that opens them.
    pub fn private(&self) -> Vec<PathBuf> {
        if self.windows {
            return Vec::new();
        }
        let home = [
            "Desktop",
            "Documents",
            "Downloads",
            "Pictures",
            "Music",
            "Movies",
            ".Trash",
        ];
        let library = [
            "Application Support/AddressBook",
            "Application Support/CallHistoryDB",
            "Application Support/com.apple.TCC",
            "Application Support/MobileSync",
            "Calendars",
            "CloudStorage",
            "Containers",
            "Group Containers",
            "Mail",
            "Messages",
            "Mobile Documents",
            "Photos",
            "Safari",
        ];
        home.iter()
            .map(|name| self.home.join(name))
            .chain(
                library
                    .iter()
                    .map(|name| self.home.join("Library").join(name)),
            )
            .collect()
    }
}

/// The writable half of the macOS system drive. Its folders appear at the top of `/`.
pub const MAC_DATA: &str = "/System/Volumes/Data";

/// The path people know: `/System/Volumes/Data/Users/x` is `/Users/x`.
pub fn familiar(path: &Path) -> PathBuf {
    match path.strip_prefix(MAC_DATA) {
        Ok(rest) if cfg!(target_os = "macos") => {
            let short = Path::new("/").join(rest);
            if short == Path::new("/") || same_folder(&short, path) {
                short
            } else {
                path.into()
            }
        }
        _ => path.into(),
    }
}

#[cfg(unix)]
fn same_folder(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let identity = |path| std::fs::symlink_metadata(path).map(|data| (data.dev(), data.ino()));
    matches!((identity(a), identity(b)), (Ok(a), Ok(b)) if a == b)
}
#[cfg(not(unix))]
fn same_folder(_: &Path, _: &Path) -> bool {
    false
}

/// Whether this process may read folders that macOS protects from ordinary apps.
#[cfg(target_os = "macos")]
pub fn full_disk_access() -> bool {
    std::fs::File::open("/Library/Application Support/com.apple.TCC/TCC.db").is_ok()
}
#[cfg(not(target_os = "macos"))]
pub fn full_disk_access() -> bool {
    true
}
