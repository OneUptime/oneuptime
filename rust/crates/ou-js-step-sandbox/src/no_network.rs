//! The global Runner's JavaScript sandbox, off the network (`javascript-sandbox-no-network`,
//! Node's `Native/javascript-sandbox-no-network.c`): runs one JavaScript step's process so that
//! it can open no network socket of any kind.
//!
//! It needs no privilege and has none: the Runner's image installs it root's, mode 0755, never
//! setuid (`rust/Dockerfile.runner`). The Runner runs it in front of each step's process -
//! through the launcher, as the step's own user, or by itself where the container does not let
//! the launcher switch users - and it turns the system calls below into errors with a seccomp
//! filter before it runs the step. The step's HTTP goes through the Runner instead, which sends
//! it to public addresses only. So code that got out of the step's interpreter reaches nothing by
//! itself: not the app, a database or a cache on the cluster's or Compose's network, not the
//! Kubernetes API, not a cloud metadata endpoint, not the internet.
//!
//! - `socket(2)` and `socketpair(2)`, for every family: no TCP, UDP, raw, netlink or Unix socket.
//!   The only files the step's process holds are its standard streams, pipes to the Runner.
//! - io_uring, which opens sockets without `socket(2)`, is told the kernel does not have it.
//! - `ptrace(2)`, `process_vm_readv(2)`, `process_vm_writev(2)` and `pidfd_getfd(2)`, which reach
//!   into another process of the same user - the Runner's own, where the step runs as the
//!   Runner's user - and could use its connections.
//! - any system call of another table (x32, i386 or 32-bit Arm), whose numbers a filter on this
//!   one's would not catch: the process is killed.
//!
//! A seccomp filter holds for the program it runs and every program that one starts, and nothing
//! lifts it: the kernel keeps it for the process's life, and the `no_new_privs` it needs, set
//! here, stays set across every exec.
//!
//! ```text
//! javascript-sandbox-no-network check
//! ```
//! Exits 0 when a process here can be kept off the network this way, 72 when the kernel or the
//! container does not let it (no seccomp filters).
//!
//! ```text
//! javascript-sandbox-no-network <program> [arguments...]
//! ```
//! Runs `<program>` (by its full path) under the filter, with this process's environment and open
//! files. Exits 72 without running it when the filter cannot be set.
//!
//! Exit codes ([`crate::exit`]): 64 usage, 70 an internal failure, 72 no filter.

#[cfg(target_os = "linux")]
use seccompiler::sock_filter;
use std::ffi::OsString;

/// `struct seccomp_data`'s system call number, at its start.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
const SECCOMP_DATA_NR_OFFSET: u32 = 0;

/// `struct seccomp_data`'s architecture, after the number.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
const SECCOMP_DATA_ARCH_OFFSET: u32 = 4;

/// This build's system call table, as the kernel names it (`AUDIT_ARCH_*`: the ELF machine, a
/// 64-bit and a little-endian bit).
#[cfg(target_arch = "x86_64")]
pub const AUDIT_ARCH: Option<u32> = Some(62 | 0x8000_0000 | 0x4000_0000);
/// This build's system call table, as the kernel names it (`AUDIT_ARCH_AARCH64`).
#[cfg(target_arch = "aarch64")]
pub const AUDIT_ARCH: Option<u32> = Some(183 | 0x8000_0000 | 0x4000_0000);
/// Any other architecture's calls the filter does not know: it is not set there, and the Runner
/// says its steps share its network.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub const AUDIT_ARCH: Option<u32> = None;

/// x32's calls are x86_64's, with this bit set in their number.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

