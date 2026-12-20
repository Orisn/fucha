# SPDX-License-Identifier: GPL-3.0-or-later
# Wrap exactly the already-probed portable payload, then verify installation in a clean user.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Output,
    [Parameter(Mandatory)] [string] $Version
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Installer invocation and uninstallation in this harness require a disposable GitHub Windows runner.'
}
$profile = Join-Path $env:LOCALAPPDATA 'Fucha\owned-core-dev-v1'
$config = Join-Path $env:APPDATA 'fucha-standalone-dev'
$legacy = Join-Path $env:APPDATA 'misterdownloadmanager'
$oldLegacy = Join-Path $env:APPDATA 'idmnext'
if ((Test-Path -LiteralPath $profile) -or (Test-Path -LiteralPath $config) -or
    (Test-Path -LiteralPath $legacy) -or (Test-Path -LiteralPath $oldLegacy)) {
    throw 'Refusing to smoke on a machine with an existing download manager profile.'
}
if ($Version -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
    throw "Unsupported setup version: $Version"
}
$variant = 'Preview'
$track = 'release'
$product = "Fucha Standalone $variant"
$dist = (Resolve-Path -LiteralPath $Output).Path
$zipName = "Fucha-Standalone-$variant-$Version-windows-x64.zip"
$setupName = "Fucha-Standalone-$variant-$Version-windows-x64-setup.exe"
$zip = Join-Path $dist $zipName
$setup = Join-Path $dist $setupName
$sums = Join-Path $dist 'SHA256SUMS.txt'
if (Test-Path -LiteralPath $setup) { throw "Refusing to overwrite $setupName" }
$sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
$declared = (Get-Content -LiteralPath $sums -Raw).Trim()
if ($declared -cne "$sha  $zipName") {
    throw 'Portable ZIP is not the exact verified payload'
}

$iscc = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Inno Setup 6\ISCC.exe'
if (-not (Test-Path -LiteralPath $iscc -PathType Leaf)) {
    $iscc = (Get-Command ISCC.exe -CommandType Application -ErrorAction Stop).Path
}

$appId = '93288535-BED9-49AB-B359-6A9B9B9FA6A6'
$uninstallLeaf = "Software\Microsoft\Windows\CurrentVersion\Uninstall\{$appId}_is1"
$userKey = "HKCU:\$uninstallLeaf"
$machineKey = "HKLM:\$uninstallLeaf"
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) "$product.lnk"
$browserHandoff = Join-Path $env:LOCALAPPDATA 'Fucha\browser-handoff-v1'
$browserExtension = Join-Path $env:LOCALAPPDATA 'Fucha\browser-extension-v1'
$restoreMarker = Join-Path $env:LOCALAPPDATA 'Fucha\restore.request'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runValue = 'FuchaStandalone'
$foreignRunValue = 'FuchaSmokeForeign'
$foreignRunCommand = '"C:\Other\app.exe" /startup'
function Get-RunValue([string] $Name) {
    if (-not (Test-Path -LiteralPath $runKey)) { return $null }
    $item = Get-ItemProperty -LiteralPath $runKey -Name $Name -ErrorAction SilentlyContinue
    if ($null -eq $item) { return $null }
    return $item.PSObject.Properties[$Name].Value
}
if ((Test-Path -LiteralPath $userKey) -or (Test-Path -LiteralPath $machineKey) -or (Test-Path -LiteralPath $shortcut) -or
    (Test-Path -LiteralPath $browserHandoff) -or (Test-Path -LiteralPath $browserExtension) -or
    (Test-Path -LiteralPath $restoreMarker) -or ($null -ne (Get-RunValue $runValue)) -or
    ($null -ne (Get-RunValue $foreignRunValue))) {
    throw 'Setup smoke must run in a clean Windows user; refusing to touch an existing standalone installation'
}

function Invoke-VerifiedProcess([string] $Executable, [string[]] $Arguments) {
    $process = Start-Process -FilePath $Executable -ArgumentList $Arguments -PassThru -Wait
    try { if ($process.ExitCode -ne 0) { throw "Setup/uninstall exit code: $($process.ExitCode)" } }
    finally { $process.Dispose() }
}

function Assert-NoFuchaBrowserFiles([string] $Context) {
    foreach ($dir in @($browserHandoff, $browserExtension)) {
        if (Test-Path -LiteralPath $dir) { throw "$Context left Fucha browser files at $dir" }
    }
}

