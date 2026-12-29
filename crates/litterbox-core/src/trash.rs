//! The Trash on macOS and the Recycle Bin on Windows. Every drive has its own.
#[cfg(windows)]
mod recycle;

use crate::{
    cleanup::{Outcome, ensure_plain, inspect},
    identity, scan,
    store::Store,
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
    /// Changes when it is thrown away again, or when something else takes its name.
    pub identity: String,
    pub name: String,
    /// Where it was, when the system or LitterBox remembers.
    pub original: Option<String>,
    pub size: u64,
    /// Not every drive remembers it.
    pub trashed_at: Option<i64>,
}

/// A thing in the Trash that somebody looked at, to delete it or to put it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub path: String,
    pub identity: String,
}
impl Choice {
    /// What is at a path in the Trash now.
    pub(crate) fn now(volume: &Volume, path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_string_lossy().into_owned(),
            identity: identify(volume, path, &platform::discarded(path)?.1)?,
        })
    }
    fn name(&self) -> String {
        let name = Path::new(&self.path).file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

/// Something that is in the Trash now, whatever else went wrong.
pub(crate) struct Moved {
    /// How to find it there, if it can also be put back.
    pub item: Option<Choice>,
    pub error: Option<anyhow::Error>,
}

/// Where LitterBox moved something from. macOS does not tell.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Origin {
    /// The [`Choice::identity`] in the Trash.
    trash: String,
    name: String,
    /// Where it was on its drive, which can get another name.
    place: PathBuf,
}
impl Origin {
    fn on(&self, volume: &Volume) -> String {
        let path = Path::new(&volume.mount).join(&self.place);
        path.to_string_lossy().into_owned()
    }
}
const ORIGINS: &str = "origins.json";

/// Keeps [`Origin`]s, and other programs from changing them meanwhile.
struct Origins<'s> {
    store: &'s Store,
    all: Vec<Origin>,
    _lock: fs::File,
}
impl<'s> Origins<'s> {
    /// Fails while nothing can be saved, so open it before moving anything.
    fn open(store: &'s Store, volume: &Volume) -> Result<Self> {
        let _lock = store.exclusive()?;
        let mut all: Vec<Origin> = store.read(ORIGINS)?;
        if let Some(folder) = folder(volume)? {
            // The Trash of another drive may not be connected.
            let own = format!("{}:", volume.id);
            all.retain(|origin| {
                !origin.trash.starts_with(&own) || !is_gone(&folder.join(&origin.name))
            });
        }
        store.write(ORIGINS, &all)?;
        Ok(Self { store, all, _lock })
    }
    fn add(&mut self, volume: &Volume, from: &Path, item: &Choice) -> Result<()> {
        self.all.push(Origin {
            trash: item.identity.clone(),
            name: item.name(),
            place: from.strip_prefix(&volume.mount)?.into(),
        });
        self.store.write(ORIGINS, &self.all)
    }
}

fn is_gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

/// Moves a file or folder of this size to the Trash of its drive. An error means that nothing was
/// touched.
pub(crate) fn put(store: &Store, volume: &Volume, path: &Path, size: u64) -> Result<Moved> {
    let mut origins = match platform::REMEMBERS {
        true => None,
        false => Some(Origins::open(store, volume)?),
    };
    let moved = platform::put(path, size)
        .with_context(|| format!("Cannot move {} to the Trash", path.display()))?;
    let remember = || {
        let item = Choice::now(volume, &moved.context("the system does not say where")?)?;
        if let Some(origins) = &mut origins {
            origins.add(volume, path, &item)?;
        }
        Ok::<_, anyhow::Error>(item)
    };
    Ok(match remember() {
        Ok(item) => Moved {
            item: Some(item),
            error: None,
        },
        Err(error) => Moved {
            item: None,
            error: Some(error.context("It is in the Trash, but LitterBox cannot put it back")),
        },
    })
}

