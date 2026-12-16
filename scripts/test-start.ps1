# Interactive test. Run in WinRust mode on an unlocked desktop without typing.
# Open and close the menu with Win, forcing a delayed native Start in between.
param([int[]]$Delays = @(395, 225, 395, 395))
$ErrorActionPreference = 'Stop'
if (Test-Path "$env:APPDATA\topbar-native-start.txt") { throw 'Select WinRust Start first.' }
if (-not ('DockStartProbe' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class DockStartProbe {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr w,out uint pid);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr w,int msg,int wp,int lp);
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
function Send-StartPress {
    [DockStartProbe]::keybd_event(91,91,1,0)
    Start-Sleep -Milliseconds 60
    [DockStartProbe]::keybd_event(91,91,3,0)
}
$log = "$env:LOCALAPPDATA\WinRust\Dock-click.log"
foreach ($delay in $Delays) {
    if ((Get-StartOwner) -in 'topbar','StartMenuExperienceHost','SearchApp','SearchHost') { throw 'Close open menus before the test.' }
    $baseline = Get-Content $log -Tail 1
    Send-StartPress
    $clock = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Milliseconds $delay
    $hw = [DockStartProbe]::GetForegroundWindow()
    if ((Get-StartOwner) -ne 'topbar' -or $hw -ne [DockStartProbe]::GetForegroundWindow()) { throw 'WinRust did not have focus before injection. Warm up the menu and repeat.' }
    $actual = $clock.ElapsedMilliseconds
    # WM_SYSCOMMAND / SC_TASKLIST, deliberately without a new keyboard action.
    if (![DockStartProbe]::PostMessage($hw,0x112,0xf130,0)) { throw 'Could not request system Start.' }
    Start-Sleep -Milliseconds 1250
    $entries = @(Get-Content $log -Tail 16)
    $index = [array]::LastIndexOf($entries,$baseline)
    if ($index -eq $entries.Length - 1) { throw 'No new menu records. Test inconclusive.' }
    $events = $entries[($index+1)..($entries.Length-1)] -join ' '
    if ($index -lt 0 -and $events -match 'start-reopen' -and $events -notmatch 'start-shell-dismiss') { throw 'Log rotated during recovery. Repeat the test.' }
    if ($events -notmatch 'start-shell-dismiss.*start-reopen' -or (Get-StartOwner) -ne 'topbar') { throw "Late native Start at $actual ms. $events" }
    Send-StartPress
    Start-Sleep -Milliseconds 650
    if ((Get-StartOwner) -in 'topbar','StartMenuExperienceHost','SearchApp','SearchHost') { throw 'Second Win failed to close Start.' }
    "PASS $actual ms  $events"
}
