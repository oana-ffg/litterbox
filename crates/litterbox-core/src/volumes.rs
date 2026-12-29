//! Drives and their free space.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VolumeKind {
    /// Holds the operating system.
    Startup,
    Drive,
    /// Backup software fills these on purpose.
    Backup,
}

/// Space that belongs to the operating system and never shows up in a scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reserved {
    pub title: String,
    pub what: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    /// Stays with the drive. Another drive can turn up under the same name or letter.
    pub id: String,
    /// `/`, `/Volumes/Name` or `C:\`. Identifies a connected drive.
    pub mount: String,
    pub name: String,
    pub kind: VolumeKind,
    pub total: u64,
    pub free: u64,
    pub reserved: Vec<Reserved>,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
    pub fn free_percent(&self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            self.free as f64 * 100.0 / self.total as f64
        }
    }
    /// Small sticks and backup drives are listed, but warnings about them would be noise.
    pub fn watched_by_default(&self) -> bool {
        self.kind != VolumeKind::Backup && self.total >= 32_000_000_000
    }
}

/// Every connected drive. The startup drive comes first.
pub fn list() -> Result<Vec<Volume>> {
    let mut volumes = platform::list()?;
    volumes.sort_by_key(|volume| (volume.kind as u8, volume.mount.to_lowercase()));
    Ok(volumes)
}

/// Finds a drive by mount point, name, or drive letter.
pub fn find<'v>(volumes: &'v [Volume], name: &str) -> Result<&'v Volume> {
    let plain = |text: &str| text.trim_end_matches(['\\', '/', ':']).to_lowercase();
    volumes
        .iter()
        .find(|volume| plain(&volume.mount) == plain(name) || plain(&volume.name) == plain(name))
        .with_context(|| {
            let names: Vec<_> = volumes.iter().map(|volume| volume.name.as_str()).collect();
            format!(
                "There is no drive called {name}. Drives: {}",
                names.join(", ")
            )
        })
}

