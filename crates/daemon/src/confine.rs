//! Landlock confinement for the head model builder (see `heads.rs`): once
//! it has read its SOFA file, the thread that parses it may only create and
//! write files in its output directory. It reads nothing, makes no TCP
//! connection, and on kernels that scope them, signals no process and
//! reaches no abstract socket outside its own domain.
//!
//! Called through raw system calls, as `landlock(7)` documents them; the
//! constants and structures are those of `linux/landlock.h`.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const CREATE_RULESET_VERSION: libc::c_uint = 1 << 0;
const RULE_PATH_BENEATH: libc::c_int = 1;

const ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
const ACCESS_FS_MAKE_REG: u64 = 1 << 8;
/// Every filesystem right of ABI 1 (Linux 5.13), execute through make_sym.
const ACCESS_FS_ABI_1: u64 = (1 << 13) - 1;
/// ABI 2 (Linux 5.19).
const ACCESS_FS_REFER: u64 = 1 << 13;
/// ABI 3 (Linux 6.2).
const ACCESS_FS_TRUNCATE: u64 = 1 << 14;
/// ABI 4 (Linux 6.7).
const ACCESS_NET_BIND_TCP: u64 = 1 << 0;
const ACCESS_NET_CONNECT_TCP: u64 = 1 << 1;
/// ABI 5 (Linux 6.10).
const ACCESS_FS_IOCTL_DEV: u64 = 1 << 15;
/// ABI 6 (Linux 6.12).
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// `struct landlock_ruleset_attr`. A kernel of an older ABI reads only its
/// first fields and accepts the rest while they are zero.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr`, packed in the kernel's header.
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: libc::c_int,
}

/// The kernel's Landlock ABI version; an `Unsupported` error when it has
/// no Landlock or it is off.
fn abi() -> io::Result<libc::c_long> {
    // SAFETY: with a null attribute, size 0 and the version flag the call
    // reads no memory and returns the ABI version or -1.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        )
    };
    if abi >= 1 {
        return Ok(abi);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOSYS | libc::EOPNOTSUPP) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the kernel has no Landlock, or it is off",
        )),
        _ => Err(error),
    }
}

/// The ruleset for the ABI `abi`: every right it knows is handled, so all
/// of them are denied except what a rule allows.
fn ruleset_for(abi: libc::c_long) -> RulesetAttr {
    let mut ruleset = RulesetAttr {
        handled_access_fs: ACCESS_FS_ABI_1,
        handled_access_net: 0,
        scoped: 0,
    };
    if abi >= 2 {
        ruleset.handled_access_fs |= ACCESS_FS_REFER;
    }
    if abi >= 3 {
        ruleset.handled_access_fs |= ACCESS_FS_TRUNCATE;
    }
    if abi >= 4 {
        ruleset.handled_access_net = ACCESS_NET_BIND_TCP | ACCESS_NET_CONNECT_TCP;
    }
    if abi >= 5 {
        ruleset.handled_access_fs |= ACCESS_FS_IOCTL_DEV;
    }
    if abi >= 6 {
        ruleset.scoped = SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL;
    }
    ruleset
}

fn check(result: libc::c_long) -> io::Result<libc::c_long> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Restrict the calling thread, and every process it starts, to creating
/// and writing regular files beneath `dir`. Files and sockets already open
/// stay usable. Fails with `Unsupported` where the kernel cannot confine.
pub fn confine_writes_to(dir: &Path) -> io::Result<()> {
    let abi = abi()?;
    let ruleset = ruleset_for(abi);
    // SAFETY: `ruleset` is a live `landlock_ruleset_attr` of the size
    // passed; the call returns a new descriptor or -1.
    let ruleset_fd = check(unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &ruleset as *const RulesetAttr,
            std::mem::size_of::<RulesetAttr>(),
            0 as libc::c_uint,
        )
    })?;
    let ruleset_fd = libc::c_int::try_from(ruleset_fd).map_err(io::Error::other)?;
    // SAFETY: the kernel just returned this descriptor, which nothing
    // else owns.
    let ruleset_fd = unsafe { OwnedFd::from_raw_fd(ruleset_fd) };
    let beneath = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(dir)?;
    let mut allowed = ACCESS_FS_WRITE_FILE | ACCESS_FS_MAKE_REG;
    if abi >= 3 {
        allowed |= ACCESS_FS_TRUNCATE;
    }
    let rule = PathBeneathAttr {
        allowed_access: allowed,
        parent_fd: beneath.as_raw_fd(),
    };
    // SAFETY: `rule` is a live `landlock_path_beneath_attr` and both
    // descriptors are open through the call.
    check(unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset_fd.as_raw_fd(),
            RULE_PATH_BENEATH,
            &rule as *const PathBeneathAttr,
            0 as libc::c_uint,
        )
    })?;
    // SAFETY: prctl with these integer arguments reads no memory.
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }.into())?;
    // SAFETY: `ruleset_fd` is an open Landlock ruleset.
    check(unsafe {
        libc::syscall(
            libc::SYS_landlock_restrict_self,
            ruleset_fd.as_raw_fd(),
            0 as libc::c_uint,
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Restricting a thread of its own leaves the test process as it was.
    #[test]
    fn confined_thread_writes_only_its_directory() {
        let root =
            std::env::temp_dir().join(format!("bigsound-confine-test-{}", std::process::id()));
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let outside = root.join("secret");
        std::fs::write(&outside, b"private").unwrap();
        let (inside, read, written, reached_up) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    confine_writes_to(&out).expect("this kernel confines with Landlock");
                    (
                        std::fs::write(out.join("hrir.wav"), b"set").map_err(|e| e.kind()),
                        std::fs::read(&outside).map(drop).map_err(|e| e.kind()),
                        std::fs::write(root.join("planted"), b"x").map_err(|e| e.kind()),
                        std::fs::read("/etc/passwd").map(drop).map_err(|e| e.kind()),
                    )
                })
                .join()
                .unwrap()
        });
        assert_eq!(inside, Ok(()));
        let denied = Err(io::ErrorKind::PermissionDenied);
        assert_eq!(read, denied, "read a file outside");
        assert_eq!(written, denied, "wrote a file outside");
        assert_eq!(reached_up, denied, "read a system file");
        assert_eq!(std::fs::read(out.join("hrir.wav")).unwrap(), b"set");
        std::fs::remove_dir_all(root).unwrap();
    }
}
