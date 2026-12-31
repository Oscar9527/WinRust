// Build with scripts/build-pure-dock.ps1. Only the old, installed WinRust
// tasks and processes need elevation. The Dock and its startup entry do not.
using System;
using System.Diagnostics;
using System.Collections.Generic;
using System.Text;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: System.Reflection.AssemblyProduct("WinRust Dock")]
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.2")]
[assembly: System.Reflection.AssemblyTitle("WinRust Dock Setup")]
[assembly: System.Reflection.AssemblyVersion("1.2.2.0")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.2.0")]

static partial class SwitchDock {
    const string Title = "WinRust Dock 1.2.2";
    const string Run = @"Software\Microsoft\Windows\CurrentVersion\Run";
    static readonly string Legacy = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "topbar");
    static readonly string Home = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), @"WinRust\PureDock");
    static readonly string Dock = Path.Combine(Home, "topbar.exe");
    static readonly int Session = Process.GetCurrentProcess().SessionId;
    static readonly SecurityIdentifier User = WindowsIdentity.GetCurrent().User;
    static readonly List<string> ShortcutWarnings = new List<string>();

    // Use the user's actual shell folders, including redirected
    // Desktop and Start Menu locations. Keep unrelated links with the same name.
    static bool IsDockShortcut(object shell, string path, string dock) {
        object link=null;
        try {
            dynamic shortcut=((dynamic)shell).CreateShortcut(path);
            link=shortcut;
            string target=(string)shortcut.TargetPath;
            return target!=null && Same(target,dock) && String.IsNullOrWhiteSpace((string)shortcut.Arguments);
        } catch(Exception) { return false; }
        finally { if(link!=null && Marshal.IsComObject(link)) Marshal.FinalReleaseComObject(link); }
    }
    static void WriteDockShortcut(string folder, string dock) {
        if(String.IsNullOrWhiteSpace(folder) || !Path.IsPathRooted(folder))
            throw new IOException("无法获取用户文件夹。");
        Directory.CreateDirectory(folder);
        object shell=Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell",true));
        string temp=null;
        try {
            string free=null, existing=null;
            for(int i=1;i<=20;i++) {
                string path=Path.Combine(folder,i==1 ? "WinRust Dock.lnk" : "WinRust Dock ("+i+").lnk");
                if(!File.Exists(path) && !Directory.Exists(path)) { if(free==null) free=path; continue; }
                if(File.Exists(path) && IsDockShortcut(shell,path,dock)) { existing=path; break; }
            }
            string destination=existing ?? free;
            if(destination==null) throw new IOException("快捷方式名称已被占用。");
            temp=Path.Combine(folder,Guid.NewGuid().ToString("N")+".lnk");
            object link=null;
            try {
                dynamic shortcut=((dynamic)shell).CreateShortcut(temp);
                link=shortcut;
                shortcut.TargetPath=dock;
                shortcut.Arguments="";
                shortcut.WorkingDirectory=Path.GetDirectoryName(dock);
                shortcut.IconLocation=dock+",0";
                shortcut.Description="WinRust Dock";
                shortcut.Save();
            } finally { if(link!=null && Marshal.IsComObject(link)) Marshal.FinalReleaseComObject(link); }
            if(existing!=null) {
                // Recheck immediately before replacing a managed link.
                if(!IsDockShortcut(shell,existing,dock)) throw new IOException("快捷方式已被修改，已保留。");
                File.Replace(temp,existing,null);
            } else File.Move(temp,destination);
        } finally {
            if(temp!=null && File.Exists(temp)) File.Delete(temp);
            if(shell!=null && Marshal.IsComObject(shell)) Marshal.FinalReleaseComObject(shell);
        }
    }
    static void InstallShortcuts() {
        foreach(var folder in new[]{Environment.SpecialFolder.DesktopDirectory,Environment.SpecialFolder.Programs}) {
            try { WriteDockShortcut(Environment.GetFolderPath(folder),Dock); }
            catch(Exception e) { ShortcutWarnings.Add((folder==Environment.SpecialFolder.DesktopDirectory ? "桌面" : "开始菜单")+"："+e.Message); }
        }
    }
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls,string title);
    const int SwitchAtSignIn = 10;
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window,out int pid);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h,int m,IntPtr w,IntPtr l);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr h,string name);
    static bool Ready(IntPtr h,int pid) {
        string version=typeof(SwitchDock).Assembly.GetName().Version.ToString(3);
        return pid>0 && Owner(h)==pid && GetProp(h,"WinRust.Dock.Ready."+version).ToInt64()==pid;
    }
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
        } catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) {}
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
    static void CloseDock(string exe) {
        IntPtr h=FindWindow("topbar",null);
        int pid=Owner(h);
        if(pid==0) return;
        using(var p=Process.GetProcessById(pid)) {
            try {
                if(p.SessionId!=Session || !Same(p.MainModule.FileName,exe)) return;
            } catch(System.ComponentModel.Win32Exception) {
                // A portable elevated process may not expose its path. Leave it alone.
                return;
            }
            if(!PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero) || !p.WaitForExit(12000))
                throw new Exception("请在旧 Dock 空白处右键选择退出，然后重试。");
        }
    }
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern bool MoveFileEx(string from,string to,int flags);
    static bool NeedsRestart;
    static void CheckDirectory(string path) {
        if(Directory.Exists(path) && (File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0)
            throw new IOException("拒绝清理重定向目录："+path);
    }
    static void RemoveProgram(string path) {
        if(!File.Exists(path)) return;
        try { File.Delete(path); return; }
        catch(IOException) {}
        catch(UnauthorizedAccessException) {}
        // Only queue an opaque retired filename, never a future installation.
        string retired=path+"."+Guid.NewGuid().ToString("N")+".old";
        File.Move(path,retired);
        if(!MoveFileEx(retired,null,4)) {
            int error=Marshal.GetLastWin32Error();
            File.Move(retired,path);
            throw new System.ComponentModel.Win32Exception(error);
        }
        NeedsRestart=true;
    }
    static void RemoveEmpty(string path) {
        if(Directory.Exists(path) && Directory.GetFileSystemEntries(path).Length==0)
            Directory.Delete(path);
    }
    // Run without elevation. Remove only the exact managed block, preserving
    // surrounding profile bytes, BOM, line endings and user customizations.
    static void CleanProfiles() {
        string block;
        using(var stream=typeof(SwitchDock).Assembly.GetManifestResourceStream("ProfileBlock"))
        using(var reader=new StreamReader(stream)) block=reader.ReadToEnd().Replace("\r\n","\n").TrimEnd();
        var bytes=Encoding.GetEncoding(28591);
        foreach(string shell in new[]{"WindowsPowerShell","PowerShell"}) {
            string path=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments),shell,"Microsoft.PowerShell_profile.ps1");
            if(!File.Exists(path) || (File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0) continue;
            string old=bytes.GetString(File.ReadAllBytes(path)), text=old;
            foreach(string eol in new[]{"\r\n","\n"}) {
                string match=block.Replace("\n",eol);
                text=text.Replace(match+"\r\n","").Replace(match+"\n","");
                if(text.EndsWith(match,StringComparison.Ordinal)) text=text.Substring(0,text.Length-match.Length);
            }
            if(text==old) continue;
            string body=text.StartsWith("\u00ef\u00bb\u00bf",StringComparison.Ordinal) ? text.Substring(3) : text;
            if(body.Trim().Length==0) File.Delete(path);
            else {
                string temp=path+"."+Guid.NewGuid().ToString("N")+".tmp";
                try {
                    File.WriteAllBytes(temp,bytes.GetBytes(text));
                    File.Replace(temp,path,null);
                } finally { if(File.Exists(temp)) File.Delete(temp); }
            }
        }
    }
    static int RetireLegacy() {
        CheckDirectory(Legacy);
        if(!File.Exists(Old("topbar")) && !File.Exists(Old("reshell"))) return 0;
        var tasks=new List<string>();
        dynamic scheduler=Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service"));
        scheduler.Connect();
        dynamic root=scheduler.GetFolder(@"\");
        foreach(dynamic task in root.GetTasks(1)) {
            string name=task.Name;
            if(name!="topbar" && name!="reshell") continue;
            dynamic def=task.Definition;
            if(def.Actions.Count!=1 || (int)def.Actions[1].Type!=0 || !Same((string)def.Actions[1].Path,Old(name))) continue;
            string id=def.Principal.UserId;
            if(String.IsNullOrEmpty(id)) throw new Exception("无法确认旧任务所属账户，已保留旧程序。");
            var sid=id.StartsWith("S-1-") ? new SecurityIdentifier(id) : (SecurityIdentifier)new NTAccount(id).Translate(typeof(SecurityIdentifier));
            if(!sid.Equals(User)) throw new Exception("其他账户仍在使用旧版 Dock，已保留旧程序。");
            tasks.Add(name);
        }
        foreach(string name in new[]{"topbar","reshell"}) {
            string path=Old(name);
            if(!File.Exists(path)) continue;
            if((File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0) throw new IOException("拒绝清理链接："+path);
            if(!tasks.Contains(name)) {
                string binary=Encoding.ASCII.GetString(File.ReadAllBytes(path));
                if(!binary.Contains("WinRust") || !binary.Contains("Shell_TrayWnd"))
                    throw new Exception("无法确认文件属于旧版 WinRust，已保留："+path);
            }
        }
        bool live=HasExplorerTray();
        if(live) {
            foreach(var p in Process.GetProcessesByName("reshell")) using(p) {
                if(p.SessionId!=Session || !Same(p.MainModule.FileName,Old("reshell"))) continue;
                p.Kill();
                if(!p.WaitForExit(5000)) throw new Exception("旧版 reshell 仍在运行。");
            }
            CloseDock(Old("topbar"));
        }
        foreach(string name in tasks) root.DeleteTask(name,0);
        foreach(string name in new[]{"topbar","reshell"}) RemoveProgram(Old(name));
        RemoveEmpty(Legacy);
        string tm=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"rtaskmgr");
        if(Directory.Exists(tm) && !File.Exists(Path.Combine(tm,"rtaskmgr-win32.exe"))) {
            CheckDirectory(tm);
            RemoveProgram(Path.Combine(tm,"rs-du.exe"));
            RemoveEmpty(tm);
        }
        return NeedsRestart ? 11 : live ? 0 : SwitchAtSignIn;
    }
    [DllImport("advapi32.dll")] static extern bool OpenProcessToken(IntPtr p,uint access,out IntPtr token);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);

    static bool IsDockBuild(string path) {
        FileVersionInfo v=FileVersionInfo.GetVersionInfo(path);
        Version version;
        return v.ProductName=="WinRust Dock" && v.FileDescription=="WinRust Dock"
            && String.Equals(v.OriginalFilename,"topbar.exe",StringComparison.OrdinalIgnoreCase)
            && Version.TryParse(v.ProductVersion,out version)
            && version<=typeof(SwitchDock).Assembly.GetName().Version;
    }

    // A portable build can own the single-instance mutex even after the
    // installed files are updated. Never terminate or delete a portable copy.
    static void ExitPortableDock() {
        IntPtr h=FindWindow("topbar","topbar");
        int pid=Owner(h);
        if(pid==0 || !HasExplorerTray()) return;
        try {
            using(var current=Process.GetProcessById(pid)) {
                if(current.SessionId!=Session) return;
                string path=current.MainModule.FileName;
                if(Same(path,Dock) || Same(path,Old("topbar")) || !IsDockBuild(path)) return;
                IntPtr token;
                if(!OpenProcessToken(current.Handle,8,out token)) return;
                try {
                    using(var identity=new WindowsIdentity(token))
                        if(!User.Equals(identity.User)) return;
                } finally { CloseHandle(token); }
                if(Owner(h)!=pid || current.HasExited) return;
                if(!PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero) || !current.WaitForExit(12000))
                    throw new Exception("旧版便携 Dock 未退出。请右键退出旧 Dock 后重新运行此安装包。");
            }
        } catch(ArgumentException) {} catch(InvalidOperationException) {}
        catch(System.ComponentModel.Win32Exception) {} catch(IOException) {}
    }

    static bool SameContents(string first,string second) {
        using(var a=File.OpenRead(first))
        using(var b=File.OpenRead(second)) {
            if(a.Length!=b.Length) return false;
            var x=new byte[32768];
            var y=new byte[x.Length];
            for(int n;(n=a.Read(x,0,x.Length))>0;) {
                int got=0;
                while(got<n) {
                    int read=b.Read(y,got,n-got);
                    if(read==0) return false;
                    got+=read;
                }
                for(int i=0;i<n;i++) if(x[i]!=y[i]) return false;
            }
            return b.ReadByte()==-1;
        }
    }

    static void ExtractDock(string temp) {
        using(var payload=typeof(SwitchDock).Assembly.GetManifestResourceStream("PureDock.gz"))
        using(var src=new System.IO.Compression.GZipStream(payload,System.IO.Compression.CompressionMode.Decompress))
        using(var dst=new FileStream(temp,FileMode.CreateNew,FileAccess.Write)) src.CopyTo(dst);
    }

    static bool Install(bool interactive) {
        bool deferred=false;
        Directory.CreateDirectory(Home);
        string temp=Path.Combine(Home,Guid.NewGuid().ToString("N")+".tmp");
        try {
            ExtractDock(temp);
            bool samePayload=File.Exists(Dock) && SameContents(temp,Dock);
            if(samePayload) {
                var active=FindWindow("topbar",null);
                if(active!=IntPtr.Zero && !Ready(active,Owner(active))) CloseDock(Dock);
            } else {
                if(File.Exists(Dock)) {
                    CloseDock(Dock);
                    // The crash guard shares the executable until the previous
                    // Dock exits and the native taskbar is visible again.
                    for(int attempt=0;;attempt++) {
                        try { File.Replace(temp,Dock,null); break; }
                        catch(IOException) { if(attempt>=30) throw; }
                        catch(UnauthorizedAccessException) { if(attempt>=30) throw; }
                        Thread.Sleep(100);
                    }
                } else File.Move(temp,Dock);
            }
            if(File.Exists(Old("topbar")) || File.Exists(Old("reshell"))) {
                var info=new ProcessStartInfo(Application.ExecutablePath,"--retire "+User.Value);
                info.Verb="runas"; info.UseShellExecute=true;
                using(var worker=Process.Start(info)) {
                    worker.WaitForExit();
                    if(worker.ExitCode==11) { NeedsRestart=true; deferred=true; }
                    else if(worker.ExitCode==SwitchAtSignIn) deferred=true;
                    else if(worker.ExitCode!=0) throw new Exception("旧版卸载未完成，请检查管理员授权和文件占用。");
                }
            }
            if(interactive && !deferred) ExitPortableDock();
            IntPtr existing=FindWindow("topbar",null);
            bool startNow=existing==IntPtr.Zero;
            using(var run=Registry.CurrentUser.CreateSubKey(Run)) {
                foreach(string name in new[]{"topbar","reshell"}) {
                    string path=run.GetValue(name) as string;
                    if(path!=null && Same(path,Old(name))) run.DeleteValue(name,false);
                }
                run.SetValue("WinRustPureDock","\""+Dock+"\"");
            }
            InstallShortcuts();
            try { CleanProfiles(); }
            catch(Exception e) { MessageBox.Show("旧版 PowerShell 配置未完全清理："+e.Message,Title); }
            if(!startNow) {
                if(deferred) return false;
                try {
                    using(var current=Process.GetProcessById(Owner(existing)))
                        if(Same(current.MainModule.FileName,Dock) && Ready(existing,current.Id) && !current.HasExited) return true;
                } catch(ArgumentException) {} catch(InvalidOperationException) {}
                catch(System.ComponentModel.Win32Exception) {}
                throw new Exception("文件已更新，但仍有其他 Dock 在运行。请退出旧 Dock 后重新运行本安装包。");
            }
            var start=new ProcessStartInfo(Dock){UseShellExecute=false,WorkingDirectory=Home};
            using(var p=Process.Start(start)) {
                bool ready=false;
                for(int i=0;i<100 && !p.HasExited;i++) {
                    IntPtr h=FindWindow("topbar",null);
                    if(Ready(h,p.Id)){ready=true;break;}
                    Thread.Sleep(100);
                }
                if(!ready) throw new Exception("未检测到新 Dock 窗口，请重新运行切换工具。");
            }
            return true;
        } finally { if(File.Exists(temp)) File.Delete(temp); }
    }
    [STAThread] static int Main(string[] args) {
        bool unattended=args.Length==1 && args[0]=="--install";
        try {
            if(args.Length==2 && args[0]=="--repair-search") {
                if(User.Value!=args[1]) throw new Exception("请使用当前账户授权，已跳过旧版搜索恢复。");
                return RepairSearchElevated();
            }
            if(args.Length==2 && args[0]=="--retire") {
                if(User.Value!=args[1]) throw new Exception("请使用当前登录账户授权，未修改其他账户。");
                return RetireLegacy();
            }
            if(!unattended && MessageBox.Show("安装纯 Dock，在桌面和开始菜单创建 WinRust Dock 快捷方式，并开启登录启动。会请求退出当前账户正在运行的旧版 WinRust 便携 Dock，保留其文件。运行时默认隐藏 Windows 任务栏，退出后恢复。性能监视器默认自动测温，可能请求管理员授权临时加载 HAWK 驱动。取消授权不影响 Dock 其他功能。同时卸载标准安装的旧版 topbar 和 reshell，删除对应任务、程序和旧版 PowerShell 配置块。若检测到旧版搜索拦截，将另行询问是否恢复。保留个人设置及其他组件。若文件被占用，重启后完成清理。继续吗？",Title,MessageBoxButtons.YesNo,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2)!=DialogResult.Yes) return 2;
            bool started=Install(!unattended);
            if(!unattended) OfferSearchRepair();
            if(ShortcutWarnings.Count>0) {
                string warning="部分 WinRust Dock 快捷方式未能创建：\n"+String.Join("\n",ShortcutWarnings.ToArray())+"\n仍可按 Win + R 运行 "+Dock;
                if(unattended) {
                    try { File.WriteAllText(Path.Combine(Path.GetTempPath(),"WinRust-Dock-shortcut-warning.txt"),warning); }
                    catch(IOException) {} catch(UnauthorizedAccessException) {}
                } else MessageBox.Show(warning,Title,MessageBoxButtons.OK,MessageBoxIcon.Warning);
            }
            if(!unattended && NeedsRestart)
                MessageBox.Show("旧版文件仍在使用。请保存工作后重启电脑，完成更新。",Title);
            else if(!unattended && !started)
                MessageBox.Show("当前 Dock 仍在运行。请保存工作后注销并重新登录，新版将自动启动。",Title);
            return 0;
        } catch(Exception e) {
            if(unattended) File.WriteAllText(Path.Combine(Path.GetTempPath(),"WinRust-Dock-setup-error.txt"),e.ToString());
            else MessageBox.Show(e.Message,Title,MessageBoxButtons.OK,MessageBoxIcon.Warning);
            return 1;
        }
    }
}
