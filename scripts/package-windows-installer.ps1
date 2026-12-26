#requires -Version 7
# Builds the Velopack release under target/velopack/ from the verified folder that
# package-windows.ps1 assembles: PanoramaApp-win-Setup.exe, the full .nupkg, a delta from the
# previous release when one is there, and releases.win.json, the feed the app updates from.
# Published, the installer is renamed Panorama-<version>-Windows-Setup.exe.
# Needs vpk at the same version as the velopack crate:
#   dotnet tool install -g vpk --version 1.3.39-g8d2844f
# With -Delta it first pulls the previous release from GitHub, so a delta can be made.
# With -Publish it builds nothing: it uploads what an earlier run left in target/velopack/ as a
# published release. Both use $env:GITHUB_TOKEN; only -Publish needs it to write releases.
param([switch]$Delta, [switch]$Publish)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $repo 'target/package/panorama-windows-x64'
$out = Join-Path $repo 'target/velopack'
$icon = Join-Path $repo 'packaging/windows/panorama.ico'
$repoUrl = 'https://github.com/PaulusBilly/panorama'

if (-not (Get-Command vpk -ErrorAction SilentlyContinue)) {
    throw 'vpk is not installed. Run: dotnet tool install -g vpk --version 1.3.39-g8d2844f'
}

if (($Delta -or $Publish) -and -not $env:GITHUB_TOKEN) { throw 'GITHUB_TOKEN is not set' }

$version = (Select-String -Path (Join-Path $repo 'crates/panorama-app/Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
if (-not $Publish) {
    & (Join-Path $PSScriptRoot 'package-windows.ps1')
    if ($LASTEXITCODE) { throw "package-windows.ps1 failed ($LASTEXITCODE)" }
    & (Join-Path $PSScriptRoot 'verify-windows-package.ps1')
    if ($LASTEXITCODE) { throw "verify-windows-package.ps1 failed ($LASTEXITCODE)" }

    # vpk refuses to pack a version at or below one already in the folder, so start clean.
    Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $out | Out-Null

    if ($Delta) {
        vpk download github --repoUrl $repoUrl --token $env:GITHUB_TOKEN --outputDir $out
        if ($LASTEXITCODE) { throw "vpk download failed ($LASTEXITCODE)" }
    }

    # The pack id names the install folder, %LocalAppData%\<packId>, which uninstall deletes whole.
    # It must not be "Panorama": that folder holds panorama.db, the user's sign-in and history.
    vpk pack --packId PanoramaApp --packVersion $version --packTitle Panorama --packAuthors Panorama `
        --packDir $stage --mainExe panorama.exe --icon $icon --runtime win-x64 --outputDir $out `
        --noPortable
    if ($LASTEXITCODE) { throw "vpk pack failed ($LASTEXITCODE)" }
}

if ($Publish) {
    if (-not (Test-Path (Join-Path $out 'releases.win.json'))) { throw "nothing to publish in $out" }
    vpk upload github --repoUrl $repoUrl --token $env:GITHUB_TOKEN --outputDir $out `
        --publish --releaseName "Panorama $version" --tag "v$version" --merge
    if ($LASTEXITCODE) { throw "vpk upload failed ($LASTEXITCODE)" }

    # Velopack names the installer after the pack id. The release offers it under a name people
    # can read; the updater never downloads it, only the feed and packages beside it.
    $env:GH_TOKEN = $env:GITHUB_TOKEN
    $release = gh api "repos/PaulusBilly/panorama/releases/tags/v$version" | ConvertFrom-Json
    if ($LASTEXITCODE) { throw "reading release v$version failed ($LASTEXITCODE)" }
    $installer = $release.assets | Where-Object name -eq 'PanoramaApp-win-Setup.exe'
    if (-not $installer) { throw 'the release has no PanoramaApp-win-Setup.exe to rename' }
    gh api -X PATCH "repos/PaulusBilly/panorama/releases/assets/$($installer.id)" `
        -f name="Panorama-$version-Windows-Setup.exe" | Out-Null
    if ($LASTEXITCODE) { throw "renaming the installer failed ($LASTEXITCODE)" }
}

$setup = Join-Path $out 'PanoramaApp-win-Setup.exe'
Write-Host "Installer: $setup ($((Get-Item $setup).Length) bytes)"
