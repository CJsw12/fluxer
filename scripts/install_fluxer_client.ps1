# Per-user Windows installer for Fluxer (Rust GPUI client).
#
# Installs into %LOCALAPPDATA%\Programs\Fluxer Client by default so the built-in
# auto-updater can replace fluxer_client.exe in-place without UAC elevation.
# Registers a per-user Add/Remove Programs (Uninstall) entry and creates the
# Start Menu shortcut at the exact path used by app/src/platform.rs.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File install_fluxer_client.ps1
#   powershell -ExecutionPolicy Bypass -File install_fluxer_client.ps1 -InstallDir target\installer-test -NoShortcut

[CmdletBinding()]
param(
    [string]$SourceDir = '',
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\Fluxer Client'),
    [string]$UninstallRegPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FluxerClient',
    [string]$ShortcutPath = '',
    [switch]$NoShortcut,
    [switch]$NoUninstallReg,
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SourceDir)) {
    if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'fluxer_client.exe') -PathType Leaf) {
        $SourceDir = $PSScriptRoot
    }
    elseif (Test-Path -LiteralPath (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist\fluxer_client\fluxer_client.exe') -PathType Leaf) {
        $SourceDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'dist\fluxer_client'
    }
    else {
        throw 'Could not locate fluxer_client.exe. Pass -SourceDir pointing to the staged build folder.'
    }
}

$srcExe = Join-Path $SourceDir 'fluxer_client.exe'
if (-not (Test-Path -LiteralPath $srcExe -PathType Leaf)) {
    throw "fluxer_client.exe not found in SourceDir: $SourceDir"
}

# The voice worker is installed next to the exe even though the exe embeds a copy: a missing file means a
# broken package (for example an exe copied out of the zip), so stop before touching the install folder.
$srcWorker = Join-Path $SourceDir 'fluxer_voice_worker.exe'
if (-not (Test-Path -LiteralPath $srcWorker -PathType Leaf)) {
    throw "fluxer_voice_worker.exe not found in SourceDir: $SourceDir (voice would not work). Extract the whole zip and run the installer from the extracted folder."
}

$fullInstallDir = [System.IO.Path]::GetFullPath($InstallDir)
New-Item -ItemType Directory -Force -Path $fullInstallDir | Out-Null

# Refuse to overwrite a running binary in the same target folder.
$destExe = Join-Path $fullInstallDir 'fluxer_client.exe'
$running = Get-Process -Name 'fluxer_client' -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $destExe) } catch { $false }
}
if ($running) {
    throw "Fluxer Client is currently running from $destExe. Close it before installing."
}

Copy-Item -LiteralPath $srcExe -Destination $destExe -Force

Copy-Item -LiteralPath $srcWorker -Destination (Join-Path $fullInstallDir 'fluxer_voice_worker.exe') -Force
$srcReadme = Join-Path $SourceDir 'README.txt'
if (Test-Path -LiteralPath $srcReadme -PathType Leaf) {
    Copy-Item -LiteralPath $srcReadme -Destination (Join-Path $fullInstallDir 'README.txt') -Force
}

# Copy uninstaller script alongside the installed binary.
$uninstallerSrc = Join-Path $PSScriptRoot 'uninstall_fluxer_client.ps1'
$uninstallerDest = Join-Path $fullInstallDir 'uninstall_fluxer_client.ps1'
if (Test-Path -LiteralPath $uninstallerSrc -PathType Leaf) {
    Copy-Item -LiteralPath $uninstallerSrc -Destination $uninstallerDest -Force
}

$versionInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($destExe)
$version = $versionInfo.FileVersion
if ([string]::IsNullOrWhiteSpace($version)) {
    $version = '0.1.0'
}

if (-not $NoShortcut) {
    if ([string]::IsNullOrWhiteSpace($ShortcutPath)) {
        $programsDir = [Environment]::GetFolderPath('Programs')
        $ShortcutPath = Join-Path $programsDir 'Fluxer Client.lnk'
    }
    $shortcutParent = Split-Path -Parent $ShortcutPath
    if (-not [string]::IsNullOrWhiteSpace($shortcutParent)) {
        New-Item -ItemType Directory -Force -Path $shortcutParent | Out-Null
    }
    $wsh = New-Object -ComObject WScript.Shell
    $lnk = $wsh.CreateShortcut($ShortcutPath)
    $lnk.TargetPath = $destExe
    $lnk.WorkingDirectory = $fullInstallDir
    $lnk.IconLocation = "$destExe,0"
    $lnk.Description = 'Fluxer Client'
    $lnk.Save()
}

if (-not $NoUninstallReg) {
    New-Item -Path $UninstallRegPath -Force | Out-Null
    $totalBytes = (Get-ChildItem -LiteralPath $fullInstallDir -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    $sizeKb = [int][Math]::Ceiling(($totalBytes / 1024.0))
    $uninstallCmd = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninstallerDest`" -InstallDir `"$fullInstallDir`""
    if ($NoShortcut) {
        $uninstallCmd += ' -NoShortcut'
    }
    elseif (-not [string]::IsNullOrWhiteSpace($ShortcutPath)) {
        $uninstallCmd += " -ShortcutPath `"$ShortcutPath`""
    }
    if ($UninstallRegPath -ne 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FluxerClient') {
        $uninstallCmd += " -UninstallRegPath `"$UninstallRegPath`""
    }
    Set-ItemProperty -Path $UninstallRegPath -Name 'DisplayName' -Value 'Fluxer Client'
    Set-ItemProperty -Path $UninstallRegPath -Name 'DisplayVersion' -Value $version
    Set-ItemProperty -Path $UninstallRegPath -Name 'Publisher' -Value 'Fluxer'
    Set-ItemProperty -Path $UninstallRegPath -Name 'InstallLocation' -Value $fullInstallDir
    Set-ItemProperty -Path $UninstallRegPath -Name 'DisplayIcon' -Value "$destExe,0"
    Set-ItemProperty -Path $UninstallRegPath -Name 'UninstallString' -Value $uninstallCmd
    Set-ItemProperty -Path $UninstallRegPath -Name 'NoModify' -Value 1 -Type DWord
    Set-ItemProperty -Path $UninstallRegPath -Name 'NoRepair' -Value 1 -Type DWord
    Set-ItemProperty -Path $UninstallRegPath -Name 'EstimatedSize' -Value $sizeKb -Type DWord
}

if (-not $Quiet) {
    Write-Host "Installed Fluxer Client $version to $fullInstallDir"
    if (-not $NoShortcut) { Write-Host "Start Menu shortcut: $ShortcutPath" }
    if (-not $NoUninstallReg) { Write-Host "Uninstall registry:  $UninstallRegPath" }
}
