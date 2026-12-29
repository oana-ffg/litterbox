//! Parallel size scan of one volume.
//!
//! Sizes are allocated bytes. Blocks shared by APFS clones or hard links are counted once, so
//! totals match what the drive reports instead of what `du` would add up.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

/// Files at least this large are kept individually; smaller ones only count towards their folder.
pub const LARGE_FILE: u64 = 16 << 20;
const NONE: u32 = u32::MAX;

/// Blocks this file shares with other files on the volume.
#[derive(Clone, Copy)]
struct Shared {
    /// Hard-link inode or APFS clone ID.
    group: u64,
    clone: bool,
    /// How many files the file system says belong to the group; 0 when unknown.
    members: u32,
    /// Bytes only this file uses.
    private: u64,
}
struct FileEntry {
    name: Box<str>,
    allocated: u64,
    modified: i64,
    shared: Option<Shared>,
}
enum Entry {
    Directory { name: Box<str>, enter: bool },
    File(FileEntry),
}

/// Why a folder's contents are missing from the totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gap {
    /// The operating system refused access.
    Denied,
    /// Skipped on purpose to avoid a privacy prompt.
    Private,
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Dir {
    pub parent: u32,
    pub name: Box<str>,
    /// Bytes in this whole subtree, with shared blocks counted once on the volume.
    pub size: u64,
    /// Bytes that deleting this subtree would free.
    pub freeable: u64,
    pub files: u64,
    /// Newest file modification time in this subtree, in Unix seconds.
    pub modified: i64,
    /// Entry names that identify project folders; see [`markers`].
    pub markers: u8,
    pub gap: Option<Gap>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LargeFile {
    pub dir: u32,
    pub name: Box<str>,
    pub size: u64,
    pub freeable: u64,
    pub modified: i64,
}

/// Names whose presence tells what a folder is.
pub mod markers {
    pub const GIT: u8 = 1;
    pub const CARGO: u8 = 1 << 1;
    pub const NODE: u8 = 1 << 2;
    pub const VENV: u8 = 1 << 3;
    pub const CACHE_TAG: u8 = 1 << 4;
    pub const DOTNET: u8 = 1 << 5;
    pub const RUSTC: u8 = 1 << 6;
    pub const SWIFT: u8 = 1 << 7;

    pub(super) fn of(name: &str) -> u8 {
        match name {
            ".git" => GIT,
            "Cargo.toml" => CARGO,
            "package.json" => NODE,
            "pyvenv.cfg" => VENV,
            "CACHEDIR.TAG" => CACHE_TAG,
            ".rustc_info.json" => RUSTC,
            "Package.swift" => SWIFT,
            _ if name.ends_with(".csproj") || name.ends_with(".fsproj") => DOTNET,
            _ => 0,
        }
    }
}

/// Folder 0 is the scan root. A folder always comes after its parent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tree {
    pub root: PathBuf,
    pub dirs: Vec<Dir>,
    pub files: Vec<LargeFile>,
}

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub cancelled: AtomicBool,
}

pub struct Options<'a> {
    pub root: &'a Path,
    /// Uses fewer threads and low-priority disk access.
    pub background: bool,
    /// Absolute paths that are recorded as [`Gap::Private`] instead of being opened.
    pub private: &'a [PathBuf],
    /// Folders to open directly although their parent cannot be listed, such as per-user Trash.
    pub extra: &'a [PathBuf],
}

struct SharedFile {
    dir: u32,
    large: u32,
    allocated: u64,
    shared: Shared,
}
#[derive(Default)]
struct Output {
    dirs: Vec<(u32, Dir)>,
    files: Vec<LargeFile>,
    shared: Vec<SharedFile>,
}
struct Worker {
    lister: platform::Lister,
    entries: Vec<Entry>,
    output: Output,
}
struct Walk<'a> {
    options: &'a Options<'a>,
    device: u64,
    next: AtomicU32,
    progress: &'a Progress,
    workers: Vec<Mutex<Worker>>,
}