function Assert-InstalledWindow([string] $Executable) {
    # No arguments: test the real Start menu entry behavior. Only the runner's fresh preferences
    # disable Internet update checks; nothing on a real user's profile is modified here.
    $directory = Split-Path $Executable -Parent
    $companion = Join-Path $directory 'fucha-owned-runtime.exe'
    New-Item -ItemType Directory -Path $config | Out-Null
    '{"directory":"","dark":false,"reduced_motion":false,"auto_update":false}' |
        Set-Content -Encoding ascii -LiteralPath (Join-Path $config 'preferences.json')
    $process = Start-Process -FilePath $Executable -WorkingDirectory $directory -PassThru
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $ready = $false
        while ($timer.Elapsed.TotalSeconds -lt 45) {
            $process.Refresh()
            if ($process.HasExited) { throw "Installed standalone app exited before drawing ($($process.ExitCode))" }
            $children = @(Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue |
                Where-Object { $_.Path -ieq $companion })
            if ($process.MainWindowHandle -ne [IntPtr]::Zero -and $process.MainWindowTitle -like '*The Star Raft' -and
                $children.Count -eq 1 -and (Test-Path -LiteralPath (Join-Path $profile 'data\instance.lock'))) {
                $ready = $true
                break
            }
            Start-Sleep -Milliseconds 200
        }
        if (-not $ready) { throw 'Default launch did not open the GPUI window and the matching owned Core' }
        if ($null -ne (Get-RunValue $runValue)) {
            throw 'Default launch must not create the opt-in startup entry'
        }
        $second = Start-Process -FilePath $Executable -WorkingDirectory $directory -PassThru
        try {
            if (-not $second.WaitForExit(15000) -or $second.ExitCode -ne 0) {
                throw 'Second normal launch did not exit as a single instance'
            }
        } finally {
            if (-not $second.HasExited) { Stop-Process -Id $second.Id -Force }
            $second.Dispose()
        }
        $restoreTimer = [Diagnostics.Stopwatch]::StartNew()
        while ((Test-Path -LiteralPath $restoreMarker) -and $restoreTimer.Elapsed.TotalSeconds -lt 5) {
            Start-Sleep -Milliseconds 100
        }
        if (Test-Path -LiteralPath $restoreMarker) {
            throw 'Primary instance did not consume the single-instance restore request'
        }
        $startupProbe = Start-Process -FilePath $Executable -ArgumentList @('--fucha-startup') -WorkingDirectory $directory -PassThru
        try {
            if (-not $startupProbe.WaitForExit(15000) -or $startupProbe.ExitCode -ne 0) {
                throw 'Startup-flagged second launch did not exit as a single instance'
            }
        } finally {
            if (-not $startupProbe.HasExited) { Stop-Process -Id $startupProbe.Id -Force }
            $startupProbe.Dispose()
        }
        if (Test-Path -LiteralPath $restoreMarker) {
            throw 'Startup-flagged second launch must not wake the existing window'
        }
        $process.Refresh()
        $children = @(Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -ieq $companion })
        if ($process.HasExited -or $children.Count -ne 1) {
            throw 'Single-instance launch disturbed the running standalone app or duplicated its Core'
        }
        if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(18000)) {
            throw 'Installed standalone app did not close its Core gracefully'
        }
        $children = @(Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -ieq $companion })
        if ($process.ExitCode -ne 0 -or $children.Count -ne 0) { throw 'Standalone application left a worker or error on normal exit' }
        $ownedData = Join-Path $profile 'data'
        $queue = Get-Content -LiteralPath (Join-Path $ownedData 'fucha-queue.json') -Raw | ConvertFrom-Json
        if ($queue.version -ne 1 -or @($queue.rows).Count -ne 0 -or (Test-Path -LiteralPath (Join-Path $ownedData 'ipc.json'))) {
            throw 'Unexpected own queue or listener on first default launch'
        }
        Assert-NoFuchaBrowserFiles 'Default launch (browser takeover must remain off)'
    } finally {
        if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
        Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -ieq $companion } | Stop-Process -Force
        $process.Dispose()
    }
}

