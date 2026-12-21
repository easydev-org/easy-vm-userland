//! Per-OS raw libc externs missing from the `libc` crate on some targets (BSD mount, illumos reboot, etc.)
#![allow(dead_code)]

#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
pub unsafe fn mount(src: &str, tgt: &str, fstype: &str) -> i32 {
    // FreeBSD's mount(2) was removed; only nmount(2) exists there. The other BSDs still export
    // mount(fstype, dir, flags, data).
    let c_s = std::ffi::CString::new(src).unwrap_or_default();
    let c_t = std::ffi::CString::new(tgt).unwrap_or_default();
    let c_f = std::ffi::CString::new(fstype).unwrap_or_default();
    #[cfg(target_os = "freebsd")]
    {
        // nmount(iov, niov, flags): pairs of name/value strings, NUL-terminated. tmpfs wants
        // fstype, from, target, mode; devfs/procfs accept fstype, from, target.
        let k_fstype = b"fstype\0";
        let k_from = b"from\0";
        let k_target = b"fspath\0";
        let k_mode = b"mode\0";
        let v_mode = b"1777\0";
        let mut iov: [libc::iovec; 8] = std::mem::zeroed();
        let mut n = 0usize;
        let mut push = |iov: &mut [libc::iovec; 8], n: &mut usize, k: &[u8], v: &[u8]| {
            iov[*n] = libc::iovec { iov_base: k.as_ptr() as *mut libc::c_void, iov_len: k.len() };
            *n += 1;
            iov[*n] = libc::iovec { iov_base: v.as_ptr() as *mut libc::c_void, iov_len: v.len() };
            *n += 1;
        };
        push(&mut iov, &mut n, k_fstype, c_f.as_bytes_with_nul());
        push(&mut iov, &mut n, k_from, c_s.as_bytes_with_nul());
        push(&mut iov, &mut n, k_target, c_t.as_bytes_with_nul());
        if fstype == "tmpfs" {
            push(&mut iov, &mut n, k_mode, v_mode);
        }
        extern "C" { fn nmount(iov: *mut libc::iovec, niov: libc::c_uint, flags: libc::c_int) -> libc::c_int; }
        nmount(iov.as_mut_ptr(), n as libc::c_uint, 0)
    }
    #[cfg(target_os = "netbsd")]
    {
        // NetBSD's mount(2) is __mount50(type, dir, flags, data, data_len) — 5 arguments. The
        // data argument is only for ffs/mfs options; tmpfs takes none (NULL, 0).
        extern "C" {
            #[link_name = "__mount50"]
            fn mount50(_type: *const libc::c_char, dir: *const libc::c_char, flags: libc::c_int,
                       data: *const libc::c_void, data_len: libc::size_t) -> libc::c_int;
        }
        let _ = c_s;
        if fstype == "tmpfs" {
            // NetBSD's tmpfs __mount50() must be given a struct tmpfs_args with version=1;
            // NULL/empty data returns EINVAL. 40 bytes covers version..root_mode.
            #[repr(C)] struct TmpfsArgs {
                version: libc::c_int, nodes_max: libc::c_int, size_max: u64,
                root_uid: u32, root_gid: u32, root_mode: u32, pad: u32,
            }
            let mut a = TmpfsArgs { version: 1, nodes_max: 0, size_max: 0,
                                    root_uid: 0, root_gid: 0, root_mode: 0o1777, pad: 0 };
            return mount50(c_f.as_ptr(), c_t.as_ptr(), 0,
                           &mut a as *mut TmpfsArgs as *mut libc::c_void, 40);
        }
        mount50(c_f.as_ptr(), c_t.as_ptr(), 0, std::ptr::null(), 0)
    }
    #[cfg(target_os = "openbsd")]
    {
        // OpenBSD has no tmpfs: use mfs, whose data argument is the path to the swap-backed
        // device. Mounting mfs with NULL data returns EFAULT (Bad address).
        extern "C" {
            fn mount(_type: *const libc::c_char, dir: *const libc::c_char, flags: libc::c_int, data: *const libc::c_void) -> libc::c_int;
        }
        if fstype == "mfs" {
            // OpenBSD mfs data is struct mfs_args { char *fspec; struct export_args export_info;
            // caddr_t base; u_long size; }. fspec names the swap device ("swap" or /dev/sd0b);
            // base=NULL lets the kernel allocate the memory.
            #[repr(C)]
            struct Xucred { version: u32, uid: u32, ngroups: u32, gids: [u32; 16] }
            #[repr(C)]
            struct ExportArgs { ex_flags: i32, ex_root: u32, ex_anon: Xucred,
                                ex_addr: *const libc::c_void, ex_addrlen: i32,
                                ex_mask: *const libc::c_void, ex_masklen: i32 }
            #[repr(C)]
            struct MfsArgs { fspec: *const libc::c_char, export_info: ExportArgs,
                             base: *mut libc::c_void, size: libc::c_ulong }
            let fspec = b"swap\0";
            // mfs_mount uses args->base/args->size as the userspace backing store: the kernel
            // copyin/copyout's the FFS filesystem image there (like native mount_mfs's mmap).
            // The buffer must already contain a valid newfs-formatted FFS2 image; a zero-filled
            // or NULL base fails with EINVAL/EFAULT. FileOS ships a 16 MiB empty FFS2 template
            // as a zero-run compressed chunk file (mfs.chunks) in the read-only root.
            let size: usize = 16 * 1024 * 1024;
            let base = libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE,
                                  libc::MAP_ANON | libc::MAP_PRIVATE, -1, 0);
            if base == libc::MAP_FAILED { return -1; }
            let mut loaded = false;
            for cand in ["/usr/share/fileos/mfs.chunks", "/etc/fileos/mfs.chunks"] {
                if let Ok(data) = std::fs::read(cand) {
                    if data.len() >= 4 {
                        let n = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
                        let mut off = 4usize;
                        let mut dst = 0usize;
                        let mut ok = true;
                        for _ in 0..n {
                            if off + 8 > data.len() { ok = false; break; }
                            let skip = u32::from_le_bytes([data[off], data[off+1], data[off+2], data[off+3]]) as usize;
                            let len = u32::from_le_bytes([data[off+4], data[off+5], data[off+6], data[off+7]]) as usize;
                            off += 8;
                            dst += skip;
                            if dst + len > size || off + len > data.len() { ok = false; break; }
                            std::ptr::copy_nonoverlapping(data[off..].as_ptr(), (base as *mut u8).add(dst), len);
                            dst += len; off += len;
                        }
                        if ok { loaded = true; break; }
                    }
                }
            }
            if !loaded { libc::munmap(base, size); return -1; }
            let mut args = MfsArgs { fspec: fspec.as_ptr() as *const libc::c_char,
                                     export_info: ExportArgs {
                                         ex_flags: 0, ex_root: 0,
                                         ex_anon: Xucred { version: 0, uid: 0, ngroups: 0, gids: [0; 16] },
                                         ex_addr: std::ptr::null(), ex_addrlen: 0,
                                         ex_mask: std::ptr::null(), ex_masklen: 0 },
                                     base,
                                     size: size as libc::c_ulong };
            let r = mount(c_f.as_ptr(), c_t.as_ptr(), 0, &mut args as *mut MfsArgs as *const libc::c_void);
            if r != 0 { libc::munmap(base, size); }
            return r;
        }
        mount(c_f.as_ptr(), c_t.as_ptr(), 0, c_s.as_ptr() as *const libc::c_void)
    }
    #[cfg(not(any(target_os = "freebsd", target_os = "netbsd", target_os = "openbsd")))]
    {
        extern "C" {
            fn mount(_type: *const libc::c_char, dir: *const libc::c_char, flags: libc::c_int, data: *const libc::c_void) -> libc::c_int;
        }
        let data: *const libc::c_void = if fstype == "tmpfs" || fstype == "mfs" { std::ptr::null() }
                                        else { c_s.as_ptr() as *const libc::c_void };
        mount(c_f.as_ptr(), c_t.as_ptr(), 0, data)
    }
}

