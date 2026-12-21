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

/// Open the system console. illumos/Solaris have no static /dev/console on a read-only ISO
/// (devfs is mounted later), so fall back to the devfs nodes directly; and /dev/syscon is the
/// kernel console on Solaris/illumos before devfs.
pub fn open_console(flags: libc::c_int) -> libc::c_int {
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        for p in [&b"/dev/console\0"[..], &b"/devices/pseudo/cn@0:console\0"[..], &b"/dev/syscon\0"[..],
                  &b"/dev/term/a\0"[..], &b"/devices/pci@0,0/isa@1/asy@1,3f8:a\0"[..]] {
            let fd = unsafe { libc::open(p.as_ptr() as *const libc::c_char, flags) };
            if fd >= 0 { return fd }
        }
        return -1;
    }
    #[cfg(all(not(any(target_os = "illumos", target_os = "solaris")), not(target_os = "windows")))]
    {
        unsafe { libc::open(b"/dev/console\0".as_ptr() as *const libc::c_char, flags) }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = flags;
        -1
    }
}

pub fn log(msg: &str) {
    // PID 1 starts with no open stdio; write directly with libc::write and never panic on a
    // closed fd (Rust's eprint!/println! panic on write errors).
    #[cfg(target_os = "haiku")]
    let line = format!("fileos-init: {}\r\n", msg);
    #[cfg(not(target_os = "haiku"))]
    let line = format!("fileos-init: {}\n", msg);
    let bytes = line.as_bytes();
    #[cfg(not(target_os = "windows"))]
    unsafe {
        let fd = open_console(libc::O_WRONLY | libc::O_APPEND);
        if fd >= 0 {
            libc::write(fd, bytes.as_ptr() as *const libc::c_void, bytes.len());
            libc::close(fd);
        }
        libc::write(2, bytes.as_ptr() as *const libc::c_void, bytes.len());
    }
    #[cfg(target_os = "windows")]
    {
        use std::io::Write;
        let _ = std::io::stderr().write_all(bytes);
    }
}

