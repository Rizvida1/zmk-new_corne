/*
 * Rizvi status screen for the left (central) nice!view.
 *
 * Everything is drawn on one portrait canvas, 68 x 160, which is then
 * rotated into the 160 x 68 panel (the method ZMK's nice_view uses).
 * Rows, top to bottom (y in portrait pixels):
 *
 *   2   connection icon, five Bluetooth profile dots
 *   15  battery: L and R, percentage and a thin bar each
 *   35  layer name in a rounded block, with layer pips; inverted = Caps Lock
 *   74  status line from the companion app, 3 lines x 10 characters
 *   109 speaker icon (slash when muted) and volume bar
 *   120 weather icon and temperature
 *   142 modifiers in home-row order: Win, Alt, Shift, Ctrl
 *
 * Companion app data (raw HID, 32-byte reports, first byte = type):
 *   0xAB volume  [AB, percent, muted]
 *   0xAF weather [AF, temperature (int8), condition (see enum wx)]
 *   0xB0 status  [B0, flags, line1[10], line2[10], line3[10]]
 *                flags bit 0: show line 1 inverted (an alert)
 * Host data is hidden again 65 s after the last report.
 */

#include <zephyr/kernel.h>
#include <zephyr/spinlock.h>
#include <zephyr/logging/log.h>
LOG_MODULE_DECLARE(zmk, CONFIG_ZMK_LOG_LEVEL);

#include <ctype.h>
#include <stdio.h>
#include <string.h>

#include <lvgl.h>

#include <dt-bindings/zmk/modifiers.h>
#include <zmk/display.h>
#include <zmk/endpoints.h>
#include <zmk/event_manager.h>
#include <zmk/events/endpoint_changed.h>
#include <zmk/events/keycode_state_changed.h>
#include <zmk/events/layer_state_changed.h>
#include <zmk/hid.h>
#include <zmk/keymap.h>

#if IS_ENABLED(CONFIG_USB_DEVICE_STACK)
#include <zmk/events/usb_conn_state_changed.h>
#include <zmk/usb.h>
#endif
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
#include <zmk/battery.h>
#include <zmk/events/battery_state_changed.h>
#endif
#if IS_ENABLED(CONFIG_ZMK_BLE)
#include <zmk/ble.h>
#include <zmk/events/ble_active_profile_changed.h>
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
#include <zmk/events/hid_indicators_changed.h>
#include <zmk/hid_indicators.h>
#endif
#if IS_ENABLED(CONFIG_RIZVI_VIEW_RAW_HID)
#include <raw_hid/events.h>
#endif

#define BATTERY_FETCHING                                                                           \
    (IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING) &&                                                   \
     IS_ENABLED(CONFIG_ZMK_SPLIT_BLE_CENTRAL_BATTERY_LEVEL_FETCHING))

/* On this panel LVGL "white" shows as black, so the dark theme draws
 * white-on-black in LVGL terms the other way round (as ZMK's nice_view). */
#if IS_ENABLED(CONFIG_RIZVI_VIEW_LIGHT)
#define BG lv_color_black()
#define FG lv_color_white()
#else
#define BG lv_color_white()
#define FG lv_color_black()
#endif

#define BUF 160 /* canvas is BUF x BUF; the portrait image uses x < 68 */
#define X0 3    /* left margin */
#define X1 65   /* right edge (exclusive) */
#define CW (X1 - X0)

#define HOST_TIMEOUT K_SECONDS(65)
#define CAPS_LOCK_BIT BIT(1)

LV_FONT_DECLARE(pixel_operator_mono_12);
#define SMALL (&pixel_operator_mono_12) /* 1 bpp, 6 px per character */

enum wx { WX_NONE, WX_SUN, WX_CLOUD, WX_RAIN, WX_SNOW };

struct state {
    uint8_t bat[2]; /* 0 = left (this half), 1 = right */
    bool bat_known[2];
    bool usb_selected;
    uint8_t profile;
    bool profile_connected;
    uint8_t layer;
    char layer_name[12];
    uint8_t mods; /* left and right folded together: MOD_L* bits */
    bool caps;
    bool host;
    bool vol_known;
    uint8_t volume;
    bool muted;
    bool temp_known;
    int8_t temp;
    uint8_t weather;
    uint8_t status_flags;
    char status[3][11];
};