/// Redox/Haiku/Hurd have no POSIX mount(2) usable from a scratch root:
///  - Redox: filesystems are user-space schemes; the boot RedoxFS root is writable as-is.
///  - Haiku: the root is BFS/devfs already mounted by the kernel; no tmpfs mount syscall.
///  - Hurd: the root is a user-space ext2fs translator; translators are started by the Hurd
///    startup, not via mount(2). Return ENOSYS so callers fall through.
#[cfg(any(target_os = "redox", target_os = "haiku", target_os = "hurd", target_os = "macos", target_os = "windows"))]
pub unsafe fn mount(_src: &str, _tgt: &str, _fstype: &str) -> i32 {
    -1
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
        // illumos/Solaris mount(2): mount(spec, dir, mflag, fstype, dataptr, datalen [, optptr,
        // optlen]). The SYSENT_AP wrapper passes the 6 register args directly (the C mount()
        // libc stub does `syscall` with eax=21 and rdi/rsi/rdx/r10/r8/r9). MS_FSS|MS_DATA tells
        // domount() that arg 4 is the fstype string; tmpfs takes no binary data.
        extern "C" { fn syscall(num: libc::c_long, ...) -> libc::c_long; }
        const MS_FSS: libc::c_long = 0x2;
        const MS_DATA: libc::c_long = 0x4;
        syscall(21, c_s.as_ptr(), c_t.as_ptr(), MS_FSS | MS_DATA, c_f.as_ptr(),
                std::ptr::null::<libc::c_void>(), 0 as libc::c_long) as i32
    }
}


