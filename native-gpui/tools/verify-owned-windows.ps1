# Nonpublishing gate. Request normal GitHub-hosted windows-2025; do not run on a user PC.
param([Parameter(Mandatory)][string]$Output, [switch]$TransferOnly)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Owned acceptance is authorized only on a disposable GitHub-hosted Windows runner.'
}
$target = 'x86_64-pc-windows-msvc'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$work = Join-Path $env:RUNNER_TEMP ('fucha-owned-proof-' + [guid]::NewGuid().ToString('N'))
$build = Join-Path $work 'target'
$suite = New-Item -ItemType Directory -Path (Join-Path $work 'acceptance')
$pair = New-Item -ItemType Directory -Path (Join-Path $work 'pair')
$proof = New-Item -ItemType Directory -Path $Output -Force
$fixture = Join-Path $env:LOCALAPPDATA 'Fucha\owned-core-fixture-v1'
$owned = Join-Path $env:LOCALAPPDATA 'Fucha\owned-core-dev-v1'
$legacy = Join-Path $env:APPDATA 'misterdownloadmanager'
$older = Join-Path $env:APPDATA 'idmnext'
if ((Test-Path -LiteralPath $fixture) -or (Test-Path -LiteralPath $owned) -or (Test-Path -LiteralPath $legacy) -or (Test-Path -LiteralPath $older)) {
    throw 'Expected clean Windows runner with neither an MDM profile nor a Fucha fixture.'
}
foreach ($name in @('misterdownloadmanager', 'misterdownloadmanager-nmhost', 'fucha-owned-runtime')) {
    if (Get-Process -Name $name -ErrorAction SilentlyContinue) { throw 'Expected no existing download manager process.' }
}
function Run-Cargo {
    & cargo +1.100.1 @args
    if ($LASTEXITCODE -ne 0) { throw "Targeted Cargo command failed ($LASTEXITCODE)." }
}
function Copy-Executable([string]$Name, [string]$Destination) {
    Copy-Item -LiteralPath (Join-Path $build "$target\release\$Name.exe") -Destination $Destination
}
$gui = Join-Path $root 'native-gpui\Cargo.toml'
Push-Location $root
try {
    Run-Cargo fmt --check --manifest-path $gui
    Run-Cargo test --locked --target $target --target-dir $build --manifest-path $gui
    Run-Cargo test --locked --target $target --target-dir $build -p mdm-core --bin fucha-owned-runtime --features owned-fixture profile::tests
    Run-Cargo test --locked --target $target --target-dir $build -p mdm-engine --lib --features loopback-fixture fixture_scope::tests
    Run-Cargo build --locked --release --target $target --target-dir $build -p mdm-core --bin fucha-owned-runtime --features owned-fixture
    Copy-Executable 'fucha-owned-runtime' $suite.FullName
    Run-Cargo build --locked --release --target $target --target-dir $build --manifest-path $gui --features owned-acceptance
    Copy-Executable 'fucha-gpui' $suite.FullName

    $exe = Get-Item -LiteralPath (Join-Path $suite.FullName 'fucha-owned-runtime.exe')
    if ($exe -isnot [IO.FileInfo] -or ($exe.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        ($suite.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $exe.Directory.FullName -ine $suite.FullName) {
        throw 'The firewall rule must refer to exactly the fresh ordinary fixture executable.'
    }
    $runtime = $exe.FullName
    # Defence in depth independent of the compile-time HTTP boundary: block all IPv4 except the
    # one permitted loopback address and all IPv6, only for this acceptance-only executable.
    # No global firewall changes. Do not start the process if effective policy cannot be proven.
    $name = 'FuchaOwnedProof-' + [guid]::NewGuid().ToString('N')
    $scopeScript = Join-Path $PSScriptRoot 'owned-firewall-scope.py'
    & python -B $scopeScript --self-test
    if ($LASTEXITCODE -ne 0) { throw 'Firewall prefix helper self-test failed.' }
    $prefixes = & python -B $scopeScript --prefixes
    if ($LASTEXITCODE -ne 0) { throw 'Cannot construct the required firewall prefixes.' }
    $addresses = @($prefixes | ConvertFrom-Json)
    if ($addresses.Count -ne 34) { throw 'Unexpected firewall prefix set.' }
    $profiles = @(Get-NetFirewallProfile -PolicyStore ActiveStore)
    if ($profiles.Count -ne 3 -or @($profiles | Where-Object { $_.Enabled -ne 'True' -or $_.AllowLocalFirewallRules -eq 'False' }).Count -ne 0) {
        throw 'All effective firewall profiles must be enabled for the independent egress boundary.'
    }
    try {
        New-NetFirewallRule -Name $name -DisplayName $name -Direction Outbound -Enabled True -Action Block -Profile Any -Protocol Any -Program $runtime -RemoteAddress $addresses | Out-Null
        $active = @(Get-NetFirewallRule -Name $name -PolicyStore ActiveStore)
        if ($active.Count -ne 1) { throw 'Expected one exact effective Windows Firewall rule.' }
        $app = @($active[0] | Get-NetFirewallApplicationFilter)
        $filter = @($active[0] | Get-NetFirewallAddressFilter)
        $ports = @($active[0] | Get-NetFirewallPortFilter)
        $interfaces = @($active[0] | Get-NetFirewallInterfaceFilter)
        $local = if ($filter.Count -eq 1) { @($filter[0].LocalAddress) } else { @() }
        if ($app.Count -ne 1 -or $filter.Count -ne 1 -or $ports.Count -ne 1 -or $interfaces.Count -ne 1 -or
            $active[0].Direction -ne 'Outbound' -or $active[0].Action -ne 'Block' -or
            $active[0].Enabled -ne 'True' -or $active[0].Profile -ne 'Any' -or
            $active[0].PrimaryStatus -ne 'OK' -or $app[0].Program -ine $runtime -or
            $ports[0].Protocol -notin @('Any', 256) -or
            $interfaces[0].InterfaceAlias -ne 'Any' -or @($local).Count -ne 1 -or @($local)[0] -ne 'Any') {
            throw 'Effective acceptance-only firewall rule differs from the planned boundary.'
        }
        $addressesJson = ConvertTo-Json -InputObject @($filter[0].RemoteAddress) -Compress
        $addressesJson | & python -B $scopeScript --verify-readback
        if ($LASTEXITCODE -ne 0) { throw 'Effective deny set does not establish the owned loopback boundary.' }
        & python -B ./native-gpui/tools/owned-range-acceptance.py --isolated-runner (Join-Path $suite.FullName 'fucha-gpui.exe')
        if ($LASTEXITCODE -ne 0) { throw 'The isolated Windows HTTP acceptance did not pass.' }
        Copy-Item -LiteralPath (Join-Path $fixture 'acceptance-ok.txt') -Destination $proof.FullName
    } finally {
        Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    }
    if ((Test-Path -LiteralPath $legacy) -or (Test-Path -LiteralPath $older)) {
        throw 'The fixture wrote an unexpected legacy profile.'
    }
    if (Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue) {
        throw 'The fixture left its owned child process behind.'
    }

    if ($TransferOnly) {
        # The sequential installer/update gate next must get a fresh ordinary Fucha profile.
        # The transfer fixture above used only its separate fixture profile.
        return
    }

    # Compile and record a separate ordinary bundle. This is not the guarded test executable,
    # and it is not run against the transfer fixture or released by this workflow.
    Run-Cargo build --locked --release --target $target --target-dir $build -p mdm-core --bin fucha-owned-runtime --features owned-runtime
    Copy-Executable 'fucha-owned-runtime' $pair.FullName
    Run-Cargo build --locked --release --target $target --target-dir $build --manifest-path $gui --features standalone
    Copy-Executable 'fucha-gpui' $pair.FullName
    # User-facing no-argument startup and native window close, from a fresh owned profile and
    # with no downloads. Separate from the fixture-only/pipe-restart test above.
    $guiExe = Join-Path $pair.FullName 'fucha-gpui.exe'
    $coreExe = Join-Path $pair.FullName 'fucha-owned-runtime.exe'
    $instance = Start-Process -FilePath $guiExe -WorkingDirectory $pair.FullName -PassThru
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(25)
        do {
            Start-Sleep -Milliseconds 200
            $instance.Refresh()
            if ($instance.HasExited) { throw 'Standalone app exited before opening a desktop window.' }
            $companions = @(Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $coreExe })
            $started = $instance.MainWindowHandle -ne 0 -and $companions.Count -eq 1 -and
                (Test-Path -LiteralPath (Join-Path $owned 'data\instance.lock'))
        } until ($started -or [DateTime]::UtcNow -gt $deadline)
        if (-not $started) { throw 'The default app did not start the matching owned Core.' }
        if (-not $instance.CloseMainWindow() -or -not $instance.WaitForExit(18000)) { throw 'Native close did not finish.' }
        if ($instance.ExitCode -ne 0 -or (Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue)) {
            throw 'The ordinary companion did not close cleanly with its window.'
        }
        $data = Join-Path $owned 'data'
        $queue = Get-Content -LiteralPath (Join-Path $data 'fucha-queue.json') -Raw | ConvertFrom-Json
        if ($queue.version -ne 1 -or @($queue.rows).Count -ne 0 -or (Test-Path -LiteralPath (Join-Path $data 'ipc.json'))) {
            throw 'The ordinary startup did not leave the expected empty owned state.'
        }
        if ((Test-Path -LiteralPath $legacy) -or (Test-Path -LiteralPath $older)) { throw 'Unexpected legacy state.' }
        'ordinary installed entry form: native window, matching owned process, clean close' |
            Set-Content -Encoding ascii -LiteralPath (Join-Path $proof.FullName 'normal-launch-ok.txt')
    } finally {
        if (-not $instance.HasExited) { Stop-Process -Id $instance.Id -Force }
        Get-Process -Name 'fucha-owned-runtime' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -ieq $coreExe } | Stop-Process -Force
    }
    Get-ChildItem -LiteralPath $pair.FullName -Filter '*.exe' |
        Get-FileHash -Algorithm SHA256 |
        ForEach-Object { '{0}  {1}' -f $_.Hash.ToLowerInvariant(), (Split-Path -Leaf $_.Path) } |
        Set-Content -Encoding ascii -LiteralPath (Join-Path $proof.FullName 'BUILT-SHA256.txt')
} finally {
    Pop-Location
}