static struct state st;
static struct k_spinlock lock;

#define LOCKED(code)                                                                               \
    do {                                                                                           \
        k_spinlock_key_t key_ = k_spin_lock(&lock);                                                \
        code;                                                                                      \
        k_spin_unlock(&lock, key_);                                                                \
    } while (0)

static lv_obj_t *canvas;
static lv_color_t cbuf[BUF * BUF];

/* ── Pixel art (# = ink) ────────────────────────────────────────── */

static const char *const ICON_BT[] = {
    "..#..", "..##.", "#.#.#", ".###.", "..#..", ".###.", "#.#.#", "..##.", "..#..",
};
static const char *const ICON_USB[] = {
    "...#...", "..###..", "...#..#", "#..#..#", "#..#.#.", ".#.##..",
    "..##...", "...#...", "..###..", "..###..",
};
static const char *const DOT_ON[] = {
    ".####.", "######", "######", "######", "######", ".####.",
};
static const char *const DOT_RING[] = {
    ".####.", "#....#", "#....#", "#....#", "#....#", ".####.",
};
static const char *const ICON_SPEAKER[] = {
    "...#", "..##", "####", "####", "####", "..##", "...#",
};
static const char *const ICON_X[] = {"#.#", ".#.", "#.#"};
static const char *const ICON_DEGREE[] = {".#.", "#.#", ".#."};
static const char *const ICON_SUN[] = {
    "....#....", ".#.....#.", "...###...", "..#####..", "#.#####.#",
    "..#####..", "...###...", ".#.....#.", "....#....",
};
static const char *const ICON_CLOUD[] = {
    "....###....", "..##...#...", ".#......##.", "#.........#", "#.........#", ".#########.",
};
static const char *const ICON_RAIN[] = {
    "....###....", "..##...#...", ".#......##.", "#.........#", ".#########.",
    "..#...#....", ".#...#...#.", ".......#...",
};
static const char *const ICON_SNOW[] = {
    "....###....", "..##...#...", ".#......##.", "#.........#", ".#########.",
    ".#...#...#.", "...#...#...", ".#...#...#.",
};
/* Modifiers, in home-row order A S D F = Win Alt Shift Ctrl. */
static const char *const MOD_WIN[] = {
    "###.###", "###.###", "###.###", ".......", "###.###", "###.###", "###.###",
};
static const char *const MOD_ALT[] = {
    "###..###", "...#....", "...#....", "....#...", "....#...", ".....###",
};
static const char *const MOD_SHIFT[] = {
    "...#...", "..#.#..", ".#...#.", "###.###", "..#.#..", "..#.#..", "..###..",
};
static const char *const MOD_CTRL[] = {"...#...", "..#.#..", ".#...#.", "#.....#"};

#define ICON(c, x, y, art, col) icon(c, x, y, art, ARRAY_SIZE(art), col)

static void icon(lv_obj_t *c, int x, int y, const char *const *rows, int n, lv_color_t col) {
    for (int r = 0; r < n; r++) {
        for (int i = 0; rows[r][i]; i++) {
            if (rows[r][i] == '#') {
                lv_canvas_set_px_color(c, x + i, y + r, col);
            }
        }
    }
}

static int icon_w(const char *const *rows) { return strlen(rows[0]); }

/* ── Drawing helpers ───────────────────────────────────────────── */

static void fill(lv_obj_t *c, int x, int y, int w, int h, lv_color_t col, int radius) {
    lv_draw_rect_dsc_t d;
    lv_draw_rect_dsc_init(&d);
    d.bg_color = col;
    d.radius = radius;
    lv_canvas_draw_rect(c, x, y, w, h, &d);
}

static void text(lv_obj_t *c, int x, int y, int w, const lv_font_t *font, lv_color_t col,
                 lv_text_align_t align, const char *s) {
    lv_draw_label_dsc_t d;
    lv_draw_label_dsc_init(&d);
    d.color = col;
    d.font = font;
    d.align = align;
    lv_canvas_draw_text(c, x, y, w, &d, s);
}

