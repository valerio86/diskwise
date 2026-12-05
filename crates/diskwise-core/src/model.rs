use serde::{Deserialize, Serialize};

/// Version of the JSON snapshot format. Bump when the shape changes.
pub const SNAPSHOT_VERSION: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Dir,
    File,
    /// Aggregate of children too small to list individually.
    Rest,
    /// A symbolic link (not followed). Its own size is tiny; what it points to
    /// is counted where it lives, if inside the scan.
    Link,
}

/// One entry in the size tree. Directory sizes include everything beneath them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub kind: NodeKind,
    /// Bytes actually allocated on disk (st_blocks * 512); hard links counted once.
    pub allocated: u64,
    /// Apparent size (st_size) of regular files.
    pub logical: u64,
    /// Number of non-directory entries beneath (or represented by) this node.
    pub files: u64,
    /// Number of directories beneath this node (excluding itself).
    pub dirs: u64,
    /// Most recent modification time in this subtree, Unix seconds.
    pub newest_mtime: i64,
    /// True if this directory (or something under it) could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    /// The name on disk isn't valid UTF-8, so `name` is an approximation that
    /// mustn't be used to act on the item.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lossy_name: bool,
    /// For links: the target as written in the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl Node {
    pub fn new(name: String, kind: NodeKind) -> Self {
        Node {
            name,
            kind,
            allocated: 0,
            logical: 0,
            files: 0,
            dirs: 0,
            newest_mtime: 0,
            incomplete: false,
            children: Vec::new(),
            lossy_name: false,
            target: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ErrorSummary {
    pub count: u64,
    /// First few unreadable paths, for diagnosis (usually missing Full Disk Access).
    pub samples: Vec<String>,
    /// Every folder that couldn't be read (display paths, sorted; at most
    /// 20,000). A later scan that can read one mustn't take its contents for
    /// growth. Empty in snapshots made before it was kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<String>,
}

/// Everything one scan produces; serialized as the snapshot JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    /// Platform the scan ran on ("macos", "linux"); empty in v1 snapshots (macOS).
    #[serde(default)]
    pub os: String,
    pub root: String,
    pub scanned_at: i64,
    pub duration_ms: u64,
    pub min_node_size: u64,
    /// Other mounted filesystems inside the root were left out (the default).
    #[serde(default = "yes")]
    pub one_filesystem: bool,
    pub tree: Node,
    pub errors: ErrorSummary,
    /// Mount points of other filesystems inside the root that were not scanned.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_mounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<crate::system::SystemInfo>,
    /// Files that could have duplicates or other versions: big enough to
    /// matter, in places where people keep their own files, and sharing their
    /// size with another file or named as another version of one. Input for
    /// `dupes::find` and `versions::find`; empty in snapshots older than
    /// version 5, and only size collisions before version 6.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub large_files: Vec<LargeFile>,
    /// Folders kept in sync with a cloud or other devices (Dropbox, Syncthing,
    /// Nextcloud…), found by their marker files. Deleting there deletes
    /// everywhere, so duplicates inside are never preselected for action.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub synced_roots: Vec<String>,
    /// Symbolic links in people's own folders (where duplicates are looked
    /// for), recorded before small items are folded away: a link to a copy
    /// means something refers to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkInfo>,
}

/// A symbolic link: where it is (display path) and what it says (as written).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub path: String,
    pub target: String,
}

/// One file the scan noted as a possible duplicate (see `Snapshot::large_files`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LargeFile {
    /// Display path (as `Snapshot::path_of` gives it).
    pub path: String,
    /// Logical size in bytes.
    pub size: u64,
    pub allocated: u64,
    pub mtime: i64,
    /// Creation (birth) time, Unix seconds; 0 if the filesystem doesn't record it.
    /// A Finder copy keeps the original's mtime but gets a new creation time, so
    /// this is what tells an original from its copies.
    #[serde(default)]
    pub created: i64,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
}

fn yes() -> bool {
    true
}

impl Snapshot {
    /// The platform this snapshot was taken on (falls back to this machine's for
    /// an unknown name).
    pub fn platform(&self) -> &'static crate::Platform {
        crate::Platform::by_name(&self.os).unwrap_or(crate::platform::CURRENT)
    }
}
