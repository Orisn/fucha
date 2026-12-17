# SPDX-License-Identifier: GPL-3.0-or-later
# Builds one exact standalone Windows preview payload. Does not install or publish anything.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Output,
    [Parameter(Mandatory)] [string] $Version,
    [string] $Toolchain = '1.100.1',
    [switch] $Rehearsal
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-preview\.[1-9]\d*$') {
    throw 'Use a dedicated standalone preview version, e.g. 0.2.0-preview.1'
}
if ($Rehearsal -and ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $Version -notin @('0.2.0-preview.1', '0.2.0-preview.2'))) {
    throw 'Rehearsal packaging uses only the fixed A/B versions on disposable hosted Windows.'
}
$variant = if ($Rehearsal) { 'Rehearsal' } else { 'Preview' }
$track = if ($Rehearsal) { 'rehearsal' } else { 'release' }
$feature = if ($Rehearsal) { 'standalone-rehearsal' } else { 'standalone-distribution' }
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$target = 'x86_64-pc-windows-msvc'
$manifest = Join-Path $root 'native-gpui\Cargo.toml'
$source = (git -C $root rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $source -notmatch '^[0-9a-f]{40}$') { throw 'Missing exact source commit' }
$changes = @(git -C $root status --porcelain --untracked-files=all)
if ($LASTEXITCODE -ne 0 -or $changes.Count -ne 0) { throw 'Package only a clean source checkout' }
$dist = (New-Item -ItemType Directory -Force -Path $Output).FullName
$name = "Fucha-Standalone-$variant-$Version-windows-x64.zip"
$zip = Join-Path $dist $name
$sums = Join-Path $dist 'SHA256SUMS.txt'
if ((Test-Path -LiteralPath $zip) -or (Test-Path -LiteralPath $sums)) { throw 'Use a fresh standalone output directory' }
$work = Join-Path ([IO.Path]::GetTempPath()) ('fucha-standalone-pkg-' + [guid]::NewGuid().ToString('N'))
$payload = (New-Item -ItemType Directory -Path (Join-Path $work 'payload')).FullName
$build = if ($Rehearsal) {
    Join-Path $env:RUNNER_TEMP 'fucha-standalone-rehearsal-target'
} else { Join-Path $work 'target' }
$verified = Join-Path $work 'verify'
$oldFlags = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS
$oldSource = $env:FUCHA_STANDALONE_SOURCE
$oldVersion = $env:FUCHA_STANDALONE_VERSION
$publishedZip = $false

function Cargo-Assert {
    & cargo "+$Toolchain" @args
    if ($LASTEXITCODE) { throw "Targeted cargo command failed ($LASTEXITCODE)" }
}
function Hash([string] $File) {
    (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}
function Run-PairProof([string] $Path) {
    $gui = Join-Path $Path 'fucha-gpui.exe'
    $run = Start-Process -FilePath $gui -WorkingDirectory $Path -ArgumentList '--fucha-verify-standalone-pair' -PassThru
    try {
        if (-not $run.WaitForExit(15000)) {
            Stop-Process -Id $run.Id -Force
            throw 'The packaged GUI did not verify its two-executable layout'
        }
        if ($run.ExitCode -ne 0) { throw 'The packaged pair did not match the source metadata and local SHA-256 manifest' }
    } finally {
        $run.Dispose()
    }
}
function Add-Notices([object] $Metadata, [string] $Start, [string] $To) {
    $nodes = @{}
    $packages = @{}
    foreach ($node in $Metadata.resolve.nodes) { $nodes[$node.id] = $node }
    foreach ($package in $Metadata.packages) { $packages[$package.id] = $package }
    $stack = [Collections.Generic.Stack[string]]::new()
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $stack.Push($Start)
    while ($stack.Count -gt 0) {
        $id = $stack.Pop()
        if (-not $seen.Add($id)) { continue }
        foreach ($dependency in $nodes[$id].deps) { $stack.Push($dependency.pkg) }
        $package = $packages[$id]
        if (-not $package.source) { continue }
        # Include sources in the listing and avoid collisions between independently pinned
        # Core/GUI packages with the same name/version from different registries or Git commits.
        $fingerprint = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($id))).Substring(0, 12).ToLowerInvariant()
        $key = "$($package.name)-$($package.version)-$fingerprint" -replace '[^A-Za-z0-9._-]', '_'
        $src = Split-Path $package.manifest_path -Parent
        $files = @(Get-ChildItem -LiteralPath $src -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE|AUTHORS)' })
        if ($package.license_file) {
            $extra = Get-Item -LiteralPath (Join-Path $src $package.license_file)
            if ($extra -is [IO.FileInfo] -and $extra.FullName -notin @($files | ForEach-Object FullName)) { $files += $extra }
        }
        $out = New-Item -ItemType Directory -Force -Path (Join-Path $To $key)
        $i = 0
        foreach ($file in $files) {
            $i++
            $plain = $file.Name -replace '[^A-Za-z0-9._-]', '_'
            Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $out.FullName "$i-${plain}.txt")
        }
        "$($package.name) $($package.version) | $($package.license) | $($package.source) | $key"
    }
}

