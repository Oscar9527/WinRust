// Standalone, passive Windows search diagnostic. No hooks or shell changes.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Diagnostics.Eventing.Reader;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32;

class SearchCheck {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out int pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int id, out int value, int size);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls,string title);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
    [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)]
    struct OsVersion {
        public int size,major,minor,build,platform;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=128)] public string servicePack;
    }
    [DllImport("ntdll.dll",CharSet=CharSet.Unicode)] static extern int RtlGetVersion(ref OsVersion version);
    static readonly string[] Hosts={"SearchHost","SearchApp","StartMenuExperienceHost"};
    static readonly int Session=Process.GetCurrentProcess().SessionId;

    static string Category(string name) {
        if(String.Equals(name,"StartMenuExperienceHost",StringComparison.OrdinalIgnoreCase)) return "开始菜单";
        if(String.Equals(name,"SearchHost",StringComparison.OrdinalIgnoreCase) || String.Equals(name,"SearchApp",StringComparison.OrdinalIgnoreCase)) return "搜索";
        if(String.Equals(name,"explorer",StringComparison.OrdinalIgnoreCase)) return "资源管理器";
        if(String.Equals(name,"topbar",StringComparison.OrdinalIgnoreCase)) return "Dock";
        return "其他";
    }
    static string Foreground() {
        IntPtr h=GetForegroundWindow();
        if(h==IntPtr.Zero) return "无前台";
        int pid; GetWindowThreadProcessId(h,out pid);
        try {
            using(var p=Process.GetProcessById(pid)) {
                string category=Category(p.ProcessName);
                int cloaked;
                if((category=="开始菜单" || category=="搜索") &&
                   (!IsWindowVisible(h) || (DwmGetWindowAttribute(h,14,out cloaked,4)==0 && cloaked!=0)))
                    return category+"宿主已隐藏";
                return category;
            }
        } catch(ArgumentException) {} catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) {}
        return "其他";
    }
    static string Tray() {
        IntPtr h=IntPtr.Zero;
        bool found=false;
        for(int i=0;i<64;i++) {
            h=FindWindowEx(IntPtr.Zero,h,"Shell_TrayWnd",null);
            if(h==IntPtr.Zero) break;
            int pid; GetWindowThreadProcessId(h,out pid);
            try {
                using(var p=Process.GetProcessById(pid)) {
                    if(p.SessionId!=Session || Category(p.ProcessName)!="资源管理器") continue;
                    found=true;
                    if(IsWindowVisible(h)) return "可见";
                }
            } catch(ArgumentException) {} catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) {}
        }
        return found ? "隐藏" : "未检测到";
    }
    static string Dock() {
        IntPtr window=FindWindow("topbar",null);
        if(window==IntPtr.Zero) return "未检测到";
        int pid; GetWindowThreadProcessId(window,out pid);
        try {
            using(var p=Process.GetProcessById(pid)) {
                if(p.SessionId!=Session || Category(p.ProcessName)!="Dock") return "未检测到";
                string version=FileVersionInfo.GetVersionInfo(p.MainModule.FileName).ProductVersion;
                Version parsed;
                return "运行 "+(Version.TryParse(version,out parsed) ? parsed.ToString() : "版本未知");
            }
        } catch(ArgumentException) {} catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) {}
        return "版本未知";
    }
    static string YesNo(bool value) { return value ? "是" : "否"; }
    static bool KnownBlock(object value) {
        return String.Equals(value as string,"cmd.exe /c exit",StringComparison.Ordinal);
    }
    static string RegistryCheck(string subkey,string valueName,Func<object,bool> test) {
        try {
            using(var root=RegistryKey.OpenBaseKey(RegistryHive.LocalMachine,RegistryView.Registry64))
            using(var key=root.OpenSubKey(subkey,false))
                return YesNo(key!=null && test(key.GetValue(valueName,null,RegistryValueOptions.DoNotExpandEnvironmentNames)));
        } catch(Exception) { return "无法读取"; }
    }
    static string LegacyLauncher() {
        string expected=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"rs-search","rs-launcher.exe");
        bool unknown=false;
        foreach(var p in Process.GetProcessesByName("rs-launcher")) using(p) {
            try {
                if(p.SessionId==Session && String.Equals(p.MainModule.FileName,expected,StringComparison.OrdinalIgnoreCase)) return "是";
            } catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) { unknown=true; }
        }
        return unknown ? "无法确认" : "否";
    }
    static void LegacySummary(List<string> lines) {
        lines.Add("旧版搜索设置（只读）");
        lines.Add("已知 SearchHost 阻止设置 "+RegistryCheck(
            @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\SearchHost.exe","Debugger",KnownBlock));
        string journal=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"WinRust","journal","rust-search.txt");
        lines.Add("旧版搜索记录文件存在 "+YesNo(File.Exists(journal)));
        lines.Add("Windows Search 服务启动类型为禁用 "+RegistryCheck(
            @"SYSTEM\CurrentControlSet\Services\WSearch","Start",delegate(object v) { return v is int && (int)v==4; }));
        lines.Add("旧版搜索启动程序在当前会话运行 "+LegacyLauncher());
    }
    static SortedSet<int> HostIds(string name) {
        var ids=new SortedSet<int>();
        foreach(var p in Process.GetProcessesByName(name)) using(p) {
            try { if(p.SessionId==Session) ids.Add(p.Id); }
            catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) {}
        }
        return ids;
    }
    // IDs are used only in memory to distinguish process lifetime from focus.
    static string Lifetime(SortedSet<int> before,SortedSet<int> after) {
        if(before==null) return "初始数量 "+after.Count;
        int added=0,removed=0;
        foreach(int id in after) if(!before.Contains(id)) added++;
        foreach(int id in before) if(!after.Contains(id)) removed++;
        if(added==0 && removed==0) return null;
        return String.Format("新增 {0}，结束 {1}，现有 {2}",added,removed,after.Count);
    }
    static string Build() {
        var v=new OsVersion(); v.size=Marshal.SizeOf(typeof(OsVersion));
        return RtlGetVersion(ref v)==0 ? String.Format("{0}.{1}.{2}",v.major,v.minor,v.build) : "未知";
    }
    static string RecentError() {
        try {
            var query=new EventLogQuery("Application",PathType.LogName,
                "*[System[Provider[@Name='Application Error'] and EventID=1000 and TimeCreated[timediff(@SystemTime) <= 86400000]]]");
            query.ReverseDirection=true;
            using(var reader=new EventLogReader(query)) {
                for(int i=0;i<200;i++) using(var record=reader.ReadEvent()) {
                    if(record==null) break;
                    if(record.Properties.Count==0 || !record.TimeCreated.HasValue) continue;
                    string app=record.Properties[0].Value as string;
                    foreach(string host in Hosts) {
                        if(host=="SearchApp") continue;
                        if(!String.Equals(app,host+".exe",StringComparison.OrdinalIgnoreCase)) continue;
                        double hours=Math.Max(0,(DateTime.Now-record.TimeCreated.Value).TotalHours);
                        return String.Format("{0}，约 {1:F1} 小时前",host,hours);
                    }
                }
            }
            return "最近 24 小时抽查未找到匹配记录";
        } catch(Exception) { return "事件日志不可读取"; }
    }
    static string Line(long ms,string text) { return String.Format("+{0:F1} 秒  {1}",ms/1000.0,text); }
    static void WriteReport(string path,List<string> lines) {
        using(var writer=new StreamWriter(new FileStream(path,FileMode.CreateNew,FileAccess.Write,FileShare.Read),new UTF8Encoding(true)))
            foreach(string line in lines) writer.WriteLine(line);
    }
    static int SelfTest() {
        if(!KnownBlock("cmd.exe /c exit") || KnownBlock("cmd.exe /c exit /b") || KnownBlock(null)) return 1;
        if(Category("SearchHost")!="搜索" || Category("SearchApp")!="搜索" ||
           Category("StartMenuExperienceHost")!="开始菜单" || Category("explorer")!="资源管理器" ||
           Category("topbar")!="Dock" || Category("unknown")!="其他") return 2;
        var a=new SortedSet<int>(new[]{1,2});
        var b=new SortedSet<int>(new[]{2,3});
        if(Lifetime(a,a)!=null || Lifetime(a,b)!="新增 1，结束 1，现有 2") return 3;
        string folder=Path.Combine(Path.GetTempPath(),"WinRustSearchCheckTest-"+Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(folder);
        try {
            string path=Path.Combine(folder,"report.txt");
            var lines=new List<string>{Line(1200,"搜索"),Lifetime(a,b)};
            WriteReport(path,lines);
            if(File.ReadAllText(path,Encoding.UTF8).IndexOf("搜索",StringComparison.Ordinal)<0) return 4;
            File.Delete(path);
        } finally { Directory.Delete(folder); }
        Console.WriteLine("自检通过：类别、进程变化、中文报告写入。");
        return 0;
    }
    static int Main(string[] args) {
        Console.OutputEncoding=new UTF8Encoding(false);
        try {
            if(args.Length==1 && args[0]=="--self-test") return SelfTest();
            if(args.Length!=0) { Console.Error.WriteLine("用法：WinRust-SearchCheck.exe [--self-test]"); return 2; }
            Console.WriteLine("WinRust 搜索检测 · 约 40 秒，只读且不上传。");
            Console.WriteLine("请单按 Win，再点开始菜单顶部的“搜索应用、设置和文档”。观察面板是否立即关闭。");
            Console.WriteLine("可重复尝试。按 Enter 提前结束。检测期间无需输入搜索内容。");
            var lines=new List<string>();
            lines.Add("WinRust 搜索检测");
            lines.Add("系统版本 "+Build());
            int summaryStart=lines.Count;
            LegacySummary(lines);
            for(int i=summaryStart;i<lines.Count;i++) Console.WriteLine(lines[i]);
            lines.Add("仅记录前台类别、托盘可见性和进程数量变化。时间为检测开始后的相对时间。");
            lines.Add("前台变化不能证明崩溃。进程变化也可能来自正常退出或重新启动。");
            var previous=new Dictionary<string,SortedSet<int>>();
            string lastState=null;
            var timer=Stopwatch.StartNew();
            while(timer.ElapsedMilliseconds<40000) {
                string state="前台 "+Foreground()+"；原生任务栏 "+Tray()+"；Dock "+Dock();
                long ms=timer.ElapsedMilliseconds;
                if(state!=lastState) { lines.Add(Line(ms,state)); lastState=state; }
                foreach(string host in Hosts) {
                    SortedSet<int> old;
                    previous.TryGetValue(host,out old);
                    var current=HostIds(host);
                    string change=Lifetime(old,current);
                    if(change!=null) lines.Add(Line(ms,host+" "+change));
                    previous[host]=current;
                }
                try {
                    if(Console.KeyAvailable && Console.ReadKey(true).Key==ConsoleKey.Enter) break;
                } catch(InvalidOperationException) {}
                Thread.Sleep(200);
            }
            lines.Add("最近应用程序错误 1000 "+RecentError());
            lines.Add("检测结束。短于采样间隔的变化可能遗漏。");
            string name="WinRust-SearchCheck-"+DateTime.Now.ToString("yyyyMMdd-HHmmss")+"-"+Guid.NewGuid().ToString("N").Substring(0,6)+".txt";
            string desktop=Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            string path;
            try {
                if(String.IsNullOrWhiteSpace(desktop) || !Path.IsPathRooted(desktop)) throw new IOException("无法获取桌面目录");
                path=Path.Combine(desktop,name);
                WriteReport(path,lines);
            } catch(IOException) {
                path=Path.Combine(Path.GetTempPath(),name);
                WriteReport(path,lines);
                Console.WriteLine("桌面不可写，报告已保存到临时目录。");
            } catch(UnauthorizedAccessException) {
                path=Path.Combine(Path.GetTempPath(),name);
                WriteReport(path,lines);
                Console.WriteLine("桌面不可写，报告已保存到临时目录。");
            }
            Console.WriteLine("报告位置 "+path);
            Console.WriteLine("按 Enter 关闭。");
            Console.ReadLine();
            return 0;
        } catch(Exception e) {
            Console.Error.WriteLine("检测未完成 "+e.Message);
            if(args.Length==0) Console.ReadLine();
            return 1;
        }
    }
}