/// The system calls the filter refuses, each with the error it answers.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const REFUSED: [(libc::c_long, libc::c_int); 9] = [
    // No socket of any family.
    (libc::SYS_socket, libc::EACCES),
    (libc::SYS_socketpair, libc::EACCES),
    // No io_uring, which opens sockets without socket(2).
    (libc::SYS_io_uring_setup, libc::ENOSYS),
    (libc::SYS_io_uring_enter, libc::ENOSYS),
    (libc::SYS_io_uring_register, libc::ENOSYS),
    // Nothing of another process's: its memory, or its open connections.
    (libc::SYS_ptrace, libc::EPERM),
    (libc::SYS_process_vm_readv, libc::EPERM),
    (libc::SYS_process_vm_writev, libc::EPERM),
    (libc::SYS_pidfd_getfd, libc::EPERM),
];

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn statement(code: u32, k: u32) -> sock_filter {
    jump(code, k, 0, 0)
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn jump(code: u32, k: u32, jt: u8, jf: u8) -> sock_filter {
    sock_filter {
        code: u16::try_from(code).unwrap_or(u16::MAX),
        jt,
        jf,
        k,
    }
}

/// The filter (`NO_NETWORK_FILTER`): another architecture's table killed, x32's calls killed,
/// each of [`REFUSED`] answered with its error, everything else allowed. None where this build's
/// architecture is not one it knows.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn no_network_filter() -> Option<Vec<sock_filter>> {
    use libc::{
        BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, SECCOMP_RET_ALLOW,
        SECCOMP_RET_DATA, SECCOMP_RET_ERRNO, SECCOMP_RET_KILL_PROCESS,
    };
    let arch = AUDIT_ARCH?;
    let mut program = vec![
        // Another architecture's table: killed.
        statement(BPF_LD | BPF_W | BPF_ABS, SECCOMP_DATA_ARCH_OFFSET),
        jump(BPF_JMP | BPF_JEQ | BPF_K, arch, 1, 0),
        statement(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
        statement(BPF_LD | BPF_W | BPF_ABS, SECCOMP_DATA_NR_OFFSET),
    ];
    #[cfg(target_arch = "x86_64")]
    program.extend([
        jump(BPF_JMP | libc::BPF_JGE | BPF_K, X32_SYSCALL_BIT, 0, 1),
        statement(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
    ]);
    for (number, error) in REFUSED {
        let number = u32::try_from(number).ok()?;
        let error = u32::try_from(error).ok()?;
        program.extend([
            jump(BPF_JMP | BPF_JEQ | BPF_K, number, 0, 1),
            statement(
                BPF_RET | BPF_K,
                SECCOMP_RET_ERRNO | (error & SECCOMP_RET_DATA),
            ),
        ]);
    }
    program.push(statement(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    Some(program)
}

/// No filter where this build's architecture is not one it knows. Off Linux there is none to
/// set at all, and [`main`] refuses to run anything.
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub fn no_network_filter() -> Option<Vec<sock_filter>> {
    None
}

/// Sets the filter on this process and everything it runs from now on (`keep_off_network`).
/// `no_new_privs` first: without it, a process with no privilege may set no filter. The filter
/// holds for this process's calling thread and every thread and process it starts after: the
/// programs here call it before they start any.
#[cfg(target_os = "linux")]
pub fn keep_off_network() -> bool {
    no_network_filter().is_some_and(|program| seccompiler::apply_filter(&program).is_ok())
}

/// Runs the filter with `args` (its own name first). Returns only when it ran nothing: its exit
/// code.
pub fn main(args: Vec<OsString>) -> u8 {
    #[cfg(target_os = "linux")]
    {
        linux::main(args)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        crate::exit::NO_FILTER
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::keep_off_network;
    use crate::exit;
    use rustix::io::Errno;
    use rustix::net::{socket_with, AddressFamily, SocketFlags, SocketType};
    use std::ffi::OsString;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::Command;

    pub(super) trait NoNetworkOps {
        fn apply_filter(&self) -> bool;
        fn socket_refused(&self, family: AddressFamily) -> bool;
        fn exec_program(&self, program: &OsString, args: &[OsString]) -> u8;
    }

    struct RealNoNetworkOps;

    impl NoNetworkOps for RealNoNetworkOps {
        fn apply_filter(&self) -> bool {
            keep_off_network()
        }

        fn socket_refused(&self, family: AddressFamily) -> bool {
            matches!(
                socket_with(family, SocketType::STREAM, SocketFlags::CLOEXEC, None),
                Err(Errno::ACCESS)
            )
        }

        fn exec_program(&self, program: &OsString, args: &[OsString]) -> u8 {
            let _not_run = Command::new(program).args(args).exec();
            exit::INTERNAL
        }
    }

    pub(super) fn main(args: Vec<OsString>) -> u8 {
        main_with(args, &RealNoNetworkOps)
    }

    pub(super) fn main_with(args: Vec<OsString>, ops: &dyn NoNetworkOps) -> u8 {
        let Some(first) = args.get(1) else {
            return exit::USAGE;
        };
        if args.len() == 2 && first.to_str() == Some("check") {
            return check_with(ops);
        }
        // A program by its full path only, never looked up on PATH.
        if !Path::new(first).is_absolute() {
            return exit::USAGE;
        }
        if !ops.apply_filter() {
            return exit::NO_FILTER;
        }
        ops.exec_program(first, &args[2..])
    }

    /// Whether a socket is refused once the filter is set: an IPv4, an IPv6 and a Unix one. The
    /// check's own process is the one kept off the network, and it ends.
    fn check_with(ops: &dyn NoNetworkOps) -> u8 {
        if !ops.apply_filter() {
            return exit::NO_FILTER;
        }
        if ops.socket_refused(AddressFamily::INET)
            && ops.socket_refused(AddressFamily::INET6)
            && ops.socket_refused(AddressFamily::UNIX)
        {
            0
        } else {
            exit::NO_FILTER
        }
    }
}

#[cfg(all(
    test,
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod tests {
    use super::*;
    use crate::exit;
    use rustix::net::AddressFamily;
    use std::process::Command;

    /// The filter is Node's, instruction for instruction: the architecture checked first, x32's
    /// calls killed (on x86_64), each refused call answered with its error, and the rest allowed.
    #[test]
    fn the_filter_refuses_every_socket_and_kills_another_tables_calls() {
        let program = no_network_filter().unwrap_or_default();
        assert!(program.len() > 6, "no filter on a known architecture");
        let code = |value: u32| u16::try_from(value).unwrap_or(u16::MAX);
        let load = code(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS);
        let equals = code(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K);
        let ret = code(libc::BPF_RET | libc::BPF_K);

        assert_eq!((program[0].code, program[0].k), (load, 4));
        assert_eq!(
            (program[1].code, program[1].k, program[1].jt, program[1].jf),
            (equals, AUDIT_ARCH.unwrap_or_default(), 1, 0)
        );
        assert_eq!(
            (program[2].code, program[2].k),
            (ret, libc::SECCOMP_RET_KILL_PROCESS)
        );
        assert_eq!((program[3].code, program[3].k), (load, 0));
        let mut next = 4;
        if cfg!(target_arch = "x86_64") {
            assert_eq!(
                (program[4].code, program[4].k, program[4].jt, program[4].jf),
                (
                    code(libc::BPF_JMP | libc::BPF_JGE | BPF_K_U32),
                    0x4000_0000,
                    0,
                    1
                )
            );
            assert_eq!(program[5].k, libc::SECCOMP_RET_KILL_PROCESS);
            next = 6;
        }
        let mut refused = Vec::new();
        for pair in program[next..program.len() - 1].chunks(2) {
            assert_eq!((pair[0].code, pair[0].jt, pair[0].jf), (equals, 0, 1));
            assert_eq!(pair[1].code, ret);
            assert_eq!(pair[1].k & !libc::SECCOMP_RET_DATA, libc::SECCOMP_RET_ERRNO);
            refused.push((pair[0].k, pair[1].k & libc::SECCOMP_RET_DATA));
        }
        let wanted: Vec<(u32, u32)> = REFUSED
            .iter()
            .map(|(number, error)| {
                (
                    u32::try_from(*number).unwrap_or_default(),
                    u32::try_from(*error).unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(refused, wanted);
        let socket = u32::try_from(libc::SYS_socket).unwrap_or_default();
        let eacces = u32::try_from(libc::EACCES).unwrap_or_default();
        assert!(refused.contains(&(socket, eacces)));
        assert_eq!(
            program.last().map(|last| (last.code, last.k)),
            Some((ret, libc::SECCOMP_RET_ALLOW))
        );
    }

    const BPF_K_U32: u32 = libc::BPF_K;

    #[test]
    fn no_network_main_usage_and_filter_failure_paths() {
        struct FakeOps {
            filter_ok: bool,
            refuse_inet: bool,
            refuse_inet6: bool,
            refuse_unix: bool,
        }

        impl linux::NoNetworkOps for FakeOps {
            fn apply_filter(&self) -> bool {
                self.filter_ok
            }

            fn socket_refused(&self, family: AddressFamily) -> bool {
                if family == AddressFamily::INET {
                    self.refuse_inet
                } else if family == AddressFamily::INET6 {
                    self.refuse_inet6
                } else {
                    self.refuse_unix
                }
            }

            fn exec_program(&self, _program: &OsString, _args: &[OsString]) -> u8 {
                0
            }
        }

        let all_ok = FakeOps {
            filter_ok: true,
            refuse_inet: true,
            refuse_inet6: true,
            refuse_unix: true,
        };
        assert_eq!(main(vec![OsString::from("prog")]), exit::USAGE);
        assert_eq!(
            main(vec![OsString::from("prog"), OsString::from("relative")]),
            exit::USAGE
        );
        assert_eq!(
            main(vec![
                OsString::from("prog"),
                OsString::from("check"),
                OsString::from("extra"),
            ]),
            exit::USAGE
        );
        assert_eq!(
            linux::main_with(
                vec![OsString::from("prog"), OsString::from("check")],
                &FakeOps {
                    filter_ok: false,
                    ..all_ok
                }
            ),
            exit::NO_FILTER
        );
        assert_eq!(
            linux::main_with(
                vec![OsString::from("prog"), OsString::from("check")],
                &FakeOps {
                    refuse_unix: false,
                    ..all_ok
                }
            ),
            exit::NO_FILTER
        );
        assert_eq!(
            linux::main_with(
                vec![OsString::from("prog"), OsString::from("/bin/true")],
                &FakeOps {
                    filter_ok: false,
                    ..all_ok
                }
            ),
            exit::NO_FILTER
        );
        assert_eq!(
            linux::main_with(
                vec![OsString::from("prog"), OsString::from("/bin/true")],
                &all_ok
            ),
            0
        );
    }

    #[test]
    fn no_network_live_seccomp_check_exec_and_missing_binary(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const CHILD_MODE: &str = "OU_JS_SANDBOX_NO_NET_MODE";

        if let Ok(mode) = std::env::var(CHILD_MODE) {
            let code = match mode.as_str() {
                "check" => main(vec![OsString::from("no-net"), OsString::from("check")]),
                "exec_true" => main(vec![OsString::from("no-net"), OsString::from("/bin/true")]),
                "exec_missing" => main(vec![
                    OsString::from("no-net"),
                    OsString::from("/nonexistent-oneuptime-sandbox-binary"),
                ]),
                _ => exit::USAGE,
            };
            std::process::exit(i32::from(code));
        }

        let exe = std::env::current_exe()?;
        for (mode, expected) in [
            ("check", 0),
            ("exec_true", 0),
            ("exec_missing", i32::from(exit::INTERNAL)),
        ] {
            let status = Command::new(&exe)
                .args([
                    "--exact",
                    "no_network::tests::no_network_live_seccomp_check_exec_and_missing_binary",
                    "--test-threads=1",
                ])
                .env(CHILD_MODE, mode)
                .status()?;
            assert_eq!(
                status.code(),
                Some(expected),
                "mode={mode} exited with {status}"
            );
        }
        Ok(())
    }
}
