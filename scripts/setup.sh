#!/bin/bash
# First-run and pre-build setup for Collector on macOS. Installs whatever is missing of the
# minimum toolchain; prints nothing and changes nothing when everything is already there.
#
#   bash scripts/setup.sh [--dry-run]      # fresh Mac: run this once in Terminal
#   npm run setup                          # same, via scripts/lifecycle.mjs
#
# Runs by itself before every build: npm run build / tauri:dev / tauri:build (lifecycle.mjs) and
# builds Claude starts (scripts/claude-build-hook.mjs). --dry-run only lists what would be
# installed. Windows counterpart: scripts/setup.ps1.
#
# What it installs, smallest option of each (no Homebrew, no Xcode app):
#   1. Xcode Command Line Tools (compiler, linker, SDK). Silent when sudo needs no password,
#      otherwise macOS shows its one-click install dialog and this script waits for it.
#   2. Rust through rustup, --profile minimal (no docs, clippy or rustfmt).
#   3. Node.js LTS from nodejs.org into ~/.local/node, added to PATH in ~/.zprofile.
#   4. npm packages (npm ci) when package-lock.json differs from the last install.
#   5. The ffmpeg sidecar in src-tauri/bin (scripts/fetch-ffmpeg.mjs) when missing.
# WebView is part of macOS. Downloads go to $TMPDIR/collector-setup, deleted at the end.
# Written for the bash 3.2 that ships with macOS.
set -euo pipefail

DRY=0
for a in "$@"; do
  case "$a" in
    --dry-run) DRY=1 ;;
    *) echo "setup.sh: unknown option $a" >&2; exit 2 ;;
  esac
done

[ "$(uname -s)" = Darwin ] || { echo "setup.sh is for macOS; on Windows run scripts\\setup.cmd" >&2; exit 1; }
ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
[ -f "$ROOT/src-tauri/tauri.conf.json" ] || { echo "not a Collector checkout: $ROOT" >&2; exit 1; }

# Real CPU, also under Rosetta (uname -m says x86_64 there).
if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then
  ARCH=arm64; TRIPLE=aarch64-apple-darwin
else
  ARCH=x64; TRIPLE=x86_64-apple-darwin
fi
TMP_DIR="${TMPDIR:-/tmp}/collector-setup"
CARGO_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
NODE_DIR="$HOME/.local/node"
MISSING=""
PATH_CHANGED=0
trap 'rm -rf "$TMP_DIR"' EXIT