/// Give PID 1 a working stdio: open /dev/console and dup it onto fd 0/1/2 when missing.
#[cfg(not(target_os = "windows"))]
fn init_stdio() {
    unsafe {
        let fd = open_console(libc::O_RDWR);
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

#[cfg(target_os = "windows")]
fn init_stdio() {}

fn exists(p: &str) -> bool { Path::new(p).exists() }

fn mkdir(p: &str) {
    let _ = std::fs::create_dir_all(p);
}

fn mount_try(src: &str, tgt: &str, fstype: &str) {
    mkdir(tgt);
    #[cfg(target_os = "windows")]
    {
        let _ = (src, fstype);
        return;
    }
    #[cfg(not(target_os = "windows"))]
    {
    // avoid double-mount: check /proc/mounts if present
    if let Ok(m) = std::fs::read_to_string("/proc/mounts") {
        if m.lines().any(|l| l.split_whitespace().nth(1) == Some(tgt)) { return }
    }
    let r = unsafe { crate::sys::mount(src, tgt, fstype) };
    if r != 0 {
        log(&format!("mount {} on {} type {} failed: {}", src, tgt, fstype, std::io::Error::last_os_error()));
    }
    }
}


/// OpenBSD: mount an mfs on `tgt` in a forked child (which becomes the mfs server), and wait
/// until the mount is visible in the parent.
#[cfg(target_os = "openbsd")]
fn openbsd_mount_mfs(tgt: &str) {
    mkdir(tgt);
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        log(&format!("mfs fork failed: {}", std::io::Error::last_os_error()));
        return;
    }
    if pid == 0 {
        let r = unsafe { crate::sys::mount("mfs", tgt, "mfs") };
        if r != 0 {
            log(&format!("mount mfs on {} type mfs failed: {}", tgt, std::io::Error::last_os_error()));
            unsafe { libc::_exit(1) };
        }
        // The mount syscall normally does not return; if it does, keep serving.
        loop { unsafe { libc::pause() }; }
    }
    // Parent: poll until a file can be created in tgt (mount completed) or the child dies.
    let probe = format!("{}/.fileos-mfs-probe", tgt);
    for _ in 0..200 {
        if let Ok(_) = std::fs::File::create(&probe) {
            let _ = std::fs::remove_file(&probe);
            log(&format!("mfs mounted on {}", tgt));
            return;
        }
        let mut st: libc::c_int = 0;
        if unsafe { libc::waitpid(pid, &mut st as *mut libc::c_int, libc::WNOHANG) } == pid {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    log(&format!("mfs mount on {} did not complete", tgt));
}

fn make_dev_nodes() {
    // minimal static nodes needed before devtmpfs/devfs is available (Linux)
    mkdir("/dev");
    #[cfg(target_os = "windows")]
    { return; }
    #[cfg(not(target_os = "windows"))]
    {
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        let links: &[(&str, &str)] = &[
            ("console", "../devices/pseudo/cn@0:console"),
            ("syscon", "../devices/pseudo/cn@0:syscon"),
            ("null", "../devices/pseudo/mm@0:null"),
            ("zero", "../devices/pseudo/mm@0:zero"),
            ("full", "../devices/pseudo/mm@0:full"),
            ("random", "../devices/pseudo/random@0:random"),
            ("urandom", "../devices/pseudo/random@0:urandom"),
            ("tty", "../devices/pseudo/sy@0:tty"),
        ];
        for (name, target) in links {
            let p = format!("/dev/{}", name);
            if exists(&p) { continue }
            let _ = std::os::unix::fs::symlink(target, &p);
        }
        // Network stack nodes normally created by devfsadm from /etc/devices: without them
        // socket() fails EAFNOSUPPORT and ipadm can't open the datalink control device.
        let netlinks: &[(&str, &str)] = &[
            ("dld", "../devices/pseudo/dld@0:ctl"),
            ("ip", "../devices/pseudo/ip@0:ip"),
            ("ip6", "../devices/pseudo/ip6@0:ip6"),
            ("udp", "../devices/pseudo/udp@0:udp"),
            ("udp6", "../devices/pseudo/udp6@0:udp6"),
            ("tcp", "../devices/pseudo/tcp@0:tcp"),
            ("tcp6", "../devices/pseudo/tcp6@0:tcp6"),
            ("arp", "../devices/pseudo/arp@0:arp"),
            ("rawip", "../devices/pseudo/icmp@0:icmp"),
            ("rawip6", "../devices/pseudo/icmp6@0:icmp6"),
            ("ticlts", "../devices/pseudo/tl@0:ticlts"),
            ("ticots", "../devices/pseudo/tl@0:ticots"),
            ("ticotsord", "../devices/pseudo/tl@0:ticotsord"),
            ("ipnet/lo0", "../../devices/pseudo/ipnet@0:lo0"),
        ];
        for (name, target) in netlinks {
            let p = format!("/dev/{}", name);
            if let Some(parent) = Path::new(&p).parent() { let _ = std::fs::create_dir_all(parent); }
            if exists(&p) { continue }
            if std::os::unix::fs::symlink(target, &p).is_err() {
                // devfs may reject symlink(); fall back to a same-device mknod for char nodes
                if let Ok(c) = crate::os::cstr(&p) {
                    let (maj, min) = match *name {
                        "dld" => (54u32, 0u32), "arp" => (20, 0), "ip" => (104, 0),
                        "udp" => (225, 0), "tcp" => (218, 0), "rawip" => (0, 0),
                        "ticlts" => (221, 2), "ticots" => (221, 0), "ticotsord" => (221, 1),
                        _ => (0, 0),
                    };
                    if maj != 0 {
                        let dev = crate::sys::makedev(maj, min) as libc::dev_t;
                        unsafe { libc::mknod(c.as_ptr(), (libc::S_IFCHR | 0o666) as libc::mode_t, dev) };
                    }
                }
            }
        }
        // Link the first non-loopback netdev into /dev/net (needed by DLPI/ipadm).
        if let Ok(rd) = std::fs::read_dir("/devices") {
            // handled lazily below by scan of /devices/pci*/...:vioif0
        }
        return;
    }
    #[cfg(not(any(target_os = "illumos", target_os = "solaris")))]
    {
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
/// Redox/Haiku: the root filesystem is already writable (RedoxFS/BFS) and devfs/scheme
/// directories are provided by the kernel/userland; nothing to mount.
#[cfg(any(target_os = "redox", target_os = "haiku"))]
fn pseudo_fs_bsd() {
    mkdir("/tmp");
    mkdir("/var");
    mkdir("/var/run");
}

/// Hurd: the root is a user-space ext2fs translator; /dev, /proc, /servers are provided by
/// the Hurd startup (or already present on the Debian root). Do not call mount(2).
#[cfg(target_os = "hurd")]
fn pseudo_fs_bsd() {
    mkdir("/tmp");
    mkdir("/var");
    mkdir("/var/run");
}

/// Darwin (macOS / PureDarwin): the root is a writable ext4/hfs/apfs; launchd is PID 1. Our
/// binary runs as a LaunchDaemon starter, so there is nothing to mount.
#[cfg(target_os = "macos")]
fn pseudo_fs_bsd() {
    mkdir("/tmp");
    mkdir("/var");
    mkdir("/var/run");
}

/// Windows PE: the X: ramdisk root is writable (there is no C: drive unless diskpart
/// created one); just create our dirs under X:\FileOS.
#[cfg(target_os = "windows")]
fn pseudo_fs_bsd() {
    mkdir("X:\\FileOS");
    mkdir("X:\\FileOS\\tmp");
    mkdir("X:\\FileOS\\var");
    mkdir("X:\\FileOS\\var\\run");
}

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
    #[cfg(any(target_os = "netbsd", target_os = "freebsd", target_os = "dragonfly"))]
    {
        mount_try("tmpfs", "/tmp", "tmpfs");
        mount_try("tmpfs", "/var", "tmpfs");
        mount_try("tmpfs", "/root", "tmpfs");
        mount_try("tmpfs", "/etc", "tmpfs");
    }
    #[cfg(target_os = "openbsd")]
    {
        // OpenBSD has mfs (no tmpfs). mfs takes a struct mfs_args data pointer and a
        // newfs-formatted backing store (see sys.rs). mount(2) for mfs never returns: the
        // calling process becomes the mfs server loop (like native mount_mfs), so each mount
        // runs in a forked child that stays resident; the parent waits for the mount to appear.
        for tgt in ["/tmp", "/var", "/root", "/etc"] {
            openbsd_mount_mfs(tgt);
        }
        // OpenBSD's kernel default rlimits for PID1 are much lower than the login-shell defaults
        // (e.g. RLIMIT_DATA/RLIMIT_STACK): the agent's 64 worker threads with 2 MiB stacks then
        // fail with ENOMEM. Raise the usual resource limits to their hard maxima.
        unsafe {
            let raise = |res: libc::c_int| {
                let mut rl: libc::rlimit = std::mem::zeroed();
                if libc::getrlimit(res, &mut rl) == 0 && rl.rlim_cur < rl.rlim_max {
                    rl.rlim_cur = rl.rlim_max;
                    libc::setrlimit(res, &rl);
                }
            };
            raise(libc::RLIMIT_NOFILE);
            raise(libc::RLIMIT_DATA);
            raise(libc::RLIMIT_STACK);
            raise(libc::RLIMIT_NPROC);
        }
    }
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        // The kernel mounts devfs at /dev and sdev at /devices right after root; /dev starts
        // empty (nodes are created by devfsadm from /devices). devfsadm cannot be replaced by
        // mknod on a tmpfs: opening a mknod'd node only works if specfs can attach the driver,
        // which needs the /devices devinfo node to exist first.
        // Mount the writable tmpfs dirs first: devfsadm writes its log/scratch to /tmp.
        mount_try("tmpfs", "/tmp", "tmpfs");
        mount_try("tmpfs", "/var", "tmpfs");
        mount_try("tmpfs", "/root", "tmpfs");
        // ctfs: dhcpagent is started by ipadm inside a process contract template
        // (/system/contract/process/template), so ctfs must be mounted beforehand.
        // The kernel's fs autoload uses the module path; load these two explicitly by path
        // (modctl MODLOAD) before mounting, since on a from-scratch ISO root the module path
        // lookup can fail (mount then returns EINVAL).
        for m in ["/kernel/fs/amd64/ctfs", "/kernel/fs/amd64/procfs"] {
            if exists(m) {
                let r = unsafe { crate::sys::modload_path(m) };
                log(&format!("modload {} => {}", m, r));
            }
        }
        // The hsfs root's /system/contract and /proc directories are on a read-only FS; mounting
        // the real ctfs/procfs onto the ISO directories fails (EINVAL) because hsfs root dirs
        // have VNOMOUNT/read-only vnode flags. Overlay a fresh tmpfs (writable vnode) on each
        // path first, then mount ctfs/procfs over it.
        let _ = std::fs::create_dir_all("/system/contract");
        let _ = std::fs::create_dir_all("/proc");
        let o1 = unsafe { crate::sys::mount_tmpfs_overlay("/system/contract") };
        let o2 = unsafe { crate::sys::mount_tmpfs_overlay("/proc") };
        log(&format!("tmpfs overlay contract={} err={} proc={} err={}", o1, std::io::Error::last_os_error(), o2, std::io::Error::last_os_error()));
        mount_try("ctfs", "/system/contract", "ctfs");
        mount_try("proc", "/proc", "proc");
        // second attempt after modules are surely installed
        let r = unsafe { crate::sys::mount("ctfs", "/system/contract", "ctfs") };
        log(&format!("mount ctfs retry={} err={}", r, std::io::Error::last_os_error()));
        // dlmgmtd keeps its door under /etc/svc/volatile/dladm and persists link attributes
        // in /etc/dladm: make both writable in RAM (carry the read-only datalink.conf over).
        let saved_dlconf = std::fs::read("/etc/dladm/datalink.conf").ok();
        let _ = std::fs::create_dir_all("/etc/svc/volatile/dladm");
        if unsafe { crate::sys::mount_tmpfs_overlay("/etc/svc/volatile") } != 0 {
            log(&format!("mount tmpfs on /etc/svc/volatile failed: {}", std::io::Error::last_os_error()));
        }
        let _ = std::fs::create_dir_all("/etc/svc/volatile/dladm");
        // Solaris binaries (dlmgmtd/ipmgmtd/libscf) use /system/volatile (normally a symlink to
        // /etc/svc/volatile, which Joliet cannot represent): overlay it too and mirror the dirs.
        let _ = std::fs::create_dir_all("/system/volatile");
        if unsafe { crate::sys::mount_tmpfs_overlay("/system/volatile") } != 0 {
            log(&format!("mount tmpfs on /system/volatile failed: {}", std::io::Error::last_os_error()));
        }
        let _ = std::fs::create_dir_all("/system/volatile/dladm");
        let _ = std::fs::create_dir_all("/system/volatile/ipadm");
        let _ = std::fs::create_dir_all("/etc/dladm");
        if unsafe { crate::sys::mount_tmpfs_overlay("/etc/dladm") } != 0 {
            log(&format!("mount tmpfs on /etc/dladm failed: {}", std::io::Error::last_os_error()));
        }
        if let Some(c) = saved_dlconf { let _ = std::fs::write("/etc/dladm/datalink.conf", c); }
        // dhcpagent stores its per-interface lease cache and DUID/IAID under /etc/dhcp; overlay
        // that directory with tmpfs and carry the read-only config files over.
        let dhcp_files: Vec<(String, Vec<u8>)> = ["inittab", "inittab6", "duid", "iaid"]
            .iter().filter_map(|n| std::fs::read(format!("/etc/dhcp/{}", n)).ok().map(|d| (n.to_string(), d))).collect();
        let _ = std::fs::create_dir_all("/etc/dhcp");
        if unsafe { crate::sys::mount_tmpfs_overlay("/etc/dhcp") } != 0 {
            log(&format!("mount tmpfs on /etc/dhcp failed: {}", std::io::Error::last_os_error()));
        }
        for (n, d) in dhcp_files { let _ = std::fs::write(format!("/etc/dhcp/{}", n), d); }
        illumos_dev_nodes();
        // The in-kernel socket table is empty until /sbin/soconfig runs (normally from
        // /etc/inittab). Register the standard INET/INET6 entries ourselves via sockconfig(2)
        // so socket() works without any native /sbin binaries.
        unsafe { crate::sys::sockconfig_add_inet(); }
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd"))]
    make_dev_nodes();
}


/// illumos/Solaris: the kernel mounts devfs at /devices and sdev at /dev right after root, but
/// on a read-only hsfs root sdev's backing store (/dev on the ISO) is not writable, so devfsadm
/// fails to create the /dev symlinks ("Read-only file system"). Overlay /dev with a writable
/// tmpfs first, then run devfsadm: it creates the devinfo nodes in /devices (devfs) and the
/// /dev symlinks. Finally create the character nodes we need in the tmpfs /dev with the real
/// dev_t values from /devices (including /dev/net/<link>, which sdev would create on lookup).
#[cfg(any(target_os = "illumos", target_os = "solaris"))]
fn illumos_dev_nodes() {
    // /etc/dev holds devfsadm's lock/link database; overlay it with tmpfs and carry the
    // read-only .devlink_db over.
    let saved_db = std::fs::read("/etc/dev/.devlink_db").ok();
    let _ = std::fs::create_dir_all("/etc/dev");
    if unsafe { crate::sys::mount_tmpfs_overlay("/etc/dev") } != 0 {
        log(&format!("mount tmpfs on /etc/dev failed: {}", std::io::Error::last_os_error()));
    }
    if let Some(db) = saved_db {
        let _ = std::fs::write("/etc/dev/.devlink_db", db);
    }
    // Writable /dev over the read-only sdev/devfs, before devfsadm creates links there.
    if unsafe { crate::sys::mount_tmpfs_overlay("/dev") } != 0 {
        log(&format!("mount tmpfs on /dev failed: {}", std::io::Error::last_os_error()));
    }
    // Early console/null nodes so std::process::Command works (it opens /dev/null).
    for (name, src) in [("console", "/devices/pseudo/cn@0:console"),
                        ("null", "/devices/pseudo/mm@0:null")] {
        use std::os::unix::fs::MetadataExt;
        if let Ok(md) = std::fs::metadata(src) {
            if let Ok(c) = crate::os::cstr(&format!("/dev/{}", name)) {
                let _ = std::fs::remove_file(&format!("/dev/{}", name));
                unsafe { libc::mknod(c.as_ptr(), (libc::S_IFCHR | 0o666) as libc::mode_t, md.rdev()) };
            }
        }
    }
    if exists("/usr/sbin/devfsadm") {
        for args in [&["-c", "net"][..], &["-i", "vioif"][..]] {
            unsafe {
                let pid = libc::fork();
                if pid == 0 {
                    let prog = std::ffi::CString::new("/usr/sbin/devfsadm").unwrap();
                    let mut cargs: Vec<std::ffi::CString> = vec![prog.clone()];
                    for a in args { cargs.push(std::ffi::CString::new(*a).unwrap()); }
                    let mut ptrs: Vec<*const libc::c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
                    ptrs.push(std::ptr::null());
                    let env: [*const libc::c_char; 1] = [std::ptr::null()];
                    libc::execve(prog.as_ptr(), ptrs.as_ptr(), env.as_ptr());
                    libc::_exit(127);
                } else if pid > 0 {
                    let mut st: libc::c_int = 0;
                    libc::waitpid(pid, &mut st as *mut libc::c_int, 0);
                    log(&format!("devfsadm {:?} exit={}", args, st));
                }
            }
        }
    }
    // Create char nodes on the writable /dev using the real dev_t of the devfs nodes.
    let nodes: &[(&str, &str)] = &[
        ("console", "/devices/pseudo/cn@0:console"),
        ("syscon", "/devices/pseudo/cn@0:syscon"),
        ("null", "/devices/pseudo/mm@0:null"),
        ("zero", "/devices/pseudo/mm@0:zero"),
        ("full", "/devices/pseudo/mm@0:full"),
        ("mem", "/devices/pseudo/mm@0:mem"),
        ("kmem", "/devices/pseudo/mm@0:kmem"),
        ("random", "/devices/pseudo/random@0:random"),
        ("urandom", "/devices/pseudo/random@0:urandom"),
        ("dld", "/devices/pseudo/dld@0:ctl"),
        ("ip", "/devices/pseudo/ip@0:ip"),
        ("ip6", "/devices/pseudo/ip@0:ip"),
        ("udp", "/devices/pseudo/udp@0:udp"),
        ("udp6", "/devices/pseudo/udp@0:udp"),
        ("tcp", "/devices/pseudo/tcp@0:tcp"),
        ("tcp6", "/devices/pseudo/tcp@0:tcp"),
        ("arp", "/devices/pseudo/arp@0:arp"),
        ("rawip", "/devices/pseudo/icmp@0:icmp"),
        ("rawip6", "/devices/pseudo/icmp@0:icmp"),
        ("ticlts", "/devices/pseudo/tl@0:ticlts"),
        ("ticots", "/devices/pseudo/tl@0:ticots"),
        ("ticotsord", "/devices/pseudo/tl@0:ticotsord"),
    ];
    let mut mk = |name: &str, src: &str| {
        use std::os::unix::fs::MetadataExt;
        let Ok(md) = std::fs::metadata(src) else { return };
        if (md.mode() & libc::S_IFMT) != libc::S_IFCHR { return }
        let p = format!("/dev/{}", name);
        if let Some(parent) = Path::new(&p).parent() { let _ = std::fs::create_dir_all(parent); }
        if let Ok(c) = crate::os::cstr(&p) {
            let _ = std::fs::remove_file(&p);
            unsafe { libc::mknod(c.as_ptr(), (libc::S_IFCHR | 0o666) as libc::mode_t, md.rdev()) };
        }
    };
    for (name, src) in nodes { mk(name, src); }
    mk("ipnet/lo0", "/devices/pseudo/ipnet@0:lo0");
    fn walk(dir: &Path, depth: usize, out: &mut Vec<(String, String)>) {
        if depth > 5 { return }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if let Some((_, dev)) = name.split_once(':') {
                if dev.starts_with("vio") || dev.starts_with("e1000") || dev.starts_with("nge")
                    || dev.starts_with("virt") || dev.starts_with("ixgbe") {
                    out.push((dev.to_string(), p.to_string_lossy().to_string()));
                }
            }
            if p.is_dir() { walk(&p, depth + 1, out); }
        }
    }
    let mut netdevs = Vec::new();
    walk(Path::new("/devices"), 0, &mut netdevs);
    // netdevs also contains the clone node "vioif" (no trailing digit); only a numbered node
    // (vioif0/e1000g0) is a real NIC minor.
    let have_net = netdevs.iter().any(|(n, _)| n.chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false));
    for (name, devpath) in netdevs { mk(&format!("net/{}", name), &devpath); }
    // No devinfo minor nodes for the NIC yet (the driver attaches on first open of its dev_t).
    // Create /dev/net/<driver>0 with the driver's major from /etc/name_to_major and MAC minor 1
    // (GLDv3 network devices use minor = instance + 1); opening it makes the kernel attach the
    // driver and register the MAC, after which dladm/ipadm work.
    if !have_net {
        if let Ok(map) = std::fs::read_to_string("/etc/name_to_major") {
            for drv in ["vioif", "e1000g", "virtio"] {
                if let Some(maj) = map.lines().find_map(|l| {
                    let mut it = l.split_whitespace();
                    if it.next() == Some(drv) { it.next().and_then(|n| n.parse::<u32>().ok()) } else { None }
                }) {
                    let name = format!("net/{}0", drv);
                    let p = format!("/dev/{}", name);
                    let _ = std::fs::create_dir_all("/dev/net");
                    if let Ok(c) = crate::os::cstr(&p) {
                        let _ = std::fs::remove_file(&p);
                        let dev = ((maj as u64) << 32) | 1;
                        unsafe { libc::mknod(c.as_ptr(), (libc::S_IFCHR | 0o666) as libc::mode_t, dev) };
                        log(&format!("mknod {} major={} minor=1", p, maj));
                    }
                }
            }
        }
    }
}

/// fork()+execve() the agent directly (no std::process machinery). stdio: console if available.
/// Used on BSD/Solaris PID-1 where std::process can fail or when stdio is not set up.
#[cfg(unix)]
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
#[cfg(not(unix))]
unsafe fn raw_spawn(_prog: &str, _args: &[&str]) -> Result<u32, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "raw_spawn not supported"))
}

