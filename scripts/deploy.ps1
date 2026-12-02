# Rebuild, deploy, clean up, and start Collector on Windows.
#
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1            # build + clean + start
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -CleanOnly # cleanup only
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -DryRun    # list what cleanup would delete
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -KeepCache # keep cargo cache (faster next build)
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -NoStart   # do not launch the app
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -PostBuild # cleanup after any other build
#
# -PostBuild is the cleanup that runs after every other build (cargo build/check/test, vite build,
# npm run tauri:build; scripts/post-build-clean.mjs runs it after builds Claude starts). It
# always removes the leftovers nothing reads during development (dist, release pdb/seed copy...;
# installer bundles are kept), but keeps the incremental caches (target\debug and the release deps/build/.fingerprint)
# while C: has at least -MinFreeGB free, so the next build stays fast. Below that it removes them
# too. It does nothing while a build is running, and keeps target\debug while `tauri dev` or a
# debug collector.exe is running. Combine with -DryRun to preview.
#
# The app is run straight from src-tauri\target\release\collector.exe, so "deploy" means
# replacing that exe. After a successful build everything in the build tree that the running
# app does not need is deleted (about 2 GB of cargo intermediates). The price is that the next
# build is a full ~6 minute compile; pass -KeepCache to keep the cache.
#
# CLEANUP IS A FIXED WHITELIST. It deletes only the paths named in $Junk below, and only if they
# resolve to <root>\dist or somewhere under <root>\src-tauri\target. Do NOT add wildcard or
# recursive scans of the project here: an earlier version did (Get-ChildItem -Include is silently
# ignored with -LiteralPath on PowerShell 5.1) and wiped the whole working tree.
#
# Kept ASCII-only on purpose: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
param(
    [switch]$CleanOnly,
    [switch]$DryRun,
    [switch]$KeepCache,
    [switch]$NoStart,
    [switch]$PostBuild,
    [int]$MinFreeGB = 8
)

$ErrorActionPreference = "Stop"
$Root    = Split-Path -Parent $PSScriptRoot
$Dist    = Join-Path $Root "dist"
$Target  = Join-Path $Root "src-tauri\target"
$Release = Join-Path $Target "release"
$Exe     = Join-Path $Release "collector.exe"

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
    # Copy of src-tauri\resources\seed (~244 MB) that tauri build places beside the exe. It is only
    # read on first start when the app data folder has no collector.sqlite; the original stays in
    # the repo. Removed at the user's request (2026-11-16) to save space.
    (Join-Path $Release "seed"),
    # Left over from before ffprobe was dropped (ffmpeg now probes); no longer produced by builds.
    (Join-Path $Release "ffprobe.exe")
)
# Cargo intermediates. .fingerprint must go together with deps/build.
$ReleaseCache = @((Join-Path $Release "deps"), (Join-Path $Release "build"), (Join-Path $Release ".fingerprint"))

function Get-FreeGB { [math]::Round((Get-PSDrive -Name ([IO.Path]::GetPathRoot($Root).Substring(0, 1))).Free / 1GB, 2) }

