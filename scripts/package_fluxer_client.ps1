# Builds the Windows release of the Rust GPUI client and stages a portable folder.
#
# Usage (from any directory):
#   powershell -ExecutionPolicy Bypass -File scripts\package_fluxer_client.ps1
#
# Output:
#   fluxer_client\target\fc-release\release\fluxer_client.exe
#   dist\fluxer_client\fluxer_client.exe
#   dist\fluxer_client\README.txt
#
# The SHA256 of the staged exe is printed for release notes.
#
# Distribution (friends): add -Zip to also write
#   dist\release\fluxer_client-<version>.zip   (exe, voice worker if present, README)
#   dist\release\latest.json                   (signed manifest, URL, size, notes)
# Host both files on a static HTTPS server and point -FeedBaseUrl at their
# folder; clients read <FeedBaseUrl>/latest.json (preference `update_feed_url`
# or FLUXER_UPDATE_FEED_URL) and verify the publisher signature and ZIP hash.
# Release ZIP feeds require FLUXER_UPDATE_SIGNING_KEY, an absolute path to an
# Ed25519 PKCS#8 PEM outside the repository. -Fast stages a ZIP for manual tests.
# The operational public key is embedded in fluxer_client/update/src/update_manifest.rs. Setting
# FLUXER_UPDATE_PUBLIC_KEY (base64 of the last 32 bytes of the SPKI DER) overrides it
# for test builds (cargo reads it via option_env!; sign_fluxer_update.cjs checks it too).
# scripts\publish_github_release.ps1 wraps this script for the GitHub release feed.
# -IncludeVoiceWorker builds fluxer_voice_worker.exe first and embeds it into fluxer_client.exe
# (build.rs, FLUXER_EMBED_VOICE_WORKER), so a lone exe still starts voice (it extracts the worker to
# %LOCALAPPDATA%\Fluxer Client\voice_worker\<hash>). -Zip and -Installer require it and fail unless the
# exe holds the embedded worker and every ZIP lists fluxer_client.exe and fluxer_voice_worker.exe.
# Example:
#   scripts\package_fluxer_client.ps1 -IncludeVoiceWorker -Zip `
#       -FeedBaseUrl https://updates.example.org/fluxer -Notes "Fixes voice join"

[CmdletBinding()]
param(
    [switch]$IncludeVoiceWorker,
    [switch]$Fast,
    # Also stage the distribution ZIP. Release builds publish a signed latest.json.
    [switch]$Zip,
    # Also stage a per-user Windows installer bundle (PowerShell install/uninstall scripts + payload).
    [switch]$Installer,
    # HTTPS folder that will serve the zip and latest.json (stored in latest.json `url`).
    [string]$FeedBaseUrl = '',
    [string]$Notes = '',
    # Staging root instead of <repo>\dist (a running dist exe stays untouched).
    [string]$DistRoot = '',
    # Cargo target directories instead of the defaults (for lane worktrees that reuse a warm target).
    [string]$ClientTargetDir = '',
    [string]$WorkerTargetDir = ''
)

$ErrorActionPreference = 'Stop'
if ($Zip -and -not $Fast -and [string]::IsNullOrWhiteSpace($env:FLUXER_UPDATE_SIGNING_KEY)) {
    throw 'Release ZIP feeds require FLUXER_UPDATE_SIGNING_KEY.'
}

