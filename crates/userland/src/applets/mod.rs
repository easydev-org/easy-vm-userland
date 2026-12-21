//! Multicall applets: one binary, dispatch on argv[0] (like busybox/toybox).
//! Every applet uses only std + libc, so it compiles for all 7 targets.

use std::fs;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

// Cross-platform metadata helpers (std has no portable mode/size/uid/gid).
#[cfg(unix)]
fn md_size(m: &fs::Metadata) -> u64 { m.size() }
#[cfg(not(unix))]
fn md_size(m: &fs::Metadata) -> u64 { m.len() }
#[cfg(unix)]
fn md_mode(m: &fs::Metadata) -> u32 { m.mode() }
#[cfg(not(unix))]
fn md_mode(m: &fs::Metadata) -> u32 { if m.is_dir() { 0o755 } else { 0o644 } }
#[cfg(unix)]
fn md_uid(_m: &fs::Metadata) -> u32 { _m.uid() }
#[cfg(not(unix))]
fn md_uid(_m: &fs::Metadata) -> u32 { 0 }
#[cfg(unix)]
fn md_gid(_m: &fs::Metadata) -> u32 { _m.gid() }
#[cfg(not(unix))]
fn md_gid(_m: &fs::Metadata) -> u32 { 0 }

#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(p, fs::Permissions::from_mode(mode & 0o7777))
}
#[cfg(not(unix))]
fn set_mode(_p: &Path, _mode: u32) -> io::Result<()> { Ok(()) }

#[cfg(unix)]
fn make_symlink(src: &str, dst: &str) -> io::Result<()> { std::os::unix::fs::symlink(src, dst) }
#[cfg(not(unix))]
fn make_symlink(_src: &str, _dst: &str) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "symlink not supported"))
}

pub fn list() -> &'static [&'static str] {
    &[
        "ls", "cat", "cp", "mv", "rm", "mkdir", "rmdir", "ln", "chmod", "chown", "chgrp", "dd",
        "df", "du", "touch", "stat", "readlink", "realpath", "basename", "dirname", "echo",
        "printf", "test", "[", "true", "false", "uname", "hostname", "id", "whoami", "sleep",
        "sync", "mktemp", "tee", "head", "tail", "wc", "cut", "tr", "sort", "uniq", "find",
        "xargs", "grep", "sed", "tar", "gzip", "gunzip", "sha256sum", "md5sum", "cksum", "chroot",
        "uname", "kill", "ps", "free", "date", "mknod",
    ]
}

pub fn run(name: &str, args: &[String]) -> i32 {
    match name {
        "ls" => app_ls(args),
        "cat" => app_cat(args),
        "cp" => app_cp(args),
        "mv" => app_mv(args),
        "rm" => app_rm(args),
        "mkdir" => app_mkdir(args),
        "rmdir" => app_rmdir(args),
        "ln" => app_ln(args),
        "chmod" => app_chmod(args),
        "chown" | "chgrp" => app_chown(args, name == "chgrp"),
        "dd" => app_dd(args),
        "df" => app_df(args),
        "du" => app_du(args),
        "touch" => app_touch(args),
        "stat" => app_stat(args),
        "readlink" => app_readlink(args),
        "realpath" => app_realpath(args),
        "basename" => app_basename(args),
        "dirname" => app_dirname(args),
        "echo" => app_echo(args),
        "printf" => app_printf(args),
        "test" | "[" => app_test(args),
        "true" => 0,
        "false" => 1,
        "uname" => app_uname(args),
        "hostname" => app_hostname(args),
        "id" => app_id(args),
        "whoami" => app_whoami(args),
        "sleep" => app_sleep(args),
        "sync" => { crate::os::sync_all(); 0 }
        "mktemp" => app_mktemp(args),
        "tee" => app_tee(args),
        "head" => app_head(args),
        "tail" => app_tail(args),
        "wc" => app_wc(args),
        "cut" => app_cut(args),
        "tr" => app_tr(args),
        "sort" => app_sort(args),
        "uniq" => app_uniq(args),
        "find" => app_find(args),
        "xargs" => app_xargs(args),
        "grep" => app_grep(args),
        "sed" => crate::shell::sed_script(args),
        "tar" => app_tar(args),
        "gzip" | "gunzip" => app_gzip(args, name == "gunzip"),
        "sha256sum" | "md5sum" => app_sum(args, name),
        "cksum" => app_cksum(args),
        "chroot" => app_chroot(args),
        "kill" => app_kill(args),
        "ps" => app_ps(args),
        "free" => app_free(args),
        "date" => app_date(args),
        "mknod" => app_mknod(args),
        _ => {
            eprintln!("{}: applet not found", name);
            127
        }
    }
}

fn err<T>(msg: &str, code: i32) -> T {
    eprintln!("{}", msg);
    std::process::exit(code)
}

fn app_ls(args: &[String]) -> i32 {
    let mut long = false;
    let mut all = false;
    let mut paths: Vec<String> = Vec::new();
    for a in args {
        match a.as_str() {
            "-l" => long = true,
            "-a" => all = true,
            "-la" | "-al" => { long = true; all = true }
            "-1" => {}
            _ if a.starts_with('-') && a.len() > 1 => {
                for ch in a[1..].chars() {
                    if ch == 'l' { long = true }
                    if ch == 'a' { all = true }
                }
            }
            _ => paths.push(a.clone()),
        }
    }
    if paths.is_empty() { paths.push(".".into()); }
    let mut rc = 0;
    for p in &paths {
        let md = fs::symlink_metadata(p);
        let md = match md { Ok(m) => m, Err(e) => { eprintln!("ls: {}: {}", p, e); rc = 1; continue; } };
        if md.is_dir() {
            let mut ents: Vec<_> = match fs::read_dir(p) { Ok(r) => r.filter_map(|e| e.ok()).collect(), Err(e) => { eprintln!("ls: {}: {}", p, e); rc = 1; continue; } };
            ents.sort_by_key(|e| e.file_name());
            for e in ents {
                let name = e.file_name().to_string_lossy().to_string();
                if !all && name.starts_with('.') { continue; }
                if long {
                    let m = match fs::symlink_metadata(e.path()) { Ok(m) => m, Err(_) => continue };
                    let ft = if m.file_type().is_dir() { 'd' } else if m.file_type().is_symlink() { 'l' } else { '-' };
                    println!("{} {:>8} {:>8} {:>8} {}", ft, md_mode(&m) & 0o7777, md_uid(&m), md_size(&m), name);
                } else {
                    println!("{}", name);
                }
            }
        } else {
            println!("{}", p);
        }
    }
    0
}

