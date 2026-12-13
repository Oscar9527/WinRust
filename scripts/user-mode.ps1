# Migration for the legacy per-user development overlay.
param([switch]$Undo)
$ErrorActionPreference = 'Stop'
if (!$Undo) {
    & "$PSScriptRoot\build-dock.ps1"
    Write-Output 'Run target\dock\topbar.exe. No shell or startup changes are required.'
    return
}
$bin = Join-Path $env:LOCALAPPDATA 'plugin-launcher\bin'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$overlay = Get-ItemPropertyValue -LiteralPath $run -Name rs-overlay -ErrorAction SilentlyContinue
if ($overlay -ne ('"' + $bin + '\rs-shell.exe" --overlay')) {
    Write-Output 'No legacy user-mode overlay found.'
    return
}
foreach ($type in 'Directory','Folder','Drive') {
    $key = "HKCU:\Software\Classes\$type\shell\open\command"
    $command = Get-Item -LiteralPath $key -ErrorAction SilentlyContinue
    if ($command -and $command.GetValue('') -eq ('"' + $bin + '\rust-explorer.exe" "%1"')) {
        $owned = Get-Item -LiteralPath $key
        if ($owned.GetValue('DelegateExecute') -eq '') {
            Remove-ItemProperty -LiteralPath $key -Name DelegateExecute
        }
        Remove-ItemProperty -LiteralPath $key -Name '(default)'
    }
}
Remove-ItemProperty -LiteralPath $run -Name rs-overlay
Write-Output 'Sign out and back in to finish restoring the Windows desktop.'
