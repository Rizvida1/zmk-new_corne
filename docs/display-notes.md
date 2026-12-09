# Display notes (nice!view, zmk-nice-oled ePaper mode): history

> **Replaced in December 2026.** The left half now runs Glance (github.com/Rizvida1/zmk-glance), first built in this repo as `boards/shields/rizvi_view/`. These notes are kept for the reasons it was replaced: overlapping widgets, no both-halves battery, and ~9 visible status characters.

Lessons from tuning `config/eyelash_corne.conf`, moved out of that file's comments so the conf stays short.

## Coordinates

- The screen is 160×68 landscape. Canvas-drawn widgets (layer, battery, profile, output, modifiers, raw HID) render on a **68×160 portrait canvas** that is rotated 90°.
  - `landscape_X ≈ 159 − portrait_Y`, `landscape_Y = portrait_X`.
- LVGL object widgets (WPM Luna / Bongo Cat, HID indicators) use **landscape coordinates** directly.
- Check small position changes on the hardware. The profile indicator responds to `PROFILE_CUSTOM_Y` for vertical moves, but `PROFILE_CUSTOM_X` moves it sideways.

## White box: what caused it

1. **A duplicate Kconfig key.** A later `CONFIG_NICE_OLED_WIDGET_WPM=y` + `WPM_LUNA=y` silently overrode an earlier `WPM=n`, because Kconfig keeps the last value. Luna was on the whole time. Each key may appear only once in the conf.
2. **`CONFIG_NICE_OLED_WIDGET_OUTPUT_BACKGROUND`.** It defaults to `y` on ePaper and draws a solid 24×15 white rectangle behind the BT/USB icon. It is now set to `n`.
3. **HID indicators (CapsLock).** The bongo cat and luna modes render as a solid white box on the 1-bit display. The plain mode renders nothing. This widget stays off.

Bongo Cat was re-enabled after fixes 1 and 2. If the white box comes back, set `CONFIG_NICE_OLED_WIDGET_WPM=n`.

## Modifier icons

- `FIXED_HOR` puts icons at portrait `(base_x + i×16, base_y)`, so `base_x` must be ≤ 19. The module's ePaper default of X=62 pushes icons 2–4 off the canvas.
- With `HOR` and `LETTER`, the icons render as the text "CSAG".
- `VER` with `ALIGN_CENTER` overlapped the raw HID text column. `VER` with `ALIGN_RIGHT` hardcodes `base_x = 52` and ignores `CUSTOM_X/Y`. That is the current setting.

## Battery

- `CENTRAL_SHOW_BATTERY_PERIPHERAL_ALL=y` never showed the right half's charge, so the display shows a single central value. That brings back the "SIG" label.
- `NICE_OLED_SPLIT_TOTAL_DEVICES` is a C macro in `util.h`, not a Kconfig symbol. Setting it in the conf breaks CI with an "undefined symbol" error.

## Raw HID

- Weather showing **127C** is the module's N/A fallback. The stock Windows host build excludes weather (`#![cfg(target_os = "macos")]`). The companion app in zmk-glance (`host/`) fixes that.
- The layout list must match `zmk-hid-host.json` `"layouts"` exactly. The list holds two-letter OS layout codes, not display names: "German" never matched anything, so the host always fell back to index 0.
- The media widget listens on byte `0xAE` (title). The firmware parser has an off-by-one in `raw_hid/hid.c` (it copies from `&data[1]`), which leaves about 9 visible characters. The host patch sends a single title packet with a play/pause marker in front.