fn read_or_stdin(args: &[String]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    if args.is_empty() {
        let mut b = Vec::new();
        let _ = io::stdin().read_to_end(&mut b);
        out.push(("-".into(), b));
    } else {
        for a in args {
            if a == "-" {
                let mut b = Vec::new();
                let _ = io::stdin().read_to_end(&mut b);
                out.push(("-".into(), b));
            } else {
                match fs::read(a) { Ok(b) => out.push((a.clone(), b)), Err(e) => eprintln!("{}: {}: {}", "cat", a, e) }
            }
        }
    }
    out
}

fn app_cat(args: &[String]) -> i32 {
    let mut rc = 0;
    for (name, b) in read_or_stdin(args) {
        if io::stdout().write_all(&b).is_err() { rc = 1 }
        let _ = name;
    }
    rc
}

fn cp_one(src: &str, dst: &str, recurse: bool) -> io::Result<()> {
    let md = fs::symlink_metadata(src)?;
    if md.is_dir() {
        if !recurse { return Err(io::Error::new(io::ErrorKind::InvalidInput, "is a directory")); }
        fs::create_dir_all(dst)?;
        for e in fs::read_dir(src)? {
            let e = e?;
            let n = e.file_name().to_string_lossy().to_string();
            let d = Path::new(dst).join(&n);
            cp_one(&e.path().to_string_lossy(), &d.to_string_lossy(), true)?;
        }
        return Ok(());
    }
    if md.file_type().is_symlink() {
        let t = fs::read_link(src)?;
        let _ = fs::remove_file(dst);
        make_symlink(&t.to_string_lossy(), dst)?;
        return Ok(());
    }
    let data = fs::read(src)?;
    fs::write(dst, &data)?;
    let _ = set_mode(Path::new(dst), md_mode(&md));
    Ok(())
}

fn app_cp(args: &[String]) -> i32 {
    let mut recurse = false;
    let mut rest: Vec<String> = Vec::new();
    for a in args {
        if a.starts_with('-') {
            if a.contains('r') || a.contains('R') { recurse = true }
        } else { rest.push(a.clone()) }
    }
    if rest.len() < 2 { return err("cp: missing operand", 1); }
    let dst = rest.last().unwrap().clone();
    let dst_is_dir = Path::new(&dst).is_dir();
    let mut rc = 0;
    for s in &rest[..rest.len() - 1] {
        let d = if dst_is_dir {
            let n = Path::new(s).file_name().unwrap_or_default().to_string_lossy().to_string();
            Path::new(&dst).join(n).to_string_lossy().to_string()
        } else { dst.clone() };
        if let Err(e) = cp_one(s, &d, recurse) { eprintln!("cp: {} -> {}: {}", s, d, e); rc = 1 }
    }
    rc
}

fn app_mv(args: &[String]) -> i32 {
    if args.len() < 2 { return err("mv: missing operand", 1); }
    let dst = &args[args.len() - 1];
    let dst_is_dir = Path::new(dst).is_dir();
    let mut rc = 0;
    for s in &args[..args.len() - 1] {
        let d = if dst_is_dir {
            let n = Path::new(s).file_name().unwrap_or_default().to_string_lossy().to_string();
            Path::new(dst).join(n).to_string_lossy().to_string()
        } else { dst.clone() };
        if fs::rename(s, &d).is_err() {
            if cp_one(s, &d, false).is_ok() { let _ = fs::remove_file(s); } else { eprintln!("mv: {} -> {} failed", s, d); rc = 1 }
        }
    }
    rc
}

fn app_rm(args: &[String]) -> i32 {
    let mut recurse = false;
    let mut force = false;
    let mut rest = Vec::new();
    for a in args {
        if a.starts_with('-') {
            if a.contains('r') || a.contains('R') { recurse = true }
            if a.contains('f') { force = true }
        } else { rest.push(a.clone()) }
    }
    let mut rc = 0;
    for p in rest {
        let md = fs::symlink_metadata(&p);
        match md {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
                let r = if recurse { fs::remove_dir_all(&p) } else { fs::remove_dir(&p) };
                if let Err(e) = r { if !force { eprintln!("rm: {}: {}", p, e); rc = 1 } }
            }
            Ok(_) => { if let Err(e) = fs::remove_file(&p) { if !force { eprintln!("rm: {}: {}", p, e); rc = 1 } } }
            Err(e) => { if !force { eprintln!("rm: {}: {}", p, e); rc = 1 } }
        }
    }
    rc
}

fn app_mkdir(args: &[String]) -> i32 {
    let mut parents = false;
    let mut rest = Vec::new();
    for a in args {
        if a == "-p" { parents = true } else if !a.starts_with('-') { rest.push(a.clone()) }
    }
    let mut rc = 0;
    for p in rest {
        let r = if parents { fs::create_dir_all(&p) } else { fs::create_dir(&p) };
        if let Err(e) = r { eprintln!("mkdir: {}: {}", p, e); rc = 1 }
    }
    rc
}

fn app_rmdir(args: &[String]) -> i32 {
    let mut rc = 0;
    for p in args { if let Err(e) = fs::remove_dir(p) { eprintln!("rmdir: {}: {}", p, e); rc = 1 } }
    rc
}

fn app_ln(args: &[String]) -> i32 {
    let mut sym = false;
    let mut force = false;
    let mut rest = Vec::new();
    for a in args {
        if a == "-s" { sym = true } else if a == "-f" { force = true } else if !a.starts_with('-') { rest.push(a.clone()) }
    }
    if rest.len() < 2 { return err("ln: missing operand", 1); }
    let src = &rest[0];
    let mut dst = rest[1].clone();
    if Path::new(&dst).is_dir() {
        let n = Path::new(src).file_name().unwrap_or_default().to_string_lossy().to_string();
        dst = Path::new(&dst).join(n).to_string_lossy().to_string();
    }
    if force { let _ = fs::remove_file(&dst); }
    let r = if sym { make_symlink(src, &dst) } else { fs::hard_link(src, &dst) };
    if let Err(e) = r { eprintln!("ln: {} -> {}: {}", src, dst, e); return 1 }
    0
}

