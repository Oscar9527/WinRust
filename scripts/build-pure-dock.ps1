# Build the standalone Dock plus an optional per-user migration helper.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $dockVersion = ($metadata.packages | Where-Object name -EQ 'topbar').version
    if ($LASTEXITCODE -or !$dockVersion) { throw 'Could not read the Dock package version' }
    & "$PSScriptRoot\build-cpu-sensor.ps1"
    if ((Get-Item 'target\cpu-sensor\WinRust.CpuSensor.exe').VersionInfo.FileVersion -ne "$dockVersion.0") {
        throw "CPU reader version does not match Dock $dockVersion"
    }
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
    # Use the smallest gzip level on modern PowerShell. Windows PowerShell 5.1 only exposes Optimal.
    $level = if ([Enum]::IsDefined([IO.Compression.CompressionLevel], 'SmallestSize')) { [IO.Compression.CompressionLevel]::SmallestSize } else { [IO.Compression.CompressionLevel]::Optimal }
    $src = [IO.File]::OpenRead((Resolve-Path 'target\dist\topbar.exe'))
    try {
        $dest = [IO.File]::Create((Join-Path $PWD 'target\topbar.exe.gz'))
        try {
            $zip = [IO.Compression.GZipStream]::new($dest, $level)
            try { $src.CopyTo($zip) } finally { $zip.Dispose() }
        } finally { $dest.Dispose() }
    } finally { $src.Dispose() }
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /codepage:65001 /target:winexe /platform:x64 /optimize+ /out:target\dist\WinRust-Dock-Setup.exe /resource:target\topbar.exe.gz,PureDock.gz /resource:tools\pure-dock\legacy-profile.txt,ProfileBlock tools\pure-dock\SwitchDock.cs tools\pure-dock\SearchRepair.cs
    if ($LASTEXITCODE) { throw 'Migration helper build failed' }
    $files = 'WinRust-Dock-Setup.exe', 'topbar.exe'
    $files | ForEach-Object {
        $file = Join-Path 'target\dist' $_
        if ((Get-Item $file).VersionInfo.ProductVersion -ne $dockVersion) { throw "Unexpected version in $file" }
        (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant() + '  ' + $_
    } | Set-Content 'target\dist\SHA256SUMS.txt' -Encoding ascii
} finally {
    Pop-Location
}
