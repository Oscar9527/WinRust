# Interactive test on an unlocked desktop. Leave the keyboard idle during the test.
$ErrorActionPreference = 'Stop'
if (-not (Get-Process topbar -ErrorAction SilentlyContinue)) { throw 'Start the Dock first.' }
if (-not ('DockStartProbe' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class DockStartProbe {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr w,out uint pid);
    [DllImport("user32.dll")] public static extern void keybd_event(byte k,byte scan,int flags,int extra);
}
"@
}
function Get-StartOwner {
    $idp = [uint32]0
    $hw = [DockStartProbe]::GetForegroundWindow()
    [void][DockStartProbe]::GetWindowThreadProcessId($hw,[ref]$idp)
    (Get-Process -Id $idp -ErrorAction SilentlyContinue).ProcessName
}
function Send-StartPress([byte]$key) {
    [DockStartProbe]::keybd_event($key,$key,1,0)
    Start-Sleep -Milliseconds 60
    [DockStartProbe]::keybd_event($key,$key,3,0)
}
$native = 'StartMenuExperienceHost','SearchApp','SearchHost'
foreach ($key in 91,92,91,92) {
    if ((Get-StartOwner) -in ($native + 'topbar')) { throw 'Close open menus before the test.' }
    Send-StartPress $key
    Start-Sleep -Milliseconds 1100
    $owner = Get-StartOwner
    if ($owner -notin $native) { throw "Expected Windows Start, got $owner." }
    Send-StartPress $key
    Start-Sleep -Milliseconds 750
    if ((Get-StartOwner) -in ($native + 'topbar')) { throw 'Second Win failed to close Start.' }
    "PASS Win $key opened $owner and closed it"
}
