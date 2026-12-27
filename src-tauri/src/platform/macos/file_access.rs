//! 剪贴板里的文件能不能去读（见 `platform::may_read_file`）。三种地方碰了会出事，碰之前先在这里看清楚：
//! - 网络盘：断开了的会卡很久；
//! - 没下载到本机的云端文件：一读系统就开始下载，开着离线模式也照样走流量；
//! - 系统保护的位置（桌面、文稿、下载、iCloud、别的 App 的容器、可移除的盘）：没授权过会弹授权框。
//!
//! 只看挂载表和文件属性，不打开文件。

use std::ffi::{c_char, c_int, CStr, OsStr, OsString};
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use parking_lot::Mutex;

use super::messages::full_disk_access_granted;
use crate::platform::ReadFor;

/// 内容还在云端的文件、文件夹（sys/stat.h）
const SF_DATALESS: u32 = 0x4000_0000;
/// 文件系统在本机的盘上（sys/mount.h）。外接硬盘、U 盘、磁盘映像都带，SMB、NFS、自动挂载点不带
const MNT_LOCAL: u32 = 0x1000;
const MNT_NOWAIT: c_int = 2;
// sys/resource.h：这条线程读到没下载的文件时，直接报错，不去下载
const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: c_int = 3;
const IOPOL_SCOPE_THREAD: c_int = 1;
const IOPOL_MATERIALIZE_DEFAULT: c_int = 0;
const IOPOL_MATERIALIZE_OFF: c_int = 1;

/// sys/mount.h 的 struct statfs（64 位 inode 那一版）
#[repr(C)]
struct StatFs {
    bsize: u32,
    iosize: i32,
    blocks: u64,
    bfree: u64,
    bavail: u64,
    files: u64,
    ffree: u64,
    fsid: [i32; 2],
    owner: u32,
    kind: u32,
    flags: u32,
    fssubtype: u32,
    fstypename: [c_char; 16],
    mntonname: [c_char; 1024],
    mntfromname: [c_char; 1024],
    flags_ext: u32,
    reserved: [u32; 7],
}

extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "getfsstat$INODE64")]
    fn getfsstat(buf: *mut StatFs, size: c_int, flags: c_int) -> c_int;
    fn setiopolicy_np(kind: c_int, scope: c_int, policy: c_int) -> c_int;
}

struct Mount {
    at: PathBuf,
    local: bool,
}

impl Mount {
    /// 系统盘自己的几个卷之外的：外接硬盘、U 盘、磁盘映像
    fn removable(&self) -> bool {
        self.at != Path::new("/") && !self.at.starts_with("/System/Volumes")
    }
}

/// 现在挂着哪些盘。`MNT_NOWAIT` 只取系统记着的，不去问每块盘 —— 直接对路径 statfs 的话，断开的网络盘会卡住
fn mounts() -> Vec<Mount> {
    // SAFETY: 第一次只问个数；第二次按给的字节数写进 list，返回写了几个。StatFs 全零是合法的值。
    let list = unsafe {
        let n = getfsstat(std::ptr::null_mut(), 0, MNT_NOWAIT);
        if n <= 0 {
            return Vec::new();
        }
        // 多留几个：两次之间可能刚插上一块盘
        let mut list: Vec<StatFs> = (0..n + 8).map(|_| std::mem::zeroed()).collect();
        let bytes = std::mem::size_of_val(list.as_slice()) as c_int;
        let n = getfsstat(list.as_mut_ptr(), bytes, MNT_NOWAIT);
        list.truncate(usize::try_from(n).unwrap_or(0));
        list
    };
    list.iter()
        .map(|m| Mount {
            // SAFETY: 系统写的是以 0 结尾的字符串，长度在数组以内。
            at: PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(m.mntonname.as_ptr()) }.to_bytes())),
            local: m.flags & MNT_LOCAL != 0,
        })
        .collect()
}

fn mount_of<'a>(path: &Path, mounts: &'a [Mount]) -> Option<&'a Mount> {
    mounts
        .iter()
        .filter(|m| path.starts_with(&m.at))
        .max_by_key(|m| m.at.components().count())
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// 在系统保护的位置里的话，返回授权管到的那一层（桌面、某个 App 的容器、某块外接盘……）
fn protected_root(path: &Path, home: &Path, mounts: &[Mount]) -> Option<PathBuf> {
    if let Some(m) = mount_of(path, mounts).filter(|m| m.removable()) {
        return Some(m.at.clone());
    }
    if let Some(library) = path
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("photoslibrary")))
    {
        return Some(library.to_path_buf());
    }
    let rest = path.strip_prefix(home).ok()?;
    let names: Vec<&str> = rest.iter().map(|n| n.to_str().unwrap_or_default()).collect();
    let depth = match names.as_slice() {
        ["Desktop" | "Documents" | "Downloads", ..] => 1,
        // 通用剪贴板的落地目录：从 iPhone 复制过来的图就在这里，一直读得到
        ["Library", "Group Containers", "group.com.apple.coreservices.useractivityd", ..] => return None,
        ["Library", "Mobile Documents" | "CloudStorage" | "Containers" | "Group Containers", ..] => 3,
        _ => return None,
    };
    Some(home.join(names.iter().take(depth).collect::<PathBuf>()))
}

