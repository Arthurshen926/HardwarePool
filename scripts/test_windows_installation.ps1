$ErrorActionPreference='Stop'
# Run the real read-only branch from a different working directory.
$installer=Join-Path $PSScriptRoot 'manage_windows_installation.ps1'
$engine=(Get-Process -Id $PID).Path
Push-Location ([IO.Path]::GetTempPath())
try {
    $check=& $engine -NoProfile -ExecutionPolicy Bypass -File $installer -Mode Check
    if($LASTEXITCODE -ne 0 -or ($check | ConvertFrom-Json).packageRoot -ne $PSScriptRoot){
        throw 'Check must resolve the implicit package root to the installation script directory'
    }
} finally { Pop-Location }
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'manage_windows_installation.ps1'),[ref]$tokens,[ref]$errors)
if($errors){throw ($errors|Out-String)}
foreach($name in @('AssertProtectedRoot','HasCapyItems','RestartFrameServerIfRunning','RestoreSnapshot','AssertPayload','AssertActive','NewBrokerImage')){
    $definition=$ast.Find({param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name},$true)
    . ([scriptblock]::Create($definition.Extent.Text))
}
# Use real NTFS descriptors. Inherit-only ACEs preserve their generic bits.
$fixture = [IO.Directory]::CreateDirectory((Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))).FullName
$root = Join-Path $fixture 'root'
$parentAcl = Get-Acl -LiteralPath $fixture
function SetFixtureAcl($path, $sddl) {
    $directory = [IO.DirectoryInfo]::new($path)
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm($sddl, [Security.AccessControl.AccessControlSections]::Access)
    if ($PSVersionTable.PSEdition -eq 'Core') {
        [IO.FileSystemAclExtensions]::SetAccessControl($directory, $acl)
    } else {
        $directory.SetAccessControl($acl)
    }
}
try {
    $base = 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;WD)'
    $reads = '(A;OICI;0x1200a9;;;S-1-15-2-1)(A;OICI;0x1200a9;;;S-1-15-2-2)(A;OICI;GRGX;;;BU)'
    $current = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    SetFixtureAcl $fixture ($base + $reads + "(A;;FA;;;$current)")
    [IO.Directory]::CreateDirectory($root) | Out-Null
    AssertProtectedRoot
    $rules = (Get-Acl -LiteralPath $root).GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])
    foreach ($sid in 'S-1-15-2-1','S-1-15-2-2','S-1-5-32-545') {
        if (!($rules | Where-Object { $_.IsInherited -and $_.IdentityReference.Value -eq $sid })) { throw "Missing inherited fixture ACE for $sid" }
    }
    SetFixtureAcl $root ($base + '(A;OICIIO;GRGX;;;BU)(A;OICIIO;GA;;;CO)')
    $rules = (Get-Acl -LiteralPath $root).GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])
    if (!($rules | Where-Object { [int]$_.FileSystemRights -eq -1610612736 })) { throw 'Missing generic read/execute fixture ACE' }
    AssertProtectedRoot
    foreach ($sid in 'S-1-5-32-545','S-1-15-2-1',$current) {
        foreach ($mask in '0x116','0x301bf','GW','GA','0x40','WD','WO') {
            $inherit = if ($mask -in @('GW','GA')) { 'OICIIO' } else { '' }
            SetFixtureAcl $root ($base + "(A;$inherit;$mask;;;$sid)")
            try { AssertProtectedRoot; throw "Accepted write mask $mask for $sid" }
            catch { if ($_.Exception.Message -ne 'Installation directory grants non-administrator write access.') { throw } }
        }
    }
} finally {
    SetFixtureAcl $fixture $parentAcl.GetSecurityDescriptorSddlForm('Access')
    if ([IO.Directory]::Exists($root)) {
        SetFixtureAcl $root $parentAcl.GetSecurityDescriptorSddlForm('Access')
        [IO.Directory]::Delete($root)
    }
    [IO.Directory]::Delete($fixture)
}
'PASS: inherited capability and Users read/execute, generic read/execute and non-admin write matrix.'
. (Join-Path $PSScriptRoot 'windows_service_control.ps1')
# Use the OS argv parser without running any SCM operation.
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class CapyInstallationArgvTest {
    [DllImport("shell32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr CommandLineToArgvW(string line, out int count);
    [DllImport("kernel32")] static extern IntPtr LocalFree(IntPtr memory);
    public static string[] Parse(string line) {
        int count;
        IntPtr block = CommandLineToArgvW(line, out count);
        if (block == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
        try {
            var values = new string[count];
            for (int i=0; i<count; i++)
                values[i] = Marshal.PtrToStringUni(Marshal.ReadIntPtr(block, i * IntPtr.Size));
            return values;
        } finally { LocalFree(block); }
    }
}
'@
$original=@('config','CapyIOBroker','binPath=','"C:\Program Files\CapyIO\service.exe" "--flag" "C:\folder\\"','','tail\')
$parsed=[CapyInstallationArgvTest]::Parse('sc.exe '+(ConvertTo-CapyNativeArguments $original))
if($parsed.Length -ne $original.Length+1){throw 'SCM argument count changed'}
for($i=0;$i -lt $original.Length;$i++){
    if($parsed[$i+1] -cne $original[$i]){throw "SCM argument $i did not round-trip"}
}
# Only the extracted restore function runs; every system mutation below is a fake.
$script:operations=[Collections.Generic.List[string]]::new()
$cameraKey='fake-camera-key';$serviceName='CapyIOBroker'
function StopBroker {$script:operations.Add('stop')}
function StartBroker {$script:operations.Add('start')}
function Invoke-CapyServiceControl($Arguments){$script:operations.Add(($Arguments -join '|'))}
function Get-Service {return @{Status='Stopped'}}
function Test-Path {return $true}
function New-Item {}
function Set-Item {param($LiteralPath,$Value) $script:operations.Add('camera='+$Value)}
function Set-ItemProperty {}
function Remove-ItemProperty {}
function Remove-Item {$script:operations.Add('remove-camera')}
RestoreSnapshot @{service=@{exists=$true;imagePath='old-image';running=$true};camera=@{exists=$true;path='old-camera';threading='Both'}}
if(($script:operations -join ',') -ne 'stop,config|CapyIOBroker|binPath=|old-image,start,camera=old-camera'){throw 'Existing installation rollback failed'}
$script:operations.Clear()
RestoreSnapshot @{service=@{exists=$false};camera=@{exists=$false}}
if(($script:operations -join ',') -ne 'stop,delete|CapyIOBroker,remove-camera'){throw 'Fresh installation rollback failed'}
$sid='S-1-5-21-1-2-3-1001'
$exe='C:\Program Files\CapyIO\version\capyio-windows-service.exe'
$image=NewBrokerImage $exe $sid
if($image -cne ('"'+$exe+'" --input-control-user-sid '+$sid+' --monitor-control-user-sid '+$sid+' --audio-route-control-user-sid '+$sid+' --camera-ingress-user-sid '+$sid)){throw 'Unexpected SCM image arguments'}
$script:installedImage=$image
function ServiceSnapshot {return @{exists=$true;imagePath=$script:installedImage}}
function CameraSnapshot {return @{exists=$true;path='fixture-camera'}}
$state=@{imagePath=$image;cameraPath='fixture-camera'}
AssertActive $state
$script:installedImage=$image+' --control start'
try {AssertActive $state;throw 'Drifted rollback target accepted'}
catch {if($_.Exception.Message -notlike 'System configuration changed outside this installer*'){throw}}
# Reject package traversal before attempting to read a payload.
try {AssertPayload @{schemaVersion=1;kind='capyio-unified-local-windows';productionRelease=$false;buildId='alpha-20261004';artifacts=@(@{file='../escape';sha256='00'})} '.';throw 'Traversal accepted'}
catch {if($_.Exception.Message -ne 'Invalid payload path.'){throw}}
if(HasCapyItems $null){throw 'Null driverPrior must not trigger update'}
if(HasCapyItems @()){throw 'Empty driverPrior must not trigger update'}
$missingPrior=@{a=1}
if(HasCapyItems $missingPrior.driverPrior){throw 'Missing driverPrior key must not trigger update'}
if(-not (HasCapyItems @(@{role='audio-base'}))){throw 'Non-empty driverPrior must return true'}
'PASS: existing-state restore, fresh-state restore, current SCM image, rollback target drift, invalid package path rejection and PowerShell 5.1 empty/null array guard; no system mutation.'
