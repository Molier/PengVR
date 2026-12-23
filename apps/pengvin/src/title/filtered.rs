//! Startup seam for the XR launcher. Its seccomp policy rejects even the
//! netlink socket used by getifaddrs. SteamVR requires abstract Unix IPC.
//! Require the launcher's denials and independently enforce Unix-only socket
//! creation before either worker starts. No environment-only opt-out.

use std::io;

use pengvin_linux::net::NetworkIsolation;

pub(crate) fn isolate(openxr: bool) -> anyhow::Result<NetworkIsolation> {
    if openxr && launcher_filter() {
        restrict_sockets()?;
        tracing::info!("vr.openxr: Unix-only socket filter active");
        return Ok(NetworkIsolation::AlreadyIsolated);
    }
    pengvin_linux::net::isolate_loopback_only().map_err(anyhow::Error::msg)
}

fn launcher_filter() -> bool {
    // SAFETY: scalar queries. No socket is bound or connected. Invalid ring
    // arguments cannot create a ring and must be denied before validation.
    unsafe {
        if libc::prctl(libc::PR_GET_SECCOMP) != libc::SECCOMP_MODE_FILTER as i32
            || libc::syscall(libc::SYS_io_uring_setup, 0, std::ptr::null::<u8>()) != -1
            || io::Error::last_os_error().raw_os_error() != Some(libc::EACCES)
        {
            return false;
        }
        for domain in [libc::AF_INET, libc::AF_INET6, libc::AF_NETLINK] {
            for kind in [libc::SOCK_DGRAM, libc::SOCK_STREAM] {
                let fd = libc::socket(domain, kind | libc::SOCK_CLOEXEC, 0);
                if fd >= 0 {
                    libc::close(fd);
                    return false;
                }
                if io::Error::last_os_error().raw_os_error() != Some(libc::EACCES) {
                    return false;
                }
            }
        }
    }
    true
}

fn restrict_sockets() -> io::Result<()> {
    use libc::*;
    let ins = |code: u32, jt, jf, k| sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    let load = |offset| ins(BPF_LD | BPF_W | BPF_ABS, 0, 0, offset);
    let eq = |k, yes, no| ins(BPF_JMP | BPF_JEQ | BPF_K, yes, no, k);
    let ret = |action| ins(BPF_RET | BPF_K, 0, 0, action);
    let deny = ret(SECCOMP_RET_ERRNO | EACCES as u32);
    let mut rules = [
        load(4),              // seccomp_data.arch
        eq(0xc000003e, 1, 0), // AUDIT_ARCH_X86_64
        deny,
        load(0),                                          // syscall number
        ins(BPF_JMP | BPF_JGE | BPF_K, 0, 1, 0x40000000), // x32
        deny,
        eq(SYS_io_uring_setup as u32, 0, 1),
        deny,
        eq(SYS_socket as u32, 1, 0),
        eq(SYS_socketpair as u32, 0, 3),
        load(16), // low word of args[0]
        eq(AF_UNIX as u32, 1, 0),
        deny,
        ret(SECCOMP_RET_ALLOW),
    ];
    let filter = sock_fprog {
        len: rules.len() as u16,
        filter: rules.as_mut_ptr(),
    };
    // SAFETY: kernel copies the live filter. TSYNC also covers any existing threads.
    unsafe {
        if prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || syscall(
                SYS_seccomp,
                SECCOMP_SET_MODE_FILTER,
                SECCOMP_FILTER_FLAG_TSYNC,
                &filter,
            ) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn unix_only_in_disposable_child() {
        const CHILD: &str = "PENGVIN_TEST_UNIX_FILTER";
        if std::env::var_os(CHILD).is_some() {
            super::restrict_sockets().unwrap();
            assert!(super::launcher_filter());
            std::os::unix::net::UnixStream::pair().unwrap();
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "title::filtered::tests::unix_only_in_disposable_child",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }
}
