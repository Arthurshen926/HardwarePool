[CmdletBinding()]
param([Parameter(Mandatory)][string]$Installer)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$installerPath = (Get-Item -LiteralPath $Installer).FullName
$repo = Split-Path -Parent $PSScriptRoot
$target = Join-Path $repo ('target\installer smoke ' + [Guid]::NewGuid().ToString('N'))
if (Test-Path -LiteralPath $target) { throw 'Test destination already exists.' }
# NSIS requires /D as the final argument; its remaining text is the path, including spaces.
$arguments = "/S /NOSHORTCUT /D=$target"
$process = Start-Process -FilePath $installerPath -ArgumentList $arguments -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Fresh installation failed: $($process.ExitCode). Files retained at $target" }
& (Join-Path $PSScriptRoot 'verify_local_debug_bundle.ps1') -PackageRoot $target
$before = (Get-FileHash -LiteralPath (Join-Path $target 'capyio-desktop.exe')).Hash
$process = Start-Process -FilePath $installerPath -ArgumentList $arguments -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -eq 0) { throw 'Installer accepted an existing directory.' }
if ((Get-FileHash -LiteralPath (Join-Path $target 'capyio-desktop.exe')).Hash -ne $before) { throw 'Repeat installation changed the existing executable.' }
& (Join-Path $PSScriptRoot 'verify_local_debug_bundle.ps1') -PackageRoot $target
Write-Output "PASS: fresh install, spaced path, full inventory, repeat refusal (exit $($process.ExitCode))."
Write-Output "Test files retained: $target. No application launched; shortcuts disabled."
