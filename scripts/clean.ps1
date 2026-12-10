# Post-build cleanup for Collector on Windows. macOS counterpart: scripts/clean.sh (same rules).
#
#   powershell -ExecutionPolicy Bypass -File scripts\clean.ps1            # after any build
#   powershell -ExecutionPolicy Bypass -File scripts\clean.ps1 -All       # also installer bundles (deploy, npm run clean:win)
#   add -DryRun to list what would be deleted, -KeepCache to keep caches, -Quiet for a one-line summary
#
# Runs by itself after every build: npm run build / tauri:dev / tauri:build (through
# scripts/lifecycle.mjs clean), npm run deploy:win (deploy.ps1 calls it with -All), and builds
# Claude starts (scripts/claude-build-hook.mjs).
#
# Disk space comes first (user request, 2026-12-02): every build cache goes, target\debug and the
# release deps/build/.fingerprint, so the next build is a full one. Without -All it does nothing
# while a build is running, keeps target\debug while `tauri dev` or a debug collector.exe is running
# (its files are in use), and keeps installer bundles (a build that made them was asked for an
# installer). -All is the deploy cleanup: it also deletes target\release\bundle (deploy runs the exe
# in place); with -KeepCache it keeps the release deps/build/.fingerprint.
#
# Both modes also clear two dependency caches outside the project (skipped with -KeepCache, and
# while any cargo/rustc is running): the unpacked crate sources under ~\.cargo\registry\src (cargo
# unpacks them again from registry\cache, no download) and the npm download cache.
#
# CLEANUP IS A FIXED WHITELIST. It deletes only the paths named in $Junk below, and only if they
# resolve to <root>\dist, somewhere under <root>\src-tauri\target, or a direct child of
# ~\.cargo\registry\src (the folder itself is kept so it stays NTFS-compressed). Do NOT add wildcard or
# recursive scans of the project here: an earlier version did (Get-ChildItem -Include is silently
# ignored with -LiteralPath on PowerShell 5.1) and wiped the whole working tree.
#
# Kept ASCII-only on purpose: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
param(
    [switch]$All,
    [switch]$DryRun,
    [switch]$KeepCache,
    [switch]$Quiet
)

$ErrorActionPreference = "Stop"
$Root    = Split-Path -Parent $PSScriptRoot
$Dist    = Join-Path $Root "dist"
$Target  = Join-Path $Root "src-tauri\target"
$Release = Join-Path $Target "release"

if (-not (Test-Path -LiteralPath (Join-Path $Root "src-tauri\tauri.conf.json"))) {
    throw "not a Collector checkout: $Root"
}

# Paths that are safe to delete after a build. Nothing else is ever touched.
$DebugDir = Join-Path $Target "debug"        # cargo check / test / tauri dev output
$Junk = @(
    $Dist,                                   # frontend bundle, already embedded in the exe
    (Join-Path $Release "incremental"),
    (Join-Path $Release "examples"),
    (Join-Path $Release "collector.d"),
    (Join-Path $Release "collector.pdb"),
    # Copy of src-tauri\resources\seed plus docs\subtitles (as seed\subtitles-src), ~180 MB, that
    # tauri build places beside the exe. It is only read on start, to fill a new app data folder and
    # to refresh the subtitle library; the originals stay in the repo. Removed at the user's request
    # (2026-11-16) to save space.
    (Join-Path $Release "seed"),
    # Left over from before ffprobe was dropped (ffmpeg now probes); no longer produced by builds.
    (Join-Path $Release "ffprobe.exe")
)
# Cargo intermediates. .fingerprint must go together with deps/build.
$ReleaseCache = @((Join-Path $Release "deps"), (Join-Path $Release "build"), (Join-Path $Release ".fingerprint"))

$script:Freed = 0
function Say([string]$Msg) { if (-not $Quiet) { $Msg } }

function Get-FreeGB { [math]::Round((Get-PSDrive -Name ([IO.Path]::GetPathRoot($Root).Substring(0, 1))).Free / 1GB, 2) }

# Unpacked crate sources (cargo re-unpacks them from registry\cache). Only its direct children are
# deleted, never the folder itself.
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$CargoSrc = Join-Path $CargoHome "registry\src"