fn app_chmod(args: &[String]) -> i32 {
    if args.len() < 2 { return err("chmod: missing operand", 1); }
    let mut mode_str = args[0].clone();
    let mut recursive = false;
    let mut idx = 0;
    if mode_str.starts_with('-') && mode_str.contains('R') { recursive = true; idx = 1; mode_str = args[1].clone(); }
    let mode = match u32::from_str_radix(mode_str.trim_start_matches('0'), 8) { Ok(m) => m, Err(_) => return err("chmod: bad mode", 1) };
    fn set(p: &Path, mode: u32, recursive: bool) -> io::Result<()> {
        let md = fs::symlink_metadata(p)?;
        if md.is_dir() && recursive {
            for e in fs::read_dir(p)? { set(&e?.path(), mode, true)?; }
        }
        if !md.file_type().is_symlink() {
            set_mode(p, mode)?;
        }
        Ok(())
    }
    let mut rc = 0;
    for p in &args[idx + 1..] {
        if let Err(e) = set(Path::new(p), mode, recursive) { eprintln!("chmod: {}: {}", p, e); rc = 1 }
    }
    rc
}

#[cfg(not(unix))]
fn app_chown(args: &[String], _group_only: bool) -> i32 {
    // Windows has no POSIX ownership; accept and succeed (no-op) so scripts keep working.
    if args.len() < 2 { return err("chown: missing operand", 1); }
    0
}

#[cfg(unix)]
fn app_chown(args: &[String], group_only: bool) -> i32 {
    if args.len() < 2 { return err("chown: missing operand", 1); }
    let spec = &args[0];
    let parts: Vec<&str> = spec.split(':').collect();
    let uid: Option<u32> = if parts[0].is_empty() { None } else { parts[0].parse().ok() };
    let gid: Option<u32> = if parts.len() > 1 && !parts[1].is_empty() { parts[1].parse().ok() } else { None };
    let mut rc = 0;
    for p in &args[1..] {
        let cp = match crate::os::cstr(p) { Ok(c) => c, Err(_) => continue };
        let u = if group_only { u32::MAX } else { uid.unwrap_or(u32::MAX) };
        let g = if group_only { uid } else { gid };
        let gv = g.unwrap_or(u32::MAX);
        let r = unsafe { libc::chown(cp.as_ptr(), u, gv) };
        if r != 0 { eprintln!("chown: {}: {}", p, io::Error::last_os_error()); rc = 1 }
    }
    rc
}

fn app_dd(args: &[String]) -> i32 {
    let mut if_: Option<String> = None;
    let mut of_: Option<String> = None;
    let mut bs: usize = 512;
    let mut count: Option<u64> = None;
    let mut skip: u64 = 0;
    for a in args {
        if let Some(v) = a.strip_prefix("if=") { if_ = Some(v.into()) }
        else if let Some(v) = a.strip_prefix("of=") { of_ = Some(v.into()) }
        else if let Some(v) = a.strip_prefix("bs=") { bs = parse_size(v).unwrap_or(512) }
        else if let Some(v) = a.strip_prefix("count=") { count = v.parse().ok() }
        else if let Some(v) = a.strip_prefix("skip=") { skip = v.parse().unwrap_or(0) }
    }
    let mut data = Vec::new();
    match &if_ {
        Some(p) => match fs::File::open(p) { Ok(mut f) => { let _ = f.read_to_end(&mut data); } Err(e) => { eprintln!("dd: {}: {}", p, e); return 1 } }
        None => { let _ = io::stdin().read_to_end(&mut data); }
    }
    let start = (skip as usize).saturating_mul(bs).min(data.len());
    let mut end = data.len();
    if let Some(c) = count { end = (start + c as usize * bs).min(data.len()); }
    let slice = &data[start..end];
    match &of_ {
        Some(p) => match fs::OpenOptions::new().create(true).write(true).truncate(true).open(p) {
            Ok(mut f) => { if let Err(e) = f.write_all(slice) { eprintln!("dd: {}: {}", p, e); return 1 } }
            Err(e) => { eprintln!("dd: {}: {}", p, e); return 1 }
        },
        None => { let _ = io::stdout().write_all(slice); }
    }
    0
}

fn parse_size(s: &str) -> Option<usize> {
    let s = s.trim();
    let (num, mul) = if let Some(n) = s.strip_suffix('M') { (n, 1048576usize) }
        else if let Some(n) = s.strip_suffix('K') { (n, 1024) }
        else if let Some(n) = s.strip_suffix('G') { (n, 1073741824) }
        else if let Some(n) = s.strip_suffix('m') { (n, 1048576) }
        else if let Some(n) = s.strip_suffix('k') { (n, 1024) }
        else { (s, 1) };
    num.parse::<usize>().ok().map(|v| v * mul)
}

fn app_df(_args: &[String]) -> i32 {
    println!("Filesystem 1K-blocks Used Available Use% Mounted on");
    #[cfg(unix)]
    {
        // statvfs(2) on "/"
        let c = match crate::os::cstr("/") { Ok(c) => c, Err(_) => return 1 };
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
        if r == 0 {
            let bs = st.f_frsize as u64;
            let total = st.f_blocks as u64 * bs / 1024;
            let avail = st.f_bavail as u64 * bs / 1024;
            let used = total.saturating_sub(avail);
            let pct = if total > 0 { used * 100 / total } else { 0 };
            println!("root {} {} {} {}% /", total, used, avail, pct);
        }
    }
    #[cfg(not(unix))]
    {
        println!("root 0 0 0 0% /");
    }
    0
}

fn du_walk(p: &Path, total: &mut u64, maxdepth: i32, depth: i32) {
    if let Ok(md) = fs::symlink_metadata(p) {
        if md.is_dir() {
            if let Ok(rd) = fs::read_dir(p) {
                let mut sz = 0u64;
                for e in rd.flatten() {
                    let ep = e.path();
                    if let Ok(m) = fs::symlink_metadata(&ep) {
                        if m.is_dir() {
                            if maxdepth < 0 || depth < maxdepth { du_walk(&ep, total, maxdepth, depth + 1); }
                        } else { sz += md_size(&m); }
                    }
                }
                *total += sz;
                if maxdepth < 0 || depth <= maxdepth { println!("{}\t{}", sz / 1024, p.display()); }
            }
        } else { *total += md_size(&md); }
    }
}

