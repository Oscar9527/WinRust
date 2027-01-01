# Interactive, no installation or elevation. Places four synthetic patterns
# under the visible Dock and reads back only a scanline inside the test area.
# No image is saved. Keep the pointer away from the Dock until the test finishes.
# -CheckStability also exercises text edits, unrelated popups and partial repaints.
[CmdletBinding()]
param([switch]$RequireBlur, [switch]$CheckStability)
$ErrorActionPreference = 'Stop'
if (-not ('WinRustGlassCheck' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;

public static class WinRustGlassCheck {
    [StructLayout(LayoutKind.Sequential)] struct Rect {
        public int L, T, R, B;
        public Rect(int x,int width,int height) { L=x; T=0; R=x+width; B=height; }
    }
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr p,IntPtr after,string cls,string title);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr CreateWindowEx(int ex,string cls,string title,uint style,int x,int y,int w,int h,IntPtr p,IntPtr menu,IntPtr inst,IntPtr param);
    [DllImport("user32.dll")] static extern bool DestroyWindow(IntPtr w);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out Rect r);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern int GetWindowThreadProcessId(IntPtr h,out int pid);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h,IntPtr prev,int x,int y,int w,int height,uint flags);
    [DllImport("user32.dll")] static extern bool UpdateWindow(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpi);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr h);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr h,IntPtr dc);
    [DllImport("user32.dll")] static extern int FillRect(IntPtr dc,ref Rect r,IntPtr brush);
    [DllImport("gdi32.dll")] static extern IntPtr GetStockObject(int i);
    [DllImport("gdi32.dll")] static extern bool GdiFlush();
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleBitmap(IntPtr dc,int w,int h);
    [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc,IntPtr obj);
    [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr dc,int x,int y,int w,int h,IntPtr src,int sx,int sy,uint mode);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc,int x,int y);
    [DllImport("dwmapi.dll")] static extern int DwmFlush();
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr w,uint msg,IntPtr key,IntPtr data);
    static int Owner(IntPtr w) {
        int id; return GetWindowThreadProcessId(w,out id)!=0 ? id : 0;
    }
    const int EditorArea=112;
    static int[] Sample(IntPtr test,int x,int y,int width,int height,int pattern) {
        IntPtr dc=GetDC(test);
        try {
            int step=pattern<2 ? width : 4;
            for(int i=0;i<width;i+=step) {
                var part=new Rect(i,step,height+EditorArea);
                bool white=((i/step+pattern)&1)!=0;
                if(FillRect(dc,ref part,GetStockObject(white ? 0 : 4))==0) throw new Exception("Pattern failed.");
            }
            GdiFlush();
        } finally { ReleaseDC(test,dc); }
        Thread.Sleep(320);
        return ReadRow(x,y,width,height);
    }
    static int[] ReadRow(int x,int y,int width,int height) {
        if(DwmFlush()<0) throw new Exception("Desktop composition unavailable.");
        IntPtr screen=GetDC(IntPtr.Zero), copy=CreateCompatibleDC(screen);
        IntPtr bitmap=CreateCompatibleBitmap(screen,width,1), prev=SelectObject(copy,bitmap);
        try {
            if(!BitBlt(copy,0,0,width,1,screen,x,y+Math.Max(3,height/8),0x40CC0020)) throw new Exception("Readback failed.");
            int[] row=new int[width];
            for(int i=0;i<width;i++) {
                uint rgb=GetPixel(copy,i,0);
                if(rgb==0xffffffff) throw new Exception("Readback unavailable.");
                row[i]=(int)((rgb>>8)&255);
            }
            return row;
        } finally {
            SelectObject(copy,prev); DeleteObject(bitmap); DeleteDC(copy); ReleaseDC(IntPtr.Zero,screen);
        }
    }
    static int Stability(IntPtr test,IntPtr bar,IntPtr backdrop,Rect start,int x,int y,int width,int height,int[] reference) {
        // Send text to a control belonging to the same window that backs
        // the Dock. Do not inject input into the foreground application.
        IntPtr edit=CreateWindowEx(0,"EDIT",null,0x50000080u,5,4,100,34,
            test,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero);
        if(edit==IntPtr.Zero) throw new Exception("Cannot create test edit.");
        try {
            int peak=0, low=255, high=0;
            for(int frame=0;frame<90;frame++) {
                if(!SetWindowPos(edit,IntPtr.Zero,5+frame%8,4,100+frame%8,34,frame%9<7 ? 0x50u : 0x90u))
                    throw new Exception("Test popup placement failed.");
                SendMessage(edit,0x102,new IntPtr(97+frame%26),new IntPtr(1));
                UpdateWindow(edit);
                // Change one edge of the background. The opposite half should
                // stay stable even when the desktop compositor repaints it.
                IntPtr dc=GetDC(test);
                try {
                    var part=new Rect(0,width/4,height+EditorArea); part.T=EditorArea-30;
                    if(FillRect(dc,ref part,GetStockObject((frame/6)%2==0 ? 0 : 4))==0) throw new Exception("Repaint failed.");
                    GdiFlush();
                } finally { ReleaseDC(test,dc); }
                int[] row=ReadRow(x,y,width,height);
                Rect now;
                if(!IsWindowVisible(bar) || !IsWindowVisible(backdrop) || !GetWindowRect(bar,out now) || !start.Equals(now))
                    throw new Exception("Dock moved or disappeared during stability test.");
                var live=new List<int>();
                for(int i=width/16;i<3*width/16;i++) live.Add(row[i]);
                live.Sort();
                low=Math.Min(low,live[live.Count/2]);
                high=Math.Max(high,live[live.Count/2]);
                var changes=new List<int>();
                for(int i=width/2;i<width-16;i++) changes.Add(Math.Abs(row[i]-reference[i]));
                changes.Sort();
                peak=Math.Max(peak,changes[changes.Count/2]);
            }
            if(high-low<40) throw new Exception("The changing side of the backdrop is stale.");
            if(peak>6) throw new Exception("Unchanged area flickered. Peak median change: "+peak+"/255.");
            return peak;
        } finally { DestroyWindow(edit); }
    }
    public static string Run(bool checkStability) {
        IntPtr prior=SetThreadDpiAwarenessContext(new IntPtr(-4));
        if(prior==IntPtr.Zero) throw new Exception("Cannot measure physical pixels.");
        IntPtr test=IntPtr.Zero;
        try {
            IntPtr bar=FindWindowEx(IntPtr.Zero,IntPtr.Zero,"topbar",null);
            int pid=Owner(bar);
            Rect start;
            if(pid==0 || !IsWindowVisible(bar) || !GetWindowRect(bar,out start))
                throw new Exception("Run a visible horizontal WinRust Dock first.");
            IntPtr hw=IntPtr.Zero, last=IntPtr.Zero;
            int count=0;
            Rect largest=new Rect();
            while((hw=FindWindowEx(IntPtr.Zero,hw,"WinRust_Dock_Backdrop",null))!=IntPtr.Zero) {
                Rect r;
                if(Owner(hw)!=pid || !IsWindowVisible(hw) || !GetWindowRect(hw,out r)) continue;
                last=hw; count++;
                if(r.R-r.L>largest.R-largest.L) largest=r;
            }
            if(count==0) throw new Exception("No visible live backdrop. Check Dock blur, auto-hide and the fallback status.");
            int width=Math.Min(800,(largest.R-largest.L-80)/8*8), height=largest.B-largest.T;
            if(width<120 || height<12) throw new Exception("Use a wider, fully visible Dock.");
            int x=(largest.L+largest.R-width)/2, y=largest.T;
            test=CreateWindowEx(0x08000088,"STATIC",null,0x80000000u,x,y-EditorArea,width,height+EditorArea,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero);
            if(test==IntPtr.Zero || !SetWindowPos(test,last,x,y-EditorArea,width,height+EditorArea,0x0050)) throw new Exception("Cannot place the test pattern.");
            UpdateWindow(test);
            int[][] samples=new int[4][];
            for(int p=0;p<4;p++) {
                samples[p]=Sample(test,x,y,width,height,p);
                Rect now;
                if(!GetWindowRect(bar,out now) || !start.Equals(now) || !IsWindowVisible(last))
                    throw new Exception("Layout changed. Retry when the Dock is stationary.");
            }
            var transmission=new List<int>();
            var ratio=new List<double>();
            for(int i=32;i<width-32;i++) {
                int change=samples[1][i]-samples[0][i];
                transmission.Add(change);
                if(change>=24) ratio.Add(Math.Abs(samples[3][i]-samples[2][i])/(double)change);
            }
            transmission.Sort();
            int delta=transmission[transmission.Count/2];
            if(delta<24 || ratio.Count==0) throw new Exception("Opaque or obscured backdrop. Check that the Dock is visible.");
            ratio.Sort();
            double residual=ratio[ratio.Count/2];
            // Sharp stripes and an opaque fill must both fail the live-glass check.
            string label=delta<80 ? "WEAK TRANSMISSION" :
                residual<0.20 ? "BLUR" : residual>0.80 ? "TRANSLUCENT ONLY" : "PARTIAL BLUR";
            string result=String.Format("{0} | surfaces={1}, background change={2}/255, stripe contrast={3:P0}",label,count,delta,residual);
            if(checkStability) {
                int peak=Stability(test,bar,last,start,x,y,width,height,samples[3]);
                result+=", 90 frames, peak median change="+peak+"/255";
            }
            return result;
        } finally {
            if(test!=IntPtr.Zero) DestroyWindow(test);
            SetThreadDpiAwarenessContext(prior);
        }
    }
}
"@
}
$result = [WinRustGlassCheck]::Run([bool]$CheckStability)
$result
if ($RequireBlur -and -not $result.StartsWith('BLUR |')) {
    throw 'The rendered Dock failed the live blur check.'
}
