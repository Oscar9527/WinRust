# Interactive check. Use a bottom Glass Dock with hover zoom and centered
# Start on the primary monitor. Leave the keyboard idle during the test.
$ErrorActionPreference = 'Stop'
if (-not ('DockStartGeometry' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;

public static class DockStartGeometry {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int L,T,R,B; }
    [StructLayout(LayoutKind.Sequential)] struct Info { public int size; public Rect display,work; public uint flags; }
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w,out uint pid);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w,out Rect r);
    [DllImport("user32.dll")] static extern int GetWindowRgnBox(IntPtr w,out Rect r);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w,int prop,out int n,int size);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr w,int flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr m,ref Info info);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr w);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] public static extern void keybd_event(byte k,byte scan,int flags,UIntPtr extra);

    static string Owner(IntPtr w) {
        uint pid;
        if (w==IntPtr.Zero || GetWindowThreadProcessId(w,out pid)==0) return "";
        try { using (var p=Process.GetProcessById((int)pid)) return p.ProcessName; }
        catch(ArgumentException) { return ""; }
    }
    public static bool ShellForeground() {
        string name=Owner(GetForegroundWindow());
        return name=="StartMenuExperienceHost" || name=="SearchHost" || name=="SearchApp";
    }
    static bool Visible(IntPtr w) {
        int cloaked;
        return IsWindowVisible(w) && DwmGetWindowAttribute(w,14,out cloaked,4)==0 && cloaked==0;
    }
    public static IntPtr Panel(bool includeSearch) {
        IntPtr w=IntPtr.Zero;
        for (int i=0;i<64;i++) {
            w=FindWindowEx(IntPtr.Zero,w,"Windows.UI.Core.CoreWindow",null);
            if (w==IntPtr.Zero) break;
            string name=Owner(w);
            if (name!="StartMenuExperienceHost" && !(includeSearch && (name=="SearchHost" || name=="SearchApp"))) continue;
            Rect clip;
            if (Visible(w) && GetWindowRgnBox(w,out clip)!=1) return w;
        }
        return IntPtr.Zero;
    }
    public static string Check() {
        IntPtr dock=FindWindowEx(IntPtr.Zero,IntPtr.Zero,"topbar",null);
        IntPtr w=Panel(false);
        Rect bar,r,clip;
        if (w==IntPtr.Zero || !GetWindowRect(w,out r)) throw new Exception("No measurable visible Start surface. Foreground alone is insufficient.");
        if (!Visible(dock) || !GetWindowRect(dock,out bar)) throw new Exception("Dock hidden. Disable temporary taskbar handoff for this check.");
        IntPtr monitor=MonitorFromWindow(w,2);
        Info mi=new Info(); mi.size=Marshal.SizeOf(typeof(Info));
        if (monitor!=MonitorFromWindow(dock,2) || !GetMonitorInfo(monitor,ref mi)) throw new Exception("Run on the Dock monitor.");
        int region=GetWindowRgnBox(w,out clip);
        if (region>1) r=new Rect {L=r.L+clip.L,R=r.L+clip.R,T=r.T+clip.T,B=r.T+clip.B};
        Rect area=mi.display;
        int dx=area.R-area.L-r.R+r.L, dy=area.B-area.T-r.B+r.T;
        int dpi=(int)GetDpiForWindow(dock);
        if (dx<0 || dy<0 || (dx<=8*dpi/96 && dy<=96*dpi/96)) throw new Exception("Unresolved monitor-sized host.");
        int gap=bar.T-r.B;
        int targetY=Math.Min(area.T+dy/2,bar.T-8*dpi/96-(r.B-r.T));
        string report=String.Format("owner={0}  Start=[{1},{2},{3},{4}]  Dock drawing area starts at {5}  gap={6}px",Owner(GetForegroundWindow()),r.L,r.T,r.R,r.B,bar.T,gap);
        if (gap<0 || Math.Abs(r.L-(area.L+dx/2))>2 || Math.Abs(r.T-targetY)>2)
            throw new Exception("Start is not centered clear of the expanded Dock. "+report);
        return report;
    }
}
"@
}
if (-not (Get-Process topbar -ErrorAction SilentlyContinue)) { throw 'Start the Dock first.' }
function Send-StartPress([byte]$key) {
    [DockStartGeometry]::keybd_event($key,0,1,[UIntPtr]::Zero)
    try { Start-Sleep -Milliseconds 60 }
    finally { [DockStartGeometry]::keybd_event($key,0,3,[UIntPtr]::Zero) }
}
$oldDpi = [DockStartGeometry]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    foreach ($key in 91,92,91,92) {
        if ([DockStartGeometry]::Panel($true) -ne [IntPtr]::Zero) { throw 'Close open menus before the test.' }
        Send-StartPress $key
        try {
            Start-Sleep -Milliseconds 950
            $report = [DockStartGeometry]::Check()
        } finally {
            if ([DockStartGeometry]::ShellForeground() -and [DockStartGeometry]::Panel($true) -ne [IntPtr]::Zero) {
                Send-StartPress $key
                Start-Sleep -Milliseconds 750
            }
        }
        if ([DockStartGeometry]::Panel($false) -ne [IntPtr]::Zero) { throw 'Second Win failed to close Start.' }
        "PASS Win $key  $report"
    }
} finally {
    if ($oldDpi -ne [IntPtr]::Zero) { [void][DockStartGeometry]::SetThreadDpiAwarenessContext($oldDpi) }
}
