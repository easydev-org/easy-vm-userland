//! Per-OS syscall glue for the FileOS targets. Everything is `#[cfg(target_os)]`; the rest of
//! the userland is one codebase compiled per target (linux-musl, netbsd, openbsd, freebsd,
//! dragonfly, illumos, solaris, redox, haiku, hurd, darwin/macos).

use std::ffi::CString;
use std::io;
use std::path::Path;

pub const TARGETS: [&str; 11] = [
    "x86_64-unknown-linux-musl",
    "x86_64-unknown-netbsd",
    "x86_64-unknown-openbsd",
    "x86_64-unknown-freebsd",
    "x86_64-unknown-dragonfly",
    "x86_64-unknown-illumos",
    "x86_64-pc-solaris",
    "x86_64-unknown-redox",
    "x86_64-unknown-haiku",
    "x86_64-unknown-hurd-gnu",
    "x86_64-apple-darwin",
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
#[cfg(target_os = "redox")]
pub const OS_NAME: &str = "redox";
#[cfg(target_os = "haiku")]
pub const OS_NAME: &str = "haiku";
#[cfg(target_os = "hurd")]
pub const OS_NAME: &str = "hurd";
#[cfg(target_os = "macos")]
pub const OS_NAME: &str = "darwin";
#[cfg(target_os = "windows")]
pub const OS_NAME: &str = "windows";

pub fn cstr(p: &str) -> io::Result<CString> {
    CString::new(p).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))
}

/// `chroot(2)` + `chdir("/")` (chroot does not change cwd on any OS).
#[cfg(not(unix))]
pub fn chroot(_path: &str) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "chroot not supported on this OS"))
}

#[cfg(unix)]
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

#[cfg(not(unix))]
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "fileos".to_string())
}

#[cfg(unix)]
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).to_string()
}

#[cfg(not(unix))]
pub fn sethostname(name: &str) -> io::Result<()> {
    let _ = std::process::Command::new("wmic.exe")
        .args(["computersystem", "where", "name='%COMPUTERNAME%'", "call", "rename", &format!("name='{}'", name)]).status();
    Ok(())
}

#[cfg(unix)]
pub fn sethostname(name: &str) -> io::Result<()> {
    // `sethostname` is available in libc on Linux/BSD; on illumos/Solaris it is `sethostname`
    // (libc) as well.
    let r = unsafe { crate::sys::sethostname(name.as_ptr() as *const libc::c_char, name.len()) };
    if r != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Reboot/poweroff via the OS's reboot(2)/reboot(1). `mode`: 0=halt, 1=poweroff, 2=reboot.
pub fn do_reboot(mode: u32) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let arg = match mode { 0 => "/s /t 0", 2 => "/r /t 0", _ => "/p" };
        let _ = std::process::Command::new("shutdown.exe").args(["/f", arg]).status();
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
    #[cfg(any(target_os = "linux", target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly", target_os = "illumos", target_os = "solaris", target_os = "haiku", target_os = "hurd", target_os = "macos"))]
    {
        // Sync first; then call reboot(2) through the C library.
        #[cfg(not(target_os = "redox"))]
        unsafe { libc::sync() };
        #[cfg(target_os = "redox")]
        unsafe { crate::sys::sync() };
        #[cfg(target_os = "linux")]
        let how: libc::c_int = match mode { 0 => libc::RB_HALT_SYSTEM, 2 => libc::RB_AUTOBOOT, _ => libc::RB_POWER_OFF };
        #[cfg(any(target_os = "illumos", target_os = "solaris"))]
        let how: libc::c_int = match mode { 0 => 0, 2 => 0x20, _ => 0x0f };
        #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
        let how: libc::c_int = match mode { 0 => 0, 2 => 0x00000004, _ => 0x00000010 };
        #[cfg(target_os = "haiku")]
        let how: libc::c_int = match mode { 0 => 0, 2 => 1, _ => 2 };
        #[cfg(target_os = "hurd")]
        let how: libc::c_int = match mode { 0 => libc::RB_HALT, 2 => libc::RB_AUTOBOOT, _ => 0x4321fedc };
        #[cfg(target_os = "macos")]
        let how: libc::c_int = match mode { 0 => 0x8, 2 => 0x400, _ => 0x1000 };
        let r = unsafe { crate::sys::reboot(how) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(target_os = "redox")]
    {
        // Redox has no reboot(2) syscall; the kernel is shut down/rebooted by writing the
        // /scheme/system syscall interface (shutdown=poweroff/reboot/halt).
        unsafe { crate::sys::sync() };
        let target = match mode { 0 => "halt", 2 => "reboot", _ => "poweroff" };
        if let Ok(c) = cstr("/scheme/system") {
            let _ = c;
        }
        let _ = std::fs::write("/scheme/system/shutdown", target);
        Ok(())
    }
    }
}

/// True if running as uid 0 (Windows: always privileged in WinPE).
#[cfg(unix)]
pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}
#[cfg(not(unix))]
pub fn is_root() -> bool { true }

pub fn sync_all() {
    #[cfg(target_os = "windows")]
    { let _ = std::process::Command::new("cmd.exe").args(["/c", "echo", "."]).status(); }
    #[cfg(all(not(target_os = "redox"), not(target_os = "windows")))]
    unsafe { libc::sync() };
    #[cfg(target_os = "redox")]
    unsafe { crate::sys::sync() };
}

#[cfg(unix)]
pub fn pid() -> i32 {
    unsafe { libc::getpid() }
}
#[cfg(not(unix))]
pub fn pid() -> i32 {
    std::process::id() as i32
}

pub fn fork_exec(argv: &[String]) -> io::Result<i32> {
    // spawn and wait
    use std::process::Command;
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]);
    let mut child = c.spawn()?;
    let st = child.wait()?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        Ok(st.code().unwrap_or(128 + st.signal().unwrap_or(0)))
    }
    #[cfg(not(unix))]
    {
        Ok(st.code().unwrap_or(1))
    }
}

pub fn is_dir(p: &Path) -> bool {
    p.is_dir()
}
