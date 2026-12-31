# Build the standalone Dock plus an optional per-user migration helper.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    & "$PSScriptRoot\build-cpu-sensor.ps1"
    $previous = $env:WINRUST_BUNDLE_CPU
    try {
        $env:WINRUST_BUNDLE_CPU = '1'
        cargo build --locked --release -p topbar
        if ($LASTEXITCODE) { throw 'Dock build failed' }
    } finally {
        $env:WINRUST_BUNDLE_CPU = $previous
    }
    New-Item -ItemType Directory -Path 'target\dist' -Force | Out-Null
    Copy-Item -LiteralPath 'target\release\topbar.exe' -Destination 'target\dist\topbar.exe' -Force
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /codepage:65001 /target:winexe /platform:x64 /optimize+ /out:target\dist\WinRust-Dock-Setup.exe /resource:target\dist\topbar.exe,PureDock /resource:tools\pure-dock\legacy-profile.txt,ProfileBlock tools\pure-dock\SwitchDock.cs tools\pure-dock\SearchRepair.cs
    if ($LASTEXITCODE) { throw 'Migration helper build failed' }
    $files = 'WinRust-Dock-Setup.exe', 'topbar.exe'
    $files | ForEach-Object {
        $file = Join-Path 'target\dist' $_
        if ((Get-Item $file).VersionInfo.ProductVersion -ne '1.0.25') { throw "Unexpected version in $file" }
        (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant() + '  ' + $_
    } | Set-Content 'target\dist\SHA256SUMS.txt' -Encoding ascii
} finally {
    Pop-Location
}
