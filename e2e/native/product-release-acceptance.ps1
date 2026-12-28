param(
    [Parameter(Mandatory)][int]$DesktopPid,
    [Parameter(Mandatory)][int]$DebugPort,
    [Parameter(Mandatory)][string]$Fixture,
    [Parameter(Mandatory)][string]$Output,
    [switch]$IsolatedTestAccount
)
$ErrorActionPreference = 'Stop'
if (!$IsolatedTestAccount) { throw 'Run only in a dedicated Windows test account with an isolated Desktop profile.' }
$desktop = Get-Process -Id $DesktopPid
$executable = $desktop.Path
if (!$executable -or (Split-Path -Leaf $executable) -ine 'ora-desktop.exe' -or
    (Split-Path -Leaf (Split-Path -Parent $executable)) -ine 'release') {
    throw 'The target must be the dedicated product executable under target/release.'
}
$plan = (Resolve-Path -LiteralPath $Fixture).Path
$bench = [Threading.Mutex]::new($false, 'Local\Circus2578Bench')
$locked = $false
try {
    while (!$locked) {
        try { $locked = $bench.WaitOne(1000) }
        catch [Threading.AbandonedMutexException] { $locked = $true }
    }
    node (Join-Path $PSScriptRoot 'product-release-acceptance.mjs') $DesktopPid $DebugPort $plan $Output
    $result = $LASTEXITCODE
} finally {
    if ($locked) { $bench.ReleaseMutex() }
    $bench.Dispose()
}
exit $result