fn app_du(args: &[String]) -> i32 {
    let mut maxdepth = -1;
    let mut paths = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-d" && i + 1 < args.len() { maxdepth = args[i + 1].parse().unwrap_or(-1); i += 2; continue; }
        if args[i].starts_with('-') { i += 1; continue; }
        paths.push(args[i].clone()); i += 1;
    }
    if paths.is_empty() { paths.push(".".into()); }
    let mut total = 0u64;
    for p in &paths { du_walk(Path::new(p), &mut total, maxdepth, 0); }
    if maxdepth < 0 { println!("{}\ttotal", total / 1024); }
    0
}

fn app_touch(args: &[String]) -> i32 {
    let mut rc = 0;
    for p in args {
        if !p.starts_with('-') {
            if !Path::new(p).exists() {
                if let Err(e) = fs::File::create(p) { eprintln!("touch: {}: {}", p, e); rc = 1 }
            } else {
                // could utimes, skip
            }
        }
    }
    rc
}

fn app_stat(args: &[String]) -> i32 {
    let mut fmt: Option<String> = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-c" && i + 1 < args.len() { fmt = Some(args[i + 1].clone()); i += 2; continue; }
        if args[i] == "-L" { i += 1; continue; }
        rest.push(args[i].clone()); i += 1;
    }
    for p in rest {
        let m = if fmt.is_some() { fs::metadata(&p) } else { fs::symlink_metadata(&p) };
        match m {
            Ok(md) => {
                if let Some(f) = &fmt {
                    let s = f.replace("%s", &md_size(&md).to_string())
                        .replace("%a", &format!("{:o}", md_mode(&md) & 0o7777))
                        .replace("%u", &md_uid(&md).to_string())
                        .replace("%g", &md_gid(&md).to_string())
                        .replace("%n", &p);
                    println!("{}", s);
                } else {
                    println!("  File: {}\n  Size: {}\n  Mode: {:o}\n  Uid: {} Gid: {}", p, md_size(&md), md_mode(&md), md_uid(&md), md_gid(&md));
                }
            }
            Err(e) => { eprintln!("stat: {}: {}", p, e); return 1 }
        }
    }
    0
}

fn app_readlink(args: &[String]) -> i32 {
    for p in args { if p.starts_with('-') { continue } match fs::read_link(p) { Ok(t) => println!("{}", t.display()), Err(e) => { eprintln!("readlink: {}: {}", p, e); return 1 } } }
    0
}

fn app_realpath(args: &[String]) -> i32 {
    for p in args { if p.starts_with('-') { continue } match fs::canonicalize(p) { Ok(t) => println!("{}", t.display()), Err(e) => { eprintln!("realpath: {}: {}", p, e); return 1 } } }
    0
}

fn app_basename(args: &[String]) -> i32 {
    if args.is_empty() { return 1 }
    let p = Path::new(&args[0]);
    println!("{}", p.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default());
    0
}

fn app_dirname(args: &[String]) -> i32 {
    if args.is_empty() { return 1 }
    let p = Path::new(&args[0]);
    println!("{}", p.parent().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| "/".into()));
    0
}

fn app_echo(args: &[String]) -> i32 {
    let mut nl = true;
    let mut start = 0;
    if args.first().map(|s| s == "-n").unwrap_or(false) { nl = false; start = 1 }
    let line = args[start..].join(" ");
    if nl { println!("{}", line) } else { print!("{}", line) }
    0
}

fn app_printf(args: &[String]) -> i32 {
    if args.is_empty() { return 1 }
    let fmt = &args[0];
    let mut out = String::new();
    let mut ai = 1;
    let bytes: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] { 'n' => out.push('\n'), 't' => out.push('\t'), '\\' => out.push('\\'), c => out.push(c) }
            i += 1;
            continue;
        }
        if bytes[i] == '%' && i + 1 < bytes.len() {
            let c = bytes[i + 1];
            let v = args.get(ai).cloned().unwrap_or_default();
            ai += 1;
            match c { 's' => out.push_str(&v), 'd' => out.push_str(&v.parse::<i64>().unwrap_or(0).to_string()), '%' => out.push('%'), _ => {} }
            i += 2;
            continue;
        }
        out.push(bytes[i]); i += 1;
    }
    print!("{}", out);
    0
}

fn app_test(args: &[String]) -> i32 {
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).filter(|s| *s != "]").collect();
    let res = eval_test(&a);
    if res { 0 } else { 1 }
}

fn eval_test(a: &[&str]) -> bool {
    if a.is_empty() { return false }
    if a.len() == 1 { return !a[0].is_empty() }
    if a.len() == 2 {
        return match a[0] {
            "-f" => Path::new(a[1]).is_file(),
            "-d" => Path::new(a[1]).is_dir(),
            "-e" => Path::new(a[1]).exists(),
            "-s" => fs::metadata(a[1]).map(|m| md_size(&m) > 0).unwrap_or(false),
            "-r" | "-w" | "-x" => Path::new(a[1]).exists(),
            "-n" => !a[1].is_empty(),
            "-z" => a[1].is_empty(),
            "-L" | "-h" => fs::symlink_metadata(a[1]).map(|m| m.file_type().is_symlink()).unwrap_or(false),
            _ => false,
        };
    }
    if a.len() == 3 {
        if a[0] == "!" { return !eval_test(&a[1..]); }
        return match a[1] {
            "=" | "==" => a[0] == a[2],
            "!=" => a[0] != a[2],
            "-eq" => a[0].parse::<i64>().ok() == a[2].parse::<i64>().ok(),
            "-ne" => a[0].parse::<i64>().ok() != a[2].parse::<i64>().ok(),
            "-lt" => a[0].parse::<i64>().unwrap_or(0) < a[2].parse::<i64>().unwrap_or(0),
            "-gt" => a[0].parse::<i64>().unwrap_or(0) > a[2].parse::<i64>().unwrap_or(0),
            "-le" => a[0].parse::<i64>().unwrap_or(0) <= a[2].parse::<i64>().unwrap_or(0),
            "-ge" => a[0].parse::<i64>().unwrap_or(0) >= a[2].parse::<i64>().unwrap_or(0),
            _ => false,
        };
    }
    if a.len() == 4 && a[1] == "-a" { return eval_test(&a[..1]) && eval_test(&a[2..]); }
    if a.len() == 4 && a[1] == "-o" { return eval_test(&a[..1]) || eval_test(&a[2..]); }
    false
}

