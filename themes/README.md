# Themes and OLED shifting

[Home](../README.md) · [Starter file](template.ini) · [Color keys](#color-keys)

**hog** gives Hogwatch a dark bristle brown background with ivory text. **bayou** gives Pirogue deep green surfaces, cypress accents and a warm paddle color. Both apps also ship **airceo**, graphite with neon blue and violet keys, and the same seven shared palettes. Built-in names are lowercase. Each app lists its own theme first, then airceo, then the seven below in this order. The logo and window icon take airceo's colors only in that theme.

| ID | Palette | Good for |
| --- | --- | --- |
| `midnight` | Deep slate and cool highlights | An all-day desk |
| `oled` | Black surfaces with dim accents | A persistent dark display |
| `nord` | Blue-gray surfaces with frost accents | Lower visual intensity |
| `gruvbox` | Charcoal, amber and ochre | Warm lighting |
| `tokyo-night` | Indigo, sky blue and mint | Separating busy panels |
| `catppuccin` | Mocha and pastel colors | Long reading sessions |
| `daylight` | Dark ink on pale surfaces | Bright rooms |

In Hogwatch use the header theme button or **Ctrl+T**. In its terminal, press **p**. In Pirogue, click the theme name or open **Commands** with **Ctrl+Shift+P**. The palette is per window. A tab color can be changed separately.

## Make one theme for both apps

Create `marsh.ini` in the shared folder. Use the same file on both machines or export a starting palette. For a portable theme, inherit from one of the seven shared IDs above.

| Platform | Shared folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Swampsoft\themes` |
| Linux or macOS | `$XDG_CONFIG_HOME/swampsoft/themes`, normally `~/.config/swampsoft/themes` |

```ini
name = Marsh
description = Amber warnings and green selections
extends = midnight
gpu = #A7D991
warn = #EEB766
row_sel = #1B3835
```

Restart the receiving app to reload its catalog. Run any installed command from the following list.

```sh
pirogue --list-themes
pirogue --theme marsh
hogwatch --theme marsh
hogwatch-tui --theme marsh
```

To edit every color, run `piro --export-theme oled night-shift.ini` or `hogwatch-tui --export-theme oled night-shift.ini`. Move the resulting file to the shared folder. Give each theme a distinct filename. Hogwatch also loads its original `hogwatch/themes` directory under local app data or the configuration root. A Hogwatch-specific file takes precedence for the same ID.

## OLED behavior

The `oled` preset uses a true black background. Desktop content moves one physical pixel at a time through a 5 × 5 area by default. The desktop keeps the reserved border width constant so content and pointer targets travel together. The Hogwatch TUI uses a cell grid with a fixed margin. Shifting reduces static exposure. Use your display's own care settings as well.

| Key | Default for OLED | Range |
| --- | --- | --- |
| `oled_shift` | `true` | `true` or `false` |
| `shift_interval_secs` | `45` | 10 to 600 seconds |
| `shift_radius_px` | `2` | 1 to 6 desktop pixels |

## Color keys

Use `#RRGGBB` or `#RGB`. The same token can have several roles. Pirogue uses `gpu` for its main accent, `cpu` for secondary actions, `ram` for purple highlights and `row_sel` for the selection tint. The alert and client colors carry through to the Lanes board.

| Role | Keys |
| --- | --- |
| Surface | `bg`, `panel`, `card`, `card_hi`, `track`, `row_alt`, `row_hover`, `row_sel`, `border` |
| Text | `text`, `text2`, `text3` |
| Resources | `cpu`, `ram`, `gpu`, `vram` |
| Alerts | `crit`, `warn`, `info` |
| Owner type | `owner_agent`, `owner_game`, `owner_app`, `owner_bg`, `owner_sys` |
| Agents | `claude`, `agy`, `codex`, `vibe`, `gemini`, `cursor`, `local_ai`, `other_ai` |

Use `name` and `description` for display text. Set `light = true` for a light base. The filename supplies the theme ID. Use 1 to 48 letters, digits, underscores or hyphens. IDs are normalized to lowercase. A file named after a built-in can override it.

The loader bounds theme files to 64 KiB each, the custom catalog to 64 entries, and inheritance to four levels. Unknown keys and malformed colors leave the inherited values in place. Theme files describe appearance only.
