# easy-vm-userland

Self-written minimal userland for the FileOS appliance OSes (Linux, NetBSD, OpenBSD,
FreeBSD, DragonFly, illumos, Solaris, Redox, Haiku, GNU/Hurd, Darwin/PureDarwin + Intel macOS
Recovery, and Windows PE): one Rust codebase, 11 targets, each linking the OS's own libc.

| target | used for |
|---|---|
| `x86_64-unknown-linux-musl` | FileOS Linux (static) |
| `x86_64-unknown-netbsd/openbsd/freebsd/dragonfly` | BSD FileOS |
| `x86_64-unknown-illumos`, `x86_64-pc-solaris` | illumos / Solaris FileOS |
| `x86_64-unknown-redox` | Redox (static relibc sysroot) |
| `x86_64-unknown-haiku` | Haiku (`-Zbuild-std` + Haiku runtime sysroot) |
| `x86_64-unknown-hurd-gnu` | GNU/Hurd (`-Zbuild-std` + Hurd glibc sysroot) |
| `x86_64-apple-darwin` | PureDarwin FileOS disk and Intel macOS Recovery (zig cc linker + libiconv stub) |
| `x86_64-pc-windows-gnu` | Windows PE (mingw linker) |

Per-OS notes:
- **Darwin** (`target_os = "macos"`): `init --starter` is a launchd LaunchDaemon on PureDarwin
  (waits for configd's DHCP on the first real ethernet interface, starts the agent, stays
  alive) and the recoveryosd replacement script on Intel macOS Recovery (falls back to the
  static slirp address 10.0.2.15 via `ifconfig`/`route` when configd is not running). The
  multicall `os` applet prints `darwin`. `detect_iface` skips `gif/stf/utun/awdl/bridge/anpi`.
- **Windows** (`target_os = "windows"`): `argv[0]` strips `\` and `.exe`; mini-sh runs applets
  as children of the same multicall executable so pipes/redirections work with Windows paths;
  `init --starter` runs `wpeutil InitializeNetwork`, waits for the slirp gateway, configures
  10.0.2.15/24 static via `netsh` if needed, starts `easy-hypervisor-agent.exe` from
  `X:\FileOS`, and stays alive. Unix-only applets (`chown`, `chroot`, `mknod`, `kill`, `id`,
  `whoami`, `uname`, `df`) have Windows implementations or no-ops. `OS_NAME = "windows"`.

It replaces busybox + coreutils + sh + the DHCP client with our own implementation:

| component | what | reused from OS |
|---|---|---|
| **multicall applets** (`crates/userland/src/applets/mod.rs`) | ls, cat, cp, mv, rm, mkdir, rmdir, ln, chmod, chown/chgrp, dd, df, du, touch, stat, readlink, realpath, basename, dirname, echo, printf, test, true/false, uname, hostname, id, whoami, sleep, sync, mktemp, tee, head, tail, wc, cut, tr, sort, uniq, find, xargs, grep, sed (s///), tar (ustar create/extract), gzip/gunzip (wrapper), sha256sum/md5sum/cksum, chroot, mknod, kill, ps, free, date | libc + syscalls only |
| **mini-sh** (`src/shell/mod.rs`) | POSIX-ish sh: quoting, `$VAR`/`${VAR}`/`$?`/`$#`/`$n`, `$(...)`/backticks, pipes, `;` `&&` `||` `&`, `>` `>>` `<` `2>`, `if/for/while/case`, builtins (`cd pwd exit export unset set shift read echo printf test exec :`), applet dispatch | libc |
| **DHCPv4 client** (`src/dhcp/mod.rs`) | DISCOVER/OFFER/REQUEST/ACK, lease parse, address+route+resolv.conf setup. Transport: Linux UDP broadcast (`SO_BINDTODEVICE`), BSD/DragonFly `/dev/bpf` raw ethernet, illumos/Solaris DLPI (falls back to native `dhcpagent`/`ipadm`) | libc sockets/ioctl/bpf |
| **init** (`src/init/mod.rs`) | PID-1 (Linux): mount devtmpfs/proc/sys/tmp, /dev nodes, hostname, DHCP, start agent, reap. Starter mode (BSD/illumos/Solaris): hostname + DHCP + agent | libc |
| **os glue** (`src/os.rs`) | chroot, sethostname, reboot/poweroff, sync, hostname | libc |

**Reused natively (not rewritten):** `mkfs/newfs/fsck`, `zpool/zfs`, `hammer2`, `disklabel`,
`installboot`, `mdconfig`/`vndconfig`/`vnconfig`, BSD/Solaris `mount*` helpers, and
`easy-hypervisor-agent` (the separate Rust agent repo).

## Build (GitHub Actions)

`.github/workflows/build-userland.yml` mirrors `easydev-org/easy-hypervisor-agent`'s matrix:
Linux (musl), Redox, Hurd, Haiku, Windows (mingw) and Darwin (zig cc) are cross-compiled on
Ubuntu; FreeBSD/NetBSD/OpenBSD/DragonFly/Solaris/illumos are built inside their own QEMU VMs
(vmactions). Each job produces `userland-<os>-amd64` (`.exe` for Windows).

Local (Linux):
```sh
cargo build --release                          # host linux-gnu
cargo build --release --target x86_64-unknown-linux-musl   # static
```

## Use

Single binary, multicall by `argv[0]` (symlink `sh`, `ls`, ... to it) or via `userland <applet>`:

```sh
userland-linux-amd64 os                 # prints "linux"
userland-linux-amd64 list               # all applet names
userland-linux-amd64 sh -c 'echo hi | wc -l'
userland-linux-amd64 printf '%s-%d\n' hello 42
userland-linux-amd64 md5sum file
userland-linux-amd64 dhcp --no-native   # self-written DHCP client only
userland-linux-amd64 init               # PID 1 mode (mounts, DHCP, agent)
```

## Layout

```
crates/userland/src/
  main.rs          multicall dispatcher
  applets/mod.rs   coreutils applets
  shell/mod.rs     mini-sh
  dhcp/mod.rs      DHCPv4 client (per-OS transports)
  init/mod.rs      PID1 / starter / dhcp subcommand
  os.rs            per-OS syscall glue
  crypto.rs        sha256/md5
.github/workflows/build-userland.yml
```

## License

MIT. (Reused native OS binaries remain under their own OS licenses.)
