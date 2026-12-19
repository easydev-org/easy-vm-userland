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
    let line = format!("fileos-init: {}\n", msg);
    let _ = std::fs::OpenOptions::new().create(true).append(true).open("/dev/console").and_then(|mut f| f.write_all(line.as_bytes()));
    eprint!("{}", line);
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
    unsafe { crate::sys::mount(src, tgt, fstype); }
}

fn make_dev_nodes() {
    // minimal static nodes needed before devtmpfs/devfs is available (Linux)
    mkdir("/dev");
    let nodes: &[(&str, u32, u32, u32)] = &[
        ("console", 5, 1, 0o600), ("null", 1, 3, 0o666), ("zero", 1, 5, 0o666),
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
            cmd.stdin(std::process::Stdio::null());
            cmd.stdout(std::process::Stdio::null());
            cmd.stderr(std::process::Stdio::null());
            match cmd.spawn() {
                Ok(child) => {
                    let _ = std::fs::write("/var/run/fileos-agent.pid", child.id().to_string());
                    log(&format!("agent started pid={} connect={}", child.id(), connect));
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
    #[cfg(target_os = "linux")]
    pseudo_fs_linux();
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
