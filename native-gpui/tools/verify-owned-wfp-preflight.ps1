# Only builds and verifies a tiny, test-only WFP helper. Does not build GPUI or MDM.
param([Parameter(Mandatory)][string]$Output)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'WFP preflight requires a disposable GitHub-hosted Windows runner.'
}
$expected = Join-Path $env:RUNNER_TEMP 'fucha-wfp-preflight'
if ($Output -ine $expected -or (Test-Path -LiteralPath $Output)) {
    throw 'Use a fresh Fucha preflight directory beneath RUNNER_TEMP.'
}
$dir = (New-Item -ItemType Directory -Path $Output).FullName
# Read the literal Windows environment name containing parentheses.
$programs = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
if (-not $programs) { throw 'Could not locate the hosted Visual Studio installer directory.' }
$finder = Join-Path $programs 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path -LiteralPath $finder -PathType Leaf)) { throw 'Official vswhere is missing.' }
$location = @(& $finder -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
if ($LASTEXITCODE -ne 0 -or $location.Count -ne 1) { throw 'Cannot identify the hosted Microsoft toolchain.' }
$dev = Join-Path $location[0] 'Common7\Tools\VsDevCmd.bat'
$src = Join-Path $PSScriptRoot 'owned-wfp-fence.cpp'
$batch = Join-Path $dir 'build.cmd'
$helper = Join-Path $dir 'fucha-wfp-fence.exe'
$record = Join-Path $dir 'preflight.json'
# cmd.exe expands percent signs and with delayed expansion exclamation marks. Reject unusual
# SDK/checkout paths rather than interpolating those metacharacters into a script.
foreach ($path in @($dev, $src, $dir, $helper)) {
    if ($path -match '["%!\r\n]' -or $path -cmatch '[^\x20-\x7e]') { throw 'Unsupported hosted compiler path.' }
}
@(
    '@echo off'
    'setlocal DisableDelayedExpansion'
    ('call "{0}" -no_logo -arch=x64 -host_arch=x64' -f $dev)
    'if errorlevel 1 exit /b 1'
    ('cl.exe /nologo /std:c++17 /EHsc /W4 /O2 /MT /Fe:"{0}" "{1}"' -f $helper, $src)
    'exit /b %errorlevel%'
) | Set-Content -Encoding ascii -LiteralPath $batch
Push-Location $dir
try {
    & $env:COMSPEC /d /c build.cmd
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $helper -PathType Leaf)) {
        throw 'WinSDK WFP test helper did not build.'
    }
    & python -B (Join-Path $PSScriptRoot 'owned_wfp.py') preflight $helper $record
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $record -PathType Leaf)) {
        throw 'Effective WFP policy not proven; no Cargo build or real transfer.'
    }
} finally {
    Pop-Location
}