if ($PostBuild) {
    # Never clean under a running build: cargo/rustc, or node running `tauri build` / `vite build`.
    $procs = @(Get-CimInstance Win32_Process -Filter "Name='cargo.exe' OR Name='rustc.exe' OR Name='node.exe'" -ErrorAction SilentlyContinue)
    $busy = @($procs | Where-Object { $_.Name -ne "node.exe" -or $_.CommandLine -match '(tauri|vite)(\.js|\.cmd)?"?\s+build' })
    if ($busy.Count -gt 0) {
        "Post-build cleanup skipped: a build is running ({0})." -f (($busy | ForEach-Object Name | Sort-Object -Unique) -join ", ")
        exit 0
    }
    $devRunning = @($procs | Where-Object { $_.Name -eq "node.exe" -and $_.CommandLine -match 'tauri(\.js|\.cmd)?"?\s+dev' }).Count -gt 0 -or
        @(Get-Process collector -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($DebugDir + "\", [System.StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
    $free = Get-FreeGB
    if ($free -lt $MinFreeGB) {
        "C: has $free GB free (< $MinFreeGB GB): build caches are removed too; the next build is a full one."
        $Junk += $ReleaseCache
        if ($devRunning) { "  target\debug kept: tauri dev / a debug build is running." } else { $Junk += $DebugDir }
    } else {
        "C: has $free GB free (>= $MinFreeGB GB): build caches kept for fast rebuilds."
    }
} else {
    # Installer bundles: deploy runs the exe in place. -PostBuild keeps them, since a build that
    # produced them (npm run tauri:build) was asked for an installer.
    $Junk += (Join-Path $Release "bundle"), $DebugDir
    if (-not $KeepCache) { $Junk += $ReleaseCache }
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
    if ($DryRun) { "Dry run - nothing will be deleted:" } else { "Cleaning build leftovers..." }
    $freed = 0
    foreach ($p in $Junk) {
        if (-not (Test-Path -LiteralPath $p)) { continue }
        $full = (Resolve-Path -LiteralPath $p).Path
        if (-not (Test-Deletable $full)) { throw "refusing to delete outside build output: $full" }
        $size = Get-SizeBytes $full
        if (-not $DryRun) { Remove-Item -LiteralPath $full -Recurse -Force -Confirm:$false }
        $freed += $size
        "  {0,9:N1} MB  {1}" -f ($size / 1MB), $full.Substring($Root.Length + 1)
    }
    if ($DryRun) { "Would free {0:N1} MB." -f ($freed / 1MB) }
    else { "Freed {0:N1} MB. Build tree is now {1:N1} MB." -f ($freed / 1MB), ((Get-SizeBytes $Target) / 1MB) }
}

function Import-MsvcEnv {
    if (Get-Command link.exe -ErrorAction SilentlyContinue) { return }
    $bat = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "vcvarsarm64.bat" } else { "vcvars64.bat" }
    $found = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Microsoft Visual Studio", "$env:ProgramFiles\Microsoft Visual Studio" `
        -Filter $bat -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $found) { throw "MSVC build tools not found ($bat). Install Visual Studio Build Tools with the C++ workload." }
    cmd /c "`"$($found.FullName)`" >nul && set" | ForEach-Object {
        $i = $_.IndexOf("=")
        if ($i -gt 0) { Set-Item -Path ("env:" + $_.Substring(0, $i)) -Value $_.Substring($i + 1) }
    }
}

function Stop-App {
    Get-Process collector -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $Exe } |
        Stop-Process -Force -Confirm:$false
    Start-Sleep -Seconds 1
}

$build = -not ($CleanOnly -or $DryRun -or $PostBuild)

if ($build) {
    Import-MsvcEnv
    Stop-App
    Push-Location $Root
    try {
        & node scripts/fetch-ffmpeg.mjs      # no-op when the sidecars are already present
        if ($LASTEXITCODE -ne 0) { throw "fetch-ffmpeg failed (exit $LASTEXITCODE)" }
        & npx tauri build --no-bundle
        if ($LASTEXITCODE -ne 0) { throw "build failed (exit $LASTEXITCODE); nothing was cleaned" }
    } finally {
        Pop-Location
    }
}

Invoke-Cleanup

if ($build -and -not $NoStart) {
    # Launch through explorer.exe, not Start-Process. When this script runs from a packaged
    # (MSIX) app such as the Claude desktop app, a child process inherits that app's container,
    # and Windows silently redirects its %APPDATA% writes into
    # %LOCALAPPDATA%\Packages\<host package>\LocalCache\Roaming. Collector would then keep its
    # database, covers and subtitles there instead of %APPDATA%\com.zhoumo.collector.
    # explorer.exe starts the exe as a normal desktop process, like a double-click.
    & explorer.exe $Exe
    "Started $Exe (via explorer.exe)"
}
