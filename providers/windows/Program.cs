// This optional host has a single output: local, read-only hardware snapshots.
// It never accepts commands, process information, paths, settings, or plugin names.
using System.Diagnostics;
using System.IO.Pipes;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text.Json;
using System.Text.Json.Serialization;
using LibreHardwareMonitor.Hardware;

namespace Hogwatch.Sensors;

internal sealed record Channel(string Id, string Name, string Kind, float Value);
internal sealed record Snapshot(int Version, string Board, Channel[] Channels,
    Timing[] Timings, float[] CoreClocks);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
[JsonSerializable(typeof(Snapshot))]
internal partial class Protocol : JsonSerializerContext;

internal static class Program
{
    private const int MaxChannels = 128;
    private const int MaxBytes = 65536;
    private static readonly TimeSpan IdleTimeout = TimeSpan.FromSeconds(90);

    public static int Main(string[] args)
    {
        try
        {
#if DEBUG
            if (args is ["--interop-test"])
            {
                using var tester = WindowsIdentity.GetCurrent();
                using var expiry = new CancellationTokenSource(TimeSpan.FromSeconds(6));
                string testPipe = $"hogwatch.sensor-test.{Environment.ProcessId}";
                byte[] sample = Example();
                Serve(testPipe, tester.User!, () => sample, expiry.Token, 8);
                return 0;
            }
#endif
            if (args is ["--self-test"])
            {
                try
                {
                    return Check();
                }
                catch (OperationCanceledException)
                {
                    Console.Error.WriteLine("The local pipe did not answer in time.");
                    return 1;
                }
            }
            if (args is ["--help"] or ["-h"])
            {
                Console.WriteLine("hogwatch-sensors [--once | --self-test]");
                Console.WriteLine("On-demand CPU power, temperatures and fan telemetry for Hogwatch.");
                Console.WriteLine("Run as administrator with PawnIO installed. Ctrl+C stops the session.");
                return 0;
            }
#if DEBUG
            // Exercise the real read-only snapshot beside a running helper.
            // A PID-scoped, one-client pipe avoids replacing its endpoint.
            bool probe = args is ["--probe-hardware"];
            if (probe)
                args = ["--once"];
#endif
            if (args is not ([] or ["--once"]))
            {
                Console.Error.WriteLine("Unknown arguments. Use --help.");
                return 2;
            }

            using var identity = WindowsIdentity.GetCurrent();
            if (!new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator))
            {
                Console.Error.WriteLine("Use Run as administrator on hogwatch-sensors.exe only.");
                Console.Error.WriteLine("Keep hogwatch and hogwatch-tui running as your normal user.");
                return 3;
            }

            using var stop = new CancellationTokenSource();
            Console.CancelKeyPress += (_, e) =>
            {
                e.Cancel = true;
                stop.Cancel();
            };

            // Default in-memory settings leave every fan control undefined.
            // Do not read the user's monitoring profiles or instantiate other hardware groups.
            var computer = new Computer { IsCpuEnabled = true, IsMotherboardEnabled = true };
#if DEBUG
            if (probe)
                computer.IsMotherboardEnabled = false;
#endif
            try
            {
                Console.Error.WriteLine("Reading CPU power, motherboard and cooling sensors…");
                computer.Open();
                var sampler = new Sampler(computer, allowRetry: args.Length == 0);
                byte[] data = sampler.Read();
#if DEBUG
                if (probe)
                {
                    using var expiry = new CancellationTokenSource(TimeSpan.FromSeconds(20));
                    Serve($"hogwatch.probe.{Environment.ProcessId}", identity.User!, () => data, expiry.Token, 1);
                    return 0;
                }
#endif
                if (args is ["--once"])
                {
                    using var output = Console.OpenStandardOutput();
                    output.Write(data);
                    return 0;
                }

                if (sampler.Count == 0)
                    Console.Error.WriteLine("No channels yet. Check that PawnIO is installed and the board is supported.");
                Console.Error.WriteLine($"Hogwatch sensors   ·   {sampler.Count} readings   ·   read only");
                Console.Error.WriteLine("Open Hogwatch. Ctrl+C exits. Closes after 90 seconds without a reader.");
                using var process = Process.GetCurrentProcess();
                string name = $"hogwatch.sensors.v1.{process.SessionId}";
                Serve(name, identity.User!, sampler.Read, stop.Token);
                return 0;
            }
            finally
            {
                computer.Close();
            }
        }
        catch (OperationCanceledException)
        {
            return 0;
        }
        catch (Exception error)
        {
#if DEBUG
            Console.Error.WriteLine(error);
#endif
            Console.Error.WriteLine($"Sensor host stopped ({error.GetType().Name}). Check for another host or an unsupported driver.");
            return 1;
        }
    }

    private sealed class Sampler(Computer computer, bool allowRetry)
    {
        private readonly Timing[] timings = MemoryTimings.Read();
        // Multiple UIs can share the same physical poll. Limit bus access to once a second.
        private readonly Stopwatch age = new();
        private byte[]? cached;
        private bool retryPending;
        private bool retried;
        private string? lastBoardState;
        public int Count { get; private set; }

        public byte[] Read()
        {
            if (cached != null && age.Elapsed < TimeSpan.FromSeconds(1))
                return cached;

            // Board detection in the library runs once on open. Other monitoring
            // tools can briefly own the bus. Retry discovery only once, on demand.
            if (retryPending)
            {
                retryPending = false;
                retried = true;
                computer.IsMotherboardEnabled = false;
                computer.IsMotherboardEnabled = true;
            }

            var items = new List<Channel>();
            var coreClocks = new List<float>();
            var board = new BoardProbe();
            foreach (IHardware hardware in computer.Hardware)
                Collect(hardware, items, coreClocks, hardware.HardwareType == HardwareType.Motherboard ? board : null);
            Count = items.Count;
            retryPending = allowRetry && !retried && board.State == "no_controller";
            string state = retryPending ? "retrying" : board.State;
            if (state != lastBoardState)
            {
                Console.Error.WriteLine($"Board probe   ·   {state}   ·   {board.Controllers} controllers   ·   {board.Channels} channels");
                lastBoardState = state;
            }
            cached = Encode(items.ToArray(), state, timings, coreClocks.ToArray());
            age.Restart();
            return cached;
        }

        private sealed class BoardProbe
        {
            public int Controllers;
            public int Channels;
            public int Readings;
            public bool Failed;
            public string State => this switch
            {
                { Readings: > 0 } => "active",
                { Failed: true } => "read_error",
                { Controllers: 0 } => "no_controller",
                { Channels: 0 } => "no_channels",
                _ => "no_values"
            };
        }

        private static void Collect(IHardware hardware, List<Channel> items, List<float> clocks, BoardProbe? board)
        {
            if (board != null && hardware.HardwareType != HardwareType.Motherboard)
                board.Controllers++;
            try
            {
                hardware.Update();
                foreach (ISensor sensor in hardware.Sensors)
                {
                    if (items.Count >= MaxChannels)
                        return;
                    if (hardware.HardwareType == HardwareType.Cpu && sensor.SensorType == SensorType.Clock
                        && IsCoreClock(sensor.Name)
                        && clocks.Count < MaxChannels && sensor.Value is float mhz && mhz is >= 1 and <= 20000)
                        clocks.Add(mhz);
                    bool power = sensor.SensorType == SensorType.Power;
                    if (sensor.SensorType is not (SensorType.Fan or SensorType.Temperature) && !power)
                        continue;
                    if (board != null && !power)
                        board.Channels++;
                    if (sensor.Value is not float value)
                        continue;
                    var row = ToChannel(hardware.HardwareType, sensor.SensorType,
                        sensor.Identifier.ToString(), sensor.Name, value);
                    if (row == null)
                        continue;
                    if (board != null && !power)
                        board.Readings++;
                    items.Add(row);
                }
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException or InvalidOperationException)
            {
                // Never replay stale hardware values or export driver error details.
                if (board != null)
                    board.Failed = true;
            }
            foreach (IHardware child in hardware.SubHardware)
                Collect(child, items, clocks, board);
        }
    }

    private static bool IsCoreClock(string name)
    {
        // LHM uses Core #N on Zen and P-Core/E-Core on hybrid Intel CPUs.
        // Keep the measured series distinct from both bus and effective clocks.
        var prefix = name.AsSpan();
        if (prefix.StartsWith("CPU ", StringComparison.Ordinal))
            prefix = prefix[4..];
        else if (prefix.StartsWith("P-", StringComparison.Ordinal) || prefix.StartsWith("E-", StringComparison.Ordinal))
            prefix = prefix[2..];
        return prefix.StartsWith("Core #", StringComparison.Ordinal) &&
            uint.TryParse(prefix[6..], System.Globalization.NumberStyles.None, null, out _);
    }

    private static Channel? ToChannel(HardwareType hardware, SensorType type, string id, string name, float value)
    {
        if (id.Length is 0 or > 192 || name.Length is 0 or > 96 || !float.IsFinite(value))
            return null;
        return type switch
        {
            SensorType.Power when value is >= 0 and <= 100000 =>
                new(id, name, hardware == HardwareType.Cpu ? "cpu_power" : "power", value),
            SensorType.Fan when value is >= 0 and <= 200000 => new(id, name, "fan", value),
            SensorType.Temperature when value is >= -100 and <= 250 =>
                new(id, name, hardware == HardwareType.Cpu ? "cpu" : "board", value),
            _ => null
        };
    }

    private static byte[] Encode(Channel[] rows, string board, Timing[] timings, float[] clocks)
    {
        byte[] data = JsonSerializer.SerializeToUtf8Bytes(new Snapshot(1, board, rows, timings, clocks), Protocol.Default.Snapshot);
        if (data.Length > MaxBytes)
            throw new InvalidDataException();
        return data;
    }

    private static NamedPipeServerStream OpenPipe(string name, SecurityIdentifier user)
    {
        // Allow a non-elevated reader under the same Windows account. No client writes,
        // network clients, or impersonation are needed for this one-way protocol.
        var acl = new PipeSecurity();
        acl.SetAccessRuleProtection(true, false);
        var network = new SecurityIdentifier(WellKnownSidType.NetworkSid, null);
        acl.AddAccessRule(new PipeAccessRule(network, PipeAccessRights.FullControl, AccessControlType.Deny));
        acl.AddAccessRule(new PipeAccessRule(user, PipeAccessRights.Read | PipeAccessRights.Synchronize,
            AccessControlType.Allow));
        return NamedPipeServerStreamAcl.Create(name, PipeDirection.Out, 1, PipeTransmissionMode.Message,
            PipeOptions.Asynchronous | PipeOptions.FirstPipeInstance, 0, MaxBytes, acl);
    }

    private static void Serve(string name, SecurityIdentifier user, Func<byte[]> snapshot,
        CancellationToken stop, int remaining = int.MaxValue)
    {
        using var idle = CancellationTokenSource.CreateLinkedTokenSource(stop);
        idle.CancelAfter(IdleTimeout);
        while (!stop.IsCancellationRequested && remaining-- > 0)
        {
            using var pipe = OpenPipe(name, user);
            // Only a client that took a reading keeps the session open.
            if (ServeOne(pipe, snapshot, idle.Token, stop))
                idle.CancelAfter(IdleTimeout);
        }
    }

    private static bool ServeOne(NamedPipeServerStream pipe, Func<byte[]> snapshot,
        CancellationToken idle, CancellationToken stop)
    {
        try
        {
            pipe.WaitForConnectionAsync(idle).GetAwaiter().GetResult();
            byte[] bytes = snapshot();
            using var sending = CancellationTokenSource.CreateLinkedTokenSource(stop);
            sending.CancelAfter(TimeSpan.FromSeconds(2));
            pipe.WriteAsync(bytes, sending.Token).AsTask().GetAwaiter().GetResult();
            return true;
        }
        catch (IOException error) when (ClientLeft(error))
        {
            // Before it was accepted, or while the reading was being prepared.
            return false;
        }
    }

    // ERROR_BROKEN_PIPE, ERROR_NO_DATA and ERROR_PIPE_NOT_CONNECTED.
    private static bool ClientLeft(IOException error) =>
        error.HResult is unchecked((int)0x8007006D) or unchecked((int)0x800700E8) or unchecked((int)0x800700E9);

    private static int Check()
    {
        // Use a unique endpoint so test data can never appear in an actual dashboard.
        using var identity = WindowsIdentity.GetCurrent();
        string name = $"hogwatch.sensor-test.{Guid.NewGuid():N}";
        using var server = OpenPipe(name, identity.User!);
        using var client = new NamedPipeClientStream(".", name, PipeDirection.In,
            PipeOptions.Asynchronous, TokenImpersonationLevel.Anonymous);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var connected = server.WaitForConnectionAsync(limit.Token);
        client.Connect(3000);
        connected.GetAwaiter().GetResult();
        byte[] data = Example();
        server.WriteAsync(data, limit.Token).AsTask().GetAwaiter().GetResult();
        var bytes = new byte[data.Length];
        client.ReadExactlyAsync(bytes, limit.Token).AsTask().GetAwaiter().GetResult();
        var frame = JsonSerializer.Deserialize(bytes, Protocol.Default.Snapshot);
        if (frame is not { Version: 1, Board: "active", Channels: [{ Kind: "cpu" }, { Kind: "board" }, { Kind: "fan", Value: 0 }, { Kind: "cpu_power", Value: 62.5f }] })
            return 1;

        // A client that leaves before it is accepted must not end the session for the next one.
        string early = $"hogwatch.sensor-test.{Guid.NewGuid():N}";
        using var abandoned = OpenPipe(early, identity.User!);
        using (var leaving = new NamedPipeClientStream(".", early, PipeDirection.In,
            PipeOptions.Asynchronous, TokenImpersonationLevel.Anonymous))
            leaving.Connect(3000);
        using var second = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        if (ServeOne(abandoned, () => data, second.Token, second.Token))
            return 1;
        Console.WriteLine("Sensor filters and one-way local pipe passed. No hardware was opened.");
        return 0;
    }

    private static byte[] Example()
    {
        Channel?[] rows = [
            ToChannel(HardwareType.Cpu, SensorType.Temperature, "/cpu/0", "CPU", 54.5f),
            ToChannel(HardwareType.SuperIO, SensorType.Temperature, "/board/1", "Board", 40f),
            ToChannel(HardwareType.SuperIO, SensorType.Fan, "/fan/1", "CPU Fan", 0f),
            ToChannel(HardwareType.Cpu, SensorType.Power, "/cpu/power/0", "CPU Package", 62.5f),
            ToChannel(HardwareType.Cpu, SensorType.Power, "/cpu/power/1", "Invalid", -1f),
            ToChannel(HardwareType.SuperIO, SensorType.Control, "/ctl/0", "Ignored", 60f),
            ToChannel(HardwareType.Cpu, SensorType.Temperature, "/cpu/1", "Invalid", float.NaN),
        ];
        if (!IsCoreClock("Core #1") || !IsCoreClock("CPU Core #1") || !IsCoreClock("E-Core #4")
            || IsCoreClock("Bus Speed") || IsCoreClock("Core #2 (Effective)"))
            throw new InvalidDataException("Unexpected core clock label.");
        var timing = MemoryTimings.Decode(0, 0x830, 0x10122410, 0x120036, 12480);
        if (timing is not { Cl: 16, RcdRd: 18, RcdWr: 16, Rp: 18, Ras: 36, Rc: 54,
                            CommandRate: 1, GearDown: true, RatioThirds: 48 }
            || MemoryTimings.Decode(0, 0, 0, 0, 0) != null
            || MemoryTimings.Decode(2, 0x830, 0x10122410, 0x120036, 12480) != null)
            throw new InvalidDataException("Unexpected controller timing decode.");
        return Encode(rows.OfType<Channel>().ToArray(), "active", [timing], [3321, 3120]);
    }
}
