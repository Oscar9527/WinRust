# Measure only the Dock UI process. Leave the pointer away from the Dock for idle comparisons.
# -ExerciseLauncher uses the interactive test instead of waiting between samples.
[CmdletBinding(DefaultParameterSetName='Idle')]
param(
    [Parameter(ParameterSetName='Idle')][ValidateRange(1,3600)][int]$Seconds=10,
    [Parameter(ParameterSetName='Launcher', Mandatory=$true)][switch]$ExerciseLauncher,
    [ValidateRange(1,1000)][int]$Samples=3
)
$ErrorActionPreference='Stop'
if (-not ('DockSample' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class DockSample{
[DllImport("kernel32.dll")]static extern bool QueryProcessCycleTime(IntPtr h,out ulong c);
[DllImport("user32.dll")]static extern IntPtr FindWindowEx(IntPtr p,IntPtr h,string cls,string t);
[DllImport("user32.dll")]static extern uint GetWindowThreadProcessId(IntPtr w,out int pid);
[DllImport("user32.dll")]static extern bool IsWindowVisible(IntPtr w);
[DllImport("user32.dll")]public static extern uint GetGuiResources(IntPtr h,uint kind);
public static int MainProcess(){
    int pid;
    IntPtr w=FindWindowEx(IntPtr.Zero, IntPtr.Zero, "topbar", null);
    if(w==IntPtr.Zero || GetWindowThreadProcessId(w,out pid)==0) throw new Exception("No Dock window");
    return pid;
}
public static ulong Cycles(IntPtr h){ulong c;if(!QueryProcessCycleTime(h,out c))throw new Exception();return c;}
public static int Surfaces(int id){int n=0,pid;IntPtr w=IntPtr.Zero;while((w=FindWindowEx(IntPtr.Zero,w,"WinRust_Dock_Backdrop",null))!=IntPtr.Zero){GetWindowThreadProcessId(w,out pid);if(pid==id && IsWindowVisible(w))n++;}return n;}
}
"@
}
$p=Get-Process -Id ([DockSample]::MainProcess())
if ($p.ProcessName -ne 'topbar') { throw 'Unexpected window owner' }
$watch=[Diagnostics.Stopwatch]::StartNew()
function Read-DockSample {
    $p.Refresh()
    if ($p.HasExited -or $p.Id -ne [DockSample]::MainProcess()) { throw 'Dock restarted during sample' }
    [pscustomobject]@{
        Time=$watch.Elapsed.TotalSeconds
        Cycles=[DockSample]::Cycles($p.Handle)
        Cpu=$p.TotalProcessorTime.TotalMilliseconds
        Gdi=[DockSample]::GetGuiResources($p.Handle,0)
        User=[DockSample]::GetGuiResources($p.Handle,1)
        Private=$p.PrivateMemorySize64
        WorkingSet=$p.WorkingSet64
        Surfaces=[DockSample]::Surfaces($p.Id)
    }
}
$first=$previous=Read-DockSample
foreach ($n in 1..$Samples) {
    if ($ExerciseLauncher) {
        # This already checks foreground ownership, menu bounds and Unicode input.
        & (Join-Path $PSScriptRoot 'test-start.ps1') | Write-Verbose
    } else {
        Start-Sleep -Seconds $Seconds
    }
    $current=Read-DockSample
    [pscustomobject]@{
        Version=$p.FileVersion
        ProcessId=$p.Id
        Sample=$n
        Seconds=[math]::Round($current.Time-$previous.Time,3)
        Scenario=if ($ExerciseLauncher) { '4 launcher searches' } else { 'Idle' }
        CpuMs=[math]::Round($current.Cpu-$previous.Cpu,2)
        Gdi=$current.Gdi
        User=$current.User
        Cycles=$current.Cycles-$previous.Cycles
        TotalCycles=$current.Cycles-$first.Cycles
        PrivateMiB=[math]::Round($current.Private/1MB,2)
        WorkingSetMiB=[math]::Round($current.WorkingSet/1MB,2)
        Surfaces=$current.Surfaces
    }
    $previous=$current
}
