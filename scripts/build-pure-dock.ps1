# Build the standalone Dock plus an optional per-user migration helper.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    cargo build --locked --release -p topbar
    if ($LASTEXITCODE) { throw 'Dock build failed' }
    New-Item -ItemType Directory -Path 'target\dock' -Force | Out-Null
    Copy-Item -LiteralPath 'target\release\topbar.exe' -Destination 'target\dock\topbar.exe' -Force
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:winexe /platform:x64 /optimize+ /out:target\dock\WinRust-PureDock-Setup.exe /resource:target\dock\topbar.exe,PureDock /resource:src\install\profile.ps1,ProfileBlock tools\pure-dock\SwitchDock.cs
    if ($LASTEXITCODE) { throw 'Migration helper build failed' }
} finally {
    Pop-Location
}
