# First-run and pre-build setup for Collector on Windows. Installs whatever is missing of the
# minimum toolchain; prints nothing and changes nothing when everything is already there.
#
#   scripts\setup.cmd                                        # fresh Windows: double-click it
#   powershell -ExecutionPolicy Bypass -File scripts\setup.ps1 [-DryRun]
#   npm run setup                                            # same, via scripts/lifecycle.mjs
#
# Runs by itself before every build: npm run build / tauri:dev / tauri:build (lifecycle.mjs),
# npm run deploy:win (deploy.ps1), and builds Claude starts (scripts/claude-build-hook.mjs).
# -DryRun only lists what would be installed. macOS counterpart: scripts/setup.sh.
#
# What it installs, smallest option of each:
#   1. Visual Studio 2022 Build Tools, C++ only: MSVC for this CPU + Windows 11 SDK (+ Clang on
#      ARM64, the ring crate needs it), --nocache so no package cache is kept. This is the only
#      step that needs administrator rights (one UAC prompt).
#   2. WebView2 runtime (part of Windows 11; per-user install otherwise).
#   3. Rust through rustup, --profile minimal (no docs, clippy or rustfmt).
#   4. Node.js LTS as the portable zip in %LOCALAPPDATA%\Programs\nodejs, added to the user PATH.
#   5. npm packages (npm ci) when package-lock.json differs from the last install.
#   6. The ffmpeg sidecar in src-tauri\bin (scripts/fetch-ffmpeg.mjs) when missing.
# Downloads go to %TEMP%\collector-setup, which is deleted at the end.
#
# Kept ASCII-only on purpose: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
param([switch]$DryRun)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # Invoke-WebRequest is many times slower with a progress bar
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$Root = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path -LiteralPath (Join-Path $Root "src-tauri\tauri.conf.json"))) { throw "not a Collector checkout: $Root" }
$Arm64 = ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") -or ($env:PROCESSOR_ARCHITEW6432 -eq "ARM64")
$Arch = if ($Arm64) { "arm64" } else { "x64" }
$Triple = if ($Arm64) { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
$Tmp = Join-Path $env:TEMP "collector-setup"
$CargoBin = Join-Path $(if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }) "bin"
$NodeDir = Join-Path $env:LOCALAPPDATA "Programs\nodejs"
$Missing = New-Object System.Collections.Generic.List[string]
$script:PathChanged = $false

function Say([string]$Msg) { Write-Host "[setup] $Msg" }

# Records a missing piece; returns $true when it should be installed now (not a dry run).
function Need([string]$What) {
    $Missing.Add($What)
    return -not $DryRun
}

function Get-Download([string]$Url, [string]$Name) {
    New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
    $out = Join-Path $Tmp $Name
    Invoke-WebRequest -Uri $Url -OutFile $out -UseBasicParsing
    return $out
}

