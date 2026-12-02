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
# Before step 3 two gates run and a failure aborts the release: (a) both zips must contain
# fluxer_client.exe and fluxer_voice_worker.exe, (b) the smoke suite (voice join, message send,
# screen share start/stop: `tools\parity_lab\scenario.py run --suite smoke`) must pass on the running
# test client. -SkipSmoke skips (b) only and is reserved for an explicit director decision.

[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Notes = '',
    # Staging root (default <repo>\dist); use another folder while a dist exe is running.
    [string]$DistRoot = '',
    [switch]$DryRun,
    # Skips the smoke scenarios (not the zip content check). Director-only escape hatch.
    [switch]$SkipSmoke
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
$requiredEntries = @('fluxer_client.exe', 'fluxer_voice_worker.exe')
$smokeScript = Join-Path $repoRoot 'tools\parity_lab\scenario.py'
$smokeArgs = @('-I', $smokeScript, 'run', '--suite', 'smoke')

function Assert-ZipEntries([string]$Path, [string[]]$Required) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $names = @($archive.Entries | ForEach-Object { $_.FullName })
    }
    finally {
        $archive.Dispose()
    }
    foreach ($entry in $Required) {
        if ($names -notcontains $entry) { throw "release zip $Path is missing $entry (entries: $($names -join ', '))" }
    }
}

$ghArgs = @('release', 'create', $tag, $zip, $installerZip, $feed, $readme, '-R', $Repo, '--target', $Branch,
    '--latest', '--title', "Fluxer client $Version", '--notes', $(if ($Notes) { $Notes } else { "Fluxer client $Version" }))

if ($DryRun) {
    Write-Host "[DryRun] version $Version (Cargo.toml matches)"
    Write-Host "[DryRun] & $packageScript -IncludeVoiceWorker -Zip -Installer -FeedBaseUrl $FeedBaseUrl -Notes $Notes"
    Write-Host "[DryRun] assets: $zip, $installerZip, $feed, $readme"
    Write-Host "[DryRun] zip entries required: $($requiredEntries -join ', ')"
    foreach ($z in @($zip, $installerZip)) {
        if (Test-Path -LiteralPath $z -PathType Leaf) {
            Assert-ZipEntries $z $requiredEntries
            Write-Host "[DryRun] zip entry check OK: $z"
        }
        else {
            Write-Host "[DryRun] zip entry check skipped (not built yet): $z"
        }
    }
    if ($SkipSmoke) { Write-Host '[DryRun] smoke skipped (-SkipSmoke)' }
    else { Write-Host "[DryRun] python $($smokeArgs -join ' ')" }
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
foreach ($z in @($zip, $installerZip)) { Assert-ZipEntries $z $requiredEntries }
Write-Host 'Zip entry check OK (fluxer_client.exe, fluxer_voice_worker.exe in both zips).'
if ($SkipSmoke) {
    Write-Warning 'Smoke scenarios skipped (-SkipSmoke).'
}
else {
    Push-Location $repoRoot
    try { & python @smokeArgs } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw "smoke scenarios failed ($LASTEXITCODE); release not published." }
}
& gh @ghArgs
if ($LASTEXITCODE -ne 0) { throw "gh release create failed ($LASTEXITCODE)" }
Write-Host "Published $tag"