if (($Zip -or $Installer) -and -not $IncludeVoiceWorker) {
    throw '-Zip and -Installer require -IncludeVoiceWorker (a package without the voice worker cannot join voice).'
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$clientDir = Join-Path $repoRoot 'fluxer_client'
$distBase = Join-Path $repoRoot 'dist'
if (-not [string]::IsNullOrWhiteSpace($DistRoot)) {
    $distBase = $DistRoot
}
$distDir = Join-Path $distBase 'fluxer_client'

$previousTargetDir = $env:CARGO_TARGET_DIR
$parityLinkerVar = 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER'
$previousLinker = [Environment]::GetEnvironmentVariable($parityLinkerVar)
$buildProfile = 'release'
$buildTargetDir = Join-Path $clientDir 'target\fc-release'
if ($Fast) {
    $buildProfile = 'parity'
    $buildTargetDir = Join-Path $repoRoot 'target\fc-root'
}
if (-not [string]::IsNullOrWhiteSpace($ClientTargetDir)) {
    $buildTargetDir = $ClientTargetDir
}
$exePath = Join-Path $buildTargetDir "$buildProfile\fluxer_client.exe"

# The voice worker is built before the client so build.rs can embed it into fluxer_client.exe.
$workerTargetDir = Join-Path $repoRoot 'target\vw'
if (-not [string]::IsNullOrWhiteSpace($WorkerTargetDir)) {
    $workerTargetDir = $WorkerTargetDir
}
$workerExe = Join-Path $workerTargetDir 'release\fluxer_voice_worker.exe'
if ($IncludeVoiceWorker) {
    $workerDir = Join-Path $clientDir 'voice_worker'
    $previousWorkerTargetDir = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = $workerTargetDir
    Push-Location $workerDir
    try {
        & cargo build --release --jobs 4
        if ($LASTEXITCODE -ne 0) {
            throw "voice_worker cargo build failed with exit code $LASTEXITCODE"
        }
    }
    finally {
        Pop-Location
        if ($null -eq $previousWorkerTargetDir) {
            Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        }
        else {
            $env:CARGO_TARGET_DIR = $previousWorkerTargetDir
        }
    }
    if (-not (Test-Path -LiteralPath $workerExe -PathType Leaf)) {
        throw "the release voice worker executable was not produced: $workerExe"
    }
}

# Fails unless every name is a file in the ZIP (top level or below).
function Assert-ZipHasFiles {
    param([string]$ZipPath, [string[]]$Names)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        $leaves = @($archive.Entries | ForEach-Object { ($_.FullName -replace '\\', '/').Split('/')[-1] })
    }
    finally {
        $archive.Dispose()
    }
    foreach ($name in $Names) {
        if ($leaves -notcontains $name) {
            throw "release check failed: $ZipPath does not contain $name"
        }
    }
    Write-Host ("Checked:  {0} lists {1}" -f (Split-Path -Leaf $ZipPath), ($Names -join ', '))
}

$previousEmbed = $env:FLUXER_EMBED_VOICE_WORKER
if ($IncludeVoiceWorker) {
    $env:FLUXER_EMBED_VOICE_WORKER = $workerExe
}
$env:CARGO_TARGET_DIR = $buildTargetDir
Push-Location $clientDir
try {
    if (!$previousLinker -and !(Get-Command rust-lld.exe -ErrorAction SilentlyContinue)) {
        $rustLibDir = & rustc --print target-libdir --target x86_64-pc-windows-msvc
        if ($LASTEXITCODE -eq 0 -and !(Test-Path -LiteralPath (Join-Path $rustLibDir '..\bin\rust-lld.exe'))) {
            [Environment]::SetEnvironmentVariable($parityLinkerVar, 'link.exe')
        }
    }
    & cargo build --profile $buildProfile -p fluxer_client_app --bin fluxer_client --jobs 4
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
}
finally {
    Pop-Location
    # pwsh 7.7 keeps an empty variable when given $null; an empty linker breaks later cargo builds.
    if ([string]::IsNullOrEmpty($previousLinker)) {
        Remove-Item "Env:$parityLinkerVar" -ErrorAction SilentlyContinue
    }
    else {
        [Environment]::SetEnvironmentVariable($parityLinkerVar, $previousLinker)
    }
    if ($null -eq $previousTargetDir) {
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    }
    else {
        $env:CARGO_TARGET_DIR = $previousTargetDir
    }
    if ([string]::IsNullOrEmpty($previousEmbed)) {
        Remove-Item Env:FLUXER_EMBED_VOICE_WORKER -ErrorAction SilentlyContinue
    }
    else {
        $env:FLUXER_EMBED_VOICE_WORKER = $previousEmbed
    }
}

if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    throw "the release executable was not produced: $exePath"
}

New-Item -ItemType Directory -Force -Path $distDir | Out-Null
$distExe = Join-Path $distDir 'fluxer_client.exe'
# A direct package can replace a binary previously recorded by cycle.py.
$buildStamp = Join-Path $distDir 'BUILD_STAMP.json'
if (Test-Path -LiteralPath $buildStamp) {
    Remove-Item -LiteralPath $buildStamp
}
Copy-Item -LiteralPath $exePath -Destination $distExe -Force

$versionInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($distExe)
$version = $versionInfo.FileVersion
if ([string]::IsNullOrWhiteSpace($version)) {
    $version = '0.1.0'
}

$readme = @"
Fluxer (Rust client) $version

This folder contains a portable Windows build of the Fluxer desktop client.

Run:              fluxer_client.exe
Install location: %LOCALAPPDATA%\Programs\Fluxer Client (per-user; writable for auto-updates)
Logs:             %LOCALAPPDATA%\FluxerClient\logs\client.log
Start menu:       %APPDATA%\Microsoft\Windows\Start Menu\Programs\Fluxer Client.lnk
AppUserModelID:   Fluxer.Client.Rust

