[CmdletBinding()]
param(
    [ValidateSet('Check','Install','Rollback','Remove','Launch')][string]$Mode='Check',
    [string]$PackageRoot='',
    [string]$UserSid='',
    [switch]$Elevated
)
$ErrorActionPreference='Stop'
if (-not $PackageRoot) { $PackageRoot = $PSScriptRoot }
$root=Join-Path $env:ProgramW6432 'CapyIO'
$statePath=Join-Path $root 'installation.json'
$cameraKey='Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\{35754be3-54b6-4133-a1c7-1716395c6f1c}\InprocServer32'
$serviceName='CapyIOBroker'
. (Join-Path $PSScriptRoot 'windows_service_control.ps1')
function ServiceSnapshot {
    $s=Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
    if(-not $s){return @{exists=$false}}
    return @{exists=$true;imagePath=$s.PathName;running=($s.State -eq 'Running');account=$s.StartName;startMode=$s.StartMode}
}
function CameraSnapshot {
    if(-not(Test-Path -LiteralPath $cameraKey)){return @{exists=$false}}
    $key=Get-Item -LiteralPath $cameraKey
    return @{exists=$true;path=$key.GetValue('');threading=$key.GetValue('ThreadingModel')}
}
function StopBroker {
    $s=Get-Service $serviceName -ErrorAction SilentlyContinue
    if($s -and $s.Status -ne 'Stopped'){$s.Stop();$s.WaitForStatus('Stopped',[TimeSpan]::FromSeconds(30))}
}
function StartBroker {
    Start-Service $serviceName
    (Get-Service $serviceName).WaitForStatus('Running',[TimeSpan]::FromSeconds(30))
}
function HasCapyItems($Value){
    return ($null -ne $Value -and @($Value | Where-Object { $null -ne $_ }).Count -gt 0)
}
function RestartFrameServerIfRunning {
    $fs=Get-Service -Name 'FrameServer' -ErrorAction SilentlyContinue
    if($fs -and $fs.Status -ne 'Stopped'){
        Stop-Service -Name 'FrameServer' -Force -ErrorAction SilentlyContinue
        $fs.Refresh()
        if($fs.Status -ne 'Stopped'){
            try{$fs.WaitForStatus('Stopped',[TimeSpan]::FromSeconds(10))}catch{}
        }
    }
}
function RestoreSnapshot($before) {
    StopBroker
    if($before.service.exists){
        Invoke-CapyServiceControl @('config',$serviceName,'binPath=',$before.service.imagePath)
        if($before.service.running){StartBroker}
    }elseif(Get-Service $serviceName -ErrorAction SilentlyContinue){Invoke-CapyServiceControl @('delete',$serviceName)}
    if($before.camera.exists){
        New-Item -Path $cameraKey -Force|Out-Null
        Set-Item -LiteralPath $cameraKey -Value $before.camera.path
        if($null -ne $before.camera.threading){Set-ItemProperty -LiteralPath $cameraKey -Name ThreadingModel -Value $before.camera.threading}
        else{Remove-ItemProperty -LiteralPath $cameraKey -Name ThreadingModel -ErrorAction SilentlyContinue}
    }elseif(Test-Path -LiteralPath $cameraKey){Remove-Item -LiteralPath $cameraKey -Recurse}
    RestartFrameServerIfRunning
}
function AssertProtectedRoot {
    if(Test-Path -LiteralPath $root){
        if((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Installation root must not be a link.'}
        $directory = Get-Item -LiteralPath $root
        $access = [Security.AccessControl.AccessControlSections]::Access
        $acl = if ($PSVersionTable.PSEdition -eq 'Core') {
            [IO.FileSystemAclExtensions]::GetAccessControl($directory, $access)
        } else {
            $directory.GetAccessControl($access)
        }
        $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(), 0)
        if ($null -eq $descriptor.DiscretionaryAcl) {
            throw 'Installation directory requires a DACL.'
        }
        # Modify includes ReadAndExecute. Select only rights that can mutate the protected tree.
        $writeMask = [int][Security.AccessControl.FileSystemRights]::Write -bor
            [int][Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles -bor
            [int][Security.AccessControl.FileSystemRights]::Delete -bor
            [int][Security.AccessControl.FileSystemRights]::ChangePermissions -bor
            [int][Security.AccessControl.FileSystemRights]::TakeOwnership -bor 0x50000000
        foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
            $sid = $rule.IdentityReference.Value
            $hasWrite = (([int]$rule.FileSystemRights -band $writeMask) -ne 0)
            if ($rule.AccessControlType -eq 'Allow' -and $sid -notin @('S-1-5-18','S-1-5-32-544','S-1-3-0','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464') -and $hasWrite) {
                throw 'Installation directory grants non-administrator write access.'
            }
        }
    }
}
function ReadState {
    if(Test-Path -LiteralPath $statePath){
        if((Get-Item -LiteralPath $statePath).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Installation journal must not be a link.'}
        return Get-Content -LiteralPath $statePath -Raw|ConvertFrom-Json
    }
    return $null
}
function SaveState($state){
    $state|ConvertTo-Json -Depth 12|Set-Content -LiteralPath "$statePath.new" -Encoding UTF8
    Move-Item -LiteralPath "$statePath.new" -Destination $statePath -Force
}
function DriverChecks {
    $devices=@(Get-CimInstance Win32_PnPEntity)
    foreach($item in @(@('audio','^CapyIO (Virtual Audio|Speaker with Render Bridge)$'),@('touchpad','^CapyIO VHF Precision Touchpad Source$'),@('audio-apo','^CapyIO Render APO$'))){
        $found=@($devices|Where-Object {$_.Name -match $item[1] -and $_.ConfigManagerErrorCode -eq 0})
        [pscustomobject]@{component=$item[0];ready=($found.Count -gt 0);detail='Existing healthy device required; no driver/security-policy changes.'}
    }
}
function AssertPayload($manifest,$package){
    if($manifest.schemaVersion -ne 1 -or $manifest.kind -ne 'capyio-unified-local-windows' -or $manifest.productionRelease){throw 'Unsupported package.'}
    if($manifest.buildId -notmatch '^alpha-[0-9-]+$'){throw 'Invalid build identity.'}
    foreach($entry in $manifest.artifacts){
        if($entry.file -notmatch '^(?:[A-Za-z0-9_.-]+|drivers/driver-bundle\.json|drivers/(?:audio|touchpad)/[A-Za-z0-9_.-]+\.(?:inf|cat|sys|dll))$' -or $entry.file -in @('.','..')){throw 'Invalid payload path.'}
        $file=Get-Item -LiteralPath (Join-Path $package $entry.file)
        if($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or (Get-FileHash -LiteralPath $file.FullName).Hash -ne $entry.sha256){throw "Payload mismatch: $($entry.file)"}
    }
    foreach($name in @('capyio-desktop.exe','capyio-windows-service.exe','capyio-native-virtual-speaker.exe','capyio-native-virtual-microphone.exe','capyio-ptp-adb-lab.exe','capyio-avc-lab-receiver.exe','capyio-camera-session-host.exe','capyio-camera-virtual-lab.exe','capyio_windows_camera_mf.dll','manage_windows_installation.ps1','windows_service_control.ps1','windows_driver_payload.ps1','windows_driver_setup.cs')){
        if($name -notin $manifest.artifacts.file){throw "Missing payload: $name"}
    }
}
function NewBrokerImage([string]$Executable, [string]$PrincipalSid){
    return '"'+$Executable+'" --input-control-user-sid '+$PrincipalSid+' --monitor-control-user-sid '+$PrincipalSid+' --audio-route-control-user-sid '+$PrincipalSid+' --camera-ingress-user-sid '+$PrincipalSid
}
function AssertActive($state){
    if(-not $state){throw 'No managed installation.'}
    $service=ServiceSnapshot;$camera=CameraSnapshot
    if(-not $service.exists -or $service.imagePath -cne $state.imagePath -or -not $camera.exists -or $camera.path -cne $state.cameraPath){throw 'System configuration changed outside this installer; inspect before rollback/removal.'}
}
try {
    AssertProtectedRoot
    $state=ReadState
    if($Mode -eq 'Launch'){
        if(-not $state){throw 'CapyIO is not installed.'}
        if($state.userSid -ne [Security.Principal.WindowsIdentity]::GetCurrent().User.Value){throw 'Use the account that installed CapyIO.'}
        $application=Join-Path $state.activeVersion 'capyio-desktop.exe'
        if(-not $application.StartsWith($root+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'Invalid installed application path.'}
        Start-Process -FilePath $application
        exit 0
    }
    if($Mode -eq 'Check'){
        $drivers=@(DriverChecks)
        @{mode='Check';packageRoot=(Resolve-Path -LiteralPath $PackageRoot).Path;installation=$state;service=ServiceSnapshot;camera=CameraSnapshot;drivers=$drivers;corePrerequisitesReady=(@($drivers|Where-Object {-not $_.ready}).Count -eq 0);driverDeployment='optional-signed-payload; see package manifest';publicationApproved=$false}|ConvertTo-Json -Depth 12
        exit 0
    }
    if(-not $Elevated){
        $UserSid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $script=(Resolve-Path -LiteralPath $PSCommandPath).Path
        $package=(Resolve-Path -LiteralPath $PackageRoot).Path
        if($script -match '"' -or $package -match '"'){throw 'Unsupported path.'}
        $argsLine='-NoProfile -ExecutionPolicy Bypass -File "'+$script+'" -Mode '+$Mode+' -PackageRoot "'+$package+'" -UserSid '+$UserSid+' -Elevated'
        $process=Start-Process "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -Verb RunAs -WindowStyle Hidden -ArgumentList $argsLine -PassThru -Wait
        exit $process.ExitCode
    }
    if(-not [Environment]::Is64BitProcess){throw '64-bit Windows PowerShell required.'}
    $principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if(-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){throw 'Administrator confirmation required.'}
    if($UserSid -notmatch '^S-1-5-21-(\d+-){3}\d+$'){throw 'An explicit original-user SID is required.'}
    if(Get-Process capyio-desktop -ErrorAction SilentlyContinue){throw 'Exit the CapyIO node before changing versions (closing its window is insufficient).'}
    if($state -and $state.userSid -ne $UserSid){throw 'Use the Windows account that owns this installation.'}
    if($state){AssertActive $state}
    if($Mode -ne 'Install'){
        $before=@{service=ServiceSnapshot;camera=CameraSnapshot}
        $history=@($state.history)
        if(-not $history.Count){throw 'No previous state recorded.'}
        $restore=if($Mode -eq 'Remove'){$history[0]}else{$history[-1]}
        try {
            if($Mode -eq 'Rollback' -and (HasCapyItems $restore.driverPrior)){
                . (Join-Path $state.activeVersion 'windows_driver_payload.ps1')
                Restore-CapyAudioDrivers $restore.driverPrior
            }
            RestoreSnapshot $restore
        }catch{RestoreSnapshot $before;throw}
        if($Mode -eq 'Rollback' -and $restore.activeVersion){
            $state.activeVersion=$restore.activeVersion;$state.imagePath=$restore.service.imagePath;$state.cameraPath=$restore.camera.path
            $state.history=@($history|Select-Object -First ($history.Count-1));SaveState $state
        }else{
            # Retain payloads and receipts for recovery; no pairing or user files are deleted.
            Move-Item -LiteralPath $statePath -Destination (Join-Path $root ('removed-'+[DateTime]::UtcNow.ToString('yyyyMMddHHmmss')+'.json'))
        }
        Write-Output "$Mode completed; retained version files and user data."
        exit 0
    }
    $package=(Resolve-Path -LiteralPath $PackageRoot).Path
    $manifest=Get-Content -LiteralPath (Join-Path $package 'windows-installation.json') -Raw|ConvertFrom-Json
    AssertPayload $manifest $package
    $missing=@(DriverChecks|Where-Object {-not $_.ready})
    if($missing.Count -gt 0 -and $missing.Count -lt 3){throw 'Partial driver installation requires explicit repair; new-machine automation does not modify existing components.'}
    $hasDrivers=$manifest.PSObject.Properties['signedDriverPayloadIncluded'] -and $manifest.signedDriverPayloadIncluded
    if($missing.Count -and -not $hasDrivers){throw ('Core driver prerequisites missing/unhealthy: '+($missing.component -join ', ')+'. No changes made. Supply the approved signed driver bundle when building setup.')}
    if($hasDrivers){
        . (Join-Path $package 'windows_driver_payload.ps1')
        $driverBundle=Read-CapyDriverBundle (Join-Path $package 'drivers')
    }
    $oldService=ServiceSnapshot
    if($oldService.exists -and ($oldService.account -ne 'LocalSystem' -or $oldService.imagePath -notmatch '^"[^"\r\n]*\\capyio-windows-service\.exe"')){throw 'Unrecognized existing Broker configuration.'}
    $before=@{service=$oldService;camera=CameraSnapshot;activeVersion=$(if($state){$state.activeVersion}else{$null})}
    $destination=Join-Path $root $manifest.buildId
    if(Test-Path -LiteralPath $destination){
        if((Get-Item -LiteralPath $destination).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Version directory must not be a link.'}
        if($state -and $state.activeVersion -eq $destination){throw 'This version is already active.'}
        # Re-enter an intact payload after a driver-required reboot; never overwrite it.
        AssertPayload $manifest $destination
    }else{
        New-Item -ItemType Directory -Path $destination -Force|Out-Null
        foreach($entry in $manifest.artifacts){
            $target=Join-Path $destination $entry.file
            New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force|Out-Null
            Copy-Item -LiteralPath (Join-Path $package $entry.file) -Destination $target
        }
        Copy-Item -LiteralPath (Join-Path $package 'windows-installation.json') -Destination $destination
    }
    AssertPayload $manifest $destination
    AssertProtectedRoot
    if($missing.Count){
        . (Join-Path $destination 'windows_driver_payload.ps1')
        $driverResult=Install-CapyNewMachineDrivers (Join-Path $destination 'drivers') $destination { @(DriverChecks|Where-Object {-not $_.ready}).Count -eq 0 }
        if($driverResult.rebootRequired){Write-Output 'Drivers require restart. Restart manually, then run this installer again.';exit 3010}
    }
    $exe=Join-Path $destination 'capyio-windows-service.exe'
    # Build the current contract afresh. The journal retains the entire previous ImagePath.
    $image=NewBrokerImage $exe $UserSid
    $camera=Join-Path $destination 'capyio_windows_camera_mf.dll'
    if($hasDrivers -and $driverBundle.signingPolicy -eq 'local-lab-test-signed'){
        . (Join-Path $destination 'windows_driver_payload.ps1')
        $audioUpgrade=@(Get-CapyAudioUpgrade (Join-Path $destination 'drivers') $destination $driverBundle | Where-Object { $null -ne $_ })
        if(HasCapyItems $audioUpgrade){$before.driverPrior=$audioUpgrade}
    }
    $before|ConvertTo-Json -Depth 8|Set-Content -LiteralPath (Join-Path $destination 'before-install.json') -Encoding UTF8
    $driverUpgradeStarted=$false
    $configurationStarted=$false
    try {
        if(HasCapyItems $before.driverPrior){
            $driverUpgradeStarted=$true
            if(Update-CapyAudioDrivers (Join-Path $destination 'drivers') $before.driverPrior){
                throw 'Audio update requires a reboot. The installer will restore the prior driver packages.'
            }
            $healthDeadline=[DateTime]::UtcNow.AddSeconds(15)
            while(@(DriverChecks|Where-Object {-not $_.ready}).Count){
                if([DateTime]::UtcNow -ge $healthDeadline){throw 'Driver health check failed after audio update.'}
                Start-Sleep -Milliseconds 500
            }
        }
        $configurationStarted=$true
        StopBroker
        New-Item -Path $cameraKey -Force|Out-Null
        Set-Item -LiteralPath $cameraKey -Value $camera
        Set-ItemProperty -LiteralPath $cameraKey -Name ThreadingModel -Value 'Both'
        RestartFrameServerIfRunning
        if($oldService.exists){Invoke-CapyServiceControl @('config',$serviceName,'binPath=',$image)}
        else{Invoke-CapyServiceControl @('create',$serviceName,'binPath=',$image,'start=','auto','obj=','LocalSystem')}
        StartBroker
        $active=ServiceSnapshot
        if(-not $active.running -or $active.imagePath -cne $image){throw 'Broker readiness or configured ImagePath differs from the installed version.'}
        $new=@{schemaVersion=1;activeVersion=$destination;imagePath=$image;cameraPath=$camera;userSid=$UserSid;history=@();retainedVersions=@();atUtc=[DateTime]::UtcNow.ToString('o')}
        if($state){$new.history=@($state.history);$new.retainedVersions=@($state.retainedVersions)}
        $new.history+=@($before);$new.retainedVersions+=@($destination)
        SaveState $new
    }catch{
        $failure=$_.Exception.Message
        if($driverUpgradeStarted){
            try{Restore-CapyAudioDrivers $before.driverPrior}catch{$failure+='; driver rollback failed: '+$_.Exception.Message}
        }
        if($configurationStarted){
            try{RestoreSnapshot $before}catch{$failure+='; rollback failed: '+$_.Exception.Message}
        }
        throw $failure
    }
    Write-Output ('Installed: '+$destination)
}catch{
    $message=$_.Exception.Message
    Write-Error $message -ErrorAction Continue
    if($Elevated){
        Add-Type -AssemblyName System.Windows.Forms
        [Windows.Forms.MessageBox]::Show($message,'CapyIO installation incomplete','OK','Error')|Out-Null
    }
    exit 1
}