pub fn scan(options: &Options, progress: &Progress) -> Result<Tree> {
    platform::prepare_process(options.background).context("Cannot set the scan's disk priority")?;
    let cores = std::thread::available_parallelism().map_or(4, usize::from);
    let threads = if options.background {
        2
    } else {
        cores.clamp(2, 12)
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|index| format!("scan-{index}"))
        .build()?;
    let walk = Walk {
        options,
        device: device_of(options.root)
            .with_context(|| format!("Cannot read {}", options.root.display()))?,
        next: AtomicU32::new(1),
        progress,
        workers: (0..threads)
            .map(|_| {
                Mutex::new(Worker {
                    lister: platform::Lister::new(),
                    entries: Vec::new(),
                    output: Output::default(),
                })
            })
            .collect(),
    };
    let root = options.root.to_path_buf();
    pool.scope(|scope| walk.visit(scope, 0, NONE, "".into(), root));
    anyhow::ensure!(
        !progress.cancelled.load(Ordering::Relaxed),
        "Scan cancelled"
    );
    let outputs = walk
        .workers
        .into_iter()
        .map(|worker| {
            Ok(worker
                .into_inner()
                .map_err(|_| anyhow::anyhow!("A scan thread failed"))?
                .output)
        })
        .collect::<Result<Vec<_>>>()?;
    let tree = assemble(options.root.to_path_buf(), outputs);
    if let Some(Gap::Failed(error)) = &tree.dirs[0].gap {
        anyhow::bail!("Cannot read {}: {error}", options.root.display());
    }
    Ok(tree)
}

#[cfg(unix)]
fn device_of(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::symlink_metadata(path)?.dev())
}
#[cfg(windows)]
fn device_of(path: &Path) -> io::Result<u64> {
    // Reparse points mark every volume boundary on Windows, so only existence matters here.
    std::fs::symlink_metadata(path).map(|_| 0)
}

impl<'a> Walk<'a> {
    fn visit<'s>(
        &'s self,
        scope: &rayon::Scope<'s>,
        id: u32,
        parent: u32,
        name: Box<str>,
        path: PathBuf,
    ) where
        'a: 's,
    {
        if self.progress.cancelled.load(Ordering::Relaxed) {
            return;
        }
        let mut dir = Dir {
            parent,
            name,
            size: 0,
            freeable: 0,
            files: 0,
            modified: 0,
            markers: 0,
            gap: None,
        };
        let index = rayon::current_thread_index().unwrap_or_default();
        let mut children = Vec::new();
        {
            // Each worker index belongs to one pool thread, so this lock is never contended.
            let mut worker = self.workers[index].lock().expect("scan worker poisoned");
            let Worker {
                lister,
                entries,
                output,
            } = &mut *worker;
            entries.clear();
            if self.options.private.contains(&path) {
                dir.gap = Some(Gap::Private);
            } else if let Err(error) = lister.list(&path, self.device, entries) {
                dir.gap = match error.kind() {
                    io::ErrorKind::NotFound => None,
                    io::ErrorKind::PermissionDenied => Some(Gap::Denied),
                    _ => Some(Gap::Failed(error.to_string())),
                };
            }
            for extra in self.options.extra {
                if extra.parent() == Some(&path)
                    && dir.gap.is_some()
                    && let Some(name) = extra.file_name()
                {
                    entries.push(Entry::Directory {
                        name: name.to_string_lossy().into(),
                        enter: true,
                    });
                }
            }
            for entry in entries.drain(..) {
                match entry {
                    Entry::Directory { name, enter } => {
                        dir.markers |= markers::of(&name);
                        if enter {
                            children.push(name);
                        }
                    }
                    Entry::File(file) => {
                        dir.markers |= markers::of(&file.name);
                        dir.files += 1;
                        dir.size += file.allocated;
                        dir.modified = dir.modified.max(file.modified);
                        let private = file.shared.map_or(file.allocated, |shared| shared.private);
                        dir.freeable += private;
                        let mut large = NONE;
                        if file.allocated >= LARGE_FILE {
                            large = output.files.len() as u32;
                            output.files.push(LargeFile {
                                dir: id,
                                name: file.name,
                                size: file.allocated,
                                freeable: private,
                                modified: file.modified,
                            });
                        }
                        if let Some(shared) = file.shared {
                            output.shared.push(SharedFile {
                                dir: id,
                                large,
                                allocated: file.allocated,
                                shared,
                            });
                        }
                    }
                }
            }
            self.progress.files.fetch_add(dir.files, Ordering::Relaxed);
            self.progress.bytes.fetch_add(dir.size, Ordering::Relaxed);
            output.dirs.push((id, dir));
        }
        let first = self
            .next
            .fetch_add(children.len() as u32, Ordering::Relaxed);
        for (offset, name) in children.into_iter().enumerate() {
            let child = path.join(&*name);
            scope.spawn(move |scope| self.visit(scope, first + offset as u32, id, name, child));
        }
    }
}

