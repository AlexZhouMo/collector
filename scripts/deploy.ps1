# Rebuild, deploy and start Collector on Windows, then clean up (scripts\clean.ps1 -All).
#
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1            # build + clean + start
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -CleanOnly # cleanup only
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -DryRun    # list what cleanup would delete
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -KeepCache # keep caches (faster next build)
#   powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1 -NoStart   # do not launch the app
#   add -Quiet for a one-line cleanup summary
#
# The build runs scripts\setup.ps1 first, which installs whatever of the toolchain is missing
# (silent when everything is there), then loads the MSVC environment.
#
# The app is run straight from src-tauri\target\release\collector.exe, so "deploy" means
# replacing that exe. After a successful build everything in the build tree that the running
# app does not need is deleted by scripts\clean.ps1 -All (about 2 GB of cargo intermediates, plus
# the dependency caches). The price is that the next build is a full ~6 minute compile.
#
# Kept ASCII-only on purpose: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
param(
    [switch]$CleanOnly,
    [switch]$DryRun,
    [switch]$KeepCache,
    [switch]$NoStart,
    [switch]$Quiet
)

$ErrorActionPreference = "Stop"
$Root    = Split-Path -Parent $PSScriptRoot
$Exe     = Join-Path $Root "src-tauri\target\release\collector.exe"

if (-not (Test-Path -LiteralPath (Join-Path $Root "src-tauri\tauri.conf.json"))) {
    throw "not a Collector checkout: $Root"
}

# Loads the MSVC environment from vcvars. Checked by VCINSTALLDIR, not by link.exe on PATH: Git for
# Windows ships an unrelated link.exe. vcvars calls vswhere, so the VS Installer folder goes on PATH
# first; rustc cannot find MSVC by itself when the VS instance registration is lost.
function Import-MsvcEnv {
    if ($env:VCINSTALLDIR) { return }
    $bat = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "vcvarsarm64.bat" } else { "vcvars64.bat" }
    $found = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Microsoft Visual Studio", "$env:ProgramFiles\Microsoft Visual Studio" `
        -Filter $bat -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $found) { throw "MSVC build tools not found ($bat). Install Visual Studio Build Tools with the C++ workload." }
    $installer = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer"
    cmd /d /c "set `"PATH=$installer;%PATH%`" && `"$($found.FullName)`" >nul && set" | ForEach-Object {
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

$build = -not ($CleanOnly -or $DryRun)

if ($build) {
    & (Join-Path $PSScriptRoot "setup.ps1")   # installs missing toolchain pieces; silent otherwise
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

$cleanArgs = @{ All = $true; DryRun = $DryRun; KeepCache = $KeepCache; Quiet = $Quiet }
& (Join-Path $PSScriptRoot "clean.ps1") @cleanArgs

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
