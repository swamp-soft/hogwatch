# Optional Windows sensor helper

Hogwatch's desktop and terminal are native Rust executables. Both work independently of this experimental helper. Use it to request CPU temperatures and package power, motherboard temperatures and fan speeds on compatible Windows x64 systems. The helper uses [LibreHardwareMonitorLib 0.9.6](https://www.nuget.org/packages/LibreHardwareMonitorLib/0.9.6) in process. It does not require the LibreHardwareMonitor desktop application.

## Local build

Build as your regular user from the repository root. Use the exact .NET 10 x64 SDK specified in [`global.json`](../../global.json). Run `dotnet --version` there to check the selected SDK. The single-file analyzer is included in the dependency lock and can change between SDK patches. When updating the SDK, regenerate and review `packages.lock.json` in the same change. The Rust binaries build independently of .NET.

### Pair F4 with a local helper

Run the following from the root of a trusted checkout in a regular PowerShell session. Keep the checkout, build directory and installed files private to your user.

```powershell
.\providers\windows\Build-Sensors.ps1
.\target\release\hogwatch-tui.exe --sensor-setup
```

The script restores the locked dependencies, publishes and self-tests the helper, then builds both Rust clients with the helper’s SHA-256 digest. Run either client in `target\release`. Press **F4** to see coverage. On the desktop choose **Connect helper**, review the file and select **Start helper**. You can open the same review directly with `hogwatch --sensor-setup`. In the terminal use **C**, inspect the path and press **Y**. Windows handles the approval prompt. Cancel to keep monitoring with native providers. The connection status changes only after the reader receives a reply.

Keep the adjacent `sensor-helper` directory intact. The Rust launcher requires a local fixed drive and checks the paired executable before asking Windows to run it. Rebuild the pair together after a helper update. The digest checks the matching file, and you still need to trust the build, runtime and folder. A normal Cargo build or release archive has no compiled-in digest. It can read a running helper and show setup guidance. The desktop explains why **Start helper** is disabled. Copying a helper next to such a build does not enable the button.

### Build just the helper

```powershell
$project = 'providers/windows/Hogwatch.Sensors.csproj'
dotnet restore $project --locked-mode --source https://api.nuget.org/v3/index.json
dotnet publish $project --no-restore -c Release -o target/sensor-helper
.\target\sensor-helper\hogwatch-sensors.exe --self-test
```

### Optional PowerShell launcher

For a single launch command, place `Start-Sensors.ps1` beside the desktop executable and publish the helper into the adjacent `sensor-helper` directory. This layout works with the workspace's local release build.

```powershell
cargo build --locked --workspace --release
dotnet publish $project --no-restore -c Release -o target/release/sensor-helper
Copy-Item -LiteralPath providers/windows/Start-Sensors.ps1 -Destination target/release/
.\target\release\Start-Sensors.ps1 -Room -Fullscreen
```

Run `.\target\release\Start-Sensors.ps1 -HelperOnly` for CLI readers with no desktop window. Read with `.\target\release\hogwatch-tui.exe --sensors --jsonl 1` once the helper is ready. The script is a manual launcher and does not compare against the Rust build’s digest. Verify the script, directory and helper first.

Use `-Dashboard`, `-Sensors` or `-Room` to override the saved startup view. Windows reuses the matching Hogwatch window by default. Add `-NewWindow` for another copy. For a new window, `-Monitor secondary -Placement left` opens the left half of the largest other screen. Use `-Fullscreen` or `-Placement` individually. Press **F3** to move an open window or save default destinations.

Start the script in a normal PowerShell window after reviewing the files. The optional script reuses a running helper in your Windows session or prompts to elevate the helper. If you cancel a desktop launch, the desktop still opens with native sensors. In helper-only mode cancellation returns an error. It uses paths relative to its own location.

Keep the published files together. This framework-dependent build needs the .NET 10 x64 runtime. The optional helper and its dependencies are outside the default release archives. In particular, `LibreHardwareMonitorLib` is licensed under **MPL-2.0**; review all third-party terms (including MPL-2.0 source-availability obligations) before redistributing the helper.

### Verify the connection without hardware

The self-test checks channel filtering, serialization and a private, one-way test pipe without opening hardware. To exercise the Rust reader against a real helper process with simulated readings, run the following as a regular user.

```powershell
dotnet build $project --no-restore -c Debug
cargo test --locked -p hogwatch-engine sensor_host_interop -- --ignored
```

## Hardware session

1. Verify [PawnIO](https://pawnio.eu/) is installed and supported on the machine. This project does not install, replace or configure drivers.
2. Start `hogwatch.exe --sensors` or `hogwatch-tui.exe --sensors` as your normal user. Use `--new-window` for a second desktop window.
3. Review the helper and its dependencies. Connect from **F4** in a paired build, or launch **only** `hogwatch-sensors.exe` using **Run as administrator** under the same Windows account in the same interactive session. For a one-shot local diagnostic use `--once` in an elevated console. This prints one helper snapshot and exits.
4. Check **Sources** in the desktop view or `hogwatch-tui.exe --sensors --jsonl 1` in a regular terminal. Compare package, board and fan labels against a trusted reference under similar load. A generic fan index does not identify a physical header. Even closely related boards can have different wiring.
5. The hidden helper exits after 90 seconds without a reader. If you started it with a visible console, **Ctrl+C** stops it. Pausing or closing every dashboard can make the helper time out.

No service, automatic elevation, control settings, profiles or persisted log files are used. The library opens only its CPU and motherboard hardware groups. The helper requests temperatures, watts and RPM. It never requests a fan duty cycle or applies a fan curve. The room's optional handoff to cooling applications is a separate desktop action. Device and firmware support varies. Use one low-level monitoring application at a time if readings become intermittent.

### Optional clock and timing fields

F6 and `--hardware` can read two additional arrays from a connected helper. Earlier snapshots without these fields still work. The helper separates CPU core clock samples in MHz from bus and effective clock readings. A refresh reads the latest sample.

On AMD Family 19h Model 21h (Vermeer), the helper makes one read-only DDR4 timing snapshot at startup. It takes the hardware library’s PCI mutex with a bounded wait, checks channel state and field bounds, and returns only validated channel values. A busy mutex, unsupported CPU, unavailable PawnIO module or invalid reading leaves timings absent. These values represent active controller settings. They do not enumerate SPD or overclocking profiles. Reconnect the helper after a hardware configuration change.

## Connection status

| JSONL `helper` | Meaning |
|---|---|
| `offline` | No helper is listening. Native and WMI providers still run. |
| `connected` | At least one helper channel passed validation. This does not guarantee every sensor is available. |
| `empty` | No usable channels were returned. Check hardware support and the driver. |
| `busy` | The helper did not respond in time. The next sample retries. |
| `unavailable` | Access, session or connection failure. Check the Windows account and session. |
| `invalid` | Malformed, oversized or incompatible message. Rebuild both components together. |
| `not_applicable` | Linux uses its native providers. |

The independent `helper_board` field describes the helper's motherboard detection. Values are `active`, `retrying`, `no_controller`, `no_channels`, `no_values`, `read_error` and `unknown`. If startup discovers no board controller, the next uncached request retries detection once. A one-shot diagnostic does not retry. An active CPU reading can coexist with a missing board controller.

The helper sends only local, versioned JSON over a one-way named pipe. The pipe allows reads by the same Windows account and denies network access. Each client makes an anonymous, read-only connection for one snapshot. Polling faster than once per second can repeat the latest helper values. The client accepts at most 128 channels and 64 KiB per snapshot. Treat all readings and names as telemetry. They never authorize process or hardware actions.
