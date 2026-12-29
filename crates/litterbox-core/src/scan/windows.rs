//! Directory listing through `GetFileInformationByHandleEx`, which returns allocated sizes and
//! file IDs without opening each file, so OneDrive placeholders are never downloaded.
use super::{Contents, Entry, FileEntry, Place, Shared};
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::ERROR_NO_MORE_FILES,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileIdBothDirectoryInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    },
    System::Threading::{
        GetCurrentProcess, PROCESS_MODE_BACKGROUND_BEGIN, PROCESS_MODE_BACKGROUND_END,
        SetPriorityClass,
    },
};

const BUFFER: usize = 256 * 1024;
const RECALLED: u32 = FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
/// Seconds between the Windows (1601) and Unix (1970) epochs.
const EPOCH_OFFSET: i64 = 11_644_473_600;

/// Reusable per-thread buffer. `u64` elements keep the kernel's records aligned.
pub(super) struct Lister(Vec<u64>);

/// `\\?\` lifts the 260-character path limit that deep `node_modules` folders exceed.
fn extended(path: &Path) -> PathBuf {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    if wide.starts_with(&prefix) {
        return path.to_path_buf();
    }
    let mut full = std::ffi::OsString::from(r"\\?\");
    full.push(path);
    full.into()
}

/// Opens links themselves, not what they lead to.
fn open(path: &Path, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(extended(path))
}

pub(super) fn place_of(path: &Path) -> io::Result<Place> {
    let file = open(path, FILE_READ_ATTRIBUTES)?;
    // SAFETY: plain data for which zero is valid.
    let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open and `found` is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut found) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Place {
        device: found.dwVolumeSerialNumber.into(),
        file: u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow),
        links: found.nNumberOfLinks.into(),
        elsewhere: found.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0
            && found.dwFileAttributes & RECALLED != 0,
    })
}

/// Cloud-storage folders are reparse points too, but hold this volume's own files.
fn is_cloud_tag(tag: u32) -> bool {
    tag & 0xFFFF_0FFF == 0x9000_001A
}

impl Lister {
    pub(super) fn new() -> Self {
        Self(vec![0; BUFFER / 8])
    }

    pub(super) fn list(
        &mut self,
        path: &Path,
        _device: u64,
        out: &mut Vec<Entry>,
    ) -> io::Result<()> {
        let directory = open(path, FILE_LIST_DIRECTORY)?;
        loop {
            // SAFETY: the buffer is writable for BUFFER bytes and outlives the call.
            let listed = unsafe {
                GetFileInformationByHandleEx(
                    directory.as_raw_handle(),
                    FileIdBothDirectoryInfo,
                    self.0.as_mut_ptr().cast(),
                    BUFFER as u32,
                )
            };
            if listed == 0 {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                    Ok(())
                } else {
                    Err(error)
                };
            }
            let mut offset = 0;
            loop {
                let header = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
                if offset + size_of::<FILE_ID_BOTH_DIR_INFO>() > BUFFER {
                    return Err(io::Error::other(
                        "Windows returned an invalid directory record",
                    ));
                }
                // SAFETY: bounds were checked, records are 8-byte aligned, and Windows filled them.
                let (info, name) = unsafe {
                    let start = self.0.as_ptr().cast::<u8>().add(offset);
                    let info = &*start.cast::<FILE_ID_BOTH_DIR_INFO>();
                    let length = info.FileNameLength as usize;
                    if offset + header + length > BUFFER {
                        return Err(io::Error::other("Windows returned an invalid file name"));
                    }
                    let name =
                        std::slice::from_raw_parts(start.add(header).cast::<u16>(), length / 2);
                    (info, String::from_utf16_lossy(name))
                };
                if name != "." && name != ".." {
                    out.push(entry(info, name.into()));
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                offset += info.NextEntryOffset as usize;
            }
        }
    }
}

fn entry(info: &FILE_ID_BOTH_DIR_INFO, name: Box<str>) -> Entry {
    let has = |attribute| info.FileAttributes & attribute != 0;
    if has(FILE_ATTRIBUTE_DIRECTORY) {
        // For reparse points this field holds the reparse tag. Junctions and mounted volumes
        // would count files that belong elsewhere.
        let foreign = has(FILE_ATTRIBUTE_REPARSE_POINT) && !is_cloud_tag(info.EaSize);
        let contents = if foreign {
            Contents::Link
        } else if has(RECALLED) {
            // Listing it would download the list.
            Contents::Elsewhere
        } else {
            Contents::Here
        };
        return Entry::Directory {
            name,
            contents,
            file: info.FileId as u64,
        };
    }
    let allocated = info.AllocationSize.max(0) as u64;
    // Listings do not say whether a file has other hard links, so every file carries its ID and
    // the shared-block pass finds the pairs. Unknown membership counts as complete.
    let shared = (allocated > 0).then_some(Shared {
        inode: info.FileId as u64,
        links: 0,
        private: allocated,
        clone: None,
    });
    Entry::File(FileEntry {
        name,
        allocated,
        modified: info.LastWriteTime / 10_000_000 - EPOCH_OFFSET,
        shared,
    })
}

/// The folders that would download something are skipped while listing.
pub(super) fn never_download() -> io::Result<()> {
    Ok(())
}

pub(super) fn set_priority(background: bool) -> io::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    // Windows rejects entering or leaving background mode twice.
    static BACKGROUND: AtomicBool = AtomicBool::new(false);
    if BACKGROUND.swap(background, Ordering::SeqCst) == background {
        return Ok(());
    }
    let mode = if background {
        PROCESS_MODE_BACKGROUND_BEGIN
    } else {
        PROCESS_MODE_BACKGROUND_END
    };
    // SAFETY: changes only this process's scheduling class.
    if unsafe { SetPriorityClass(GetCurrentProcess(), mode) } == 0 {
        let error = io::Error::last_os_error();
        BACKGROUND.store(!background, Ordering::SeqCst);
        return Err(error);
    }
    Ok(())
}
