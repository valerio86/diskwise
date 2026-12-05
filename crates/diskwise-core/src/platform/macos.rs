//! macOS probes: APFS volumes (diskutil), local snapshots (tmutil), swap (sysctl),
//! and download sources (kMDItemWhereFroms).

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::system::{ContainerInfo, SystemInfo, VolumeInfo, run};

const WHERE_FROMS_ATTR: &str = "com.apple.metadata:kMDItemWhereFroms";

pub(crate) fn probe(path: &str, info: &mut SystemInfo) {
    match container_for(path) {
        Ok(c) => info.container = Some(c),
        Err(e) => info.warnings.push(format!("APFS volumes: {e:#}")),
    }
    match local_snapshots() {
        Ok(s) => info.snapshots = s,
        Err(e) => info.warnings.push(format!("snapshots: {e:#}")),
    }
    match run("sysctl", &["-n", "vm.swapusage"]) {
        Ok(out) => match super::parse_sysctl_swap(&String::from_utf8_lossy(&out)) {
            Some(s) => info.swap = Some(s),
            None => info.warnings.push("swap: unexpected sysctl output".into()),
        },
        Err(e) => info.warnings.push(format!("swap: {e:#}")),
    }
}

/// URLs recorded by browsers: a binary plist array (file URL, then referring page).
pub(crate) fn download_urls(path: &Path) -> Vec<String> {
    match xattr::get(path, WHERE_FROMS_ATTR) {
        Ok(Some(bytes)) => plist::from_bytes(&bytes).unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub(crate) fn set_download_urls(path: &Path, urls: &[&str]) -> bool {
    let mut buf = Vec::new();
    plist::to_writer_binary(&mut buf, &urls).unwrap();
    xattr::set(path, WHERE_FROMS_ATTR, &buf).is_ok()
}

fn container_for(path: &str) -> Result<ContainerInfo> {
    #[derive(Deserialize)]
    struct Info {
        #[serde(rename = "APFSContainerReference")]
        container: String,
    }
    #[derive(Deserialize)]
    struct List {
        #[serde(rename = "Containers")]
        containers: Vec<Container>,
    }
    #[derive(Deserialize)]
    struct Container {
        #[serde(rename = "ContainerReference")]
        reference: String,
        #[serde(rename = "CapacityCeiling")]
        capacity: u64,
        #[serde(rename = "CapacityFree")]
        free: u64,
        #[serde(rename = "Volumes")]
        volumes: Vec<Volume>,
    }
    #[derive(Deserialize)]
    struct Volume {
        #[serde(rename = "Name")]
        name: String,
        #[serde(rename = "DeviceIdentifier")]
        device: String,
        #[serde(rename = "Roles", default)]
        roles: Vec<String>,
        #[serde(rename = "CapacityInUse")]
        used: u64,
    }

    let info: Info = plist::from_bytes(&run("diskutil", &["info", "-plist", path])?)
        .context("parsing diskutil info")?;
    let list: List = plist::from_bytes(&run("diskutil", &["apfs", "list", "-plist"])?)
        .context("parsing diskutil apfs list")?;
    let c = list
        .containers
        .into_iter()
        .find(|c| c.reference == info.container)
        .ok_or_else(|| anyhow!("container {} not found", info.container))?;
    let mut volumes: Vec<VolumeInfo> = c
        .volumes
        .into_iter()
        .map(|v| VolumeInfo {
            name: v.name,
            device: v.device,
            roles: v.roles,
            used: v.used,
        })
        .collect();
    volumes.sort_by_key(|v| std::cmp::Reverse(v.used));
    Ok(ContainerInfo {
        reference: c.reference,
        capacity: c.capacity,
        free: c.free,
        volumes,
    })
}

fn local_snapshots() -> Result<Vec<String>> {
    let out = run("tmutil", &["listlocalsnapshots", "/"])?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("com.apple."))
        .map(String::from)
        .collect())
}

/// Bytes of a file that no other file shares (APFS "private size"): 0 for a full
/// clone, its whole allocation for an ordinary file. `None` if the filesystem
/// doesn't say (HFS+, exFAT, network volumes).
pub(crate) fn private_size(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut req: libc::attrlist = unsafe { std::mem::zeroed() };
    req.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    req.commonattr = libc::ATTR_CMN_RETURNED_ATTRS;
    // With FSOPT_ATTR_CMN_EXTENDED, `forkattr` selects extended common attributes.
    req.forkattr = libc::ATTR_CMNEXT_PRIVATESIZE;

    // Reply: u32 length, the attribute_set_t of what was returned, then the off_t.
    #[repr(C, packed(4))]
    struct Reply {
        length: u32,
        returned: libc::attribute_set_t,
        private_size: libc::off_t,
    }
    let mut reply: Reply = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::getattrlist(
            c_path.as_ptr(),
            (&mut req as *mut libc::attrlist).cast(),
            (&mut reply as *mut Reply).cast(),
            std::mem::size_of::<Reply>(),
            libc::FSOPT_NOFOLLOW | libc::FSOPT_ATTR_CMN_EXTENDED,
        )
    };
    let returned = reply.returned.forkattr;
    let size = reply.private_size;
    (rc == 0 && returned & libc::ATTR_CMNEXT_PRIVATESIZE != 0 && size >= 0).then_some(size as u64)
}

