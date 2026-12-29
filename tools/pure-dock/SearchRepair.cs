// In older WinRust distributions rust-search ran independently of topbar.
// Removing the Dock did not undo its SearchHost block or stop its live guard.
using Microsoft.Win32;
using System;
using System.Diagnostics;
using System.IO;
using System.Security.Principal;
using System.Windows.Forms;

static partial class SwitchDock {
    const string SearchImage = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\SearchHost.exe";
    const string SearchService = @"SYSTEM\CurrentControlSet\Services\WSearch";
    const string OldSearch = @"SOFTWARE\plugin-launcher\rust-search";
    const string BlockValue = "cmd.exe /c exit";
    const string JournalPrefix = @"reg|HKLM\"+SearchImage+"|Debugger|";
    const string ServicePrefix = "svc|WSearch|";
    static readonly string Programs = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
    static readonly string SearchJournal = Path.Combine(Programs,@"WinRust\journal\rust-search.txt");
    static readonly string OldLauncher = Path.Combine(Programs,@"rs-search\rs-launcher.exe");

    // null means leave everything alone. An empty mode means unblock only.
    // Never replay arbitrary registry data or commands from the old journal.
    static string PlanSearchRepair(bool exactBlock, string[] journal, int? oldStart,
                                  bool delayed, bool disabled) {
        if(!exactBlock) return null;
        string mode=null;
        if(journal!=null) {
            bool recorded=false;
            foreach(string line in journal) {
                if(line.StartsWith(JournalPrefix,StringComparison.OrdinalIgnoreCase)) {
                    if(recorded || line.Substring(JournalPrefix.Length)!="-") return null;
                    recorded=true;
                } else if(line.StartsWith(ServicePrefix,StringComparison.OrdinalIgnoreCase)) {
                    if(mode!=null) return null;
                    mode=line.Substring(ServicePrefix.Length);
                }
            }
            if(!recorded) return null;
        } else {
            // Pre-journal installations kept the original service mode in HKLM.
            if(oldStart==2) mode=delayed ? "delayed-auto" : "auto";
            else if(oldStart==3) mode="demand";
            else if(oldStart!=4) return null;
        }
        if(disabled && (mode=="delayed-auto" || mode=="auto" || mode=="demand")) return mode;
        return "";
    }

    static bool MatchesLegacyBlock(object value, RegistryValueKind kind) {
        return kind==RegistryValueKind.String && (value as string)==BlockValue;
    }

    static bool HasLegacyBlock(RegistryKey key) {
        if(key==null) return false;
        object value=key.GetValue("Debugger",null,RegistryValueOptions.DoNotExpandEnvironmentNames);
        return value!=null && MatchesLegacyBlock(value,key.GetValueKind("Debugger"));
    }

    static string ReadSearchPlan() {
        using(var image=Registry.LocalMachine.OpenSubKey(SearchImage)) {
            if(!HasLegacyBlock(image)) return null;
        }
        string[] lines=null;
        if(File.Exists(SearchJournal)) {
            CheckDirectory(Path.Combine(Programs,"WinRust"));
            CheckDirectory(Path.GetDirectoryName(SearchJournal));
            var info=new FileInfo(SearchJournal);
            if((info.Attributes&FileAttributes.ReparsePoint)!=0 || info.Length>65536) return null;
            lines=File.ReadAllLines(SearchJournal);
        }
        using(var old=Registry.LocalMachine.OpenSubKey(OldSearch))
        using(var svc=Registry.LocalMachine.OpenSubKey(SearchService)) {
            return PlanSearchRepair(true,lines,old==null ? null : old.GetValue("WSearchStart") as int?,
                old!=null && (old.GetValue("WSearchDelayed") as int?)==1,
                svc!=null && (svc.GetValue("Start") as int?)==4);
        }
    }

