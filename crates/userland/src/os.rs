//! Per-OS syscall glue for the 7 FileOS targets. Everything is `#[cfg(target_os)]`; the rest of
//! the userland is one codebase compiled per target (linux-musl, netbsd, openbsd, freebsd,
//! dragonfly, illumos, solaris).

use std::ffi::CString;
use std::io;
use std::path::Path;

pub const TARGETS: [&str; 7] = [
    "x86_64-unknown-linux-musl",
    "x86_64-unknown-netbsd",
    "x86_64-unknown-openbsd",
    "x86_64-unknown-freebsd",
    "x86_64-unknown-dragonfly",
    "x86_64-unknown-illumos",
    "x86_64-pc-solaris",
];

#[cfg(all(target_os = "linux", target_env = "musl"))]
pub const OS_NAME: &str = "linux";
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub const OS_NAME: &str = "linux-gnu";
#[cfg(target_os = "netbsd")]
pub const OS_NAME: &str = "netbsd";
#[cfg(target_os = "openbsd")]
pub const OS_NAME: &str = "openbsd";
#[cfg(target_os = "freebsd")]
pub const OS_NAME: &str = "freebsd";
#[cfg(target_os = "dragonfly")]
pub const OS_NAME: &str = "dragonfly";
#[cfg(target_os = "illumos")]
pub const OS_NAME: &str = "illumos";
#[cfg(target_os = "solaris")]
pub const OS_NAME: &str = "solaris";

pub fn cstr(p: &str) -> io::Result<CString> {
    CString::new(p).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))
}

/// `chroot(2)` + `chdir("/")` (chroot does not change cwd on any OS).
pub fn chroot(path: &str) -> io::Result<()> {
    let c = cstr(path)?;
    let r = unsafe { libc::chroot(c.as_ptr()) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    let root = cstr("/")?;
    if unsafe { libc::chdir(root.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).to_string()
}

pub fn sethostname(name: &str) -> io::Result<()> {
    // `sethostname` is available in libc on Linux/BSD; on illumos/Solaris it is `sethostname`
    // (libc) as well.
    #[cfg(target_os = "linux")]
    let r = unsafe { libc::sethostname(name.as_ptr() as *const libc::c_char, name.len()) };
    #[cfg(not(target_os = "linux"))]
    let r = unsafe { libc::sethostname(name.as_ptr() as *const libc::c_char, name.len() as libc::c_int) };
    if r != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Reboot/poweroff via the OS's reboot(2)/reboot(1). `mode`: 0=halt, 1=poweroff, 2=reboot.
pub fn do_reboot(mode: u32) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly", target_os = "illumos", target_os = "solaris"))]
    {
        // Sync first; then call reboot(2) through the C library.
        unsafe { libc::sync() };
        #[cfg(target_os = "linux")]
        let how: libc::c_int = match mode { 0 => libc::RB_HALT_SYSTEM, 2 => libc::RB_AUTOBOOT, _ => libc::RB_POWER_OFF };
        #[cfg(any(target_os = "illumos", target_os = "solaris"))]
        let how: libc::c_int = match mode { 0 => 0, 2 => 0x20, _ => 0x0f };
        #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
        let how: libc::c_int = match mode { 0 => 0, 2 => 0x00000004, _ => 0x00000010 };
        let r = unsafe { libc::reboot(how) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// True if running as uid 0.
pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn sync_all() {
    unsafe { libc::sync() };
}

pub fn pid() -> i32 {
    unsafe { libc::getpid() }
}

pub fn fork_exec(argv: &[String]) -> io::Result<i32> {
    // spawn and wait
    use std::process::Command;
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]);
    let mut child = c.spawn()?;
    let st = child.wait()?;
    use std::os::unix::process::ExitStatusExt;
    Ok(st.code().unwrap_or(128 + st.signal().unwrap_or(0)))
}

pub fn is_dir(p: &Path) -> bool {
    p.is_dir()
}
