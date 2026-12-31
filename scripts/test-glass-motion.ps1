# Interactive, opt-in check. Use a horizontal Dock with live blur and icon
# magnification on. Keep its app list stable and leave the mouse alone.
# Moves the pointer over the Dock without clicking. Esc or mouse input cancels.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
if (-not ('DockMotionCheck' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;

public static class DockMotionCheck {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int L,T,R,B; }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X,Y; }
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w,out int pid);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr mode);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w,out Rect r);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out Point pt);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point pt);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr w,uint msg,IntPtr wp,IntPtr lp,uint flags,uint timeout,out IntPtr result);
    [DllImport("dwmapi.dll")] static extern int DwmFlush();

    static int Owner(IntPtr w) {
        int pid;
        return w!=IntPtr.Zero && GetWindowThreadProcessId(w,out pid)!=0 ? pid : 0;
    }
    static bool Free(Point expected) {
        Point pt;
        return GetCursorPos(out pt) && pt.X==expected.X && pt.Y==expected.Y &&
            GetAsyncKeyState(1)>=0 && GetAsyncKeyState(2)>=0 && GetAsyncKeyState(4)>=0 && GetAsyncKeyState(27)>=0;
    }

    public static string Run() {
        IntPtr bar=FindWindowEx(IntPtr.Zero,IntPtr.Zero,"topbar",null);
        int pid=Owner(bar);
        if(pid==0 || !IsWindowVisible(bar) || Process.GetProcessById(pid).ProcessName!="topbar")
            throw new Exception("Run a visible WinRust Dock first.");
        Point original=new Point(), last=new Point();
        bool moved=false;
        IntPtr prior=SetThreadDpiAwarenessContext(new IntPtr(-4));
        if(prior==IntPtr.Zero) throw new Exception("Per-monitor DPI support required.");
        try {
            if(!GetCursorPos(out original)) throw new Exception("Cannot read physical cursor position.");
            last=original;
            var surfaces=new Dictionary<IntPtr,Rect>();
            int left=int.MaxValue, top=int.MaxValue, right=int.MinValue, bottom=int.MinValue;
            IntPtr h=IntPtr.Zero;
            while((h=FindWindowEx(IntPtr.Zero,h,"WinRust_Dock_Backdrop",null))!=IntPtr.Zero) {
                Rect r;
                if(Owner(h)!=pid || !IsWindowVisible(h) || !GetWindowRect(h,out r)) continue;
                left=Math.Min(left,r.L); right=Math.Max(right,r.R);
                top=Math.Min(top,r.T); bottom=Math.Max(bottom,r.B);
                surfaces.Add(h,r);
            }
            if(surfaces.Count==0 || right-left<4*(bottom-top))
                throw new Exception("Select Real time on a horizontal Dock with several app icons.");
            double[] samples=new double[220];
            var timer=Stopwatch.StartNew();
            double previous=timer.Elapsed.TotalMilliseconds;
            for(int i=0;i<samples.Length+15;i++) {
                if(!Free(last)) throw new Exception("Input changed. Test cancelled.");
                var point=new Point { X=left+(int)Math.Round((right-left)*(.42+.27*Math.Sin(i*Math.PI/37))), Y=top+(bottom-top)/2 };
                if(WindowFromPoint(point)!=bar || !SetCursorPos(point.X,point.Y)) throw new Exception("Dock covered or pointer unavailable.");
                last=point;
                moved=true;
                if(DwmFlush()!=0) throw new Exception("DwmFlush failed.");
                double now=timer.Elapsed.TotalMilliseconds;
                if(i>=15) samples[i-15]=now-previous;
                previous=now;
                foreach(var surface in surfaces) {
                    Rect r;
                    if(!IsWindowVisible(surface.Key) || !GetWindowRect(surface.Key,out r) || !r.Equals(surface.Value))
                        throw new Exception("Backdrop moved, resized or disappeared. Check for a layout change.");
                }
                IntPtr result;
                if(SendMessageTimeout(bar,0,IntPtr.Zero,IntPtr.Zero,2,600,out result)==IntPtr.Zero)
                    throw new Exception("Dock did not respond in time.");
            }
            Array.Sort(samples);
            return String.Format("PASS {0} stationary surfaces, {1} intervals. P50 {2:F2} ms, P95 {3:F2} ms, P99 {4:F2} ms.",
                surfaces.Count,samples.Length,samples[110],samples[209],samples[217]);
        } finally {
            if(moved && Free(last)) SetCursorPos(original.X,original.Y);
            SetThreadDpiAwarenessContext(prior);
        }
    }
}
"@
}
[DockMotionCheck]::Run()
