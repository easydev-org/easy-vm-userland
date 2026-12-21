//! Self-contained DHCPv4 client for the 7 FileOS OSes.
//!
//! Protocol layer (build/parse DHCP messages) is one codebase. The transport differs:
//!   - Linux:  UDP socket bound to 0.0.0.0:68 with SO_BROADCAST + SO_BINDTODEVICE (works in slirp)
//!   - BSD/DragonFly: /dev/bpf raw ethernet (TODO: implemented below with ioctl)
//!   - illumos/Solaris: DLPI on /dev/net/<link> (TODO)
//!
//! `fallback`: if our own client fails, init can call the native DHCP helper (dhclient/dhcpcd/
//! dhcpleased/udhcpc/dhcpagent) when present — controlled by EASYFSMOD_NATIVE_DHCP.

use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

pub const DHCP_PORT_SERVER: u16 = 67;
pub const DHCP_PORT_CLIENT: u16 = 68;

pub struct Lease {
    pub ip: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub router: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub server: Ipv4Addr,
    pub lease_secs: u32,
}

pub fn build_discover(xid: u32, mac: &[u8; 6]) -> Vec<u8> {
    let mut b = vec![0u8; 240];
    b[0] = 1; // BOOTREQUEST
    b[1] = 1; // Ethernet
    b[2] = 6; // HLEN
    b[3] = 0;
    b[4..8].copy_from_slice(&xid.to_be_bytes());
    b[10..12].copy_from_slice(&0x0000u16.to_be_bytes()); // flags: broadcast
    b[28..34].copy_from_slice(mac);
    // magic cookie
    b.extend_from_slice(&[99, 130, 83, 99]);
    // option 53: DHCP message type = DISCOVER(1)
    b.extend_from_slice(&[53, 1, 1]);
    // option 55: parameter request list: subnet(1), router(3), dns(6), domain(15), server(54)
    b.extend_from_slice(&[55, 5, 1, 3, 6, 15, 54]);
    // option 61: client identifier: type 1 + mac
    b.extend_from_slice(&[61, 7, 1]);
    b.extend_from_slice(mac);
    // option 255 end
    b.push(255);
    if b.len() < 300 { b.resize(300, 0) }
    b
}

pub fn build_request(xid: u32, mac: &[u8; 6], offered: Ipv4Addr, server: Ipv4Addr) -> Vec<u8> {
    let mut b = build_discover(xid, mac);
    // find option 53 and set type 3 (REQUEST)
    let cookie = 236usize;
    let _ = cookie;
    let mut i = 240usize;
    while i + 2 < b.len() {
        if b[i] == 53 && b[i + 1] == 1 { b[i + 2] = 3; break }
        if b[i] == 255 { break }
        if b[i] == 0 { i += 1; continue }
        i += 2 + b[i + 1] as usize;
    }
    // append option 50 requested IP and 54 server id before end (255)
    if let Some(end) = b.iter().position(|&x| x == 255) {
        let mut extra = Vec::new();
        extra.extend_from_slice(&[50, 4]);
        extra.extend_from_slice(&offered.octets());
        extra.extend_from_slice(&[54, 4]);
        extra.extend_from_slice(&server.octets());
        b.splice(end..end, extra);
    }
    b
}

pub fn parse_reply(pkt: &[u8]) -> Option<(u8, Lease)> {
    if pkt.len() < 240 { return None }
    if pkt[0] != 2 { return None } // BOOTREPLY
    if pkt[236..240] != [99, 130, 83, 99] { return None }
    let yiaddr = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);
    let mut mtype = 0u8;
    let mut mask = Ipv4Addr::new(255, 255, 255, 0);
    let mut router = None;
    let mut dns = Vec::new();
    let mut server = Ipv4Addr::new(pkt[20], pkt[21], pkt[22], pkt[23]);
    let mut lease_secs = 0u32;
    let mut i = 240usize;
    while i < pkt.len() {
        let code = pkt[i];
        if code == 255 { break }
        if code == 0 { i += 1; continue }
        if i + 1 >= pkt.len() { break }
        let len = pkt[i + 1] as usize;
        if i + 2 + len > pkt.len() { break }
        let val = &pkt[i + 2..i + 2 + len];
        match code {
            53 if len >= 1 => mtype = val[0],
            1 if len >= 4 => mask = Ipv4Addr::new(val[0], val[1], val[2], val[3]),
            3 if len >= 4 => router = Some(Ipv4Addr::new(val[0], val[1], val[2], val[3])),
            6 => { let mut k = 0; while k + 4 <= len { dns.push(Ipv4Addr::new(val[k], val[k+1], val[k+2], val[k+3])); k += 4 } }
            54 if len >= 4 => server = Ipv4Addr::new(val[0], val[1], val[2], val[3]),
            51 if len >= 4 => lease_secs = u32::from_be_bytes([val[0], val[1], val[2], val[3]]),
            _ => {}
        }
        i += 2 + len;
    }
    Some((mtype, Lease { ip: yiaddr, mask, router, dns, server, lease_secs }))
}

pub fn mac_of(iface: &str) -> Option<[u8; 6]> {
    // Linux: /sys/class/net/<if>/address ; BSD: ifconfig ; illumos: dladm show-linkprop
    if let Ok(s) = std::fs::read_to_string(format!("/sys/class/net/{}/address", iface)) {
        return parse_mac(s.trim());
    }
    if let Ok(out) = std::process::Command::new("ifconfig").arg(iface).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for tok in s.split_whitespace() {
            if let Some(m) = parse_mac(tok) { return Some(m) }
        }
        // BSD format: "ether aa:bb:..."
        if let Some(pos) = s.find("ether ") {
            let rest = &s[pos + 6..];
            if let Some(m) = parse_mac(rest.split_whitespace().next().unwrap_or("")) { return Some(m) }
        }
    }
    None
}

fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 6 { return None }
    let mut m = [0u8; 6];
    for (i, p) in parts.iter().enumerate() { m[i] = u8::from_str_radix(p, 16).ok()? }
    Some(m)
}

