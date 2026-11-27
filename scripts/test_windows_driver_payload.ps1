$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'windows_driver_payload.ps1')
$directory=Join-Path (Split-Path -Parent $PSScriptRoot) ('target\driver-contract-tests\'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path (Join-Path $directory 'audio'),(Join-Path $directory 'touchpad') -Force|Out-Null
$packages=@()
foreach($role in @('audio-apo','audio-extension','audio-base','touchpad')){
    $folder=if($role -eq 'touchpad'){'touchpad'}else{'audio'}
    $ids=@{
      'audio-apo'=@('SWC\VEN_CAPY&CID_RENDERAPO','5989fce8-9cd0-467d-8a6a-5419e31529d4')
      'audio-extension'=@('Root\CapyIO_VirtualSpeaker','e2f84ce7-8efa-411c-aa69-97454ca4cb57')
      'audio-base'=@('Root\CapyIO_VirtualSpeaker','4d36e96c-e325-11ce-bfc1-08002be10318')
      'touchpad'=@('Root\CapyIOVhfTouchpad','4d36e97d-e325-11ce-bfc1-08002be10318')
    }
    "[Version]`nCatalogFile=$role.cat`nClassGuid={$($ids[$role][1])}`n[Models]`nDevice=Install,$($ids[$role][0])"|Set-Content (Join-Path $directory "$folder/$role.inf")
    'synthetic-not-a-driver'|Set-Content (Join-Path $directory "$folder/$role.cat")
    $packages+=@(@{role=$role;inf="$folder/$role.inf";catalog="$folder/$role.cat";signerThumbprint=('A'*40)})
}
$files=@(Get-ChildItem $directory -Recurse -File|ForEach-Object {@{path=$_.FullName.Substring($directory.Length+1).Replace('\','/');sha256=(Get-FileHash $_.FullName).Hash}})
$manifest=@{schemaVersion=1;architecture='x64';signingPolicy='microsoft-hardware-dashboard';packages=$packages;files=$files}
$manifest|ConvertTo-Json -Depth 5|Set-Content (Join-Path $directory 'driver-bundle.json')
# Signature checks are explicitly mocked; nothing here is a valid driver input.
$script:signatureStatus='Valid'
$script:thumbprint='A'*40
function Get-AuthenticodeSignature { @{Status=$script:signatureStatus;SignerCertificate=@{Thumbprint=$script:thumbprint}} }
Read-CapyDriverBundle $directory|Out-Null
$script:signatureStatus='NotSigned'
try{Read-CapyDriverBundle $directory|Out-Null;throw 'Unsigned input accepted'}catch{if($_.Exception.Message -notlike 'Catalog signature invalid*'){throw}}
$script:signatureStatus='Valid'
'changed'|Add-Content (Join-Path $directory 'audio/audio-base.inf')
try{Read-CapyDriverBundle $directory|Out-Null;throw 'Tampered input accepted'}catch{if($_.Exception.Message -notlike 'Driver payload hash mismatch:*'){throw}}
# Lab bundles may carry only the audio roles on an existing healthy host.
$script:thumbprint='C439F114B8090E3F27192093455BDE6D0C7ED45A'
$manifest.signingPolicy='local-lab-test-signed'
$manifest.packages=@($manifest.packages|Where-Object role -ne 'touchpad')
foreach($package in $manifest.packages){$package.signerThumbprint=$script:thumbprint}
foreach($name in 'CapyIOAudio.sys','CapyIORenderAPO.dll'){'synthetic'|Set-Content (Join-Path $directory "audio/$name")}
$manifest.files=@(Get-ChildItem (Join-Path $directory 'audio') -File | ForEach-Object {
    @{path="audio/$($_.Name)";sha256=(Get-FileHash -LiteralPath $_.FullName).Hash}
})
$manifest|ConvertTo-Json -Depth 5|Set-Content (Join-Path $directory 'driver-bundle.json')
Read-CapyDriverBundle $directory|Out-Null
$script:thumbprint='A'*40
try{Read-CapyDriverBundle $directory|Out-Null;throw 'Unpinned lab signer accepted'}catch{if($_.Exception.Message -notlike 'Catalog signature invalid*'){throw}}
Add-Type -Path (Join-Path $PSScriptRoot 'windows_driver_setup.cs')
$null = @([CapyDriverSetup]::StartedDrivers())

# Mocked Windows audio service dependency order & no-op rollback checks (no real SCM calls).
$script:svcGraph=@{
    'AudioEndpointBuilder'=@{Status='Running';DependentServices=@('Audiosrv','midisrv')}
    'Audiosrv'=@{Status='Running';DependentServices=@('AarSvc_470793','RtkAudioUniversalService','LightingService')}
    'LightingService'=@{Status='Running';DependentServices=@()}
    'midisrv'=@{Status='Stopped';DependentServices=@()}
    'AarSvc_470793'=@{Status='Stopped';DependentServices=@()}
    'RtkAudioUniversalService'=@{Status='Stopped';DependentServices=@()}
}
$script:svcEvents=[Collections.Generic.List[string]]::new()
$script:failStartServices=@{}
function New-MockService([string]$Name) {
    $entry=$script:svcGraph[$Name]
    if(-not $entry){return $null}
    $deps=@(foreach($d in $entry.DependentServices){New-MockService $d})
    $obj=[pscustomobject]@{Name=$Name;Status=$entry.Status;DependentServices=$deps}
    $obj | Add-Member -MemberType ScriptMethod -Name WaitForStatus -Value {
        param($Desired,$Timeout)
        if($script:svcGraph[$this.Name].Status -ne $Desired){throw "Service $($this.Name) did not reach $Desired"}
    }
    return $obj
}
function Get-Service { [CmdletBinding()] param([string]$Name) New-MockService $Name }
function Stop-Service {
    [CmdletBinding()]
    param([string]$Name, [switch]$Force)
    $script:svcEvents.Add("stop:${Name}:force=$([bool]$Force)")
    $script:svcGraph[$Name].Status='Stopped'
}
function Start-Service {
    [CmdletBinding()]
    param([string]$Name)
    $script:svcEvents.Add("start:${Name}")
    if($script:failStartServices.ContainsKey($Name)){throw $script:failStartServices[$Name]}
    $script:svcGraph[$Name].Status='Running'
}

$resolved=@(Get-CapyRunningAudioServices)
if(($resolved -join ',') -ne 'LightingService,Audiosrv,AudioEndpointBuilder'){throw "Unexpected running audio dependency order: $($resolved -join ',')"}
$actionReturn=Invoke-CapyAudioMaintenance { $script:svcEvents.Add('action'); return $false }
if($actionReturn -ne $false){throw 'Invoke-CapyAudioMaintenance lost action return value'}
$expectedEvents='stop:LightingService:force=True,stop:Audiosrv:force=True,stop:AudioEndpointBuilder:force=True,action,start:AudioEndpointBuilder,start:Audiosrv,start:LightingService'
if(($script:svcEvents -join ',') -ne $expectedEvents){throw "Unexpected maintenance lifecycle: $($script:svcEvents -join ',')"}

$script:svcEvents.Clear()
$script:svcGraph['AarSvc_470793'].Status='Running'
$script:failStartServices['AarSvc_470793']='optional trigger service refused start'
$warned=$false
Invoke-CapyAudioMaintenance { $script:svcEvents.Add('action-2') } -WarningVariable warnings -WarningAction SilentlyContinue | Out-Null
if(-not $warnings -or ($warnings -join '') -notmatch 'AarSvc_470793'){throw 'Expected warning for failed non-core dependent restart'}
$script:failStartServices.Clear()
$script:svcGraph['AarSvc_470793'].Status='Stopped'

$script:svcEvents.Clear()
$script:failStartServices['Audiosrv']='core audio refused start'
try {
    Invoke-CapyAudioMaintenance {} | Out-Null
    throw 'Failed core Audiosrv restart was ignored'
} catch {
    if($_.Exception.Message -notmatch 'core audio refused start'){throw}
}
$script:failStartServices.Clear()
foreach($n in @('LightingService','Audiosrv','AudioEndpointBuilder')){$script:svcGraph[$n].Status='Running'}

# Empty introduced drivers in Restore-CapyAudioDrivers must not stop audio services.
$script:svcEvents.Clear()
function Get-CapyAudioDriverInventory($Package){@()}
$noopBackup=Join-Path $directory 'audio/audio-base.inf'
$noopUpgrade=@(@{role='audio-base';inf='audio/audio-base.inf';candidateSha256='0'*64;priorPublished='oem0.inf';priorInf=$noopBackup;priorFiles=@(@{path=$noopBackup;sha256=(Get-FileHash -LiteralPath $noopBackup).Hash});priorNames=@()})
Restore-CapyAudioDrivers $noopUpgrade
if($script:svcEvents.Count -ne 0){throw "Restore-CapyAudioDrivers should not touch services when nothing was introduced: $($script:svcEvents -join ',')"}

# Mocked PnPUtil 0/259/3010/failure handling and parent-to-child Update-CapyAudioDrivers bind poll.
$script:mockPnpCode=0
function Invoke-CapyPnpExecutable([string[]]$Arguments){
    [pscustomobject]@{exitCode=$script:mockPnpCode;output=@("mock pnputil $($Arguments -join ' ')")}
}
$script:mockPnpCode=0
if((Invoke-CapyPnpUtil @('/add-driver','a.inf')) -ne $false){throw 'pnputil 0 should return false'}
$script:mockPnpCode=259
if((Invoke-CapyPnpUtil @('/add-driver','a.inf')) -ne $false){throw 'pnputil 259 should return false (already up to date)'}
$script:mockPnpCode=3010
if((Invoke-CapyPnpUtil @('/add-driver','a.inf')) -ne $true){throw 'pnputil 3010 should return true (reboot required)'}
$script:mockPnpCode=2
try {
    Invoke-CapyPnpUtil @('/add-driver','a.inf') | Out-Null
    throw 'pnputil 2 should throw'
} catch {
    if($_.Exception.Message -notlike 'PnPUtil failed (2):*'){throw}
}

$script:addOrder=[Collections.Generic.List[string]]::new()
$script:addPaths=[Collections.Generic.List[string]]::new()
function Invoke-CapyPnpUtil([string[]]$Arguments){
    if($Arguments[0] -eq '/add-driver'){
        if($Arguments[1].Contains('/')){throw "PnPUtil /add-driver path must be canonical Windows path: $($Arguments[1])"}
        $script:addPaths.Add($Arguments[1])
        $script:addOrder.Add([IO.Path]::GetFileName($Arguments[1]))
    }
    return $false
}
$script:updateUpgrade=@(
    @{role='audio-apo';inf='audio/audio-apo.inf';candidateSha256=(Get-FileHash -LiteralPath (Join-Path $directory 'audio/audio-apo.inf')).Hash;priorNames=@('oem58.inf')}
    @{role='audio-extension';inf='audio/audio-extension.inf';candidateSha256=(Get-FileHash -LiteralPath (Join-Path $directory 'audio/audio-extension.inf')).Hash;priorNames=@('oem181.inf')}
    @{role='audio-base';inf='audio/audio-base.inf';candidateSha256=(Get-FileHash -LiteralPath (Join-Path $directory 'audio/audio-base.inf')).Hash;priorNames=@('oem179.inf')}
)
function Get-CapyAudioDriverInventory($Package){
    $published=@{'audio-base'='oem97.inf';'audio-extension'='oem98.inf';'audio-apo'='oem99.inf'}[$Package.role]
    @(@{Driver=$published;OriginalFileName=(Join-Path $directory $Package.inf)})
}
function Get-CapyExistingAudioRoots {@('ROOT\MEDIA\0001')}
$script:boundPolls=0
function Get-CapyBoundDriverDevices {
    $script:boundPolls++
    if($script:boundPolls -eq 1){
        return @([pscustomobject]@{DeviceID='ROOT\MEDIA\0001';DeviceName='CapyIO Virtual Audio';InfName='oem97.inf'})
    }
    return @(
        [pscustomobject]@{DeviceID='ROOT\MEDIA\0001';DeviceName='CapyIO Virtual Audio';InfName='oem97.inf'},
        [pscustomobject]@{DeviceID='SWD\DRIVERENUM\{AB84FE65-3D09-4C4B-BA5A-988CBAFF9692}#CAPYIORENDERAPO&1&14041D6&0';DeviceName='CapyIO Render APO';InfName='oem99.inf'}
    )
}
$updateReboot=Update-CapyAudioDrivers $directory $script:updateUpgrade
if($updateReboot -ne $false){throw 'Expected false reboot state from Update-CapyAudioDrivers'}
if(($script:addOrder -join ',') -ne 'audio-base.inf,audio-extension.inf,audio-apo.inf'){
    throw "Unexpected driver install order: $($script:addOrder -join ',')"
}
if($script:boundPolls -lt 2){throw 'Expected Update-CapyAudioDrivers to retry async SWD re-enumeration'}

# Timeout path includes diagnostic live binding details.
function Get-CapyBoundDriverDevices {
    @([pscustomobject]@{DeviceID='ROOT\MEDIA\0001';DeviceName='CapyIO Virtual Audio';InfName='oem179.inf'})
}
try {
    Update-CapyAudioDrivers $directory $script:updateUpgrade 0 | Out-Null
    throw 'Expected unbound audio-base failure'
} catch {
    if($_.Exception.Message -notlike 'Windows did not bind candidate audio-base (expected oem97.inf; active=ROOT\MEDIA\0001=oem179.inf).*'){throw}
}

# Already-active Driver Store packages skip cleanly without error or rollback copies; pre-staged candidates rebind cleanly.
$upgradeRoot=Join-Path $directory 'upgrade-sim'
$bundleDir=Join-Path $upgradeRoot 'bundle'
$storeDir=Join-Path $upgradeRoot 'store'
$activeApoDir=Join-Path $storeDir 'apo_active'
$activeExtDir=Join-Path $storeDir 'ext_active'
$activeBaseDir=Join-Path $storeDir 'base_active'
$oldApoDir=Join-Path $storeDir 'apo_old'
$oldExtDir=Join-Path $storeDir 'ext_old'
$oldBaseDir=Join-Path $storeDir 'base_old'
foreach($dir in @((Join-Path $bundleDir 'audio'),$activeApoDir,$activeExtDir,$activeBaseDir,$oldApoDir,$oldExtDir,$oldBaseDir)){
    New-Item -ItemType Directory -Path $dir -Force|Out-Null
}
$upgradeRoles=@(
    @{role='audio-apo';inf='audio/ComponentizedApoSample.inf';catalog='audio/capyioaudio.cat';file='ComponentizedApoSample.inf';bin='CapyIORenderAPO.dll';activeDir=$activeApoDir;oldDir=$oldApoDir;activeInf='oem77.inf';oldInf='oem58.inf'},
    @{role='audio-extension';inf='audio/ComponentizedAudioSampleExtension.inf';catalog='audio/capyioaudio.cat';file='ComponentizedAudioSampleExtension.inf';bin=$null;activeDir=$activeExtDir;oldDir=$oldExtDir;activeInf='oem81.inf';oldInf='oem80.inf'},
    @{role='audio-base';inf='audio/ComponentizedAudioSample.inf';catalog='audio/capyioaudio.cat';file='ComponentizedAudioSample.inf';bin='CapyIOAudio.sys';activeDir=$activeBaseDir;oldDir=$oldBaseDir;activeInf='oem63.inf';oldInf='oem61.inf'}
)
'cat-v2'|Set-Content -NoNewline (Join-Path $bundleDir 'audio/capyioaudio.cat')
'cat-v2'|Set-Content -NoNewline (Join-Path $activeApoDir 'capyioaudio.cat')
'cat-v2'|Set-Content -NoNewline (Join-Path $activeExtDir 'capyioaudio.cat')
'cat-v2'|Set-Content -NoNewline (Join-Path $activeBaseDir 'capyioaudio.cat')
'cat-v1'|Set-Content -NoNewline (Join-Path $oldApoDir 'capyioaudio.cat')
'cat-v1'|Set-Content -NoNewline (Join-Path $oldExtDir 'capyioaudio.cat')
'cat-v1'|Set-Content -NoNewline (Join-Path $oldBaseDir 'capyioaudio.cat')
foreach($r in $upgradeRoles){
    "[Version]`nDriverVer=11/26/2026,21.87.0.1`nCatalogFile=capyioaudio.cat"|Set-Content -NoNewline (Join-Path $bundleDir $r.inf)
    "[Version]`nDriverVer=11/26/2026,21.87.0.1`nCatalogFile=capyioaudio.cat"|Set-Content -NoNewline (Join-Path $r.activeDir $r.file)
    "[Version]`nDriverVer=11/25/2026,21.86.0.1`nCatalogFile=capyioaudio.cat"|Set-Content -NoNewline (Join-Path $r.oldDir $r.file)
    if($r.bin){
        "$($r.role)-bin-v2"|Set-Content -NoNewline (Join-Path $bundleDir "audio/$($r.bin)")
        "$($r.role)-bin-v2"|Set-Content -NoNewline (Join-Path $r.activeDir $r.bin)
        "$($r.role)-bin-v1"|Set-Content -NoNewline (Join-Path $r.oldDir $r.bin)
    }
}
$upgradeBundleObj=[pscustomobject]@{
    packages=@(foreach($r in $upgradeRoles){[pscustomobject]@{role=$r.role;inf=$r.inf;catalog=$r.catalog}})
}
function Get-CapyDriverStoreRepositoryRoot { $storeDir + '\' }
$script:simBound=@(
    [pscustomobject]@{DeviceID='ROOT\MEDIA\0001';DeviceName='CapyIO Virtual Audio';InfName='oem63.inf'},
    [pscustomobject]@{DeviceID='SWD\DRIVERENUM\{AB84FE65-3D09-4C4B-BA5A-988CBAFF9692}#CAPYIORENDERAPO&1&14041D6&0';DeviceName='CapyIO Render APO';InfName='oem77.inf'}
)
function Get-CapyBoundDriverDevices { $script:simBound }
function Get-CapyAudioDriverInventory($Package) {
    $r=@($upgradeRoles | Where-Object { $_.inf -eq $Package.inf })[0]
    @(
        [pscustomobject]@{Driver=$r.activeInf;OriginalFileName=(Join-Path $r.activeDir $r.file);Date=[datetime]'2026-11-26';Version='21.87.0.1'},
        [pscustomobject]@{Driver=$r.oldInf;OriginalFileName=(Join-Path $r.oldDir $r.file);Date=[datetime]'2026-11-25';Version='21.86.0.1'}
    )
}
$prevComputer=$env:COMPUTERNAME
try {
    $env:COMPUTERNAME='DESKTOP-AT8EVE9'
    $noopVersion=Join-Path $upgradeRoot 'version-noop'
    New-Item -ItemType Directory -Path $noopVersion -Force|Out-Null
    $noopResult=@(Get-CapyAudioUpgrade $bundleDir $noopVersion $upgradeBundleObj)
    if($noopResult.Count -ne 0){throw "Expected zero upgrade actions when active drivers match bundle: got $($noopResult.Count)"}
    if(Test-Path -LiteralPath (Join-Path $noopVersion 'driver-rollback')){throw 'No-op audio check must not create driver-rollback backups'}

    # Case (b): old drivers are bound while matching 21.87.0.1 candidates already live in the Driver Store.
    $script:simBound=@(
        [pscustomobject]@{DeviceID='ROOT\MEDIA\0001';DeviceName='CapyIO Virtual Audio';InfName='oem61.inf'},
        [pscustomobject]@{DeviceID='SWD\DRIVERENUM\{AB84FE65-3D09-4C4B-BA5A-988CBAFF9692}#CAPYIORENDERAPO&1&14041D6&0';DeviceName='CapyIO Render APO';InfName='oem58.inf'}
    )
    $rebindVersion=Join-Path $upgradeRoot 'version-rebind'
    New-Item -ItemType Directory -Path $rebindVersion -Force|Out-Null
    $rebindPlan=@(Get-CapyAudioUpgrade $bundleDir $rebindVersion $upgradeBundleObj)
    if($rebindPlan.Count -ne 3){throw "Expected 3 upgrade records when bound drivers differ from bundle: got $($rebindPlan.Count)"}
    if(-not (Test-Path -LiteralPath (Join-Path $rebindVersion 'driver-rollback/audio-apo/ComponentizedApoSample.inf'))){
        throw 'Expected driver rollback archive when bound drivers require upgrade'
    }
    $script:simBound=@(
        [pscustomobject]@{DeviceID='ROOT\MEDIA\0001';DeviceName='CapyIO Virtual Audio';InfName='oem63.inf'},
        [pscustomobject]@{DeviceID='SWD\DRIVERENUM\{AB84FE65-3D09-4C4B-BA5A-988CBAFF9692}#CAPYIORENDERAPO&1&14041D6&0';DeviceName='CapyIO Render APO';InfName='oem77.inf'}
    )
    $rebindReboot=Update-CapyAudioDrivers $bundleDir $rebindPlan 0
    if($rebindReboot -ne $false){throw 'Expected false reboot state when binding pre-staged Driver Store candidates'}
    $script:svcEvents.Clear()
    $script:addOrder.Clear()
    if((Update-CapyAudioDrivers $bundleDir $null 0) -ne $false){throw 'Expected false for null upgrade plan'}
    if((Update-CapyAudioDrivers $bundleDir @() 0) -ne $false){throw 'Expected false for empty upgrade plan'}
    if($script:svcEvents.Count -ne 0 -or $script:addOrder.Count -ne 0){throw 'Empty or null Update-CapyAudioDrivers plan must not stop services or invoke PnPUtil'}
} finally {
    $env:COMPUTERNAME=$prevComputer
}

'PASS: production and lab manifest/signature rejection/hash mismatch, audio dependency maintenance order, no-op rollback, pre-staged Driver Store rebind, pnputil 259, and kernel SetupAPI/CfgMgr32 bind poll; native interop compilation only, no installation API calls.'
