/*
 * Rizvi screen for the right (peripheral) nice!view: Hammerbeam's art under
 * a status strip drawn the same way as the left screen (screen.c).
 *
 * Portrait canvas, 68 x 160, rotated into the 160 x 68 panel. Rows, top to
 * bottom (y in portrait pixels):
 *
 *   2   link to the left half (filled halves = linked, hollow = not),
 *       Caps Lock box while it is on, battery percentage with a bolt while
 *       this half is on USB power
 *   13  thin battery bar
 *   20  the picture, 68 x 140, one of 30 in a shuffled order; a new one every
 *       CONFIG_RIZVI_VIEW_ART_SECONDS. While you type it dissolves in through
 *       a 4 x 4 ordered dither; while the keyboard is idle it cuts, which costs
 *       one redraw instead of eight.
 *
 * This half has no USB stack, so "on USB power" is read from the nRF52840's
 * VBUS detector, every 5 s.
 */

#include <zephyr/kernel.h>
#include <zephyr/random/random.h>
#include <zephyr/spinlock.h>
#include <zephyr/logging/log.h>
LOG_MODULE_DECLARE(zmk, CONFIG_ZMK_LOG_LEVEL);

#if defined(CONFIG_SOC_FAMILY_NRF)
#include <nrfx.h> /* NRF_POWER, for the VBUS detector */
#endif
#include <stdio.h>
#include <string.h>

#include <lvgl.h>

#include <zmk/activity.h>
#include <zmk/display.h>
#include <zmk/event_manager.h>
#include <zmk/events/split_peripheral_status_changed.h>
#include <zmk/split/bluetooth/peripheral.h>

#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
#include <zmk/battery.h>
#include <zmk/events/battery_state_changed.h>
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
#include <zmk/events/hid_indicators_changed.h>
#endif

#include "art.h"

/* On this panel LVGL "white" shows as black, so the dark theme draws
 * white-on-black in LVGL terms the other way round (as ZMK's nice_view). */
#if IS_ENABLED(CONFIG_RIZVI_VIEW_LIGHT)
#define BG lv_color_black()
#define FG lv_color_white()
#else
#define BG lv_color_white()
#define FG lv_color_black()
#endif
/* The picture keeps its own colours in either theme. */
#define PANEL_BLACK lv_color_white()
#define PANEL_WHITE lv_color_black()

#define BUF 160 /* canvas is BUF x BUF; the portrait image uses x < 68 */
#define X0 3    /* left margin */
#define X1 65   /* right edge (exclusive) */
#define CW (X1 - X0)
#define ART_Y (BUF - ART_W) /* 20: the picture fills the rest */

#define FADE_STEPS 8
#define FADE_FRAME K_MSEC(60)
#define ART_PERIOD K_SECONDS(CONFIG_RIZVI_VIEW_ART_SECONDS)
#define VBUS_POLL K_SECONDS(5)
#define CAPS_LOCK_BIT BIT(1)

LV_FONT_DECLARE(pixel_operator_mono_12);
#define SMALL (&pixel_operator_mono_12) /* 1 bpp, 6 px per character */

struct state {
    uint8_t bat;
    bool bat_known;
    bool vbus;   /* on USB power */
    bool linked; /* connected to the left half */
    bool caps;
};

static struct state st;
static struct k_spinlock lock;

#define LOCKED(code)                                                                               \
    do {                                                                                           \
        k_spinlock_key_t key_ = k_spin_lock(&lock);                                                \
        code;                                                                                      \
        k_spin_unlock(&lock, key_);                                                                \
    } while (0)

/* Slideshow, only touched on the display work queue. */
static uint8_t deck[ART_COUNT];
static uint8_t deck_pos = ART_COUNT; /* empty: shuffle before the first draw */
static uint8_t cur, prev;
static uint8_t fade = FADE_STEPS; /* FADE_STEPS = no dissolve under way */

static lv_obj_t *canvas;
static lv_color_t cbuf[BUF * BUF];

/* ── Pixel art (# = ink) ────────────────────────────────────────── */

/* The two halves of the keyboard: joined and filled while linked, hollow
 * with a gap while not (as the left screen's filled and ring profile dots). */