static int text_w(const lv_font_t *font, const char *s) {
    return lv_txt_get_width(s, strlen(s), font, 0, LV_TEXT_FLAG_NONE);
}

/* Dotted horizontal line: one pixel on, `gap` off. */
static void dots_h(lv_obj_t *c, int x, int y, int w, int gap, lv_color_t col) {
    for (int i = 0; i < w; i += gap + 1) {
        lv_canvas_set_px_color(c, x + i, y, col);
    }
}

/* Thin bar: dotted track with a solid fill of `pct` percent on top. */
static void bar(lv_obj_t *c, int x, int y, int w, int h, int pct, lv_color_t col) {
    dots_h(c, x, y + h - 1, w, 1, col);
    int fw = (w * CLAMP(pct, 0, 100) + 50) / 100;
    if (fw > 0) {
        fill(c, x, y, fw, h, col, 0);
    }
}

/* ── Sections ──────────────────────────────────────────────────── */

static void draw_connection(lv_obj_t *c, const struct state *s) {
    if (s->usb_selected) {
        ICON(c, X0, 2, ICON_USB, FG);
    } else {
        ICON(c, X0, 2, ICON_BT, FG);
    }

    /* Five profiles: the active one big (filled = connected, ring =
     * searching), the others a small dot. Slot 6 px, gap 1 px. */
    int x = X1 - (5 * 6 + 4);
    for (int i = 0; i < 5; i++, x += 7) {
        if (i != s->profile) {
            fill(c, x + 2, 6, 2, 2, FG, 0);
        } else if (s->profile_connected || s->usb_selected) {
            ICON(c, x, 4, DOT_ON, FG);
        } else {
            ICON(c, x, 4, DOT_RING, FG);
        }
    }
}

static void draw_battery(lv_obj_t *c, const struct state *s) {
    static const char *const side[2] = {"L", "R"};
    const int colw = (CW - 3) / 2; /* 29 px each, 3 px between */
    for (int i = 0; i < 2; i++) {
        int x = X0 + i * (colw + 3);
        char pct[6] = "--";
        if (s->bat_known[i]) {
            /* "100" alone: "100%" would not fit beside the label. */
            snprintf(pct, sizeof(pct), s->bat[i] >= 100 ? "%u" : "%u%%", s->bat[i]);
        }
        text(c, x, 15, colw, SMALL, FG, LV_TEXT_ALIGN_LEFT, side[i]);
        text(c, x, 15, colw, SMALL, FG, LV_TEXT_ALIGN_RIGHT, pct);
        bar(c, x, 26, colw, 2, s->bat_known[i] ? s->bat[i] : 0, FG);
    }
}

static void draw_layer(lv_obj_t *c, const struct state *s) {
    const int y = 35, h = 32;
    lv_color_t ink = FG;
    if (s->caps) {
        fill(c, X0, y, CW, h, FG, 5);
        ink = BG;
    }

    const lv_font_t *font = &lv_font_montserrat_16;
    if (text_w(font, s->layer_name) > CW - 6) {
        font = &lv_font_montserrat_14;
    }
    text(c, X0, y + 4, CW, font, ink, LV_TEXT_ALIGN_CENTER, s->layer_name);

    /* One pip per layer: the active one solid, the others a hairline. */
    const int n = MIN(ZMK_KEYMAP_LAYERS_LEN, 6), pw = 8, gap = 3;
    int x = X0 + (CW - (n * pw + (n - 1) * gap)) / 2;
    for (int i = 0; i < n; i++, x += pw + gap) {
        if (i == s->layer) {
            fill(c, x, y + h - 7, pw, 3, ink, 0);
        } else {
            fill(c, x, y + h - 5, pw, 1, ink, 0);
        }
    }
}

static void draw_status(lv_obj_t *c, const struct state *s) {
    for (int i = 0; i < 3; i++) {
        int y = 74 + i * 11;
        if (i == 0 && (s->status_flags & BIT(0)) && s->status[0][0]) {
            fill(c, X0, y - 1, CW, 11, FG, 2);
            text(c, X0 + 1, y, CW - 1, SMALL, BG, LV_TEXT_ALIGN_LEFT, s->status[0]);
        } else {
            text(c, X0, y, CW, SMALL, FG, LV_TEXT_ALIGN_LEFT, s->status[i]);
        }
    }
}

