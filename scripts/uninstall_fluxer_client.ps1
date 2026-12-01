# Per-user Windows uninstaller for Fluxer (Rust GPUI client).
#
# Removes installed binaries, the Start Menu shortcut, and the HKCU Uninstall
# registry entry. User profile data (%APPDATA%\fluxer_client) is preserved
# unless -RemoveUserData is explicitly passed.

[CmdletBinding()]
param(
    [string]$InstallDir = '',
    [string]$UninstallRegPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FluxerClient',
    [string]$ShortcutPath = '',
    [switch]$NoShortcut,
    [switch]$RemoveUserData,
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $InstallDir = $PSScriptRoot
}
$fullInstallDir = [System.IO.Path]::GetFullPath($InstallDir)
$targetExe = Join-Path $fullInstallDir 'fluxer_client.exe'

# Only check processes running from this exact InstallDir.
$running = Get-Process -Name 'fluxer_client' -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $targetExe) } catch { $false }
}
if ($running) {
    throw "Fluxer Client is currently running from $targetExe. Close it before uninstalling."
}

if (-not $NoShortcut) {
    if ([string]::IsNullOrWhiteSpace($ShortcutPath)) {
        $programsDir = [Environment]::GetFolderPath('Programs')
        $ShortcutPath = Join-Path $programsDir 'Fluxer Client.lnk'
    }
    if (Test-Path -LiteralPath $ShortcutPath -PathType Leaf) {
        Remove-Item -LiteralPath $ShortcutPath -Force
    }
}

if (-not [string]::IsNullOrWhiteSpace($UninstallRegPath) -and (Test-Path -LiteralPath $UninstallRegPath)) {
    Remove-Item -LiteralPath $UninstallRegPath -Recurse -Force
}

foreach ($f in @('fluxer_client.exe', 'fluxer_voice_worker.exe', 'README.txt', 'uninstall_fluxer_client.ps1')) {
    $p = Join-Path $fullInstallDir $f
    if (Test-Path -LiteralPath $p -PathType Leaf) {
        Remove-Item -LiteralPath $p -Force
    }
}

if (Test-Path -LiteralPath $fullInstallDir -PathType Container) {
    $remaining = Get-ChildItem -LiteralPath $fullInstallDir -Force -ErrorAction SilentlyContinue
    if (-not $remaining) {
        Remove-Item -LiteralPath $fullInstallDir -Force
    }
}

if ($RemoveUserData) {
    $userData = Join-Path $env:APPDATA 'fluxer_client'
    if (Test-Path -LiteralPath $userData -PathType Container) {
        Remove-Item -LiteralPath $userData -Recurse -Force
    }
}

if (-not $Quiet) {
    Write-Host "Uninstalled Fluxer Client from $fullInstallDir"
}