fn app_uname(args: &[String]) -> i32 {
    let mut all = args.is_empty();
    let mut fields = Vec::new();
    for a in args { if a == "-a" { all = true } else { for c in a.trim_start_matches('-').chars() { fields.push(c) } } }
    #[cfg(unix)]
    let (sysname, node, rel, ver, mach) = {
        let mut uts: libc::utsname = unsafe { std::mem::zeroed() };
        unsafe { libc::uname(&mut uts) };
        let s = |x: &[libc::c_char]| -> String {
            let bytes: Vec<u8> = x.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
            String::from_utf8_lossy(&bytes).to_string()
        };
        (s(&uts.sysname), s(&uts.nodename), s(&uts.release), s(&uts.version), s(&uts.machine))
    };
    #[cfg(not(unix))]
    let (sysname, node, rel, ver, mach) = (
        "Windows".to_string(), crate::os::hostname(), "10.0".to_string(),
        "FileOS Windows PE".to_string(), "x86_64".to_string());
    if all || fields.contains(&'s') { print!("{} ", sysname) }
    if all || fields.contains(&'n') { print!("{} ", node) }
    if all || fields.contains(&'r') { print!("{} ", rel) }
    if all || fields.contains(&'v') { print!("{} ", ver) }
    if all || fields.contains(&'m') { print!("{}", mach) }
    println!();
    0
}

fn app_hostname(args: &[String]) -> i32 {
    if args.is_empty() { println!("{}", crate::os::hostname()); return 0 }
    if let Err(e) = crate::os::sethostname(&args[0]) { eprintln!("hostname: {}", e); return 1 }
    0
}

#[cfg(unix)]
fn app_id(_args: &[String]) -> i32 {
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    println!("uid={} gid={}", uid, gid);
    0
}
#[cfg(not(unix))]
fn app_id(_args: &[String]) -> i32 { println!("uid=0 gid=0"); 0 }

#[cfg(unix)]
fn app_whoami(_args: &[String]) -> i32 {
    let uid = unsafe { libc::getuid() };
    println!("{}", if uid == 0 { "root" } else { "user" });
    0
}
#[cfg(not(unix))]
fn app_whoami(_args: &[String]) -> i32 { println!("root"); 0 }

fn app_sleep(args: &[String]) -> i32 {
    let secs: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    std::thread::sleep(std::time::Duration::from_secs_f64(secs));
    0
}

fn app_mktemp(args: &[String]) -> i32 {
    let tmpl = args.iter().find(|a| !a.starts_with('-')).cloned().unwrap_or_else(|| "/tmp/tmp.XXXXXX".into());
    let pid = std::process::id();
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let p = if tmpl.contains("XXXXXX") { tmpl.replace("XXXXXX", &format!("{:x}{:x}", pid, n & 0xffff)) } else { format!("{}.{}", tmpl, pid) };
    match fs::OpenOptions::new().create_new(true).write(true).open(&p) { Ok(_) => { println!("{}", p); 0 } Err(e) => { eprintln!("mktemp: {}", e); 1 } }
}

fn app_tee(args: &[String]) -> i32 {
    let mut append = false;
    let mut files = Vec::new();
    for a in args { if a == "-a" { append = true } else { files.push(a.clone()) } }
    let mut data = Vec::new();
    let _ = io::stdin().read_to_end(&mut data);
    let _ = io::stdout().write_all(&data);
    for f in files {
        let mut o = fs::OpenOptions::new(); o.create(true).write(true);
        if append { o.append(true); } else { o.truncate(true); }
        if let Ok(mut fh) = o.open(&f) { let _ = fh.write_all(&data); }
    }
    0
}

fn get_text(args: &[String]) -> (Vec<String>, Vec<u8>) {
    let mut files = Vec::new();
    for a in args { if !a.starts_with('-') || a == "-" { files.push(a.clone()) } }
    let mut data = Vec::new();
    if files.is_empty() || (files.len() == 1 && files[0] == "-") {
        let _ = io::stdin().read_to_end(&mut data);
    } else {
        for f in &files { if let Ok(b) = fs::read(f) { data.extend_from_slice(&b) } else { eprintln!("{}: {}", "read", f) } }
    }
    (files, data)
}

fn app_head(args: &[String]) -> i32 {
    let mut n = 10usize;
    let mut i = 0;
    while i < args.len() { if args[i] == "-n" && i + 1 < args.len() { n = args[i + 1].parse().unwrap_or(10); i += 2; continue } if let Some(v) = args[i].strip_prefix('-') { if let Ok(x) = v.parse() { n = x } } i += 1; }
    let (_, data) = get_text(args);
    let text = String::from_utf8_lossy(&data);
    for l in text.lines().take(n) { println!("{}", l) }
    0
}

fn app_tail(args: &[String]) -> i32 {
    let mut n = 10usize;
    let mut i = 0;
    while i < args.len() { if args[i] == "-n" && i + 1 < args.len() { n = args[i + 1].parse().unwrap_or(10); i += 2; continue } if let Some(v) = args[i].strip_prefix('-') { if let Ok(x) = v.parse() { n = x } } i += 1; }
    let (_, data) = get_text(args);
    let text = String::from_utf8_lossy(&data);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    for l in &lines[start..] { println!("{}", l) }
    0
}

fn app_wc(args: &[String]) -> i32 {
    let mut show_l = false; let mut show_w = false; let mut show_c = false; let mut files = Vec::new();
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() { match c { 'l' => show_l = true, 'w' => show_w = true, 'c' | 'm' => show_c = true, _ => {} } }
        } else { files.push(a.clone()) }
    }
    let any = show_l || show_w || show_c;
    if !any { show_l = true; show_w = true; show_c = true; }
    let (_, data) = get_text(&files);
    let text = String::from_utf8_lossy(&data);
    let lines = text.lines().count();
    let words = text.split_whitespace().count();
    let mut parts = Vec::new();
    if show_l { parts.push(lines.to_string()); }
    if show_w { parts.push(words.to_string()); }
    if show_c { parts.push(data.len().to_string()); }
    if files.len() == 1 { println!("{} {}", parts.join(" "), files[0]); }
    else { println!("{}", parts.join(" ")); }
    0
}

fn app_cut(args: &[String]) -> i32 {
    let mut delim = '\t';
    let mut fields: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-d" && i + 1 < args.len() { delim = args[i + 1].chars().next().unwrap_or('\t'); i += 2; continue }
        if args[i] == "-f" && i + 1 < args.len() { for p in args[i + 1].split(',') { if let Ok(x) = p.parse() { fields.push(x) } } i += 2; continue }
        i += 1;
    }
    let (_, data) = get_text(args);
    for line in String::from_utf8_lossy(&data).lines() {
        let parts: Vec<&str> = line.split(delim).collect();
        let sel: Vec<&str> = fields.iter().filter_map(|&n| parts.get(n.saturating_sub(1)).copied()).collect();
        println!("{}", sel.join(&delim.to_string()));
    }
    0
}