/// Detect first ethernet-like interface name.
pub fn detect_iface() -> Option<String> {
    // Linux
    if let Ok(rd) = std::fs::read_dir("/sys/class/net") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == "lo" { continue }
            if name.starts_with("eth") || name.starts_with("ens") || name.starts_with("enp") || name.starts_with("vio") { return Some(name) }
        }
    }
    // Generic: run ifconfig -l / ifconfig and find first with ether
    for cmd in [&["ifconfig", "-l"][..], &["ifconfig"][..]] {
        if let Ok(out) = std::process::Command::new(cmd[0]).args(&cmd[1..]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            if cmd.len() > 1 {
                for tok in s.split_whitespace() {
                    let bad = tok == "lo0" || tok == "lo" || tok.starts_with("gif") || tok.starts_with("stf")
                        || tok.starts_with("utun") || tok.starts_with("awdl") || tok.starts_with("llw")
                        || tok.starts_with("bridge") || tok.starts_with("anpi") || tok.starts_with("p2p");
                    if !bad { return Some(tok.to_string()) }
                }
            } else {
                let mut cur: Option<String> = None;
                for line in s.lines() {
                    if !line.starts_with(' ') && !line.starts_with('\t') {
                        cur = line.split(':').next().map(|x| x.trim().to_string());
                    }
                    if line.contains("ether ") {
                        if let Some(c) = &cur {
                            let is_loop_or_tunnel = c == "lo0" || c == "lo" || c.starts_with("gif")
                                || c.starts_with("stf") || c.starts_with("utun") || c.starts_with("awdl")
                                || c.starts_with("llw") || c.starts_with("bridge") || c.starts_with("anpi")
                                || c.starts_with("ap") || c.starts_with("p2p");
                            if !is_loop_or_tunnel { return Some(c.clone()) }
                        }
                    }
                }
            }
        }
    }
    // illumos/Solaris
    if let Ok(out) = std::process::Command::new("dladm").arg("show-phys").arg("-p").arg("-o").arg("link").output() {
        for l in String::from_utf8_lossy(&out.stdout).lines() { let l = l.trim(); if !l.is_empty() { return Some(l.to_string()) } }
    }
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        // On a scratch root dladm may not be able to open its handle yet; /dev/net has one node
        // per link (e.g. vioif0). Use the first non-loopback name there.
        if let Ok(rd) = std::fs::read_dir("/dev/net") {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if !n.is_empty() && !n.starts_with("lo") { return Some(n) }
            }
        }
    }
    // libc getifaddrs (works regardless of whether `ifconfig`/`dladm` exists on a scratch root)
    #[cfg(not(any(target_os = "linux", target_os = "redox", target_os = "windows")))]
    {
        if let Some(name) = iface_from_getifaddrs() { return Some(name) }
    }
    #[cfg(target_os = "redox")]
    {
        // Redox: relibc has no getifaddrs; list /scheme/net (or /dev/net) and pick the first
        // non-loopback interface. QEMU e1000d exposes "eth0" or "e1000d_0".
        for dir in ["/scheme/net", "/dev/net", "/sys/class/net"] {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if n.is_empty() || n == "lo" || n.starts_with("lo0") || n == "scheme" { continue }
                    if n == "ip" || n == "ip_router" || n == "ip_subnet" || n == "dns" { continue }
                    return Some(n);
                }
            }
        }
        // Redox's net config (/etc/net/ip) names the address; the scheme netstack is the
        // interface itself. Use "eth0" once the netstack config exists.
        if std::path::Path::new("/etc/net/ip").exists() { return Some("eth0".to_string()) }
    }
    None
}