fn assemble(root: PathBuf, outputs: Vec<Output>) -> Tree {
    let mut dirs = Vec::with_capacity(outputs.iter().map(|output| output.dirs.len()).sum());
    let mut files = Vec::new();
    let mut shared = Vec::new();
    for output in outputs {
        let base = files.len() as u32;
        dirs.extend(output.dirs);
        files.extend(output.files);
        shared.extend(output.shared.into_iter().map(|mut file| {
            if file.large != NONE {
                file.large += base;
            }
            file
        }));
    }
    dirs.sort_unstable_by_key(|(id, _)| *id);
    let mut tree = Tree {
        root,
        dirs: dirs.into_iter().map(|(_, dir)| dir).collect(),
        files,
    };
    count_shared_once(&mut tree, shared);
    for index in (1..tree.dirs.len()).rev() {
        let (before, rest) = tree.dirs.split_at_mut(index);
        let child = &rest[0];
        let parent = &mut before[child.parent as usize];
        parent.size += child.size;
        parent.freeable += child.freeable;
        parent.files += child.files;
        parent.modified = parent.modified.max(child.modified);
    }
    tree
}

/// Attributes each group of shared blocks to its shallowest file, and makes the blocks freeable
/// from the deepest folder that contains every file in the group.
fn count_shared_once(tree: &mut Tree, shared: Vec<SharedFile>) {
    let mut depth = vec![0u32; tree.dirs.len()];
    for index in 1..tree.dirs.len() {
        depth[index] = depth[tree.dirs[index].parent as usize] + 1;
    }
    let mut groups: HashMap<(bool, u64), Vec<SharedFile>> = HashMap::new();
    for file in shared {
        groups
            .entry((file.shared.clone, file.shared.group))
            .or_default()
            .push(file);
    }
    for files in groups.into_values() {
        let common = files.iter().map(|file| file.dir).reduce(|mut a, mut b| {
            while a != b {
                if depth[a as usize] >= depth[b as usize] {
                    a = tree.dirs[a as usize].parent;
                } else {
                    b = tree.dirs[b as usize].parent;
                }
            }
            a
        });
        let Some(owner) = files
            .iter()
            .enumerate()
            .min_by_key(|(_, file)| (depth[file.dir as usize], tree.path(file.dir)))
            .map(|(index, _)| index)
        else {
            continue;
        };
        for (index, file) in files.iter().enumerate() {
            if index == owner {
                continue;
            }
            let duplicate = file.allocated - file.shared.private.min(file.allocated);
            tree.dirs[file.dir as usize].size -= duplicate;
            if file.large != NONE {
                tree.files[file.large as usize].size -= duplicate;
            }
        }
        let complete = files.len() >= files[0].shared.members as usize;
        let blocks =
            files[owner].allocated - files[owner].shared.private.min(files[owner].allocated);
        if let (true, Some(common)) = (complete, common) {
            tree.dirs[common as usize].freeable += blocks;
            if let [only] = files.as_slice()
                && only.large != NONE
            {
                tree.files[only.large as usize].freeable += blocks;
            }
        }
    }
}