$scratch = Join-Path ([IO.Path]::GetTempPath()) ('fucha-standalone-setup-' + [guid]::NewGuid().ToString('N'))
$payload = Join-Path $scratch 'payload'
$installed = Join-Path $scratch 'installed'
$uninstaller = $null
try {
    New-Item -ItemType Directory -Path $scratch | Out-Null
    Expand-Archive -LiteralPath $zip -DestinationPath $payload
    foreach ($file in @('fucha-gpui.exe', 'fucha-owned-runtime.exe', 'fucha-standalone-pair.json')) {
        if (-not (Test-Path -LiteralPath (Join-Path $payload $file) -PathType Leaf)) {
            throw "Portable payload is missing $file"
        }
    }
    $pair = Get-Content -LiteralPath (Join-Path $payload 'fucha-standalone-pair.json') -Raw | ConvertFrom-Json
    if ($pair.track -cne $track -or $pair.version -cne $Version) { throw 'Packaged preview does not match requested version or channel.' }
    Invoke-VerifiedProcess (Join-Path $payload 'fucha-gpui.exe') @('--fucha-verify-standalone-pair')
    # This uses the preinstalled Windows runner Inno compiler; no installer
    # engine is downloaded at runtime and no signing is claimed.
    $defines = @("/DPreviewVersion=$Version", "/DPayloadDir=$payload", "/DSetupOutput=$dist")
    & $iscc @defines (Join-Path $PSScriptRoot 'fucha-standalone-preview.iss')
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $setup -PathType Leaf)) {
        throw 'Inno Setup could not make the Windows installer'
    }
    Invoke-VerifiedProcess $setup @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/DIR=`"$installed`"")
    $found = @(Get-ChildItem -LiteralPath $installed -Filter 'unins*.exe' -File)
    if ($found.Count -ne 1) { throw 'Expected a single uninstaller' }
    $uninstaller = $found[0].FullName
    if (-not (Test-Path -LiteralPath $userKey) -or (Test-Path -LiteralPath $machineKey)) {
        throw 'Installer did not register only the current user'
    }
    if (-not (Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw 'Missing per-user Start menu shortcut' }
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut)
    if ($link.TargetPath -ine (Join-Path $installed 'fucha-gpui.exe') -or $link.Arguments) {
        throw 'Shortcut does not launch the standalone selecting bootstrap'
    }
    foreach ($entry in Get-ChildItem -LiteralPath $payload -File -Recurse -Force) {
        $relative = [IO.Path]::GetRelativePath($payload, $entry.FullName)
        $target = Join-Path $installed $relative
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $entry.FullName).Hash -ne
            (Get-FileHash -Algorithm SHA256 -LiteralPath $target).Hash) {
            throw "The setup layout differs from the updater ZIP at $relative"
        }
    }
    # The existing in-place updater needs the app's own directory writable.
    $writeProbe = Join-Path $installed '.fucha-setup-write-probe'
    Set-Content -LiteralPath $writeProbe -Value 'setup smoke' -Encoding ascii
    $renamed = "$writeProbe.old"
    Move-Item -LiteralPath $writeProbe -Destination $renamed
    Remove-Item -LiteralPath $renamed
    Invoke-VerifiedProcess (Join-Path $installed 'fucha-gpui.exe') @('--fucha-verify-standalone-pair')
    $installedGui = Join-Path $installed 'fucha-gpui.exe'
    Assert-InstalledWindow $installedGui
    # Seed Fucha's exact opt-in startup value, an unrelated value and a restore marker to prove
    # the real uninstaller cleanup removes only Fucha's own state.
    $ownedRunCommand = "`"$installedGui`" --fucha-startup"
    if (-not (Test-Path -LiteralPath $runKey)) { New-Item -Path $runKey -Force | Out-Null }
    Set-ItemProperty -LiteralPath $runKey -Name $runValue -Value $ownedRunCommand
    Set-ItemProperty -LiteralPath $runKey -Name $foreignRunValue -Value $foreignRunCommand
    New-Item -ItemType Directory -Force -Path (Split-Path $restoreMarker -Parent) | Out-Null
    Set-Content -LiteralPath $restoreMarker -Value 'restore' -Encoding ascii
    $sentinel = Join-Path $profile 'downloads\must-keep.txt'
    'keep test data' | Set-Content -Encoding ascii -LiteralPath $sentinel
    $queuePath = Join-Path $profile 'data\fucha-queue.json'
    $queueHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $queuePath).Hash
    Invoke-VerifiedProcess $uninstaller @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    $uninstaller = $null
    if ((Test-Path -LiteralPath (Join-Path $installed 'fucha-gpui.exe')) -or
        (Test-Path -LiteralPath (Join-Path $installed 'fucha-owned-runtime.exe')) -or
        (Test-Path -LiteralPath $userKey) -or (Test-Path -LiteralPath $shortcut)) {
        throw 'Setup smoke did not remove the app, uninstall registration and shortcut'
    }

    if (-not (Test-Path -LiteralPath $sentinel) -or $queueHash -ne (Get-FileHash -Algorithm SHA256 -LiteralPath $queuePath).Hash -or
        (Test-Path -LiteralPath $legacy) -or (Test-Path -LiteralPath $oldLegacy)) {
        throw 'Setup/uninstall must leave the owned queue, downloads and legacy profile untouched'
    }
    Assert-NoFuchaBrowserFiles 'Uninstall cleanup'
    if ($null -ne (Get-RunValue $runValue) -or (Test-Path -LiteralPath $restoreMarker)) {
        throw 'Uninstall cleanup left Fucha startup or restore state behind'
    }
    if ((Get-RunValue $foreignRunValue) -cne $foreignRunCommand) {
        throw 'Uninstall cleanup modified an unrelated startup value'
    }
    Remove-ItemProperty -LiteralPath $runKey -Name $foreignRunValue -ErrorAction SilentlyContinue

    $setupSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $setup).Hash.ToLowerInvariant()
    Set-Content -LiteralPath $sums -Encoding ascii -Value @("$sha  $zipName", "$setupSha  $setupName")
    Write-Host "Verified setup and matching updater ZIP: $setupName  sha256:$setupSha"
} finally {
    if ($uninstaller -and (Test-Path -LiteralPath $uninstaller)) {
        Invoke-VerifiedProcess $uninstaller @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    }
    if (Test-Path -LiteralPath $runKey) {
        Remove-ItemProperty -LiteralPath $runKey -Name $foreignRunValue -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $scratch) { Remove-Item -LiteralPath $scratch -Recurse -Force }
}