/// illumos/Solaris: load a kernel module by path (modctl(MODLOAD, 0, path, &id)).
/// Needed because the kernel's own autoload for filesystem modules (ctfs/procfs) calls modload()
/// with the module search path, which only works when /kernel is reachable via the kernel's
/// module path; calling modload with the full path explicitly is robust on an ISO root.
#[cfg(any(target_os = "illumos", target_os = "solaris"))]
pub unsafe fn modload_path(path: &str) -> i32 {
    extern "C" { fn syscall(num: libc::c_long, ...) -> libc::c_long; }
    const SYS_MODCTL: libc::c_long = 152;
    const MODLOAD: libc::c_long = 0;
    let c = std::ffi::CString::new(path).unwrap_or_default();
    let mut id: libc::c_int = -1;
    syscall(SYS_MODCTL, MODLOAD, 0 as libc::c_long, c.as_ptr() as libc::c_long,
            &mut id as *mut libc::c_int as libc::c_long) as i32
}

/// illumos/Solaris: populate the in-kernel socket table (normally done by /sbin/soconfig -d
/// /etc/sock2path.d from inittab). Without it socket(AF_INET, ...) returns EAFNOSUPPORT.
/// illumos/Solaris: mount a tmpfs with MS_OVERLAY on top of an existing mount (e.g. /dev which
/// devfs already mounted, but empty because devfsadm never ran).
#[cfg(any(target_os = "illumos", target_os = "solaris"))]
pub unsafe fn mount_tmpfs_overlay(tgt: &str) -> i32 {
    extern "C" { fn syscall(num: libc::c_long, ...) -> libc::c_long; }
    let c_s = std::ffi::CString::new("swap").unwrap_or_default();
    let c_t = std::ffi::CString::new(tgt).unwrap_or_default();
    let c_f = std::ffi::CString::new("tmpfs").unwrap_or_default();
    const MS_FSS: libc::c_long = 0x2;
    const MS_DATA: libc::c_long = 0x4;
    const MS_OVERLAY: libc::c_long = 0x80;
    syscall(21, c_s.as_ptr(), c_t.as_ptr(), MS_FSS | MS_DATA | MS_OVERLAY, c_f.as_ptr(),
            std::ptr::null::<libc::c_void>(), 0 as libc::c_long) as i32
}

#[cfg(any(target_os = "illumos", target_os = "solaris"))]
pub unsafe fn sockconfig_add_inet() {
    extern "C" { fn syscall(num: libc::c_long, ...) -> libc::c_long; }
    const SYS_SOCKCONFIG: libc::c_long = 247;
    const ADD: libc::c_long = 0; // SOCKCONFIG_ADD_SOCK
    // (family, type, protocol, module-or-devpath): from /etc/sock2path.d/system%2Fkernel
    let entries: &[(i32, i32, i32, &str)] = &[
        (2, 2, 0, "tcp"), (2, 2, 6, "tcp"),
        (26, 2, 0, "tcp"), (26, 2, 6, "tcp"),
        (2, 1, 0, "udp"), (2, 1, 17, "udp"),
        (26, 1, 0, "udp"), (26, 1, 17, "udp"),
        (2, 4, 0, "icmp"), (26, 4, 0, "icmp"),
        (1, 2, 0, "/dev/ticotsord"), (1, 6, 0, "/dev/ticotsord"), (1, 1, 0, "/dev/ticlts"),
        // PF_ROUTE (24) SOCK_RAW rts: needed by route(8)/dhcpagent for the default route
        (24, 4, 0, "rts"),
    ];
    for (fam, ty, proto, path) in entries {
        let c = std::ffi::CString::new(*path).unwrap();
        // errors are fine: EEXIST if already configured, ENXIO if a stream device is absent
        let _ = syscall(SYS_SOCKCONFIG, ADD, *fam as libc::c_long, *ty as libc::c_long,
                        *proto as libc::c_long, c.as_ptr() as libc::c_long);
    }
}

