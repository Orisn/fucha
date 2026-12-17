# SPDX-License-Identifier: GPL-3.0-or-later
# Whole installer/update gate for a disposable hosted Windows VM. No release or remote asset fetch.
param([Parameter(Mandatory)][string]$Output)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Use only disposable GitHub-hosted Windows runner for installer/update rehearsal.'
}
$a = '0.2.0-preview.1'
$b = '0.2.0-preview.2'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$fixture = Join-Path $env:RUNNER_TEMP 'fucha-standalone-rehearsal'
$outputDirectory = (New-Item -ItemType Directory -Path $Output -Force).FullName
$work = (New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP ('fucha-update-rehearsal-' + [guid]::NewGuid().ToString('N')))).FullName
$buildA = Join-Path $work 'A'
$buildB = Join-Path $work 'B'
$install = Join-Path $work 'installed-A'
$hashLeaf = 'SHA256SUMS.txt'
$profile = Join-Path $env:LOCALAPPDATA 'Fucha\owned-core-dev-v1'
$profilesLegacy = @((Join-Path $env:APPDATA 'misterdownloadmanager'), (Join-Path $env:APPDATA 'idmnext'))
$config = Join-Path $env:APPDATA 'fucha-standalone-dev'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Fucha Standalone Rehearsal.lnk'
$setupKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{9E1F891C-1A0B-4598-85E3-FA01B08A18CE}_is1'
$legacySetupKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{D47E868A-BADA-457A-86C4-BFAED96DC91F}_is1'
$sentinel = Join-Path $profile 'downloads\must-keep.txt'
$state = Join-Path $profile 'data\fucha-queue.json'
$versionDir = Join-Path $install '.fucha-pairs'
$pointer = Join-Path $versionDir 'active.json'
$knownMarkers = @('stage-rejected','stage-ready','core-wait-timeout','activation-rejected','restart-requested','b-rejected-before-window','b-exited-before-receipt')
$record = [Collections.Generic.List[string]]::new()
$setupB = $null
$undo = $null