    static bool SearchServiceCommand(string command) {
        var start=new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"sc.exe"),command) {
            UseShellExecute=false, CreateNoWindow=true, WorkingDirectory=Environment.SystemDirectory
        };
        using(var child=Process.Start(start)) return child.WaitForExit(12000) && child.ExitCode==0;
    }

    // The guard reads the block only once at startup. Its hidden main
    // window accepts WM_CLOSE. Never terminate an unrelated process or
    // remove the Alt+Space startup entry, plugin files or search indexes.
    static bool CloseLegacySearchGuard() {
        IntPtr w=IntPtr.Zero;
        for(int i=0;i<32;i++) {
            w=FindWindowEx(IntPtr.Zero,w,"rs_launcher",null);
            if(w==IntPtr.Zero) return true;
            int pid=Owner(w);
            if(pid==0) continue;
            try {
                using(var p=Process.GetProcessById(pid)) {
                    if(p.SessionId!=Session || !Same(p.MainModule.FileName,OldLauncher)) continue;
                    IntPtr token;
                    if(!OpenProcessToken(p.Handle,8,out token)) return false;
                    try {
                        using(var identity=new WindowsIdentity(token))
                            if(!User.Equals(identity.User)) return false;
                    } finally { CloseHandle(token); }
                    if(Owner(w)!=pid || p.HasExited) continue;
                    if(!PostMessage(w,0x10,IntPtr.Zero,IntPtr.Zero) || !p.WaitForExit(3500)) return false;
                    w=IntPtr.Zero;
                }
            } catch(ArgumentException) {} catch(InvalidOperationException) {}
              catch(System.ComponentModel.Win32Exception) { return false; }
        }
        return false;
    }

    static void RemoveSearchBlock(RegistryKey image) {
        if(!HasLegacyBlock(image)) throw new IOException("搜索设置已改变，未移除拦截。");
        image.DeleteValue("Debugger",true);
        if(image.GetValue("Debugger")!=null) throw new IOException("无法验证搜索拦截是否已移除。");
    }

    static int RepairSearchElevated() {
        if(!new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator))
            throw new UnauthorizedAccessException("恢复 Windows 搜索需要管理员权限。");
        string mode=ReadSearchPlan();
        if(mode==null) return 0;
        string message="检测到旧版 WinRust 的 rust-search 仍在阻止开始菜单搜索。是否恢复 Windows 搜索？\n\n将解除旧版对 SearchHost 的拦截，并请求关闭本次登录中的旧版搜索启动器。";
        if(mode!="") message+="\n按旧版安装记录恢复 Windows Search 服务的启动方式。";
        message+="\n保留旧版文件和索引，不重启资源管理器。";
        if(MessageBox.Show(message,Title,MessageBoxButtons.YesNo,MessageBoxIcon.Question,
                           MessageBoxDefaultButton.Button1)!=DialogResult.Yes) return 2;

        if(mode!=ReadSearchPlan()) throw new IOException("搜索设置已改变，请重新检测。");
        using(var image=Registry.LocalMachine.OpenSubKey(SearchImage,true)) RemoveSearchBlock(image);
        bool stopped=CloseLegacySearchGuard();
        bool service=true;
        if(mode!="") {
            using(var svc=Registry.LocalMachine.OpenSubKey(SearchService)) {
                if(svc!=null && (svc.GetValue("Start") as int?)==4) {
                    service=SearchServiceCommand("config WSearch start= "+mode);
                    if(service && mode!="demand") service=SearchServiceCommand("start WSearch");
                }
            }
        }
        if(!stopped || !service) {
            string note="已解除旧版对搜索面板的拦截。";
            if(!stopped) note+="\n旧启动器仍可能在运行，请保存工作后注销并重新登录。";
            if(!service) note+="\nWindows Search 服务未能确认恢复，请在服务管理器中检查。";
            MessageBox.Show(note,Title,MessageBoxButtons.OK,MessageBoxIcon.Warning);
        }
        return 0;
    }

    static void OfferSearchRepair() {
        try {
            if(ReadSearchPlan()==null) return;
            if(new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator)) {
                RepairSearchElevated();
                return;
            }
            var start=new ProcessStartInfo(Application.ExecutablePath,"--repair-search "+User.Value) {
                UseShellExecute=true, Verb="runas"
            };
            using(var p=Process.Start(start)) p.WaitForExit();
        } catch(System.ComponentModel.Win32Exception e) {
            if(e.NativeErrorCode!=1223) MessageBox.Show("Windows 搜索恢复未完成。\n"+e.Message,Title);
        } catch(Exception e) { MessageBox.Show("Windows 搜索恢复未完成。\n"+e.Message,Title); }
    }
}
