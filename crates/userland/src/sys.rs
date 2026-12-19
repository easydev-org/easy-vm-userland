//! Per-OS raw libc externs missing from the `libc` crate on some targets (BSD mount, illumos reboot, etc.)
#![allow(dead_code)]

#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
pub unsafe fn mount(src: &str, tgt: &str, fstype: &str) -> i32 {
    // BSD mount(2): mount(type, dir, flags, data) OR nmount with iovec; use mount(2) symbol.
    // type is ignored; fstype as "type" (some BSDs expect "ffs"/"msdos").
    extern "C" {
        fn mount(_type: *const libc::c_char, dir: *const libc::c_char, flags: libc::c_int, data: *const libc::c_void) -> libc::c_int;
    }
    let _ = fstype;
    let c_t = std::ffi::CString::new(src).unwrap_or_default();
    let c_d = std::ffi::CString::new(tgt).unwrap_or_default();
    mount(c_t.as_ptr(), c_d.as_ptr(), 0, std::ptr::null())
}

#[cfg(any(target_os = "linux", target_os = "illumos", target_os = "solaris"))]
pub unsafe fn mount(src: &str, tgt: &str, fstype: &str) -> i32 {
    let c_s = std::ffi::CString::new(src).unwrap_or_default();
    let c_t = std::ffi::CString::new(tgt).unwrap_or_default();
    let c_f = std::ffi::CString::new(fstype).unwrap_or_default();
    #[cfg(target_os = "linux")]
    { libc::mount(c_s.as_ptr(), c_t.as_ptr(), c_f.as_ptr(), 0, std::ptr::null()) }
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        // illumos/Solaris: mount(2) syscall (SYS_mount = 21 on amd64)
        extern "C" { fn syscall(num: libc::c_long, ...) -> libc::c_long; }
        syscall(21, c_s.as_ptr(), c_t.as_ptr(), 0i32, std::ptr::null::<libc::c_void>()) as i32
    }
}

#[cfg(target_os = "linux")]
pub unsafe fn reboot(how: libc::c_int) -> i32 { libc::reboot(how) }
#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
pub unsafe fn reboot(how: libc::c_int) -> i32 {
    extern "C" { fn reboot(how: libc::c_int) -> libc::c_int; }
    reboot(how)
}
#[cfg(any(target_os = "illumos", target_os = "solaris"))]
pub unsafe fn reboot(how: libc::c_int) -> i32 {
    // Solaris: reboot(2) via syscall SYS_reboot (54 on amd64) with (how, arg)
    extern "C" { fn syscall(num: libc::c_long, ...) -> libc::c_long; }
    syscall(54, how as libc::c_long, 0 as libc::c_long) as i32
}

#[cfg(target_os = "linux")]
pub unsafe fn sethostname(name: *const libc::c_char, len: usize) -> i32 { libc::sethostname(name, len) }
#[cfg(not(target_os = "linux"))]
pub unsafe fn sethostname(name: *const libc::c_char, len: usize) -> i32 {
    extern "C" { fn sethostname(name: *const libc::c_char, len: libc::c_int) -> libc::c_int; }
    sethostname(name, len as libc::c_int)
}

pub fn makedev(major: u32, minor: u32) -> u64 {
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    { ((major as u64) << 18) | ((minor as u64) & 0x3ffff) }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
    { ((major as u64) << 8) | ((minor as u64) & 0xff) | ((minor as u64 & !0xff) << 12) }
    #[cfg(target_os = "linux")]
    {
        let mut m = major as u64;
        m |= (minor as u64 & 0xff) << 8;
        m |= (minor as u64 & !0xff) << 12;
        m |= (major as u64 & !0xfff) << 32;
        m
    }
}