static void draw_volume(lv_obj_t *c, const struct state *s) {
    ICON(c, X0, 109, ICON_SPEAKER, FG);
    if (s->muted) {
        ICON(c, X0 + 5, 111, ICON_X, FG);
    }
    bar(c, X0 + 10, 111, CW - 10, 3, s->volume, FG);
}

static void draw_weather(lv_obj_t *c, const struct state *s) {
    int x = X0;
    switch (s->weather) {
    case WX_SUN:
        ICON(c, x, 122, ICON_SUN, FG);
        x += icon_w(ICON_SUN) + 4;
        break;
    case WX_CLOUD:
        ICON(c, x, 124, ICON_CLOUD, FG);
        x += icon_w(ICON_CLOUD) + 4;
        break;
    case WX_RAIN:
        ICON(c, x, 122, ICON_RAIN, FG);
        x += icon_w(ICON_RAIN) + 4;
        break;
    case WX_SNOW:
        ICON(c, x, 122, ICON_SNOW, FG);
        x += icon_w(ICON_SNOW) + 4;
        break;
    default:
        break;
    }

    char t[6];
    snprintf(t, sizeof(t), "%d", s->temp);
    text(c, x, 120, X1 - x, &lv_font_montserrat_16, FG, LV_TEXT_ALIGN_LEFT, t);
    x += text_w(&lv_font_montserrat_16, t) + 1;
    ICON(c, x, 122, ICON_DEGREE, FG);
    text(c, x + 4, 123, X1 - x - 4, SMALL, FG, LV_TEXT_ALIGN_LEFT, "C");
}

static void draw_mods(lv_obj_t *c, const struct state *s) {
    static const struct {
        uint8_t bit;
        const char *const *art;
        uint8_t w, h;
    } mods[] = {
        {MOD_LGUI, MOD_WIN, 7, ARRAY_SIZE(MOD_WIN)},
        {MOD_LALT, MOD_ALT, 8, ARRAY_SIZE(MOD_ALT)},
        {MOD_LSFT, MOD_SHIFT, 7, ARRAY_SIZE(MOD_SHIFT)},
        {MOD_LCTL, MOD_CTRL, 7, ARRAY_SIZE(MOD_CTRL)},
    };
    const int bw = 14, bh = 15, gap = 2, y = 143;
    for (int i = 0; i < 4; i++) {
        int x = X0 + i * (bw + gap);
        bool on = s->mods & mods[i].bit;
        if (on) {
            fill(c, x, y, bw, bh, FG, 2);
        }
        icon(c, x + (bw - mods[i].w) / 2, y + (bh - mods[i].h) / 2, mods[i].art, mods[i].h,
             on ? BG : FG);
    }
}

static void rotate(void) {
    static lv_color_t tmp[BUF * BUF];
    memcpy(tmp, cbuf, sizeof(tmp));
    lv_img_dsc_t img = {
        .header.cf = LV_IMG_CF_TRUE_COLOR,
        .header.w = BUF,
        .header.h = BUF,
        .data = (const uint8_t *)tmp,
    };
    lv_canvas_fill_bg(canvas, BG, LV_OPA_COVER);
    lv_canvas_transform(canvas, &img, 900, LV_IMG_ZOOM_NONE, -1, 0, BUF / 2, BUF / 2, false);
}

static void draw(void) {
    struct state s;
    LOCKED(s = st);

    fill(canvas, 0, 0, BUF, BUF, BG, 0);
    draw_connection(canvas, &s);
    draw_battery(canvas, &s);
    dots_h(canvas, X0, 31, CW, 2, FG);
    draw_layer(canvas, &s);
    dots_h(canvas, X0, 70, CW, 2, FG);
    if (s.host) {
        draw_status(canvas, &s);
        if (s.vol_known) {
            draw_volume(canvas, &s);
        }
        if (s.temp_known) {
            draw_weather(canvas, &s);
        }
    }
    draw_mods(canvas, &s);
    rotate();
}

static void redraw_cb(struct k_work *work) { draw(); }
K_WORK_DEFINE(rizvi_view_redraw_work, redraw_cb);

