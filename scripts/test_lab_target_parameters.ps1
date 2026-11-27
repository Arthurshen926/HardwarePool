$ErrorActionPreference='Stop'
# Execute only the parsed parameter block, never a deployment script body.
$names=@('stage_native_route_service_lab.ps1','update_integrated_capyio_service_lab.ps1')
foreach($name in $names) {
 $tokens=$null;$errors=$null
 $ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $name),[ref]$tokens,[ref]$errors)
 if($errors.Count){throw "Parse error: $name"}
 $binding=[scriptblock]::Create($ast.ParamBlock.Extent.Text + "`n'bound'")
 $values=@{}
 foreach($parameter in $ast.ParamBlock.Parameters) {
  $key=$parameter.Name.VariablePath.UserPath
  if($key -in @('Deploy','InstallIfMissing')){continue}
  $values[$key]=switch -Regex ($key) {
   'Sid$' { 'S-1-5-21-1-2-3-1001'; break }
   default { 'fixture' }
  }
 }
 if((& $binding @values) -ne 'bound'){throw 'Valid target rejected'}
 foreach($sid in @($values.Keys | Where-Object {$_ -like '*Sid'})) {
  $saved=$values[$sid]
  $values[$sid]='not-a-sid'
  $rejected=$false
  try {& $binding @values|Out-Null} catch [Management.Automation.ParameterBindingException] {$rejected=$true}
  if(-not $rejected){throw "Invalid SID accepted by $name"}
  $values[$sid]=$saved
 }
 Write-Output "$name parameter_contract=pass deployment_body_executed=false"
}