/// 从根目录一层层走到 `path`，每层先问 `gate` 再碰。中间有替身就跟过去，免得家目录里的一个链接指到网络盘上。
/// 走不到、有一层不让碰、有一层还在云端，都是 false
fn walk(path: &Path, gate: &mut dyn FnMut(&Path) -> bool) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let names = |p: &Path| -> Vec<OsString> {
        p.components()
            .rev()
            .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
            .map(|c| c.as_os_str().to_owned())
            .collect()
    };
    let mut left = names(path);
    let mut at = PathBuf::from("/");
    let mut links = 0;
    while let Some(name) = left.pop() {
        if name == ".." {
            at.pop();
            continue;
        }
        let next = at.join(name);
        if !gate(&next) {
            return false;
        }
        let Ok(meta) = next.symlink_metadata() else { return false };
        if in_cloud(meta.st_flags()) {
            return false;
        }
        if !meta.file_type().is_symlink() {
            at = next;
            continue;
        }
        links += 1;
        let Ok(target) = std::fs::read_link(&next) else { return false };
        if links > 16 {
            return false;
        }
        if target.is_absolute() {
            at = PathBuf::from("/");
        }
        left.extend(names(&target));
    }
    true
}

fn in_cloud(flags: u32) -> bool {
    flags & SF_DATALESS != 0
}

/// 这次运行里读成功过的受保护的位置：用户已经允许了，再读不会又弹框
static ALLOWED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// 见 `platform::may_read_file`
pub fn may_read(path: &Path, why: ReadFor) -> bool {
    let (mounts, home) = (mounts(), home());
    // 只有真的走进受保护的位置才去看有没有「完全磁盘访问」，一次判断里只看一次
    let mut full = None;
    walk(path, &mut |at| {
        if !mount_of(at, &mounts).is_some_and(|m| m.local) {
            return false;
        }
        let Some(root) = protected_root(at, &home, &mounts) else { return true };
        match why {
            ReadFor::Copied => true,
            ReadFor::Viewing if ALLOWED.lock().contains(&root) => true,
            ReadFor::Viewing | ReadFor::History => *full.get_or_insert_with(full_disk_access_granted),
        }
    })
}

/// 读成功了，记下它在哪个受保护的位置
pub fn read_ok(path: &Path) {
    if let Some(root) = protected_root(path, &home(), &mounts()) {
        let mut allowed = ALLOWED.lock();
        if !allowed.contains(&root) {
            allowed.push(root);
        }
    }
}

/// 在系统保护的位置（不管授没授权）
pub fn is_protected(path: &Path) -> bool {
    protected_root(path, &home(), &mounts()).is_some()
}

/// 只看路径：在不在本机的盘上。不碰文件，断开的网络盘也不会卡
pub fn on_local_disk(path: &Path) -> bool {
    path.is_absolute() && mount_of(path, &mounts()).is_some_and(|m| m.local)
}

