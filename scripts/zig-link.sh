#!/bin/sh
# Linker wrapper for tier-3 targets using `zig cc` (provides the target libc/libm/etc. sysroot).
# Usage: ZIG_TARGET=x86_64-netbsd scripts/zig-link.sh <rustc link args...>
t="${ZIG_TARGET:-x86_64-netbsd}"
args=""
for a in "$@"; do
  case "$a" in
    --*) args="$args -Wl,$a" ;;
    *) args="$args $a" ;;
  esac
done
exec zig cc -target "$t" $args
