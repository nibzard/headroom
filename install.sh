#!/bin/sh
set -eu

version=v0.7.4
base_url="https://github.com/nibzard/headroom/releases/download/$version"
install_dir=${ROOM_INSTALL_DIR:-"$HOME/.local/bin"}

case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) printf '%s\n' 'Prebuilt binaries are available for Linux and macOS. See the README for source installation.' >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) printf '%s\n' 'No binary for this architecture. See the README for source installation.' >&2; exit 1 ;;
esac
asset=room-$os-$arch

case "$install_dir" in
    /*) ;;
    *) install_dir=$PWD/$install_dir ;;
esac
mkdir -p "$install_dir"
destination=$install_dir/room
if [ -d "$destination" ]; then
    printf 'Cannot install room over the directory %s\n' "$destination" >&2
    exit 1
fi

tmp_dir=$(mktemp -d "$install_dir/.room.XXXXXX")
trap 'rm -rf "$tmp_dir"' 0
trap 'exit 1' HUP INT TERM
curl -fsSL --proto '=https' "$base_url/$asset" -o "$tmp_dir/room"
curl -fsSL --proto '=https' "$base_url/$asset.sha256" -o "$tmp_dir/sha256"
read -r expected < "$tmp_dir/sha256"
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$tmp_dir/room")
else
    actual=$(shasum -a 256 "$tmp_dir/room")
fi
if [ "${actual%% *}" != "$expected" ]; then
    printf 'Checksum mismatch for %s\n' "$asset" >&2
    exit 1
fi

chmod 755 "$tmp_dir/room"
mv -f "$tmp_dir/room" "$destination"
printf 'Installed room %s at %s\n' "$version" "$destination"
case ":${PATH:-}:" in
    *":$install_dir:"*) ;;
    *) printf 'Add %s to PATH to run room by name.\n' "$install_dir" ;;
esac