static const char *const ICON_LINKED[] = {
    ".##.....##.", "####...####", "####...####", "###########",
    "####...####", "####...####", ".##.....##.",
};
static const char *const ICON_UNLINKED[] = {
    ".##.....##.", "#..#...#..#", "#..#...#..#", "#..#.#.#..#",
    "#..#...#..#", "#..#...#..#", ".##.....##.",
};
static const char *const ICON_BOLT[] = {
    "...##", "..##.", ".##..", "#####", "..##.", ".##..", "##...",
};
static const char *const ICON_CAPS[] = {
    "...#...", "..#.#..", ".#...#.", "###.###", "..#.#..", "..###..", ".......", "..###..",
};

/* 4 x 4 ordered dither: a pixel takes the new picture once the dissolve
 * reaches its threshold, so every step adds an even sprinkle. */
static const uint8_t BAYER[4][4] = {
    {0, 8, 2, 10},
    {12, 4, 14, 6},
    {3, 11, 1, 9},
    {15, 7, 13, 5},
};

/* ── Drawing helpers (as in screen.c) ──────────────────────────── */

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
    d.flag = LV_TEXT_FLAG_EXPAND; /* one line, never wrapped */
    lv_canvas_draw_text(c, x, y, w, &d, s);
}

static int text_w(const lv_font_t *font, const char *s) {
    return lv_txt_get_width(s, strlen(s), font, 0, LV_TEXT_FLAG_NONE);
}

/* Thin bar: dotted track with a solid fill of `pct` percent on top. */
static void bar(lv_obj_t *c, int x, int y, int w, int h, int pct, lv_color_t col) {
    for (int i = 0; i < w; i += 2) {
        lv_canvas_set_px_color(c, x + i, y + h - 1, col);
    }
    int fw = (w * CLAMP(pct, 0, 100) + 50) / 100;
    if (fw > 0) {
        fill(c, x, y, fw, h, col, 0);
    }
}

/* ── Sections ──────────────────────────────────────────────────── */

static void draw_status(lv_obj_t *c, const struct state *s) {
    if (s->linked) {
        ICON(c, X0, 3, ICON_LINKED, FG);
    } else {
        ICON(c, X0, 3, ICON_UNLINKED, FG);
    }

    if (s->caps) {
        const int x = X0 + icon_w(ICON_LINKED) + 4, w = 13, h = 11;
        fill(c, x, 1, w, h, FG, 2);
        ICON(c, x + (w - icon_w(ICON_CAPS)) / 2, 2, ICON_CAPS, BG);
    }

    char pct[6] = "--";
    if (s->bat_known) {
        snprintf(pct, sizeof(pct), "%u%%", s->bat);
    }
    text(c, X0, 2, CW, SMALL, FG, LV_TEXT_ALIGN_RIGHT, pct);
    if (s->vbus) {
        ICON(c, X1 - text_w(SMALL, pct) - 3 - icon_w(ICON_BOLT), 3, ICON_BOLT, FG);
    }
    bar(c, X0, 13, CW, 2, s->bat_known ? s->bat : 0, FG);
}

static bool art_px(uint8_t pic, int x, int y) {
    return rizvi_art[pic][y * ART_STRIDE + x / 8] & BIT(7 - x % 8);
}

/* The picture is stored landscape; landscape (x, y) is portrait
 * (y, BUF - 1 - x), so its top edge (the signature) lands under the strip. */
