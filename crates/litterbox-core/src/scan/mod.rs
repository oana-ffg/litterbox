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
pub(crate) const NONE: u32 = u32::MAX;

/// A file whose blocks may also belong to other names or files on the volume.
#[derive(Clone, Copy)]
struct Shared {
    inode: u64,
    /// How many names (hard links) the file has; 0 when unknown.
    links: u32,
    /// Bytes no other file uses.
    private: u64,
    clone: Option<Clones>,
}
/// Files that APFS copied without copying their blocks.
#[derive(Clone, Copy)]
struct Clones {
    id: u64,
    members: u32,
}
struct FileEntry {
    name: Box<str>,
    allocated: u64,
    modified: i64,
    shared: Option<Shared>,
}
enum Entry {
    Directory {
        name: Box<str>,
        contents: Contents,
        file: u64,
    },
    File(FileEntry),
}

/// Where the file system keeps something, whatever its name.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    pub device: u64,
    /// The file system's number for a file or folder.
    pub file: u64,
    pub links: u64,
    /// A folder whose contents are only in the cloud.
    pub elsewhere: bool,
}
/// Does not follow links.
pub(crate) fn place_of(path: &Path) -> io::Result<Place> {
    platform::place_of(path)
}

/// Where a folder's contents are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contents {
    Here,
    /// On another drive, or not downloaded.
    Elsewhere,
    /// The entry is a Windows link to another folder. Deleting it does not touch that folder.
    Link,
}

