//! Directory listing through `getattrlistbulk`, which returns names, allocated sizes and APFS
//! clone details for a whole directory in a few system calls and never downloads iCloud files.
use super::{Clones, Contents, Entry, FileEntry, Place, Shared};
use std::{
    ffi::CString,
    io,
    os::{fd::FromRawFd, macos::fs::MetadataExt as _, unix::fs::MetadataExt},
    path::Path,
};

const CMN_NAME: u32 = 0x1;
const CMN_DEVID: u32 = 0x2;
const CMN_OBJTYPE: u32 = 0x8;
const CMN_MODTIME: u32 = 0x400;
const CMN_FLAGS: u32 = 0x4_0000;
const CMN_FILEID: u32 = 0x0200_0000;
const CMN_ERROR: u32 = 0x2000_0000;
const CMN_RETURNED: u32 = 0x8000_0000;
const DIR_MOUNTSTATUS: u32 = 0x4;
const FILE_LINKCOUNT: u32 = 0x1;
const FILE_ALLOCSIZE: u32 = 0x4;
const EXT_PRIVATESIZE: u32 = 0x8;
const EXT_CLONEID: u32 = 0x100;
const EXT_FLAGS: u32 = 0x200;
const EXT_CLONE_REFCNT: u32 = 0x1000;

const FSOPT_NOFOLLOW: u64 = 0x1;
const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x20;
const SF_DATALESS: u32 = 0x4000_0000;
const EF_MAY_SHARE_BLOCKS: u64 = 0x1;
const VREG: u32 = 1;
const VDIR: u32 = 2;
const BUFFER: usize = 256 * 1024;

/// Reusable per-thread buffer. `u64` elements keep the kernel's records aligned.
pub(super) struct Lister(Vec<u64>);

struct Record<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl Record<'_> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let value = self
            .bytes
            .get(self.at..self.at + N)
            .and_then(|slice| slice.try_into().ok())
            .ok_or_else(|| io::Error::other("macOS returned a truncated directory record"))?;
        self.at += N;
        Ok(value)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_ne_bytes(self.take()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_ne_bytes(self.take()?))
    }
}

fn open_directory(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `path` is a valid C string; a non-negative descriptor is owned by the new File.
    unsafe {
        let descriptor = libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        );
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(std::fs::File::from_raw_fd(descriptor))
    }
}

impl Lister {
    pub(super) fn new() -> Self {
        Self(vec![0; BUFFER / 8])
    }

    pub(super) fn list(
        &mut self,
        path: &Path,
        device: u64,
        out: &mut Vec<Entry>,
    ) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let directory = open_directory(path)?;
        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: CMN_RETURNED
                | CMN_ERROR
                | CMN_NAME
                | CMN_DEVID
                | CMN_OBJTYPE
                | CMN_MODTIME
                | CMN_FLAGS
                | CMN_FILEID,
            volattr: 0,
            dirattr: DIR_MOUNTSTATUS,
            fileattr: FILE_LINKCOUNT | FILE_ALLOCSIZE,
            forkattr: EXT_PRIVATESIZE | EXT_CLONEID | EXT_FLAGS | EXT_CLONE_REFCNT,
        };
        // One bad entry must not hide the others.
        let mut failed = None;
        loop {
            // SAFETY: the buffer is writable for BUFFER bytes and outlives the call.
            let count = unsafe {
                libc::getattrlistbulk(
                    directory.as_raw_fd(),
                    (&raw mut request).cast(),
                    self.0.as_mut_ptr().cast(),
                    BUFFER,
                    FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED,
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if count == 0 {
                return failed.map_or(Ok(()), Err);
            }
            // SAFETY: the kernel initialised the buffer, which was zeroed before first use.
            let bytes = unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast::<u8>(), BUFFER) };
            let mut offset = 0;
            for _ in 0..count {
                let length = Record { bytes, at: offset }.u32()? as usize;
                let record = bytes
                    .get(offset..offset + length)
                    .filter(|record| !record.is_empty())
                    .ok_or_else(|| {
                        io::Error::other("macOS returned an invalid directory record")
                    })?;
                match parse(record, device) {
                    Ok(entry) => out.extend(entry),
                    Err(error) => failed = Some(error),
                }
                offset += length;
            }
        }
    }
}

