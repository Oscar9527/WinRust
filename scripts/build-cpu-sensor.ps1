# Produce a single .NET Framework helper. Only the build machine needs
# the SDK or NuGet. The Dock itself makes no runtime downloads.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    $project = 'tools\cpu-sensor\WinRust.CpuEngine.csproj'
    $work = 'target\cpu-sensor'
    $lib = "$work\lib"
    dotnet restore $project --locked-mode --artifacts-path $work --source https://api.nuget.org/v3/index.json
    if ($LASTEXITCODE) { throw 'CPU sensor dependency restore failed' }
    dotnet build $project --no-restore --artifacts-path $work -c Release -o $lib
    if ($LASTEXITCODE) { throw 'CPU sensor build failed' }

    # Verify the unmodified driver inside the pinned package. No driver
    # or service starts during build or test.
    $dll = [IO.File]::ReadAllBytes((Resolve-Path "$lib\BlackSharp.Driver.dll"))
    if ([Convert]::ToBase64String([Security.Cryptography.SHA256]::Create().ComputeHash($dll)) -cne
        'FEJsmWRn95oaaHIo8cALavpBMIH5iKeCPNLLirY6s2c=') { throw 'Unexpected BlackSharp.Driver assembly' }
    $driver = [Reflection.Assembly]::Load($dll)
    $packed = $driver.GetManifestResourceStream('HAWK.sys.gz')
    $check = Join-Path (Resolve-Path $work) 'signature-check.sys'
    $gzip = [IO.Compression.GZipStream]::new($packed, [IO.Compression.CompressionMode]::Decompress)
    $stream = [IO.File]::Create($check)
    try { $gzip.CopyTo($stream) } finally { $stream.Dispose(); $gzip.Dispose() }
    $signature = Get-AuthenticodeSignature -LiteralPath $check
    if ((Get-FileHash $check).Hash -ne '52BBB0DA719CA46D84D51B0C387B5FE71F3547F1C2482C408BD8F083142A77D0' -or
        $signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.Subject -notlike 'CN=Microsoft Windows Hardware Compatibility Publisher,*') {
        throw 'Unexpected or untrusted HAWK driver'
    }

    # Use the smallest gzip level on modern PowerShell. Windows PowerShell 5.1 only exposes Optimal.
    $level = if ([Enum]::IsDefined([IO.Compression.CompressionLevel], 'SmallestSize')) { [IO.Compression.CompressionLevel]::SmallestSize } else { [IO.Compression.CompressionLevel]::Optimal }
    $resources = @()
    # Do not bundle unrelated files left in the build directory.
    $assets = Get-Content "$work\obj\WinRust.CpuEngine\project.assets.json" -Raw | ConvertFrom-Json
    $names = @('WinRust.CpuEngine.dll')
    foreach ($item in $assets.targets.'net472/win-x64'.PSObject.Properties) {
        foreach ($asset in $item.Value.runtime.PSObject.Properties.Name) {
            if ($asset -like '*.dll') { $names += [IO.Path]::GetFileName($asset) }
        }
    }
    if ($names -notcontains 'LibreHardwareMonitorLib.dll' -or $names -notcontains 'BlackSharp.Driver.dll') {
        throw 'Missing CPU sensor runtime assets'
    }
    foreach ($name in $names | Sort-Object -Unique) {
        $archive = "$work\$name.gz"
        $file = [IO.File]::Create((Join-Path $PWD $archive))
        $gzip = [IO.Compression.GZipStream]::new($file, $level)
        try {
            $bytes = [IO.File]::ReadAllBytes((Resolve-Path "$lib\$name"))
            $gzip.Write($bytes, 0, $bytes.Length)
        } finally { $gzip.Dispose(); $file.Dispose() }
        $resources += "/resource:$archive,$name.gz"
    }
    $compiler = "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
    $helper = "$work\WinRust.CpuSensor.exe"
    & $compiler /nologo /codepage:65001 /target:winexe /platform:x64 /optimize+ /win32icon:plugins\topbar\app.ico "/out:$helper" @resources /resource:tools\cpu-sensor\NOTICE.txt,NOTICE.txt /resource:tools\cpu-sensor\THIRD-PARTY-NOTICES.txt,THIRD-PARTY-NOTICES.txt tools\cpu-sensor\CpuSensor.cs
    if ($LASTEXITCODE) { throw 'CPU sensor packaging failed' }
    $check = Start-Process -FilePath $helper -ArgumentList '--self-test' -WindowStyle Hidden -PassThru -Wait
    if ($check.ExitCode -ne 0) { throw "CPU sensor self-test failed ($($check.ExitCode))" }
} finally {
    Pop-Location
}
