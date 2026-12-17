# SPDX-License-Identifier: GPL-3.0-or-later
# Wrap exactly the already-probed portable payload, then verify installation in a clean user.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Output,
    [Parameter(Mandatory)] [string] $Version
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
    throw "Unsupported setup version: $Version"
}
$dist = (Resolve-Path -LiteralPath $Output).Path
$zipName = "Fucha-GPUI-Preview-$Version-windows-x64.zip"
$setupName = "Fucha-GPUI-Preview-$Version-windows-x64-setup.exe"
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

$uninstallLeaf = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{D47E868A-BADA-457A-86C4-BFAED96DC91F}_is1'
$userKey = "HKCU:\$uninstallLeaf"
$machineKey = "HKLM:\$uninstallLeaf"
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Fucha GPUI Preview.lnk'
if ((Test-Path -LiteralPath $userKey) -or (Test-Path -LiteralPath $machineKey) -or (Test-Path -LiteralPath $shortcut)) {
    throw 'Setup smoke must run in a clean Windows user; refusing to touch the existing preview'
}

function Invoke-VerifiedProcess([string] $Executable, [string[]] $Arguments) {
    $process = Start-Process -FilePath $Executable -ArgumentList $Arguments -PassThru -Wait
    try { if ($process.ExitCode -ne 0) { throw "Setup/uninstall exit code: $($process.ExitCode)" } }
    finally { $process.Dispose() }
}

function Assert-InstalledWindow([string] $Executable) {
    # The ZIP job already smokes the no-argument entry point. Use the installed offline
    # mode here so verification never reaches the updater or a local MDM instance.
    $process = Start-Process -FilePath $Executable -WorkingDirectory (Split-Path $Executable -Parent) -ArgumentList '--offline' -PassThru
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while ($timer.Elapsed.TotalSeconds -lt 45) {
            $process.Refresh()
            if ($process.HasExited) { throw "Installed GPUI exited before drawing ($($process.ExitCode))" }
            if ($process.MainWindowHandle -ne [IntPtr]::Zero -and $process.MainWindowTitle -like '*The Star Raft') {
                return
            }
            Start-Sleep -Milliseconds 200
        }
        throw 'Installed GPUI did not create its expected window'
    } finally {
        if (-not $process.HasExited) {
            if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(3000)) {
                Stop-Process -Id $process.Id -ErrorAction SilentlyContinue
            }
        }
        $process.Dispose()
    }
}

$scratch = Join-Path ([IO.Path]::GetTempPath()) ('fucha-gpui-setup-' + [guid]::NewGuid().ToString('N'))
$payload = Join-Path $scratch 'payload'
$installed = Join-Path $scratch 'installed'
$uninstaller = $null
try {
    New-Item -ItemType Directory -Path $scratch | Out-Null
    Expand-Archive -LiteralPath $zip -DestinationPath $payload
    if (-not (Test-Path -LiteralPath (Join-Path $payload 'fucha-gpui.exe') -PathType Leaf)) {
        throw 'Portable payload layout is not installable'
    }
    # This uses the preinstalled Windows runner Inno compiler; no installer
    # engine is downloaded at runtime and no signing is claimed.
    & $iscc "/DPreviewVersion=$Version" "/DPayloadDir=$payload" "/DSetupOutput=$dist" (Join-Path $PSScriptRoot 'fucha-gpui-preview.iss')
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
    Assert-InstalledWindow (Join-Path $installed 'fucha-gpui.exe')
    Invoke-VerifiedProcess $uninstaller @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    $uninstaller = $null
    if ((Test-Path -LiteralPath (Join-Path $installed 'fucha-gpui.exe')) -or
        (Test-Path -LiteralPath $userKey) -or (Test-Path -LiteralPath $shortcut)) {
        throw 'Setup smoke did not remove the app, uninstall registration and shortcut'
    }

    $setupSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $setup).Hash.ToLowerInvariant()
    Set-Content -LiteralPath $sums -Encoding ascii -Value @("$sha  $zipName", "$setupSha  $setupName")
    Write-Host "Verified setup and matching updater ZIP: $setupName  sha256:$setupSha"
} finally {
    if ($uninstaller -and (Test-Path -LiteralPath $uninstaller)) {
        Invoke-VerifiedProcess $uninstaller @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    }
    if (Test-Path -LiteralPath $scratch) { Remove-Item -LiteralPath $scratch -Recurse -Force }
}
