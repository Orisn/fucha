# Explicit user-invoked setup for Fucha's separate Edge native host. Never touches MDM/Edge policies.
[CmdletBinding(DefaultParameterSetName='Enable')]
param(
    [Parameter(Mandatory, ParameterSetName='Enable')] [switch]$Enable,
    [Parameter(Mandatory, ParameterSetName='Enable')] [ValidatePattern('^[a-p]{32}$')] [string]$ExtensionId,
    [Parameter(Mandatory, ParameterSetName='Enable')] [string]$HostExe,
    [Parameter(Mandatory, ParameterSetName='Disable')] [switch]$Disable
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $IsWindows) { throw 'This opt-in registration is for Edge on Windows.' }
$name = 'com.fucha.download_link'
$key = "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$name"
$here = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Fucha'
$root = Join-Path $here 'edge-handoff-v1'
$native = Join-Path $root 'host-manifest.json'
$allow = Join-Path $root 'allowed-origin.json'
$utf8 = [Text.UTF8Encoding]::new($false)
function Safe-Directory([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { $null = New-Item -Path $Path -ItemType Directory }
    $entry = Get-Item -LiteralPath $Path
    if (-not $entry.PSIsContainer -or ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Refused a redirected or non-directory Fucha location.'
    }
}
function Safe-File([string]$Path) {
    $entry = Get-Item -LiteralPath $Path
    if ($entry -isnot [IO.FileInfo] -or ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected a normal, non-redirected file.'
    }
    return $entry
}
function Write-NewJson([string]$Path, [hashtable]$Value) {
    $scratch = Join-Path $root ('new-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::WriteAllText($scratch, ($Value | ConvertTo-Json -Compress), $utf8)
        [IO.File]::Move($scratch, $Path)
    } finally {
        if (Test-Path -LiteralPath $scratch) { Remove-Item -LiteralPath $scratch }
    }
}
if ($Disable) {
    if (-not (Test-Path -LiteralPath $key)) {
        Write-Output 'Fucha Edge host is already unregistered.'
        return
    }
    if ((Get-Item -LiteralPath $key).GetValue('') -ine $native) {
        throw 'Existing name does not point to this Fucha registration. Nothing was changed.'
    }
    if (-not (Test-Path -LiteralPath $here -PathType Container) -or
        -not (Test-Path -LiteralPath $root -PathType Container)) {
        throw 'The Fucha clipboard directory is unavailable. Nothing was changed.'
    }
    Safe-Directory $here
    Safe-Directory $root
    $entry = Safe-File $native
    $doc = Get-Content -LiteralPath $entry.FullName -Raw | ConvertFrom-Json
    if ($doc.name -cne $name) { throw 'Refused a non-Fucha native host manifest.' }
    $removeAllow = Test-Path -LiteralPath $allow
    if ($removeAllow) {
        $check = Safe-File $allow
        $cfg = Get-Content -LiteralPath $check.FullName -Raw | ConvertFrom-Json
        if ($cfg.version -ne 1 -or $cfg.origin -cne @($doc.allowed_origins)[0]) {
            throw 'Native host permission does not match the Fucha registration.'
        }
    }
    Remove-Item -LiteralPath $key
    if ($removeAllow) { Remove-Item -LiteralPath $allow }
    Remove-Item -LiteralPath $native
    Write-Output 'Fucha Edge host disabled. Existing MDM/Edge integration was not changed; pending data was not deleted.'
    return
}
if (Test-Path -LiteralPath $key) {
    throw 'This Fucha registration already exists. Disable the current Fucha host before changing it.'
}
$hostFile = Safe-File $HostExe
if ($hostFile.Name -cne 'fucha-edge-host.exe') { throw 'Select the matching Fucha native host executable.' }
Safe-Directory $here
Safe-Directory $root
if ((Test-Path -LiteralPath $native) -or (Test-Path -LiteralPath $allow)) {
    throw 'Fucha native host receipt already exists; no registration was overwritten.'
}
$origin = "chrome-extension://$ExtensionId/"
$wroteManifest = $false
$wroteAllow = $false
$wroteKey = $false
try {
    Write-NewJson $native @{ name=$name; description='Fucha explicit Edge link handoff'; path=$hostFile.FullName; type='stdio'; allowed_origins=@($origin) }
    $wroteManifest = $true
    Write-NewJson $allow @{ version=1; origin=$origin }
    $wroteAllow = $true
    $null = New-Item -Path $key -Value $native
    $wroteKey = $true
    if ((Get-Item -LiteralPath $key).GetValue('') -cne $native) {
        throw 'Could not read back the per-user Fucha link.'
    }
} catch {
    if ($wroteKey -and (Test-Path -LiteralPath $key) -and ((Get-Item -LiteralPath $key).GetValue('') -ieq $native)) {
        Remove-Item -LiteralPath $key
    }
    if ($wroteAllow) { Remove-Item -LiteralPath $allow }
    if ($wroteManifest) { Remove-Item -LiteralPath $native }
    throw
}
Write-Output 'Fucha Edge host enabled only for the supplied extension. In Edge, explicitly send a link, then confirm it in Fucha.'