# Runs a program with its output hidden in a log; shows the log's tail only when it fails.
function Invoke-Quiet([string]$File, [string]$Arguments, [string]$What) {
    New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
    $log = Join-Path $Tmp "out.log"
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -WorkingDirectory $Root -NoNewWindow -Wait -PassThru `
        -RedirectStandardOutput $log -RedirectStandardError "$log.err"
    if ($p.ExitCode -ne 0) {
        Get-Content -LiteralPath $log, "$log.err" -ErrorAction SilentlyContinue | Select-Object -Last 30 | ForEach-Object { Write-Host $_ }
        throw "$What failed (exit $($p.ExitCode))"
    }
}

function Add-ProcessPath([string]$Dir) {
    if (-not (($env:Path -split ';') -contains $Dir)) { $env:Path = "$Dir;$env:Path" }
}

# Prepends a folder to the user PATH, keeping the value's REG_EXPAND_SZ type (Environment::
# SetEnvironmentVariable would flatten %VARS% in it), then tells running programs about it.
function Add-UserPath([string]$Dir) {
    Add-ProcessPath $Dir
    $key = Get-Item -LiteralPath "HKCU:\Environment"
    $raw = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    if (($raw -split ';') -contains $Dir) { return }
    $new = (@($Dir) + @($raw -split ';' | Where-Object { $_ })) -join ';'
    Set-ItemProperty -LiteralPath "HKCU:\Environment" -Name Path -Value $new -Type ExpandString
    # Setting a user variable through .NET broadcasts WM_SETTINGCHANGE, so new terminals see the PATH.
    [Environment]::SetEnvironmentVariable("COLLECTOR_SETUP", "1", "User")
    [Environment]::SetEnvironmentVariable("COLLECTOR_SETUP", $null, "User")
}

# --- 1. MSVC + Windows SDK (+ Clang on ARM64) ---------------------------------------------------
# Looked up by file, not vswhere: vswhere can return nothing for a working Build Tools install.
function Get-VsInstalls {
    foreach ($base in @("${env:ProgramFiles(x86)}\Microsoft Visual Studio", "$env:ProgramFiles\Microsoft Visual Studio")) {
        if (-not (Test-Path -LiteralPath $base)) { continue }
        foreach ($ver in @(Get-ChildItem -LiteralPath $base -Directory -ErrorAction SilentlyContinue)) {
            foreach ($ed in @(Get-ChildItem -LiteralPath $ver.FullName -Directory -ErrorAction SilentlyContinue)) {
                if (Test-Path -LiteralPath (Join-Path $ed.FullName "VC\Tools\MSVC")) { $ed.FullName }
            }
        }
    }
}

function Test-Msvc {
    $hostDir = if ($Arm64) { "Hostarm64\arm64" } else { "Hostx64\x64" }
    foreach ($vs in @(Get-VsInstalls)) {
        $link = @(Get-ChildItem -LiteralPath (Join-Path $vs "VC\Tools\MSVC") -Directory -ErrorAction SilentlyContinue |
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName "bin\$hostDir\link.exe") })
        $clang = (-not $Arm64) -or (Test-Path -LiteralPath (Join-Path $vs "VC\Tools\Llvm\ARM64\bin\clang.exe"))
        if ($link.Count -gt 0 -and $clang) { return $true }
    }
    return $false
}

function Test-WinSdk {
    $lib = "${env:ProgramFiles(x86)}\Windows Kits\10\Lib"
    if (-not (Test-Path -LiteralPath $lib)) { return $false }
    foreach ($v in @(Get-ChildItem -LiteralPath $lib -Directory -ErrorAction SilentlyContinue)) {
        if (Test-Path -LiteralPath (Join-Path $v.FullName "um\$Arch\kernel32.lib")) { return $true }
    }
    return $false
}

if (-not ((Test-Msvc) -and (Test-WinSdk))) {
    $what = "Visual Studio Build Tools (MSVC $Arch, Windows 11 SDK$(if ($Arm64) { ', Clang' }))"
    if (Need $what) {
        Say "Installing $what - about 3-5 GB; confirm the administrator prompt..."
        $exe = Get-Download "https://aka.ms/vs/17/release/vs_BuildTools.exe" "vs_BuildTools.exe"
        $components = if ($Arm64) {
            @("Microsoft.VisualStudio.Component.VC.Tools.ARM64", "Microsoft.VisualStudio.Component.VC.Llvm.Clang")
        } else {
            @("Microsoft.VisualStudio.Component.VC.Tools.x86.x64")
        }
        $components += "Microsoft.VisualStudio.Component.Windows11SDK.26100"
        $vsArgs = "--quiet --wait --norestart --nocache " + (($components | ForEach-Object { "--add $_" }) -join " ")
        $existing = @(Get-VsInstalls | Where-Object { (Split-Path -Leaf $_) -eq "BuildTools" }) | Select-Object -First 1
        if ($existing) { $vsArgs = "modify --installPath `"$existing`" " + $vsArgs }
        try {
            $p = Start-Process -FilePath $exe -ArgumentList $vsArgs -Verb RunAs -Wait -PassThru
        } catch {
            throw "Visual Studio Build Tools need administrator rights; the prompt was declined. Run scripts\setup.cmd as an administrator."
        }
        if ($p.ExitCode -ne 0 -and $p.ExitCode -ne 3010) { throw "Visual Studio Build Tools install failed (exit $($p.ExitCode))" }
        if (-not ((Test-Msvc) -and (Test-WinSdk))) { throw "Visual Studio Build Tools installed, but MSVC/SDK are still not found" }
        if ($p.ExitCode -eq 3010) { Say "Build Tools ask for a restart; restart Windows before the first build if linking fails." }
    }
}

# --- 2. WebView2 runtime ------------------------------------------------------------------------
function Test-WebView2 {
    $id = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
    foreach ($k in @("HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$id",
                     "HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$id",
                     "HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$id")) {
        $pv = (Get-ItemProperty -LiteralPath $k -Name pv -ErrorAction SilentlyContinue).pv
        if ($pv -and $pv -ne "0.0.0.0") { return $true }
    }
    return $false
}

if (-not (Test-WebView2)) {
    if (Need "WebView2 runtime") {
        Say "Installing the WebView2 runtime..."
        $exe = Get-Download "https://go.microsoft.com/fwlink/p/?LinkId=2124703" "MicrosoftEdgeWebview2Setup.exe"
        $p = Start-Process -FilePath $exe -ArgumentList "/silent /install" -Wait -PassThru
        if ($p.ExitCode -ne 0) { throw "WebView2 install failed (exit $($p.ExitCode))" }
    }
}

