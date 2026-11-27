[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [string]$ServiceExecutable,
    [Parameter(Mandatory = $true)] [AllowEmptyString()] [string]$ExpectedOriginalImagePath,
    [switch]$InstallIfMissing,
    [Parameter(Mandatory = $true)] [string]$EvidenceRoot,
    [ValidatePattern('^S-1-(?:5-21|12-1)(?:-\d+){4}$')][string]$AudioRouteControlUserSid,
    [ValidatePattern('^S-1-(?:5-21|12-1)(?:-\d+){4}$')][string]$CameraIngressUserSid,
    [ValidatePattern('^S-1-(?:5-21|12-1)(?:-\d+){4}$')][string]$InputControlUserSid,
    [ValidatePattern('^S-1-(?:5-21|12-1)(?:-\d+){4}$')][string]$MonitorControlUserSid
)

$ErrorActionPreference = 'Stop'
$serviceName = 'CapyIOBroker'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Unified service update requires an elevated Administrator process.'
}
if (-not ($AudioRouteControlUserSid -or $CameraIngressUserSid -or $InputControlUserSid -or $MonitorControlUserSid)) { throw 'Select at least one Broker principal.' }
$serviceExe = (Resolve-Path -LiteralPath $ServiceExecutable -ErrorAction Stop).Path
$installRoot = Join-Path $env:ProgramW6432 'CapyIO'
$versionDir = Split-Path -Parent $serviceExe
if ((Split-Path -Parent $versionDir) -ne $installRoot -or (Split-Path -Leaf $serviceExe) -ne 'capyio-windows-service.exe') {
    throw 'The SCM image must belong to a version directory under the protected CapyIO installation.'
}
foreach ($path in @($installRoot,$versionDir,$serviceExe)) {
    if ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Installation path contains a reparse point.' }
}
if ($AudioRouteControlUserSid) {
    foreach ($worker in @('capyio-native-virtual-speaker.exe', 'capyio-native-virtual-microphone.exe', 'windows-installation.json')) {
        if (-not (Test-Path -LiteralPath (Join-Path (Split-Path -Parent $serviceExe) $worker) -PathType Leaf)) {
            throw "Missing installed audio worker $worker"
        }
    }
}
$evidence = [IO.Path]::GetFullPath($EvidenceRoot)
$repositoryTarget = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\target'))
if (-not $evidence.StartsWith($repositoryTarget + [IO.Path]::DirectorySeparatorChar,
        [StringComparison]::OrdinalIgnoreCase)) {
    throw 'EvidenceRoot must remain below repository target/.'
}
New-Item -ItemType Directory -Force -Path $evidence | Out-Null

$original = Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
$freshInstall = $null -eq $original
if ($freshInstall -and (-not $InstallIfMissing -or $ExpectedOriginalImagePath)) {
    throw 'New service installation requires -InstallIfMissing and an explicitly empty previous ImagePath.'
}
if (-not $freshInstall -and $original.PathName -cne $ExpectedOriginalImagePath) {
    throw 'Installed service image path changed after preflight; refusing to update.'
}
$originalWasRunning = -not $freshInstall -and $original.State -eq 'Running'
$backup = [ordered]@{
    capturedAtUtc = [DateTime]::UtcNow.ToString('o')
    existed = -not $freshInstall
    name = $serviceName
    state = $original.State
    startMode = $original.StartMode
    startName = $original.StartName
    imagePath = $original.PathName
}
$backup | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'original-service.json') -Encoding UTF8

$newArguments = @()
if ($InputControlUserSid) {
    $newArguments += @('--input-control-user-sid', $InputControlUserSid)
}
if ($MonitorControlUserSid) {
    $newArguments += @('--monitor-control-user-sid', $MonitorControlUserSid)
}
if ($AudioRouteControlUserSid) {
    $newArguments += @('--audio-route-control-user-sid', $AudioRouteControlUserSid)
}
if ($CameraIngressUserSid) {
    $newArguments += @('--camera-ingress-user-sid', $CameraIngressUserSid)
}
$quote = { param([string]$Value) '"' + $Value.Replace('"', '\"') + '"' }
$newImagePath = (& $quote $serviceExe) + ' ' + (($newArguments | ForEach-Object { & $quote $_ }) -join ' ')

. (Join-Path $PSScriptRoot 'windows_service_control.ps1')

function Wait-ServiceState([string]$State, [int]$Seconds) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        $current = Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
        if ($current.State -eq $State) { return $current }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Service did not reach $State."
}

$updated = $false
$stoppedByUs = $false
try {
    if ($originalWasRunning) {
        Invoke-CapyServiceControl -Arguments @('stop', $serviceName) | Out-Null
        Wait-ServiceState 'Stopped' 30 | Out-Null
        $stoppedByUs = $true
    }
    if ($freshInstall) {
        Invoke-CapyServiceControl -Arguments @('create', $serviceName, 'binPath=', $newImagePath, 'start=', 'demand', 'obj=', 'LocalSystem') | Out-Null
    } else {
        Invoke-CapyServiceControl -Arguments @('config', $serviceName, 'binPath=', $newImagePath) | Out-Null
    }
    $updated = $true
    Invoke-CapyServiceControl -Arguments @('start', $serviceName) | Out-Null
    $active = Wait-ServiceState 'Running' 30
    if ($active.PathName -cne $newImagePath) { throw 'Running Broker image differs from expected configuration.' }
    $result = [ordered]@{
        capturedAtUtc = [DateTime]::UtcNow.ToString('o')
        passed = $true
        state = $active.State
        serviceSha256 = (Get-FileHash -LiteralPath $serviceExe -Algorithm SHA256).Hash
        inputControlUserSid = $InputControlUserSid
        monitorControlUserSid = $MonitorControlUserSid
        audioRouteControlUserSid = $AudioRouteControlUserSid
        cameraIngressUserSid = $CameraIngressUserSid
    }
    $result | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'result.json') -Encoding UTF8
} catch {
    $failure = $_.Exception.Message
    if ($updated -or $stoppedByUs) {
        try {
            $current = Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
            $expected = if ($updated) { $newImagePath } else { $ExpectedOriginalImagePath }
            if (-not $current -or $current.PathName -cne $expected) { throw 'Broker configuration changed before rollback.' }
            & sc.exe stop $serviceName 2>&1 | Out-Null
            Wait-ServiceState 'Stopped' 30 | Out-Null
            if ($freshInstall) {
                Invoke-CapyServiceControl -Arguments @('delete', $serviceName) | Out-Null
            } elseif ($updated) {
                Invoke-CapyServiceControl -Arguments @('config', $serviceName, 'binPath=', $original.PathName) | Out-Null
            }
            if ($originalWasRunning) {
                Invoke-CapyServiceControl -Arguments @('start', $serviceName) | Out-Null
                Wait-ServiceState 'Running' 30 | Out-Null
            }
        } catch {
            $failure += '; rollback failed: ' + $_.Exception.Message
        }
    }
    [ordered]@{
        capturedAtUtc = [DateTime]::UtcNow.ToString('o')
        passed = $false
        failure = $failure
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'result.json') -Encoding UTF8
    throw $failure
}
