//! The Trash on macOS and the Recycle Bin on Windows. Every drive has its own.
#[cfg(windows)]
mod recycle;

use crate::{
    cleanup::{Outcome, ensure_plain, inspect},
    volumes::Volume,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize)]
pub struct Trashed {
    /// Where the item is now.
    pub path: String,
    pub name: String,
    /// Where it was, when the system remembers.
    pub original: Option<String>,
    pub size: u64,
    pub trashed_at: i64,
}

/// A thing in the Trash that somebody looked at and chose to delete.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub path: String,
    /// Tells it apart from something with the same name that was thrown away later.
    pub trashed_at: i64,
}

/// Moves a file or folder to the Trash of the drive it is on.
pub fn put(path: &Path) -> Result<()> {
    platform::put(path).with_context(|| format!("Cannot move {} to the Trash", path.display()))
}

/// The folder with your own Trash on a drive, or `None` when nothing was thrown away there yet.
fn folder(volume: &Volume) -> Result<Option<PathBuf>> {
    let folder = platform::folder(volume)?;
    match fs::symlink_metadata(&folder) {
        Ok(_) => {
            ensure_plain(&folder).context("It is a link to another folder")?;
            Ok(Some(folder))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context(folder.display().to_string()),
    }
}

/// What is in a drive's Trash, newest first.
pub fn list(volume: &Volume) -> Result<Vec<Trashed>> {
    let list = || match folder(volume)? {
        Some(folder) => platform::list(&folder),
        None => Ok(Vec::new()),
    };
    let mut items = list().with_context(|| format!("Cannot open the Trash on {}", volume.name))?;
    items.sort_by_key(|item| std::cmp::Reverse(item.trashed_at));
    Ok(items)
}

/// Permanently deletes things that [`list`] returned.
pub fn purge(volume: &Volume, choices: &[Choice]) -> Vec<Outcome> {
    let outcomes = choices
        .iter()
        .map(|choice| {
            let path = Path::new(&choice.path);
            let title = path.file_name().unwrap_or_default().to_string_lossy();
            match purge_one(volume, path, choice.trashed_at) {
                Ok((freed, error)) => Outcome {
                    path: choice.path.clone(),
                    title: title.into(),
                    freed,
                    error: error.map(|error| format!("{error:#}")),
                    ..Outcome::default()
                },
                Err(error) => Outcome::failed(&choice.path, &title, &error),
            }
        })
        .collect();
    platform::changed();
    outcomes
}

/// Returns the bytes it freed, and what went wrong after it started. An error means that nothing
/// was touched.
fn purge_one(
    volume: &Volume,
    path: &Path,
    trashed_at: i64,
) -> Result<(u64, Option<anyhow::Error>)> {
    let folder = folder(volume)?;
    ensure!(
        folder.is_some() && path.parent() == folder.as_deref(),
        "It is not in the Trash on {}",
        volume.name
    );
    let kind = match fs::symlink_metadata(path) {
        Ok(data) => data.file_type(),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            anyhow::bail!("It is no longer in the Trash")
        }
        Err(error) => return Err(error.into()),
    };
    ensure!(
        platform::trashed_at(path)? == trashed_at,
        "Something else with this name was thrown away since. Look at the Trash again"
    );
    if !kind.is_dir() {
        let size = platform::file_size(path)?;
        fs::remove_file(path)?;
        return Ok((size, platform::forget(path).err()));
    }
    let size = inspect(path)?.dirs[0].freeable;
    let result = fs::remove_dir_all(path)
        .context("Cannot delete everything in it")
        .and_then(|()| platform::forget(path));
    let left = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        _ => inspect(path)?.dirs[0].freeable,
    };
    Ok((size.saturating_sub(left), result.err()))
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use crate::scan::{self, Options, Progress};
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    use std::{
        collections::HashMap,
        os::unix::{ffi::OsStrExt, fs::MetadataExt},
    };

    pub fn put(path: &Path) -> Result<()> {
        let path = path.to_str().context("The name is not valid text")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| anyhow::anyhow!("{}", error.localizedDescription()))
    }

    pub fn folder(volume: &Volume) -> Result<PathBuf> {
        if volume.mount == "/" {
            return Ok(std::env::home_dir()
                .context("Cannot find your home folder")?
                .join(".Trash"));
        }
        // SAFETY: always succeeds.
        let user = unsafe { libc::getuid() }.to_string();
        Ok(Path::new(&volume.mount).join(".Trashes").join(user))
    }

    pub fn list(folder: &Path) -> Result<Vec<Trashed>> {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                anyhow::bail!(
                    "macOS does not allow it. Give LitterBox Full Disk Access in System Settings"
                )
            }
            Err(error) => return Err(error.into()),
        };
        let options = Options {
            root: folder,
            background: false,
            private: &[],
            extra: &[],
        };
        let tree = scan::scan(&options, &Progress::default())?;
        let sizes: HashMap<&str, u64> = tree
            .dirs
            .iter()
            .skip(1)
            .filter(|dir| dir.parent == 0)
            .map(|dir| (&*dir.name, dir.size))
            .collect();
        let mut items = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let size = match sizes.get(name.as_str()) {
                Some(size) => *size,
                None => file_size(&path)?,
            };
            items.push(Trashed {
                trashed_at: trashed_at(&path)?,
                path: path.to_string_lossy().into_owned(),
                name,
                original: None,
                size,
            });
        }
        Ok(items)
    }

    /// When Finder put the item in its current folder.
    pub fn trashed_at(path: &Path) -> Result<i64> {
        #[repr(C, packed(4))]
        struct Reply {
            length: u32,
            added: libc::timespec,
        }
        // SAFETY: `attrlist` is plain data for which zero is valid.
        let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.commonattr = libc::ATTR_CMN_ADDEDTIME;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: as above.
        let mut reply: Reply = unsafe { std::mem::zeroed() };
        // SAFETY: the pointers are valid, and the size is that of `reply`.
        let result = unsafe {
            libc::getattrlist(
                path.as_ptr(),
                (&raw mut wanted).cast(),
                (&raw mut reply).cast(),
                size_of::<Reply>(),
                libc::FSOPT_NOFOLLOW,
            )
        };
        anyhow::ensure!(result == 0, std::io::Error::last_os_error());
        let Reply { added, .. } = reply;
        Ok(added.tv_sec)
    }

    pub fn file_size(path: &Path) -> Result<u64> {
        Ok(fs::symlink_metadata(path)?.blocks() * 512)
    }
    /// Only Windows keeps a separate record of each item.
    pub fn forget(_: &Path) -> Result<()> {
        Ok(())
    }
    pub fn changed() {}
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    // The import library that comes with the Windows SDK leaves this function out.
    #[link(name = "shell32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn SHUpdateRecycleBinIcon();
    }

    pub use super::recycle::put;

    pub fn folder(volume: &Volume) -> Result<PathBuf> {
        Ok(Path::new(&volume.mount)
            .join("$Recycle.Bin")
            .join(user_id()?))
    }

    fn user_id() -> Result<String> {
        // SAFETY: every pointer refers to a live local, and both allocations are released.
        unsafe {
            let mut token = null_mut();
            anyhow::ensure!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
                std::io::Error::last_os_error()
            );
            let mut buffer = [0u64; 32];
            let mut length = 0;
            let found = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
                &mut length,
            );
            let error = std::io::Error::last_os_error();
            CloseHandle(token);
            anyhow::ensure!(found != 0, error);
            let mut text = null_mut();
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            anyhow::ensure!(
                ConvertSidToStringSidW(user.User.Sid, &mut text) != 0,
                std::io::Error::last_os_error()
            );
            let length = (0..).take_while(|index| *text.add(*index) != 0).count();
            let id = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(id)
        }
    }

    /// Each item is a pair: $R is the thing itself, $I holds its details.
    fn details_file(path: &Path) -> Result<PathBuf> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("$R"))
            .context("It is not a Recycle Bin item")?;
        Ok(path.with_file_name(format!("$I{name}")))
    }

    /// Size, time and original path, or `None` for an item that lost its details.
    fn details(path: &Path) -> Result<Option<(u64, i64, String)>> {
        let file = details_file(path)?;
        match fs::symlink_metadata(&file) {
            Ok(data) => ensure!(data.is_file(), "{} is not a file", file.display()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let details = super::parse_details(&fs::read(&file)?);
        Ok(Some(details.with_context(|| {
            format!("{} is damaged", file.display())
        })?))
    }

    pub fn list(folder: &Path) -> Result<Vec<Trashed>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("$R") {
                continue;
            }
            let path = entry.path();
            // Explorer does not show things without details, but they still use space.
            let (size, trashed_at, original) = match details(&path)? {
                Some((size, at, original)) => (size, at, Some(original)),
                None if entry.file_type()?.is_dir() => {
                    let size = inspect(&path).map_or(0, |tree| tree.dirs[0].size);
                    (size, self::trashed_at(&path)?, None)
                }
                None => (file_size(&path)?, self::trashed_at(&path)?, None),
            };
            items.push(Trashed {
                path: path.to_string_lossy().into_owned(),
                name: original
                    .as_ref()
                    .and_then(|original| original.rsplit('\\').next())
                    .unwrap_or(&name)
                    .into(),
                original,
                size,
                trashed_at,
            });
        }
        Ok(items)
    }

    pub fn trashed_at(path: &Path) -> Result<i64> {
        if let Some((_, at, _)) = details(path)? {
            return Ok(at);
        }
        let modified = fs::symlink_metadata(path)?.modified()?;
        Ok(modified.duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64)
    }

    pub fn file_size(path: &Path) -> Result<u64> {
        Ok(fs::symlink_metadata(path)?.len())
    }

    pub fn forget(path: &Path) -> Result<()> {
        match fs::remove_file(details_file(path)?) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(error).context("Cannot remove its Recycle Bin entry")
            }
            _ => Ok(()),
        }
    }

    pub fn changed() {
        // SAFETY: takes no arguments; only refreshes the desktop icon.
        unsafe { SHUpdateRecycleBinIcon() };
    }
}