Install (optional): run Install-Fluxer.cmd or scripts\install_fluxer_client.ps1 to install
into %LOCALAPPDATA%\Programs\Fluxer Client, create the Start menu shortcut, and register
Add/Remove Programs (HKCU Uninstall). Portable mode also works directly from this folder.
The client creates the Start menu shortcut on first start if it is missing.
Run fluxer_client.exe from this folder; moving the exe later leaves the shortcut
pointing at the old location.

Updates: the client checks for new versions and shows an update icon in the
channel header; click it to download and install (the app restarts).

Uninstall: use Windows "Installed apps" / "Add or remove programs" (if installed) or
run uninstall_fluxer_client.ps1. For portable mode, close the client and delete this folder
and the Start menu shortcut.
Saved logins stay in %APPDATA%\fluxer_client; delete that folder to remove them.

Licensed under AGPL-3.0-or-later. Source: https://github.com/fluxerapp/fluxer
"@
$readmePath = Join-Path $distDir 'README.txt'
Set-Content -LiteralPath $readmePath -Value $readme -Encoding UTF8

$hash = Get-FileHash -LiteralPath $distExe -Algorithm SHA256
Write-Host ""
Write-Host "Packaged: $distExe"
Write-Host "README:   $readmePath"
Write-Host ("SHA256:   {0}" -f $hash.Hash.ToLowerInvariant())