/// First non-loopback UP interface via getifaddrs(3). Used on BSD/illumos/Solaris/Haiku/Hurd
/// scratch roots where no `ifconfig`/`dladm` binary exists.
#[cfg(not(any(target_os = "linux", target_os = "redox", target_os = "windows")))]
fn iface_from_getifaddrs() -> Option<String> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 { return None }
    let mut p = list;
    let mut best: Option<String> = None;
    unsafe {
        while !p.is_null() {
            let ifa = &*p;
            if ifa.ifa_name.is_null() { p = ifa.ifa_next; continue }
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().to_string();
            if name != "lo0" && name != "lo" && !name.starts_with("gif") && !name.starts_with("stf")
                && !name.starts_with("utun") && !name.starts_with("awdl") && !name.starts_with("llw")
                && !name.starts_with("bridge") && !name.starts_with("anpi") && !name.starts_with("p2p") {
                let flags = ifa.ifa_flags as u64;
                let up = flags & (libc::IFF_UP as u64) != 0;
                let loopback = flags & (libc::IFF_LOOPBACK as u64) != 0;
                let mut has_addr = false;
                if !ifa.ifa_addr.is_null() {
                    let fam = (*(ifa.ifa_addr as *const libc::sockaddr)).sa_family as i32;
                    #[cfg(target_os = "hurd")]
                    { has_addr = fam == libc::AF_INET; }
                    #[cfg(not(target_os = "hurd"))]
                    { has_addr = fam == libc::AF_INET || fam == libc::AF_LINK; }
                }
                if !loopback && has_addr {
                    // prefer an interface that is already UP, but accept a down one too: our
                    // bsd_iface_setup() brings it up before assigning the address.
                    if up { best = Some(name); break; }
                    if best.is_none() { best = Some(name); }
                }
            }
            p = ifa.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    best
}

/// Bring an interface up and (optionally) assign an IPv4 address via raw ioctls (no `ip` helper).
#[cfg(target_os = "linux")]
pub fn linux_iface_setup(iface: &str, ip: Option<(Ipv4Addr, Ipv4Addr)>) -> io::Result<()> {
    // socket(AF_INET, SOCK_DGRAM, 0) for SIOCSIFADDR / SIOCSIFNETMASK / SIOCSIFFLAGS
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 { return Err(io::Error::last_os_error()) }
    #[repr(C)] struct Ifreq { name: [u8; 16], addr: libc::sockaddr, _pad: [u8; 8] }
    let mut ifr: Ifreq = unsafe { std::mem::zeroed() };
    ifr.name[..iface.len().min(15)].copy_from_slice(&iface.as_bytes()[..iface.len().min(15)]);
    const SIOCGIFFLAGS: u64 = 0x8913;
    const SIOCSIFFLAGS: u64 = 0x8914;
    let mut r = unsafe { libc::ioctl(fd, SIOCGIFFLAGS as _, &mut ifr) };
    if r != 0 { let e = io::Error::last_os_error(); unsafe { libc::close(fd) }; return Err(e) }
    let mut flags = unsafe { *(&ifr.addr as *const libc::sockaddr as *const libc::c_short) };
    flags |= (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    unsafe { *(&mut ifr.addr as *mut libc::sockaddr as *mut libc::c_short) = flags; }
    r = unsafe { libc::ioctl(fd, SIOCSIFFLAGS as _, &ifr) };
    if r != 0 { let e = io::Error::last_os_error(); unsafe { libc::close(fd) }; return Err(e) }
    if let Some((addr, mask)) = ip {
        const SIOCSIFADDR: u64 = 0x8916;
        const SIOCSIFNETMASK: u64 = 0x891c;
        const SIOCSIFBRDADDR: u64 = 0x891a;
        const ARPHRD_INFINIBAND_UNUSED: u16 = 0;
        let _ = ARPHRD_INFINIBAND_UNUSED;
        for (req, val) in [(SIOCSIFADDR, addr), (SIOCSIFNETMASK, mask),
                           (SIOCSIFBRDADDR, Ipv4Addr::from(u32::from(addr) | !u32::from(mask)))] {
            let mut ifr2: Ifreq = unsafe { std::mem::zeroed() };
            ifr2.name[..iface.len().min(15)].copy_from_slice(&iface.as_bytes()[..iface.len().min(15)]);
            let sin = &mut ifr2.addr as *mut libc::sockaddr as *mut libc::sockaddr_in;
            unsafe {
                (*sin).sin_family = libc::AF_INET as libc::sa_family_t;
                (*sin).sin_addr.s_addr = u32::from_ne_bytes(val.octets());
            }
            if unsafe { libc::ioctl(fd, req as _, &ifr2) } != 0 {
                let e = io::Error::last_os_error(); unsafe { libc::close(fd) }; return Err(e)
            }
        }
    }
    unsafe { libc::close(fd) };
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn linux_add_default_route(iface: &str, gw: Ipv4Addr) -> io::Result<()> {
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 { return Err(io::Error::last_os_error()) }
    #[repr(C)] struct Rtentry {
        rt_pad1: libc::c_ulong,
        rt_dst: libc::sockaddr,
        rt_gateway: libc::sockaddr,
        rt_genmask: libc::sockaddr,
        rt_flags: libc::c_ushort,
        rt_pad2: libc::c_short,
        rt_pad3: libc::c_ulong,
        rt_pad4: *mut (),
        rt_tos: libc::c_uchar,
        rt_class: libc::c_uchar,
        rt_pad5: [libc::c_short; 3],
        rt_dev: *mut libc::c_char,
    }
    let mut rt: Rtentry = unsafe { std::mem::zeroed() };
    rt.rt_genmask = unsafe { std::mem::zeroed() };
    let sin = &mut rt.rt_gateway as *mut libc::sockaddr as *mut libc::sockaddr_in;
    unsafe {
        (*sin).sin_family = libc::AF_INET as libc::sa_family_t;
        (*sin).sin_addr.s_addr = u32::from_ne_bytes(gw.octets());
        rt.rt_flags = (libc::RTF_UP | libc::RTF_GATEWAY) as libc::c_ushort;
    }
    let cdev = std::ffi::CString::new(iface).unwrap_or_default();
    rt.rt_dev = cdev.as_ptr() as *mut libc::c_char;
    const SIOCADDRT: u64 = 0x890B;
    let r = unsafe { libc::ioctl(fd, SIOCADDRT as _, &rt) };
    let e = if r != 0 { Some(io::Error::last_os_error()) } else { None };
    unsafe { libc::close(fd) };
    match e { Some(err) => Err(err), None => Ok(()) }
}

#[cfg(target_os = "linux")]
fn linux_exchange(iface: &str, mac: &[u8; 6]) -> io::Result<Lease> {
    use std::os::unix::io::AsRawFd;
    let _ = linux_iface_setup(iface, None);
    let sock = UdpSocket::bind("0.0.0.0:68")?;
    let fd = sock.as_raw_fd();
    let one: libc::c_int = 1;
    unsafe {
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_BROADCAST, &one as *const _ as *const libc::c_void, 4);
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, &one as *const _ as *const libc::c_void, 4);
        let cif = crate::os::cstr(iface)?;
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_BINDTODEVICE, cif.as_ptr() as *const libc::c_void, cif.as_bytes().len() as u32 + 1);
    }
    sock.set_read_timeout(Some(Duration::from_secs(3)))?;
    let xid: u32 = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos()) ^ (std::process::id() << 8);
    let disc = build_discover(xid, mac);
    let dst = "255.255.255.255:67";
    let mut offered: Option<Lease> = None;
    for _ in 0..3 {
        let _ = sock.send_to(&disc, dst);
        let mut buf = [0u8; 1500];
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some((mt, lease)) = parse_reply(&buf[..n]) {
                if mt == 2 && lease.ip != Ipv4Addr::UNSPECIFIED { offered = Some(lease); break }
            }
        }
    }
    let off = offered.ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no DHCP offer"))?;
    let req = build_request(xid, mac, off.ip, off.server);
    for _ in 0..5 {
        let _ = sock.send_to(&req, dst);
        let mut buf = [0u8; 1500];
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some((mt, lease)) = parse_reply(&buf[..n]) {
                if mt == 5 && lease.ip == off.ip { return Ok(lease) }
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "no DHCP ack"))
}