static void draw_art(void) {
    int level = fade * 16 / FADE_STEPS;
    for (int y = 0; y < ART_H; y++) {
        for (int x = 0; x < ART_W; x++) {
            int px = y, py = BUF - 1 - x;
            uint8_t pic = level >= 16 || BAYER[py % 4][px % 4] < level ? cur : prev;
            cbuf[py * BUF + px] = art_px(pic, x, y) ? PANEL_BLACK : PANEL_WHITE;
        }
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
    draw_status(canvas, &s);
    draw_art();
    rotate();
}

static void redraw_cb(struct k_work *work) { draw(); }
K_WORK_DEFINE(rizvi_art_redraw_work, redraw_cb);

static void redraw(void) {
    if (zmk_display_is_initialized()) {
        k_work_submit_to_queue(zmk_display_work_q(), &rizvi_art_redraw_work);
    }
}

/* ── Slideshow ─────────────────────────────────────────────────── */

/* Every picture once per round, in a new order each round, never the same
 * one twice in a row across rounds. */
static uint8_t next_picture(void) {
    if (deck_pos >= ART_COUNT) {
        for (int i = 0; i < ART_COUNT; i++) {
            deck[i] = i;
        }
        for (int i = ART_COUNT - 1; i > 0; i--) {
            int j = sys_rand32_get() % (i + 1);
            uint8_t t = deck[i];
            deck[i] = deck[j];
            deck[j] = t;
        }
        if (deck[0] == cur) {
            deck[0] = deck[ART_COUNT - 1];
            deck[ART_COUNT - 1] = cur;
        }
        deck_pos = 0;
    }
    return deck[deck_pos++];
}

static void slide_cb(struct k_work *work);
K_WORK_DELAYABLE_DEFINE(rizvi_art_slide_work, slide_cb);

static void slide_cb(struct k_work *work) {
    if (fade < FADE_STEPS) {
        fade++;
    } else {
        prev = cur;
        cur = next_picture();
        fade = zmk_activity_get_state() == ZMK_ACTIVITY_ACTIVE ? 1 : FADE_STEPS;
    }
    draw();
    k_work_schedule_for_queue(zmk_display_work_q(), &rizvi_art_slide_work,
                              fade < FADE_STEPS ? FADE_FRAME : ART_PERIOD);
}

/* ── USB power ─────────────────────────────────────────────────── */

static bool read_vbus(void) {
#if defined(POWER_USBREGSTATUS_VBUSDETECT_Msk)
    return NRF_POWER->USBREGSTATUS & POWER_USBREGSTATUS_VBUSDETECT_Msk;
#else
    return false;
#endif
}

static void vbus_cb(struct k_work *work);
K_WORK_DELAYABLE_DEFINE(rizvi_art_vbus_work, vbus_cb);

static void vbus_cb(struct k_work *work) {
    bool v = read_vbus();
    bool changed;
    LOCKED(changed = st.vbus != v; st.vbus = v);
    if (changed) {
        redraw();
    }
    k_work_schedule(&rizvi_art_vbus_work, VBUS_POLL);
}

/* ── Event listener ────────────────────────────────────────────── */

static int art_listener(const zmk_event_t *eh) {
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
    const struct zmk_battery_state_changed *b = as_zmk_battery_state_changed(eh);
    if (b) {
        uint8_t v = b->state_of_charge;
        LOCKED(st.bat = v; st.bat_known = true);
        redraw();
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
    const struct zmk_hid_indicators_changed *ind = as_zmk_hid_indicators_changed(eh);
    if (ind) {
        bool caps = ind->indicators & CAPS_LOCK_BIT;
        LOCKED(st.caps = caps);
        redraw();
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
    const struct zmk_split_peripheral_status_changed *link =
        as_zmk_split_peripheral_status_changed(eh);
    if (link) {
        bool linked = link->connected;
        /* Caps Lock is only known while linked. */
        LOCKED(st.linked = linked; st.caps = st.caps && linked);
        redraw();
    }
    return ZMK_EV_EVENT_BUBBLE;
}

ZMK_LISTENER(rizvi_art, art_listener);
ZMK_SUBSCRIPTION(rizvi_art, zmk_split_peripheral_status_changed);
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
ZMK_SUBSCRIPTION(rizvi_art, zmk_battery_state_changed);
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
ZMK_SUBSCRIPTION(rizvi_art, zmk_hid_indicators_changed);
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
    uint8_t bat = zmk_battery_state_of_charge();
    LOCKED(st.bat = bat; st.bat_known = true);
#endif
    bool linked = zmk_split_bt_peripheral_is_connected();
    bool vbus = read_vbus();
    LOCKED(st.linked = linked; st.vbus = vbus);

    cur = prev = next_picture();
    draw();
    k_work_schedule_for_queue(zmk_display_work_q(), &rizvi_art_slide_work, ART_PERIOD);
    k_work_schedule(&rizvi_art_vbus_work, VBUS_POLL);
    return screen;
}
