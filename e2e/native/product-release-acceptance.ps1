param(
    [Parameter(Mandatory)][int]$DesktopPid,
    [Parameter(Mandatory)][int]$DebugPort,
    [Parameter(Mandatory)][string]$Fixture,
    [Parameter(Mandatory)][string]$Output,
    [switch]$IsolatedTestAccount,
    [switch]$SessionEvidence
)
$ErrorActionPreference = 'Stop'
if (!$IsolatedTestAccount) { throw 'Run only in a dedicated Windows test account with an isolated Desktop profile.' }
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $outputPath) { throw "Output already exists: $outputPath" }
$plan = (Resolve-Path -LiteralPath $Fixture).Path
$bench = [Threading.Mutex]::new($false, 'Local\Circus2578Bench')
$locked = $false
try {
    while (!$locked) {
        try { $locked = $bench.WaitOne(1000) }
        catch [Threading.AbandonedMutexException] { $locked = $true }
    }
    $desktop = Get-Process -Id $DesktopPid
    $executable = $desktop.Path
    if (!$executable -or (Split-Path -Leaf $executable) -ine 'ora-desktop.exe' -or
        (Split-Path -Leaf (Split-Path -Parent $executable)) -ine 'release') {
        throw 'The target must be the dedicated product executable under target/release.'
    }
    # Keep the image open read-only so the path cannot be replaced between hashing and sampling.
    $image = [IO.File]::OpenRead($executable)
    try {
        $sha256 = (Get-FileHash -InputStream $image -Algorithm SHA256).Hash
        $mode = if ($SessionEvidence) { 'session-evidence' } else { 'frames' }
        node (Join-Path $PSScriptRoot 'product-release-acceptance.mjs') $DesktopPid $DebugPort $plan $outputPath $sha256 $mode
        $result = $LASTEXITCODE
    } finally {
        $image.Dispose()
    }
} finally {
    if ($locked) { $bench.ReleaseMutex() }
    $bench.Dispose()
}
exit $result
