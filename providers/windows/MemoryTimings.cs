// One read-only snapshot at helper startup. No client-supplied addresses,
// SMBus probing, firmware calls or tuning. Unsupported processors opt out.
using System.Runtime.Intrinsics.X86;
using LibreHardwareMonitor.PawnIo;

namespace Hogwatch.Sensors;

internal sealed record Timing(uint Channel, uint Cl, uint RcdRd, uint RcdWr, uint Rp,
    uint Ras, uint Rc, uint CommandRate, bool GearDown, uint RefreshInterval, uint RatioThirds);

internal static class MemoryTimings
{
    private static bool IsVermeer()
    {
        if (!X86Base.IsSupported)
            return false;
        var vendor = X86Base.CpuId(0, 0);
        // AuthenticAMD, Family 19h, Model 21h. Restrict this decoder to the
        // two DDR4 UMCs of this desktop family. Do not extrapolate to DDR5.
        return vendor.Ebx == 0x68747541 && vendor.Edx == 0x69746e65 && vendor.Ecx == 0x444d4163
            && (X86Base.CpuId(1, 0).Eax & 0x0fff0ff0) == 0x00a20f10;
    }

    public static Timing[] Read()
    {
        if (!IsVermeer())
            return [];
        try
        {
            // Serialize both SMN reads and the hardware library's normal polls
            // using the same OS mutex as LibreHardwareMonitor.Hardware.Mutexes.
            using var pci = new Mutex(false, @"Global\Access_PCI");
            bool held;
            try { held = pci.WaitOne(250); }
            catch (AbandonedMutexException) { held = true; }
            if (!held)
                return [];
            try
            {
                var reader = new AmdFamily17();
                try
                {
                    List<Timing> channels = [];
                    for (uint channel = 0; channel < 2; channel++)
                    {
                        uint offset = channel << 20;
                        uint chipSelects = reader.ReadSmn(offset | 0x50000) | reader.ReadSmn(offset | 0x50008);
                        if ((chipSelects & 1) == 0 || chipSelects == uint.MaxValue)
                            continue;
                        var timing = Decode(channel, reader.ReadSmn(offset | 0x50200),
                            reader.ReadSmn(offset | 0x50204), reader.ReadSmn(offset | 0x50208),
                            reader.ReadSmn(offset | 0x50230));
                        if (timing != null)
                            channels.Add(timing);
                    }
                    return channels.ToArray();
                }
                finally { reader.Close(); }
            }
            finally { pci.ReleaseMutex(); }
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // A denied, unavailable or incompatible module must not prevent
            // CPU temperatures and fan readings from reaching existing clients.
            return [];
        }
    }

    // UMC DDR4 timing fields, in cycles. See the published register map in
    // ZenStates-Core/Dictionaries/DDR4Dictionary.cs. The clock divisor is a
    // ratio, not a measured oscillator frequency or a module's SPD profile.
    internal static Timing? Decode(uint channel, uint config, uint primary, uint row, uint refresh)
    {
        var t = new Timing(channel, primary & 63, (primary >> 16) & 63, (primary >> 24) & 63,
            (row >> 16) & 63, (primary >> 8) & 127, row & 255,
            1 + ((config >> 10) & 1), (config & (1 << 11)) != 0, refresh & 65535, config & 127);
        return t.Channel < 2 && t.Cl is >= 4 and <= 62 && t.RcdRd is >= 4 and <= 62
            && t.RcdWr is >= 4 and <= 62 && t.Rp is >= 4 and <= 62 && t.Ras is >= 8 and <= 126
            && t.Rc >= t.Ras && t.Rc < 255 && t.RefreshInterval > 0 && t.RatioThirds is >= 12 and <= 120
            ? t : null;
    }
}
