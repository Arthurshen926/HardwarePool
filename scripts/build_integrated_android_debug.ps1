[CmdletBinding()]
param(
    [string]$JavaHome = "",
    [string]$BuildRevision = "integrated-debug",
    [switch]$Online
)

# Build and inspect the unified debug APK.
$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($JavaHome)) {
    $JavaHome = $env:JAVA_HOME
}
if ([string]::IsNullOrWhiteSpace($JavaHome)) {
    $JavaHome = Join-Path $env:ProgramFiles "Android/Android Studio/jbr"
}
if (-not (Test-Path -LiteralPath (Join-Path $JavaHome "bin/java.exe") -PathType Leaf)) {
    throw "A Java runtime is required; supply -JavaHome or JAVA_HOME."
}
$previousJava = $env:JAVA_HOME
$previousRevision = $env:CAPYIO_BUILD_REVISION
try {
    $env:JAVA_HOME = $JavaHome
    $env:CAPYIO_BUILD_REVISION = $BuildRevision
    $arguments = @("-p", (Join-Path $repoRoot "platform/android"),
        ":app:verifyIntegratedDebugApk",
        "--console=plain")
    if (-not $Online) { $arguments += "--offline" }
    & (Join-Path $repoRoot "platform/android/gradlew.bat") @arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Integrated Android debug build or artifact verification failed (exit $LASTEXITCODE)."
    }
    $apk = Get-Item -LiteralPath (Join-Path $repoRoot "platform/android/app/build/outputs/apk/debug/app-debug.apk")
    [pscustomobject]@{
        Path = $apk.FullName
        Bytes = $apk.Length
        Sha256 = (Get-FileHash -LiteralPath $apk.FullName -Algorithm SHA256).Hash
        Distribution = "local-debug-only"
    }
} finally {
    $env:JAVA_HOME = $previousJava
    $env:CAPYIO_BUILD_REVISION = $previousRevision
}
