using System;
using System.Globalization;
using System.Linq.Expressions;
using System.Reflection;
using BlackSharp.Driver.Devices;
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
            case "CPU Cores": // Family 10h through 16h
            case "CPU Core":
            case "CCDs Max (Tdie)":
            case "Core Max": return 2;
            case "Core Average": return 1;
        }
        // Some systems expose only the individual CPU chiplet sensors.
        if (name.StartsWith("CCD", StringComparison.Ordinal) && name.EndsWith(" (Tdie)", StringComparison.Ordinal)
            && name.Length > 10 && uint.TryParse(name.Substring(3, name.Length - 10),
                NumberStyles.None, CultureInfo.InvariantCulture, out uint ccd) && ccd > 0)
            return 2;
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

    // LHM 0.9.7-pre821 names Intel's RAPL package "CPU Package" and
    // AMD Zen's energy-derived package "Package". Other power domains overlap.
    private static bool IsPackage(string name)
    {
        return name == "CPU Package" || name == "Package";
    }

    private static bool ValidPower(float? value)
    {
        return value >= 0.01f && value <= 2000f;
    }

    private static bool setterResolved;
    private static Action<ISensor> clearPackage;

    private static Action<ISensor> PackageClearer()
    {
        if (setterResolved) return clearPackage;
        setterResolved = true;
        try
        {
            Type type = typeof(ISensor).Assembly.GetType("LibreHardwareMonitor.Hardware.Sensor", true);
            PropertyInfo property = type.GetProperty("Value");
            if (property == null || !property.CanWrite) return null;
            var sensor = Expression.Parameter(typeof(ISensor), "sensor");
            var setter = Expression.Call(Expression.Convert(sensor, type), property.GetSetMethod(),
                Expression.Constant(null, typeof(float?)));
            clearPackage = Expression.Lambda<Action<ISensor>>(setter, sensor).Compile();
        }
        catch (Exception) { /* Unknown LHM implementation: power remains unavailable. */ }
        return clearPackage;
    }

    private static long Read(Computer computer)
    {
        float max = 0;
        double watts = 0;
        bool allPackages = true;
        int chips = 0;
        foreach (IHardware chip in computer.Hardware)
        {
            if (chip.HardwareType != HardwareType.Cpu) continue;
            chips++;
            int rank = 0;
            float temperature = 0;
            bool cleared = true;
            int packages = 0;
            try
            {
                // LHM retains Value when an MSR read fails. Clear the package
                // value before Update so only a value written in this pass is
                // accepted. The pinned LHM Sensor has a public Value setter
                // on its internal implementation, while ISensor is read-only.
                foreach (ISensor sensor in chip.Sensors)
                {
                    if (sensor.SensorType != SensorType.Power || !IsPackage(sensor.Name)) continue;
                    packages++;
                    try
                    {
                        Action<ISensor> clear = PackageClearer();
                        if (clear == null) cleared = false;
                        else clear(sensor);
                    }
                    catch (Exception) { cleared = false; }
                }
                chip.Update();
                float? package = null;
                foreach (ISensor sensor in chip.Sensors)
                {
                    if (sensor.SensorType == SensorType.Temperature)
                        Add(sensor.Name, sensor.Value, ref rank, ref temperature);
                    if (sensor.SensorType == SensorType.Power && IsPackage(sensor.Name))
                        package = sensor.Value;
                    // The Dock keeps its own bounded history.
                    sensor.ClearValues();
                }
                max = Math.Max(max, temperature);
                if (cleared && packages == 1 && ValidPower(package)) watts += package.Value;
                else allPackages = false;
            }
            catch (Exception) { allPackages = false; /* Other temperatures can still be usable. */ }
        }
        uint centiTemp = (uint)Math.Round(max * 100);
        uint centiWatts = allPackages && chips > 0 && watts >= 0.01 && watts <= 2000
            ? (uint)Math.Round(watts * 100) : 0;
        return ((long)centiWatts << 32) | centiTemp;
    }

    // Preserve only the numeric Windows driver error. No paths or event
    // logs cross into the Dock. Absent diagnostics do not imply a failure.
    private static int Failure(int other)
    {
        var last = DriverDevice.LastOpenDiagnostic;
        if (last == null || last.Succeeded || last.StartedUtc == default) return other;
        int error = last.NativeErrorCode.GetValueOrDefault();
        return 0x43500000 | (error > 0 && error <= ushort.MaxValue ? error : 0);
    }

    public static int Run(Func<Func<long>, int> serve)
    {
        HardwareDriver.Kind = HardwareDriverKind.Hawk;
        var computer = new Computer { IsCpuEnabled = true };
        try
        {
            computer.Open();
            int result = serve(() => Read(computer));
            return result == 3 ? Failure(result) : result;
        }
        catch (Exception) { return Failure(4); }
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
        if (Rank("CPU Cores") != 2 || Rank("CPU Core") != 2 || Rank("CCD16 (Tdie)") != 2 ||
            Rank("CCD0 (Tdie)") != 0 || Rank("CCDs Average (Tdie)") != 0) return 14;
        rank = 0;
        temperature = 0;
        Add("CCD1 (Tdie)", 48, ref rank, ref temperature);
        Add("CCD2 (Tdie)", 59, ref rank, ref temperature);
        if (temperature != 59) return 15;
        Add("Core (Tctl/Tdie)", 54, ref rank, ref temperature);
        Add("CCDs Max (Tdie)", 67, ref rank, ref temperature);
        if (temperature != 54 || Failure(3) != 3) return 16;
        if (!IsPackage("CPU Package") || !IsPackage("Package") || IsPackage("CPU Cores") ||
            IsPackage("CPU Platform") || IsPackage("CPU Graphics") || IsPackage("CPU Memory")) return 17;
        if (!ValidPower(0.01f) || !ValidPower(2000) || ValidPower(null) || ValidPower(0) ||
            ValidPower(float.NaN) || ValidPower(float.PositiveInfinity) || ValidPower(2001)) return 18;
        Action<ISensor> clear = PackageClearer();
        if (clear == null) return 19;
        // Exercise the pinned setter without constructing hardware or a driver.
        Type sensorType = typeof(ISensor).Assembly.GetType("LibreHardwareMonitor.Hardware.Sensor", true);
        var testSensor = (ISensor)System.Runtime.Serialization.FormatterServices.GetUninitializedObject(sensorType);
        sensorType.GetProperty("Value").SetValue(testSensor, 10f, null);
        if (testSensor.Value != 10f) return 20;
        clear(testSensor);
        if (testSensor.Value.HasValue) return 21;
        return 0;
    }
}