fn app_tr(args: &[String]) -> i32 {
    if args.len() < 2 { return 1 }
    let (_, data) = get_text(args);
    let text = String::from_utf8_lossy(&data);
    let out: String = text.chars().map(|c| if args[0].contains(c) { args[1].chars().next().unwrap_or(c) } else { c }).collect();
    print!("{}", out);
    0
}

fn app_sort(args: &[String]) -> i32 {
    let (_, data) = get_text(args);
    let mut lines: Vec<String> = String::from_utf8_lossy(&data).lines().map(|s| s.to_string()).collect();
    if args.iter().any(|a| a == "-r") { lines.sort(); lines.reverse(); } else { lines.sort(); }
    for l in lines { println!("{}", l) }
    0
}

fn app_uniq(args: &[String]) -> i32 {
    let (_, data) = get_text(args);
    let mut last: Option<String> = None;
    for l in String::from_utf8_lossy(&data).lines() {
        if last.as_deref() != Some(l) { println!("{}", l); last = Some(l.to_string()) }
    }
    0
}

fn app_find(args: &[String]) -> i32 {
    let mut root = ".".to_string();
    let mut i = 0;
    if !args.is_empty() && !args[0].starts_with('-') { root = args[0].clone(); i = 1; }
    let mut name_pat: Option<String> = None;
    let mut maxdepth: Option<usize> = None;
    let mut type_f: Option<char> = None;
    let mut print0 = false;
    while i < args.len() {
        match args[i].as_str() {
            "-name" if i + 1 < args.len() => { name_pat = Some(args[i + 1].clone()); i += 2; }
            "-maxdepth" if i + 1 < args.len() => { maxdepth = args[i + 1].parse().ok(); i += 2; }
            "-type" if i + 1 < args.len() => { type_f = args[i + 1].chars().next(); i += 2; }
            "-print0" => { print0 = true; i += 1; }
            _ => { i += 1; }
        }
    }
    let glob_match = |name: &str, pat: &str| -> bool {
        // simple * and ? matcher
        fn m(s: &[u8], p: &[u8]) -> bool {
            if p.is_empty() { return s.is_empty() }
            match p[0] {
                b'*' => m(s, &p[1..]) || (!s.is_empty() && m(&s[1..], p)),
                b'?' => !s.is_empty() && m(&s[1..], &p[1..]),
                c => !s.is_empty() && s[0] == c && m(&s[1..], &p[1..]),
            }
        }
        m(name.as_bytes(), pat.as_bytes())
    };
    fn walk(dir: &Path, depth: usize, maxdepth: Option<usize>, name_pat: &Option<String>, type_f: Option<char>, print0: bool, glob: &dyn Fn(&str, &str) -> bool) {
        let name = dir.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| dir.to_string_lossy().to_string());
        let md = fs::symlink_metadata(dir);
        let isdir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let ok_type = match type_f { Some('f') => !isdir, Some('d') => isdir, Some('l') => md.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false), _ => true };
        let ok_name = name_pat.as_ref().map(|p| glob(&name, p)).unwrap_or(true);
        if ok_type && ok_name {
            if print0 { print!("{}\0", dir.display()) } else { println!("{}", dir.display()) }
        }
        if isdir && maxdepth.map(|m| depth < m).unwrap_or(true) {
            if let Ok(rd) = fs::read_dir(dir) {
                let mut ents: Vec<_> = rd.flatten().collect();
                ents.sort_by_key(|e| e.file_name());
                for e in ents { walk(&e.path(), depth + 1, maxdepth, name_pat, type_f, print0, glob) }
            }
        }
    }
    walk(Path::new(&root), 0, maxdepth, &name_pat, type_f, print0, &glob_match);
    0
}

fn app_xargs(args: &[String]) -> i32 {
    let mut data = Vec::new();
    let _ = io::stdin().read_to_end(&mut data);
    let lossy = String::from_utf8_lossy(&data).to_string();
    let items: Vec<&str> = lossy.split_whitespace().collect();
    if args.is_empty() { return 0 }
    let mut rc = 0;
    for chunk in items.chunks(1) {
        for it in chunk {
            let mut argv: Vec<String> = args.to_vec();
            argv.push(it.to_string());
            match crate::os::fork_exec(&argv) { Ok(c) => if c != 0 { rc = c }, Err(e) => { eprintln!("xargs: {}", e); rc = 1 } }
        }
    }
    rc
}

fn app_grep(args: &[String]) -> i32 {
    let mut pat: Option<String> = None;
    let mut files = Vec::new();
    let mut invert = false;
    let mut ignore = false;
    let mut count_only = false;
    let mut fixed = false;
    let mut quiet = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c { 'v' => invert = true, 'i' => ignore = true, 'c' => count_only = true, 'F' => fixed = true, 'q' => quiet = true, _ => {} }
            }
            i += 1; continue;
        }
        if pat.is_none() { pat = Some(a.clone()); } else { files.push(a.clone()) }
        i += 1;
    }
    let pat = match pat { Some(p) => p, None => return 2 };
    let (_, data) = get_text(&files);
    let text = String::from_utf8_lossy(&data);
    let mut cnt = 0;
    let mut out = String::new();
    for line in text.lines() {
        let hit = if fixed {
            if ignore { line.to_lowercase().contains(&pat.to_lowercase()) } else { line.contains(&pat) }
        } else {
            crate::shell::regex_match(line, &pat, ignore)
        };
        let hit = if invert { !hit } else { hit };
        if hit { cnt += 1; if !quiet && !count_only { out.push_str(line); out.push('\n') } }
    }
    if count_only { println!("{}", cnt) } else if !quiet { print!("{}", out) }
    if cnt > 0 { 0 } else { 1 }
}

