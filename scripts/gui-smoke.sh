#!/usr/bin/env bash
# Opens the GUI prototype on the real screen and checks that it stays up and starts a
# daemon, then takes a screenshot with a download running:
#
#   scripts/gui-smoke.sh <puppy-gui> <puppy> <screenshot.png>
#
# Everything lives in a throwaway PUPPY_HOME. Runs on macOS, in the Git Bash shell of
# GitHub's Windows runners, and on Linux under a display (xvfb-run; needs ImageMagick).
set -euo pipefail

gui=${1:?usage: scripts/gui-smoke.sh <puppy-gui> <puppy> <screenshot.png>}
puppy=${2:?missing the puppy binary}
shot=${3:?missing the screenshot path}
root=$(cd "$(dirname "$0")/.." && pwd)

# Short on purpose: macOS limits a socket's path to about 100 bytes.
home=$(mktemp -d /tmp/pgXXXXXX)
native() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }
PUPPY_HOME=$(native "$home")
PUPPY_BIN=$(native "$puppy")
export PUPPY_HOME PUPPY_BIN
mkdir -p "$home/config"
printf 'download_dir = "%s/out"\n[update]\ncheck = false\n' "$PUPPY_HOME" >"$home/config/config.toml"

python=$(command -v python3 || command -v python)
"$python" "$root/docs/demo_server.py" 8642 ubuntu-24.04-desktop.iso=1G small.bin=3M &
server=$!
"$gui" >"$home/gui.log" 2>&1 &
window=$!
cleanup() {
  echo "--- the window's output:"
  cat "$home/gui.log"
  kill "$window" 2>/dev/null || true
  "$puppy" stop >/dev/null 2>&1 || true
  kill "$server" 2>/dev/null || true
  rm -rf "$home" || true
}
trap cleanup EXIT

fail() { echo "error: $1" >&2; exit 1; }
# Only the window can have started this daemon: nothing else uses this PUPPY_HOME yet.
for _ in $(seq 60); do
  [[ -s $home/data/puppyd.pid ]] && break
  kill -0 "$window" 2>/dev/null || fail "the window closed by itself"
  sleep 0.5
done
[[ -s $home/data/puppyd.pid ]] || fail "the window did not start a daemon"

"$puppy" add http://127.0.0.1:8642/small.bin
"$puppy" add http://127.0.0.1:8642/ubuntu-24.04-desktop.iso
sleep 8
kill -0 "$window" 2>/dev/null || fail "the window closed by itself"

case $(uname -s) in
  Darwin) screencapture -x "$shot" ;;
  MINGW* | MSYS*)
    SHOT=$(cygpath -w "$shot") powershell -NoProfile -Command '
      Add-Type -AssemblyName System.Windows.Forms, System.Drawing
      $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
      $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height
      [System.Drawing.Graphics]::FromImage($i).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
      $i.Save($env:SHOT)'
    ;;
  *) import -window root "$shot" ;;
esac
"$puppy" ls
echo "ok: the window is up and its daemon downloads"