static void redraw(void) {
    if (zmk_display_is_initialized()) {
        k_work_submit_to_queue(zmk_display_work_q(), &rizvi_view_redraw_work);
    }
}

/* ── State from ZMK ────────────────────────────────────────────── */

static void read_output(void) {
    bool usb = zmk_endpoints_selected().transport == ZMK_TRANSPORT_USB;
    uint8_t profile = 0;
    bool connected = false;
#if IS_ENABLED(CONFIG_ZMK_BLE)
    profile = zmk_ble_active_profile_index();
    connected = zmk_ble_active_profile_is_connected();
#endif
    LOCKED(st.usb_selected = usb; st.profile = profile; st.profile_connected = connected);
}

static void read_layer(void) {
    zmk_keymap_layer_index_t index = zmk_keymap_highest_layer_active();
    const char *name = zmk_keymap_layer_name(zmk_keymap_layer_index_to_id(index));
    char buf[sizeof(st.layer_name)];
    if (name && name[0]) {
        strncpy(buf, name, sizeof(buf) - 1);
        buf[sizeof(buf) - 1] = '\0';
    } else {
        snprintf(buf, sizeof(buf), "LAYER %u", index);
    }
    for (char *p = buf; *p; p++) {
        *p = toupper((unsigned char)*p);
    }
    LOCKED(st.layer = index; memcpy(st.layer_name, buf, sizeof(buf)));
}

static uint8_t read_mods(void) {
    zmk_mod_flags_t m = zmk_hid_get_explicit_mods();
    return (m | (m >> 4)) & 0x0F;
}

static bool read_caps(void) {
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
    return zmk_hid_indicators_get_current_profile() & CAPS_LOCK_BIT;
#else
    return false;
#endif
}

/* ── Companion app ─────────────────────────────────────────────── */

#if IS_ENABLED(CONFIG_RIZVI_VIEW_RAW_HID)

static void host_timeout_cb(struct k_work *work) {
    LOCKED(st.host = false);
    redraw();
}
K_WORK_DEFINE(rizvi_view_host_timeout_work, host_timeout_cb);

static void host_timer_cb(struct k_timer *t) { k_work_submit(&rizvi_view_host_timeout_work); }
K_TIMER_DEFINE(rizvi_view_host_timer, host_timer_cb, NULL);

static void copy_line(char dst[11], const uint8_t *src) {
    for (int i = 0; i < 10; i++) {
        char ch = src[i];
        dst[i] = (ch >= 0x20 && ch < 0x7F) ? ch : '\0';
        if (!dst[i]) {
            break;
        }
    }
    dst[10] = '\0';
    /* Trailing spaces would only waste drawing time. */
    for (int i = strlen(dst) - 1; i >= 0 && dst[i] == ' '; i--) {
        dst[i] = '\0';
    }
}

/* Returns true if the screen needs a redraw. */
static bool handle_host(const uint8_t *d, uint8_t len) {
    if (len < 2) {
        return false;
    }
    k_timer_start(&rizvi_view_host_timer, HOST_TIMEOUT, K_NO_WAIT);

    bool was_host;
    LOCKED(was_host = st.host; st.host = true);

    switch (d[0]) {
    case 0xAB: /* volume */
        LOCKED(st.vol_known = true; st.volume = MIN(d[1], 100); st.muted = len > 2 && d[2]);
        return true;
    case 0xAF: /* weather */
        LOCKED(st.temp_known = true; st.temp = (int8_t)d[1];
               st.weather = len > 2 && d[2] <= WX_SNOW ? d[2] : WX_NONE);
        return true;
    case 0xB0: { /* status line */
        if (len < 32) {
            return !was_host;
        }
        char lines[3][11];
        for (int i = 0; i < 3; i++) {
            copy_line(lines[i], &d[2 + i * 10]);
        }
        LOCKED(st.status_flags = d[1]; memcpy(st.status, lines, sizeof(lines)));
        return true;
    }
    default:
        /* Time and other reports only keep the connection alive. */
        return !was_host;
    }
}

#endif /* CONFIG_RIZVI_VIEW_RAW_HID */

/* ── Event listener ────────────────────────────────────────────── */

