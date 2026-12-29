//! The Trash on macOS and the Recycle Bin on Windows. Every drive has its own.
use crate::{cleanup::Outcome, volumes::Volume};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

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

/// Moves a file or folder to the Trash of the drive it is on.
pub fn put(path: &Path) -> Result<()> {
    platform::put(path).with_context(|| format!("Cannot move {} to the Trash", path.display()))
}

/// What is in a drive's Trash, newest first.
pub fn list(volume: &Volume) -> Result<Vec<Trashed>> {
    let mut items = platform::list(volume)
        .with_context(|| format!("Cannot open the Trash on {}", volume.name))?;
    items.sort_by_key(|item| std::cmp::Reverse(item.trashed_at));
    Ok(items)
}

/// Permanently deletes items that [`list`] returned.
pub fn purge(volume: &Volume, paths: &[String]) -> Result<Vec<Outcome>> {
    let items = list(volume)?;
    let outcomes = paths
        .iter()
        .map(|path| match items.iter().find(|item| item.path == *path) {
            Some(item) => {
                let result = platform::purge(Path::new(&item.path));
                Outcome {
                    path: path.clone(),
                    title: item.name.clone(),
                    freed: if result.is_ok() { item.size } else { 0 },
                    error: result.err().map(|error| format!("{error:#}")),
                }
            }
            None => Outcome {
                path: path.clone(),
                title: path.clone(),
                freed: 0,
                error: Some("It is no longer in the Trash".into()),
            },
        })
        .collect();
    platform::changed();
    Ok(outcomes)
}

fn delete(path: &Path) -> Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use crate::scan::{self, Options, Progress};
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    use std::{
        collections::HashMap,
        fs,
        io::ErrorKind,
        os::unix::{ffi::OsStrExt, fs::MetadataExt},
        path::PathBuf,
    };

    pub fn put(path: &Path) -> Result<()> {
        let path = path.to_str().context("The name is not valid text")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| anyhow::anyhow!("{}", error.localizedDescription()))
    }

    fn folder(volume: &Volume) -> Result<PathBuf> {
        if volume.mount == "/" {
            return Ok(std::env::home_dir()
                .context("Cannot find your home folder")?
                .join(".Trash"));
        }
        // SAFETY: always succeeds.
        let user = unsafe { libc::getuid() }.to_string();
        Ok(Path::new(&volume.mount).join(".Trashes").join(user))
    }

    pub fn list(volume: &Volume) -> Result<Vec<Trashed>> {
        let folder = folder(volume)?;
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            // The folder appears when something is first thrown away.
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                anyhow::bail!(
                    "macOS does not allow it. Give LitterBox Full Disk Access in System Settings"
                )
            }
            Err(error) => return Err(error.into()),
        };
        let options = Options {
            root: &folder,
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
                None => fs::symlink_metadata(&path)?.blocks() * 512,
            };
            items.push(Trashed {
                trashed_at: added(&path)?,
                path: path.to_string_lossy().into_owned(),
                name,
                original: None,
                size,
            });
        }
        Ok(items)
    }

    /// When Finder put the item in its current folder.
    fn added(path: &Path) -> Result<i64> {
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

    pub fn purge(path: &Path) -> Result<()> {
        delete(path)
    }
    pub fn changed() {}
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{fs, io::ErrorKind, os::windows::ffi::OsStrExt, path::PathBuf, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
        UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FOF_WANTNUKEWARNING,
            SHFILEOPSTRUCTW, SHFileOperationW,
        },
    };

    // The import library that comes with the Windows SDK leaves this function out.
    #[link(name = "shell32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn SHUpdateRecycleBinIcon();
    }

    pub fn put(path: &Path) -> Result<()> {
        // The list of names ends with an extra null.
        let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        // SAFETY: plain data for which zero is valid.
        let mut operation: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        operation.wFunc = FO_DELETE;
        operation.pFrom = from.as_ptr();
        // Windows asks first if something is too big for the Recycle Bin, instead of deleting it.
        operation.fFlags =
            (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
        // SAFETY: the structure and the names outlive the call.
        let result = unsafe { SHFileOperationW(&mut operation) };
        anyhow::ensure!(result == 0, "Windows reported error {result:#x}");
        anyhow::ensure!(operation.fAnyOperationsAborted == 0, "It was cancelled");
        Ok(())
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

    pub fn list(volume: &Volume) -> Result<Vec<Trashed>> {
        let folder = PathBuf::from(&volume.mount)
            .join("$Recycle.Bin")
            .join(user_id()?);
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut items = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // Each item is a pair: $I holds the details, $R the contents.
            let Some(suffix) = name.strip_prefix("$I") else {
                continue;
            };
            let contents = folder.join(format!("$R{suffix}"));
            if !contents.exists() {
                continue;
            }
            let details = fs::read(entry.path())?;
            let (size, trashed_at, original) =
                super::parse_details(&details).with_context(|| format!("{name} is damaged"))?;
            items.push(Trashed {
                path: contents.to_string_lossy().into_owned(),
                name: original.rsplit('\\').next().unwrap_or(&original).into(),
                original: Some(original),
                size,
                trashed_at,
            });
        }
        Ok(items)
    }

    pub fn purge(path: &Path) -> Result<()> {
        delete(path)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("The name is not valid text")?;
        let details = name.replacen("$R", "$I", 1);
        fs::remove_file(path.with_file_name(details)).context("Cannot remove its Recycle Bin entry")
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