#[cfg(target_os = "linux")]
pub unsafe fn reboot(how: libc::c_int) -> i32 { libc::reboot(how) }
#[cfg(target_os = "redox")]
pub unsafe fn reboot(_how: libc::c_int) -> i32 {
    // Redox does not expose reboot(2); returning success lets os::do_reboot write the scheme.
    0
}
#[cfg(target_os = "haiku")]
pub unsafe fn reboot(how: libc::c_int) -> i32 {
    extern "C" { fn reboot(how: libc::c_int) -> libc::c_int; }
    reboot(how)
}
#[cfg(target_os = "hurd")]
pub unsafe fn reboot(how: libc::c_int) -> i32 {
    extern "C" { fn reboot(how_to: libc::c_int) -> libc::c_int; }
    reboot(how)
}
#[cfg(target_os = "redox")]
pub unsafe fn sync() {
    // relibc's sync(3) wrapper; declare directly since libc crate does not export it.
    extern "C" { fn sync(); }
    sync();
}
#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly", target_os = "macos"))]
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
#[cfg(any(target_os = "haiku", target_os = "hurd"))]
pub unsafe fn sethostname(name: *const libc::c_char, len: usize) -> i32 {
    libc::sethostname(name, len as libc::c_int)
}
#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly", target_os = "illumos", target_os = "solaris"))]
pub unsafe fn sethostname(name: *const libc::c_char, len: usize) -> i32 {
    extern "C" { fn sethostname(name: *const libc::c_char, len: libc::c_int) -> libc::c_int; }
    sethostname(name, len as libc::c_int)
}
#[cfg(target_os = "macos")]
pub unsafe fn sethostname(name: *const libc::c_char, len: usize) -> i32 {
    libc::sethostname(name, len as libc::c_int)
}
#[cfg(target_os = "windows")]
pub unsafe fn sethostname(_name: *const libc::c_char, _len: usize) -> i32 { 0 }
#[cfg(target_os = "redox")]
pub unsafe fn sethostname(name: *const libc::c_char, len: usize) -> i32 {
    // Redox hostname lives in /etc/hostname + the syscall scheme; write the file.
    let s = std::slice::from_raw_parts(name as *const u8, len);
    match std::fs::write("/etc/hostname", s) { Ok(()) => 0, Err(_) => -1 }
}

pub fn makedev(major: u32, minor: u32) -> u64 {
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        // 64-bit illumos/Solaris dev_t: major in bits 32..63 (L_BITSMINOR=32 in <sys/sysmacros.h>).
        ((major as u64) << 32) | ((minor as u64) & 0xffff_ffff)
    }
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
    #[cfg(target_os = "redox")]
    { libc::makedev(major as libc::c_uint, minor as libc::c_uint) as u64 }
    #[cfg(any(target_os = "haiku", target_os = "hurd"))]
    {
        // glibc/Haiku dev_t encoding: major in bits 8..19 | 32.., minor in 0..7 | 20..
        ((minor as u64) & 0xff) | (((major as u64) & 0xfff) << 8)
            | (((minor as u64) & !0xff) << 12) | (((major as u64) & !0xfff) << 32)
    }
    #[cfg(target_os = "windows")]
    { ((minor as u64) << 8) | (major as u64) & 0xff }
    #[cfg(target_os = "macos")]
    {
        // Darwin: major in bits 24..31, minor in bits 0..23.
        (((major as u64) & 0xff) << 24) | ((minor as u64) & 0xff_ffff)
    }
}