say() { echo "[setup] $*"; }
# need <what>: records a missing piece; true when it should be installed now (not a dry run).
need() { MISSING="$MISSING
  - $1"; [ "$DRY" = 0 ]; }
# quiet <what> <command...>: runs with output in a log; shows its tail only when it fails.
quiet() {
  local what=$1; shift
  mkdir -p "$TMP_DIR"
  if ! "$@" >"$TMP_DIR/out.log" 2>&1; then
    tail -n 30 "$TMP_DIR/out.log" >&2
    echo "$what failed" >&2
    exit 1
  fi
}

# --- 1. Xcode Command Line Tools ---------------------------------------------------------------
if ! xcode-select -p >/dev/null 2>&1; then
  if need "Xcode Command Line Tools"; then
    say "Installing Xcode Command Line Tools..."
    if sudo -n true 2>/dev/null; then
      # Headless route: softwareupdate lists the CLT package while this marker file exists.
      marker=/tmp/.com.apple.dt.CommandLineTools.installondemand.in-progress
      touch "$marker"
      label=$(softwareupdate -l 2>/dev/null | sed -n 's/^[[:space:]]*\* Label: \(Command Line Tools.*\)$/\1/p' | tail -n 1)
      [ -z "$label" ] || sudo -n softwareupdate -i "$label" >/dev/null 2>&1 || true
      rm -f "$marker"
    fi
    if ! xcode-select -p >/dev/null 2>&1; then
      xcode-select --install >/dev/null 2>&1 || true
      say "Click Install in the macOS dialog; waiting for the Command Line Tools..."
      i=0
      until xcode-select -p >/dev/null 2>&1; do
        sleep 5; i=$((i + 1))
        [ "$i" -lt 720 ] || { echo "Command Line Tools were not installed within an hour" >&2; exit 1; }
      done
    fi
  fi
fi

# --- 2. Rust ------------------------------------------------------------------------------------
[ ! -x "$CARGO_BIN/cargo" ] || export PATH="$CARGO_BIN:$PATH"
if ! command -v cargo >/dev/null 2>&1; then
  if need "Rust (rustup, minimal profile)"; then
    say "Installing Rust (minimal profile)..."
    mkdir -p "$TMP_DIR"
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "$TMP_DIR/rustup-init.sh"
    # rustup adds ~/.cargo/env to the shell profiles itself.
    quiet "Rust install" sh "$TMP_DIR/rustup-init.sh" -y --profile minimal --default-toolchain stable
    export PATH="$CARGO_BIN:$PATH"; PATH_CHANGED=1
  fi
fi

# --- 3. Node.js (Vite 8 needs 20.19+ or 22.12+) ---------------------------------------------------
node_ok() {
  command -v node >/dev/null 2>&1 || return 1
  local v major rest minor
  v=$(node -v 2>/dev/null | sed 's/^v//'); major=${v%%.*}; rest=${v#*.}; minor=${rest%%.*}
  [ "$major" -ge 23 ] || { [ "$major" -eq 22 ] && [ "$minor" -ge 12 ]; } || { [ "$major" -eq 20 ] && [ "$minor" -ge 19 ]; }
}
[ ! -x "$NODE_DIR/bin/node" ] || export PATH="$NODE_DIR/bin:$PATH"
if ! node_ok; then
  if need "Node.js LTS ($NODE_DIR)"; then
    [ ! -e "$NODE_DIR" ] || { echo "$NODE_DIR exists but holds no usable Node.js; remove it and run setup again" >&2; exit 1; }
    # index.json has one release per line, newest first.
    ver=$(curl -fsSL https://nodejs.org/dist/index.json | grep -v '"lts":false' | grep "osx-$ARCH-tar" |
      grep -m 1 -o '"version":"v[0-9.]*"' | cut -d'"' -f4) || true
    [ -n "$ver" ] || { echo "could not find a Node.js LTS release" >&2; exit 1; }
    say "Installing Node.js $ver..."
    mkdir -p "$TMP_DIR" "$NODE_DIR"
    curl -fsSL "https://nodejs.org/dist/$ver/node-$ver-darwin-$ARCH.tar.gz" -o "$TMP_DIR/node.tar.gz"
    tar -xzf "$TMP_DIR/node.tar.gz" -C "$NODE_DIR" --strip-components 1
    export PATH="$NODE_DIR/bin:$PATH"; PATH_CHANGED=1
    line='export PATH="$HOME/.local/node/bin:$PATH"'
    grep -qsF "$line" "$HOME/.zprofile" || printf '\n# Node.js for Collector (scripts/setup.sh)\n%s\n' "$line" >>"$HOME/.zprofile"
  fi
fi

# --- 4. npm packages ----------------------------------------------------------------------------
# A stamp holding package-lock.json's hash marks the last install; a checkout that only touched
# the lock file's time does not trigger a reinstall.
LOCK="$ROOT/package-lock.json"
MODULES="$ROOT/node_modules"
STAMP="$MODULES/.collector-setup"
HASH=$(shasum -a 256 "$LOCK" | cut -d' ' -f1)
HAVE=""
if [ -f "$STAMP" ]; then
  HAVE=$(cat "$STAMP")
elif [ -f "$MODULES/.package-lock.json" ] && [ ! "$LOCK" -nt "$MODULES/.package-lock.json" ]; then
  HAVE=$HASH   # installed before this script existed
fi
if [ "$HAVE" != "$HASH" ]; then
  if need "npm packages (npm ci)"; then
    say "Installing npm packages..."
    (cd "$ROOT" && quiet "npm ci" npm ci --no-audit --no-fund --loglevel=error)
    HAVE=$HASH
  fi
fi
if [ "$DRY" = 0 ] && [ "$HAVE" = "$HASH" ] && [ -d "$MODULES" ] && [ "$(cat "$STAMP" 2>/dev/null)" != "$HASH" ]; then
  printf '%s' "$HASH" >"$STAMP"
fi

# --- 5. ffmpeg sidecar --------------------------------------------------------------------------
if [ ! -x "$ROOT/src-tauri/bin/ffmpeg-$TRIPLE" ]; then
  if need "ffmpeg sidecar (src-tauri/bin)"; then
    say "Downloading ffmpeg..."
    (cd "$ROOT" && quiet "ffmpeg download" node scripts/fetch-ffmpeg.mjs --target "$TRIPLE")
  fi
fi

# --- done ---------------------------------------------------------------------------------------
if [ "$DRY" = 1 ]; then
  if [ -z "$MISSING" ]; then echo "Setup: nothing to install."; else echo "Setup would install:$MISSING"; fi
elif [ "$PATH_CHANGED" = 1 ]; then
  say "Done. Open a new terminal to pick up the updated PATH."
fi
