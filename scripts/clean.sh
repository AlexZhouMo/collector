#!/bin/bash
# Post-build cleanup for macOS: the same rules as `scripts/clean.ps1` on Windows.
# Run through `node scripts/lifecycle.mjs clean` (npm run clean:post), which picks the script for
# the current OS; it runs after every build (postbuild, tauri:build, tauri:dev, Claude's hook).
#
#   bash scripts/clean.sh [--dry-run] [--keep-cache] [--quiet]
#
# Space first (user request, 2026-12-02): every build cache goes, the next build is a full one.
#   - always: dist, target/release/{incremental,examples,collector.d,seed,deps,build,.fingerprint},
#     and target/debug (kept while `tauri dev` or a debug collector is running)
#   - dependency caches (skipped with --keep-cache or while cargo/rustc runs): the direct children
#     of ~/.cargo/registry/src (re-unpacked from registry/cache, no download) and the npm cache
#   - kept: target/release/collector, target/release/bundle (installers), src-tauri/bin
# Does nothing while a build is running (cargo, rustc, `tauri build`, `vite build`).
#
# CLEANUP IS A FIXED WHITELIST: only the paths named below, checked to be <root>/dist, under
# <root>/src-tauri/target, or a direct child of ~/.cargo/registry/src. Never add wildcard or
# recursive deletes of the project here (an earlier Windows version wiped the working tree).
# Written for the bash 3.2 that ships with macOS.
set -eu

DRY=0 KEEP=0 QUIET=0
for a in "$@"; do
  case "$a" in
    --dry-run) DRY=1 ;;
    --keep-cache) KEEP=1 ;;
    --quiet) QUIET=1 ;;
    *) echo "clean.sh: unknown option $a" >&2; exit 2 ;;
  esac
done

ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
[ -f "$ROOT/src-tauri/tauri.conf.json" ] || { echo "not a Collector checkout: $ROOT" >&2; exit 1; }
DIST="$ROOT/dist"
TARGET="$ROOT/src-tauri/target"
REL="$TARGET/release"
CARGO_SRC="${CARGO_HOME:-$HOME/.cargo}/registry/src"
FREED_KB=0

say() { [ "$QUIET" = 1 ] || echo "$@"; }
mb() { awk -v k="${1:-0}" 'BEGIN { printf "%.1f", k / 1024 }'; }

if pgrep -x cargo >/dev/null 2>&1 || pgrep -x rustc >/dev/null 2>&1 ||
   pgrep -f '(tauri|vite)(\.js)?"? build' >/dev/null 2>&1; then
  echo "Post-build cleanup skipped: a build is running."
  exit 0
fi

JUNK="$DIST
$REL/incremental
$REL/examples
$REL/collector.d
$REL/seed
$REL/deps
$REL/build
$REL/.fingerprint"
if pgrep -f 'tauri(\.js)?"? dev' >/dev/null 2>&1 || pgrep -f "$TARGET/debug/collector" >/dev/null 2>&1; then
  say "target/debug kept: tauri dev / a debug build is running."
else
  JUNK="$JUNK
$TARGET/debug"
fi

remove() {   # remove <path> <label>: delete one whitelisted path and count its size
  local p=$1 kb
  [ -e "$p" ] || [ -L "$p" ] || return 0
  kb=$(du -sk "$p" 2>/dev/null | cut -f1)
  FREED_KB=$((FREED_KB + ${kb:-0}))
  [ "$DRY" = 1 ] || rm -rf -- "$p"
  say "$(printf '  %9s MB  %s' "$(mb "$kb")" "$2")"
}

[ "$DRY" = 1 ] && say "Dry run - nothing will be deleted:"
OLDIFS=$IFS; IFS='
'
for p in $JUNK; do
  case "$p" in
    "$DIST"|"$TARGET"/*) ;;
    *) echo "refusing to delete outside build output: $p" >&2; exit 1 ;;
  esac
  remove "$p" "${p#"$ROOT"/}"
done
IFS=$OLDIFS

if [ "$KEEP" = 0 ]; then
  if pgrep -x cargo >/dev/null 2>&1 || pgrep -x rustc >/dev/null 2>&1; then
    say "Dependency caches kept: cargo/rustc is running."
  else
    if [ -d "$CARGO_SRC" ]; then
      src=$(cd "$CARGO_SRC" && pwd -P)
      for d in "$src"/*; do
        [ -d "$d" ] || continue
        [ "$(dirname "$d")" = "$src" ] || { echo "refusing to delete outside cargo registry src: $d" >&2; exit 1; }
        remove "$d" "$d"
      done
    fi
    npm_cache="${npm_config_cache:-$HOME/.npm}/_cacache"
    if [ -d "$npm_cache" ]; then
      kb=$(du -sk "$npm_cache" 2>/dev/null | cut -f1)
      FREED_KB=$((FREED_KB + ${kb:-0}))
      if [ "$DRY" = 0 ] && command -v npm >/dev/null 2>&1; then npm cache clean --force >/dev/null 2>&1 || true; fi
      say "$(printf '  %9s MB  %s (npm cache clean)' "$(mb "$kb")" "$npm_cache")"
    fi
  fi
fi

MB=$(mb "$FREED_KB")
FREE_GB=$(df -k "$ROOT" | awk 'NR==2 { printf "%.2f", $4 / 1048576 }')
if [ "$DRY" = 1 ]; then
  printf 'Dry run: would free %s MB; %s GB free.\n' "$MB" "$FREE_GB"
else
  printf 'Post-build cleanup: freed %s MB; %s GB free.\n' "$MB" "$FREE_GB"
fi
