# Standalone Dock and legacy recovery. Neither embeds the old desktop.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    cargo build --locked --release -p topbar
    if ($LASTEXITCODE) { throw 'Dock build failed' }
    # Never replace the regular multi-component launcher with a recovery-only build.
    cargo build --locked --release -p plugin-launcher --features desktop-recovery --target-dir target/recovery
    if ($LASTEXITCODE) { throw 'Desktop recovery build failed' }
    $out = Join-Path (Get-Location) 'target/dock'
    New-Item -ItemType Directory -Force -Path $out | Out-Null
    Copy-Item -LiteralPath 'target/release/topbar.exe' -Destination $out -Force
    Copy-Item -LiteralPath 'target/recovery/release/plugin-launcher.exe' -Destination "$out/WinRust-RestoreDesktop.exe" -Force
} finally {
    Pop-Location
}