fn parse(bytes: &[u8], device: u64) -> io::Result<Option<Entry>> {
    let mut record = Record { bytes, at: 4 };
    let common = record.u32()?;
    let _volume = record.u32()?;
    let directory = record.u32()?;
    let file = record.u32()?;
    let extended = record.u32()?;
    if common & CMN_ERROR != 0 {
        match record.u32()? as i32 {
            0 => (),
            // It was deleted during the scan.
            libc::ENOENT => return Ok(None),
            error => return Err(io::Error::from_raw_os_error(error)),
        }
    }
    let mut name = "";
    if common & CMN_NAME != 0 {
        let start = record.at;
        let offset = i32::from_ne_bytes(record.take()?) as isize;
        let length = record.u32()? as usize;
        let begin = start.wrapping_add_signed(offset);
        name = bytes
            .get(begin..begin + length.saturating_sub(1))
            .and_then(|name| std::str::from_utf8(name).ok())
            .ok_or_else(|| io::Error::other("macOS returned an unreadable file name"))?;
    }
    let entry_device = if common & CMN_DEVID != 0 {
        u64::from(record.u32()?)
    } else {
        device
    };
    let kind = if common & CMN_OBJTYPE != 0 {
        record.u32()?
    } else {
        0
    };
    let modified = if common & CMN_MODTIME != 0 {
        let seconds = record.u64()? as i64;
        record.u64()?;
        seconds
    } else {
        0
    };
    let flags = if common & CMN_FLAGS != 0 {
        record.u32()?
    } else {
        0
    };
    let id = if common & CMN_FILEID != 0 {
        record.u64()?
    } else {
        0
    };
    if kind == VDIR {
        let mounted = directory & DIR_MOUNTSTATUS != 0 && record.u32()? != 0;
        return Ok(Some(Entry::Directory {
            name: name.into(),
            contents: if mounted || entry_device != device || flags & SF_DATALESS != 0 {
                Contents::Elsewhere
            } else {
                Contents::Here
            },
            file: id,
        }));
    }
    let links = if file & FILE_LINKCOUNT != 0 {
        record.u32()?
    } else {
        1
    };
    let allocated = if file & FILE_ALLOCSIZE != 0 {
        record.u64()?
    } else {
        0
    };
    let private = if extended & EXT_PRIVATESIZE != 0 {
        record.u64()?
    } else {
        allocated
    };
    let clone = if extended & EXT_CLONEID != 0 {
        record.u64()?
    } else {
        0
    };
    let sharing = extended & EXT_FLAGS != 0 && record.u64()? & EF_MAY_SHARE_BLOCKS != 0;
    let clones = if extended & EXT_CLONE_REFCNT != 0 {
        record.u32()?
    } else {
        1
    };
    let cloned = sharing && private < allocated;
    let shared = (kind == VREG && (links > 1 || cloned)).then_some(Shared {
        inode: id,
        links,
        private: if cloned { private } else { allocated },
        clone: cloned.then_some(Clones {
            id: clone,
            members: clones,
        }),
    });
    Ok(Some(Entry::File(FileEntry {
        name: name.into(),
        allocated,
        modified,
        shared,
    })))
}

pub(super) fn place_of(path: &Path) -> io::Result<Place> {
    let data = std::fs::symlink_metadata(path)?;
    Ok(Place {
        device: data.dev(),
        file: data.ino(),
        links: data.nlink(),
        elsewhere: data.is_dir() && data.st_flags() & SF_DATALESS != 0,
    })
}

pub(super) fn never_download() -> io::Result<()> {
    const TYPE_MATERIALIZE: i32 = 3;
    const SCOPE_PROCESS: i32 = 0;
    const OFF: i32 = 1;
    unsafe extern "C" {
        fn setiopolicy_np(kind: i32, scope: i32, policy: i32) -> i32;
    }
    // SAFETY: plain integer arguments; the call only changes this process's I/O policy.
    match unsafe { setiopolicy_np(TYPE_MATERIALIZE, SCOPE_PROCESS, OFF) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