if ($IncludeVoiceWorker) {
    $distWorkerExe = Join-Path $distDir 'fluxer_voice_worker.exe'
    Copy-Item -LiteralPath $workerExe -Destination $distWorkerExe -Force
    $workerHash = (Get-FileHash -LiteralPath $distWorkerExe -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host "Worker:   $distWorkerExe"
    Write-Host "Worker SHA256: $workerHash"
    # build.rs leaves FLUXER_EMBEDDED_VOICE_WORKER_SHA256=<hash> in the exe; its absence means the worker was not embedded.
    $embedMarker = "FLUXER_EMBEDDED_VOICE_WORKER_SHA256=$workerHash"
    $exeText = [System.Text.Encoding]::Latin1.GetString([System.IO.File]::ReadAllBytes($distExe))
    if (-not $exeText.Contains($embedMarker)) {
        throw "release check failed: $distExe does not embed the voice worker (marker $embedMarker not found)"
    }
    $exeText = $null
    Write-Host 'Checked:  fluxer_client.exe embeds the voice worker'
}

if ($Zip) {
    # The update version is the one compiled into the exe (Cargo package version).
    $cargoToml = Join-Path $clientDir 'app\Cargo.toml'
    $versionLine = Select-String -LiteralPath $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if (-not $versionLine) {
        throw "could not read the package version from $cargoToml"
    }
    $releaseVersion = $versionLine.Matches[0].Groups[1].Value

    $releaseDir = Join-Path $distBase 'release'
    New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
    $zipName = "fluxer_client-$releaseVersion.zip"
    if ($Fast) {
        $zipName = "fluxer_client-$releaseVersion-fast.zip"
    }
    $zipPath = Join-Path $releaseDir $zipName
    $pendingZip = Join-Path $releaseDir ("pending-" + [guid]::NewGuid().ToString('N') + '.zip')
    # Stage only the files permitted by the updater, even if this portable folder has been run.
    $zipInputs = @($distExe, $readmePath)
    $distWorker = Join-Path $distDir 'fluxer_voice_worker.exe'
    if (Test-Path -LiteralPath $distWorker -PathType Leaf) {
        $zipInputs += $distWorker
    }
    $signed = $null
    # Use the PE machine field so the manifest matches the packaged executable.
    $peReader = [System.IO.BinaryReader]::new([System.IO.File]::OpenRead($distExe))
    try {
        $peReader.BaseStream.Position = 0x3C
        $peReader.BaseStream.Position = $peReader.ReadInt32()
        if ($peReader.ReadUInt32() -ne 0x00004550) {
            throw 'The packaged app is not a PE executable.'
        }
        $platform = switch ($peReader.ReadUInt16()) {
            0x8664 { 'windows-x86_64' }
            0xAA64 { 'windows-aarch64' }
            0x014C { 'windows-x86' }
            default { throw 'Unsupported PE architecture.' }
        }
    }
    finally {
        $peReader.Dispose()
    }
    try {
        Compress-Archive -LiteralPath $zipInputs -DestinationPath $pendingZip -CompressionLevel Optimal
        Assert-ZipHasFiles -ZipPath $pendingZip -Names @('fluxer_client.exe', 'fluxer_voice_worker.exe')
        $zipHash = (Get-FileHash -LiteralPath $pendingZip -Algorithm SHA256).Hash.ToLowerInvariant()
        $zipSize = (Get-Item -LiteralPath $pendingZip).Length
        if (-not $Fast) {
            $signedJson = & node (Join-Path $PSScriptRoot 'sign_fluxer_update.cjs') $releaseVersion $zipHash $platform
            if ($LASTEXITCODE -ne 0) {
                throw 'Could not sign the update manifest.'
            }
            $signed = $signedJson | ConvertFrom-Json
        }
        Move-Item -LiteralPath $pendingZip -Destination $zipPath -Force
    }
    finally {
        if (Test-Path -LiteralPath $pendingZip) {
            Remove-Item -LiteralPath $pendingZip
        }
    }
    Write-Host "Zip:      $zipPath ($zipSize bytes)"
    Write-Host "Zip SHA256: $zipHash"
    if ($Fast) {
        Write-Warning '-Fast produced a test ZIP. Use a release build to generate the signed update feed.'
        return
    }
    $zipUrl = $zipName
    if (-not [string]::IsNullOrWhiteSpace($FeedBaseUrl)) {
        $zipUrl = $FeedBaseUrl.TrimEnd('/') + '/' + $zipName
    }
    $feed = [ordered]@{
        version = $releaseVersion
        product = $signed.product
        platform = $signed.platform
        url     = $zipUrl
        sha256  = $zipHash
        signature = $signed.signature
        size    = $zipSize
        notes   = $Notes
    }
    $feedPath = Join-Path $releaseDir 'latest.json'
    # UTF-8 without BOM: the client parses the file with serde_json.
    [System.IO.File]::WriteAllText($feedPath, ($feed | ConvertTo-Json), (New-Object System.Text.UTF8Encoding $false))
    Write-Host ""
    Write-Host "Feed:     $feedPath"
}

if ($Installer) {
    $cargoToml = Join-Path $clientDir 'app\Cargo.toml'
    $versionLine = Select-String -LiteralPath $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    $installerVersion = if ($versionLine) { $versionLine.Matches[0].Groups[1].Value } else { $version }

    $installerDir = Join-Path $distBase 'installer'
    if (Test-Path -LiteralPath $installerDir) {
        Remove-Item -LiteralPath $installerDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $installerDir | Out-Null

    foreach ($f in @($distExe, $readmePath)) {
        Copy-Item -LiteralPath $f -Destination (Join-Path $installerDir (Split-Path -Leaf $f)) -Force
    }
    $distWorker = Join-Path $distDir 'fluxer_voice_worker.exe'
    if (Test-Path -LiteralPath $distWorker -PathType Leaf) {
        Copy-Item -LiteralPath $distWorker -Destination (Join-Path $installerDir 'fluxer_voice_worker.exe') -Force
    }
    foreach ($scriptName in @('install_fluxer_client.ps1', 'uninstall_fluxer_client.ps1')) {
        $scriptPath = Join-Path $PSScriptRoot $scriptName
        if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
            throw "missing installer script: $scriptPath"
        }
        Copy-Item -LiteralPath $scriptPath -Destination (Join-Path $installerDir $scriptName) -Force
    }

    $cmdLauncher = "@echo off`r`npowershell.exe -NoProfile -ExecutionPolicy Bypass -File `"%~dp0install_fluxer_client.ps1`"`r`nif errorlevel 1 pause`r`n"
    [System.IO.File]::WriteAllText((Join-Path $installerDir 'Install-Fluxer.cmd'), $cmdLauncher, [System.Text.Encoding]::ASCII)

    $releaseDir = Join-Path $distBase 'release'
    New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
    $installerZipName = if ($Fast) { "fluxer_client-$installerVersion-installer-fast.zip" } else { "fluxer_client-$installerVersion-installer.zip" }
    $installerZipPath = Join-Path $releaseDir $installerZipName
    if (Test-Path -LiteralPath $installerZipPath) {
        Remove-Item -LiteralPath $installerZipPath -Force
    }
    Compress-Archive -Path (Join-Path $installerDir '*') -DestinationPath $installerZipPath -CompressionLevel Optimal
    Assert-ZipHasFiles -ZipPath $installerZipPath -Names @('fluxer_client.exe', 'fluxer_voice_worker.exe')
    $instHash = (Get-FileHash -LiteralPath $installerZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ""
    Write-Host "Installer folder: $installerDir"
    Write-Host "Installer ZIP:    $installerZipPath"
    Write-Host "Installer SHA256: $instHash"
}
