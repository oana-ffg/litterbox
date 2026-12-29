//! LitterBox's own files.
use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, TryLockError},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

#[derive(Clone, Debug)]
pub struct Store {
    pub folder: PathBuf,
}

/// Held while scanning or cleaning, so the app and agents do not do either at the same time.
pub struct Busy(#[expect(dead_code, reason = "dropping the file releases the lock")] File);

impl Store {
    /// `LITTERBOX_DATA` points tests and experiments at a separate folder.
    pub fn open() -> Result<Self> {
        let folder = match std::env::var_os("LITTERBOX_DATA") {
            Some(folder) => folder.into(),
            None if cfg!(windows) => {
                PathBuf::from(std::env::var_os("APPDATA").context("APPDATA is not set")?)
                    .join("LitterBox")
            }
            None => std::env::home_dir()
                .context("Cannot find your home folder")?
                .join("Library/Application Support/LitterBox"),
        };
        fs::create_dir_all(&folder)
            .with_context(|| format!("Cannot create {}", folder.display()))?;
        Ok(Self { folder })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// The value in a JSON file, or the default when the file does not exist yet.
    pub fn read<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T> {
        let path = self.path(name);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("{} is damaged", path.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(error).with_context(|| format!("Cannot read {}", path.display())),
        }
    }

    pub fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        write_atomically(&self.path(name), &serde_json::to_vec_pretty(value)?)
    }

    pub fn busy(&self) -> Result<Busy> {
        self.try_busy()?
            .context("LitterBox is already scanning or cleaning. Try again when it is done.")
    }

    /// `None` when something else is scanning or cleaning.
    pub fn try_busy(&self) -> Result<Option<Busy>> {
        let file = File::create(self.path("busy.lock")).context("Cannot create the lock file")?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Busy(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error).context("Cannot lock LitterBox's data"),
        }
    }

    /// Read-modify-write access to the small state files that the app and agents share.
    pub fn exclusive(&self) -> Result<File> {
        let file = File::create(self.path("state.lock")).context("Cannot create the lock file")?;
        file.lock().context("Cannot lock LitterBox's data")?;
        Ok(file)
    }
}

/// Readers see either the old file or the complete new one.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut name = path
        .file_name()
        .context("File name missing")?
        .to_os_string();
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}-{count}.tmp", std::process::id()));
    let temporary = path.with_file_name(name);
    let write = || -> std::io::Result<()> {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    };
    write().with_context(|| format!("Cannot save {}", path.display()))
}
