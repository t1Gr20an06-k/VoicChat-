param([string]$InnoCompiler = "$PSScriptRoot\..\target\tools\inno\ISCC.exe", [switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
Push-Location $root
try {
    if (-not $SkipBuild) {
        & cargo build --release --workspace --locked --offline
        if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
    }
    $dist = Join-Path $root 'target\dist'
    $bundle = Join-Path $dist 'VoicChat-0.3.0-windows-x64'
    New-Item -ItemType Directory -Force -Path $bundle | Out-Null
    foreach ($name in @('voicechat-client.exe', 'voicechat-server.exe')) {
        Copy-Item -LiteralPath (Join-Path $root "target\release\$name") -Destination $bundle -Force
    }
    foreach ($name in @('USER_GUIDE.md', 'LICENSE-MIT', 'LICENSE-APACHE')) {
        Copy-Item -LiteralPath (Join-Path $root $name) -Destination $bundle -Force
    }
    Copy-Item -LiteralPath (Join-Path $root 'packaging\START-HERE.html') -Destination $bundle -Force
    $metadataText = & cargo metadata --locked --offline --filter-platform x86_64-pc-windows-msvc --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Cannot collect dependency licenses' }
    $metadata = $metadataText | ConvertFrom-Json
    $notices = @('Third-party Rust dependencies. See licenses/ for their license and notice files.', '')
    foreach ($package in ($metadata.packages | Where-Object { $_.source } | Sort-Object name,version)) {
        $notices += "$($package.name) $($package.version): $($package.license) $($package.repository)"
        $packageDir = Split-Path $package.manifest_path
        $licenseDir = Join-Path $bundle "licenses\$($package.name)-$($package.version)"
        New-Item -ItemType Directory -Force -Path $licenseDir | Out-Null
        $files = @(Get-ChildItem -LiteralPath $packageDir -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE|UNLICENSE)' })
        if ($package.license_file) { $files += Get-Item -LiteralPath (Join-Path $packageDir $package.license_file) }
        foreach ($file in ($files | Sort-Object FullName -Unique)) {
            Copy-Item -LiteralPath $file.FullName -Destination $licenseDir -Force
        }
    }
    [IO.File]::WriteAllLines((Join-Path $bundle 'THIRD-PARTY-NOTICES.txt'), $notices, [Text.UTF8Encoding]::new($false))
    # Some registry license files use the Unix epoch, which ZIP cannot represent.
    # Normalize only packaged copies, leaving the source cache untouched.
    $releaseTime = [DateTime]::new(2026, 11, 30, 0, 0, 0, [DateTimeKind]::Utc)
    Get-ChildItem -LiteralPath $bundle -Recurse -File | ForEach-Object { $_.LastWriteTimeUtc = $releaseTime }
    $archive = Join-Path $dist 'VoicChat-0.3.0-windows-x64.zip'
    Compress-Archive -LiteralPath $bundle -DestinationPath $archive -Force
    if (-not (Test-Path -LiteralPath $InnoCompiler)) { throw 'Install Inno Setup, then pass its ISCC.exe using -InnoCompiler.' }
    & $InnoCompiler /Q (Join-Path $root 'packaging\voicechat.iss')
    if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed' }
    $assets = @($archive, (Join-Path $dist 'VoicChat-Setup-0.3.0-windows-x64.exe'))
    $checksums = foreach ($asset in $assets) {
        $hash = Get-FileHash -LiteralPath $asset -Algorithm SHA256
        "$($hash.Hash.ToLowerInvariant())  $([IO.Path]::GetFileName($asset))"
    }
    [IO.File]::WriteAllLines((Join-Path $dist 'SHA256SUMS.txt'), $checksums, [Text.UTF8Encoding]::new($false))
    Get-Item -LiteralPath $assets | Select-Object Name,Length
} finally { Pop-Location }
