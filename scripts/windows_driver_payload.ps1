# Dot-source only. These definitions do not install or remove anything.
function Read-CapyDriverBundle([string]$Directory) {
    $root=(Resolve-Path -LiteralPath $Directory).Path
    $manifest=Get-Content -LiteralPath (Join-Path $root 'driver-bundle.json') -Raw|ConvertFrom-Json
    $lab=$manifest.signingPolicy -eq 'local-lab-test-signed'
    if($manifest.schemaVersion -ne 1 -or $manifest.architecture -ne 'x64' -or (!$lab -and $manifest.signingPolicy -ne 'microsoft-hardware-dashboard')){throw 'Unsupported driver bundle contract.'}
    $roles=@('audio-apo','audio-extension','audio-base')
    if(!$lab -or 'touchpad' -in $manifest.packages.role){$roles+=@('touchpad')}
    if(@($manifest.packages).Count -ne $roles.Count -or (@($manifest.packages.role|Sort-Object) -join ',') -ne (($roles|Sort-Object) -join ',')){throw 'Unexpected driver bundle roles.'}
    $labAudio='C439F114B8090E3F27192093455BDE6D0C7ED45A'
    $labTouchpad='D6EF151680FAC70FDF34623DEC23041D76372D7E'
    $seen=@{}
    foreach($file in $manifest.files){
        if($file.path -notmatch '^(audio|touchpad)/[A-Za-z0-9_.-]+\.(inf|cat|sys|dll)$' -or $seen.ContainsKey($file.path) -or $file.sha256 -notmatch '^[A-Fa-f0-9]{64}$'){throw 'Invalid driver file entry.'}
        foreach($part in @($root,(Join-Path $root ($file.path.Split('/')[0])),(Join-Path $root $file.path))){
            if((Get-Item -LiteralPath $part).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Driver payload cannot contain links.'}
        }
        if((Get-FileHash -LiteralPath (Join-Path $root $file.path)).Hash -ne $file.sha256){throw "Driver payload hash mismatch: $($file.path)"}
        $seen[$file.path]=$file.sha256
    }
    foreach($package in $manifest.packages){
        $prefix=if($package.role -eq 'touchpad'){'touchpad/'}else{'audio/'}
        if(-not $package.inf.StartsWith($prefix) -or -not $package.inf.EndsWith('.inf') -or -not $package.catalog.StartsWith($prefix) -or -not $package.catalog.EndsWith('.cat') -or -not $seen.ContainsKey($package.inf) -or -not $seen.ContainsKey($package.catalog)){throw 'INF and catalog must be inventoried in their component directory.'}
        if($package.signerThumbprint -notmatch '^[A-Fa-f0-9]{40}$'){throw 'Pin the verified catalog signer thumbprint.'}
        if($lab){
            $expected=if($package.role -eq 'touchpad'){$labTouchpad}else{$labAudio}
            if($package.signerThumbprint -ne $expected){throw "Unexpected local lab signer: $($package.role)"}
        }
        $signature=Get-AuthenticodeSignature -LiteralPath (Join-Path $root $package.catalog)
        if($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $package.signerThumbprint){throw "Catalog signature invalid or differs from approved signer: $($package.role)"}
        # Catalog trust is an early check; Windows still enforces catalog membership and kernel policy.
        $inf=Get-Content -LiteralPath (Join-Path $root $package.inf) -Raw
        $identities=@{
            'audio-base'=@('Root\CapyIO_VirtualSpeaker','4d36e96c-e325-11ce-bfc1-08002be10318')
            'audio-extension'=@('Root\CapyIO_VirtualSpeaker','e2f84ce7-8efa-411c-aa69-97454ca4cb57')
            'audio-apo'=@('SWC\VEN_CAPY&CID_RENDERAPO','5989fce8-9cd0-467d-8a6a-5419e31529d4')
            'touchpad'=@('Root\CapyIOVhfTouchpad','4d36e97d-e325-11ce-bfc1-08002be10318')
        }
        $identity=$identities[$package.role]
        if($inf -notmatch ('(?im)^\s*ClassGuid\s*=\s*\{'+$identity[1]+'\}\s*$') -or $inf -notmatch ('(?im),\s*'+[regex]::Escape($identity[0])+'\s*$')){throw 'INF class or hardware identity differs from the reviewed role.'}
        $catalogName=[IO.Path]::GetFileName($package.catalog)
        if($inf -notmatch ('(?im)^\s*CatalogFile(?:\.NTamd64)?\s*=\s*'+[regex]::Escape($catalogName)+'\s*$')){throw 'INF catalog does not match its manifest.'}
    }
    if($lab){
        $executables=@{'audio/CapyIOAudio.sys'=$labAudio;'audio/CapyIORenderAPO.dll'=$labAudio}
        if('touchpad' -in $roles){$executables['touchpad/CapyIOVhfTouchpad.sys']=$labTouchpad}
        foreach($file in $executables.Keys){
            if(!$seen.ContainsKey($file)){throw "Missing local lab executable: $file"}
            $signature=Get-AuthenticodeSignature -LiteralPath (Join-Path $root $file)
            if($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $executables[$file]){
                throw "Local lab executable signature invalid: $file"
            }
        }
    }
    return $manifest
}
function Initialize-CapyDriverApi {
    if(-not ('CapyDriverSetup' -as [type])){Add-Type -Path (Join-Path $PSScriptRoot 'windows_driver_setup.cs')}
}
function Install-CapyNewMachineDrivers([string]$Directory,[string]$JournalDirectory,[scriptblock]$HealthCheck) {
    $bundle=Read-CapyDriverBundle $Directory
    if($bundle.signingPolicy -eq 'local-lab-test-signed'){throw 'Local lab bundles require existing healthy CapyIO drivers.'}
    $principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if(-not [Environment]::Is64BitProcess -or -not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){throw '64-bit administrator process required.'}
    if([int](Get-CimInstance Win32_OperatingSystem).BuildNumber -lt 22000){throw 'Windows 11 or later required by the VHF package contract.'}
    Initialize-CapyDriverApi
    $roots=@(@{role='audio-base';hardware='Root\CapyIO_VirtualSpeaker'},@{role='touchpad';hardware='Root\CapyIOVhfTouchpad'})
    foreach($root in $roots){if([CapyDriverSetup]::Existing($root.hardware).Length){throw 'Partial/existing driver installation requires explicit repair; automatic root creation is new-machine only.'}}
    $journal=Join-Path $JournalDirectory ('driver-install-'+[DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-ffff')+'.json')
    $result=@{status='installing';rebootRequired=$false;staged=@();created=@();retainedDriverStorePackages=$true;bundleSha256=(Get-FileHash (Join-Path $Directory 'driver-bundle.json')).Hash;host=$env:COMPUTERNAME}
    function SaveDriverJournal {$result|ConvertTo-Json -Depth 8|Set-Content -LiteralPath $journal -Encoding UTF8}
    SaveDriverJournal
    try {
        foreach($role in @('audio-apo','audio-extension','audio-base','touchpad')){
            $package=@($bundle.packages|Where-Object role -eq $role)[0]
            $result.rebootRequired=[CapyDriverSetup]::Stage((Join-Path $Directory $package.inf)) -or $result.rebootRequired
            $result.staged+=@($package.inf);SaveDriverJournal
        }
        foreach($root in $roots){
            $package=@($bundle.packages|Where-Object role -eq $root.role)[0]
            $inf=Join-Path $Directory $package.inf
            $instance=[CapyDriverSetup]::CreateRoot($inf,$root.hardware)
            $result.created+=@(@{instance=$instance;hardware=$root.hardware});SaveDriverJournal
            $result.rebootRequired=[CapyDriverSetup]::Bind($inf,$root.hardware) -or $result.rebootRequired
            SaveDriverJournal
        }
        if(-not $result.rebootRequired){
            $deadline=[DateTime]::UtcNow.AddSeconds(30)
            while(-not (& $HealthCheck)){
                if([DateTime]::UtcNow -ge $deadline){throw 'Installed devices did not reach healthy state.'}
                Start-Sleep -Milliseconds 500
            }
        }
        $result.status=if($result.rebootRequired){'reboot-required'}else{'installed-and-healthy'}
        SaveDriverJournal
        return [pscustomobject]$result
    }catch{
        $result.status='failed';$result.failure=$_.Exception.Message;$result.cleanupErrors=@()
        foreach($device in @($result.created|Sort-Object instance -Descending)){
            try{[CapyDriverSetup]::RemoveCreated($device.instance)}catch{$result.cleanupErrors+=@($_.Exception.Message)}
        }
        SaveDriverJournal
        throw ('Driver installation failed; journal: '+$journal+'; '+$result.failure)
    }
}

# The elevated installer calls these only for a separately approved local lab upgrade.
function Get-CapyAudioDriverInventory($Package) {
    $name=[IO.Path]::GetFileName($Package.inf)
    @(Get-WindowsDriver -Online | Where-Object {
        $_.Driver -match '^oem\d+\.inf$' -and
        [IO.Path]::GetFileName($_.OriginalFileName) -ieq $name -and
        $_.ProviderName -eq 'CapyIO Project'
    })
}

function Get-CapyAudioInfVersion([string]$Path) {
    $inf=Get-Content -LiteralPath $Path -Raw
    if($inf -notmatch '(?im)^\s*DriverVer\s*=\s*(\d{2}/\d{2}/\d{4})\s*,\s*(\d+\.\d+\.\d+\.\d+)\s*$'){
        throw "Missing or invalid audio DriverVer: $Path"
    }
    [pscustomobject]@{date=[datetime]::ParseExact($Matches[1],'MM/dd/yyyy',[Globalization.CultureInfo]::InvariantCulture);version=[version]$Matches[2]}
}

function Get-CapyExistingAudioRoots {
    Initialize-CapyDriverApi
    @([CapyDriverSetup]::Existing('Root\CapyIO_VirtualSpeaker'))
}

function Get-CapyBoundDriverDevices {
    Initialize-CapyDriverApi
    @([CapyDriverSetup]::StartedDrivers())
}

function Test-CapyDriverRoleDevice($Device,[string]$Role,[string]$BaseId) {
    if($Role -eq 'audio-base'){return ($Device.DeviceID -ieq $BaseId)}
    return ($Device.DeviceName -eq 'CapyIO Render APO' -or $Device.DeviceID -like 'SWD\DRIVERENUM\*#CAPYIORENDERAPO*')
}

function Get-CapyDriverStoreRepositoryRoot {
    (Join-Path $env:SystemRoot 'System32\DriverStore\FileRepository')+'\'
}

function Test-CapyDriverStorePackageMatchesCandidate([string]$StoreInfPath,[string]$BundleDir,$Package,[string]$Role) {
    if(-not $StoreInfPath -or -not (Test-Path -LiteralPath $StoreInfPath)){return $false}
    $storeDir=Split-Path -Parent $StoreInfPath
    $bundleInf=Join-Path $BundleDir $Package.inf
    $bundleCat=Join-Path $BundleDir $Package.catalog
    $storeCat=Join-Path $storeDir ([IO.Path]::GetFileName($Package.catalog))
    $checks=@{$StoreInfPath=$bundleInf;$storeCat=$bundleCat}
    $binary=switch($Role){'audio-base'{'CapyIOAudio.sys'}'audio-apo'{'CapyIORenderAPO.dll'}default{$null}}
    if($binary){
        $bundleBinDir=Split-Path -Parent $bundleInf
        $checks[(Join-Path $storeDir $binary)]=Join-Path $bundleBinDir $binary
    }
    foreach($storeFile in $checks.Keys){
        $candidateFile=$checks[$storeFile]
        if(-not (Test-Path -LiteralPath $storeFile) -or -not (Test-Path -LiteralPath $candidateFile)){return $false}
        if((Get-FileHash -LiteralPath $storeFile).Hash -ne (Get-FileHash -LiteralPath $candidateFile).Hash){return $false}
    }
    return $true
}

function Get-CapyAudioUpgrade([string]$Directory,[string]$VersionDirectory,$Bundle) {
    if($env:COMPUTERNAME -ne 'DESKTOP-AT8EVE9'){throw 'The local lab upgrade is scoped to the ADR 0029 host.'}
    $store=Get-CapyDriverStoreRepositoryRoot
    $base=@(Get-CapyExistingAudioRoots)
    if($base.Count -ne 1){throw 'Expected exactly one existing CapyIO audio root.'}
    $devices=@(Get-CapyBoundDriverDevices)
    $evaluations=@()
    foreach($role in 'audio-apo','audio-extension','audio-base'){
        $package=$Bundle.packages | Where-Object role -eq $role
        $signed=Join-Path $Directory $package.inf
        $candidate=Get-CapyAudioInfVersion $signed
        $inventory=@(Get-CapyAudioDriverInventory $package)
        if(!$inventory.Count){throw "Missing prior $role package."}
        $ranked=@($inventory|Sort-Object @{Expression={[datetime]$_.Date};Descending=$true},@{Expression={[version]$_.Version};Descending=$true})
        $prior=$ranked[0]
        if($role -ne 'audio-extension'){
            $bound=@($devices|Where-Object {
                ($_.InfName.Trim() -in $inventory.Driver) -and (Test-CapyDriverRoleDevice $_ $role $base[0])
            })
            if($bound.Count -ne 1){throw "Cannot identify the currently bound $role package."}
            $prior=$inventory | Where-Object Driver -eq $bound[0].InfName.Trim()
        }
        foreach($entry in $inventory){
            if([version]$entry.Version -gt $candidate.version -or [datetime]$entry.Date -gt $candidate.date){
                throw "Windows ranks existing $role $($entry.Version) ($($entry.Driver)) ahead of candidate $($candidate.version)."
            }
        }
        $original=[IO.Path]::GetFullPath($prior.OriginalFileName)
        if(!$original.StartsWith($store,[StringComparison]::OrdinalIgnoreCase)){throw 'Prior INF is outside the Windows Driver Store.'}
        $alreadyActive=Test-CapyDriverStorePackageMatchesCandidate $original $Directory $package $role
        $evaluations+=@([pscustomobject]@{
            role=$role;package=$package;signed=$signed;inventory=$inventory;prior=$prior;original=$original;alreadyActive=$alreadyActive
        })
    }
    if(@($evaluations | Where-Object { -not $_.alreadyActive }).Count -eq 0){
        return @()
    }
    $packages=@()
    foreach($eval in $evaluations){
        $role=$eval.role;$package=$eval.package;$inventory=$eval.inventory;$prior=$eval.prior;$original=$eval.original
        $sha=(Get-FileHash -LiteralPath $eval.signed).Hash
        $archive=Join-Path $VersionDirectory "driver-rollback/$role"
        New-Item -ItemType Directory -Path $archive -Force|Out-Null
        $catalog=Join-Path (Split-Path -Parent $original) ([IO.Path]::GetFileName($package.catalog))
        $paths=@($original,$catalog)
        if($role -eq 'audio-base'){$paths+=@(Join-Path (Split-Path -Parent $original) 'CapyIOAudio.sys')}
        if($role -eq 'audio-apo'){$paths+=@(Join-Path (Split-Path -Parent $original) 'CapyIORenderAPO.dll')}
        $files=@(foreach($path in $paths){
            $dest=Join-Path $archive ([IO.Path]::GetFileName($path))
            Copy-Item -LiteralPath $path -Destination $dest -Force
            @{path=$dest;sha256=(Get-FileHash -LiteralPath $dest).Hash}
        })
        $packages+=@(@{role=$role;inf=$package.inf;candidateSha256=$sha;priorPublished=$prior.Driver
            priorInf=(Join-Path $archive ([IO.Path]::GetFileName($original)));priorFiles=$files
            priorNames=@($inventory.Driver)})
    }
    return $packages
}

function Get-CapyRunningAudioServices {
    $visited=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $ordered=[Collections.Generic.List[string]]::new()
    function Visit([string]$Name) {
        if(-not $visited.Add($Name)){return}
        $svc=Get-Service -Name $Name -ErrorAction SilentlyContinue
        if(-not $svc){return}
        foreach($dep in @($svc.DependentServices)){
            if($dep -and $dep.Name){Visit $dep.Name}
        }
        if($svc.Status -in @('Running','StartPending','ContinuePending')){
            $ordered.Add($svc.Name)
        }
    }
    foreach($core in @('AudioEndpointBuilder','Audiosrv')){Visit $core}
    return @($ordered)
}

function Invoke-CapyAudioMaintenance {
    [CmdletBinding()]
    param([Parameter(Mandatory)][scriptblock]$Action)
    $toStop=@(Get-CapyRunningAudioServices)
    $stopped=[Collections.Generic.List[string]]::new()
    $actionResult=$null
    try {
        foreach($name in $toStop){
            Stop-Service -Name $name -Force -ErrorAction Stop | Out-Null
            (Get-Service -Name $name -ErrorAction Stop).WaitForStatus('Stopped',[TimeSpan]::FromSeconds(20))
            $stopped.Add($name)
        }
        $actionResult=& $Action
    } finally {
        for($i=$stopped.Count-1;$i -ge 0;$i--){
            $name=$stopped[$i]
            if($name -in @('AudioEndpointBuilder','Audiosrv')){
                Start-Service -Name $name -ErrorAction Stop | Out-Null
                (Get-Service -Name $name -ErrorAction Stop).WaitForStatus('Running',[TimeSpan]::FromSeconds(20))
            }else{
                try {
                    Start-Service -Name $name -ErrorAction Stop | Out-Null
                    (Get-Service -Name $name -ErrorAction Stop).WaitForStatus('Running',[TimeSpan]::FromSeconds(10))
                } catch {
                    Write-Warning "Failed to restart dependent audio service ${name}: $($_.Exception.Message)"
                }
            }
        }
    }
    return $actionResult
}

function Invoke-CapyPnpExecutable([string[]]$Arguments) {
    $output=@(& "$env:SystemRoot\System32\pnputil.exe" @Arguments)
    [pscustomobject]@{exitCode=$LASTEXITCODE;output=$output}
}

function Invoke-CapyPnpUtil([string[]]$Arguments) {
    $run=Invoke-CapyPnpExecutable $Arguments
    $result=$run.exitCode
    $output=@($run.output)
    Write-Verbose ($output -join [Environment]::NewLine)
    if($result -notin 0,259,3010){throw "PnPUtil failed ($result): $($output -join ' ')"}
    return ($result -eq 3010)
}

function Update-CapyAudioDrivers([string]$Directory,$Upgrade,[int]$BindTimeoutSeconds=20) {
    $Upgrade=@($Upgrade | Where-Object { $null -ne $_ })
    if(-not $Upgrade.Count){return $false}
    $ordered=@()
    foreach($role in @('audio-base','audio-extension','audio-apo')){
        $ordered+=@($Upgrade | Where-Object role -eq $role)
    }
    $ordered+=@($Upgrade | Where-Object { $_.role -notin @('audio-base','audio-extension','audio-apo') })
    $reboot=Invoke-CapyAudioMaintenance {
        $requiresReboot=$false
        foreach($package in $ordered){
            $infPath=[IO.Path]::GetFullPath((Join-Path $Directory $package.inf))
            $requiresReboot=(Invoke-CapyPnpUtil @('/add-driver',$infPath,'/install')) -or $requiresReboot
        }
        return $requiresReboot
    }
    if(!$reboot){
        $base=@(Get-CapyExistingAudioRoots)
        if($base.Count -ne 1){throw 'Expected exactly one existing CapyIO audio root.'}
        $staged=@(foreach($package in $ordered){
            $matching=@(Get-CapyAudioDriverInventory $package | Where-Object {
                (Get-FileHash -LiteralPath $_.OriginalFileName).Hash -eq $package.candidateSha256
            })
            $fresh=@($matching | Where-Object { $_.Driver -notin $package.priorNames })
            $selected=@(if($fresh.Count -eq 1){$fresh}else{$matching})
            if(-not $selected.Count){throw "Candidate $($package.role) did not stage uniquely."}
            [pscustomobject]@{role=$package.role;drivers=@($selected | ForEach-Object { $_.Driver.Trim() })}
        })
        $required=@($staged | Where-Object { $_.role -ne 'audio-extension' })
        $deadline=[DateTime]::UtcNow.AddSeconds($BindTimeoutSeconds)
        while($required.Count){
            $devices=@(Get-CapyBoundDriverDevices)
            $missing=@($required | Where-Object {
                $entry=$_
                -not @($devices | Where-Object {
                    ($_.InfName.Trim() -in $entry.drivers) -and (Test-CapyDriverRoleDevice $_ $entry.role $base[0])
                }).Count
            })
            if(-not $missing.Count){break}
            if([DateTime]::UtcNow -ge $deadline){
                $capyActive=@($devices | Where-Object { $_.DeviceID -ieq $base[0] -or $_.DeviceName -like '*CapyIO*' -or $_.DeviceID -like '*CAPY*' } | ForEach-Object { "$($_.DeviceID)=$($_.InfName)" })
                throw "Windows did not bind candidate $($missing[0].role) (expected $($missing[0].drivers -join '/'); active=$($capyActive -join ';'))."
            }
            Start-Sleep -Milliseconds 500
        }
    }
    return $reboot
}

function Restore-CapyAudioDrivers($Upgrade) {
    $Upgrade=@($Upgrade | Where-Object { $null -ne $_ })
    if(-not $Upgrade.Count){return}
    foreach($package in $Upgrade){
        foreach($file in $package.priorFiles){
            if((Get-FileHash -LiteralPath $file.path).Hash -ne $file.sha256){throw "Audio rollback backup mismatch: $($file.path)"}
        }
    }
    $introduced=@(foreach($package in $Upgrade){
        $match=@(Get-CapyAudioDriverInventory $package | Where-Object {
            $_.Driver -notin $package.priorNames -and
            (Get-FileHash -LiteralPath $_.OriginalFileName).Hash -eq $package.candidateSha256
        })
        if($match.Count -gt 1){throw "Ambiguous staged audio rollback: $($package.role)"}
        if($match.Count){$match[0]}
    })
    if(!$introduced.Count){return}
    Invoke-CapyAudioMaintenance {
        $reboot=$false
        foreach($driver in $introduced | Sort-Object OriginalFileName -Descending){
            $reboot=(Invoke-CapyPnpUtil @('/delete-driver',$driver.Driver,'/uninstall')) -or $reboot
        }
        foreach($package in $Upgrade){
            $priorInfPath=[IO.Path]::GetFullPath($package.priorInf)
            $reboot=(Invoke-CapyPnpUtil @('/add-driver',$priorInfPath,'/install')) -or $reboot
        }
        if($reboot){Write-Warning 'Audio rollback requires a manual restart.'}
    }
}
