# rizvi_view: the screens of both halves

The nice!view screens of both halves. On the left (central) half it is
the status screen, which replaced the zmk-nice-oled module. On the right
it shows Hammerbeam's art under a status strip, which replaced
hammerbeam-slideshow. `build.yaml` builds both halves with the
`rizvi_view` shield.

## Layout

The panel is 160 × 68. The screen is drawn as a 68 × 160 portrait image
and rotated. Rows from the top (y in portrait pixels):

| y   | What                                                                    |
| --- | ----------------------------------------------------------------------- |
| 2   | Bluetooth or USB icon; five profile dots (big = active; ring = searching) |
| 15  | Battery: `L 82%` and `R 64%`, each with a thin bar                       |
| 35  | Layer name and one pip per layer. The block turns solid while Caps Lock is on |
| 74  | Play or pause icon on the left; weather icon and temperature on the right |
| 96  | Status line from the companion app: 3 lines of 10 characters. Songs: title, then artist |
| 131 | Speaker (with an x when muted) and volume bar                           |
| 143 | Modifiers in home-row order: Win, Alt, Shift, Ctrl (A S D F); a held one is a solid box |

The status, volume and weather rows only show while zmk-hid-host is
running. They clear 65 s after the last report.

## Right screen

Code: `src/art_screen.c`. Same portrait layout and theme as the left.

| y   | What                                                                    |
| --- | ----------------------------------------------------------------------- |
| 2   | Link to the left half (filled halves = linked, hollow = not), a Caps Lock box while it is on, battery % with a bolt while on USB power |
| 13  | Battery bar                                                             |
| 20  | The picture, 68 × 140                                                   |

- 30 pictures, each once per round in a shuffled order, a new one every
  `CONFIG_RIZVI_VIEW_ART_SECONDS` (default 30).
- While you type, the new picture dissolves in over 8 frames through a
  4 × 4 ordered dither. When no right-half key has been pressed for a
  minute it cuts straight over, which costs one redraw instead of eight.
- **Sand.** Every key pressed on the right half drops a 2 × 2 grain from
  that key's own column (from the physical layout), so the pile shows which
  keys you use. A grain is drawn in the opposite ink to the picture under
  it.
- **Game of Life.** After a minute with no right-half key, the picture
  comes alive. Every 2 × 2 block with an edge in it, and every grain of
  sand, becomes a cell, at 8 generations a second. It stops when it dies
  out, settles into a loop, or after a minute, and the next picture
  dissolves in. A key stops it at once. It runs once per pause in typing.
- **Meeting hourglass.** 15 minutes before an Outlook meeting the picture
  dissolves into an hourglass. Its sand runs through the neck one grain at
  a time (548 in all), timed so the top is empty as the meeting starts. Then
  it turns over and runs for the length of the meeting. While it runs, the top strip shows the time left as mm:ss (1h40 from 100 minutes up) in place of the battery percentage; the battery bar stays. Keys don't drop
  sand or wake Life meanwhile. The time comes from Glance's companion app
  (report `0xB2`; lead time: `countdownMinutes` in its settings). The left
  half passes it on over the split link (`CONFIG_GLANCE_RELAY_MEETING`) by
  calling the behavior `hrglass` (node in `rizvi_view.overlay`, binding
  in `dts/bindings/`). With no update for 90 s, for example when the app is
  closed, the pictures come back.
- The picture and sand are written straight into the landscape canvas;
  only the status strip is drawn with LVGL and copied in turned, so a
  frame costs no full-screen rotation.
- The right half has no USB stack. "On USB power" comes from the
  nRF52840's VBUS detector, read every 5 s.
- The left half passes the Caps Lock light on to the right
  (`ZMK_SPLIT_PERIPHERAL_HID_INDICATORS`, set in `config/eyelash_corne.conf`).

## Changing it

- Everything is in `src/screen.c`. The row positions are the y numbers in
  each `draw_*` function.
- Icons are pixel art strings: `#` is a lit pixel.
- Small text uses the 1-bit Pixel Operator Mono 12 font (6 px per character).
  Montserrat at that size breaks up on a 1-bit screen.
- Theme: dark by default. Add `CONFIG_RIZVI_VIEW_LIGHT=y` to
  `config/eyelash_corne.conf` for dark text on a light screen.

## Companion app protocol (raw HID, 32-byte reports)

| Type   | Bytes                                    | Sent by (host_patches/)         |
| ------ | ---------------------------------------- | ------------------------------- |
| `0xAB` | percent, muted                           | `providers/volume/windows.rs`   |
| `0xAF` | temperature (int8), condition            | `providers/weather.rs`          |
| `0xB0` | flags, line 1, line 2, line 3 (10 bytes each) | `status.rs`                |
| `0xB1` | now column (0xFE before the day, 0xFF after), 8 bytes of busy bits for 60 columns | `status.rs`                |

The weather condition codes are 0 none, 1 sun, 2 cloud, 3 rain and 4 snow.
Flag bit 0 draws line 1 inverted, for alerts such as MIC MUTED. Bit 1 shows
the play icon and bit 2 the pause icon. Other
types, such as time, only keep the connection alive.

## Credits

`src/art.c` holds Hammerbeam's 1-bit art, taken from
[GPeye/hammerbeam-slideshow](https://github.com/GPeye/hammerbeam-slideshow)
(MIT, © 2024 GPeye), which uses it with the artist's consent. Every
picture keeps his signature.

`src/raw_hid/` and `include/raw_hid/` are copied from
[mctechnology17/zmk-nice-oled](https://github.com/mctechnology17/zmk-nice-oled)
(MIT, © 2024 Marcos Chow Castro), itself based on zzeneg's zmk-raw-hid.
`src/fonts/pixel_operator_mono_12.c` is Pixel Operator by Jayvee Enaguas
(CC0), converted for LVGL by the same project.
