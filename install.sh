#!/bin/sh
# Install gitlook on Linux or macOS:
#   curl -fsSL https://raw.githubusercontent.com/m42e/gitlook/main/install.sh | sh
#
# GITLOOK_VERSION      version to install, like v0.1.0 (default: latest)
# GITLOOK_INSTALL_DIR  where to put the program (default: ~/.local/bin)
set -eu

fail() {
  echo "gitlook: $*" >&2
  exit 1
}

fetch() { # url file
  if command -v curl >/dev/null 2>&1; then
    # No --retry: with it, the curl of macOS reports success for failed downloads.
    curl -fsSL -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    fail "curl or wget is needed"
  fi || fail "could not download $1"
}

# Everything is in a function, so that a partial download of this script does nothing.
main() {
  releases=${GITLOOK_RELEASES:-https://github.com/m42e/gitlook/releases}
  dir=${GITLOOK_INSTALL_DIR:-$HOME/.local/bin}
  version=${GITLOOK_VERSION:-}

  case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) fail "no release for $(uname -s). On Windows use install.ps1, see the README" ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=amd64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) fail "no release for $(uname -m)" ;;
  esac
  # A shell that runs in Rosetta claims to be on Intel.
  if [ "$os" = darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
    arch=arm64
  fi

  file=gitlook-$os-$arch
  if [ -n "$version" ]; then
    url=$releases/download/v${version#v}
  else
    url=$releases/latest/download
  fi

  mkdir -p "$dir" || fail "can't create $dir"
  # Next to its destination, so that the last step is a simple rename.
  tmp=$(mktemp -d "$dir/.gitlook-install.XXXXXX") || fail "can't write to $dir"
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 1' HUP INT TERM

  echo "Downloading $file ..."
  fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS"
  fetch "$url/$file" "$tmp/$file"

  expected=$(awk -v f="$file" '{ sub(/^\*/, "", $2) } $2 == f { print $1 }' "$tmp/SHA256SUMS")
  [ -n "$expected" ] || fail "this release has no checksum for $file"
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$tmp/$file")
  elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$tmp/$file")
  else
    fail "sha256sum or shasum is needed"
  fi
  [ "${actual%% *}" = "$expected" ] || fail "the download is damaged (wrong checksum)"

  chmod 755 "$tmp/$file"
  installed=$("$tmp/$file" --version) || fail "the program does not run on this machine"
  mv -f "$tmp/$file" "$dir/gitlook"
  echo "Installed $installed to $dir/gitlook"

  case ":$PATH:" in
    *":$dir:"*) ;;
    *) echo "$dir is not in your PATH. Add this to your shell profile:"
       echo "  export PATH=\"$dir:\$PATH\"" ;;
  esac
  command -v git >/dev/null 2>&1 || echo "Note: gitlook needs git, which was not found."
}

main
