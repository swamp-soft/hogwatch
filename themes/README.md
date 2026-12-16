# hogwatch Themes & OLED Burn-In Protection

Both `hogwatch.exe` (OpenGL desktop GUI) and `hogwatch-tui.exe` (24-bit TrueColor TUI) share the exact same theme engine (`hogwatch-engine::theme`) and theme files.

## Built-in Themes

| ID | Name | Style | Best For |
|---|---|---|---|
| `hog` | **Hog** *(default)* | Bristle brown and tusk ivory | Copper CPU, bayou blue RAM, cypress green GPU and iris VRAM |
| `midnight` | **Midnight** | Deep obsidian slate | General side-monitor telemetry |
| `oled` | **OLED** | True `#000000` black + dimmed palette + **pixel shift** | Always-on OLED / QD-OLED / WOLED displays and dark rooms |
| `nord` | **Nord** | Arctic polar-night slate with frost accents | Low-contrast calm coding setups |
| `gruvbox` | **Gruvbox** | Warm retro dark charcoal with amber/ochre accents | Warm-lit workspaces and late-night sessions |
| `tokyo-night` | **Tokyo Night** | Indigo-charcoal with electric sky/violet/mint | High-clarity dark terminal & editor pairing |
| `catppuccin` | **Catppuccin** | Mocha dark base with soft pastel accents | Gentle extended reading with clear category separation |
| `daylight` | **Daylight** | Crisp high-legibility light theme | Bright rooms, sunlit desks, and laptop screens |

### Switching Themes

- **Desktop GUI (`hogwatch`):** Click the theme menu button in the top header (`Theme: Midnight` / `OLED · shift`) or press **`Ctrl+T`** to cycle.
- **Terminal UI (`hogwatch-tui`):** Press **`p`** (or **`Ctrl+T`**), or click the **`p:<Theme>`** pill in the header.
- **Command line:**
  ```powershell
  hogwatch --theme hog
  hogwatch --theme oled
  hogwatch-tui --theme nord
  hogwatch-tui --list-themes
  ```
New profiles start with Hog. Existing profiles keep their saved theme. Your chosen theme is automatically persisted in `%LOCALAPPDATA%\hogwatch\settings.ini`.

---

## OLED Burn-In Protection (`oled` & Custom Themes)

Static UI chrome (borders, table headers, pinned status bars) sitting at high luminance for hours is the #1 cause of subpixel burn-in on OLED monitors. `hogwatch`'s `oled` theme combines three hardware-friendly mitigations:

1. **True-black `#000000` surfaces:** Window background, header panel, and outer margins emit pure `0, 0, 0` RGB so OLED pixels turn completely off.
2. **Low-luminance anti-glare palette:** Peak text is tuned to `#9AA3B2` (~40% luminance of pure white) and telemetry/tool accents are softly attenuated (~60–65%) so the window stays effortlessly readable without glowing or accelerating blue/red emitter wear.
3. **Automatic zero-jitter serpentine pixel shifting:**
   - **Desktop GUI (`hogwatch`):** Reserves a constant `2r` px pure-black outer border (`top + bottom = 2r`, `left + right = 2r`) and glides the entire window layout across a `(2r + 1) × (2r + 1)` **boustrophedon (serpentine)** path — 1 pixel per interval (`shift_interval_secs = 45`, `shift_radius_px = 2` → 25 positions, zero wrapping jumps, zero inner layout reflow or text re-wrapping). Even when live sampling is paused, egui wakes on the shift timer so static frames keep drifting.
   - **Terminal UI (`hogwatch-tui`):** On terminals `>= 84×26`, reserves a pure-black 2-column × 1-row void and smoothly glides the entire TUI across 6 cell positions (`[0..=2, 0..=1]`) by 1 cell per interval, keeping mouse hitboxes aligned.

> You can enable burn-in pixel shifting on **any** custom theme by setting `oled_shift = true` in its `.ini` file.

---

## Creating a Custom Theme (5 Lines or Full Override)

Custom themes live in:

```text
%LOCALAPPDATA%\hogwatch\themes\<your-theme-id>.ini
```

### Fast Path: Minimal Override with `extends`

Any key you omit inherits cleanly from `extends`. For example, save this as `%LOCALAPPDATA%\hogwatch\themes\oled-mint.ini`:

```ini
name = OLED Mint
description = True-black OLED with muted mint & cyan telemetry
extends = oled
cpu = #38889E
gpu = #2E8F6B
```

Then run `hogwatch --theme oled-mint` or `hogwatch-tui --theme oled-mint` (or cycle to it with `Ctrl+T` / `p`).

### Full Starter Template

Export any built-in theme as a commented starting point, or copy [`template.ini`](template.ini):

```powershell
# Export any built-in theme directly into your user themes folder
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\hogwatch\themes" | Out-Null
hogwatch-tui --export-theme oled "$env:LOCALAPPDATA\hogwatch\themes\my-oled.ini"
```

### Schema & Safety Rules

- **Theme ID:** Taken from the `.ini` filename (lowercased). Allowed characters: `a-z`, `0-9`, `-`, `_` (1–48 chars). A custom file named `oled.ini` cleanly overrides the built-in `oled` preset.
- **Metadata & Behavior Keys:**
  - `name` — Display label shown in the GUI dropdown, TUI badge, and `--list-themes`.
  - `description` — Short tooltip / `--list-themes` description.
  - `extends` — Base theme ID (built-in or another custom theme; chains up to depth 4 with cycle protection).
  - `light` — `true` or `false` (switches egui light/dark base visuals and light-mode tool dot colors).
  - `oled_shift` — `true` or `false` (enables automatic serpentine pixel/cell shifting and muted tool dots).
  - `shift_interval_secs` — Seconds between 1-px / 1-cell shift steps (clamped to `10..=600`, default `45`).
  - `shift_radius_px` — GUI shift half-amplitude in pixels (clamped to `1..=6`, default `2` → 5×5 orbit).
- **Color Keys (`#RRGGBB` or `#RGB`):**
  - **Surfaces:** `bg`, `panel`, `card`, `card_hi`, `track`, `row_alt`, `row_hover`, `row_sel`, `border`
  - **Text:** `text`, `text2`, `text3`
  - **Telemetry:** `cpu`, `ram`, `gpu`, `vram`
  - **Alerts:** `crit`, `warn`, `info`
  - **Categories:** `owner_agent`, `owner_game`, `owner_app`, `owner_bg`, `owner_sys`
  - **AI Agents:** `claude`, `agy`, `codex`, `vibe`, `gemini`, `cursor`, `local_ai`, `other_ai`
- **Resilience:** Comments start with `#` or `;`. Malformed hex values or unknown keys are safely ignored (falling back to the inherited color), and loader scans are bounded to 64 files / 64 KB each.
