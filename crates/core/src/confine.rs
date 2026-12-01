//! Confinement for the head model builder (see `heads.rs`): once it has
//! read its SOFA file, the thread that parses it may only create and write
//! files in its output directory. Landlock denies every other file right,
//! TCP and, on kernels that know them, UDP, pathname sockets, signals and
//! abstract sockets outside its domain; a seccomp filter denies it any new
//! socket and io_uring, so on older kernels it cannot reach the session
//! bus either.
//!
//! Called through raw system calls, as `landlock(7)` and `seccomp(2)`
//! document them; the constants and structures are those of
//! `linux/landlock.h`, `linux/filter.h` and `linux/audit.h`.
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
/// ABI 9.
const ACCESS_FS_RESOLVE_UNIX: u64 = 1 << 16;
/// ABI 10.
const ACCESS_NET_BIND_UDP: u64 = 1 << 2;
const ACCESS_NET_CONNECT_SEND_UDP: u64 = 1 << 3;

/// The classic BPF instructions a seccomp filter is made of:
/// `BPF_LD | BPF_W | BPF_ABS`, `BPF_JMP | BPF_JEQ | BPF_K` and
/// `BPF_RET | BPF_K` of `linux/bpf_common.h`.
const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JMP_JEQ_K: u16 = 0x15;
const BPF_JMP_JGE_K: u16 = 0x35;
const BPF_RET_K: u16 = 0x06;
/// Where `struct seccomp_data` holds the system call and the architecture.
const SECCOMP_DATA_NR: u32 = 0;
const SECCOMP_DATA_ARCH: u32 = 4;
/// `AUDIT_ARCH_*` of the architecture built for: a call through another
/// ABI has other numbers, so the filter kills it.
#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xC000_00B7;
/// `__X32_SYSCALL_BIT` of `asm/unistd.h`: an x32 call carries x86_64's
/// architecture and its number with this bit set, which no native call has.
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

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
    if abi >= 9 {
        ruleset.handled_access_fs |= ACCESS_FS_RESOLVE_UNIX;
    }
    if abi >= 10 {
        ruleset.handled_access_net |= ACCESS_NET_BIND_UDP | ACCESS_NET_CONNECT_SEND_UDP;
    }
    ruleset
}

/// The seccomp filter: `socket`, `socketpair` and `io_uring_setup`, whose
/// rings make network calls seccomp never sees, fail with `EPERM`, and so
/// does `truncate`, which Landlock before ABI 3 leaves open outside the
/// output folder; a call through a foreign ABI, x32 included, kills the
/// process; the rest runs.
fn socket_filter() -> [libc::sock_filter; 12] {
    let statement = |code, k| libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    };
    let jump_if = |k, jt, jf| libc::sock_filter {
        code: BPF_JMP_JEQ_K,
        jt,
        jf,
        k,
    };
    let number = |nr: libc::c_long| u32::try_from(nr).expect("system call numbers are small");
    [
        statement(BPF_LD_W_ABS, SECCOMP_DATA_ARCH),
        jump_if(AUDIT_ARCH, 1, 0),
        statement(BPF_RET_K, libc::SECCOMP_RET_KILL_PROCESS),
        statement(BPF_LD_W_ABS, SECCOMP_DATA_NR),
        libc::sock_filter {
            code: BPF_JMP_JGE_K,
            jt: 0,
            jf: 1,
            k: X32_SYSCALL_BIT,
        },
        statement(BPF_RET_K, libc::SECCOMP_RET_KILL_PROCESS),
        jump_if(number(libc::SYS_truncate), 4, 0),
        jump_if(number(libc::SYS_socket), 3, 0),
        jump_if(number(libc::SYS_socketpair), 2, 0),
        jump_if(number(libc::SYS_io_uring_setup), 1, 0),
        statement(BPF_RET_K, libc::SECCOMP_RET_ALLOW),
        statement(
            BPF_RET_K,
            libc::SECCOMP_RET_ERRNO | u32::try_from(libc::EPERM).expect("EPERM is small"),
        ),
    ]
}