/// A file's private size (as `private_size`) and APFS clone id, in one call:
/// pure clones of each other share the id. `None` if the filesystem doesn't
/// say both.
pub(crate) fn clone_info(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut req: libc::attrlist = unsafe { std::mem::zeroed() };
    req.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    req.commonattr = libc::ATTR_CMN_RETURNED_ATTRS;
    req.forkattr = libc::ATTR_CMNEXT_PRIVATESIZE | libc::ATTR_CMNEXT_CLONEID;

    // Attributes come back in the order of their bits: private size, then
    // clone id.
    #[repr(C, packed(4))]
    struct Reply {
        length: u32,
        returned: libc::attribute_set_t,
        private_size: libc::off_t,
        clone_id: u64,
    }
    let mut reply: Reply = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::getattrlist(
            c_path.as_ptr(),
            (&mut req as *mut libc::attrlist).cast(),
            (&mut reply as *mut Reply).cast(),
            std::mem::size_of::<Reply>(),
            libc::FSOPT_NOFOLLOW | libc::FSOPT_ATTR_CMN_EXTENDED,
        )
    };
    let returned = reply.returned.forkattr;
    let want = libc::ATTR_CMNEXT_PRIVATESIZE | libc::ATTR_CMNEXT_CLONEID;
    let (size, id) = (reply.private_size, reply.clone_id);
    (rc == 0 && returned & want == want && size >= 0).then_some((size as u64, id))
}

/// Where diskwise keeps caches: ~/Library/Caches/diskwise.
pub(crate) fn cache_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("Library/Caches/diskwise"))
}

/// Whether the volume holding `path` can make clones (APFS).
pub(crate) fn can_clone(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c_path.as_ptr(), &mut st) } != 0 {
        return false;
    }
    let name = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) };
    name.to_bytes() == b"apfs"
}

/// Make `dst` (which must not exist) an APFS clone of `src`: same contents,
/// sharing all storage until either is changed.
pub(crate) fn clone_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))
    };
    let (s, d) = (c(src)?, c(dst)?);
    const CLONE_NOFOLLOW: u32 = 0x0001;
    if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn set_flags(to: &Path, flags: u32) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let p = std::ffi::CString::new(to.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))?;
    if unsafe { libc::lchflags(p.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Clear every file flag (hidden, locked, …) that a clone inherited.
pub(crate) fn clear_flags(to: &Path) -> std::io::Result<()> {
    use std::os::darwin::fs::MetadataExt;
    if std::fs::symlink_metadata(to)?.st_flags() == 0 {
        return Ok(());
    }
    set_flags(to, 0)
}

/// Give `to` exactly the file flags of `from` (set last: "locked" blocks changes).
pub(crate) fn copy_flags(from: &std::fs::Metadata, to: &Path) -> std::io::Result<()> {
    use std::os::darwin::fs::MetadataExt;
    if std::fs::symlink_metadata(to)?.st_flags() == from.st_flags() {
        return Ok(());
    }
    set_flags(to, from.st_flags())
}

/// Also carry over the creation date.
pub(crate) fn with_created(
    times: std::fs::FileTimes,
    from: &std::fs::Metadata,
) -> std::fs::FileTimes {
    use std::os::darwin::fs::FileTimesExt;
    match from.created() {
        Ok(t) => times.set_created(t),
        Err(_) => times,
    }
}

/// Where diskwise keeps settings: ~/Library/Application Support/diskwise.
pub(crate) fn config_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("Library/Application Support/diskwise"))
}

/// Folders iCloud keeps in sync that a file walk can't tell apart from plain
/// ones: ~/Desktop and ~/Documents when "Desktop & Documents Folders" is on.
pub(crate) fn synced_folders() -> Vec<std::path::PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Vec::new();
    };
    let mobile = home.join("Library/Mobile Documents");
    [
        ("Desktop", "FXICloudDriveDesktop"),
        ("Documents", "FXICloudDriveDocuments"),
    ]
    .into_iter()
    .filter_map(|(name, key)| {
        let folder = home.join(name);
        let setting = run("defaults", &["read", "com.apple.finder", key])
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim() == "1");
        let links_into_icloud = std::fs::symlink_metadata(&folder)
            .is_ok_and(|m| m.file_type().is_symlink())
            && std::fs::canonicalize(&folder).is_ok_and(|t| t.starts_with(&mobile));
        let marked = xattr::get(&folder, "com.apple.icloud.desktop").is_ok_and(|v| v.is_some());
        icloud_synced(setting, links_into_icloud, marked).then_some(folder)
    })
    .collect()
}

/// Any one sign is enough: Finder's setting, the folder being a link into
/// iCloud Drive, or iCloud's marker on the folder itself. (The marker on the
/// copies *inside* iCloud Drive is left over after syncing is turned off, so
/// it doesn't count.)
pub(crate) fn icloud_synced(setting: Option<bool>, links_into_icloud: bool, marked: bool) -> bool {
    setting == Some(true) || links_into_icloud || marked
}

#[cfg(test)]
mod icloud_tests {
    use super::icloud_synced;

    #[test]
    fn signs() {
        assert!(!icloud_synced(Some(false), false, false));
        assert!(!icloud_synced(None, false, false));
        assert!(icloud_synced(Some(true), false, false));
        assert!(icloud_synced(None, true, false));
        assert!(icloud_synced(Some(false), false, true));
    }
}