if ($All) {
    $Junk += (Join-Path $Release "bundle"), $DebugDir
    if (-not $KeepCache) { $Junk += $ReleaseCache }
} else {
    # Never clean under a running build: cargo/rustc, or node running `tauri build` / `vite build`.
    $procs = @(Get-CimInstance Win32_Process -Filter "Name='cargo.exe' OR Name='rustc.exe' OR Name='node.exe'" -ErrorAction SilentlyContinue)
    $busy = @($procs | Where-Object { $_.Name -ne "node.exe" -or $_.CommandLine -match '(tauri|vite)(\.js|\.cmd)?"?\s+build' })
    if ($busy.Count -gt 0) {
        "Post-build cleanup skipped: a build is running ({0})." -f (($busy | ForEach-Object Name | Sort-Object -Unique) -join ", ")
        exit 0
    }
    $devRunning = @($procs | Where-Object { $_.Name -eq "node.exe" -and $_.CommandLine -match 'tauri(\.js|\.cmd)?"?\s+dev' }).Count -gt 0 -or
        @(Get-Process collector -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($DebugDir + "\", [System.StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
    # Space first: build caches always go; the next build is a full one.
    $Junk += $ReleaseCache
    if ($devRunning) { Say "target\debug kept: tauri dev / a debug build is running." } else { $Junk += $DebugDir }
}

function Get-SizeBytes([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return 0 }
    $item = Get-Item -LiteralPath $Path -Force
    if (-not $item.PSIsContainer) { return $item.Length }
    $sum = (Get-ChildItem -LiteralPath $Path -Recurse -Force -File -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum).Sum
    if ($null -eq $sum) { return 0 }
    return $sum
}

function Test-Deletable([string]$Full) {
    if ($Full -eq $Dist) { return $true }
    return $Full.StartsWith($Target + "\", [System.StringComparison]::OrdinalIgnoreCase)
}

function Invoke-Cleanup {
    if ($DryRun) { Say "Dry run - nothing will be deleted:" } else { Say "Cleaning build leftovers..." }
    foreach ($p in $Junk) {
        if (-not (Test-Path -LiteralPath $p)) { continue }
        $full = (Resolve-Path -LiteralPath $p).Path
        if (-not (Test-Deletable $full)) { throw "refusing to delete outside build output: $full" }
        $size = Get-SizeBytes $full
        if (-not $DryRun) { Remove-Item -LiteralPath $full -Recurse -Force -Confirm:$false }
        $script:Freed += $size
        Say ("  {0,9:N1} MB  {1}" -f ($size / 1MB), $full.Substring($Root.Length + 1))
    }
}

# Dependency caches outside the project: the direct children of ~\.cargo\registry\src and the npm
# download cache. Checked for a running cargo/rustc at the moment of cleaning, because one still
# running after our own build belongs to another project.
function Clear-DependencyCaches {
    if ($KeepCache) { return }
    if (@(Get-Process cargo, rustc -ErrorAction SilentlyContinue).Count -gt 0) {
        Say "Dependency caches kept: cargo/rustc is running."
        return
    }
    if (Test-Path -LiteralPath $CargoSrc) {
        $srcFull = (Resolve-Path -LiteralPath $CargoSrc).Path
        foreach ($d in @(Get-ChildItem -LiteralPath $srcFull -Directory -Force)) {
            if ((Split-Path -Parent $d.FullName) -ne $srcFull) { throw "refusing to delete outside cargo registry src: $($d.FullName)" }
            $size = Get-SizeBytes $d.FullName
            if (-not $DryRun) { Remove-Item -LiteralPath $d.FullName -Recurse -Force -Confirm:$false }
            $script:Freed += $size
            Say ("  {0,9:N1} MB  {1}" -f ($size / 1MB), $d.FullName)
        }
    }
    $npmCache = Join-Path $env:LOCALAPPDATA "npm-cache\_cacache"
    if (Test-Path -LiteralPath $npmCache) {
        $size = Get-SizeBytes $npmCache
        # Through cmd.exe: `npm` may resolve to npm.ps1, whose stderr warning ("using --force")
        # PowerShell 5.1 turns into a terminating error under $ErrorActionPreference = "Stop".
        if (-not $DryRun) { & $env:ComSpec /d /c "npm cache clean --force >nul 2>&1" }
        $script:Freed += $size
        Say ("  {0,9:N1} MB  {1} (npm cache clean)" -f ($size / 1MB), $npmCache)
    }
}

Invoke-Cleanup
Clear-DependencyCaches
$label = if ($DryRun) { "Dry run: would free" } elseif ($All) { "Cleanup: freed" } else { "Post-build cleanup: freed" }
"{0} {1:N1} MB; {2} GB free." -f $label, ($script:Freed / 1MB), (Get-FreeGB)
