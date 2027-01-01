using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.IO.MemoryMappedFiles;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Threading;
using Microsoft.Win32.SafeHandles;

[assembly: AssemblyTitle("WinRust Dock CPU Sensor")]
[assembly: AssemblyProduct("WinRust Dock")]
[assembly: AssemblyVersion("1.2.8.0")]
[assembly: AssemblyFileVersion("1.2.8.0")]

internal static class CpuSensor
{
    // Keep the privileged surface small. Only a random session ID and the
    // lifetime of the requesting process cross this boundary. No file paths,
    // commands, driver parameters or arbitrary library names are accepted.
    [DllImport("kernel32.dll")]
    private static extern bool SetDefaultDllDirectories(uint flags);
    [DllImport("kernel32.dll")]
    private static extern SafeWaitHandle OpenProcess(uint access, bool inherit, int pid);

    // Assembly.Load(byte[]) does not populate the normal load context.
    // Share one driver assembly (and thus one diagnostic store) with LHM.
    private static readonly Dictionary<string, Assembly> Loaded = new Dictionary<string, Assembly>();
    private static Assembly Embedded(string name)
    {
        Assembly assembly;
        lock (Loaded)
        {
            if (Loaded.TryGetValue(name, out assembly)) return assembly;
        }
        using (Stream resource = typeof(CpuSensor).Assembly.GetManifestResourceStream(name + ".dll.gz"))
        {
            if (resource == null) return null;
            using (var compressed = new GZipStream(resource, CompressionMode.Decompress))
            using (var dll = new MemoryStream())
            {
                compressed.CopyTo(dll);
                var candidate = Assembly.Load(dll.ToArray());
                lock (Loaded)
                {
                    if (Loaded.TryGetValue(name, out assembly)) return assembly;
                    return Loaded[name] = candidate;
                }
            }
        }
    }

    private static Type Engine()
    {
        AppDomain.CurrentDomain.AssemblyResolve += (sender, e) => Embedded(new AssemblyName(e.Name).Name);
        return Embedded("WinRust.CpuEngine").GetType("CpuEngine", true);
    }

    // Sleeping on both handles avoids polling while hidden. A crashed Dock
    // also releases the driver, even if the monitor was paused.
    private static int Serve(WaitHandle parent, EventWaitHandle request, MemoryMappedViewAccessor view, Func<long> sample)
    {
        var signals = new WaitHandle[] { parent, request };
        var elapsed = Stopwatch.StartNew();
        int misses = 0;
        bool first = true;
        while (WaitHandle.WaitAny(signals) == 1 && view.ReadInt32(0) == 1)
        {
            if (!first && elapsed.ElapsedMilliseconds < 1500) continue;
            first = false;
            elapsed.Restart();
            long values = sample();
            uint temperature = (uint)values;
            uint power = (uint)(values >> 32);
            long stamp = (long)Environment.TickCount << 32;
            // Each aligned 64-bit packet has its own timestamp and validity.
            view.Write(8, stamp | temperature);
            view.Write(16, stamp | power);
            if (temperature > 0 || power > 0) misses = 0;
            else if (++misses >= 3) return 3;
        }
        return 0;
    }

    private static int Main(string[] args)
    {
        try
        {
            if (!Environment.Is64BitProcess || !SetDefaultDllDirectories(0x800)) return 4;
            Environment.CurrentDirectory = Environment.SystemDirectory;
            if (args.Length == 1 && args[0] == "--self-test")
            {
                var type = Engine();
                // Resolve the actual driver assembly without loading a driver.
                Assembly.Load("BlackSharp.Driver").GetType("BlackSharp.Driver.Devices.DriverDevice", true);
                return (int)type.GetMethod("SelfTest").Invoke(null, null);
            }
            int pid;
            Guid id;
            if (args.Length != 2 || !int.TryParse(args[0], out pid) || pid <= 0 ||
                !Guid.TryParseExact(args[1], "N", out id)) return 1;
            string name = @"Local\WinRust.Cpu.v1." + pid + "." + id.ToString("N");
            using (var parent = new ManualResetEvent(false))
            using (var request = EventWaitHandle.OpenExisting(name + ".tick", System.Security.AccessControl.EventWaitHandleRights.Synchronize))
            using (var data = MemoryMappedFile.OpenExisting(name, MemoryMappedFileRights.ReadWrite))
            using (var view = data.CreateViewAccessor(0, 24, MemoryMappedFileAccess.ReadWrite))
            {
                parent.SafeWaitHandle = OpenProcess(0x00100000, false, pid); // SYNCHRONIZE only
                if (parent.SafeWaitHandle.IsInvalid || parent.WaitOne(0) || view.ReadInt32(0) != 1) return 1;
#if TEST_TRANSPORT
                // Compiled only into the test harness, never into a Dock payload.
                return Serve(parent, request, view, () => ((long)6525 << 32) | 5175);
#else
                using (var identity = WindowsIdentity.GetCurrent())
                    if (!new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator)) return 2;
                Func<Func<long>, int> run = sample => Serve(parent, request, view, sample);
                return (int)Engine().GetMethod("Run").Invoke(null, new object[] { run });
#endif
            }
        }
        catch (Exception) { return 4; }
    }
}