/// Why a folder's contents are missing from the totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gap {
    /// The operating system refused access.
    Denied,
    /// Skipped on purpose to avoid a privacy prompt.
    Private,
    /// They are on another drive, or only in the cloud.
    Elsewhere,
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Dir {
    pub parent: u32,
    pub name: Box<str>,
    /// The file system's number for this folder. Another folder with the same path has another.
    pub file: u64,
    /// Bytes in this whole subtree, with shared blocks counted once on the volume.
    pub size: u64,
    /// Bytes that deleting this subtree would free.
    pub freeable: u64,
    pub files: u64,
    /// Newest file modification time in this subtree, in Unix seconds.
    pub modified: i64,
    /// Entry names that identify project folders; see [`markers`].
    pub markers: u16,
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
    pub const GIT: u16 = 1;
    pub const CARGO: u16 = 1 << 1;
    pub const NODE: u16 = 1 << 2;
    pub const VENV: u16 = 1 << 3;
    pub const CACHE_TAG: u16 = 1 << 4;
    pub const DOTNET: u16 = 1 << 5;
    pub const RUSTC: u16 = 1 << 6;
    pub const SWIFT: u16 = 1 << 7;
    /// Files that package managers leave in the `node_modules` they made.
    pub const NODE_INSTALLED: u16 = 1 << 8;
    /// Written by .NET into its own `obj` folder.
    pub const DOTNET_ASSETS: u16 = 1 << 9;
    /// Files that other kinds of projects start with.
    pub const OTHER_PROJECT: u16 = 1 << 10;
    /// Repositories of other version control programs than Git.
    pub const OTHER_REPOSITORY: u16 = 1 << 11;
    /// All three together are a Git repository without a working copy.
    pub const BARE_GIT: u16 = 0b111 << 12;
    const BARE_GIT_PARTS: [(&str, bool, u16); 3] = [
        ("HEAD", false, 1 << 12),
        ("objects", true, 1 << 13),
        ("refs", true, 1 << 14),
    ];
    pub const REPOSITORY: u16 = GIT | OTHER_REPOSITORY;
    pub fn is_repository(found: u16) -> bool {
        found & REPOSITORY != 0 || found & BARE_GIT == BARE_GIT
    }
    /// Someone's work, never just build output.
    pub const PROJECT: u16 = REPOSITORY | CARGO | NODE | DOTNET | SWIFT | OTHER_PROJECT;

    const PROJECT_FILES: [&str; 16] = [
        "pyproject.toml",
        "setup.py",
        "CMakeLists.txt",
        "go.mod",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "composer.json",
        "Gemfile",
        "pubspec.yaml",
        "mix.exs",
        "deno.json",
        "deno.jsonc",
        "build.zig",
        "meson.build",
        "stack.yaml",
    ];
    const PROJECT_ENDINGS: [&str; 5] = ["vbproj", "vcxproj", "sln", "slnx", "xcodeproj"];

    pub(super) fn of(name: &str, directory: bool) -> u16 {
        // Tools find projects whatever their case, because most drives ignore it.
        let is = |other: &str| name.eq_ignore_ascii_case(other);
        let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
        let ends = |endings: &[&str]| endings.iter().any(|end| ending.eq_ignore_ascii_case(end));
        // A folder in a repository, a file in a worktree or submodule.
        if is(".git") {
            return GIT;
        }
        if ends(&PROJECT_ENDINGS) {
            return OTHER_PROJECT;
        }
        if [".hg", ".svn", ".jj"].into_iter().any(is) {
            return OTHER_REPOSITORY;
        }
        for (part, folder, marker) in BARE_GIT_PARTS {
            if folder == directory && is(part) {
                return marker;
            }
        }
        if directory {
            return 0;
        }
        match name {
            "pyvenv.cfg" => VENV,
            "CACHEDIR.TAG" => CACHE_TAG,
            ".rustc_info.json" => RUSTC,
            ".package-lock.json" | ".modules.yaml" | ".yarn-integrity" | ".yarn-state.yml" => {
                NODE_INSTALLED
            }
            "project.assets.json" => DOTNET_ASSETS,
            _ if is("Cargo.toml") => CARGO,
            _ if is("package.json") => NODE,
            _ if is("Package.swift") => SWIFT,
            _ if ends(&["csproj", "fsproj"]) => DOTNET,
            _ if PROJECT_FILES.iter().any(|file| is(file)) => OTHER_PROJECT,
            _ => 0,
        }
    }

    /// The markers in a folder as it is now.
    pub fn within(folder: &std::path::Path) -> std::io::Result<u16> {
        let mut found = 0;
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            found |= of(
                &entry.file_name().to_string_lossy(),
                entry.file_type()?.is_dir(),
            );
        }
        Ok(found)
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
    /// Uses fewer threads, and on Windows also low-priority disk access.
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

/// Reading files must never download them from the cloud. Holds for the whole process.
pub fn never_download() -> Result<()> {
    platform::never_download().context("Cannot turn off downloads from the cloud")
}

pub fn scan(options: &Options, progress: &Progress) -> Result<Tree> {
    never_download()?;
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
    // Not on macOS: its lower disk priorities stop almost completely while anything else uses the
    // drive (2 instead of 1,000 folders per second), so a scan would not end.
    #[cfg(windows)]
    if options.background {
        let lowered: io::Result<()> = pool
            .broadcast(|_| platform::yield_to_others())
            .into_iter()
            .collect();
        lowered.context("Cannot lower the scan's priority")?;
    }
    let place = place_of(options.root)
        .with_context(|| format!("Cannot read {}", options.root.display()))?;
    let walk = Walk {
        options,
        device: place.device,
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
    let contents = if place.elsewhere {
        Contents::Elsewhere
    } else {
        Contents::Here
    };
    let root = options.root.to_path_buf();
    pool.scope(|scope| walk.visit(scope, 0, NONE, ("".into(), contents, place.file), root));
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

impl<'a> Walk<'a> {
    fn visit<'s>(
        &'s self,
        scope: &rayon::Scope<'s>,
        id: u32,
        parent: u32,
        (name, contents, file): (Box<str>, Contents, u64),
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
            file,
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
            if contents == Contents::Elsewhere {
                dir.gap = Some(Gap::Elsewhere);
            } else if self.options.private.contains(&path) {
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
                    && let Ok(place) = place_of(extra)
                {
                    entries.push(Entry::Directory {
                        name: name.to_string_lossy().into(),
                        contents: Contents::Here,
                        file: place.file,
                    });
                }
            }
            for entry in entries.drain(..) {
                match entry {
                    Entry::Directory {
                        name,
                        contents,
                        file,
                    } => {
                        dir.markers |= markers::of(&name, true);
                        if contents != Contents::Link {
                            children.push((name, contents, file));
                        }
                    }
                    Entry::File(file) => {
                        dir.markers |= markers::of(&file.name, false);
                        dir.files += 1;
                        dir.size += file.allocated;
                        dir.modified = dir.modified.max(file.modified);
                        // What several names share is added once all of them are known.
                        let private = match file.shared {
                            None => file.allocated,
                            Some(shared) if shared.links == 1 => shared.private,
                            Some(_) => 0,
                        };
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
        for (offset, entry) in children.into_iter().enumerate() {
            let child = path.join(&*entry.0);
            scope.spawn(move |scope| self.visit(scope, first + offset as u32, id, entry, child));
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

/// One file, whatever the number of its names.
struct Shareholder {
    /// Where its size is counted.
    dir: u32,
    large: u32,
    /// The deepest folder that holds all its names.
    common: u32,
    /// Bytes it shares with its clones.
    blocks: u64,
    /// Whether every name of the file is in the scan.
    complete: bool,
}

/// Counts shared blocks at the shallowest file that uses them, and makes them freeable from the
/// deepest folder that contains every file that does.
fn count_shared_once(tree: &mut Tree, shared: Vec<SharedFile>) {
    let mut depth = vec![0u32; tree.dirs.len()];
    for index in 1..tree.dirs.len() {
        depth[index] = depth[tree.dirs[index].parent as usize] + 1;
    }
    let common = |tree: &Tree, mut a: u32, mut b: u32| {
        while a != b {
            if depth[a as usize] >= depth[b as usize] {
                a = tree.dirs[a as usize].parent;
            } else {
                b = tree.dirs[b as usize].parent;
            }
        }
        a
    };
    let shallowest_first =
        |tree: &Tree, dir: u32| (depth[dir as usize], tree.path(dir).into_os_string());
    let uncount = |tree: &mut Tree, dir: u32, large: u32, bytes: u64| {
        tree.dirs[dir as usize].size -= bytes;
        if large != NONE {
            tree.files[large as usize].size -= bytes;
        }
    };

    let mut names: HashMap<u64, Vec<SharedFile>> = HashMap::new();
    for file in shared {
        names.entry(file.shared.inode).or_default().push(file);
    }
    let mut clones: HashMap<u64, (u32, Vec<Shareholder>)> = HashMap::new();
    for mut files in names.into_values() {
        if files.len() > 1 {
            files.sort_by_cached_key(|file| shallowest_first(tree, file.dir));
        }
        let SharedFile {
            dir,
            large,
            allocated,
            shared,
        } = files[0];
        let mut holder = Shareholder {
            dir,
            large,
            common: dir,
            blocks: allocated - shared.private.min(allocated),
            complete: files.len() >= shared.links as usize,
        };
        for file in &files[1..] {
            uncount(tree, file.dir, file.large, file.allocated);
            holder.common = common(tree, holder.common, file.dir);
        }
        if shared.links != 1 && holder.complete {
            tree.dirs[holder.common as usize].freeable += shared.private;
            if files.len() == 1 && large != NONE {
                tree.files[large as usize].freeable += shared.private;
            }
        }
        if let Some(Clones { id, members }) = shared.clone {
            clones
                .entry(id)
                .or_insert((members, Vec::new()))
                .1
                .push(holder);
        }
    }
    for (members, mut holders) in clones.into_values() {
        if holders.len() > 1 {
            holders.sort_by_cached_key(|holder| shallowest_first(tree, holder.dir));
        }
        let mut together = holders[0].common;
        for holder in &holders[1..] {
            uncount(tree, holder.dir, holder.large, holder.blocks);
            together = common(tree, together, holder.common);
        }
        if holders.len() >= members as usize && holders.iter().all(|holder| holder.complete) {
            tree.dirs[together as usize].freeable += holders[0].blocks;
            if let [only] = holders.as_slice()
                && only.large != NONE
            {
                tree.files[only.large as usize].freeable += only.blocks;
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

    /// Drops folders smaller than `smallest`, which stay part of their parent's size. Repositories
    /// stay, because nothing around them can be cleared.
    pub fn prune(self, smallest: u64) -> Tree {
        let mut keep: Vec<bool> = self
            .dirs
            .iter()
            .map(|dir| {
                dir.size >= smallest || dir.gap.is_some() || markers::is_repository(dir.markers)
            })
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
        write(&temp.path().join("app/package.json/file"), 0);
        write(&temp.path().join("other.bin"), 3);
        let tree = scan_all(temp.path());
        assert_eq!(megabytes(tree.dirs[0].size), 23);
        assert_eq!(megabytes(child(&tree, "target").freeable), 20);
        assert_eq!(tree.dirs[0].files, 5);
        assert_eq!(
            child(&tree, "app").markers,
            markers::CARGO,
            "a folder called package.json means nothing"
        );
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

    #[cfg(target_os = "macos")]
    #[test]
    fn counts_a_hard_link_to_a_clone_once() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name);
        write(&path("a/file"), 4);
        fs::create_dir(path("b")).unwrap();
        fs::copy(path("a/file"), path("b/clone")).unwrap();
        fs::hard_link(path("b/clone"), path("b/link")).unwrap();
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
        write(&temp.path().join("cache/repository/.git/HEAD"), 1);
        let tree = scan_all(temp.path()).prune(4 * MB);
        assert_eq!(megabytes(tree.dirs[0].size), 22);
        assert!(tree.dirs.iter().all(|dir| *dir.name != *"small"));
        assert_eq!(child(&tree, "repository").markers, markers::GIT);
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
