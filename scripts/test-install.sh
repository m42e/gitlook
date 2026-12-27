#!/usr/bin/env bash
# Try the installer and `gitlook self-update` against a pretend release server.
# Usage: scripts/test-install.sh PATH_TO_BINARY ASSET_NAME
set -euo pipefail

binary=$1
asset=$2
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
server=
trap 'kill $server 2>/dev/null || true; rm -rf "$work"' EXIT

fail() { echo "FAILED: $*" >&2; exit 1; }
hash_of() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
python=$(command -v python3 || command -v python)

windows=false
exe=
case $(uname -s) in MINGW* | MSYS*) windows=true; exe=.exe ;; esac

mkdir "$work/files" "$work/bin dir"
cp "$binary" "$work/files/$asset"
(cd "$work/files" && echo "$(hash_of "$asset")  $asset" > SHA256SUMS)

serve() { # version
  if [ -n "$server" ]; then kill "$server"; wait "$server" 2>/dev/null || true; fi
  rm -f "$work/port"
  "$python" "$(native "$root/scripts/release_server.py")" "$(native "$work/files")" "$1" "$(native "$work/port")" &
  server=$!
  for _ in $(seq 300); do [ -s "$work/port" ] && break; sleep 0.1; done
  [ -s "$work/port" ] || fail "the pretend release server did not start"
  GITLOOK_RELEASES=http://127.0.0.1:$(cat "$work/port")
  export GITLOOK_RELEASES
}

GITLOOK_INSTALL_DIR=$(native "$work/bin dir")
export GITLOOK_INSTALL_DIR
installed="$work/bin dir/gitlook$exe"
install() {
  if $windows; then
    powershell -NoProfile -ExecutionPolicy Bypass -File "$(native "$root/install.ps1")"
  else
    sh "$root/install.sh"
  fi
}
leftovers() { find "$work/bin dir" -name '.gitlook-*'; }

version=v$("$binary" --version | tr -d '\r' | cut -d' ' -f2)

echo "== install"
serve "$version"
install
"$installed" --version
echo "== install again, with a fixed version"
GITLOOK_VERSION=$version install
GITLOOK_VERSION=v0.0.0 install > "$work/log" 2>&1 && fail "installed a version that does not exist"
cat "$work/log"
$windows || grep -q "could not download" "$work/log" || fail "unclear error for a missing version"

echo "== update when up to date"
"$installed" self-update | grep "up to date" || fail "should be up to date"

echo "== update to a newer version"
printf x >> "$work/files/$asset" # still runs, but can be told apart
(cd "$work/files" && echo "$(hash_of "$asset")  $asset" > SHA256SUMS)
serve v99.0.0
"$installed" self-update
[ "$(hash_of "$installed")" = "$(hash_of "$work/files/$asset")" ] || fail "was not replaced"
"$installed" --version

echo "== incomplete release"
mv "$work/files/$asset" "$work/hidden"
"$installed" self-update > "$work/log" 2>&1 && fail "updated without a download"
cat "$work/log"
grep -q "the download failed" "$work/log" || fail "unclear error for a missing file"
mv "$work/hidden" "$work/files/$asset"

echo "== damaged download"
before=$(hash_of "$installed")
printf y >> "$work/files/$asset"
"$installed" self-update && fail "accepted a wrong checksum"
install && fail "installed with a wrong checksum"
[ "$(hash_of "$installed")" = "$before" ] || fail "changed by a damaged download"
[ -z "$(leftovers)" ] || fail "left files behind: $(leftovers)"
"$installed" --version
echo "All good."
