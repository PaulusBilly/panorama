#requires -Version 7
# Verifies the zip produced by package-windows.ps1, then smoke-runs the packaged exe.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$appDir = Join-Path $repo 'crates/panorama-app'
$pkgDir = Join-Path $repo 'target/package'
$version = (Select-String -Path (Join-Path $appDir 'Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
$zip = Join-Path $pkgDir "panorama-$version-windows-x64.zip"
$manifest = Get-Content -Raw (Join-Path $repo 'libmpv/windows.json') | ConvertFrom-Json
if ($manifest.source.url -match 'x86_64-v[234]') { throw "FAIL: libmpv must be the baseline x86_64 build: $($manifest.source.url)" }
$noticesDir = Join-Path $repo $manifest.noticesDirectory

# Same stage lookup as package-windows.ps1 (this checkout, else the main checkout of a worktree).
$stageRel = '.cache/panorama/windows-libmpv/current'
$stageDir = Join-Path $repo $stageRel
$mainRoot = Split-Path -Parent ([IO.Path]::GetFullPath((git -C $repo rev-parse --git-common-dir), $repo))
if (@('libmpv-2.dll', 'vulkan-1.dll', 'vulkan-loader-LICENSE') | Where-Object { -not (Test-Path -LiteralPath (Join-Path $stageDir $_)) }) { $stageDir = Join-Path $mainRoot $stageRel }
$stagedDll = Join-Path $stageDir 'libmpv-2.dll'
$stagedVulkan = Join-Path $stageDir 'vulkan-1.dll'
foreach ($p in $zip, "$zip.sha256", $stagedDll, $stagedVulkan, $noticesDir) { if (-not (Test-Path -LiteralPath $p)) { throw "Missing: $p" } }

$expected = [Collections.Generic.List[string]]@('BUILD.txt', 'libmpv-2.dll', 'licenses/LICENSE', 'licenses/OFL.txt', 'licenses/tabler-icons-LICENSE', 'licenses/vulkan-loader/LICENSE', 'panorama.exe', 'vulkan-1.dll')
foreach ($f in Get-ChildItem -File -Recurse $noticesDir) { $expected.Add('licenses/libmpv/' + [IO.Path]::GetRelativePath($noticesDir, $f.FullName).Replace('\', '/')) }

function Assert([bool]$ok, [string]$msg) { if (-not $ok) { throw "FAIL: $msg" } }
function Test-Pe64([byte[]]$b) {
    if ($b.Length -lt 0x40 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { return $false }
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    $pe -gt 0 -and $pe + 6 -le $b.Length -and [Text.Encoding]::ASCII.GetString($b, $pe, 4) -eq "PE`0`0" -and [BitConverter]::ToUInt16($b, $pe + 4) -eq 0x8664
}

$zipSha = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
Assert ((Get-Content -Raw "$zip.sha256").Trim().Split(' ')[0] -eq $zipSha) 'zip sha256 does not match .sha256 file'

Add-Type -AssemblyName System.IO.Compression.FileSystem
$tmp = Join-Path ([IO.Path]::GetTempPath()) "panorama-verify-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $tmp | Out-Null
try {
    $za = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $names = [string[]]($za.Entries | ForEach-Object FullName)
        foreach ($n in $names) {
            Assert (-not ($n.StartsWith('/') -or $n.Contains('\') -or $n -match '^[A-Za-z]:' -or ($n.Split('/') -contains '..'))) "unsafe member path '$n'"
        }
        Assert ($names.Count -eq @($names | Select-Object -Unique).Count) 'duplicate members'
        $diff = Compare-Object ([string[]]($expected | Sort-Object)) ([string[]]($names | Sort-Object))
        Assert (-not $diff) "member list differs: $($diff | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" })"
        $extract = Join-Path $tmp 'pkg'
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $extract)
    } finally { $za.Dispose() }

    foreach ($n in 'panorama.exe', 'libmpv-2.dll', 'vulkan-1.dll') {
        $bytes = [IO.File]::ReadAllBytes((Join-Path $extract $n))
        Assert (Test-Pe64 $bytes) "$n is not a PE x64 image"
        Assert (-not ([Text.Encoding]::ASCII.GetString($bytes) -match '(?i)vcruntime140')) "$n needs VCRUNTIME140.dll"
    }
    $exeText = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Join-Path $extract 'panorama.exe')))
    Assert ($exeText -match 'longPathAware[^>]*>true<') 'panorama.exe has no long path support in its manifest'
    Assert ($exeText -match '(?i)dpiAware') 'panorama.exe lost the DPI settings GPUI puts in its manifest'
    Assert ((Get-FileHash -Algorithm SHA256 (Join-Path $extract 'libmpv-2.dll')).Hash -eq (Get-FileHash -Algorithm SHA256 $stagedDll).Hash) 'libmpv-2.dll differs from the staged file'
    Assert ((Get-FileHash -Algorithm SHA256 (Join-Path $extract 'vulkan-1.dll')).Hash -eq (Get-FileHash -Algorithm SHA256 $stagedVulkan).Hash) 'vulkan-1.dll differs from the staged file'
    Write-Host "OK: $($names.Count) members, PE x64, no VC++ runtime needed, libmpv and Vulkan loader match the stage, zip sha256 matches"
    $names | ForEach-Object { Write-Host "  $_" }

    # The release exe is a GUI-subsystem app, so --help output is not capturable; detect the flag in the binary.
    $exePath = Join-Path $extract 'panorama.exe'
    if (-not [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exePath)).Contains('--screenshot')) {
        # A shipped build has no --screenshot, so check that it opens and stays open.
        $dataDir = Join-Path $tmp 'data'
        New-Item -ItemType Directory $dataDir | Out-Null
        # Launching points this user's panorama:// links at the exe, which is deleted below: put them back.
        $linkKey = 'HKCU:\Software\Classes\panorama'
        $linkCommand = "$linkKey\shell\open\command"
        $hadLinks = Test-Path -LiteralPath $linkKey
        $hadCommand = Test-Path -LiteralPath $linkCommand
        $previous = if ($hadCommand) { (Get-Item -LiteralPath $linkCommand).GetValue('') } else { $null }
        # CI keeps a startup failure from waiting in a message box, where it would pass as running.
        $previousCi = $env:CI
        $env:CI = '1'
        try {
            $p = Start-Process -FilePath $exePath -ArgumentList '--data-dir', "`"$dataDir`"", '--size', '1280x800' -WorkingDirectory $extract -PassThru
        } finally { $env:CI = $previousCi }
        try {
            Start-Sleep -Seconds 10
            Assert (-not $p.HasExited) "panorama.exe exited within 10 s of launch with $(if ($p.HasExited) { $p.ExitCode })"
            $startupLog = Join-Path $dataDir 'startup-error.log'
            Assert (-not (Test-Path -LiteralPath $startupLog)) "panorama.exe logged a startup error: $(if (Test-Path -LiteralPath $startupLog) { Get-Content -Raw $startupLog })"
        } finally {
            if (-not $p.HasExited) { $p.Kill($true); $p.WaitForExit(10000) | Out-Null }
            if ($null -ne $previous) {
                Set-Item -LiteralPath $linkCommand -Value $previous
            } elseif (-not $hadLinks) {
                if (Test-Path -LiteralPath $linkKey) { Remove-Item -LiteralPath $linkKey -Recurse }
            } elseif (-not $hadCommand) {
                if (Test-Path -LiteralPath $linkCommand) { Remove-Item -LiteralPath $linkCommand -Recurse }
            } elseif (Test-Path -LiteralPath $linkCommand) {
                $cmdKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Classes\panorama\shell\open\command', $true)
                if ($cmdKey) {
                    try { $cmdKey.DeleteValue('', $false) } finally { $cmdKey.Dispose() }
                }
            }
        }
        Write-Host 'OK: launch smoke (still running after 10 s)'
    } else {
        $png = Join-Path $tmp 'home.png'
        $p = Start-Process -FilePath $exePath -ArgumentList '--screenshot', 'home', $png -WorkingDirectory $extract -PassThru
        if (-not $p.WaitForExit(60000)) { $p.Kill($true); throw 'FAIL: --screenshot timed out after 60 s' }
        Assert ($p.ExitCode -eq 0) "--screenshot exited with $($p.ExitCode)"
        Assert ((Test-Path $png) -and (Get-Item $png).Length -gt 0) 'screenshot PNG missing or empty'
        Assert (([IO.File]::ReadAllBytes($png)[0..7] -join ',') -eq '137,80,78,71,13,10,26,10') 'screenshot is not a PNG'
        Write-Host "OK: screenshot smoke ($((Get-Item $png).Length) bytes)"
    }
} finally { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }
