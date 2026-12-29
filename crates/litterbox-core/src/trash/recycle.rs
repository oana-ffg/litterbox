//! Moves things to the Recycle Bin.
//!
//! Windows' own function for this deletes what it cannot recycle, such as things that are too
//! large, and only says so afterwards. Here an item is renamed into the Recycle Bin's folder with
//! the same record next to it that Windows writes, and a rename never deletes anything.
use super::{Details, encode_details, platform};
use crate::{cleanup::ensure_plain, volumes};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    hash::{BuildHasher, RandomState},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    Storage::FileSystem::GetVolumeNameForVolumeMountPointW,
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
};

/// What somebody chose for the Recycle Bin of one drive. `None` while nobody changed it and
/// Windows did not need it yet.
fn setting(volume: &str, name: &str) -> Result<Option<u32>> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let key =
        format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{volume}");
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: the names are null-terminated, and `value` has room for `size` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(&key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(Some(value)),
        ERROR_FILE_NOT_FOUND => Ok(None),
        error => Err(std::io::Error::from_raw_os_error(error as i32))
            .context("Cannot read the Recycle Bin's settings"),
    }
}

/// Windows makes room in a full Recycle Bin by itself, so nothing goes in that it cannot hold.
fn ensure_fits(drive: &str, size: u64) -> Result<()> {
    let root: Vec<u16> = drive.encode_utf16().chain([0]).collect();
    let mut name = [0u16; 50];
    // SAFETY: `root` is null-terminated, and the length is that of `name`.
    let found = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    ensure!(found != 0, std::io::Error::last_os_error());
    let name = String::from_utf16_lossy(&name);
    let volume = name
        .split_once("Volume")
        .and_then(|(_, id)| id.split_once('\\'))
        .context("Windows returned an invalid drive name")?
        .0;
    ensure!(
        setting(volume, "NukeOnDelete")?.unwrap_or(0) == 0,
        "The Recycle Bin is turned off for this drive"
    );
    let capacity = match setting(volume, "MaxCapacity")? {
        Some(megabytes) => u64::from(megabytes) << 20,
        // Windows starts with 5 to 10 percent.
        None => volumes::find(&volumes::list()?, drive)?.total / 20,
    };
    ensure!(
        size <= capacity,
        "It is larger than the Recycle Bin of this drive. You can make that bigger in its properties"
    );
    Ok(())
}

/// Six letters and digits, like the names Windows makes up.
fn random_name() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut number = RandomState::new().hash_one(());
    let mut letter = || {
        let letter = LETTERS[(number % LETTERS.len() as u64) as usize];
        number /= LETTERS.len() as u64;
        char::from(letter)
    };
    (0..6).map(|_| letter()).collect()
}

pub fn put(path: &Path, size: u64) -> Result<Option<PathBuf>> {
    let original = path.to_str().context("The name is not valid text")?;
    let drive = original
        .get(..3)
        .filter(|drive| drive.ends_with(":\\"))
        .context("Only drives in this computer have a Recycle Bin")?;
    ensure_fits(drive, size)?;
    let bin = platform::own_folder(drive)?;
    ensure!(
        bin.is_dir(),
        "This drive has no Recycle Bin yet. Delete any file on it in Explorer first"
    );
    ensure_plain(&bin).context("The Recycle Bin is a link to another folder")?;
    let record_of_it = encode_details(&Details::new(original, size, crate::now()));
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    for _ in 0..20 {
        let name = random_name() + &extension;
        let (item, record) = (bin.join(format!("$R{name}")), bin.join(format!("$I{name}")));
        // Renaming would replace a file with the same name.
        if fs::symlink_metadata(&item).is_ok() {
            continue;
        }
        let mut file = match fs::File::create_new(&record) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            file => file.context("Cannot write to the Recycle Bin")?,
        };
        let moved = file
            .write_all(&record_of_it)
            .and_then(|()| fs::rename(path, &item));
        if let Err(error) = moved {
            drop(file);
            fs::remove_file(&record).context("Cannot remove the record of a failed move")?;
            return Err(error).context("Something may be using it");
        }
        platform::changed();
        return Ok(Some(item));
    }
    bail!("Cannot find a free name in the Recycle Bin")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{store::Store, trash, volumes};

    #[test]
    fn recycles_restores_and_purges_a_folder() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let folder = folder
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        let folder = Path::new(&folder).join("litterbox test");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file"), vec![1; 100_000]).unwrap();
        let drives = volumes::list().unwrap();
        let drive = volumes::containing(&drives, &folder.to_string_lossy()).unwrap();
        let store = Store {
            folder: temp.path().into(),
        };
        let recycle = || {
            let moved = trash::put(&store, drive, &folder, 100_000).unwrap();
            assert!(!folder.exists() && moved.error.is_none());
            moved.item.unwrap()
        };
        let choice = recycle();
        let listed = trash::list(&store, drive).unwrap();
        let item = listed.iter().find(|item| item.path == choice.path).unwrap();
        assert_eq!(item.identity, choice.identity);
        assert_eq!(item.original.as_deref().map(Path::new), Some(&*folder));
        let outcome = trash::restore(&store, drive, &[choice]).remove(0);
        assert_eq!(outcome.error, None);
        assert!(folder.join("file").exists());

        let choice = recycle();
        let outcome = trash::purge(drive, std::slice::from_ref(&choice)).remove(0);
        assert_eq!(outcome.error, None);
        assert!(!Path::new(&choice.path).exists() && !folder.exists());
    }

    #[test]
    fn refuses_what_the_recycle_bin_cannot_hold() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().canonicalize().unwrap().join("file");
        let file = file
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        std::fs::write(&file, "x").unwrap();
        let refused = put(Path::new(&file), u64::MAX).unwrap_err();
        assert!(refused.to_string().contains("larger"), "{refused}");
        let shared = Path::new(r"\\localhost").join(file.replacen(":\\", "$\\", 1));
        assert!(put(&shared, 1).is_err());
        assert!(Path::new(&file).exists());
    }
}