/// Configure an interface on BSDs with raw ioctls (works with no `ifconfig` binary on a scratch
/// root). ioctl numbers and struct sizes differ per OS (taken from each OS's <sys/sockio.h> and
/// <net/if.h>); see the constants below. Returns Err(step) naming the failing ioctl.
#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
pub fn bsd_iface_setup(iface: &str, ip: Ipv4Addr, mask: Ipv4Addr, gw: Ipv4Addr) -> Result<(), String> {
    // per-OS ioctl numbers (from <sys/sockio.h>)
    #[cfg(target_os = "freebsd")]
    const SIOCGIFFLAGS: libc::c_ulong = 0xc0206911;
    #[cfg(target_os = "freebsd")]
    const SIOCSIFFLAGS: libc::c_ulong = 0x80206910;
    #[cfg(target_os = "freebsd")]
    const SIOCSIFADDR: libc::c_ulong = 0x8020690c;
    #[cfg(target_os = "freebsd")]
    const SIOCSIFNETMASK: libc::c_ulong = 0x80206916;
    #[cfg(target_os = "netbsd")]
    const SIOCGIFFLAGS: libc::c_ulong = 0xc0906911;
    #[cfg(target_os = "netbsd")]
    const SIOCSIFFLAGS: libc::c_ulong = 0x80906910;
    #[cfg(target_os = "netbsd")]
    const SIOCSIFADDR: libc::c_ulong = 0x8090690c;
    #[cfg(target_os = "netbsd")]
    const SIOCSIFNETMASK: libc::c_ulong = 0x80906916;
    #[cfg(any(target_os = "openbsd", target_os = "dragonfly"))]
    const SIOCGIFFLAGS: libc::c_ulong = 0xc0206911;
    #[cfg(any(target_os = "openbsd", target_os = "dragonfly"))]
    const SIOCSIFFLAGS: libc::c_ulong = 0x80206910;
    #[cfg(any(target_os = "openbsd", target_os = "dragonfly"))]
    const SIOCSIFADDR: libc::c_ulong = 0x8020690c;
    #[cfg(any(target_os = "openbsd", target_os = "dragonfly"))]
    const SIOCSIFNETMASK: libc::c_ulong = 0x80206916;
    #[cfg(target_os = "freebsd")]
    const SIOCAIFADDR: libc::c_ulong = 0x8044692b;
    #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "dragonfly"))]
    const SIOCAIFADDR: libc::c_ulong = 0x8040691a;

    // struct ifreq is 32 bytes on FreeBSD/OpenBSD/DragonFly, 144 bytes on NetBSD (big union)
    #[repr(C)] struct Ifreq { name: [u8; 16], _pad: [u8; 128], flags: libc::c_short }
    // keep a raw buffer big enough for any OS's ifreq/ifaliasreq; fill the leading fields by hand
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 { return Err(format!("socket: {}", io::Error::last_os_error())) }
    fn zeroed(len: usize) -> Vec<u8> { vec![0u8; len] }
    fn put_name(buf: &mut [u8], iface: &str) {
        let n = iface.len().min(15);
        buf[..n].copy_from_slice(&iface.as_bytes()[..n]);
    }
    fn put_sin(buf: &mut [u8], off: usize, a: Ipv4Addr) {
        // struct sockaddr_in on all BSDs: len(1), family(1), port(2), addr(4), zero(8)
        unsafe {
            let sin = buf.as_mut_ptr().add(off) as *mut libc::sockaddr_in;
            (*sin).sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
            (*sin).sin_family = libc::AF_INET as libc::sa_family_t;
            (*sin).sin_addr.s_addr = u32::from_ne_bytes(a.octets());
        }
    }
    // flags: siocgifflags / siocsifflags
    let mut ifr = zeroed(144);
    put_name(&mut ifr, iface);
    if unsafe { libc::ioctl(fd, SIOCGIFFLAGS as _, ifr.as_mut_ptr()) } != 0 {
        let e = io::Error::last_os_error(); unsafe { libc::close(fd) };
        return Err(format!("SIOCGIFFLAGS: {}", e));
    }
    // ifr_flags is at offset 16 on all BSDs (after ifr_name[16])
    let flags = unsafe { *(ifr.as_ptr().add(16) as *const libc::c_short) };
    let nf = flags | (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    unsafe { *(ifr.as_mut_ptr().add(16) as *mut libc::c_short) = nf; }
    if unsafe { libc::ioctl(fd, SIOCSIFFLAGS as _, ifr.as_ptr()) } != 0 {
        let e = io::Error::last_os_error(); unsafe { libc::close(fd) };
        return Err(format!("SIOCSIFFLAGS: {}", e));
    }
    // address: prefer SIOCAIFADDR where the OS has it (FreeBSD, NetBSD, OpenBSD, DragonFly).
    let mut ar = zeroed(144);
    put_name(&mut ar, iface);
    let bc = Ipv4Addr::from(u32::from(ip) | !u32::from(mask));
    put_sin(&mut ar, 16, ip);
    put_sin(&mut ar, 32, bc);
    put_sin(&mut ar, 48, mask);
    if unsafe { libc::ioctl(fd, SIOCAIFADDR as _, ar.as_ptr()) } != 0 {
        let e = io::Error::last_os_error();
        // fall back to SIOCSIFADDR + SIOCSIFNETMASK (works on NetBSD/OpenBSD/DragonFly too)
        let mut a1 = zeroed(144);
        put_name(&mut a1, iface);
        put_sin(&mut a1, 16, ip);
        if unsafe { libc::ioctl(fd, SIOCSIFADDR as _, a1.as_ptr()) } != 0 {
            let e2 = io::Error::last_os_error(); unsafe { libc::close(fd) };
            return Err(format!("SIOCAIFADDR: {}; SIOCSIFADDR: {}", e, e2));
        }
        let mut a2 = zeroed(144);
        put_name(&mut a2, iface);
        put_sin(&mut a2, 16, mask);
        if unsafe { libc::ioctl(fd, SIOCSIFNETMASK as _, a2.as_ptr()) } != 0 {
            let e2 = io::Error::last_os_error(); unsafe { libc::close(fd) };
            return Err(format!("SIOCSIFNETMASK: {}", e2));
        }
    }
    unsafe { libc::close(fd) };
    let _ = bsd_add_default_route(iface, gw);
    Ok(())
}

#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
fn bsd_add_default_route(iface: &str, gw: Ipv4Addr) -> bool {
    let _ = iface;
    // RTM_ADD via routing socket (version 5 on FreeBSD/DragonFly, 3 on NetBSD/OpenBSD)
    let fd = unsafe { libc::socket(libc::AF_ROUTE, libc::SOCK_RAW, 0) };
    if fd < 0 { return false }
    #[repr(C)] struct RtMsgHdr {
        rtm_msglen: u16, rtm_version: u8, rtm_type: u8, rtm_index: u16,
        rtm_flags: i32, rtm_addrs: i32, rtm_pid: i32, rtm_seq: i32, rtm_errno: i32,
        rtm_use: i32, rtm_inits: u32,
    }
    #[repr(C)] #[derive(Clone, Copy)] struct SockaddrIn {
        sin_len: u8, sin_family: u8, sin_port: u16, sin_addr: u32, sin_zero: [u8; 8],
    }
    const RTM_ADD: u8 = 1;
    const RTA_DST: i32 = 0x1;
    const RTA_GATEWAY: i32 = 0x2;
    const RTF_UP: i32 = 0x1;
    const RTF_GATEWAY: i32 = 0x2;
    let mut buf = vec![0u8; 256];
    let hdr = buf.as_mut_ptr() as *mut RtMsgHdr;
    let hdr_len = std::mem::size_of::<RtMsgHdr>();
    unsafe {
        (*hdr).rtm_version = if cfg!(any(target_os = "netbsd", target_os = "openbsd")) { 3 } else { 5 };
        (*hdr).rtm_type = RTM_ADD;
        (*hdr).rtm_flags = RTF_UP | RTF_GATEWAY;
        (*hdr).rtm_addrs = RTA_DST | RTA_GATEWAY;
        (*hdr).rtm_seq = 1;
    }
    let dst = SockaddrIn { sin_len: 16, sin_family: libc::AF_INET as u8, sin_port: 0, sin_addr: 0, sin_zero: [0; 8] };
    let gwsa = SockaddrIn { sin_len: 16, sin_family: libc::AF_INET as u8, sin_port: 0,
                            sin_addr: u32::from_ne_bytes(gw.octets()), sin_zero: [0; 8] };
    unsafe {
        std::ptr::copy_nonoverlapping(&dst as *const _ as *const u8, buf.as_mut_ptr().add(hdr_len), 16);
        std::ptr::copy_nonoverlapping(&gwsa as *const _ as *const u8, buf.as_mut_ptr().add(hdr_len + 16), 16);
        (*hdr).rtm_msglen = (hdr_len + 32) as u16;
    }
    let n = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, hdr_len + 32) };
    unsafe { libc::close(fd) };
    n > 0
}