# --- 3. Rust ------------------------------------------------------------------------------------
if (Test-Path -LiteralPath (Join-Path $CargoBin "cargo.exe")) { Add-ProcessPath $CargoBin }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    if (Need "Rust (rustup, minimal profile)") {
        Say "Installing Rust (minimal profile)..."
        $exe = Get-Download "https://static.rust-lang.org/rustup/dist/$Triple/rustup-init.exe" "rustup-init.exe"
        # rustup adds %USERPROFILE%\.cargo\bin to the user PATH itself.
        Invoke-Quiet $exe "-y --profile minimal --default-toolchain stable" "Rust install"
        Add-ProcessPath $CargoBin
        $script:PathChanged = $true
    }
}

# --- 4. Node.js (Vite 8 needs 20.19+ or 22.12+) ---------------------------------------------------
function Test-Node {
    $c = Get-Command node -ErrorAction SilentlyContinue
    if (-not $c) { return $false }
    $v = ((& $c.Source -v) -replace '^v', '').Split('.')
    $major = [int]$v[0]; $minor = [int]$v[1]
    return ($major -ge 23) -or ($major -eq 22 -and $minor -ge 12) -or ($major -eq 20 -and $minor -ge 19)
}

if (Test-Path -LiteralPath (Join-Path $NodeDir "node.exe")) { Add-ProcessPath $NodeDir }
if (-not (Test-Node)) {
    if (Need "Node.js LTS (portable, $NodeDir)") {
        if (Test-Path -LiteralPath $NodeDir) { throw "$NodeDir exists but holds no usable Node.js; remove it and run setup again" }
        $lts = @(Invoke-RestMethod -Uri "https://nodejs.org/dist/index.json" -UseBasicParsing |
            Where-Object { $_.lts -and ($_.files -contains "win-$Arch-zip") })[0]
        $ver = $lts.version
        Say "Installing Node.js $ver..."
        $zip = Get-Download "https://nodejs.org/dist/$ver/node-$ver-win-$Arch.zip" "node.zip"
        $out = Join-Path $Tmp "node"
        New-Item -ItemType Directory -Force -Path $out | Out-Null
        # The tar.exe that ships with Windows reads zip files, much faster than Expand-Archive.
        & "$env:SystemRoot\System32\tar.exe" -xf $zip -C $out
        if ($LASTEXITCODE -ne 0) { throw "could not unpack $zip" }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $NodeDir) | Out-Null
        Move-Item -LiteralPath (Join-Path $out "node-$ver-win-$Arch") -Destination $NodeDir
        Add-UserPath $NodeDir
        $script:PathChanged = $true
    }
}

# --- 5. npm packages ----------------------------------------------------------------------------
# A stamp holding package-lock.json's hash marks the last install; a checkout that only touched
# the lock file's time does not trigger a reinstall.
$lock = Join-Path $Root "package-lock.json"
$modules = Join-Path $Root "node_modules"
$stamp = Join-Path $modules ".collector-setup"
$hidden = Join-Path $modules ".package-lock.json"
$hash = (Get-FileHash -LiteralPath $lock -Algorithm SHA256).Hash
$have = ""
if (Test-Path -LiteralPath $stamp) {
    $have = (Get-Content -LiteralPath $stamp -Raw).Trim()
} elseif ((Test-Path -LiteralPath $hidden) -and (Get-Item -LiteralPath $hidden).LastWriteTime -ge (Get-Item -LiteralPath $lock).LastWriteTime) {
    $have = $hash   # installed before this script existed
}
if ($have -ne $hash) {
    if (Need "npm packages (npm ci)") {
        Say "Installing npm packages..."
        Invoke-Quiet "$env:ComSpec" "/d /c npm ci --no-audit --no-fund --loglevel=error" "npm ci"
        $have = $hash
    }
}
if (-not $DryRun -and $have -eq $hash -and (Test-Path -LiteralPath $modules)) {
    $old = if (Test-Path -LiteralPath $stamp) { (Get-Content -LiteralPath $stamp -Raw).Trim() } else { "" }
    if ($old -ne $hash) { [IO.File]::WriteAllText($stamp, $hash) }
}

# --- 6. ffmpeg sidecar --------------------------------------------------------------------------
if (-not (Test-Path -LiteralPath (Join-Path $Root "src-tauri\bin\ffmpeg-$Triple.exe"))) {
    if (Need "ffmpeg sidecar (src-tauri\bin)") {
        Say "Downloading ffmpeg..."
        $node = (Get-Command node).Source
        Invoke-Quiet $node "scripts/fetch-ffmpeg.mjs --target $Triple" "ffmpeg download"
    }
}

# --- done ---------------------------------------------------------------------------------------
if (Test-Path -LiteralPath $Tmp) { Remove-Item -LiteralPath $Tmp -Recurse -Force -Confirm:$false }
if ($DryRun) {
    if ($Missing.Count -eq 0) { "Setup: nothing to install." }
    else { "Setup would install:"; $Missing | ForEach-Object { "  - $_" } }
} elseif ($script:PathChanged) {
    Say "Done. Open a new terminal to pick up the updated PATH."
}