/// 这里面读文件，碰到内容还在云端的直接报错。上面已经看过一遍，这是防漏的：看完到真去读之间，系统可能刚把它挪上云
pub fn without_download<T>(read: impl FnOnce() -> T) -> T {
    let set = |policy| {
        // SAFETY: 只改当前线程的读写策略，没有指针参数。
        unsafe { setiopolicy_np(IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES, IOPOL_SCOPE_THREAD, policy) }
    };
    set(IOPOL_MATERIALIZE_OFF);
    let out = read();
    // 线程是从线程池借的，用完放回系统默认
    set(IOPOL_MATERIALIZE_DEFAULT);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<Mount> {
        [
            ("/", true),
            ("/System/Volumes/Data", true),
            ("/System/Volumes/Data/home", false), // 自动挂载点
            ("/Volumes/USB Disk", true),       // 外接 exFAT
            ("/Volumes/nas", false),              // smbfs
            ("/Volumes/nas/inner", true),         // 网络盘里再挂了一个本机的映像
            ("/Users/x/mnt/nfs", false),
            ("/private/tmp/dmg.1", true),
        ]
        .map(|(at, local)| Mount { at: at.into(), local })
        .into()
    }

    /// 外接硬盘以前按 /Volumes 前缀一律当网络盘，没有预览也没有图标
    #[test]
    fn external_disks_are_local_and_network_mounts_are_not() {
        let t = table();
        let local = |p: &str| mount_of(Path::new(p), &t).is_some_and(|m| m.local);
        for p in ["/Users/x/a.png", "/Volumes/USB Disk/a.png", "/Volumes/nas/inner/a.png", "/Volumes/nas2/a.png", "/private/tmp/dmg.1/a.png"] {
            assert!(local(p), "{p}");
        }
        for p in ["/Volumes/nas/a.png", "/Volumes/nas", "/Users/x/mnt/nfs/a.png", "/System/Volumes/Data/home/x/a.png"] {
            assert!(!local(p), "{p}");
        }
        assert!(mount_of(Path::new("/a"), &[]).is_none());
    }

    #[test]
    fn protected_places() {
        let (t, home) = (table(), Path::new("/Users/x"));
        let root = |p: &str| protected_root(Path::new(p), home, &t).map(|r| r.to_string_lossy().into_owned());
        for (path, want) in [
            ("/Users/x/Desktop/a.png", "/Users/x/Desktop"),
            ("/Users/x/Documents/b/a.png", "/Users/x/Documents"),
            ("/Users/x/Downloads", "/Users/x/Downloads"),
            ("/Users/x/Library/Mobile Documents/com~apple~CloudDocs/a.png", "/Users/x/Library/Mobile Documents/com~apple~CloudDocs"),
            ("/Users/x/Library/CloudStorage/OneDrive/a.png", "/Users/x/Library/CloudStorage/OneDrive"),
            ("/Users/x/Library/Containers/com.tencent.xinWeChat/Data/a.png", "/Users/x/Library/Containers/com.tencent.xinWeChat"),
            ("/Users/x/Library/Group Containers/abc/a.png", "/Users/x/Library/Group Containers/abc"),
            ("/Users/x/Pictures/Photos Library.photoslibrary/originals/a.heic", "/Users/x/Pictures/Photos Library.photoslibrary"),
            ("/Volumes/USB Disk/Pictures/a.png", "/Volumes/USB Disk"),
            ("/private/tmp/dmg.1/a.png", "/private/tmp/dmg.1"),
        ] {
            assert_eq!(root(path).as_deref(), Some(want), "{path}");
        }
        for path in [
            "/Users/x/a.png",
            "/Users/x/Pictures/a.png",
            "/Users/x/Desktop2/a.png",
            "/Users/y/Desktop/a.png",
            "/private/var/folders/ab/T/a.png",
            "/Users/x/Library/Caches/WeType/1.png",
            "/Users/x/Library/Group Containers/group.com.apple.coreservices.useractivityd/shared-pasteboard/items/A/IMG.jpeg",
        ] {
            assert_eq!(root(path), None, "{path}");
        }
    }

    #[test]
    fn cloud_flag() {
        assert!(in_cloud(0x4000_0000));
        assert!(in_cloud(0x4000_0020));
        assert!(!in_cloud(0));
        assert!(!in_cloud(0x20)); // 只是被系统压缩过
    }

    /// 每层先问再碰；替身跟到真正的位置再问一遍；绕圈的、不存在的、相对路径都不算
    #[test]
    fn walks_through_links_and_stops_at_the_gate() {
        let dir = std::env::temp_dir().join(format!("dato-walk-{}", uuid::Uuid::new_v4()));
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("a.png"), "x").unwrap();
        let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, dir.join(name)).unwrap();
        link("real", "near");
        link(&real.to_string_lossy(), "far");
        link("loop2", "loop1");
        link("loop1", "loop2");
        let go = |p: &str, deny: &str| {
            let mut seen = Vec::new();
            let ok = walk(&dir.join(p), &mut |at| {
                seen.push(at.to_path_buf());
                deny.is_empty() || !at.ends_with(deny)
            });
            (ok, seen)
        };
        for p in ["real/a.png", "near/a.png", "far/a.png", "near/../real/a.png"] {
            assert!(go(p, "").0, "{p}");
        }
        let (ok, seen) = go("near/a.png", "real");
        assert!(!ok);
        assert!(!seen.iter().any(|p| p.ends_with("a.png")), "拦住以后不能再往里走");
        assert!(!go("loop1/a.png", "").0);
        assert!(!go("real/none.png", "").0);
        assert!(!walk(Path::new("a.png"), &mut |_| true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 真的读一次这台机器的挂载表：根目录和临时目录都在本机的盘上
    #[test]
    fn this_machine() {
        let t = mounts();
        assert!(t.iter().any(|m| m.at == Path::new("/") && m.local));
        assert!(on_local_disk(&std::env::temp_dir()));
        assert!(!on_local_disk(Path::new("relative.png")));
        let file = std::env::temp_dir().join(format!("dato-access-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&file, "x").unwrap();
        assert!(may_read(&file, ReadFor::Copied));
        // 有的机器把临时目录放在外接盘上：那就要看有没有「完全磁盘访问」，这里不管
        if !is_protected(&file) {
            assert!(may_read(&file, ReadFor::Viewing) && may_read(&file, ReadFor::History));
        }
        assert_eq!(without_download(|| std::fs::read(&file)).unwrap(), b"x");
        std::fs::remove_file(&file).unwrap();
        assert!(!may_read(&file, ReadFor::Copied));
    }
}