#[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
fn bsd_exchange(iface: &str, mac: &[u8; 6]) -> io::Result<Lease> {
    // Use BPF (/dev/bpf*) to send/recv raw ethernet with DHCP.
    use std::os::unix::io::AsRawFd;
    // find a free bpf device
    let mut bpffd = -1;
    for i in 0..8 {
        let p = format!("/dev/bpf{}", i);
        if let Ok(c) = crate::os::cstr(&p) {
            let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR) };
            if fd >= 0 { bpffd = fd; break }
            let p0 = "/dev/bpf";
            if i == 0 {
                if let Ok(c0) = crate::os::cstr(p0) { let fd0 = unsafe { libc::open(c0.as_ptr(), libc::O_RDWR) }; if fd0 >= 0 { bpffd = fd0; break } }
            }
        }
    }
    if bpffd < 0 { return Err(io::Error::new(io::ErrorKind::NotFound, "no /dev/bpf")) }
    // BIOCSETIF = _IOW('B', 108, struct ifreq)
    const BIOCSETIF: u64 = 0x8004426c;
    const BIOCGBLEN: u64 = 0x40044266;
    #[repr(C)] struct Ifreq { name: [u8; 16], _pad: [u8; 24] }
    let mut ifr = Ifreq { name: [0; 16], _pad: [0; 24] };
    ifr.name[..iface.len().min(15)].copy_from_slice(&iface.as_bytes()[..iface.len().min(15)]);
    let r = unsafe { libc::ioctl(bpffd, BIOCSETIF as _, &ifr) };
    if r != 0 { let e = io::Error::last_os_error(); unsafe { libc::close(bpffd) }; return Err(e) }
    let mut blen: libc::c_int = 0;
    unsafe { libc::ioctl(bpffd, BIOCGBLEN as _, &mut blen) };
    let buflen = if blen > 0 { blen as usize } else { 65536 };
    // enable immediate mode: BIOCSBLEN + BIOCIMMEDIATE
    const BIOCIMMEDIATE: u64 = 0x80044270;
    let one: libc::c_int = 1;
    unsafe { libc::ioctl(bpffd, BIOCIMMEDIATE as _, &one) };
    let xid: u32 = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos()) ^ (std::process::id() << 8);
    let build_eth = |payload: &[u8]| -> Vec<u8> {
        let mut f = vec![0u8; 14 + payload.len()];
        f[0..6].copy_from_slice(&[0xff; 6]);
        f[6..12].copy_from_slice(mac);
        f[12..14].copy_from_slice(&[0x08, 0x00]);
        f[14..].copy_from_slice(payload);
        f
    };
    let mut buf = vec![0u8; buflen];
    let mut offered: Option<Lease> = None;
    let disc = build_eth(&build_discover(xid, mac));
    for _ in 0..3 {
        let w = unsafe { libc::write(bpffd, disc.as_ptr() as *const libc::c_void, disc.len()) };
        if w < 0 { let e = io::Error::last_os_error(); continue }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let mut pfd = libc::pollfd { fd: bpffd, events: libc::POLLIN, revents: 0 };
            let pr = unsafe { libc::poll(&mut pfd, 1, 500) };
            if pr <= 0 { continue }
            let n = unsafe { libc::read(bpffd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n > 0 {
                let data = &buf[..n as usize];
                // skip bpf header (struct bpf_hdr: bh_hdrlen at offset 2..4)
                let hdrlen = if data.len() > 4 { u16::from_ne_bytes([data[2], data[3]]) as usize } else { 0 };
                let frame = &data[hdrlen.min(data.len())..];
                if frame.len() > 14 + 240 {
                    let ip = &frame[14..];
                    if let Some((mt, lease)) = parse_reply(ip) {
                        if mt == 2 && lease.ip != Ipv4Addr::UNSPECIFIED { offered = Some(lease); break }
                    }
                }
            }
        }
        if offered.is_some() { break }
    }
    let off = match offered { Some(o) => o, None => { unsafe { libc::close(bpffd) }; return Err(io::Error::new(io::ErrorKind::TimedOut, "no DHCP offer (bpf)")) } };
    let req = build_eth(&build_request(xid, mac, off.ip, off.server));
    let mut lease_res = None;
    for _ in 0..5 {
        let _ = unsafe { libc::write(bpffd, req.as_ptr() as *const libc::c_void, req.len()) };
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let mut pfd = libc::pollfd { fd: bpffd, events: libc::POLLIN, revents: 0 };
            let pr = unsafe { libc::poll(&mut pfd, 1, 500) };
            if pr <= 0 { continue }
            let n = unsafe { libc::read(bpffd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n > 0 {
                let data = &buf[..n as usize];
                let hdrlen = if data.len() > 4 { u16::from_ne_bytes([data[2], data[3]]) as usize } else { 0 };
                let frame = &data[hdrlen.min(data.len())..];
                if frame.len() > 14 + 240 {
                    if let Some((mt, lease)) = parse_reply(&frame[14..]) {
                        if mt == 5 && lease.ip == off.ip { lease_res = Some(lease); break }
                    }
                }
            }
        }
        if lease_res.is_some() { break }
    }
    unsafe { libc::close(bpffd); }
    lease_res.ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no DHCP ack (bpf)"))
}

#[cfg(any(target_os = "illumos", target_os = "solaris"))]
fn solaris_exchange(iface: &str, mac: &[u8; 6]) -> io::Result<Lease> {
    // DLPI raw socket on /dev/net/<iface> (SOCK_RAW, ETHERTYPE_IP=0x0800)
    // Minimal DL_ATTACH_REQ/DL_BIND_REQ/DL_UNITDATA_REQ; best-effort. If it fails, init falls back
    // to the native dhcpagent/ipadm path.
    let _ = (iface, mac);
    Err(io::Error::new(io::ErrorKind::Unsupported, "DLPI DHCP: use native dhcpagent fallback"))
}

/// Redox: the netstack (smolnetd) reads /etc/net/{ip,ip_router,ip_subnet,dns}; DHCP is done by
/// redox's own dhcpd over /scheme/net. Our self-written DHCP over raw sockets is not available
/// through relibc, so we use the /etc/net static config (set by the builder to the slirp
/// defaults) and let the agent dial 10.0.2.2 directly.
#[cfg(target_os = "redox")]
fn redox_exchange(iface: &str, mac: &[u8; 6]) -> io::Result<Lease> {
    // Redox's own dhcpd (started from init.d) does the real DHCP exchange over the netstack
    // scheme and writes the lease to /scheme/netcfg. We do not fake a lease from /etc/net:
    // init waits for the netcfg lease before starting the agent.
    let _ = (iface, mac);
    Err(io::Error::new(io::ErrorKind::Unsupported, "redox DHCP: netcfg lease written by dhcpd"))
}

/// Redox: wait (up to ~30 s) for redox's own dhcpd to publish a lease in /scheme/netcfg, then
/// return the address. Our init runs as a starter (init.d), so the agent must not start before
/// the netstack has an address.
#[cfg(target_os = "redox")]
pub fn redox_wait_lease() -> Option<String> {
    for _ in 0..300 {
        if let Ok(rd) = std::fs::read_dir("/scheme/netcfg/ifaces") {
            for e in rd.flatten() {
                let p = e.path().join("addr/list");
                if let Ok(t) = std::fs::read_to_string(&p) {
                    let first = t.lines().next().unwrap_or("").split('/').next().unwrap_or("").trim().to_string();
                    if !first.is_empty() && first != "0.0.0.0" {
                        return Some(first);
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::fs::read_to_string("/etc/net/ip").ok().map(|s| s.trim().to_string())
}

/// Haiku: list /dev/net/<driver>/<instance> device nodes. The kernel network stack creates
/// these when the driver attaches; the interface is created by adding an address to the device
/// name (that is also what net_server/ifconfig do).
#[cfg(target_os = "haiku")]
pub fn haiku_net_devices() -> Vec<String> {
    let mut out = Vec::new();
    let rd = match std::fs::read_dir("/dev/net") {
        Ok(rd) => rd,
        Err(_) => return out,
    };
    for drv in rd.flatten() {
        let p = drv.path();
        if let Ok(sub) = std::fs::read_dir(&p) {
            for e in sub.flatten() {
                if let Some(name) = e.file_name().to_str() {
                    if name.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                        out.push(format!("/dev/net/{}/{}", drv.file_name().to_string_lossy(), name));
                    }
                }
            }
        } else if p.is_file() || std::fs::symlink_metadata(&p).is_ok() {
            // a flat device node (/dev/net/ipro1000)
            out.push(p.to_string_lossy().to_string());
        }
    }
    out.sort();
    out
}

/// Haiku: configure a kernel net_device as an IPv4 interface + default route via ioctls.
/// Returns 0 on success, or the negative errno from the first failing ioctl.
#[cfg(target_os = "haiku")]
pub fn haiku_iface_config(name: &str, ip: [u8; 4], mask: [u8; 4],
                          gw: Option<[u8; 4]>) -> i32 {
    unsafe { haiku_iface_config_unsafe(name, ip, mask, gw) }
}

/// Fill the first 32 bytes of a Haiku sockaddr_storage with a sockaddr_in:
/// struct sockaddr_in { uint8 sin_len; uint8 sin_family; uint16 sin_port; in_addr sin_addr; int8 sin_zero[24]; }
#[cfg(target_os = "haiku")]
fn haiku_sockaddr_in(addr: [u8; 4]) -> [u8; 128] {
    let mut sa = [0u8; 128];
    sa[0] = 32;      // ss_len (sizeof sockaddr_in is 32 on Haiku)
    sa[1] = 1;       // AF_INET
    sa[2..4].copy_from_slice(&0u16.to_ne_bytes());
    sa[4..8].copy_from_slice(&addr);
    sa
}

#[cfg(target_os = "haiku")]
unsafe fn haiku_iface_config_unsafe(name: &str, ip: [u8; 4], mask: [u8; 4],
                                    gw: Option<[u8; 4]>) -> i32 {
    // From headers/posix/net/if.h + sys/sockio.h. Sizes:
    //   sockaddr_in 32, sockaddr_storage 128, ifreq 88, ifaliasreq 432,
    //   route_entry 40 (4 pointers + flags + mtu).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct IfAliasReq {
        name: [u8; 32],
        index: i32,
        _pad_index: i32,
        addr: [u8; 128],
        broadaddr: [u8; 128],
        mask: [u8; 128],
        flags: u32,
        _pad_tail: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RouteEntry {
        destination: *const u8,
        mask: *const u8,
        gateway: *const u8,
        source: *const u8,
        flags: u32,
        mtu: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct IfReqRoute {
        name: [u8; 32],
        route: RouteEntry,
        _pad: [u8; 16],
    }
    const _: () = assert!(std::mem::size_of::<IfAliasReq>() == 432);
    const _: () = assert!(std::mem::size_of::<IfReqRoute>() == 88);
    const SIOCAIFADDR: u64 = 8919;
    const SIOCSIFFLAGS: u64 = 8906;
    const SIOCADDRT: u64 = 8900;
    const IFF_UP: u32 = 0x0001;
    const RTF_UP: u32 = 0x1;
    const RTF_GATEWAY: u32 = 0x2;
    const RTF_DEFAULT: u32 = 0x80;
    const RTF_STATIC: u32 = 0x800;

    let errno = || std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL);
    let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
    if fd < 0 { return -errno(); }
    let mut nb = [0u8; 32];
    for (i, b) in name.as_bytes().iter().take(31).enumerate() { nb[i] = *b; }

    // SIOCAIFADDR: creates the Interface for the net_device if needed and adds the address.
    let mut req = IfAliasReq {
        name: nb, index: 0, _pad_index: 0,
        addr: haiku_sockaddr_in(ip),
        broadaddr: [0u8; 128],
        mask: haiku_sockaddr_in(mask),
        flags: 0, _pad_tail: 0,
    };
    if libc::ioctl(fd, SIOCAIFADDR as libc::c_ulong, &mut req as *mut IfAliasReq,
                   std::mem::size_of::<IfAliasReq>() as libc::c_ulong) < 0 {
        let e = -errno(); libc::close(fd); return e;
    }
    // SIOCSIFFLAGS: ifr_name[32] followed by int ifr_flags at offset 32.
    let mut upraw = [0u8; 88];
    upraw[..32].copy_from_slice(&nb);
    upraw[32..36].copy_from_slice(&IFF_UP.to_ne_bytes());
    if libc::ioctl(fd, SIOCSIFFLAGS as libc::c_ulong, upraw.as_mut_ptr(),
                   std::mem::size_of::<[u8; 88]>() as libc::c_ulong) < 0 {
        let e = -errno(); libc::close(fd); return e;
    }
    if let Some(g) = gw {
        let sg = haiku_sockaddr_in(g);
        let mut r = IfReqRoute {
            name: nb,
            route: RouteEntry {
                destination: std::ptr::null(), mask: std::ptr::null(),
                gateway: sg.as_ptr(), source: std::ptr::null(),
                flags: RTF_UP | RTF_GATEWAY | RTF_DEFAULT | RTF_STATIC, mtu: 0,
            },
            _pad: [0u8; 16],
        };
        if libc::ioctl(fd, SIOCADDRT as libc::c_ulong, &mut r as *mut IfReqRoute,
                       std::mem::size_of::<IfReqRoute>() as libc::c_ulong) < 0 {
            let e = -errno(); libc::close(fd); return e;
        }
    }
    libc::close(fd);
    0
}

/// Haiku: wait for a net_device to appear under /dev/net (devfs scans the driver dir on the
/// first lookup, which loads drivers/dev/net + drivers/bin/<nic>), then plumb the first one
/// with the slirp static address 10.0.2.15/24 + gateway 10.0.2.2.
#[cfg(target_os = "haiku")]
pub fn haiku_up() -> io::Result<()> {
    let Some(dev) = haiku_net_devices().into_iter().next() else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "haiku: no /dev/net device yet"));
    };
    let rc = haiku_iface_config(&dev, [10, 0, 2, 15], [255, 255, 255, 0], Some([10, 0, 2, 2]));
    if rc != 0 {
        return Err(io::Error::new(io::ErrorKind::Other,
            format!("haiku network setup on {} failed (ioctl errno {})", dev, -rc)));
    }
    Ok(())
}

pub fn native_setup(iface: &str) -> io::Result<()> { native_dhcp(iface) }

fn native_dhcp(iface: &str) -> io::Result<()> {
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        // Scratch root: the only way to plumb is the native ipadm tool (needs /dev/dld from
        // devfs, which the kernel mounts on /dev). Use -t (temporary, no persistent files on the
        // read-only ISO root), then DHCP, falling back to the slirp static address.
        let addr = format!("{}/v4", iface);
        let _ = std::process::Command::new("/sbin/ipadm").args(["create-if", "-t", iface]).status();
        #[cfg(target_os = "solaris")]
        { let _ = std::process::Command::new("/sbin/ipadm").args(["create-ip", "-t", iface]).status(); }
        let ok = std::process::Command::new("/sbin/ipadm")
            .args(["create-addr", "-t", "-T", "dhcp", &addr]).status()
            .map(|s| s.success()).unwrap_or(false);
        if !ok {
            let _ = std::process::Command::new("/sbin/ipadm")
                .args(["create-addr", "-t", "-T", "static", "-a", "10.0.2.15/24", &addr]).status();
            let _ = std::process::Command::new("/sbin/route").args(["add", "default", "10.0.2.2"]).status();
        }
        return Ok(());
    }
    #[cfg(target_os = "redox")]
    {
        let _ = iface;
        return Ok(()); // /etc/net is already configured by the builder
    }
    #[cfg(target_os = "haiku")]
    {
        let _ = iface;
        return haiku_up();
    }
    #[cfg(target_os = "hurd")]
    {
        // Hurd: pfinet/lwip translator owns the interface; its address is configured by
        // settrans (done by the Hurd startup). Fall back to the slirp static address.
        let _ = iface;
        let _ = std::process::Command::new("/sbin/ifconfig")
            .args(["eth0", "10.0.2.15", "netmask", "255.255.255.0"]).status();
        let _ = std::process::Command::new("/sbin/route")
            .args(["add", "default", "10.0.2.2"]).status();
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let _ = iface;
        let _ = std::process::Command::new("netsh.exe").args([
            "interface", "ipv4", "set", "address", "name=1", "source=static",
            "addr=10.0.2.15", "mask=255.255.255.0", "gateway=10.0.2.2", "gwmetric=1"]).status();
        let _ = std::process::Command::new("netsh.exe").args([
            "interface", "ipv4", "set", "dnsservers", "name=1", "source=static",
            "address=10.0.2.3", "register=primary"]).status();
        return Ok(());
    }
    #[cfg(not(any(target_os = "illumos", target_os = "solaris", target_os = "redox", target_os = "haiku", target_os = "hurd", target_os = "windows")))]
    {
        // Fallback: invoke the OS's native DHCP client if present.
        let cmds: Vec<Vec<&str>> = vec![
            vec!["/usr/sbin/ipconfig", "set", iface, "DHCP"],
            vec!["udhcpc", "-i", iface, "-q", "-n", "-t", "5"],
            vec!["dhclient", iface],
            vec!["dhcpcd", "-q", "-t", "5", iface],
            vec!["dhcpleased-check"],
        ];
        for c in &cmds {
            if let Ok(out) = std::process::Command::new(c[0]).args(&c[1..]).status() {
                if out.success() { return Ok(()) }
            }
        }
        Err(io::Error::new(io::ErrorKind::NotFound, "no native DHCP client"))
    }
}

/// Acquire a lease: try our own client, then optionally the native fallback.
pub fn acquire(use_native_fallback: bool) -> Option<(String, Lease)> {
    let iface = match detect_iface() { Some(i) => i, None => {
        // Haiku: no net_server on the minimal disk and no interface exists yet, so our
        // DHCP client cannot run; run_starter() configures the first /dev/net device via
        // ioctls (haiku_up()).
        #[cfg(target_os = "haiku")]
        { eprintln!("dhcp: haiku: no interface yet (setup via ioctl in starter)"); return None; }
        #[cfg(not(target_os = "haiku"))]
        { return None; }
    } };
    let mac = mac_of(&iface).unwrap_or([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    #[cfg(target_os = "linux")]
    let r = linux_exchange(&iface, &mac);
    #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
    let r = bsd_exchange(&iface, &mac);
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    let r = solaris_exchange(&iface, &mac);
    #[cfg(target_os = "redox")]
    let r: io::Result<Lease> = redox_exchange(&iface, &mac);
    #[cfg(target_os = "haiku")]
    let r: io::Result<Lease> = Err(io::Error::new(io::ErrorKind::Unsupported, "haiku DHCP: use native net_server/ifconfig"));
    #[cfg(target_os = "hurd")]
    let r: io::Result<Lease> = Err(io::Error::new(io::ErrorKind::Unsupported, "hurd DHCP: use pfinet/dhclient"));
    #[cfg(target_os = "macos")]
    let r: io::Result<Lease> = Err(io::Error::new(io::ErrorKind::Unsupported, "darwin DHCP: use ipconfig/configd"));
    #[cfg(target_os = "windows")]
    let r: io::Result<Lease> = Err(io::Error::new(io::ErrorKind::Unsupported, "windows DHCP: use netsh"));
    match r {
        Ok(lease) => Some((iface, lease)),
        Err(e) => {
            eprintln!("dhcp: own client failed on {}: {}", iface, e);
            if use_native_fallback {
                if native_dhcp(&iface).is_ok() { return None }
            }
            None
        }
    }
}

/// Configure the interface with the lease (address + default route + resolv.conf).
pub fn apply(iface: &str, lease: &Lease) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let _ = linux_iface_setup(iface, Some((lease.ip, lease.mask)));
        if let Some(r) = lease.router { let _ = linux_add_default_route(iface, r); }
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "freebsd", target_os = "dragonfly"))]
    {
        let _ = std::process::Command::new("ifconfig").args([iface, "inet", &lease.ip.to_string(), "netmask", &lease.mask.to_string(), "up"]).status();
        if let Some(r) = lease.router {
            let _ = std::process::Command::new("/sbin/route").args(["add", "default", &r.to_string()]).status();
        }
    }
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        let _ = std::process::Command::new("/sbin/ipadm").args(["create-if", iface]).status();
        #[cfg(target_os = "solaris")]
        { let _ = std::process::Command::new("/sbin/ipadm").args(["create-ip", iface]).status(); }
        let _ = std::process::Command::new("/sbin/ipadm").args(["create-addr", "-T", "static", "-a", &format!("{}/{}", lease.ip, prefix(lease.mask)), &format!("{}/v4", iface)]).status();
        if let Some(r) = lease.router {
            let _ = std::process::Command::new("/sbin/route").args(["add", "default", &r.to_string()]).status();
        }
    }
    #[cfg(target_os = "redox")]
    {
        // /etc/net already holds ip/ip_router/ip_subnet; nothing to plumb at runtime.
        let _ = iface;
    }
    #[cfg(target_os = "haiku")]
    {
        let _ = std::process::Command::new("/boot/system/bin/ifconfig")
            .args([iface, "inet", &lease.ip.to_string(), "netmask", &lease.mask.to_string()]).status();
        if let Some(r) = lease.router {
            let _ = std::process::Command::new("/boot/system/bin/route")
                .args(["add", "default", &r.to_string()]).status();
        }
    }
    #[cfg(target_os = "hurd")]
    {
        let _ = std::process::Command::new("/sbin/ifconfig")
            .args([iface, "inet", &lease.ip.to_string(), "netmask", &lease.mask.to_string()]).status();
        if let Some(r) = lease.router {
            let _ = std::process::Command::new("/sbin/route")
                .args(["add", "default", &r.to_string()]).status();
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/sbin/ifconfig")
            .args([iface, "inet", &lease.ip.to_string(), "netmask", &lease.mask.to_string(), "up"]).status();
        if let Some(r) = lease.router {
            let _ = std::process::Command::new("/sbin/route")
                .args(["add", "default", &r.to_string()]).status();
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = iface;
        let _ = std::process::Command::new("netsh.exe").args([
            "interface", "ipv4", "set", "address", "name=1", "source=static",
            &format!("addr={}", lease.ip), &format!("mask={}", lease.mask),
            &format!("gateway={}", lease.router.map(|r| r.to_string()).unwrap_or_else(|| "10.0.2.2".into())), "gwmetric=1"]).status();
    }
    if let Some(first) = lease.dns.first() {
        let _ = std::fs::write("/etc/resolv.conf", format!("nameserver {}\n", first));
    }
    Ok(())
}

fn prefix(mask: Ipv4Addr) -> u32 {
    let o = mask.octets();
    let v = u32::from_be_bytes(o);
    v.count_ones()
}

/// Full flow used by init: acquire + apply, return ip string.
pub fn run(use_native_fallback: bool) -> Option<String> {
    if let Some((iface, lease)) = acquire(use_native_fallback) {
        let _ = apply(&iface, &lease);
        return Some(lease.ip.to_string());
    }
    None
}
