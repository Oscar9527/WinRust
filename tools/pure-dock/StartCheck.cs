// Standalone, local-only diagnostic. No hooks, simulated input or window changes.
using System;
using System.Diagnostics;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;

class StartCheck {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
    static string target;
    static bool IsTarget(string name) {
        return String.Equals(name,target,StringComparison.OrdinalIgnoreCase);
    }

    static string Sample(out string identity) {
        IntPtr fg=GetForegroundWindow();
        int active;
        GetWindowThreadProcessId(fg,out active);
        string front=fg==IntPtr.Zero ? "无前台" : "其他窗口";
        bool dock=false;
        var ids=new List<int>();
        int windows=0, minimized=0;
        foreach(var p in Process.GetProcesses()) using(p) {
            try {
                string name=p.ProcessName;
                if(name=="topbar") dock=true;
                if(p.Id==active) {
                    if(IsTarget(name)) front="目标应用";
                    else if(name=="StartMenuExperienceHost") front="开始菜单";
                    else if(name=="SearchHost" || name=="SearchApp") front="搜索";
                    else if(name=="explorer") front="资源管理器或桌面";
                    else if(name=="topbar") front="Dock";
                }
                if(!IsTarget(name)) continue;
                ids.Add(p.Id);
                IntPtr w=p.MainWindowHandle;
                if(w!=IntPtr.Zero) {
                    windows++;
                    if(IsIconic(w)) minimized++;
                }
            } catch(InvalidOperationException) {} catch(System.ComponentModel.Win32Exception) {}
        }
        ids.Sort();
        identity=String.Join(",",ids);
        return String.Format("Dock={0} 前台={1} 目标进程={2} 有主窗口={3} 最小化={4}",
            dock?"运行":"未检测到",front,ids.Count,windows,minimized);
    }

    static int Main(string[] args) {
        try {
            if(args.Length==1 && args[0]=="--self-test") {
                using(var me=Process.GetCurrentProcess()) {
                    target=me.ProcessName;
                    string ids;
                    Console.WriteLine(Sample(out ids));
                    return Array.IndexOf(ids.Split(','),me.Id.ToString())>=0 ? 0 : 2;
                }
            }
            Console.WriteLine("开始菜单检测 · 只读，90 秒后自动停止。只记录窗口类别及指定进程的数量和状态，不上传。");
            Console.WriteLine("输入要测试的进程名，例如 ChatGPT.exe。直接回车测试记事本。");
            target=(Console.ReadLine()??"").Trim();
            if(target.EndsWith(".exe",StringComparison.OrdinalIgnoreCase)) target=target.Substring(0,target.Length-4);
            if(target.Length==0) target="notepad";
            string path=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                "WinRust-StartCheck-"+DateTime.Now.ToString("yyyyMMdd-HHmmss")+".txt");
            using(var file=new StreamWriter(new FileStream(path,FileMode.CreateNew,FileAccess.Write,FileShare.Read),System.Text.Encoding.UTF8)) {
                file.AutoFlush=true;
                file.WriteLine("每约 200 毫秒抽样一次，仅记录变化。短暂进程可能漏检，主窗口计数不含子窗口。");
                Console.WriteLine("请按 Win，点击要测试的应用。可重复测试。日志保存在桌面，关闭本窗口可提前停止。");
                string previous=null,lastIds=null;
                var timer=Stopwatch.StartNew();
                while(timer.Elapsed.TotalSeconds<90) {
                    string ids;
                    string state=Sample(out ids);
                    if(previous!=state || ids!=lastIds) {
                        string line=DateTime.Now.ToString("HH:mm:ss.fff")+"  "+state+
                            (lastIds!=null && lastIds!=ids ? " 目标进程集合变化" : "");
                        file.WriteLine(line);
                        Console.WriteLine(line);
                    }
                    previous=state;
                    lastIds=ids;
                    Thread.Sleep(200);
                }
                file.WriteLine("检测结束");
            }
            return 0;
        } catch(Exception e) {
            Console.Error.WriteLine("检测未完成 "+e.Message);
            Console.ReadLine();
            return 1;
        }
    }
}
