using System;
using System.Globalization;
using LibreHardwareMonitor.Hardware;
using LibreHardwareMonitor.KernelDriver;

// The only entry point to hardware monitoring. No configuration, paths, sensor
// names or hardware operations are supplied by the (non-elevated) client.
public static class CpuEngine
{
    private static readonly string[] CorePrefixes = {
        "CPU Core #", "Core #", "CPU Core ", "Core ", "P-Core #", "E-Core #"
    };

    private static int Rank(string name)
    {
        switch (name)
        {
            case "CPU Package":
            case "Core (Tdie)":
            case "CPU (Tdie)":
            case "Core (Tctl/Tdie)":
            case "CPU (Tctl/Tdie)": return 4;
            case "Core (Tctl)":
            case "CPU (Tctl)": return 3;
            case "Core Max": return 2;
            case "Core Average": return 1;
        }
        foreach (string prefix in CorePrefixes)
            if (name.StartsWith(prefix, StringComparison.Ordinal) &&
                uint.TryParse(name.Substring(prefix.Length), NumberStyles.None, CultureInfo.InvariantCulture, out _))
                return 2;
        return 0;
    }

    private static void Add(string name, float? value, ref int bestRank, ref float hottest)
    {
        if (!(value >= 1 && value <= 125)) return;
        int rank = Rank(name);
        if (rank > bestRank || (rank != 0 && rank == bestRank && value.Value > hottest))
        {
            bestRank = rank;
            hottest = value.Value;
        }
    }

    private static int Read(Computer computer)
    {
        float max = 0;
        foreach (IHardware chip in computer.Hardware)
        {
            if (chip.HardwareType != HardwareType.Cpu) continue;
            int rank = 0;
            float temperature = 0;
            try
            {
                chip.Update();
                foreach (ISensor sensor in chip.Sensors)
                {
                    if (sensor.SensorType == SensorType.Temperature)
                        Add(sensor.Name, sensor.Value, ref rank, ref temperature);
                    // The Dock keeps its own bounded history.
                    sensor.ClearValues();
                }
                max = Math.Max(max, temperature);
            }
            catch (Exception) { /* Other sockets can still be usable. */ }
        }
        return (int)Math.Round(max * 100);
    }

    public static int Run(Func<Func<int>, int> serve)
    {
        HardwareDriver.Kind = HardwareDriverKind.Hawk;
        var computer = new Computer { IsCpuEnabled = true };
        try
        {
            computer.Open();
            return serve(() => Read(computer));
        }
        finally
        {
            try { computer.Close(); }
            finally { HardwareDriver.Close(); }
        }
    }

    // Packaging test, including JIT and assembly resolution, without opening a
    // computer session or requesting elevation.
    public static int SelfTest()
    {
        // Resolve the reader's actual entry points without executing Open().
        foreach (string method in new[] { "Run", "Read" })
            System.Runtime.CompilerServices.RuntimeHelpers.PrepareMethod(
                typeof(CpuEngine).GetMethod(method, System.Reflection.BindingFlags.Static |
                    System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.NonPublic).MethodHandle);
        var computer = new Computer { IsCpuEnabled = true };
        if (!computer.IsCpuEnabled || computer.IsGpuEnabled || computer.IsStorageEnabled ||
            computer.IsMotherboardEnabled || computer.IsMemoryEnabled) return 10;
        int rank = 0;
        float temperature = 0;
        Add("P-Core #1", 70, ref rank, ref temperature);
        Add("E-Core #2", 71, ref rank, ref temperature);
        Add("CPU Core #1 Distance to TjMax", 90, ref rank, ref temperature);
        Add("Core Average", 99, ref rank, ref temperature);
        if (temperature != 71) return 11;
        Add("CPU Package", 50, ref rank, ref temperature);
        Add("CPU Package", float.NaN, ref rank, ref temperature);
        Add("CPU Package", null, ref rank, ref temperature);
        Add("CPU Package", 150, ref rank, ref temperature);
        if (temperature != 50) return 12;
        rank = 0;
        temperature = 0;
        Add("Core (Tctl)", 93, ref rank, ref temperature);
        Add("Core (Tdie)", 72, ref rank, ref temperature);
        if (temperature != 72 || Rank("Core (Tctl/Tdie)") != 4) return 13;
        return 0;
    }
}