static int screen_listener(const zmk_event_t *eh) {
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
    const struct zmk_battery_state_changed *b = as_zmk_battery_state_changed(eh);
    if (b) {
        uint8_t v = b->state_of_charge;
        LOCKED(st.bat[0] = v; st.bat_known[0] = true);
        redraw();
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
#if BATTERY_FETCHING
    const struct zmk_peripheral_battery_state_changed *pb =
        as_zmk_peripheral_battery_state_changed(eh);
    if (pb) {
        if (pb->source == 0) {
            uint8_t v = pb->state_of_charge;
            LOCKED(st.bat[1] = v; st.bat_known[1] = true);
            redraw();
        }
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
    if (as_zmk_layer_state_changed(eh)) {
        read_layer();
        redraw();
        return ZMK_EV_EVENT_BUBBLE;
    }
    if (as_zmk_keycode_state_changed(eh)) {
        uint8_t m = read_mods();
        bool changed;
        LOCKED(changed = st.mods != m; st.mods = m);
        if (changed) {
            redraw();
        }
        return ZMK_EV_EVENT_BUBBLE;
    }
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
    const struct zmk_hid_indicators_changed *ind = as_zmk_hid_indicators_changed(eh);
    if (ind) {
        bool caps = ind->indicators & CAPS_LOCK_BIT;
        LOCKED(st.caps = caps);
        redraw();
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
#if IS_ENABLED(CONFIG_RIZVI_VIEW_RAW_HID)
    const struct raw_hid_received_event *raw = as_raw_hid_received_event(eh);
    if (raw) {
        if (handle_host(raw->data, raw->length)) {
            redraw();
        }
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
    /* Endpoint, BLE profile or USB change. A new endpoint may also bring a
     * different host's Caps Lock state. */
    read_output();
    bool caps = read_caps();
    LOCKED(st.caps = caps);
    redraw();
    return ZMK_EV_EVENT_BUBBLE;
}

ZMK_LISTENER(rizvi_view, screen_listener);
ZMK_SUBSCRIPTION(rizvi_view, zmk_layer_state_changed);
ZMK_SUBSCRIPTION(rizvi_view, zmk_keycode_state_changed);
ZMK_SUBSCRIPTION(rizvi_view, zmk_endpoint_changed);
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
ZMK_SUBSCRIPTION(rizvi_view, zmk_battery_state_changed);
#endif
#if BATTERY_FETCHING
ZMK_SUBSCRIPTION(rizvi_view, zmk_peripheral_battery_state_changed);
#endif
#if IS_ENABLED(CONFIG_USB_DEVICE_STACK)
ZMK_SUBSCRIPTION(rizvi_view, zmk_usb_conn_state_changed);
#endif
#if IS_ENABLED(CONFIG_ZMK_BLE)
ZMK_SUBSCRIPTION(rizvi_view, zmk_ble_active_profile_changed);
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
ZMK_SUBSCRIPTION(rizvi_view, zmk_hid_indicators_changed);
#endif
#if IS_ENABLED(CONFIG_RIZVI_VIEW_RAW_HID)
ZMK_SUBSCRIPTION(rizvi_view, raw_hid_received_event);
#endif

/* ── Entry point, called by ZMK on the display work queue ──────── */

lv_obj_t *zmk_display_status_screen(void) {
    lv_obj_t *screen = lv_obj_create(NULL);

    lv_obj_t *box = lv_obj_create(screen);
    lv_obj_set_size(box, BUF, 68);
    lv_obj_align(box, LV_ALIGN_TOP_LEFT, 0, 0);

    canvas = lv_canvas_create(box);
    lv_obj_align(canvas, LV_ALIGN_TOP_LEFT, 0, 0);
    lv_canvas_set_buffer(canvas, cbuf, BUF, BUF, LV_IMG_CF_TRUE_COLOR);

#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
    uint8_t left = zmk_battery_state_of_charge();
    LOCKED(st.bat[0] = left; st.bat_known[0] = true);
#endif
    read_output();
    read_layer();
    uint8_t mods = read_mods();
    bool caps = read_caps();
    LOCKED(st.mods = mods; st.caps = caps);

    draw();
    return screen;
}
