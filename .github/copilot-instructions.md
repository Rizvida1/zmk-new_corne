# AI Coding Agent Instructions for Eyelash Corne ZMK Configuration

## Project Overview

This is a ZMK (Zephyr Mechanical Keyboard) firmware configuration for the **Eyelash Peripherals Corne** keyboard - a custom split keyboard that differs from the standard Corne and requires specialized firmware. The project manages custom keymaps, mouse/pointing device integration, RGB lighting, and advanced input behaviors.

## Architecture & Key Components

### Core Configuration Files

- **`config/eyelash_corne.keymap`** - Main keymap with 4 layers, homerow mods, combos, and macros
- **`boards/shields/rizvi_view/`** - The left display (custom status screen); see its README
- **`config/west.yml`** - ZMK module dependencies
- **`build.yaml`** - Build targets for left/right halves, Studio support, and settings reset
- **`boards/arm/eyelash_corne/`** - The board definition actually used by the build (this repo is a Zephyr module via `zephyr/module.yml`). Do NOT delete it: upstream `a741725193/zmk-new_corne` moved to a shield layout for newer ZMK and is incompatible with v0.3.0.
- **`docs/display-notes.md`** - Display troubleshooting history (moved out of the `.conf` comments)

### Key Architecture Patterns

#### Layer Structure (4 layers, referenced by name via `#define`)

```c
BASE 0: "Base"   (base QWERTY with homerow mods)
NUM  1: "NUMBER" (numbers, Bluetooth, RGB, call controls on the joystick)
SYM  2: "SYMBOL" (symbols, mouse buttons, media)
FN   3: "Fn"     (function keys, joystick mouse, bootloader/reset)
```

Caps is the host's real Caps Lock (double-tap left Shift, 300 ms tap-dance), not a layer. The left display reads the host's Caps Lock light (`CONFIG_ZMK_HID_INDICATORS`), so it can't drift out of sync. History: Caps Word + a display overlay drifted (Caps Word ended on Space); a CAPS layer that exited on Space/punctuation was then too easy to drop out of. Both are gone.

#### Key positions (48 total, verified against `default_transform`)

```
 0  1  2  3  4  5      6       7  8  9 10 11 12
13 14 15 16 17 18  19 20 21   22 23 24 25 26 27
28 29 30 31 32 33  34    35   36 37 38 39 40 41
         42 43 44              45 46 47
```

- 34 = encoder click. Joystick: 6 = UP, 19/20/21 = LEFT/CENTER/RIGHT, 35 = DOWN. Thumbs = 42–47.

```c
#define KEYS_L 0 1 2 3 4 5 13 14 15 16 17 18 28 29 30 31 32 33 34
#define KEYS_R 7 8 9 10 11 12 22 23 24 25 26 27 36 37 38 39 40 41
#define THUMBS 42 43 44 45 46 47
#define POINTING 6 19 20 21 35
```

- Uses `MAKE_HRM` / `MAKE_HRM_SHIFT` macros to generate position-aware hold-tap behaviors
- Left/right hand mods trigger only on opposite hand keys + thumbs + pointing device

#### Pointing Device Integration

- **Joystick positions**: UP(6), LEFT(19), CENTER/CLICK(20), RIGHT(21), DOWN(35)
- **Mouse acceleration**: Configurable via `&mmv` and `&msc` with custom scaling
- **Scroll optimization**: Enhanced with 3x scaling and reduced response times

## Critical Development Workflows

### Local Keymap Visualization

```bash
# Generate SVG keymap visualization
./generate_keymap.bat
# Uses keymap-drawer with custom Windows-focused styling in keymap_drawer.config.yaml
```

### Build Process

- **GitHub Actions**: Auto-builds on config changes via `.github/workflows/build.yml`
- **Local Testing**: Use ZMK's west build system or GitHub workflow dispatch
- **Targets**: Produces left/right firmware, Studio-enabled builds, and settings reset
- **Host-side RAW HID app**: local patched clone lives at `C:\Users\RabR\dev\qmk-hid-host`; repo backups of the patched files live under `host_patches/qmk-hid-host/` with restore script `host_patches/apply_qmk_hid_host_patches.ps1`

### Module Dependencies

- **eyelash_corne**: no longer pulled from upstream — the board lives in `boards/arm/eyelash_corne/` in this repo
- **Left display**: no module; `boards/shields/rizvi_view/` in this repo (zmk-nice-oled was removed)
- **hammerbeam-slideshow** (`GPeye`): Static image slideshow on the **right/peripheral** half
- **zmk**: Main ZMK firmware (pinned to `v0.3.0` in `config/west.yml`)

## Project-Specific Conventions

### Keymap Patterns

