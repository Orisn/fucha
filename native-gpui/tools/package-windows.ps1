# SPDX-License-Identifier: GPL-3.0-or-later
# Package and smoke-test the independent GPUI preview, with no live MDM connection.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Output,
    [string] $Toolchain = '1.100.1',
    [string] $Version = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$app = Join-Path $repo 'native-gpui'
$cargoToml = Get-Content -LiteralPath (Join-Path $app 'Cargo.toml') -Raw
$versionMatch = [regex]::Match($cargoToml, '(?ms)^\[package\]\s*.*?^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) { throw 'native-gpui/Cargo.toml is missing the package version' }
$manifestVersion = $versionMatch.Groups[1].Value
$releaseVersion = if ($Version) { $Version } else { $manifestVersion }
if ($releaseVersion -ne $manifestVersion) {
    throw "Requested version $releaseVersion does not match Cargo.toml version $manifestVersion"
}
if ($releaseVersion -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
    throw "Unsupported release version: $releaseVersion"
}
$archiveName = "Fucha-GPUI-Preview-$releaseVersion-windows-x64.zip"
New-Item -ItemType Directory -Path $Output -Force | Out-Null
$dist = (Resolve-Path $Output).Path
$archive = Join-Path $dist $archiveName
if (Test-Path $archive) { throw "Refusing to overwrite $archiveName" }

function Assert-Exit([string] $Step) {
    if ($LASTEXITCODE -ne 0) { throw "$Step failed with exit code $LASTEXITCODE" }
}

function Assert-X64([string] $Exe) {
    # Require a native Windows GUI executable with an AMD64 PE header, not an accidental Linux build.
    $reader = [System.IO.BinaryReader]::new([IO.File]::OpenRead($Exe))
    try {
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw 'Missing MZ header' }
        [void]$reader.BaseStream.Seek(0x3C, 'Begin')
        $offset = $reader.ReadUInt32()
        [void]$reader.BaseStream.Seek($offset, 'Begin')
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'Packaged binary is not Windows AMD64'
        }
        [void]$reader.BaseStream.Seek($offset + 24, 'Begin')
        if ($reader.ReadUInt16() -ne 0x20B) { throw 'Missing PE32+ optional header' }
        [void]$reader.BaseStream.Seek($offset + 24 + 68, 'Begin')
        if ($reader.ReadUInt16() -ne 2) { throw 'Packaged binary does not use the GUI subsystem' }
    } finally {
        $reader.Dispose()
    }
}

function Assert-Window([string] $Exe, [string] $Mode) {
    $options = @{
        FilePath = $Exe
        WorkingDirectory = Split-Path $Exe -Parent
        PassThru = $true
    }
    # The first check is literally the double-click/default behavior (no args).
    if ($Mode) { $options.ArgumentList = @($Mode) }
    $process = Start-Process @options
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while ($timer.Elapsed.TotalSeconds -lt 45) {
            $process.Refresh()
            if ($process.HasExited) { throw "GPUI stopped before creating a window ($($process.ExitCode))" }
            if ($process.MainWindowHandle -ne [IntPtr]::Zero -and $process.MainWindowTitle -like '*The Star Raft') {
                Start-Sleep -Milliseconds 500
                $process.Refresh()
                if ($process.HasExited) { throw 'GPUI stopped after creating its window' }
                Write-Host "Opened GPUI window: $($process.MainWindowTitle) (mode: $Mode)"
                return
            }
            Start-Sleep -Milliseconds 200
        }
        throw 'Expected GPUI window did not appear within 45 seconds'
    } finally {
        if (-not $process.HasExited) {
            if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(3000)) {
                Stop-Process -Id $process.Id -ErrorAction SilentlyContinue
            }
        }
        $process.Dispose()
    }
}

$oldFlags = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS
$stageParent = Join-Path ([System.IO.Path]::GetTempPath()) ('fucha-gpui-' + [guid]::NewGuid())
$stage = Join-Path $stageParent 'package'
$expanded = Join-Path $stageParent 'verify'
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $app 'target' }

