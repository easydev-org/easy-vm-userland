//! fileos-init: minimal PID-1/starter for FileOS appliances.
//!
//! Three jobs:
//!   1. (only when PID 1) mount the pseudo filesystems the OS doesn't pre-mount and create /dev nodes
//!   2. bring up the first ethernet interface via our self-written DHCP client (or native fallback)
//!   3. start easy-hypervisor-agent and reap children until shutdown.
//!
//! On Linux it is used directly via `init=/usr/local/bin/fileos-init`. On the BSDs/illumos/Solaris
//! the native init is still PID 1 (it mounts root and devfs); our init is invoked from an rc script
//! with `--starter` so it only does network + agent.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

pub fn log(msg: &str) {
    // PID 1 starts with no open stdio; write directly with libc::write and never panic on a
    // closed fd (Rust's eprint!/println! panic on write errors).
    let line = format!("fileos-init: {}\n", msg);
    let bytes = line.as_bytes();
    unsafe {
        let fd = libc::open(b"/dev/console\0".as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_APPEND);
        if fd >= 0 {
            libc::write(fd, bytes.as_ptr() as *const libc::c_void, bytes.len());
            libc::close(fd);
        }
        libc::write(2, bytes.as_ptr() as *const libc::c_void, bytes.len());
    }
}

/// Give PID 1 a working stdio: open /dev/console and dup it onto fd 0/1/2 when missing.
fn init_stdio() {
    unsafe {
        let fd = libc::open(b"/dev/console\0".as_ptr() as *const libc::c_char, libc::O_RDWR);
        if fd >= 0 {
            for t in 0..3 {
                if libc::fcntl(t, libc::F_GETFD) < 0 {
                    libc::dup2(fd, t);
                }
            }
            if fd > 2 { libc::close(fd); }
        }
    }
}

fn exists(p: &str) -> bool { Path::new(p).exists() }

fn mkdir(p: &str) {
    let _ = std::fs::create_dir_all(p);
}

fn mount_try(src: &str, tgt: &str, fstype: &str) {
    mkdir(tgt);
    // avoid double-mount: check /proc/mounts if present
    if let Ok(m) = std::fs::read_to_string("/proc/mounts") {
        if m.lines().any(|l| l.split_whitespace().nth(1) == Some(tgt)) { return }
    }
    let r = unsafe { crate::sys::mount(src, tgt, fstype) };
    if r != 0 {
        log(&format!("mount {} on {} type {} failed: {}", src, tgt, fstype, std::io::Error::last_os_error()));
    }
}

fn make_dev_nodes() {
    // minimal static nodes needed before devtmpfs/devfs is available (Linux)
    mkdir("/dev");
    // console/null majors differ per OS (NetBSD/OpenBSD console is 0,0; FreeBSD 5,1; Linux 5,1)
    #[cfg(any(target_os = "netbsd", target_os = "openbsd"))]
    let (c_maj, c_min, n_maj, n_min) = (0u32, 0u32, 2u32, 2u32);
    #[cfg(not(any(target_os = "netbsd", target_os = "openbsd")))]
    let (c_maj, c_min, n_maj, n_min) = (5u32, 1u32, 1u32, 3u32);
    let nodes: &[(&str, u32, u32, u32)] = &[
        ("console", c_maj, c_min, 0o600), ("null", n_maj, n_min, 0o666), ("zero", 1, 5, 0o666),
        ("full", 1, 7, 0o666), ("random", 1, 8, 0o666), ("urandom", 1, 9, 0o666),
        ("tty", 5, 0, 0o666), ("ttyS0", 4, 64, 0o600), ("loop-control", 10, 237, 0o600),
        ("loop0", 7, 0, 0o600), ("loop1", 7, 1, 0o600), ("loop2", 7, 2, 0o600),
        ("loop3", 7, 3, 0o600), ("loop4", 7, 4, 0o600), ("loop5", 7, 5, 0o600),
        ("loop6", 7, 6, 0o600), ("loop7", 7, 7, 0o600),
    ];
    for (name, major, minor, mode) in nodes {
        let p = format!("/dev/{}", name);
        if exists(&p) { continue }
        if let Ok(c) = crate::os::cstr(&p) {
            let dev = crate::sys::makedev(*major, *minor) as libc::dev_t;
            let is_blk = name.starts_with("loop") && *name != "loop-control";
            let kind = if is_blk { libc::S_IFBLK as u32 } else { libc::S_IFCHR as u32 };
            unsafe { libc::mknod(c.as_ptr(), (kind | *mode) as libc::mode_t, dev as libc::dev_t) };
        }
    }
}