fn start_agent() {
    // On writable roots (RedoxFS/BFS) the pid file from a previous boot persists; a stale pid
    // must not suppress starting the agent. Other OSes keep the guard (single-boot scratch roots).
    #[cfg(not(any(target_os = "redox", target_os = "haiku", target_os = "hurd", target_os = "windows")))]
    if exists("/var/run/fileos-agent.pid") { return }
    #[cfg(any(target_os = "redox", target_os = "haiku", target_os = "hurd"))]
    {
        let _ = std::fs::remove_file("/var/run/fileos-agent.pid");
    }
    #[cfg(target_os = "windows")]
    let candidates = [
        "X:\\FileOS\\easy-hypervisor-agent.exe",
        "C:\\FileOS\\easy-hypervisor-agent.exe",
    ];
    #[cfg(not(target_os = "windows"))]
    let candidates = [
        "/usr/local/bin/easy-hypervisor-agent",
        "/opt/easyfsmod/bin/easy-hypervisor-agent",
        "/boot/system/bin/easy-hypervisor-agent",
        "/tmp/easy-hypervisor-agent",
        "/private/tmp/easy-hypervisor-agent",
    ];
    for c in candidates {
        if exists(c) {
            let connect = std::env::var("EASYFSMOD_AGENT_CONNECT").unwrap_or_else(|_| "10.0.2.2:47590".into());
            let mut cmd = std::process::Command::new(c);
            cmd.args(["-connect", &connect]);
            // a scratch root's /dev may briefly lack null (tmpfs just mounted): only redirect to
            // /dev/null when it exists, else inherit (console).
            // Redox has no /dev/null before the null scheme is mounted; and keeping the agent's
            // stderr on the console makes connection retries visible in bring-up logs.
            if exists("/dev/null") && !cfg!(any(target_os = "redox", target_os = "hurd")) {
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
                    #[cfg(not(target_os = "windows"))]
                    {
                        let _ = std::fs::create_dir_all("/var/run");
                        let _ = std::fs::write("/var/run/fileos-agent.pid", pid.to_string());
                    }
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
        if !overlay {
            // A default-config kernel may lack overlayfs: fall back to tmpfs on the writable
            // paths so /root, /var and /etc still work on the read-only ISO9660 root.
            for d in ["/root", "/var", "/etc"] {
                let _ = std::fs::create_dir_all(d);
                mount_try("tmpfs", d, "tmpfs");
            }
        }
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
    #[cfg(target_os = "redox")]
    if ip.is_none() {
        // Redox netstack uses /etc/net (static slirp defaults written by the builder); dhcpd
        // updates /scheme/netcfg/ifaces/<if>/addr/list once it has a lease. Wait for that
        // (max 30s) before starting the agent, else the first connect races the DHCP exchange.
        ip = crate::dhcp::redox_wait_lease();
    }
    #[cfg(any(target_os = "haiku", target_os = "hurd"))]
    if ip.is_none() {
        // Static slirp default; the agent dials 10.0.2.2:47590.
        let iface = crate::dhcp::detect_iface().unwrap_or_else(|| "eth0".to_string());
        if let Err(e) = crate::dhcp::native_setup(&iface) {
            log(&format!("native network setup on {} failed: {}", iface, e));
        }
        let _ = std::fs::write("/etc/resolv.conf", "nameserver 10.0.2.3\n");
        ip = Some("10.0.2.15".into());
    }
    #[cfg(target_os = "macos")]
    if ip.is_none() {
        // Darwin: PureDarwin's configd already DHCPs en0; if not, configure it statically with
        // the native ifconfig/route tools (the slirp defaults).
        let iface = crate::dhcp::detect_iface().unwrap_or_else(|| "en0".to_string());
        let _ = std::process::Command::new("/sbin/ifconfig")
            .args([&iface, "inet", "10.0.2.15", "netmask", "255.255.255.0", "up"]).status();
        let _ = std::process::Command::new("/sbin/route")
            .args(["add", "default", "10.0.2.2"]).status();
        let _ = std::fs::write("/etc/resolv.conf", "nameserver 10.0.2.3\n");
        ip = Some("10.0.2.15".into());
    }
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    if ip.is_none() {
        // On illumos/Solaris the kernel's devfs provides /dev/dld + /dev/net/<link>; the native
        // ipadm tool is the reliable way to plumb the interface (our own DLPI socket code is a
        // fallback). It needs a real /dev, which the kernel mounted on /dev already.
        // Solaris 11's dlmgmtd/ipmgmtd store their datalink configuration in the SMF repository
        // and require svc.configd (repository_door at /system/volatile/repository_door); without
        // it they fail to initialize and never create their own doors. Start svc.configd on a
        // writable copy of /etc/svc/repository.db (the ISO root is read-only).
        if exists("/lib/svc/bin/svc.configd") && exists("/etc/svc/repository.db")
            && !exists("/system/volatile/repository_door") {
            let repo = std::fs::read("/etc/svc/repository.db").ok();
            let _ = std::fs::create_dir_all("/etc/svc");
            if unsafe { crate::sys::mount_tmpfs_overlay("/etc/svc") } != 0 {
                log(&format!("mount tmpfs on /etc/svc failed: {}", std::io::Error::last_os_error()));
            }
            if let Some(r) = repo { let _ = std::fs::write("/etc/svc/repository.db", r); }
            let _ = std::fs::create_dir_all("/system/volatile");
            let started: Result<u32, std::io::Error> = unsafe {
                let pid = libc::fork();
                if pid == 0 {
                    let prog = std::ffi::CString::new("/lib/svc/bin/svc.configd").unwrap();
                    let arg1 = std::ffi::CString::new("svc.configd").unwrap();
                    let arg2 = std::ffi::CString::new("-r").unwrap();
                    let arg3 = std::ffi::CString::new("/etc/svc/repository.db").unwrap();
                    let env1 = std::ffi::CString::new("PATH=/sbin:/usr/sbin:/bin:/usr/bin").unwrap();
                    let argv = [arg1.as_ptr(), arg2.as_ptr(), arg3.as_ptr(), std::ptr::null()];
                    let envp = [env1.as_ptr(), std::ptr::null()];
                    libc::chdir(b"/\0".as_ptr() as *const libc::c_char);
                    libc::execve(prog.as_ptr(), argv.as_ptr(), envp.as_ptr());
                    libc::_exit(127);
                } else if pid > 0 { Ok(pid as u32) } else { Err(std::io::Error::last_os_error()) }
            };
            match started {
                Ok(pid) => {
                    log(&format!("svc.configd started pid={}", pid));
                    for _ in 0..50 {
                        if exists("/system/volatile/repository_door") { break }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    log(&format!("repository_door={}", exists("/system/volatile/repository_door")));
                }
                Err(e) => log(&format!("svc.configd spawn failed: {}", e)),
            }
        }
        // The GLDv3 datalink layer (dld) requires the dlmgmtd daemon to have registered the
        // datalink (dld's dls_devnet_hold_by_dev() returns ENOENT without it), which is also
        // what makes opening /dev/net/<link> or /devices/...:<link> attach the MAC driver.
        if exists("/sbin/dlmgmtd") && !exists("/etc/svc/volatile/dladm/dlmgmt_door") {
            let _ = std::fs::create_dir_all("/etc/svc/volatile/dladm");
            // dlmgmtd refuses to run outside an SMF-managed service unless SMF_FMRI is set;
            // it also daemonizes (fork + setsid), so fork/exec directly with that environment.
            let logf = b"/tmp/dlmgmtd.log\0";
            let started: Result<u32, std::io::Error> = unsafe {
                let pid = libc::fork();
                if pid == 0 {
                    let fd = libc::open(logf.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644);
                    if fd >= 0 { libc::dup2(fd, 1); libc::dup2(fd, 2); }
                    let prog = std::ffi::CString::new("/sbin/dlmgmtd").unwrap();
                    let arg1 = std::ffi::CString::new("dlmgmtd").unwrap();
                    let arg2 = std::ffi::CString::new("-d").unwrap();
                    let env1 = std::ffi::CString::new("SMF_FMRI=svc:/network/datalink-management:default").unwrap();
                    let env2 = std::ffi::CString::new("PATH=/sbin:/usr/sbin:/bin:/usr/bin").unwrap();
                    let argv = [arg1.as_ptr(), arg2.as_ptr(), std::ptr::null()];
                    let envp = [env1.as_ptr(), env2.as_ptr(), std::ptr::null()];
                    libc::chdir(b"/\0".as_ptr() as *const libc::c_char);
                    libc::execve(prog.as_ptr(), argv.as_ptr(), envp.as_ptr());
                    libc::_exit(127);
                } else if pid > 0 { Ok(pid as u32) } else { Err(std::io::Error::last_os_error()) }
            };
            let mut st: libc::c_int = 0;
            match started {
                Ok(pid) => {
                    log(&format!("dlmgmtd started pid={}", pid));
                    for i in 0..40 {
                        if exists("/etc/svc/volatile/dladm/dlmgmt_door") || exists("/system/volatile/dladm/dlmgmt_door") { break }
                        if i == 20 { log("waiting for dlmgmtd door"); }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    let r = unsafe { libc::waitpid(pid as i32, &mut st as *mut libc::c_int, libc::WNOHANG) };
                    log(&format!("dlmgmtd waitpid={} st={}", r, st));
                }
                Err(e) => log(&format!("dlmgmtd spawn failed: {}", e)),
            }
            log(&format!("dlmgmtd door={} /system/volatile={} log={}", exists("/etc/svc/volatile/dladm/dlmgmt_door"), exists("/system/volatile/dladm/dlmgmt_door"), std::fs::read_to_string("/tmp/dlmgmtd.log").unwrap_or_default().replace('\n', " | ")));
        }
        // ipmgmtd owns the network configuration database and its door (/etc/svc/volatile/
        // ipadm/ipmgmt_door); ipadm(8) reports "Object not found" for every operation without it.
        let _ = std::fs::create_dir_all("/etc/ipadm");
        let _ = std::fs::create_dir_all("/etc/svc/volatile/ipadm");
        if exists("/lib/inet/ipmgmtd") && !exists("/etc/svc/volatile/ipadm/ipmgmt_door") {
            let logf = b"/tmp/ipmgmtd.log\0";
            let started: Result<u32, std::io::Error> = unsafe {
                let pid = libc::fork();
                if pid == 0 {
                    let fd = libc::open(logf.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644);
                    if fd >= 0 { libc::dup2(fd, 1); libc::dup2(fd, 2); }
                    let prog = std::ffi::CString::new("/lib/inet/ipmgmtd").unwrap();
                    let arg1 = std::ffi::CString::new("ipmgmtd").unwrap();
                    let argf = std::ffi::CString::new("-f").unwrap();
                    let env1 = std::ffi::CString::new("SMF_FMRI=svc:/network/ip-interface-management:default").unwrap();
                    let env2 = std::ffi::CString::new("PATH=/sbin:/usr/sbin:/bin:/usr/bin").unwrap();
                    let argv = [arg1.as_ptr(), argf.as_ptr(), std::ptr::null()];
                    let envp = [env1.as_ptr(), env2.as_ptr(), std::ptr::null()];
                    libc::chdir(b"/\0".as_ptr() as *const libc::c_char);
                    libc::execve(prog.as_ptr(), argv.as_ptr(), envp.as_ptr());
                    libc::_exit(127);
                } else if pid > 0 { Ok(pid as u32) } else { Err(std::io::Error::last_os_error()) }
            };
            match started {
                Ok(pid) => log(&format!("ipmgmtd started pid={}", pid)),
                Err(e) => log(&format!("ipmgmtd spawn failed: {}", e)),
            }
            for i in 0..40 {
                if exists("/etc/svc/volatile/ipadm/ipmgmt_door") || exists("/system/volatile/ipadm/ipmgmt_door") { break }
                if i == 20 { log("waiting for ipmgmtd door"); }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            log(&format!("ipmgmtd door={} /system/volatile={} log={}", exists("/etc/svc/volatile/ipadm/ipmgmt_door"), exists("/system/volatile/ipadm/ipmgmt_door"), std::fs::read_to_string("/tmp/ipmgmtd.log").unwrap_or_default().replace('\n', " | ")));
        }
        // Diagnostics: verify the name service databases are readable and resolvable (Solaris
        // ifconfig/devfsadm need getpwnam("root") + chkauthattr()).
        for p in ["/etc/passwd", "/etc/group", "/etc/nsswitch.conf", "/etc/user_attr",
                  "/etc/user_attr.d/system:core-os", "/etc/security/auth_attr.d/system:core-os"] {
            log(&format!("diag {} len={:?}", p, std::fs::read(p).map(|d| d.len()).map_err(|e| e.raw_os_error())));
        }
        unsafe {
            let name = std::ffi::CString::new("root").unwrap();
            let pw = libc::getpwnam(name.as_ptr());
            log(&format!("diag getpwnam(root) => {}", !pw.is_null()));
        }
        // illumos scratch uses virtio-net (vioif0); Solaris 11.4 has no virtio-net driver and
        // uses e1000 (e1000g0) instead.
        #[cfg(target_os = "illumos")]
        let default_iface = "vioif0";
        #[cfg(target_os = "solaris")]
        let default_iface = "e1000g0";
        let iface = crate::dhcp::detect_iface().unwrap_or_else(|| default_iface.to_string());
        log(&format!("illumos iface={}", iface));
        // Open /dev/dld first: this loads the dld (datalink) module and triggers MAC device
        // attach (vioif0), which devfs then exposes as openable under /dev/net/vioif0.
        if let Ok(c) = crate::os::cstr("/dev/dld") {
            let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR) };
            if fd >= 0 { unsafe { libc::close(fd); } }
        }
        {
            use std::os::unix::fs::MetadataExt;
            let path = format!("/dev/net/{}", iface);
            let mut md_ready = false;
            for i in 0..40 {
                if let Ok(md) = std::fs::metadata(&path) {
                    if (md.mode() & libc::S_IFMT) == libc::S_IFCHR {
                        let c = std::ffi::CString::new(path.clone()).unwrap();
                        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR) };
                        if fd >= 0 { unsafe { libc::close(fd); } md_ready = true; break; }
                    }
                }
                if let Ok(md) = std::fs::metadata(format!("/devices/pci@0,0/pci1af4,1@3:{}", iface)) {
                    if (md.mode() & libc::S_IFMT) == libc::S_IFCHR {
                        let c = std::ffi::CString::new(format!("/devices/pci@0,0/pci1af4,1@3:{}", iface)).unwrap();
                        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR) };
                        if fd >= 0 { unsafe { libc::close(fd); } md_ready = true; break; }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
                if i == 4 { log("waiting for vioif0 after /dev/dld open"); }
            }
            log(&format!("vioif0 openable={}", md_ready));
            // Diagnostics: try opening the devfs minor through the devfsadm symlink /dev/<iface>
            for p in ["/dev/vioif0", "/dev/vioif", "/dev/dld"] {
                if let Ok(c) = crate::os::cstr(p) {
                    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR) };
                    let e = std::io::Error::last_os_error();
                    log(&format!("diag open {} => fd={} err={}", p, fd, e));
                    if fd >= 0 { unsafe { libc::close(fd); } }
                }
            }
            let lsdev: Vec<String> = std::fs::read_dir("/devices/pci@0,0").map(|rd| rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
            log(&format!("ls /devices/pci@0,0 = {:?}", lsdev));
            let _ = path.as_bytes();
            for tool in ["/sbin/dladm", "/sbin/ipadm"] {
                if exists(tool) {
                    let out = std::process::Command::new(tool).args(["show-phys"]).output();
                    match &out {
                        Ok(o) => log(&format!("{} show-phys: out={} err={}", tool, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))),
                        Err(e) => log(&format!("{} failed: {}", tool, e)),
                    }
                }
            }
            // Check kernel module files needed for the network stack exist under /kernel.
            for m in ["/kernel/misc/amd64/dls", "/kernel/misc/amd64/mac", "/kernel/drv/amd64/dld",
                      "/kernel/drv/amd64/vioif", "/kernel/misc/amd64/mac_ether", "/kernel/misc/amd64/net"] {
                log(&format!("module {} exists={}", m, exists(m)));
            }
            // If devfsadm is available, run it once to populate /dev from /devices.
            if exists("/usr/sbin/devfsadm") {
                let out = std::process::Command::new("/usr/sbin/devfsadm").args(["-c", "net"]).output();
                match &out {
                    Ok(o) => log(&format!("devfsadm -c net: {:?} err={}", o.status, String::from_utf8_lossy(&o.stderr))),
                    Err(e) => log(&format!("devfsadm -c net failed: {}", e)),
                }
            }
            // Ask the kernel to load the mac/vioif/dls modules explicitly via /dev/dld + ifconfig.
            if exists("/sbin/ifconfig") {
                let out = std::process::Command::new("/sbin/ifconfig").args([&iface, "plumb"]).output();
                match &out {
                    Ok(o) => log(&format!("ifconfig plumb: {:?} stderr={}", o.status, String::from_utf8_lossy(&o.stderr))),
                    Err(e) => log(&format!("ifconfig plumb failed: {}", e)),
                }
            }
        }
        {
            use std::os::unix::fs::MetadataExt;
            for p in ["/dev/net/vioif0", "/devices/pci@0,0/pci1af4,1@3:vioif0", "/dev/dld",
                      "/devices/pseudo/dld@0:ctl", "/devices/pseudo/ip@0:ip"] {
                let c = std::ffi::CString::new(p).unwrap();
                let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR) };
                let e = std::io::Error::last_os_error();
                let md = std::fs::metadata(p).ok().map(|m| (m.mode(), m.rdev()));
                log(&format!("open {} md={:?} => fd={} errno={:?}", p, md, fd, e));
                if fd >= 0 { unsafe { libc::close(fd); } }
            }
        }
        log(&format!("/dev/dld exists={} /dev/net={:?} /dev entries={:?}",
            exists("/dev/dld"),
            std::fs::read_dir("/dev/net").ok().map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>()),
            std::fs::read_dir("/dev").ok().map(|r| r.flatten().take(40).map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>())));
        // dhcpagent is started by ipadm itself (dhcp_start_agent: execl /sbin/dhcpagent inside
        // a contract template). We must not pre-start it: a second instance fails to bind its
        // IPC port. /etc/dhcp must be writable for the agent's lease cache + duid.
        // Loopback must be plumbed/up before dhcpagent can bind its IPC socket on 127.0.0.1:4999.
        if exists("/sbin/ifconfig") {
            let _ = std::process::Command::new("/sbin/ifconfig").args(["lo0", "plumb"]).status();
            let _ = std::process::Command::new("/sbin/ifconfig").args(["lo0", "127.0.0.1", "up"]).status();
        }
        if exists("/sbin/ipadm") {
            let o = std::process::Command::new("/sbin/ipadm").args(["show-if"]).output();
            if let Ok(o) = o { log(&format!("ipadm show-if: {}", String::from_utf8_lossy(&o.stdout).replace('\n', " | "))); }
        }
        if let Ok(m) = std::fs::read_to_string("/etc/mnttab") {
            log(&format!("mnttab: {}", m.replace('\n', " | ")));
        }
        log(&format!("ls /system/contract: {:?}", std::fs::read_dir("/system/contract").map(|r| r.flatten().take(10).map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>())));
        // Solaris 11's ipadm uses "create-ip" (illumos/OmniOS also accepts "create-if"; Solaris
        // reports Unrecognized subcommand for create-if). The physical link net0 starts disabled
        // until its IP interface object exists.
        #[cfg(target_os = "solaris")]
        let create_cmd = "create-ip";
        #[cfg(not(target_os = "solaris"))]
        let create_cmd = "create-if";
        let r1 = std::process::Command::new("/sbin/ipadm").args([create_cmd, "-t", &iface]).status();
        log(&format!("ipadm {}: {:?}", create_cmd, r1));
        let o = std::process::Command::new("/sbin/ipadm").args(["show-if"]).output();
        if let Ok(o) = o { log(&format!("ipadm show-if after create: {}", String::from_utf8_lossy(&o.stdout).replace('\n', " | "))); }
        let o = std::process::Command::new("/sbin/ipadm").args(["show-addr"]).output();
        if let Ok(o) = o { log(&format!("ipadm show-addr before dhcp: {}", String::from_utf8_lossy(&o.stdout).replace('\n', " | "))); }
        let addr = format!("{}/v4", iface);
        // -w 15: wait up to 15s for the DHCP lease instead of returning immediately.
        let r2 = std::process::Command::new("/sbin/ipadm")
            .args(["create-addr", "-t", "-T", "dhcp", "-w", "15", &addr]).status();
        log(&format!("ipadm create-addr dhcp: {:?}", r2));
        let out = std::process::Command::new("/sbin/ipadm").args(["show-addr"]).output();
        match &out {
            Ok(o) => log(&format!("ipadm show-addr: {}", String::from_utf8_lossy(&o.stdout))),
            Err(e) => log(&format!("ipadm show-addr failed: {}", e)),
        }
        let ok = out.map(|o| String::from_utf8_lossy(&o.stdout).contains("10.0.2.15")).unwrap_or(false);
        if !ok {
            // The DHCP address object may still exist (disabled); use a separate static object.
            let sobj = format!("{}/fileos", iface);
            let _ = std::process::Command::new("/sbin/ipadm")
                .args(["create-addr", "-t", "-T", "static", "-a", "10.0.2.15/24", &sobj]).status();
        }
        let _ = std::process::Command::new("/sbin/route").args(["add", "default", "10.0.2.2"]).status();
        ip = Some("10.0.2.15".into());
    }
    log(&format!("network ip={:?}", ip));
    start_shell_if_requested();
    start_agent();
    // reap children forever
    #[cfg(unix)]
    loop {
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) };
        if pid < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) { continue }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    #[cfg(not(unix))]
    loop { std::thread::sleep(Duration::from_secs(60)); }
}

