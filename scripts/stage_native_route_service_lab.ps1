[CmdletBinding()]
param(
    [switch]$Deploy,
    [Parameter(Mandatory)][ValidatePattern('^S-1-(?:5-21|12-1)(?:-\d+){4}$')][string]$ControlUserSid,
    [Parameter(Mandatory)][string]$ExpectedOriginalImagePath,
    [Parameter(Mandatory)][string]$BuildDirectory
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$files = @('capyio-windows-service.exe','capyio-native-virtual-speaker.exe','capyio-native-virtual-microphone.exe')
foreach ($name in $files) {
    if (-not (Test-Path -LiteralPath (Join-Path $BuildDirectory $name) -PathType Leaf)) {
        throw "Missing matching service/helper: $name"
    }
}
if (-not $Deploy) {
    Write-Output 'Plan: stage the broker and two native audio workers in Program Files and configure the SID-scoped audio listener.'
    return
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Deployment requires an elevated Administrator process.'
}
$stamp = [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-ffff')
$stage = Join-Path $env:ProgramW6432 "CapyIO\lab-$stamp"
New-Item -ItemType Directory -Path $stage | Out-Null
foreach ($name in $files) { Copy-Item -LiteralPath (Join-Path $BuildDirectory $name) -Destination $stage }
$artifacts = @(foreach ($name in $files) {
    @{file=$name; sha256=(Get-FileHash -LiteralPath (Join-Path $stage $name) -Algorithm SHA256).Hash}
})
@{schemaVersion=1; artifacts=$artifacts} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $stage 'windows-installation.json') -Encoding UTF8
$arguments = @{
    ServiceExecutable = Join-Path $stage 'capyio-windows-service.exe'
    AudioRouteControlUserSid = $ControlUserSid
    ExpectedOriginalImagePath = $ExpectedOriginalImagePath
    EvidenceRoot = Join-Path $repo "target/integrated-service-staging/route-$stamp/deployment-evidence"
}
& (Join-Path $PSScriptRoot 'update_integrated_capyio_service_lab.ps1') @arguments