/// If the kernel mounted the root filesystem read-only (squashfs / erofs / ext4 ro), build a
/// writable root with overlayfs: tmpfs at /mnt hosts the upper/work dirs, overlay is mounted at
/// /mnt/overlay and becomes the new root via pivot_root(2). The read-only root stays mounted at
/// /oldroot as the overlay's lower layer.
/// Returns true if the overlay root is installed.
#[cfg(target_os = "linux")]
fn make_root_writable() -> bool {
    // probe: can we create a file on /?
    let probe = "/.fileos-ro-probe";
    match std::fs::OpenOptions::new().create(true).write(true).open(probe) {
        Ok(_) => { let _ = std::fs::remove_file(probe); return false }
        Err(e) if e.kind() == std::io::ErrorKind::ReadOnlyFilesystem || e.raw_os_error() == Some(30) => {}
        Err(_) => return false,
    }
    if std::fs::create_dir_all("/mnt").is_err() { return false }
    mount_try("tmpfs", "/mnt", "tmpfs");
    let _ = std::fs::create_dir_all("/mnt/upper");
    let _ = std::fs::create_dir_all("/mnt/work");
    let _ = std::fs::create_dir_all("/mnt/overlay");
    let opts = std::ffi::CString::new("lowerdir=/,upperdir=/mnt/upper,workdir=/mnt/work").unwrap();
    let src = std::ffi::CString::new("overlay").unwrap();
    let fst = std::ffi::CString::new("overlay").unwrap();
    let tgt = std::ffi::CString::new("/mnt/overlay").unwrap();
    if unsafe { libc::mount(src.as_ptr(), tgt.as_ptr(), fst.as_ptr(), 0, opts.as_ptr() as *const libc::c_void) } != 0 {
        log(&format!("overlay mount failed: {}", std::io::Error::last_os_error()));
        return false;
    }
    // put_old must be an existing directory below new_root on the same filesystem
    let _ = std::fs::create_dir_all("/mnt/overlay/oldroot");
    // pivot_root(new_root=/mnt/overlay, put_old=/mnt/overlay/oldroot)
    let newroot = std::ffi::CString::new("/mnt/overlay").unwrap();
    let putold = std::ffi::CString::new("/mnt/overlay/oldroot").unwrap();
    const SYS_PIVOT_ROOT: libc::c_long = 155;
    let r = unsafe { libc::syscall(SYS_PIVOT_ROOT, newroot.as_ptr(), putold.as_ptr()) };
    if r != 0 {
        log(&format!("pivot_root failed: {}", std::io::Error::last_os_error()));
        return false;
    }
    let root = std::ffi::CString::new("/").unwrap();
    unsafe { libc::chdir(root.as_ptr()) };
    // /oldroot now is the old read-only root; tmpfs /dev, /proc, /sys, /tmp are mounted on it.
    // Remount the pseudo filesystems in the new root and detach the old ones.
    true
}

fn pseudo_fs_linux() {
    make_dev_nodes();
    mount_try("devtmpfs", "/dev", "devtmpfs");
    mount_try("proc", "/proc", "proc");
    mount_try("sysfs", "/sys", "sysfs");
    mount_try("tmpfs", "/tmp", "tmpfs");
    mkdir("/dev/pts");
    mount_try("devpts", "/dev/pts", "devpts");
    // ensure loop-control exists even after devtmpfs
    make_dev_nodes();
}