/// Starter mode for BSD/illumos/Solaris (called from rc script; native init is PID 1).
pub fn run_starter() -> i32 {
    let hn = std::fs::read_to_string("/etc/hostname").or_else(|_| std::fs::read_to_string("/etc/myname")).map(|s| s.trim().to_string()).unwrap_or_default();
    if !hn.is_empty() { let _ = crate::os::sethostname(&hn); }
    #[cfg(target_os = "macos")]
    {
        // Darwin (PureDarwin): configd owns DHCP on en0. Do not touch ipconfig (it fights
        // configd); wait for an IPv4 address to appear and for the slirp gateway to answer,
        // then start the agent and stay alive (we are a launchd daemon, not a PID 1).
        let mut ip: Option<String> = None;
        let reachable = || std::net::TcpStream::connect_timeout(&"10.0.2.2:47590".parse().unwrap(), Duration::from_millis(500)).is_ok();
        // Pick the first real ethernet interface (PureDarwin/installed macOS: en0; Recovery with a
        // virtio-net-pci model may enumerate differently).
        let iface = std::process::Command::new("/sbin/ifconfig").arg("-l").output().ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout).split_whitespace()
                    .find(|t| *t != "lo0" && !t.starts_with("gif") && !t.starts_with("stf")
                        && !t.starts_with("utun") && !t.starts_with("awdl") && !t.starts_with("llw")
                        && !t.starts_with("bridge") && !t.starts_with("anpi") && !t.starts_with("p2p"))
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| "en0".to_string());
        // configd normally DHCPs the interface (PureDarwin / installed macOS). In macOS Recovery
        // (rc.cdrom.sh / recoveryosd runs before configd), fall back to the static slirp address.
        for i in 0..150 {
            if let Ok(out) = std::process::Command::new("/usr/sbin/ipconfig").args(["getifaddr", &iface]).output() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() && out.status.success() {
                    ip = Some(s);
                    if reachable() { break }
                }
            }
            if i == 20 && ip.is_none() {
                let _ = std::process::Command::new("/sbin/ifconfig")
                    .args([&iface, "inet", "10.0.2.15", "netmask", "255.255.255.0", "up"]).status();
                let _ = std::process::Command::new("/sbin/route").args(["add", "default", "10.0.2.2"]).status();
                let _ = std::fs::write("/etc/resolv.conf", "nameserver 10.0.2.3\n");
                ip = Some("10.0.2.15".into());
                if reachable() { break }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        log(&format!("darwin starter: network ip={:?}", ip));
        start_agent();
        loop {
            std::thread::sleep(Duration::from_secs(5));
            unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG); }
        }
    }
    #[cfg(target_os = "windows")]
    {
        // Windows PE starter: WinPE's startnet.cmd runs `wpeinit` (PnP drivers + DHCP) before
        // us. Ensure the network is up (wpeutil InitializeNetwork), then if the slirp gateway
        // is still unreachable find the ethernet interface and set the static slirp address.
        let reachable = || std::net::TcpStream::connect_timeout(
            &"10.0.2.2:47590".parse().unwrap(), Duration::from_millis(500)).is_ok();
        let mut ok = reachable();
        if !ok {
            let _ = std::process::Command::new("wpeutil.exe").args(["InitializeNetwork"]).status();
            for _ in 0..40 {
                if reachable() { ok = true; break }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        if !ok {
            // find the interface name from `netsh interface ipv4 show interfaces`
            let ifname = std::process::Command::new("netsh.exe")
                .args(["interface", "ipv4", "show", "interfaces"])
                .output().ok()
                .and_then(|o| {
                    let txt = String::from_utf8_lossy(&o.stdout).to_string();
                    txt.lines().skip(3).find_map(|l| {
                        let toks: Vec<&str> = l.split_whitespace().collect();
                        if toks.len() >= 5 { Some(toks[3..].join(" ")) } else { None }
                    })
                })
                .unwrap_or_else(|| "Ethernet".to_string());
            log(&format!("windows starter: setting static address on {}", ifname));
            let _ = std::process::Command::new("netsh.exe").args([
                "interface", "ipv4", "set", "address", &format!("name={}", ifname),
                "source=static", "addr=10.0.2.15", "mask=255.255.255.0",
                "gateway=10.0.2.2", "gwmetric=1"]).status();
            let _ = std::process::Command::new("netsh.exe").args([
                "interface", "ipv4", "set", "dnsservers", &format!("name={}", ifname),
                "source=static", "address=10.0.2.3", "register=primary"]).status();
            for _ in 0..40 {
                if reachable() { break }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        log("windows starter: network ready");
        start_agent();
        loop { std::thread::sleep(Duration::from_secs(60)); }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
    let use_fallback = std::env::var("FILEOS_DHCP_NO_NATIVE").ok().as_deref() != Some("1");
    let ip = crate::dhcp::run(use_fallback);
    #[cfg(target_os = "redox")]
    let ip = ip.or_else(crate::dhcp::redox_wait_lease);
    #[cfg(target_os = "haiku")]
    let ip = {
        // Haiku: no net_server on the minimal scratch disk; configure the first /dev/net
        // device via ioctls and wait until the slirp gateway is reachable.
        if ip.is_none() {
            match crate::dhcp::haiku_up() {
                Ok(()) => log("haiku network up"),
                Err(e) => log(&format!("haiku network setup failed: {}", e)),
            }
        }
        ip
    };
    #[cfg(target_os = "hurd")]
    let ip = {
        // On Hurd pfinet is started by runsystem; wait until 10.0.2.2 is routable (or 20s).
        if ip.is_none() {
            let mut ok = false;
            for _ in 0..200 {
                if std::net::TcpStream::connect_timeout(
                    &"10.0.2.2:47590".parse().unwrap(), Duration::from_millis(300)).is_ok() { ok = true; break }
                std::thread::sleep(Duration::from_millis(100));
            }
            if ok { Some("10.0.2.15".to_string()) } else { None }
        } else { ip }
    };
    log(&format!("starter: network ip={:?}", ip));
    start_agent();
    #[cfg(target_os = "haiku")]
    {
        // Haiku's launch_daemon is PID 1: keep it alive (reap + periodically flush the BFS
        // write cache so init/agent logs land on disk).
        loop {
            std::thread::sleep(Duration::from_secs(1));
            crate::os::sync_all();
            unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG); }
        }
    }
    0
    }
}

/// Subcommands for tests: `userland dhcp [--no-native]`, `userland init`, `userland init --starter`.
pub fn dhcp_cmd(args: &[String]) -> i32 {
    let no_native = args.iter().any(|a| a == "--no-native");
    match crate::dhcp::run(!no_native) {
        Some(ip) => { println!("DHCP_OK {}", ip); 0 }
        None => { eprintln!("DHCP_FAIL"); 1 }
    }
}