/// Size, time and original path from a Recycle Bin `$I` file.
#[cfg(any(windows, test))]
fn parse_details(bytes: &[u8]) -> Option<(u64, i64, String)> {
    let number = |at: usize| Some(i64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
    let name = match number(0)? {
        1 => bytes.get(24..)?,
        2 => bytes.get(28..)?,
        _ => return None,
    };
    let units: Vec<u16> = name
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect();
    let seconds = number(16)? / 10_000_000 - 11_644_473_600;
    Some((
        number(8)?.max(0) as u64,
        seconds,
        String::from_utf16_lossy(&units),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    fn drive(mount: &Path) -> Volume {
        Volume {
            id: "test".into(),
            mount: mount.to_string_lossy().into_owned(),
            name: "Test".into(),
            kind: crate::volumes::VolumeKind::Drive,
            total: 0,
            free: 0,
            reserved: Vec::new(),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn deletes_only_what_was_chosen_in_the_trash() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let volume = drive(&mount);
        assert!(list(&volume).unwrap().is_empty());
        let trash = platform::folder(&volume).unwrap();
        fs::create_dir_all(trash.join("folder")).unwrap();
        fs::write(trash.join("folder/file"), vec![1; 100_000]).unwrap();
        fs::write(trash.join("other"), "x").unwrap();
        fs::write(mount.join("outside"), "x").unwrap();
        let listed = list(&volume).unwrap();
        let choice = |name: &str| {
            let item = listed.iter().find(|item| item.name == name).unwrap();
            Choice {
                path: item.path.clone(),
                trashed_at: item.trashed_at,
            }
        };
        let outside = Choice {
            path: mount.join("outside").to_string_lossy().into(),
            ..choice("other")
        };
        let later = Choice {
            trashed_at: 1,
            ..choice("other")
        };
        let outcomes = purge(&volume, &[outside, later, choice("folder")]);
        assert!(
            outcomes[0]
                .error
                .as_ref()
                .unwrap()
                .contains("not in the Trash")
        );
        assert!(
            outcomes[1]
                .error
                .as_ref()
                .unwrap()
                .contains("Something else")
        );
        assert!(outcomes[2].error.is_none() && outcomes[2].freed >= 100_000);
        assert!(mount.join("outside").exists() && trash.join("other").exists());
        assert!(!trash.join("folder").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_linked_trash_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let volume = drive(&mount);
        let trash = platform::folder(&volume).unwrap();
        let documents = mount.join("documents");
        fs::create_dir_all(documents.join(trash.file_name().unwrap())).unwrap();
        std::os::unix::fs::symlink(&documents, trash.parent().unwrap()).unwrap();
        assert!(list(&volume).is_err());
    }

    #[test]
    fn reads_recycle_bin_details() {
        let path: Vec<u8> = "C:\\Tmp\\ø.zip\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let time = (11_644_473_600i64 + 1_800_000_000) * 10_000_000;
        let mut bytes = Vec::new();
        for number in [2, 4096, time] {
            bytes.extend(i64::to_le_bytes(number));
        }
        bytes.extend(13u32.to_le_bytes());
        bytes.extend(&path);
        assert_eq!(
            parse_details(&bytes),
            Some((4096, 1_800_000_000, "C:\\Tmp\\ø.zip".into()))
        );
        assert_eq!(parse_details(&bytes[..20]), None);
    }
}