/// Non-Linux PID-1 startup: mount the pseudo filesystems and, when the ISO9660 root is
/// read-only, overlay the writable paths (/tmp, /var, /root, /etc) with tmpfs.
#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly", target_os = "illumos", target_os = "solaris"))]
fn pseudo_fs_bsd() {
    #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
    {
        // FreeBSD/DragonFly have devfs/procfs. Mount devfs first so /dev/console keeps working.
        mount_try("devfs", "/dev", "devfs");
        mount_try("procfs", "/proc", "procfs");
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd"))]
    {
        // NetBSD/OpenBSD have no devfs: keep the static nodes and overlay the writable dirs.
        make_dev_nodes();
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
    {
        mount_try("tmpfs", "/tmp", "tmpfs");
        #[cfg(target_os = "openbsd")]
        mount_try("mfs", "/var", "mfs");
        #[cfg(not(target_os = "openbsd"))]
        mount_try("tmpfs", "/var", "tmpfs");
        mount_try("tmpfs", "/root", "tmpfs");
        mount_try("tmpfs", "/etc", "tmpfs");
    }
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        mount_try("tmpfs", "/tmp", "tmpfs");
        mount_try("tmpfs", "/var", "tmpfs");
        mount_try("tmpfs", "/root", "tmpfs");
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd"))]
    make_dev_nodes();
}


/// fork()+execve() the agent directly (no std::process machinery). stdio: console if available.
/// Used on BSD/Solaris PID-1 where std::process can fail or when stdio is not set up.
#[cfg(not(target_os = "linux"))]
unsafe fn raw_spawn(prog: &str, args: &[&str]) -> Result<u32, std::io::Error> {
    let c_prog = std::ffi::CString::new(prog).unwrap();
    let mut cargs: Vec<std::ffi::CString> = args.iter().map(|a| std::ffi::CString::new(*a).unwrap()).collect();
    let mut ptrs: Vec<*const libc::c_char> = cargs.iter_mut().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let env: [*const libc::c_char; 1] = [std::ptr::null()];
    let pid = libc::fork();
    if pid < 0 { return Err(std::io::Error::last_os_error()) }
    if pid == 0 {
        let con = libc::open(b"/dev/console\0".as_ptr() as *const libc::c_char, libc::O_RDWR);
        if con >= 0 { for t in 0..3 { libc::dup2(con, t); } if con > 2 { libc::close(con); } }
        libc::execve(c_prog.as_ptr(), ptrs.as_ptr(), env.as_ptr());
        libc::_exit(127);
    }
    Ok(pid as u32)
}

fn start_agent() {
    if exists("/var/run/fileos-agent.pid") { return }
    let candidates = [
        "/usr/local/bin/easy-hypervisor-agent",
        "/opt/easyfsmod/bin/easy-hypervisor-agent",
    ];
    for c in candidates {
        if exists(c) {
            let connect = std::env::var("EASYFSMOD_AGENT_CONNECT").unwrap_or_else(|_| "10.0.2.2:47590".into());
            let mut cmd = std::process::Command::new(c);
            cmd.args(["-connect", &connect]);
            // a scratch root's /dev may briefly lack null (tmpfs just mounted): only redirect to
            // /dev/null when it exists, else inherit (console).
            if exists("/dev/null") {
                cmd.stdin(std::process::Stdio::null());
                cmd.stdout(std::process::Stdio::null());
                cmd.stderr(std::process::Stdio::null());
            }
            let spawned: Result<u32, std::io::Error> = match cmd.spawn() {
                Ok(child) => Ok(child.id()),
                Err(e) => {
                    // PID1 with an unusual stdio setup (/dev/null absent, pid1 std fds closed) can
                    // make std::process::Command fail; fall back to a raw fork+execve with stdio
                    // pointed at /dev/console.
                    log(&format!("std spawn failed ({}), trying fork+exec", e));
                    unsafe { raw_spawn(c, &["easy-hypervisor-agent", "-connect", &connect]) }
                }
            };
            match spawned {
                Ok(pid) => {
                    let _ = std::fs::create_dir_all("/var/run");
                    let _ = std::fs::write("/var/run/fileos-agent.pid", pid.to_string());
                    log(&format!("agent started pid={} connect={}", pid, connect));
                    return;
                }
                Err(e) => log(&format!("agent spawn failed: {}", e)),
            }
        }
    }
    log("agent binary not found");
}

fn start_shell_if_requested() {
    if std::env::var("FILEOS_RESCUE_SHELL").ok().as_deref() == Some("1") {
        let _ = std::process::Command::new("/bin/sh").status();
    }
}

/// Full PID-1 init (Linux).
pub fn run_pid1() -> i32 {
    init_stdio();
    log("pid1 enter");
    #[cfg(not(target_os = "linux"))]
    pseudo_fs_bsd();
    #[cfg(not(target_os = "linux"))]
    init_stdio();
    log("pid1 after pseudo_fs");
    #[cfg(target_os = "linux")]
    {
        // a read-only squashfs/erofs/ext4 root gets an overlayfs on tmpfs so /etc, /var, /root are writable
        let overlay = make_root_writable();
        pseudo_fs_linux();
        if overlay {
            // remount pseudo filesystems in the new root (they were mounted on the old root)
            for p in ["/proc", "/sys", "/dev", "/tmp"] {
                let c = std::ffi::CString::new(p).unwrap();
                const MNT_DETACH: libc::c_int = 2;
                unsafe { libc::umount2(c.as_ptr(), MNT_DETACH) };
            }
            make_dev_nodes();
            mount_try("devtmpfs", "/dev", "devtmpfs");
            mount_try("proc", "/proc", "proc");
            mount_try("sysfs", "/sys", "sysfs");
            mount_try("tmpfs", "/tmp", "tmpfs");
            mkdir("/dev/pts");
            mount_try("devpts", "/dev/pts", "devpts");
            make_dev_nodes();
        }
        log(&format!("root writable overlay={}", overlay));
    }
    // hostname
    let hn = std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_default();
    if !hn.is_empty() { let _ = crate::os::sethostname(&hn); }
    // network: self-written DHCP client first, native fallback second (unless disabled)
    let use_fallback = std::env::var("FILEOS_DHCP_NO_NATIVE").ok().as_deref() != Some("1");
    let mut ip = crate::dhcp::run(use_fallback);
    #[cfg(target_os = "linux")]
    if ip.is_none() {
        // static slirp default so the agent can always dial out even if DHCP failed; done with
        // raw ioctls so the scratch rootfs needs no `ip`/`ifconfig` helper.
        let iface = crate::dhcp::detect_iface().unwrap_or_else(|| "eth0".to_string());
        let addr = std::net::Ipv4Addr::new(10, 0, 2, 15);
        let mask = std::net::Ipv4Addr::new(255, 255, 255, 0);
        if crate::dhcp::linux_iface_setup(&iface, Some((addr, mask))).is_ok() {
            let _ = crate::dhcp::linux_add_default_route(&iface, std::net::Ipv4Addr::new(10, 0, 2, 2));
            let _ = std::fs::write("/etc/resolv.conf", "nameserver 10.0.2.3\n");
            ip = Some("10.0.2.15".into());
        }
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
    if ip.is_none() {
        // detect_iface() falls back to getifaddrs; if even that fails, try the usual names.
        let iface = crate::dhcp::detect_iface().or_else(|| {
            let guess = if cfg!(target_os = "netbsd") { "vioif0" }
                        else if cfg!(target_os = "openbsd") { "vio0" }
                        else { "vtnet0" };
            Some(guess.to_string())
        });
        if let Some(iface) = iface {
            match crate::dhcp::bsd_iface_setup(&iface, std::net::Ipv4Addr::new(10, 0, 2, 15), std::net::Ipv4Addr::new(255, 255, 255, 0), std::net::Ipv4Addr::new(10, 0, 2, 2)) {
                Ok(()) => { ip = Some("10.0.2.15".into()); }
                Err(e) => log(&format!("iface {} setup failed: {}", iface, e)),
            }
        } else {
            log("no network interface found");
        }
    }
    log(&format!("network ip={:?}", ip));
    start_shell_if_requested();
    start_agent();
    // reap children forever
    loop {
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) };
        if pid < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) { continue }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Starter mode for BSD/illumos/Solaris (called from rc script; native init is PID 1).
pub fn run_starter() -> i32 {
    let hn = std::fs::read_to_string("/etc/hostname").or_else(|_| std::fs::read_to_string("/etc/myname")).map(|s| s.trim().to_string()).unwrap_or_default();
    if !hn.is_empty() { let _ = crate::os::sethostname(&hn); }
    let use_fallback = std::env::var("FILEOS_DHCP_NO_NATIVE").ok().as_deref() != Some("1");
    let ip = crate::dhcp::run(use_fallback);
    log(&format!("starter: network ip={:?}", ip));
    start_agent();
    0
}

/// Subcommands for tests: `userland dhcp [--no-native]`, `userland init`, `userland init --starter`.
pub fn dhcp_cmd(args: &[String]) -> i32 {
    let no_native = args.iter().any(|a| a == "--no-native");
    match crate::dhcp::run(!no_native) {
        Some(ip) => { println!("DHCP_OK {}", ip); 0 }
        None => { eprintln!("DHCP_FAIL"); 1 }
    }
}
