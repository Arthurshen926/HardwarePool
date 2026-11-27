# Encode each SCM argument as one Windows argv element, including an ImagePath
# with its own executable quotes. Windows PowerShell 5.1 strips those quotes
# when an array is splatted directly into a native command.
function ConvertTo-CapyNativeArguments([string[]]$Arguments) {
    $quoted = foreach ($argument in $Arguments) {
        $escaped = $argument -replace '(\\*)"', '$1$1\"'
        '"' + ($escaped -replace '(\\+)$', '$1$1') + '"'
    }
    return ($quoted -join ' ')
}

function Invoke-CapyServiceControl([string[]]$Arguments) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = Join-Path $env:SystemRoot 'System32\sc.exe'
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.Arguments = ConvertTo-CapyNativeArguments $Arguments
    $process = [Diagnostics.Process]::Start($info)
    try {
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "Service operation failed: $($Arguments[0]) ($($process.ExitCode))"
        }
    } finally { $process.Dispose() }
}
