$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    New-Item -ItemType Directory -Path 'target\dist' -Force | Out-Null
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:exe /platform:x64 /optimize+ /codepage:65001 /utf8output /out:target\dist\WinRust-SearchCheck.exe tools\pure-dock\SearchCheck.cs
    if ($LASTEXITCODE) { throw 'Search diagnostic build failed' }
} finally {
    Pop-Location
}