1. **Combo Definitions**: Use the `COMBO(name, binding, positions)` macro (150 ms `require-prior-idle-ms`, so letter rolls don't misfire). Use `COMBO_FAST` only for combos needed mid-typing on pairs that never occur in words (Enter, Tab, Delete). Both are active on `BASE`. Do not remove a combo just because a home-row mod could produce the same shortcut: left-hand combos (Ctrl+D, F2, copy/paste/undo/redo, ...) exist for one-handed use with the right hand on the mouse, where an HRM cannot help (HRMs only resolve as holds against the opposite hand). Some right-hand combos are stacked with a held HRM on the other hand (e.g. hold D + O+P = Ctrl+Shift+P).
2. **Sensor Bindings**: Different per layer (scroll, volume, brightness, workspace switching)
3. **Bluetooth clear**: wrapped in `&bt_hold` (1 s hold, tap does nothing) so a stray press can't wipe pairings
4. **RGB Controls**: Centralized in NUMBER layer with full brightness/color/effect control

### Configuration Constants

```c
#define ZMK_POINTING_DEFAULT_MOVE_VAL 1200  // Mouse movement sensitivity
#define ZMK_POINTING_DEFAULT_SCRL_VAL 700   // Scroll wheel sensitivity
#define QUICK_TAP_MS 300                    // Homerow mod quick-tap threshold
```

### Windows-Optimized Keybindings

- VS Code shortcuts: `LC(SLASH)` (toggle comment), `F2` (rename)
- Window management: `LA(TAB)` (Alt-Tab), `LC(W)` (close tab)
- Bluetooth and output switching integrated into NUMBER layer

## Display Layout (left half: `rizvi_view`, this repo's own screen)

The left/central `nice!view` runs `boards/shields/rizvi_view/` (built as the `rizvi_view` shield in `build.yaml`). It replaced `zmk-nice-oled`, whose widgets overlapped, could not show both batteries (its CMake never built that path) and cut the media text to ~9 characters. See `boards/shields/rizvi_view/README.md` for the layout, the raw HID protocol and how to change things. The right half still uses `hammerbeam-slideshow`.

- All drawing is in `src/screen.c` on one 68×160 portrait canvas, rotated 90° into the 160×68 panel (ZMK nice_view's method). Small text uses the 1-bit Pixel Operator Mono 12 font (6 px per character, 10 per line); the layer name and temperature use Montserrat 16/14.
- Icons are pixel art strings (`"..##.."`) drawn pixel by pixel: no LVGL image widgets (those rendered as white boxes on this 1-bit panel).
- Theme: dark by default. On this panel LVGL white shows as black. `CONFIG_RIZVI_VIEW_LIGHT=y` flips it.
- Layout is fixed in code; `config/eyelash_corne.conf` only enables the display.
- `docs/display-notes.md` keeps the zmk-nice-oled history.

### RAW HID host protocol (zmk-hid-host, `host_patches/`)

- `0xAB` volume `[AB, percent, muted]` (mute byte from the patched `providers/volume/windows.rs`)
- `0xAF` weather `[AF, temperature, condition]` (condition 0 none, 1 sun, 2 cloud, 3 rain, 4 snow; from wttr.in `%x`)
- `0xB0` status `[B0, flags, 3 × 10 chars]`; flag bit 0 draws line 1 inverted (alerts). Composed in `status.rs` and resent every 30 s.
- `0xB1` day strip `[B1, now column, busy bits[8]]`: the work day (config `workdayStart`/`workdayEnd`, default 8-17) in 60 columns; now = 0xFE before, 0xFF after or on weekends. Built by `day_strip()` in `status.rs` from all of today's Outlook meetings.
- The screen hides host data 65 s after the last report.
- Weather on Windows works only with the patched host app; re-downloading upstream's release regresses it until the patches are re-applied.

## Integration Points

### Hardware Dependencies

- **nice!view display**: left = `rizvi_view` (this repo), right = `hammerbeam-slideshow`
- **RGB underglow**: WS2812 LED strip with custom animations
- **Rotary encoder**: Context-sensitive scroll/volume/navigation per layer
- **Split communication**: Wireless via nice!nano controllers

### External Services

- **GitHub Actions**: Auto-builds firmware on config push
- **Keymap Drawer**: Auto-generates visual keymap on config changes
- **ZMK Studio**: Real-time keymap editing (left half with Studio build)

## Common Modification Patterns

### Adding New Combos

```c
combo_name {
    timeout-ms = <50>;
    key-positions = <X Y>;  // Use physical matrix positions
    bindings = <&kp SHORTCUT>;
    layers = <0 1 2>;  // Specify active layers
};
```

### Modifying Mouse Behavior

- Adjust `&mmv_input_listener` and `&msc_input_listener` for sensitivity
- Modify `acceleration-exponent` and `time-to-max-speed-ms` for feel
- Use `&mmv MOVE_*` for directional movement in keybindings

### Layer-Specific Sensor Behavior

Each layer can override encoder behavior:

```c
sensor-bindings = <&scroll_encoder>;        // Default scroll
sensor-bindings = <&inc_dec_kp C_VOL_UP C_VOL_DN>;  // Volume
sensor-bindings = <&inc_dec_kp LC(TAB) LC(LS(TAB))>; // Window switching
```

When modifying this codebase, always test with `./generate_keymap.bat` to validate syntax before committing. The keymap visualization helps verify layer layouts and combo positioning.
