// Build with scripts/build-pure-dock.ps1. Only the old, installed WinRust
// tasks and processes need elevation. The Dock and its startup entry do not.
using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

static class SwitchDock {
    const string Title = "WinRust · 纯 Dock";
    const string Run = @"Software\Microsoft\Windows\CurrentVersion\Run";
    static readonly string Legacy = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "topbar");
    static readonly string Home = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), @"WinRust\PureDock");
    static readonly string Dock = Path.Combine(Home, "topbar.exe");
    static readonly int Session = Process.GetCurrentProcess().SessionId;
    static readonly SecurityIdentifier User = WindowsIdentity.GetCurrent().User;
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls,string title);
    [DllImport("user32.dll")] static extern IntPtr GetShellWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window,out int pid);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h,int m,IntPtr w,IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    static int Owner(IntPtr h) {
        int pid=0;
        if(h!=IntPtr.Zero) GetWindowThreadProcessId(h,out pid);
        return pid;
    }
    static bool Same(string a,string b) { return string.Equals(a.Trim('"'),b,StringComparison.OrdinalIgnoreCase); }
    static string Old(string name) { return Path.Combine(Legacy,name+".exe"); }
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);

    static string OwnerName(IntPtr window) {
        int pid=Owner(window);
        if(pid!=0) try {
            using(var process=Process.GetProcessById(pid)) {
                if(process.SessionId==Session) return process.ProcessName.ToLowerInvariant();
            }
        } catch(ArgumentException) {
            // Explorer may have restarted between querying the window and its owner.
        } catch(InvalidOperationException) {}
        return "";
    }
    static bool HasExplorerTray() {
        // Legacy topbar creates a second, hidden Shell_TrayWnd. Check every owner.
        IntPtr tray=IntPtr.Zero;
        for(int i=0;i<64;i++) {
            tray=FindWindowEx(IntPtr.Zero,tray,"Shell_TrayWnd",null);
            if(tray==IntPtr.Zero) break;
            if(OwnerName(tray)=="explorer") return true;
        }
        return false;
    }
    static void RequireExplorer() {
        for(int attempt=0;attempt<6;attempt++) {
            string shell=OwnerName(GetShellWindow());
            if(shell=="explorer") return;
            if(shell=="rust-explorer" || shell=="rs-shell")
                throw new Exception("检测到旧版 WinRust 桌面正在运行。请等文件操作结束，再从本版发布页下载并运行 WinRust-RestoreDesktop.exe。");
            if(HasExplorerTray()) return;
            if(attempt<5) Thread.Sleep(500);
        }
        throw new Exception("未检测到 Windows 桌面或原生任务栏。请保存工作，注销后重新登录再试。此提示不能确认是否安装过旧版桌面，无需直接卸载。");
    }
    static void CloseDock(string exe) {
        IntPtr h=FindWindow("topbar",null);
        int pid=Owner(h);
        if(pid==0) return;
        using(var p=Process.GetProcessById(pid)) {
            if(p.SessionId!=Session || !Same(p.MainModule.FileName,exe)) return;
            if(!PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero) || !p.WaitForExit(12000))
                throw new Exception("请在旧 Dock 空白处右键选择退出，然后重试。");
        }
    }
    static void RetireLegacy() {
        // Restrict changes to tasks created by this installer for the current user.
        dynamic scheduler=Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service"));
        scheduler.Connect();
        dynamic root=scheduler.GetFolder(@"\");
        foreach(dynamic task in root.GetTasks(1)) {
            string name=task.Name;
            if(name!="topbar" && name!="reshell") continue;
            dynamic def=task.Definition;
            if(def.Actions.Count!=1 || (int)def.Actions[1].Type!=0 || !Same((string)def.Actions[1].Path,Old(name))) continue;
            string id=def.Principal.UserId;
            if(String.IsNullOrEmpty(id)) continue;
            var sid=id.StartsWith("S-1-") ? new SecurityIdentifier(id) : (SecurityIdentifier)new NTAccount(id).Translate(typeof(SecurityIdentifier));
            if(sid.Equals(User) && task.Enabled) task.Enabled=false;
        }
        foreach(var p in Process.GetProcessesByName("reshell")) using(p) {
            if(p.SessionId!=Session || !Same(p.MainModule.FileName,Old("reshell"))) continue;
            p.Kill();
            if(!p.WaitForExit(5000)) throw new Exception("旧版 reshell 仍在运行。");
        }
        CloseDock(Old("topbar"));
    }
    static void Install() {
        RequireExplorer();
        Directory.CreateDirectory(Home);
        string temp=Path.Combine(Home,Guid.NewGuid().ToString("N")+".tmp");
        try {
            using(var src=typeof(SwitchDock).Assembly.GetManifestResourceStream("PureDock"))
            using(var dst=new FileStream(temp,FileMode.CreateNew,FileAccess.Write)) src.CopyTo(dst);
            if(File.Exists(Old("topbar")) || File.Exists(Old("reshell"))) {
                var info=new ProcessStartInfo(Application.ExecutablePath,"--retire "+User.Value);
                info.Verb="runas"; info.UseShellExecute=true;
                using(var worker=Process.Start(info)) {
                    worker.WaitForExit();
                    if(worker.ExitCode!=0) throw new Exception("旧版未完全退出，请检查管理员授权和任务栏状态。");
                }
            }
            CloseDock(Dock);
            if(FindWindow("topbar",null)!=IntPtr.Zero)
                throw new Exception("另一个便携版 Dock 正在运行，请在其右键菜单退出后重试。");
            RequireExplorer();
            if(File.Exists(Dock)) File.Replace(temp,Dock,null);
            else File.Move(temp,Dock);
            var start=new ProcessStartInfo(Dock){UseShellExecute=false,WorkingDirectory=Home};
            using(var p=Process.Start(start)) {
                bool ready=false;
                for(int i=0;i<100 && !p.HasExited;i++) {
                    IntPtr h=FindWindow("topbar",null);
                    if(Owner(h)==p.Id && IsWindowVisible(h)){ready=true;break;}
                    Thread.Sleep(100);
                }
                if(!ready) throw new Exception("未检测到新 Dock 窗口，请重新运行切换工具。");
            }
            using(var run=Registry.CurrentUser.CreateSubKey(Run)) {
                foreach(string name in new[]{"topbar","reshell"}) {
                    string path=run.GetValue(name) as string;
                    if(path!=null && Same(path,Old(name))) run.DeleteValue(name,false);
                }
                run.SetValue("WinRustPureDock","\""+Dock+"\"");
            }
        } finally { if(File.Exists(temp)) File.Delete(temp); }
    }
    [STAThread] static int Main(string[] args) {
        bool unattended=args.Length==1 && args[0]=="--install";
        try {
            if(args.Length==2 && args[0]=="--retire") {
                if(User.Value!=args[1]) throw new Exception("请使用当前登录账户授权，未修改其他账户。");
                RequireExplorer();
                RetireLegacy();
                return 0;
            }
            if(!unattended && MessageBox.Show("安装并启动纯 Dock，保留 Windows 原生任务栏和桌面。将停用当前用户旧版 topbar 和 reshell 的启动项，退出这两个旧程序，并为新版开启登录启动。旧文件和设置保留。继续吗？",Title,MessageBoxButtons.YesNo,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2)!=DialogResult.Yes) return 2;
            Install();
            if(!unattended) MessageBox.Show("纯 Dock 已启动。请测试点击桌面时应用是否还会被遮挡。",Title);
            return 0;
        } catch(Exception e) {
            if(unattended) File.WriteAllText(Path.Combine(Path.GetTempPath(),"WinRust-Dock-setup-error.txt"),e.ToString());
            else MessageBox.Show(e.Message,Title,MessageBoxButtons.OK,MessageBoxIcon.Warning);
            return 1;
        }
    }
}