/// Two names in the Trash can be the same file, and the same file can be put back and thrown away
/// again. Neither is what somebody chose before. `discarded` is a time in whatever form the system
/// keeps it.
fn identify(volume: &Volume, path: &Path, discarded: &str) -> Result<String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(format!(
        "{}:{discarded}:{name}",
        identity::of(volume, path)?
    ))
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
pub fn list(store: &Store, volume: &Volume) -> Result<Vec<Trashed>> {
    let list = || match folder(volume)? {
        Some(folder) => platform::list(volume, &folder),
        None => Ok(Vec::new()),
    };
    let mut items = list().with_context(|| format!("Cannot open the Trash on {}", volume.name))?;
    if !platform::REMEMBERS {
        let origins: Vec<Origin> = store.read(ORIGINS)?;
        for item in &mut items {
            let origin = origins.iter().find(|origin| origin.trash == item.identity);
            item.original = origin.map(|origin| origin.on(volume));
        }
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.trashed_at));
    Ok(items)
}

/// Permanently deletes things that [`list`] returned.
pub fn purge(volume: &Volume, choices: &[Choice]) -> Vec<Outcome> {
    let outcomes = choices
        .iter()
        .map(|choice| {
            let title = choice.name();
            match purge_one(volume, choice) {
                Ok((freed, error)) => Outcome {
                    path: choice.path.clone(),
                    title,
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

/// Puts things that [`list`] returned back where they were.
pub fn restore(store: &Store, volume: &Volume, choices: &[Choice]) -> Vec<Outcome> {
    let outcomes = choices
        .iter()
        .map(|choice| match restore_one(store, volume, choice) {
            Ok((original, error)) => Outcome {
                path: original,
                title: choice.name(),
                error: error.map(|error| format!("It is back, but {error:#}")),
                ..Outcome::default()
            },
            Err(error) => Outcome::failed(&choice.path, &choice.name(), &error),
        })
        .collect();
    platform::changed();
    outcomes
}

/// Returns where it is now, and what went wrong after that. An error means that it is still in the
/// Trash.
fn restore_one(
    store: &Store,
    volume: &Volume,
    choice: &Choice,
) -> Result<(String, Option<anyhow::Error>)> {
    let path = Path::new(&choice.path);
    ensure_chosen(volume, choice)?;
    let original = if platform::REMEMBERS {
        platform::original(path)?
    } else {
        let origins: Vec<Origin> = store.read(ORIGINS)?;
        let origin = origins
            .iter()
            .find(|origin| origin.trash == choice.identity);
        origin.map(|origin| origin.on(volume))
    };
    let original = original.context("LitterBox does not know where it was")?;
    let place = Path::new(&original);
    ensure_free(volume, place)?;
    fs::create_dir_all(place.parent().context("It was a drive")?)?;
    fs::rename(path, place).with_context(|| format!("Cannot move it to {original}"))?;
    Ok((original, platform::forget(path).err()))
}

/// Refuses a place that is taken, on another drive, or behind a link that was not there before.
fn ensure_free(volume: &Volume, place: &Path) -> Result<()> {
    let shown = place.display();
    ensure!(
        place.starts_with(&volume.mount),
        "It was at {shown}, which is not on {} now",
        volume.name
    );
    if !is_gone(place) {
        fs::symlink_metadata(place)?;
        anyhow::bail!("Something else is at {shown} now. Move that away first");
    }
    let folder = place
        .ancestors()
        .find(|folder| fs::symlink_metadata(folder).is_ok())
        .context("The drive is gone")?;
    ensure_plain(folder)
        .and_then(|()| identity::of(volume, folder))
        .with_context(|| format!("{} is not the folder it was", folder.display()))?;
    Ok(())
}

/// Checks that something is in the Trash and still is what somebody chose.
fn ensure_chosen(volume: &Volume, choice: &Choice) -> Result<fs::FileType> {
    let path = Path::new(&choice.path);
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
        Choice::now(volume, path)? == *choice,
        "The Trash changed since you looked at it. Look at it again"
    );
    Ok(kind)
}

/// Returns the bytes it freed, and what went wrong after it started. An error means that nothing
/// was touched.
fn purge_one(volume: &Volume, choice: &Choice) -> Result<(u64, Option<anyhow::Error>)> {
    let path = Path::new(&choice.path);
    let kind = ensure_chosen(volume, choice)?;
    if !kind.is_dir() {
        let freeable = if scan::place_of(path)?.links > 1 {
            // It has another name, which keeps its contents.
            0
        } else {
            platform::unshared(path)?
        };
        fs::remove_file(path)?;
        return Ok((freeable, platform::forget(path).err()));
    }
    purge_folder(volume, choice, &inspect(path)?)
}

/// Deletes a folder, if it still is the one with this identity.
fn delete(volume: &Volume, path: &Path, own: &str) -> Result<()> {
    ensure!(
        identity::of(volume, path)? == own,
        "Something else took its place"
    );
    Ok(fs::remove_dir_all(path)?)
}

fn is_denied(error: &anyhow::Error) -> bool {
    let error = error.downcast_ref::<std::io::Error>();
    error.is_some_and(|error| error.kind() == ErrorKind::PermissionDenied)
}

fn purge_folder(
    volume: &Volume,
    choice: &Choice,
    tree: &scan::Tree,
) -> Result<(u64, Option<anyhow::Error>)> {
    let path = Path::new(&choice.path);
    let size = tree.dirs[0].freeable;
    // Looking through a big folder takes a while.
    ensure_chosen(volume, choice)?;
    let own = identity::of(volume, path)?;
    let remove = || {
        match delete(volume, path, &own) {
            Err(error) if is_denied(&error) => {
                platform::unlock(tree)?;
                delete(volume, path, &own)?;
            }
            deleted => deleted?,
        }
        platform::forget(path)
    };
    // From here on, a failure must not look as if nothing happened.
    let result = remove().context("Cannot delete everything in it");
    let left = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        // What cannot be measured is not counted as freed.
        _ => inspect(path).map_or(size, |tree| tree.dirs[0].freeable),
    };
    Ok((size.saturating_sub(left), result.err()))
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use crate::scan::{Options, Progress};
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    use std::{
        collections::HashMap,
        os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
        },
    };

    /// The Trash has no limit on macOS.
    pub fn put(path: &Path, _: u64) -> Result<Option<PathBuf>> {
        let path = path.to_str().context("The name is not valid text")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let mut moved = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut moved))
            .map_err(|error| anyhow::anyhow!("{}", error.localizedDescription()))?;
        let moved = moved.and_then(|url| url.path());
        Ok(moved.map(|path| path.to_string().into()))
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

    pub fn list(volume: &Volume, folder: &Path) -> Result<Vec<Trashed>> {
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
            let (trashed_at, stamp) = discarded(&path)?;
            items.push(Trashed {
                trashed_at,
                identity: identify(volume, &path, &stamp)?,
                path: path.to_string_lossy().into_owned(),
                name,
                original: None,
                size,
            });
        }
        Ok(items)
    }

    /// When it was thrown away, if the drive remembers, and a stamp that changes when it is thrown
    /// away again.
    pub fn discarded(path: &Path) -> Result<(Option<i64>, String)> {
        let added = match attribute::<libc::timespec>(path, libc::ATTR_CMN_ADDEDTIME, 0) {
            Ok(added) => Some(added).filter(|added| added.tv_sec > 0),
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => None,
            Err(error) => return Err(error.into()),
        };
        Ok(match added {
            Some(added) => (
                Some(added.tv_sec),
                format!("{}.{:09}", added.tv_sec, added.tv_nsec),
            ),
            None => {
                // Moving something changes this too.
                let data = fs::symlink_metadata(path)?;
                (None, format!("{}.{:09}", data.ctime(), data.ctime_nsec()))
            }
        })
    }

    /// Asks for one attribute, whose layout is that of `T`.
    fn attribute<T: Copy>(path: &Path, common: u32, extended: u32) -> std::io::Result<T> {
        #[repr(C, packed(4))]
        struct Reply<T> {
            length: u32,
            value: T,
        }
        const EXTENDED: u32 = 0x20;
        // SAFETY: `attrlist` is plain data for which zero is valid.
        let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.commonattr = common;
        wanted.forkattr = extended;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let mut reply = std::mem::MaybeUninit::<Reply<T>>::uninit();
        // SAFETY: the pointers are valid, and the size is that of `reply`.
        let result = unsafe {
            libc::getattrlist(
                path.as_ptr(),
                (&raw mut wanted).cast(),
                reply.as_mut_ptr().cast(),
                size_of::<Reply<T>>(),
                libc::FSOPT_NOFOLLOW | EXTENDED,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: macOS filled in the length. When that covers the value, it filled that in too.
        unsafe {
            let length = (&raw const (*reply.as_ptr()).length).read_unaligned();
            if (length as usize) < size_of::<Reply<T>>() {
                return Err(std::io::Error::other(
                    "macOS returned a truncated attribute",
                ));
            }
            Ok((&raw const (*reply.as_ptr()).value).read_unaligned())
        }
    }

    pub fn file_size(path: &Path) -> Result<u64> {
        Ok(fs::symlink_metadata(path)?.blocks() * 512)
    }
    /// What a file does not share with copies of it.
    pub fn unshared(path: &Path) -> Result<u64> {
        match attribute(path, 0, libc::ATTR_CMNEXT_PRIVATESIZE) {
            // Only APFS shares blocks between copies.
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => file_size(path),
            size => Ok(size?),
        }
    }
    /// Go and others protect their folders against changes, also by their owner.
    pub fn unlock(tree: &scan::Tree) -> std::io::Result<()> {
        for dir in 0..tree.dirs.len() as u32 {
            let path = tree.path(dir);
            let mode = match fs::symlink_metadata(&path) {
                Ok(data) if data.is_dir() => data.mode(),
                // Some of it is gone already.
                _ => continue,
            };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o700))?;
        }
        Ok(())
    }
    /// Only Windows keeps a separate record of each item.
    pub const REMEMBERS: bool = false;
    pub fn original(_: &Path) -> Result<Option<String>> {
        Ok(None)
    }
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
        own_folder(&volume.mount)
    }
    pub fn own_folder(drive: &str) -> Result<PathBuf> {
        Ok(Path::new(drive).join("$Recycle.Bin").join(user_id()?))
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

    /// `None` for an item that lost its details.
    fn details(path: &Path) -> Result<Option<Details>> {
        let file = details_file(path)?;
        match fs::symlink_metadata(&file) {
            Ok(data) => ensure!(data.is_file(), "{} is not a file", file.display()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        // A damaged record is as good as none: the item is still listed, under its raw name.
        Ok(super::parse_details(&fs::read(&file)?))
    }

    /// When it was thrown away, and a stamp that changes when it is thrown away again.
    pub fn discarded(path: &Path) -> Result<(Option<i64>, String)> {
        Ok(stamp(details(path)?.as_ref()))
    }
    fn stamp(details: Option<&Details>) -> (Option<i64>, String) {
        details.map_or((None, String::new()), |details| {
            (Some(details.seconds()), details.time.to_string())
        })
    }

    pub fn list(volume: &Volume, folder: &Path) -> Result<Vec<Trashed>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("$R") {
                continue;
            }
            let path = entry.path();
            // Explorer does not show things without details, but they still use space.
            let details = details(&path)?;
            let (trashed_at, stamp) = stamp(details.as_ref());
            let (size, original) = match details {
                Some(details) => (details.size, Some(details.original)),
                None if entry.file_type()?.is_dir() => {
                    (inspect(&path).map_or(0, |tree| tree.dirs[0].size), None)
                }
                None => (file_size(&path)?, None),
            };
            items.push(Trashed {
                identity: identify(volume, &path, &stamp)?,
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

    pub fn file_size(path: &Path) -> Result<u64> {
        Ok(fs::symlink_metadata(path)?.len())
    }
    /// Copies share nothing on Windows.
    pub use file_size as unshared;

    pub const REMEMBERS: bool = true;
    pub fn original(path: &Path) -> Result<Option<String>> {
        Ok(details(path)?.map(|details| details.original))
    }
    /// Read-only folders do not stop anything on Windows.
    pub fn unlock(_: &scan::Tree) -> std::io::Result<()> {
        Ok(())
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

/// What a Recycle Bin `$I` file says about its item.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq)]
struct Details {
    original: String,
    size: u64,
    /// In units of 100 nanoseconds since 1601.
    time: i64,
}

#[cfg(any(windows, test))]
impl Details {
    const SECOND: i64 = 10_000_000;
    /// Seconds from 1601 to 1970.
    const EPOCH: i64 = 11_644_473_600;

    fn new(original: &str, size: u64, at: i64) -> Self {
        Self {
            original: original.into(),
            size,
            time: (at + Self::EPOCH) * Self::SECOND,
        }
    }
    fn seconds(&self) -> i64 {
        self.time / Self::SECOND - Self::EPOCH
    }
}

/// Reads a `$I` file, or returns `None` when it is damaged.
#[cfg(any(windows, test))]
fn parse_details(bytes: &[u8]) -> Option<Details> {
    let number = |at: usize| Some(i64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
    let version = number(0)?;
    let name = match version {
        // Before Windows 10, the path had a fixed size.
        1 => bytes.get(24..).filter(|name| name.len() == 520)?,
        2 => {
            let length = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?) as usize;
            bytes.get(28..).filter(|name| name.len() == length * 2)?
        }
        _ => return None,
    };
    let units: Vec<u16> = name
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let end = units.iter().position(|unit| *unit == 0)?;
    if version == 2 && end + 1 != units.len() {
        return None;
    }
    let details = Details {
        original: String::from_utf16(&units[..end]).ok()?,
        size: number(8)?.try_into().ok()?,
        time: number(16)?,
    };
    (is_item_path(&details.original) && details.seconds() > 0).then_some(details)
}

/// Whether a Windows path names something on a drive or a share, and not the drive itself.
#[cfg(any(windows, test))]
fn is_item_path(path: &str) -> bool {
    let share = path.strip_prefix(r"\\?\UNC\").or_else(|| {
        let share = path.strip_prefix(r"\\")?;
        (!share.starts_with(['?', '.'])).then_some(share)
    });
    let local = path.strip_prefix(r"\\?\").unwrap_or(path);
    let (names, least) = match (share, local.split_once(r":\")) {
        // The computer and the share come first.
        (Some(names), _) => (names, 3),
        (None, Some((drive, names)))
            if drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic() =>
        {
            (names, 1)
        }
        _ => return false,
    };
    names.split('\\').count() >= least
        && names
            .split('\\')
            .all(|name| !["", ".", ".."].contains(&name) && !name.contains('/'))
}

/// What [`parse_details`] reads, in the layout of Windows 10 and later.
#[cfg(any(windows, test))]
fn encode_details(details: &Details) -> Vec<u8> {
    let path: Vec<u16> = details.original.encode_utf16().chain([0]).collect();
    let mut bytes = Vec::new();
    bytes.extend(2i64.to_le_bytes());
    bytes.extend(details.size.to_le_bytes());
    bytes.extend(details.time.to_le_bytes());
    bytes.extend((path.len() as u32).to_le_bytes());
    bytes.extend(path.iter().flat_map(|unit| unit.to_le_bytes()));
    bytes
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
        let store = Store {
            folder: mount.clone(),
        };
        assert!(list(&store, &volume).unwrap().is_empty());
        let trash = platform::folder(&volume).unwrap();
        fs::create_dir_all(trash.join("folder")).unwrap();
        fs::write(trash.join("folder/file"), vec![1; 100_000]).unwrap();
        fs::write(trash.join("other"), "x").unwrap();
        fs::write(mount.join("outside"), "x").unwrap();
        let listed = list(&store, &volume).unwrap();
        let choice = |name: &str| {
            let item = listed.iter().find(|item| item.name == name).unwrap();
            Choice {
                path: item.path.clone(),
                identity: item.identity.clone(),
            }
        };
        let outside = Choice {
            path: mount.join("outside").to_string_lossy().into(),
            ..choice("other")
        };
        let replaced = choice("other");
        fs::rename(trash.join("other"), mount.join("restored")).unwrap();
        fs::write(trash.join("other"), "y").unwrap();
        // Another name keeps its contents, so deleting this one frees nothing.
        fs::write(trash.join("linked"), vec![1; 100_000]).unwrap();
        fs::hard_link(trash.join("linked"), mount.join("kept")).unwrap();
        let listed_again = list(&store, &volume).unwrap();
        let linked = listed_again.iter().find(|item| item.name == "linked");
        let linked = Choice {
            identity: linked.unwrap().identity.clone(),
            path: linked.unwrap().path.clone(),
        };
        let outcomes = purge(&volume, &[outside, replaced, choice("folder"), linked]);
        assert_eq!((outcomes[3].freed, &outcomes[3].error), (0, &None));
        assert!(
            outcomes[0]
                .error
                .as_ref()
                .unwrap()
                .contains("not in the Trash")
        );
        assert!(outcomes[1].error.as_ref().unwrap().contains("changed"));
        assert!(outcomes[2].error.is_none() && outcomes[2].freed >= 100_000);
        assert!(mount.join("outside").exists() && trash.join("other").exists());
        assert!(!trash.join("folder").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn leaves_a_folder_that_took_the_name_meanwhile() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let store = Store {
            folder: mount.clone(),
        };
        let (volume, _, choice) = thrown_away(&mount, &store);
        let path = Path::new(&choice.path);
        let tree = inspect(path).unwrap();
        let own = identity::of(&volume, path).unwrap();
        fs::rename(path, mount.join("taken out")).unwrap();
        fs::create_dir(path).unwrap();
        fs::write(path.join("thesis.txt"), "x").unwrap();
        let refused = purge_folder(&volume, &choice, &tree).unwrap_err();
        assert!(refused.to_string().contains("changed"), "{refused}");
        // Before every attempt, also after unlocking the folders took a while.
        let refused = delete(&volume, path, &own).unwrap_err();
        assert!(refused.to_string().contains("took its place"), "{refused}");
        assert!(path.join("thesis.txt").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_choice_ends_when_the_file_is_put_back() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let volume = drive(&mount);
        let store = Store {
            folder: mount.clone(),
        };
        let trash = platform::folder(&volume).unwrap();
        fs::create_dir_all(&trash).unwrap();
        let (file, other) = (trash.join("file"), trash.join("other"));
        fs::write(&file, "x").unwrap();
        fs::hard_link(&file, &other).unwrap();
        let choices: Vec<Choice> = list(&store, &volume)
            .unwrap()
            .into_iter()
            .map(|Trashed { path, identity, .. }| Choice { path, identity })
            .collect();
        assert_ne!(choices[0].identity, choices[1].identity);
        fs::rename(&file, mount.join("file")).unwrap();
        fs::rename(mount.join("file"), &file).unwrap();
        for outcome in purge(&volume, &choices) {
            let again = Path::new(&outcome.path) == file;
            assert_eq!(outcome.error.is_some(), again, "{outcome:?}");
        }
        assert!(file.exists() && !other.exists());
    }

    /// A drive with a folder in its Trash that was in `project/cache`.
    #[cfg(target_os = "macos")]
    fn thrown_away(mount: &Path, store: &Store) -> (Volume, PathBuf, Choice) {
        let volume = drive(mount);
        let trash = platform::folder(&volume).unwrap();
        fs::create_dir_all(&trash).unwrap();
        let place = mount.join("project/cache");
        fs::create_dir_all(&place).unwrap();
        fs::write(place.join("file"), "x").unwrap();
        let mut origins = Origins::open(store, &volume).unwrap();
        fs::rename(&place, trash.join("cache")).unwrap();
        let choice = Choice::now(&volume, &trash.join("cache")).unwrap();
        origins.add(&volume, &place, &choice).unwrap();
        (volume, place, choice)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn puts_things_back_unless_something_took_their_place() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let store = Store {
            folder: mount.clone(),
        };
        let (volume, place, choice) = thrown_away(&mount, &store);
        let project = place.parent().unwrap();
        let restore = || restore(&store, &volume, std::slice::from_ref(&choice)).remove(0);
        let listed = list(&store, &volume).unwrap();
        assert_eq!(listed[0].original.as_deref(), place.to_str());

        fs::create_dir(&place).unwrap();
        assert!(restore().error.unwrap().contains("Something else"));
        fs::remove_dir(&place).unwrap();
        // The project became a link to another folder.
        let elsewhere = mount.join("elsewhere");
        fs::rename(project, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, project).unwrap();
        assert!(restore().error.unwrap().contains("not the folder it was"));
        assert!(!elsewhere.join("cache").exists());
        fs::remove_file(project).unwrap();

        // The project is gone altogether.
        assert_eq!(restore().error, None);
        assert!(place.join("file").exists());
        assert!(restore().error.unwrap().contains("no longer in the Trash"));
        assert!(Origins::open(&store, &volume).unwrap().all.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn remembers_places_on_drives_that_come_and_go() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let store = Store {
            folder: root.clone(),
        };
        let (old, new) = (root.join("Old name"), root.join("New name"));
        thrown_away(&old, &store);
        fs::rename(&old, &new).unwrap();
        let another = Volume {
            id: "another".into(),
            ..drive(&old)
        };
        fs::create_dir_all(platform::folder(&another).unwrap()).unwrap();
        Origins::open(&store, &another).unwrap();

        let volume = drive(&new);
        let listed = list(&store, &volume).unwrap().remove(0);
        let place = new.join("project/cache");
        assert_eq!(listed.original.as_deref(), place.to_str());
        let choice = Choice {
            path: listed.path,
            identity: listed.identity,
        };
        assert_eq!(restore(&store, &volume, &[choice])[0].error, None);
        assert!(place.join("file").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn deletes_folders_that_are_protected_against_changes() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let volume = drive(&mount);
        let module = platform::folder(&volume).unwrap().join("mod");
        fs::create_dir_all(module.join("inner")).unwrap();
        fs::write(module.join("inner/file"), "x").unwrap();
        for folder in [module.join("inner"), module.clone()] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let choice = Choice::now(&volume, &module).unwrap();
        assert_eq!(purge(&volume, &[choice])[0].error, None);
        assert!(!module.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_linked_trash_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().canonicalize().unwrap();
        let volume = drive(&mount);
        let store = Store {
            folder: mount.clone(),
        };
        let trash = platform::folder(&volume).unwrap();
        let documents = mount.join("documents");
        fs::create_dir_all(documents.join(trash.file_name().unwrap())).unwrap();
        std::os::unix::fs::symlink(&documents, trash.parent().unwrap()).unwrap();
        assert!(list(&store, &volume).is_err());
    }

    #[test]
    fn reads_recycle_bin_details() {
        let details = Details::new("C:\\Tmp\\ø.zip", 4096, 1_800_000_000);
        assert_eq!(details.seconds(), 1_800_000_000);
        let bytes = encode_details(&details);
        // Version, size, time, length of the path, path.
        assert_eq!(
            bytes[..16],
            [2, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(bytes[24..32], [13, 0, 0, 0, b'C', 0, b':', 0]);
        assert_eq!(parse_details(&bytes), Some(details));
        let changed = |at: usize, with: &[u8]| {
            let mut bytes = bytes.clone();
            bytes[at..at + with.len()].copy_from_slice(with);
            bytes
        };
        for damaged in [
            bytes[..20].to_vec(),
            bytes[..bytes.len() - 2].to_vec(),
            changed(8, &[255; 8]),
            changed(16, &[0; 8]),
            // The path ends early, or is not one.
            changed(36, &[0, 0]),
            changed(30, b"x"),
        ] {
            assert_eq!(parse_details(&damaged), None);
        }
        for path in [
            r"1:\bad",
            r"\\",
            r"\\server",
            r"\\?\UNC\server",
            r"\\?\UNC\server\share",
            r"C:\folder\..",
            r"C:\folder/..",
            r"\\server\share",
            r"C:\",
            r"C:\a\",
            "ø:\\a",
        ] {
            assert!(!is_item_path(path), "{path}");
        }
        for path in [
            r"C:\a",
            r"\\server\share\a",
            r"\\?\C:\a",
            r"\\?\UNC\server\share\a",
        ] {
            assert!(is_item_path(path), "{path}");
        }
    }
}
