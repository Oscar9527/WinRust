# Run foreground-sensitive cases in fresh processes. A previous test can
# otherwise leave another application with the foreground after teardown.
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    $listing = & cargo test --locked -p topbar -- --ignored --list
    if ($LASTEXITCODE -ne 0) { throw 'Cannot enumerate desktop tests' }
    $cases = @($listing | ForEach-Object {
        if ($_ -match '^(.+): test$') { $Matches[1] }
    })
    if ($cases.Count -eq 0) { throw 'No desktop tests discovered' }
    $failed = @()
    foreach ($case in $cases) {
        $output = & cargo test --locked -p topbar -- --ignored --exact $case --test-threads=1 --nocapture
        $status = $LASTEXITCODE
        $output | Write-Output
        if ($status -ne 0 -or !($output -match '^test result: ok\. 1 passed;')) {
            $failed += $case
        }
    }
    if ($failed.Count) { throw "Desktop checks failed: $($failed -join ', ')" }
    Write-Output "All $($cases.Count) desktop checks passed."
} finally {
    Pop-Location
}
