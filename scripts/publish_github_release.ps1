# Packages the Rust client and publishes it as a GitHub release (the default update feed).
#
# Usage:
#   $env:FLUXER_UPDATE_SIGNING_KEY = '<absolute path to the Ed25519 PKCS#8 PEM outside the repo>'
#   scripts\publish_github_release.ps1 -Version 0.1.1 -Notes "Fixes voice join"
#   scripts\publish_github_release.ps1 -Version 0.1.1 -Notes "..." -DryRun   # prints, no build/gh call
#
# Steps: 1) -Version must equal fluxer_client\app\Cargo.toml `version` (bump it and commit
# first), 2) package_fluxer_client.ps1 -IncludeVoiceWorker -Zip -Installer -FeedBaseUrl <latest/download>,
# 3) gh release create fluxer-client-v<version> (latest, not prerelease) with the zip,
# installer zip, latest.json and README. Clients read <FeedBaseUrl>/latest.json.

[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Notes = '',
    # Staging root (default <repo>\dist); use another folder while a dist exe is running.
    [string]$DistRoot = '',
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$Repo = 'CJsw12/fluxer'
$Branch = 'desktop-rs'
$FeedBaseUrl = "https://github.com/$Repo/releases/latest/download/"

$repoRoot = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $repoRoot 'fluxer_client\app\Cargo.toml'
$line = Select-String -LiteralPath $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $line) { throw "could not read the package version from $cargoToml" }
$cargoVersion = $line.Matches[0].Groups[1].Value
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.+-]+)?$') {
    throw "invalid version '$Version'"
}
if ($Version -ne $cargoVersion) {
    throw "-Version $Version does not match Cargo.toml version $cargoVersion; bump fluxer_client\app\Cargo.toml and commit first."
}
$tag = "fluxer-client-v$Version"
if (-not $DistRoot) { $DistRoot = Join-Path $repoRoot 'dist' }
$releaseDir = Join-Path $DistRoot 'release'
$zip = Join-Path $releaseDir "fluxer_client-$Version.zip"
$installerZip = Join-Path $releaseDir "fluxer_client-$Version-installer.zip"
$feed = Join-Path $releaseDir 'latest.json'
$readme = Join-Path $DistRoot 'fluxer_client\README.txt'

$packageScript = Join-Path $PSScriptRoot 'package_fluxer_client.ps1'
# Hashtable splat: array splat passes '-Zip' etc. as positional strings to a script.
$packageArgs = @{ IncludeVoiceWorker = $true; Zip = $true; Installer = $true; FeedBaseUrl = $FeedBaseUrl; Notes = $Notes; DistRoot = $DistRoot }
$ghArgs = @('release', 'create', $tag, $zip, $installerZip, $feed, $readme, '-R', $Repo, '--target', $Branch,
    '--latest', '--title', "Fluxer client $Version", '--notes', $(if ($Notes) { $Notes } else { "Fluxer client $Version" }))

if ($DryRun) {
    Write-Host "[DryRun] version $Version (Cargo.toml matches)"
    Write-Host "[DryRun] & $packageScript -IncludeVoiceWorker -Zip -Installer -FeedBaseUrl $FeedBaseUrl -Notes $Notes"
    Write-Host "[DryRun] assets: $zip, $installerZip, $feed, $readme"
    Write-Host "[DryRun] gh $($ghArgs -join ' ')"
    return
}

if ([string]::IsNullOrWhiteSpace($env:FLUXER_UPDATE_SIGNING_KEY)) {
    throw 'Set FLUXER_UPDATE_SIGNING_KEY to the absolute path of the Ed25519 PKCS#8 PEM.'
}
& $packageScript @packageArgs
if ($LASTEXITCODE -ne 0) { throw "package_fluxer_client.ps1 failed ($LASTEXITCODE)" }
foreach ($f in @($zip, $installerZip, $feed, $readme)) {
    if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { throw "missing release file: $f" }
}
& gh @ghArgs
if ($LASTEXITCODE -ne 0) { throw "gh release create failed ($LASTEXITCODE)" }
Write-Host "Published $tag"