function Assert-Clean {
    foreach ($candidate in @($fixture, $profile, $shortcut, $setupKey, $legacySetupKey, $config) + $profilesLegacy) {
        if (Test-Path -LiteralPath $candidate) { throw 'Expected an empty rehearsal/install/legacy scope.' }
    }
    if (Get-Process -Name 'fucha-gpui','fucha-owned-runtime','misterdownloadmanager' -ErrorAction SilentlyContinue) {
        throw 'Refusing to reuse an active application.'
    }
}
function Sha([string]$File) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $File).Hash.ToLowerInvariant()
}
function Exact-Asset([string]$Dist, [string]$Name) {
    $path = Join-Path $Dist $Name
    $hash = Sha $path
    $sums = @(Get-Content -LiteralPath (Join-Path $Dist $hashLeaf))
    if (@($sums | Where-Object { $_ -ceq "$hash  $Name" }).Count -ne 1) {
        throw "Asset does not match the exact digest recorded by its approved build: $Name"
    }
    @{ Path = $path; Sha256 = $hash; Size = (Get-Item -LiteralPath $path).Length }
}
function Child([string]$File, [string[]]$Arguments) {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -PassThru
    try {
        if (-not $p.WaitForExit(45000)) {
            Stop-Process -Id $p.Id -Force
            throw 'Installer, uninstaller, or explicit CLI guard timed out.'
        }
        return $p.ExitCode
    } finally { $p.Dispose() }
}
function Same-Process([string]$Program) {
    $name = [IO.Path]::GetFileNameWithoutExtension($Program)
    @(Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $Program })
}
function Own-Processes {
    $installPrefix = $install.TrimEnd('\') + '\'
    @(Get-Process -Name 'fucha-gpui','fucha-owned-runtime' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($installPrefix, [StringComparison]::OrdinalIgnoreCase) })
}
function Wait-For([string]$Description, [scriptblock]$Check, [int]$Seconds = 40) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Check) { return }
        Start-Sleep -Milliseconds 150
    } while ($timer.Elapsed.TotalSeconds -lt $Seconds)
    throw "Timed out: $Description"
}
function Has([string]$Result) {
    $path = Join-Path $fixture "proof-$Result.txt"
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $false }
    (Get-Content -LiteralPath $path -Raw).Trim() -ceq $Result
}
function Plan([string]$Case, [string]$ExpectedDigest) {
    foreach ($marker in $knownMarkers) {
        $path = Join-Path $fixture "proof-$marker.txt"
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
    }
    if ((Sha (Join-Path $fixture 'candidate.zip')) -cne $candidate.Sha256) {
        throw 'Fixed B archive changed after the independently approved build.'
    }
    $data = [ordered]@{ schema=1; source=$source; version=$b; sha256=$ExpectedDigest; size=$candidate.Size; case=$Case }
    $data | ConvertTo-Json -Compress | Set-Content -Encoding ascii -LiteralPath (Join-Path $fixture 'plan.json')
}
function Is-PairReady([string]$Dir) {
    $gui = @(Same-Process (Join-Path $Dir 'fucha-gpui.exe'))
    $core = @(Same-Process (Join-Path $Dir 'fucha-owned-runtime.exe'))
    return ($gui.Count -eq 1 -and $core.Count -eq 1 -and $gui[0].MainWindowHandle -ne [IntPtr]::Zero -and
       @(Own-Processes).Count -eq 2)
}
function Close-Pair([string]$Dir) {
    $gui = @(Same-Process (Join-Path $Dir 'fucha-gpui.exe'))
    if ($gui.Count -ne 1 -or -not $gui[0].CloseMainWindow() -or -not $gui[0].WaitForExit(18000)) {
        throw 'Expected the exact paired GUI to handle native window close.'
    }
    Wait-For 'paired Core teardown' { @(Own-Processes).Count -eq 0 } 12
}
function Open-Shortcut([string]$ExpectedDirectory) {
    Start-Process -FilePath $shortcut | Out-Null
    Wait-For "ordinary shortcut must launch the expected matching pair" { Is-PairReady $ExpectedDirectory }
}
function Current-Selected([bool]$Pending) {
    $selection = Get-Content -LiteralPath $pointer -Raw | ConvertFrom-Json
    if ($selection.schema -ne 1 -or [bool]$selection.pending -ne $Pending -or
        $selection.selected -cnotmatch '^[0-9a-f]{64}$') {
        throw 'Unexpected standalone activation pointer state.'
    }
    $dir = Join-Path $versionDir $selection.selected
    $pair = Get-Content -LiteralPath (Join-Path $dir 'fucha-standalone-pair.json') -Raw | ConvertFrom-Json
    if ($pair.track -cne 'rehearsal' -or $pair.version -cne $b -or $pair.source -cne $source -or
        $pair.gui_sha256 -cne $builtB.gui_sha256 -or $pair.core_sha256 -cne $builtB.core_sha256 -or
        (Sha (Join-Path $dir 'fucha-gpui.exe')) -cne $builtB.gui_sha256 -or
        (Sha (Join-Path $dir 'fucha-owned-runtime.exe')) -cne $builtB.core_sha256 -or
        (Sha (Join-Path $dir 'fucha-standalone-pair.json')) -cne $selection.selected) {
        throw 'Selected pair differs from the fixed hash-approved B payload.'
    }
    return $dir
}