Push-Location $root
try {
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
    $env:FUCHA_STANDALONE_SOURCE = $source
    $env:FUCHA_STANDALONE_VERSION = $Version
    Cargo-Assert build --locked --release --target $target --target-dir $build -p mdm-core --features owned-distribution --bin fucha-owned-runtime
    Cargo-Assert build --locked --release --target $target --target-dir $build --manifest-path $manifest --features $feature
    foreach ($exe in @('fucha-gpui.exe', 'fucha-owned-runtime.exe')) {
        Copy-Item -LiteralPath (Join-Path $build "$target\release\$exe") -Destination $payload
    }
    $pair = [ordered]@{
        schema = 1; track = $track; profile_schema = 1; wire = 2; version = $Version; source = $source
        gui_sha256 = Hash (Join-Path $payload 'fucha-gpui.exe')
        core_sha256 = Hash (Join-Path $payload 'fucha-owned-runtime.exe')
    }
    $pair | ConvertTo-Json -Compress | Set-Content -Encoding ascii -LiteralPath (Join-Path $payload 'fucha-standalone-pair.json')
    Run-PairProof $payload
    Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $payload 'LICENSE.txt')
    Copy-Item -LiteralPath (Join-Path $root 'ATTRIBUTION.md') -Destination (Join-Path $payload 'ATTRIBUTION.txt')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'WINDOWS-STANDALONE-QUICKSTART.txt') -Destination (Join-Path $payload '开始阅读.txt')
    Set-Content -Encoding ascii -LiteralPath (Join-Path $payload 'SOURCE.txt') -Value @(
        "Fucha Standalone $variant $Version"
        "Both executables built from $source with Rust $Toolchain/$target"
        "Complete corresponding source and upstream attribution: https://github.com/Orisn/fucha/tree/$source"
        "Archive: https://github.com/Orisn/fucha/archive/$source.zip"
        'Exact dependency sources: Cargo.lock and native-gpui/Cargo.lock in the corresponding source archive.'
        'This standalone preview is not signed and does not enable browser integration by default.'
    )
    $notices = (New-Item -ItemType Directory -Path (Join-Path $payload 'ThirdParty')).FullName
    $guiMeta = (Cargo-Assert metadata --locked --format-version 1 --filter-platform $target --manifest-path $manifest --features $feature | Out-String) | ConvertFrom-Json
    $coreMeta = (Cargo-Assert metadata --locked --format-version 1 --filter-platform $target --manifest-path (Join-Path $root 'crates/core/Cargo.toml') --features owned-distribution | Out-String) | ConvertFrom-Json
    $coreNode = @($coreMeta.packages | Where-Object { $_.name -eq 'mdm-core' -and -not $_.source })
    if ($coreNode.Count -ne 1 -or -not $guiMeta.resolve.root) { throw 'Unable to identify the two real dependency roots' }
    $guin = Join-Path $notices 'GUI'; $corn = Join-Path $notices 'Core'
    New-Item -ItemType Directory -Path $guin, $corn | Out-Null
    Add-Notices $guiMeta $guiMeta.resolve.root $guin | Sort-Object | Set-Content -Encoding utf8 -LiteralPath (Join-Path $guin 'DEPENDENCIES.txt')
    Add-Notices $coreMeta $coreNode[0].id $corn | Sort-Object | Set-Content -Encoding utf8 -LiteralPath (Join-Path $corn 'DEPENDENCIES.txt')

    $scratchZip = Join-Path $work $name
    # Write canonical slash-separated ZIP paths ourselves, independent of host ZipFile defaults.
    $archiveFile = [IO.File]::Open($scratchZip, [IO.FileMode]::CreateNew)
    try {
        $archive = [IO.Compression.ZipArchive]::new($archiveFile, [IO.Compression.ZipArchiveMode]::Create, $true)
        try {
            foreach ($entry in Get-ChildItem -LiteralPath $payload -File -Recurse -Force | Sort-Object FullName) {
                $relative = [IO.Path]::GetRelativePath($payload, $entry.FullName).Replace([char]92, [char]47)
                $item = $archive.CreateEntry($relative, [IO.Compression.CompressionLevel]::Optimal)
                $inputStream = [IO.File]::OpenRead($entry.FullName)
                try {
                    $outputStream = $item.Open()
                    try { $inputStream.CopyTo($outputStream) } finally { $outputStream.Dispose() }
                } finally { $inputStream.Dispose() }
            }
        } finally { $archive.Dispose() }
    } finally { $archiveFile.Dispose() }
    Expand-Archive -LiteralPath $scratchZip -DestinationPath $verified
    Run-PairProof $verified
    foreach ($entry in Get-ChildItem -LiteralPath $payload -File -Recurse -Force) {
        $relative = [IO.Path]::GetRelativePath($payload, $entry.FullName)
        $readback = Join-Path $verified $relative
        if ((Hash $readback) -ne (Hash $entry.FullName)) { throw "Opened ZIP differs at $relative" }
    }
    Copy-Item -LiteralPath $scratchZip -Destination $zip
    $publishedZip = $true
    Set-Content -Encoding ascii -LiteralPath $sums -Value "$(Hash $zip)  $name"
    Write-Host "Built and hash-readback-verified standalone ZIP; not installed or published: $zip"
} catch {
    if ($publishedZip -and (Test-Path -LiteralPath $zip)) { Remove-Item -LiteralPath $zip }
    if (Test-Path -LiteralPath $sums) { Remove-Item -LiteralPath $sums }
    throw
} finally {
    Pop-Location
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = $oldFlags
    $env:FUCHA_STANDALONE_SOURCE = $oldSource
    $env:FUCHA_STANDALONE_VERSION = $oldVersion
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}
