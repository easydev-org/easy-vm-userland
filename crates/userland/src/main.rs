#![cfg_attr(target_os = "netbsd", no_main)]
use std::ffi::CString;

fn basename(s: &str) -> &str {
    // Windows paths use '\' and executables carry ".exe"; strip both so the same multicall
    // dispatch works on Unix and Windows.
    let b = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let b = b.strip_suffix(".exe").or_else(|| b.strip_suffix(".EXE")).unwrap_or(b);
    b
}

#[cfg(target_os = "netbsd")]
static ARGV: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

#[cfg(target_os = "netbsd")]
#[no_mangle]
pub extern "C" fn main(argc: libc::c_int, argv: *const *const libc::c_char, _envp: *const *const libc::c_char) -> libc::c_int {
    // NetBSD PID1: the kernel execs init directly with a bare environment; rustc's standard
    // crt0 startup path exits before main under that condition. Entering via a plain C main
    // (no_main) works; std::env::args() is empty here, so read argv ourselves.
    let mut v = Vec::new();
    unsafe {
        for i in 0..argc.max(0) as isize {
            let p = *argv.offset(i);
            if p.is_null() { break }
            v.push(std::ffi::CStr::from_ptr(p).to_string_lossy().to_string());
        }
    }
    let _ = ARGV.set(v);
    real_main()
}

fn real_main() -> i32 {
    // Re-exec as ourselves with argv[0]="sh" when started as */sh (single binary build).
    #[cfg(target_os = "netbsd")]
    let args: Vec<String> = ARGV.get().cloned().filter(|v| !v.is_empty()).unwrap_or_else(|| std::env::args().collect());
    #[cfg(not(target_os = "netbsd"))]
    let args: Vec<String> = std::env::args().collect();
    let argv0 = if args.is_empty() { String::new() } else { basename(&args[0]).to_string() };
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();

    let code = match argv0.as_str() {
        // Haiku: the kernel starts /boot/system/servers/launch_daemon as the first userland
        // process. Our replacement is the self-written userland: bring up the network + agent.
        "launch_daemon" => fileos_userland::init::run_starter(),
        "sh" | "ash" | "bash" => fileos_userland::shell::shell_main(&rest),
        _ if argv0 == "userland" || argv0 == "fileos-userland" || argv0.starts_with("userland-") || argv0 == "fileos-init" || argv0 == "userland_host" => {
            if rest.first().map(|s| s == "shell" || s == "sh").unwrap_or(false) {
                fileos_userland::shell::shell_main(&rest[1..])
            } else if rest.first().map(|s| s == "init").unwrap_or(false) {
                if rest.iter().any(|a| a == "--starter") {
                    fileos_userland::init::run_starter()
                } else if fileos_userland::os::pid() == 1 {
                    fileos_userland::init::run_pid1()
                } else {
                    fileos_userland::init::run_starter()
                }
            } else if rest.first().map(|s| s == "dhcp").unwrap_or(false) {
                fileos_userland::init::dhcp_cmd(&rest[1..])
            } else if rest.first().map(|s| s == "initd").unwrap_or(false) {
                fileos_userland::init::run_pid1()
            } else if rest.first().map(|s| s == "list").unwrap_or(false) {
                println!("{}", fileos_userland::applets::list().join(" "));
                0
            } else if rest.first().map(|s| s == "os").unwrap_or(false) {
                println!("{}", fileos_userland::os::OS_NAME);
                0
            } else {
                // default: if invoked as `userland <applet> ...`, dispatch
                if let Some(first) = rest.first() {
                    if fileos_userland::applets::list().contains(&first.as_str()) {
                        fileos_userland::applets::run(first, &rest[1..])
                    } else {
                        fileos_userland::shell::shell_main(&rest)
                    }
                } else {
                    // no args: usage
                    eprintln!("usage: fileos-userland <applet> [args...] | sh [-c cmd] | init [--starter] | dhcp");
                    1
                }
            }
        }
        "easy-hypervisor-agent" => {
            // helper: exec agent if present (not needed normally)
            eprintln!("fileos-userland: not the agent");
            127
        }
        other if other.starts_with("/") && other.trim_start_matches("/").contains("init") => {
            if fileos_userland::os::pid() == 1 {
                fileos_userland::init::run_pid1()
            } else {
                fileos_userland::init::run_starter()
            }
        }
        "init" => {
            if rest.iter().any(|a| a == "--starter") || (fileos_userland::os::pid() != 1 && std::env::var("FILEOS_FORCE_PID1").ok().as_deref() != Some("1")) {
                fileos_userland::init::run_starter()
            } else {
                fileos_userland::init::run_pid1()
            }
        }
        other => fileos_userland::applets::run(other, &rest),
    };
    std::process::exit(code);
}

#[cfg(not(target_os = "netbsd"))]
fn main() { std::process::exit(real_main()); }

#[allow(dead_code)]
fn _unused() { let _ = CString::new(""); }