fn check(result: libc::c_long) -> io::Result<libc::c_long> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Install [`socket_filter`] on the calling thread, which must have set no
/// new privileges already.
fn deny_sockets() -> io::Result<()> {
    let filter = socket_filter();
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).expect("the filter is short"),
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: `program` points at `filter`, both live through the call,
    // which copies the program; the caller set no new privileges.
    check(unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            0 as libc::c_uint,
            &program as *const libc::sock_fprog,
        )
    })
    .map(drop)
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
    deny_sockets()?;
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
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    /// A new local stream socket.
    fn unix_socket() -> io::Result<OwnedFd> {
        // SAFETY: socket(2) with integer arguments reads no memory.
        let fd = check(
            unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) }
                .into(),
        )?;
        let fd = libc::c_int::try_from(fd).map_err(io::Error::other)?;
        // SAFETY: the kernel just returned this descriptor, which nothing else owns.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// Connect `socket` to the local socket at `path`, through connect(2)
    /// itself: std makes a new socket for each connection.
    fn connect_unix(socket: &OwnedFd, path: &Path) -> io::Result<()> {
        // SAFETY: all-zero bytes are a valid `sockaddr_un`.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.len() >= address.sun_path.len() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
            *slot = *byte as libc::c_char;
        }
        // SAFETY: `address` is a live, NUL-terminated `sockaddr_un` of the size passed.
        let connected = unsafe {
            libc::connect(
                socket.as_raw_fd(),
                (&raw const address).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            )
        };
        check(connected.into()).map(drop)
    }

    /// Oracle: the rights and scopes `linux/landlock.h` gives each ABI.
    #[test]
    fn ruleset_follows_landlock_abi() {
        let fs_1 = (1 << 13) - 1;
        for (abi, fs, net, scoped) in [
            (1, fs_1, 0, 0),
            (2, fs_1 | 1 << 13, 0, 0),
            (3, fs_1 | 1 << 13 | 1 << 14, 0, 0),
            (4, fs_1 | 1 << 13 | 1 << 14, 0b11, 0),
            (5, (1 << 16) - 1, 0b11, 0),
            (6, (1 << 16) - 1, 0b11, 0b11),
            (8, (1 << 16) - 1, 0b11, 0b11),
            (9, (1 << 17) - 1, 0b11, 0b11),
            (10, (1 << 17) - 1, 0b1111, 0b11),
        ] {
            let ruleset = ruleset_for(abi);
            assert_eq!(
                (
                    ruleset.handled_access_fs,
                    ruleset.handled_access_net,
                    ruleset.scoped
                ),
                (fs, net, scoped),
                "ABI {abi}"
            );
        }
    }

    /// Guards: security refusal: x32 calls share x86_64's audit
    /// architecture and differ by `__X32_SYSCALL_BIT` (`asm/unistd.h`), so
    /// only their numbers tell them apart. Run in a child, which the filter
    /// kills.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn x32_call_kills_the_process() {
        // SAFETY: the child calls only prctl, seccomp, syscall and _exit,
        // which take no lock and allocate nothing, so the threads fork left
        // behind cannot block it.
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork: {}", io::Error::last_os_error());
        if child == 0 {
            // SAFETY: integer arguments; the filter outlives the call.
            unsafe {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || deny_sockets().is_err()
                {
                    libc::_exit(2);
                }
                libc::syscall(libc::c_long::from(X32_SYSCALL_BIT) | libc::SYS_getpid);
                libc::_exit(0);
            }
        }
        let mut status = 0;
        // SAFETY: `status` is a live integer the call writes.
        assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
        assert!(
            libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSYS,
            "the child ended with wait status {status:#x}"
        );
    }

    /// Restricting a thread of its own leaves the test process as it was.
    #[test]
    fn confined_thread_writes_only_its_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let outside = root.join("secret");
        std::fs::write(&outside, b"private").unwrap();
        std::fs::write(out.join("old.wav"), b"old set").unwrap();
        let bus = root.join("bus");
        let _listener = std::os::unix::net::UnixListener::bind(&bus).unwrap();
        // Made before the confinement, as a descriptor the builder kept would be.
        let kept = unix_socket().unwrap();
        let path_of_outside =
            std::ffi::CString::new(outside.as_os_str().as_encoded_bytes()).unwrap();
        let (inside, rewritten, read, written, reached_up, sockets, reached_bus, truncated) =
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        confine_writes_to(&out).expect("this kernel confines with Landlock");
                        (
                            std::fs::write(out.join("hrir.wav"), b"set").map_err(|e| e.kind()),
                            std::fs::write(out.join("old.wav"), b"new").map_err(|e| e.kind()),
                            std::fs::read(&outside).map(drop).map_err(|e| e.kind()),
                            std::fs::write(root.join("planted"), b"x").map_err(|e| e.kind()),
                            std::fs::read("/etc/passwd").map(drop).map_err(|e| e.kind()),
                            [
                                std::net::TcpStream::connect("127.0.0.1:9").map(drop),
                                std::net::UdpSocket::bind("127.0.0.1:0").map(drop),
                                unix_socket().map(drop),
                            ]
                            .map(|result| result.map_err(|e| e.kind())),
                            connect_unix(&kept, &bus).map_err(|e| e.kind()),
                            // SAFETY: a NUL-terminated path, read by the call
                            // alone.
                            match unsafe { libc::truncate(path_of_outside.as_ptr(), 0) } {
                                0 => Ok(()),
                                _ => Err(io::Error::last_os_error().kind()),
                            },
                        )
                    })
                    .join()
                    .unwrap()
            });
        assert_eq!(inside, Ok(()));
        assert_eq!(rewritten, Ok(()), "replaced a file it wrote");
        let denied = Err(io::ErrorKind::PermissionDenied);
        assert_eq!(read, denied, "read a file outside");
        assert_eq!(written, denied, "wrote a file outside");
        assert_eq!(reached_up, denied, "read a system file");
        assert_eq!(sockets, [denied; 3], "made a TCP, UDP or local socket");
        if abi().unwrap() >= 9 {
            assert_eq!(reached_bus, denied, "reached a local socket by its path");
        }
        assert_eq!(truncated, denied, "truncated a file outside");
        assert_eq!(std::fs::read(&outside).unwrap(), b"private");
        assert_eq!(std::fs::read(out.join("hrir.wav")).unwrap(), b"set");
    }
}
