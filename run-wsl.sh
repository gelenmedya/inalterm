#!/usr/bin/env bash
# Starts the last quick build (`--profile fast`) from WSL, under a name of its own.
#
# Windows keeps parts of a program it has run from \\wsl.localhost. Start a newer build under the same name while the
# older one is open, and it gets a mix of the two, which crashes both. So every build runs as `tyrus-<hash>.exe`.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"
dir=target/x86_64-pc-windows-msvc/fast
name=tyrus-$(md5sum "$dir/tyrus.exe" | cut -c1-8).exe

# copies of older builds go, but not one that is still open (or when Windows does not say what is)
if running=$(cd /mnt/c && /mnt/c/Windows/System32/tasklist.exe /FO CSV /NH 2>/dev/null) && [ -n "$running" ]; then
    for old in "$dir"/tyrus-????????.exe; do
        [ -e "$old" ] || continue
        case "$running" in *"$(basename "$old")"*) continue ;; esac
        [ "$(basename "$old")" = "$name" ] || rm -f "$old"
    done
fi

# whole or not at all: a copy that was cut short must not be taken for the program
if [ ! -e "$dir/$name" ]; then
    cp "$dir/tyrus.exe" "$dir/$name.part"
    mv "$dir/$name.part" "$dir/$name"
fi
exec "./$dir/$name" "$@"
