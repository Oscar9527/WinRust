# The independent Dock needs no overlay or registry changes.
param([ValidateSet('topbar')][string]$Name = 'topbar')
& "$PSScriptRoot\build-dock.ps1"
Write-Output 'Close the previous Dock and run target\dock\topbar.exe.'
