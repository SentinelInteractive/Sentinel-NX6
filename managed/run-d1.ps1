[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [ValidateRange(1000, 300000)][int]$TimeoutMs = 60000,
    [ValidateRange(1, 100)][int]$FreshRuns = 10
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$managed = Join-Path $root 'managed'
$bin = Join-Path $managed 'bin'

if (-not $SkipBuild) {
    & pwsh.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $managed 'build.ps1')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Push-Location $root
    try {
        & cargo build --release --offline -p sentinel-plugin-dotnet-host
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    finally {
        Pop-Location
    }
}

Copy-Item (Join-Path $root 'target\release\sentinel-plugin-dotnet-host.exe') `
    (Join-Path $bin 'sentinel-plugin-dotnet-host.exe') -Force

$runner = Join-Path $bin 'sentinel-plugin-dotnet-host.exe'

function Invoke-IsolatedCase {
    param(
        [Parameter(Mandatory)][string]$Case,
        [Parameter(Mandatory)][int]$DeadlineMs
    )
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $runner
    $start.WorkingDirectory = $bin
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    [void]$start.ArgumentList.Add('.')
    [void]$start.ArgumentList.Add($Case)
    $process = [Diagnostics.Process]::new()
    $process.StartInfo = $start
    try {
        if (-not $process.Start()) { throw "Process.Start returned false" }
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        $completed = $process.WaitForExit($DeadlineMs)
        $timedOut = -not $completed
        if ($timedOut) {
            try { $process.Kill($true) } catch [InvalidOperationException] { }
            [void]$process.WaitForExit(5000)
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        [pscustomobject]@{
            Case = $Case
            ExitCode = if ($timedOut) { $null } else { $process.ExitCode }
            TimedOut = $timedOut
            Stdout = $stdout
            Stderr = $stderr
        }
    }
    finally {
        $process.Dispose()
    }
}

function Normalize-Trace {
    param([Parameter(Mandatory)][string]$Text)
    $normalized = $Text -replace '(?im)(managed_dir|plugin_path|contract_path|bootstrap_path)=[^\r\n]*', '$1=<path>'
    $normalized = $normalized -replace '(?i)host_api_ptr=0x[0-9a-f]+', 'host_api_ptr=<ptr>'
    $normalized = $normalized -replace '(?i)(\.token=)\d+', '$1<token>'
    $normalized = $normalized -replace '(?i)tries=\d+', 'tries=<count>'
    return $normalized.Trim()
}

function Assert-PassResult {
    param([Parameter(Mandatory)]$Run)
    if ($Run.TimedOut) { throw "case '$($Run.Case)' timed out after $TimeoutMs ms" }
    $result = @($Run.Stdout -split "`r?`n" | Where-Object { $_ -cmatch '^RESULT ' })
    $validResult = $result.Count -eq 1 `
        -and $result[0] -cmatch '^RESULT case=([a-z-]+) verdict=PASS assertions_passed=[1-9][0-9]* assertions_failed=0$' `
        -and $Matches[1] -ceq $Run.Case
    if ($Run.ExitCode -ne 0 -or -not $validResult) {
        throw "case '$($Run.Case)' did not produce a passing RESULT (exit=$($Run.ExitCode), result='$($result -join ' | ')', stderr='$($Run.Stderr.Trim())')"
    }
    return $result[0]
}

# The runner must run from the managed output directory so the .NET
# Framework remoting proxy can resolve ChildLoader from the caller base.
$cases = @(
    'happy',
    'exception',
    'active-unload',
    'stale-token',
    'wrong-contract',
    'wrong-hash',
    'wrong-title',
    'wrong-native-title',
    'short-prefix',
    'bad-entry',
    'malformed-log',
    'cleanup-throw',
    'unwritten-step',
    'failed-load-cleanup',
    # Phase D world cases advertise the synthetic native callbacks. The
    # fixture uses the bootstrap world service for integration scenarios
    # and its own contexts for null-service and facade-local fake probes.
    'world-model-ready',
    'world-spawn-ped-complete',
    'world-spawn-vehicle-complete',
    'world-spawn-timeout',
    'world-spawn-cancel',
    'world-cancel-after-receipt',
    'world-timeout-after-receipt',
    'world-spawn-failure',
    'world-invalid-args',
    'world-no-service',
    'world-delete-entity',
    'world-delete-failed',
    'world-delete-closing',
    'world-foreign-entity',
    'world-fake-lifecycle',
    'world-fake-cancel',
    'world-fake-malformed',
    'world-native-fake',
    'world-native-receipt-owner',
    'world-native-receipt-status',
    'world-native-receipt-started',
    'world-native-receipt-returns',
    'world-native-completion-size',
    'world-native-completion-version',
    'world-native-completion-owner',
    'world-native-completion-request',
    'world-native-completion-status',
    'world-native-completion-regression',
    'world-native-completion-started',
    'world-native-completion-no-entity',
    'world-native-completion-half-entity',
    'world-native-completion-returns'
)

$failed = 0
$happyTraces = New-Object System.Collections.Generic.List[string]
for ($run = 1; $run -le $FreshRuns; $run++) {
    $result = Invoke-IsolatedCase -Case 'happy' -DeadlineMs $TimeoutMs
    try {
        $resultLine = Assert-PassResult $result
        $happyTraces.Add((Normalize-Trace $result.Stdout))
        Write-Host ("PASS happy fresh={0}/{1} {2}" -f $run, $FreshRuns, $resultLine)
    }
    catch {
        Write-Host "FAIL happy fresh=$run/$FreshRuns $($_.Exception.Message)"
        $failed++
    }
}
if ($happyTraces.Count -eq $FreshRuns) {
    $baseline = $happyTraces[0]
    $mismatches = @($happyTraces | Where-Object { $_ -ne $baseline }).Count
    if ($mismatches -ne 0) {
        Write-Host "FAIL happy trace equivalence mismatches=$mismatches"
        $failed++
    }
    else {
        Write-Host "PASS happy trace equivalence runs=$FreshRuns canonicalized=path,host_api_ptr,token,tries"
    }
}
else {
    Write-Host "FAIL happy trace equivalence unavailable completed_runs=$($happyTraces.Count) expected=$FreshRuns"
    $failed++
}

foreach ($case in $cases | Where-Object { $_ -ne 'happy' }) {
    $run = Invoke-IsolatedCase -Case $case -DeadlineMs $TimeoutMs
    try {
        $resultLine = Assert-PassResult $run
        Write-Host ("PASS {0,-20} {1}" -f $case, $resultLine)
    }
    catch {
        Write-Host "FAIL $case $($_.Exception.Message)"
        $failed++
    }
}

# This fixture emits the success logs without submitting any world work.
# Run the same spawn oracle and require its native creator assertion to fail.
$negative = Invoke-IsolatedCase -Case 'world-log-only-ready' -DeadlineMs $TimeoutMs
try {
    $negativeResults = @($negative.Stdout -split "`r?`n" | Where-Object { $_ -cmatch '^RESULT ' })
    $expectedFailure = -not $negative.TimedOut -and $negative.ExitCode -eq 1 `
        -and $negativeResults.Count -eq 1 `
        -and $negativeResults[0] -cmatch '^RESULT case=world-log-only-ready verdict=FAIL assertions_passed=[1-9][0-9]* assertions_failed=[1-9][0-9]*$' `
        -and $negative.Stdout.Contains('assert native.world_log_only_ready.creator_starts: observed=0 expected=1 ok=false') `
        -and $negative.Stdout.Contains('assert world_log_only_ready.log_done_ready: observed=true expected=true ok=true')
    if (-not $expectedFailure) {
        throw "log-only negative fixture did not fail the native spawn oracle (exit=$($negative.ExitCode), result='$($negativeResults -join ' | ')', stderr='$($negative.Stderr.Trim())')"
    }
    Write-Host 'PASS world-log-only-ready rejected_by=native_creator_oracle exit=1'
}
catch {
    Write-Host "FAIL world-log-only-ready $($_.Exception.Message)"
    $failed++
}

$undeclared = Invoke-IsolatedCase -Case 'undeclared-dependency' -DeadlineMs $TimeoutMs
try {
    $resultLine = Assert-PassResult $undeclared
    Write-Host ("PASS {0,-20} {1}" -f 'undeclared-dependency', $resultLine)
}
catch {
    Write-Host "FAIL undeclared-dependency $($_.Exception.Message)"
    $failed++
}

if ($failed -gt 0) {
    Write-Host "D1 FAILED: $failed run/check(s)"
    exit 1
}

Write-Host "D1 PASS: fresh_processes=$FreshRuns cases=$($cases.Count + 2) undeclared=1 negative_oracle=1"
exit 0