impl Tree {
    pub fn path(&self, mut dir: u32) -> PathBuf {
        let mut names = Vec::new();
        while dir != 0 {
            let node = &self.dirs[dir as usize];
            names.push(&*node.name);
            dir = node.parent;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        path
    }

    /// Drops folders smaller than `smallest`, which stay part of their parent's size.
    pub fn prune(self, smallest: u64) -> Tree {
        let mut keep: Vec<bool> = self
            .dirs
            .iter()
            .map(|dir| dir.size >= smallest || dir.gap.is_some())
            .collect();
        keep[0] = true;
        for index in (1..keep.len()).rev() {
            if keep[index] {
                keep[self.dirs[index].parent as usize] = true;
            }
        }
        let mut renumbered = vec![NONE; keep.len()];
        let mut dirs = Vec::new();
        for (index, mut dir) in self.dirs.into_iter().enumerate() {
            if keep[index] {
                renumbered[index] = dirs.len() as u32;
                if index > 0 {
                    dir.parent = renumbered[dir.parent as usize];
                }
                dirs.push(dir);
            }
        }
        let files = self
            .files
            .into_iter()
            .map(|mut file| {
                file.dir = renumbered[file.dir as usize];
                file
            })
            .filter(|file| file.dir != NONE)
            .collect();
        Tree {
            root: self.root,
            dirs,
            files,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const MB: u64 = 1 << 20;

    fn write(path: &Path, megabytes: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Different bytes everywhere, so no file system can compress or share them.
        let mut state = megabytes + path.as_os_str().len() as u64;
        let bytes: Vec<u8> = (0..megabytes * MB / 8)
            .flat_map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                state.to_le_bytes()
            })
            .collect();
        fs::write(path, bytes).unwrap();
    }
    fn scan_all(root: &Path) -> Tree {
        let options = Options {
            root,
            background: false,
            private: &[],
            extra: &[],
        };
        scan(&options, &Progress::default()).unwrap()
    }
    fn child<'t>(tree: &'t Tree, name: &str) -> &'t Dir {
        tree.dirs.iter().find(|dir| *dir.name == *name).unwrap()
    }
    fn megabytes(bytes: u64) -> u64 {
        (bytes + MB / 2) / MB
    }

    #[test]
    fn adds_up_folders_and_notices_projects() {
        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("app/Cargo.toml"), 0);
        write(&temp.path().join("app/target/deep/lib.rlib"), 20);
        write(&temp.path().join("app/target/.rustc_info.json"), 0);
        write(&temp.path().join("other.bin"), 3);
        let tree = scan_all(temp.path());
        assert_eq!(megabytes(tree.dirs[0].size), 23);
        assert_eq!(megabytes(child(&tree, "target").freeable), 20);
        assert_eq!(tree.dirs[0].files, 4);
        assert_eq!(child(&tree, "app").markers, markers::CARGO);
        assert_eq!(child(&tree, "target").markers, markers::RUSTC);
        assert_eq!(tree.files.len(), 1);
        assert_eq!(
            tree.path(tree.files[0].dir),
            temp.path().join("app").join("target").join("deep")
        );
    }

    #[test]
    fn counts_hard_links_once() {
        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("a/file"), 4);
        fs::create_dir(temp.path().join("b")).unwrap();
        fs::hard_link(temp.path().join("a/file"), temp.path().join("b/file")).unwrap();
        let tree = scan_all(temp.path());
        assert_eq!(megabytes(tree.dirs[0].size), 4);
        assert_eq!(megabytes(tree.dirs[0].freeable), 4);
        assert_eq!(
            megabytes(child(&tree, "a").size + child(&tree, "b").size),
            4
        );
        assert_eq!(
            megabytes(child(&tree, "a").freeable),
            0,
            "the other link keeps the blocks"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn counts_clones_once() {
        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("a/file"), 4);
        fs::create_dir(temp.path().join("b")).unwrap();
        // The standard library clones on APFS.
        fs::copy(temp.path().join("a/file"), temp.path().join("b/file")).unwrap();
        let tree = scan_all(temp.path());
        assert_eq!(megabytes(tree.dirs[0].size), 4);
        assert_eq!(megabytes(tree.dirs[0].freeable), 4);
        assert_eq!(megabytes(child(&tree, "b").freeable), 0);
    }

    #[cfg(unix)]
    #[test]
    fn stays_out_of_links_and_reports_locked_folders() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("real/file"), 2);
        symlink(temp.path().join("real"), temp.path().join("link")).unwrap();
        let locked = temp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let tree = scan_all(temp.path());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(megabytes(tree.dirs[0].size), 2);
        assert_eq!(child(&tree, "locked").gap, Some(Gap::Denied));
    }

    #[test]
    fn pruning_keeps_the_totals() {
        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("big/inner/file"), 20);
        write(&temp.path().join("small/file"), 1);
        let tree = scan_all(temp.path()).prune(4 * MB);
        assert_eq!(megabytes(tree.dirs[0].size), 21);
        assert!(tree.dirs.iter().all(|dir| *dir.name != *"small"));
        assert_eq!(
            tree.path(tree.files[0].dir),
            temp.path().join("big").join("inner")
        );
    }

    #[test]
    fn skips_private_folders() {
        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("secret/file"), 1);
        let private = [temp.path().join("secret")];
        let options = Options {
            root: temp.path(),
            background: false,
            private: &private,
            extra: &[],
        };
        let tree = scan(&options, &Progress::default()).unwrap();
        assert_eq!(child(&tree, "secret").gap, Some(Gap::Private));
        assert_eq!(tree.dirs[0].size, 0);
    }
}