// ---- tar (ustar create/extract) ----
fn tar_header(name: &str, size: u64, mode: u32, typ: u8) -> [u8; 512] {
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], off: usize, s: &[u8]| { let n = s.len().min(100); h[off..off + n].copy_from_slice(&s[..n]) };
    put(&mut h, 0, name.as_bytes());
    put(&mut h, 100, format!("{:07o}\0", mode & 0o7777).as_bytes());
    put(&mut h, 108, b"0000000\0");
    put(&mut h, 116, b"0000000\0");
    put(&mut h, 124, format!("{:011o}\0", size).as_bytes());
    put(&mut h, 136, b"00000000000\0");
    h[148..156].copy_from_slice(b"        ");
    h[156] = typ;
    put(&mut h, 257, b"ustar\0");
    put(&mut h, 263, b"00");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    put(&mut h, 148, format!("{:06o}\0 ", sum).as_bytes());
    h
}

fn tar_walk(base: &Path, dir: &Path, out: &mut Vec<u8>) -> io::Result<()> {
    let mut ents: Vec<_> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    ents.sort_by_key(|e| e.file_name());
    for e in ents {
        let p = e.path();
        let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().to_string();
        let md = fs::symlink_metadata(&p)?;
        if md.is_dir() {
            out.extend_from_slice(&tar_header(&(rel.clone() + "/"), 0, md_mode(&md), b'5'));
            tar_walk(base, &p, out)?;
        } else if md.file_type().is_symlink() {
            let t = fs::read_link(&p)?;
            let mut h = tar_header(&rel, 0, md_mode(&md), b'2');
            let ts = t.to_string_lossy();
            let tb = ts.as_bytes();
            h[157..157 + tb.len().min(100)].copy_from_slice(&tb[..tb.len().min(100)]);
            out.extend_from_slice(&h);
        } else {
            let data = fs::read(&p)?;
            out.extend_from_slice(&tar_header(&rel, data.len() as u64, md_mode(&md), b'0'));
            out.extend_from_slice(&data);
            let pad = (512 - (data.len() % 512)) % 512;
            out.extend(std::iter::repeat(0u8).take(pad));
        }
    }
    Ok(())
}

fn app_tar(args: &[String]) -> i32 {
    let mut create = false;
    let mut extract = false;
    let mut file: Option<String> = None;
    let mut dir = ".".to_string();
    let mut members: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        // classic (non-dash) option cluster, e.g. `tar cf t.tar f` or `tar xf t.tar`
        if !a.starts_with('-') && !a.contains('/') && a.chars().all(|c| "cxtfCvzjJpOa".contains(c)) && (a.contains('c') || a.contains('x') || a.contains('t')) {
            let cs: Vec<char> = a.chars().collect();
            let mut j = 0;
            while j < cs.len() {
                match cs[j] {
                    'c' => create = true, 'x' => extract = true,
                    'f' => { if j + 1 < cs.len() { file = Some(cs[j + 1..].iter().collect()); j = cs.len() } else if i + 1 < args.len() { file = Some(args[i + 1].clone()); i += 1 } }
                    'C' => { if i + 1 < args.len() { dir = args[i + 1].clone(); i += 1 } }
                    _ => {}
                }
                j += 1;
            }
        }
        else if a == "-c" || a == "c" { create = true }
        else if a == "-x" || a == "x" { extract = true }
        else if a == "-f" && i + 1 < args.len() { file = Some(args[i + 1].clone()); i += 1 }
        else if a == "-C" && i + 1 < args.len() { dir = args[i + 1].clone(); i += 1 }
        else if a.starts_with("-") && a.len() > 1 {
            let cs: Vec<char> = a[1..].chars().collect();
            let mut j = 0;
            while j < cs.len() {
                match cs[j] {
                    'c' => create = true, 'x' => extract = true,
                    'f' => { if j + 1 < cs.len() { file = Some(cs[j + 1..].iter().collect()); j = cs.len() } else if i + 1 < args.len() { file = Some(args[i + 1].clone()); i += 1 } }
                    'C' => { if i + 1 < args.len() { dir = args[i + 1].clone(); i += 1 } }
                    _ => {}
                }
                j += 1;
            }
        } else if !a.starts_with('-') { members.push(a.clone()) }
        i += 1;
    }
    if create {
        let mut out = Vec::new();
        if members.is_empty() { members.push(".".into()); }
        let base = Path::new(&dir);
        for m in &members {
            let p = base.join(m);
            let rel = m.trim_start_matches("./").to_string();
            if let Ok(md) = fs::symlink_metadata(&p) {
                if md.is_dir() {
                    out.extend_from_slice(&tar_header(&(rel.clone() + "/"), 0, md_mode(&md), b'5'));
                    let _ = tar_walk(base, &p, &mut out);
                } else if md.is_file() {
                    if let Ok(data) = fs::read(&p) {
                        out.extend_from_slice(&tar_header(&rel, data.len() as u64, md_mode(&md), b'0'));
                        out.extend_from_slice(&data);
                        let pad = (512 - (data.len() % 512)) % 512;
                        out.extend(std::iter::repeat(0u8).take(pad));
                    }
                }
            }
        }
        out.extend(std::iter::repeat(0u8).take(1024));
        match &file {
            Some(f) => { if let Err(e) = fs::write(f, &out) { eprintln!("tar: {}: {}", f, e); return 1 } }
            None => { let _ = io::stdout().write_all(&out); }
        }
        return 0;
    }
    if extract {
        let data = match &file { Some(f) => match fs::read(f) { Ok(d) => d, Err(e) => { eprintln!("tar: {}: {}", f, e); return 1 } }, None => { let mut d = Vec::new(); let _ = io::stdin().read_to_end(&mut d); d } };
        let base = Path::new(&dir);
        let mut off = 0usize;
        while off + 512 <= data.len() {
            let h = &data[off..off + 512];
            if h.iter().all(|&b| b == 0) { break }
            let name_end = h[0..100].iter().position(|&b| b == 0).unwrap_or(100);
            let name = String::from_utf8_lossy(&h[0..name_end]).to_string();
            let size_s = String::from_utf8_lossy(&h[124..136]).trim_matches(|c: char| c == '\0' || c == ' ').to_string();
            let size = u64::from_str_radix(&size_s, 8).unwrap_or(0) as usize;
            let mode_s = String::from_utf8_lossy(&h[100..108]).trim_matches(|c: char| c == '\0' || c == ' ').to_string();
            let mode = u32::from_str_radix(&mode_s, 8).unwrap_or(0o644);
            let typ = h[156];
            off += 512;
            let body = if off + size <= data.len() { &data[off..off + size] } else { &data[off..off] };
            let dest = base.join(name.trim_start_matches('/'));
            if typ == b'5' { let _ = fs::create_dir_all(&dest); }
            else if typ == b'2' {
                let tlen = h[157..257].iter().position(|&b| b == 0).unwrap_or(100);
                let t = String::from_utf8_lossy(&h[157..157 + tlen]).to_string();
                let _ = fs::remove_file(&dest);
                let _ = make_symlink(&t, &dest.to_string_lossy());
            } else if typ == b'0' || typ == 0 {
                if let Some(par) = dest.parent() { let _ = fs::create_dir_all(par); }
                if let Err(e) = fs::write(&dest, body) { eprintln!("tar: {}: {}", dest.display(), e); return 1 }
                let _ = set_mode(&dest, mode);
            }
            off += (size + 511) & !511;
        }
        return 0;
    }
    0
}

