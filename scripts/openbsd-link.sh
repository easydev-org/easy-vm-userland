#!/bin/sh
# OpenBSD: replace the dynamic -lc++abi (absent on the trimmed FileOS disk) with the static
# archive shipped in base. Positional-arg rewrite keeps this POSIX-sh (OpenBSD has no bash).
i=0; n=$#
while [ "$i" -lt "$n" ]; do
  a=$1; shift
  case "$a" in
    -lc++abi) set -- "$@" /usr/lib/libc++abi.a ;;
    *) set -- "$@" "$a" ;;
  esac
  i=$((i + 1))
done
exec cc "$@"