Push-Location $repo
try {
    Assert-Clean
    $source = (git rev-parse HEAD).Trim()
    if ($LASTEXITCODE -ne 0 -or $source -notmatch '^[0-9a-f]{40}$') { throw 'Missing pinned source commit' }
    New-Item -ItemType Directory -Path $fixture | Out-Null
    & "$PSScriptRoot/package-standalone-windows.ps1" -Output $buildA -Version $a -Rehearsal
    & "$PSScriptRoot/package-standalone-windows.ps1" -Output $buildB -Version $b -Rehearsal
    $candidate = Exact-Asset $buildB "Fucha-Standalone-Rehearsal-$b-windows-x64.zip"
    $aZip = Exact-Asset $buildA "Fucha-Standalone-Rehearsal-$a-windows-x64.zip"
    Copy-Item -LiteralPath $candidate.Path -Destination (Join-Path $fixture 'candidate.zip')
    if ((Sha (Join-Path $fixture 'candidate.zip')) -cne $candidate.Sha256) { throw 'Fixed B input digest mismatch.' }
    $expandedB = Join-Path $work 'verified-B'
    Expand-Archive -LiteralPath $candidate.Path -DestinationPath $expandedB
    $builtB = Get-Content -LiteralPath (Join-Path $expandedB 'fucha-standalone-pair.json') -Raw | ConvertFrom-Json
    if ($builtB.track -cne 'rehearsal' -or $builtB.source -cne $source -or $builtB.version -cne $b) {
        throw 'B differs from the exact authorized rehearsal source.'
    }
    $record.Add("A ZIP sha256=$($aZip.Sha256)")
    $record.Add("B ZIP sha256=$($candidate.Sha256)")
    $record.Add("Both rehearsal artifacts built from $source and checked from local runner bytes only.")

    # Verify the default non-rehearsal recipe refuses the rehearsal payload even if retitled
    # and accompanied by a valid digest. This check runs before either installer may write.
    $wrongDist = (New-Item -ItemType Directory -Path (Join-Path $work 'wrong-release')).FullName
    $wrongName = "Fucha-Standalone-Preview-$a-windows-x64.zip"
    Copy-Item -LiteralPath $aZip.Path -Destination (Join-Path $wrongDist $wrongName)
    Set-Content -LiteralPath (Join-Path $wrongDist $hashLeaf) -Encoding ascii -Value "$($aZip.Sha256)  $wrongName"
    $correctlyRejected = $false
    try {
        & "$PSScriptRoot/package-standalone-setup.ps1" -Output $wrongDist -Version $a
    } catch {
        if ($_.Exception.Message -notmatch 'Do not mix production and rehearsal payloads') { throw }
        $correctlyRejected = $true
    }
    if (-not $correctlyRejected) { throw 'Production setup recipe unexpectedly accepted rehearsal bytes.' }
    $record.Add('Production setup recipe refused a renamed, SHA-correct rehearsal payload.')

    & "$PSScriptRoot/package-standalone-setup.ps1" -Output $buildA -Version $a -Rehearsal
    $installer = Exact-Asset $buildA "Fucha-Standalone-Rehearsal-$a-windows-x64-setup.exe"
    if ((Child $installer.Path @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/DIR=`"$install`"")) -ne 0) {
        throw 'Could not reinstall the independently verified A setup for the A/B test.'
    }
    $uninstallers = @(Get-ChildItem -LiteralPath $install -File -Filter 'unins*.exe')
    if ($uninstallers.Count -ne 1 -or -not (Test-Path -LiteralPath $setupKey) -or
        -not (Test-Path -LiteralPath $sentinel) -or -not (Test-Path -LiteralPath $state)) {
        throw 'A did not install cleanly or did not retain the test profile from setup minus uninstall smoke.'
    }
    $undo = $uninstallers[0].FullName
    $oldHash = Sha $state
    $sentinelHash = Sha $sentinel
    $gui = Join-Path $install 'fucha-gpui.exe'
    $record.Add('Verified actual A setup, matching default GPUI/Core, clean exit, uninstall and retained owned test data.')

    Plan 'checksum_mismatch' ('0' * 64)
    Start-Process -FilePath $gui -WorkingDirectory $install -ArgumentList '--fucha-rehearsal-update' | Out-Null
    Wait-For 'checksum rejection in actual installed A process' { Has 'stage-rejected' }
    if ((Test-Path -LiteralPath $pointer) -or (Has 'stage-ready') -or -not (Is-PairReady $install)) {
        throw 'Wrong digest reached activation or changed the old pair.'
    }
    Close-Pair $install
    $record.Add('Checksum mismatch rejected before extraction/activation; original installed pair stayed available.')

    Plan 'probe_reject' $candidate.Sha256
    Start-Process -FilePath $gui -WorkingDirectory $install -ArgumentList '--fucha-rehearsal-update' | Out-Null
    Wait-For 'candidate rejection in actual native updater' { (Has 'stage-ready') -and (Has 'b-rejected-before-window') -and (Has 'activation-rejected') }
    if ((Test-Path -LiteralPath $pointer) -or (Has 'restart-requested')) { throw 'A refusing B probe committed a selection.' }
    Wait-For 'A Core restored after candidate failure' { Is-PairReady $install }
    Close-Pair $install
    $record.Add('B actual Core read-only probe completed, B GUI declined before its window, A relocked its Core; no stale candidate.')

    Plan 'exit_before_receipt' $candidate.Sha256
    Start-Process -FilePath $gui -WorkingDirectory $install -ArgumentList '--fucha-rehearsal-update' | Out-Null
    Wait-For 'deliberate B shutdown after the deferred launch but before live Core' {
        (Has 'restart-requested') -and (Has 'b-exited-before-receipt') -and @(Own-Processes).Count -eq 0
    } 55
    $null = Current-Selected $true
    Open-Shortcut $install
    Close-Pair $install
    $null = Current-Selected $true
    $record.Add('B failed before ordinary receipt; normal Start shortcut chose old A without idle B or lost data.')

    Plan 'success' $candidate.Sha256
    Start-Process -FilePath $gui -WorkingDirectory $install -ArgumentList '--fucha-rehearsal-update' | Out-Null
    Wait-For 'B automatic native restart with authoritative ordinary Core receipt' {
        if (-not (Has 'restart-requested') -or -not (Test-Path -LiteralPath $pointer -PathType Leaf)) { return $false }
        $current = Get-Content -LiteralPath $pointer -Raw | ConvertFrom-Json
        if ([bool]$current.pending) { return $false }
        $actual = Current-Selected $false
        Is-PairReady $actual
    } 55
    $selectedB = Current-Selected $false
    Close-Pair $selectedB
    Open-Shortcut $selectedB
    Start-Process -FilePath $shortcut | Out-Null
    Start-Sleep -Milliseconds 600
    if (-not (Is-PairReady $selectedB) -or @(Own-Processes).Count -ne 2) { throw 'Competing shortcut duplicated or switched the active pair.' }
    Close-Pair $selectedB
    $record.Add('Normal A→B updated through live Core snapshot; after restart the same shortcut selected exact B GUI + Core and one instance.')

    if ((Child $undo @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')) -ne 0) { throw 'Rehearsal uninstall failed.' }
    $undo = $null
    if ((Test-Path -LiteralPath $setupKey) -or (Test-Path -LiteralPath $shortcut) -or
        (Test-Path -LiteralPath $gui) -or (Test-Path -LiteralPath (Join-Path $install 'fucha-owned-runtime.exe')) -or
        (Sha $state) -cne $oldHash -or (Sha $sentinel) -cne $sentinelHash) {
        throw 'Uninstall changed owned data or left current user registration/root executables.'
    }
    foreach ($legacy in @($legacySetupKey) + $profilesLegacy) {
        if (Test-Path -LiteralPath $legacy) { throw 'Rehearsal must not create legacy state or registry entries.' }
    }
    $record.Add('Per-user uninstall removed its registration and executable root; queue and stored file preserved. No legacy state.')
    $record | Set-Content -Encoding utf8 -LiteralPath (Join-Path $outputDirectory 'standalone-two-pair-proof.txt')
} finally {
    foreach ($process in @(Own-Processes)) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    if ($undo -and (Test-Path -LiteralPath $undo)) {
        $null = Child $undo @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    }
    if ($record.Count -gt 0) {
        $record | Set-Content -Encoding utf8 -LiteralPath (Join-Path $outputDirectory 'standalone-rehearsal-milestones.txt')
    }
    Pop-Location
}