Push-Location $app
try {
    # Bundle the C runtime into the Windows binary; no separate VC runtime download is intended.
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
    cargo "+$Toolchain" fmt --check
    Assert-Exit 'Formatting check'
    cargo "+$Toolchain" test --locked --target $target
    Assert-Exit 'Offline-state and mocked window tests'
    cargo "+$Toolchain" build --locked --release --target $target
    Assert-Exit 'Windows release build'
    $exe = Join-Path $targetDir "$target/release/fucha-gpui.exe"
    Assert-X64 $exe

    New-Item -ItemType Directory -Path $stage -Force | Out-Null
    Copy-Item -LiteralPath $exe -Destination $stage
    Copy-Item -LiteralPath (Join-Path $repo 'LICENSE') -Destination (Join-Path $stage 'LICENSE.txt')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'WINDOWS-QUICKSTART.txt') -Destination (Join-Path $stage '开始阅读.txt')
    Set-Content -LiteralPath (Join-Path $stage 'Connect-to-MDM.cmd') -Encoding ascii -Value @(
        '@echo off'
        'start "" "%~dp0fucha-gpui.exe" --live'
    )

    $sourceSha = (git -C $repo rev-parse HEAD).Trim()
    Assert-Exit 'Reading build commit'
    Set-Content -LiteralPath (Join-Path $stage 'SOURCE.txt') -Encoding ascii -Value @(
        "Version: $releaseVersion"
        "Build commit: $sourceSha"
        "Source: https://github.com/Orisn/fucha/tree/$sourceSha/native-gpui"
        "Source archive: https://github.com/Orisn/fucha/archive/$sourceSha.zip"
        "Pinned dependency versions and checksums: native-gpui/Cargo.lock"
        "Compiler: Rust $Toolchain, $target"
    )

    $metadataJson = cargo "+$Toolchain" metadata --locked --format-version 1 --filter-platform $target
    Assert-Exit 'Dependency metadata'
    $metadata = ($metadataJson -join [Environment]::NewLine) | ConvertFrom-Json
    $licenses = Join-Path $stage 'ThirdParty'
    New-Item -ItemType Directory -Path $licenses | Out-Null
    $entries = foreach ($package in $metadata.packages | Sort-Object name,version) {
        if (-not $package.source) { continue }
        $id = "$($package.name)-$($package.version)"
        $location = Split-Path $package.manifest_path -Parent
        $notices = @(Get-ChildItem -LiteralPath $location -File |
            Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE|AUTHORS)' })
        if ($package.license_file) {
            $declared = Get-Item -LiteralPath (Join-Path $location $package.license_file)
            if ($declared -is [IO.FileInfo] -and $declared.FullName -notin @($notices | ForEach-Object FullName)) {
                $notices += $declared
            }
        }
        if ($notices.Count) {
            $noticeDir = Join-Path $licenses $id
            New-Item -ItemType Directory -Path $noticeDir | Out-Null
            foreach ($file in $notices) { Copy-Item -LiteralPath $file.FullName -Destination $noticeDir }
        }
        "$id | $($package.license) | https://crates.io/crates/$($package.name)/$($package.version)"
    }
    Set-Content -LiteralPath (Join-Path $licenses 'DEPENDENCIES.txt') -Encoding utf8 -Value $entries

    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $archive -CompressionLevel Optimal
    Expand-Archive -LiteralPath $archive -DestinationPath $expanded
    $verifiedExe = Join-Path $expanded 'fucha-gpui.exe'
    $hashBefore = (Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $verifiedExe).Hash -ne $hashBefore) {
        throw 'Unpacked executable checksum mismatch'
    }
    Assert-X64 $verifiedExe
    # Smoke only the two modes that never open an MDM connection.
    Assert-Window -Exe $verifiedExe -Mode ''
    Assert-Window -Exe $verifiedExe -Mode '--offline'

    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash.ToLowerInvariant()
    Set-Content -LiteralPath (Join-Path $dist 'SHA256SUMS.txt') -Encoding ascii -Value "$hash  $archiveName"
    Write-Host "Verified package: $archiveName  sha256:$hash"
} finally {
    Pop-Location
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = $oldFlags
    if (Test-Path $stageParent) { Remove-Item -LiteralPath $stageParent -Recurse -Force }
}
