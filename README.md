# easy-vm-userland

Self-written minimal userland for the **7 FileOS appliance OSes** (Linux, NetBSD, OpenBSD,
FreeBSD, DragonFly, illumos, Solaris): one Rust codebase, 7 targets, each linking the OS's own libc.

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

## Build (7 OS, GitHub Actions)

`.github/workflows/build-userland.yml` mirrors `easydev-org/easy-hypervisor-agent`'s matrix:
Linux is cross-compiled static musl on Ubuntu; FreeBSD/NetBSD/OpenBSD/DragonFly/Solaris/illumos are
built inside their own QEMU VMs (vmactions). Each job produces `userland-<os>-amd64`.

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