fn app_gzip(args: &[String], gunzip: bool) -> i32 {
    // gzip/deflate via libc zlib is not guaranteed; delegate to system gzip if present, else copy.
    // (FileOS keeps busybox/native gzip; this applet is a thin wrapper for chroot-less use.)
    let _ = gunzip;
    let mut files = Vec::new();
    for a in args { if !a.starts_with('-') { files.push(a.clone()) } }
    if let Ok(gz) = which("gzip") {
        let mut argv = vec![gz];
        argv.extend(args.iter().cloned());
        return crate::os::fork_exec(&argv).unwrap_or(127);
    }
    // no system gzip: pass-through (gzip -d is a no-op on uncompressed input)
    let (_, data) = get_text(&files);
    let _ = io::stdout().write_all(&data);
    0
}

fn which(name: &str) -> Result<String, ()> {
    for d in ["/bin", "/usr/bin", "/sbin", "/usr/sbin", "/usr/local/bin"] {
        let p = format!("{}/{}", d, name);
        if Path::new(&p).exists() { return Ok(p) }
    }
    Err(())
}

fn app_sum(args: &[String], kind: &str) -> i32 {
    let files: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    let (_, data) = get_text(&files);
    let (name, hex) = if kind == "sha256sum" { ("sha256", crate::crypto::sha256_hex(&data)) } else { ("md5", crate::crypto::md5_hex(&data)) };
    let _ = name;
    if files.is_empty() { println!("{}  -", hex) } else { for f in files { println!("{}  {}", hex, f) } }
    0
}

fn app_cksum(args: &[String]) -> i32 {
    let (_, data) = get_text(args);
    let mut sum: u64 = 0;
    for (i, &b) in data.iter().enumerate() { let w = if i % 2 == 0 { (b as u64) << 8 } else { b as u64 }; sum += w; let _ = i; }
    while sum > 0xffffffff { sum = (sum & 0xffffffff) + (sum >> 32); }
    println!("{} {}", !sum as u32, data.len());
    0
}

#[cfg(not(unix))]
fn app_chroot(_args: &[String]) -> i32 { eprintln!("chroot: not supported on this OS"); 1 }

#[cfg(unix)]
fn app_chroot(args: &[String]) -> i32 {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') { i += 1 }
    if i >= args.len() { return err("chroot: missing dir", 1) }
    let dir = &args[i];
    let cmd: Vec<String> = if i + 1 < args.len() { args[i + 1..].to_vec() } else { vec!["/bin/sh".into()] };
    if let Err(e) = crate::os::chroot(dir) { eprintln!("chroot: {}: {}", dir, e); return 1 }
    match crate::os::fork_exec(&cmd) { Ok(c) => c, Err(e) => { eprintln!("chroot: exec {}: {}", cmd[0], e); 127 } }
}

#[cfg(unix)]
fn app_kill(args: &[String]) -> i32 {
    let pids: Vec<i32> = args.iter().filter_map(|a| a.parse().ok()).collect();
    for p in pids { unsafe { libc::kill(p, libc::SIGTERM); } }
    0
}
#[cfg(not(unix))]
fn app_kill(args: &[String]) -> i32 {
    let pids: Vec<i32> = args.iter().filter_map(|a| a.parse().ok()).collect();
    for p in pids {
        let _ = std::process::Command::new("taskkill.exe").args(["/F", "/PID", &p.to_string()]).status();
    }
    0
}

fn app_ps(_args: &[String]) -> i32 {
    println!("{:>7} {:<8} {}", "PID", "TTY", "CMD");
    let mut any = false;
    if let Ok(rd) = fs::read_dir("/proc") {
        let mut pids: Vec<u32> = rd.flatten()
            .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
            .collect();
        pids.sort();
        for pid in pids {
            let comm = fs::read_to_string(format!("/proc/{}/comm", pid))
                .map(|s| s.trim().to_string()).unwrap_or_else(|_| "?".into());
            println!("{:>7} {:<8} {}", pid, "?", comm);
            any = true;
        }
    }
    if !any { println!("      1 ?        init"); }
    0
}

fn app_free(_args: &[String]) -> i32 {
    // report /proc/meminfo on Linux, else generic
    if let Ok(t) = fs::read_to_string("/proc/meminfo") {
        print!("{}", t.lines().filter(|l| l.starts_with("MemTotal") || l.starts_with("MemFree") || l.starts_with("MemAvailable")).collect::<Vec<_>>().join("\n"));
        println!();
    } else {
        println!("free: not available");
    }
    0
}

fn app_date(_args: &[String]) -> i32 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    println!("{}", t.as_secs());
    0
}

#[cfg(not(unix))]
fn app_mknod(_args: &[String]) -> i32 { eprintln!("mknod: not supported on this OS"); 1 }

#[cfg(unix)]
fn app_mknod(args: &[String]) -> i32 {
    // mknod PATH c|b MAJOR MINOR
    let rest: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if rest.len() < 4 { return err("mknod: usage: mknod path c|b major minor", 1) }
    let mode: u32 = if rest[1] == "c" { libc::S_IFCHR as u32 } else { libc::S_IFBLK as u32 } | 0o660;
    let major: u32 = rest[2].parse().unwrap_or(0);
    let minor: u32 = rest[3].parse().unwrap_or(0);
    let dev = crate::sys::makedev(major, minor) as libc::dev_t;
    let c = match crate::os::cstr(rest[0]) { Ok(c) => c, Err(_) => return 1 };
    let r = unsafe { libc::mknod(c.as_ptr(), mode as libc::mode_t, dev) };
    if r != 0 { eprintln!("mknod: {}: {}", rest[0], io::Error::last_os_error()); return 1 }
    0
}
