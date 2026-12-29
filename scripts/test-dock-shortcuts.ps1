# Run after build-pure-dock.ps1 in Windows PowerShell. Never run the installer.
$ErrorActionPreference = 'Stop'
$dist = Join-Path (Split-Path $PSScriptRoot) 'target\dist'
$setup = Join-Path $dist 'WinRust-Dock-Setup.exe'
$dock = (Get-Item -LiteralPath (Join-Path $dist 'topbar.exe')).FullName
$asm = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes($setup))
$write = $asm.GetType('SwitchDock', $true).GetMethod('WriteDockShortcut', [Reflection.BindingFlags]'Static,NonPublic')
if (!$write) { throw 'Shortcut helper not found' }
$base = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$root = Join-Path $base ('WinRust-links-' + [guid]::NewGuid().ToString('N'))
$shell = New-Object -ComObject WScript.Shell
try {
    foreach ($name in 'Desktop', 'Start Menu Programs') {
        $folder = [IO.Directory]::CreateDirectory((Join-Path $root $name)).FullName
        $path = Join-Path $folder 'WinRust Dock.lnk'
        if ($name -eq 'Desktop') {
            $unrelated = $path
            $other = $shell.CreateShortcut($unrelated)
            $other.TargetPath = $dock
            $other.Arguments = '--restore'
            $other.Save()
            $before = (Get-FileHash -LiteralPath $unrelated).Hash
            $path = Join-Path $folder 'WinRust Dock (2).lnk'
        }
        foreach ($attempt in 1,2) {
            $write.Invoke($null, [object[]]@($folder, $dock))
            $link = $shell.CreateShortcut($path)
            if ($link.TargetPath -ne $dock -or $link.Arguments -or
                $link.WorkingDirectory -ne $dist -or
                $link.IconLocation -notin @("$dock,0", "$dock, 0")) {
                throw "Invalid shortcut at $path"
            }
        }
        $count = @(Get-ChildItem -LiteralPath $folder -Filter '*.lnk').Count
        if ($name -eq 'Desktop') {
            if ($count -ne 2 -or (Get-FileHash -LiteralPath $unrelated).Hash -ne $before) {
                throw 'Existing shortcut changed or duplicate created'
            }
        } elseif ($count -ne 1) { throw 'Duplicate Start shortcut' }
        "PASS $name target, arguments, icon, working directory and repeat installation"
    }
} finally {
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
    foreach ($name in 'Desktop', 'Start Menu Programs') {
        $folder = Join-Path $root $name
        if (![IO.Directory]::Exists($folder)) { continue }
        foreach ($filename in 'WinRust Dock.lnk', 'WinRust Dock (2).lnk') {
            [IO.File]::Delete((Join-Path $folder $filename))
        }
        if ([IO.Directory]::Exists($folder)) { [IO.Directory]::Delete($folder) }
    }
    if ([IO.Directory]::Exists($root)) { [IO.Directory]::Delete($root) }
}
