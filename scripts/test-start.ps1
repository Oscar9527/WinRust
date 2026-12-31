# Interactive check for WinRust Dock 1.2. Run on an unlocked desktop.
# This test only opens and dismisses Start. It does not launch apps or change pins.
$ErrorActionPreference='Stop'
if (-not ('DockLauncherTest' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

public static class DockLauncherTest {
    [StructLayout(LayoutKind.Sequential)] public struct Rect {public int L,T,R,B;}
    [StructLayout(LayoutKind.Sequential)] struct Info {public int size; public Rect screen,work; public uint flags;}
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr p,IntPtr after,string cls,string text);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w,out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w,out Rect r);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int k);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr w,int flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr m,ref Info info);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] public static extern void keybd_event(byte k,byte scan,int flags,UIntPtr extra);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr w,uint m,IntPtr wp,IntPtr lp,uint flags,uint timeout,out IntPtr result);

    static uint Owner(IntPtr w) {
        uint pid;
        return w==IntPtr.Zero || GetWindowThreadProcessId(w,out pid)==0 ? 0 : pid;
    }
    static IntPtr Dock() {return FindWindowEx(IntPtr.Zero,IntPtr.Zero,"topbar",null);}
    public static IntPtr Menu() {return FindWindowEx(IntPtr.Zero,IntPtr.Zero,"WinRust.Start",null);}
    public static bool IsOurs() {return Menu()!=IntPtr.Zero && Owner(Menu())==Owner(Dock()) && GetForegroundWindow()==Menu();}
    public static bool KeysUp() {
        foreach(int key in new[]{1,2,16,17,18,91,92}) if(GetAsyncKeyState(key)<0) return false;
        return true;
    }
    public static string Check() {
        var w=Menu();
        var dock=Dock();
        if (!IsOurs() || !IsWindowVisible(w) || !KeysUp()) throw new Exception("Launcher missing, not foreground, or a Win key stayed down.");
        IntPtr edit=FindWindowEx(w,IntPtr.Zero,"Edit",null);
        if (edit==IntPtr.Zero) throw new Exception("Missing native search edit.");
        Rect r,b;
        Info mi = new Info(); mi.size=Marshal.SizeOf(typeof(Info));
        var mon=MonitorFromWindow(w,2);
        if (!GetMonitorInfo(mon,ref mi) || !GetWindowRect(w,out r) || !GetWindowRect(dock,out b)) throw new Exception("Cannot measure launcher.");
        if (r.L<mi.screen.L || r.R>mi.screen.R || r.T<mi.screen.T || r.B>mi.screen.B || r.R<=r.L || r.B<=r.T) throw new Exception("Launcher outside monitor.");
        if (mon==MonitorFromWindow(dock,2) && IsWindowVisible(dock) && b.L<r.R && b.R>r.L && b.T<r.B && b.B>r.T) throw new Exception("Launcher overlaps Dock drawing area.");
        IntPtr result;
        if (SendMessageTimeout(edit,258,(IntPtr)0x8bb0,IntPtr.Zero,2,1000,out result)==IntPtr.Zero ||
            SendMessageTimeout(edit,14,IntPtr.Zero,IntPtr.Zero,2,1000,out result)==IntPtr.Zero || result.ToInt32()!=1)
            throw new Exception("Unicode input did not reach the search box.");
        return String.Format("bounds=[{0},{1},{2},{3}] edit=OK",r.L,r.T,r.R,r.B);
    }
}
"@
}
if (!(Get-Process -Name topbar -ErrorAction SilentlyContinue)) {throw 'Start WinRust Dock first.'}
if ([DockLauncherTest]::Menu() -ne [IntPtr]::Zero) {throw 'Close the launcher first.'}
function Send-LauncherKey([byte]$key) {
    if (![DockLauncherTest]::KeysUp()) { throw 'Release modifier keys and mouse buttons before testing.' }
    [DockLauncherTest]::keybd_event($key,0,1,[UIntPtr]::Zero)
    try {Start-Sleep -Milliseconds 60}
    finally {[DockLauncherTest]::keybd_event($key,0,3,[UIntPtr]::Zero)}
}
$old=[DockLauncherTest]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    foreach ($key in 91,92,91,92) {
        Send-LauncherKey $key
        Start-Sleep -Milliseconds 750
        $report=[DockLauncherTest]::Check()
        if (![DockLauncherTest]::IsOurs()) { throw 'Launcher lost focus.' }
        Send-LauncherKey $key
        Start-Sleep -Milliseconds 350
        if ([DockLauncherTest]::Menu() -ne [IntPtr]::Zero -or ![DockLauncherTest]::KeysUp()) {throw 'Launcher did not close.'}
        "PASS Win $key  $report"
    }
} finally {
    if ([DockLauncherTest]::IsOurs()) {Send-LauncherKey 27}
    if ($old -ne [IntPtr]::Zero) {[void][DockLauncherTest]::SetThreadDpiAwarenessContext($old)}
}