/// The drive a path is on.
pub fn containing<'v>(volumes: &'v [Volume], path: &str) -> Option<&'v Volume> {
    let path = path.to_lowercase();
    volumes
        .iter()
        .filter(|volume| {
            let mount = volume.mount.to_lowercase();
            path == mount
                || path.starts_with(&mount)
                    && (mount.ends_with(['/', '\\'])
                        || path[mount.len()..].starts_with(['/', '\\']))
        })
        .max_by_key(|volume| volume.mount.len())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{
        ffi::{CStr, CString},
        process::Command,
        sync::{Mutex, PoisonError},
        time::{Duration, Instant},
    };

    #[derive(Clone, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Layout {
        containers: Vec<Container>,
    }
    #[derive(Clone, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Container {
        volumes: Vec<Member>,
    }
    #[derive(Clone, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Member {
        device_identifier: String,
        name: String,
        roles: Vec<String>,
        capacity_in_use: u64,
    }

    struct Mounted {
        id: String,
        device: String,
        mount: String,
        total: u64,
        free: u64,
    }

    fn text(field: &[libc::c_char]) -> String {
        // SAFETY: the kernel null-terminates these fixed-size fields.
        unsafe { CStr::from_ptr(field.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    fn mounted() -> Result<Vec<Mounted>> {
        // SAFETY: a null buffer only asks for the number of mounts.
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        anyhow::ensure!(count >= 0, std::io::Error::last_os_error());
        // Leave room for drives that appear between the two calls.
        let mut buffer = Vec::<libc::statfs>::with_capacity(count as usize + 8);
        let size = (buffer.capacity() * size_of::<libc::statfs>()) as i32;
        // SAFETY: the buffer holds `size` writable bytes, and the kernel returns how many it filled.
        unsafe {
            let count = libc::getfsstat(buffer.as_mut_ptr(), size, libc::MNT_NOWAIT);
            anyhow::ensure!(count >= 0, std::io::Error::last_os_error());
            buffer.set_len(count as usize);
        }
        buffer
            .iter()
            .filter_map(|entry| {
                let mount = text(&entry.f_mntonname);
                let data = mount == crate::places::MAC_DATA;
                let flags = entry.f_flags;
                let hidden = flags & (libc::MNT_DONTBROWSE | libc::MNT_RDONLY) as u32 != 0;
                let device = text(&entry.f_mntfromname)
                    .strip_prefix("/dev/")?
                    .to_string();
                let shown = data || !hidden && flags & libc::MNT_LOCAL as u32 != 0;
                shown.then(|| describe_mount(device, mount))
            })
            .collect()
    }

    fn describe_mount(device: String, mount: String) -> Result<Mounted> {
        let path = CString::new(mount.as_str())?;
        // The list of mounts comes with old numbers, so every drive is asked for its own.
        // SAFETY: plain data for which zero is valid.
        let mut now: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: `path` is null-terminated and `now` is writable.
        let result = unsafe { libc::statfs(path.as_ptr(), &mut now) };
        anyhow::ensure!(
            result == 0,
            "Cannot read {mount}: {}",
            std::io::Error::last_os_error()
        );
        let block = u64::from(now.f_bsize);
        let total = now.f_blocks * block;
        Ok(Mounted {
            // Some sticks have no identity. Their name and exact size have to do.
            id: identity(&path).unwrap_or_else(|| format!("{}-{total}", mount.replace('/', "_"))),
            device,
            mount: if mount == crate::places::MAC_DATA {
                "/".into()
            } else {
                mount
            },
            total,
            free: now.f_bavail * block,
        })
    }

    /// The volume's UUID.
    fn identity(mount: &CStr) -> Option<String> {
        #[repr(C, packed(4))]
        struct Reply {
            length: u32,
            id: [u8; 16],
        }
        // SAFETY: `attrlist` is plain data for which zero is valid.
        let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID;
        let mut reply = Reply {
            length: 0,
            id: [0; 16],
        };
        // SAFETY: the pointers are valid, and the size is that of `reply`.
        let result = unsafe {
            libc::getattrlist(
                mount.as_ptr(),
                (&raw mut wanted).cast(),
                (&raw mut reply).cast(),
                size_of::<Reply>(),
                0,
            )
        };
        (result == 0 && reply.id != [0; 16])
            .then(|| reply.id.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// Names, roles and system volumes change rarely, and asking for them starts a program.
    fn layout(devices: &str) -> Result<Layout> {
        static CACHE: Mutex<Option<(String, Instant, Layout)>> = Mutex::new(None);
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((known, at, layout)) = &*cache
            && known == devices
            && at.elapsed() < Duration::from_secs(600)
        {
            return Ok(layout.clone());
        }
        let output = Command::new("/usr/sbin/diskutil")
            .args(["apfs", "list", "-plist"])
            .output()
            .context("Cannot run diskutil")?;
        anyhow::ensure!(
            output.status.success(),
            "diskutil failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let layout: Layout =
            plist::from_bytes(&output.stdout).context("Cannot read the drive layout")?;
        *cache = Some((devices.into(), Instant::now(), layout.clone()));
        Ok(layout)
    }

    fn describe(role: &str) -> Option<(&'static str, &'static str)> {
        Some(match role {
            "System" => ("macOS", "The sealed, read-only copy of macOS."),
            "Preboot" => (
                "Startup files",
                "What macOS needs to start, including Safari and Apple Intelligence parts.",
            ),
            "VM" => (
                "Memory swap",
                "Memory that macOS moved to the drive because apps needed more than fits. A restart empties it.",
            ),
            "Recovery" => ("Recovery", "The tools for repairing or reinstalling macOS."),
            "Update" => ("Update files", "Working space for macOS updates."),
            _ => return None,
        })
    }

    pub fn list() -> Result<Vec<Volume>> {
        let mounted = mounted()?;
        let devices: Vec<_> = mounted.iter().map(|entry| entry.device.as_str()).collect();
        let layout = layout(&devices.join(" "))?;
        let mut volumes = Vec::new();
        for entry in &mounted {
            let container = layout.containers.iter().find(|container| {
                container
                    .volumes
                    .iter()
                    .any(|member| member.device_identifier == entry.device)
            });
            let members = container.map_or(&[][..], |container| &container.volumes);
            let role = |name: &str| {
                members
                    .iter()
                    .find(|member| member.device_identifier == entry.device)
                    .is_some_and(|member| member.roles.iter().any(|role| role == name))
            };
            if role("Recovery") || role("Preboot") || role("Update") {
                continue;
            }
            let startup = entry.mount == "/";
            let name = if startup {
                members
                    .iter()
                    .find(|member| member.roles.iter().any(|role| role == "System"))
                    .map(|member| member.name.clone())
            } else {
                entry.mount.rsplit('/').next().map(str::to_string)
            };
            let reserved = members
                .iter()
                .filter(|member| member.device_identifier != entry.device)
                .map(|member| {
                    let known = member.roles.first().and_then(|role| describe(role));
                    let (title, what) = known.unwrap_or((
                        &member.name,
                        "Another volume that shares this drive's free space.",
                    ));
                    Reserved {
                        title: title.into(),
                        what: what.into(),
                        size: member.capacity_in_use,
                    }
                })
                .collect();
            volumes.push(Volume {
                id: entry.id.clone(),
                name: name.unwrap_or_else(|| entry.mount.clone()),
                mount: entry.mount.clone(),
                kind: if startup {
                    VolumeKind::Startup
                } else if role("Backup") {
                    VolumeKind::Backup
                } else {
                    VolumeKind::Drive
                },
                total: entry.total,
                free: entry.free,
                reserved,
            });
        }
        Ok(volumes)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;

    pub fn list() -> Result<Vec<Volume>> {
        // SAFETY: takes no arguments.
        let present = unsafe { GetLogicalDrives() };
        anyhow::ensure!(present != 0, std::io::Error::last_os_error());
        let startup = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let mut volumes = Vec::new();
        for letter in (b'A'..=b'Z').filter(|letter| present & (1 << (letter - b'A')) != 0) {
            let mount = format!("{}:\\", letter as char);
            let root: Vec<u16> = mount.encode_utf16().chain([0]).collect();
            let (mut free, mut total) = (0, 0);
            let mut label = [0u16; 261];
            let mut serial = 0;
            // SAFETY: `root` is null-terminated and every buffer outlives the calls.
            let ready = unsafe {
                [REMOVABLE, FIXED].contains(&GetDriveTypeW(root.as_ptr()))
                    // An empty card reader fails here and has nothing to show.
                    && GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) != 0
                    && GetVolumeInformationW(
                        root.as_ptr(),
                        label.as_mut_ptr(),
                        label.len() as u32,
                        &mut serial,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        0,
                    ) != 0
            };
            if !ready {
                continue;
            }
            let length = label
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(label.len());
            let label = String::from_utf16_lossy(&label[..length]);
            volumes.push(Volume {
                id: format!("{serial:08x}"),
                name: if label.is_empty() {
                    format!("Local Disk ({}:)", letter as char)
                } else {
                    format!("{label} ({}:)", letter as char)
                },
                kind: if mount.starts_with(&startup) {
                    VolumeKind::Startup
                } else {
                    VolumeKind::Drive
                },
                mount,
                total,
                free,
                reserved: Vec::new(),
            });
        }
        Ok(volumes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(mount: &str, name: &str) -> Volume {
        Volume {
            id: "test".into(),
            mount: mount.into(),
            name: name.into(),
            kind: VolumeKind::Drive,
            total: 100,
            free: 25,
            reserved: Vec::new(),
        }
    }

    #[test]
    fn finds_drives_by_the_names_people_type() {
        let volumes = [
            volume("C:\\", "Local Disk (C:)"),
            volume("D:\\", "Storehouse (D:)"),
        ];
        assert_eq!(find(&volumes, "d").unwrap().mount, "D:\\");
        assert_eq!(find(&volumes, "C:").unwrap().mount, "C:\\");
        assert!(find(&volumes, "E").is_err());
    }

    #[test]
    fn picks_the_innermost_drive_for_a_path() {
        let volumes = [volume("/", "Macintosh HD"), volume("/Volumes/Data", "Data")];
        assert_eq!(
            containing(&volumes, "/Volumes/Data/x").unwrap().name,
            "Data"
        );
        assert_eq!(
            containing(&volumes, "/Volumes/Database").unwrap().name,
            "Macintosh HD"
        );
    }

    #[test]
    fn lists_the_startup_drive_of_this_computer() {
        let volumes = list().unwrap();
        let startup = &volumes[0];
        assert_eq!(startup.kind, VolumeKind::Startup);
        assert!(startup.total > startup.free && startup.free > 0);
    }
}
