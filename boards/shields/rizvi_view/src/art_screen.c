/*
 * Rizvi screen for the right (peripheral) nice!view: Hammerbeam's art under
 * a status strip drawn the same way as the left screen, with falling sand
 * and Game of Life on top.
 *
 * Read in portrait, 68 x 160. Rows, top to bottom (y in portrait pixels):
 *
 *   2   link to the left half (filled halves = linked, hollow = not),
 *       Caps Lock box while it is on, battery percentage with a bolt while
 *       this half is on USB power
 *   13  thin battery bar
 *   20  the picture, 68 x 140, one of 30 in a shuffled order; a new one every
 *       CONFIG_RIZVI_VIEW_ART_SECONDS
 *
 * Sand: every key pressed on this half drops a grain (2 x 2 px) from that
 * key's own column, so the pile that grows over the picture is a map of the
 * keys you use. A grain is drawn in the opposite ink to the picture under
 * it, so it shows on dark and light parts alike.
 *
 * Life: after a minute without a key on this half, the picture comes alive:
 * every 2 x 2 block with an edge in it (some ink, not all) and every grain
 * of sand becomes a Game of Life cell. It runs until it dies out, settles
 * into a loop, or a minute is up, then the next picture dissolves in. A key
 * stops it at once.
 *
 * Changes of picture dissolve in through a 4 x 4 ordered dither while you
 * are typing, and cut straight over while you are not.
 *
 * Drawing: the panel is landscape 160 x 68; portrait (x, y) is landscape
 * (159 - y, x). The picture and the sand are written straight into the
 * canvas buffer; only the status strip is drawn with LVGL, on a small
 * portrait canvas that is copied in turned. No full-screen rotation per
 * frame, so the sand can move at 20 frames a second cheaply.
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

#include <zmk/display.h>
#include <zmk/event_manager.h>
#include <zmk/events/position_state_changed.h>
#include <zmk/events/split_peripheral_status_changed.h>
#include <zmk/physical_layouts.h>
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
#define DARK_THEME false
#else
#define BG lv_color_white()
#define FG lv_color_black()
#define DARK_THEME true
#endif
/* The picture keeps its own colours in either theme. */
#define PANEL_BLACK lv_color_white()
#define PANEL_WHITE lv_color_black()

#define PANEL_W 160 /* landscape */
#define PANEL_H 68
#define STRIP_W 68 /* status strip, portrait */
#define STRIP_H (PANEL_W - ART_W) /* 20 */
#define X0 3                      /* strip margins */
#define X1 65
#define CW (X1 - X0)

/* Sand and Life share one grid of 2 x 2 px cells over the picture,
 * portrait: COLS across, ROWS down. */
#define CELL 2
#define COLS (ART_H / CELL) /* 34 */
#define ROWS (ART_W / CELL) /* 70 */

#define FADE_STEPS 8
#define FRAME_MS 50      /* sand and dissolve */
#define LIFE_FRAME_MS 125 /* 8 generations a second */
#define ART_PERIOD_MS (CONFIG_RIZVI_VIEW_ART_SECONDS * 1000)
#define QUIET_MS 60000   /* no key on this half for this long: Life */
#define LIFE_MAX_MS 60000
#define LIFE_LINGER 8    /* generations shown after it settles */
#define VBUS_POLL K_SECONDS(5)
#define CAPS_LOCK_BIT BIT(1)
#define RIGHT_HALF_MIN_X 700 /* physical layout x (1/100 key) of this half */
#define PENDING_MAX 16

LV_FONT_DECLARE(pixel_operator_mono_12);
#define SMALL (&pixel_operator_mono_12) /* 1 bpp, 6 px per character */

/* ── State shared with the event threads ──────────────────────────── */

struct state {
    uint8_t bat;
    bool bat_known;
    bool vbus;   /* on USB power */
    bool linked; /* connected to the left half */
    bool caps;
    bool status_dirty;
    /* Keys pressed since the last frame, as sand columns. */
    uint8_t pending[PENDING_MAX];
    uint8_t pending_n;
    int64_t last_key; /* uptime, ms */
    bool life_armed;  /* a key since the last Life */
};

static struct state st;
static struct k_spinlock lock;

#define LOCKED(code)                                                                               \
    do {                                                                                           \
        k_spinlock_key_t key_ = k_spin_lock(&lock);                                                \
        code;                                                                                      \
        k_spin_unlock(&lock, key_);                                                                \
    } while (0)

/* ── Display-queue state: only touched by tick() and the entry point ── */

static lv_obj_t *canvas, *strip;
static lv_color_t buf[PANEL_W * PANEL_H];
static lv_color_t strip_buf[STRIP_W * STRIP_H];

/* The picture layer, landscape [y][x], 1 = black on the panel: what is
 * showing now (base) and what was showing when a dissolve began (snap). */
static uint8_t base[ART_H][ART_W];
static uint8_t snap[ART_H][ART_W];
static uint8_t fade = FADE_STEPS; /* FADE_STEPS = no dissolve under way */

static uint8_t sand[ROWS][COLS];
static bool sand_moving;

static uint8_t life[ROWS][COLS], life_next[ROWS][COLS];
static bool life_on;
static int64_t life_until;
static uint32_t life_hash[4];
static uint8_t life_linger;

static uint8_t deck[ART_COUNT];
static uint8_t deck_pos = ART_COUNT; /* empty: shuffle before the first picture */
static uint8_t cur;
static int64_t next_pic_at;

/* Key position to sand column, from the physical layout. */
static const struct zmk_key_physical_attrs *keys;
static size_t keys_len;
static int key_x_min, key_x_max;

static uint32_t rng = 0x9e3779b9;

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

/* ── Small helpers ─────────────────────────────────────────────── */

/* xorshift32: plenty for sand, and cheaper than the hardware RNG. */
static uint32_t rnd(void) {
    rng ^= rng << 13;
    rng ^= rng >> 17;
    rng ^= rng << 5;
    return rng;
}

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

/* ── Status strip ──────────────────────────────────────────────── */

static void draw_strip(const struct state *s) {
    lv_obj_t *c = strip;
    fill(c, 0, 0, STRIP_W, STRIP_H, BG, 0);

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

    /* Portrait (x, y) is landscape (159 - y, x). */
    for (int y = 0; y < STRIP_H; y++) {
        for (int x = 0; x < STRIP_W; x++) {
            buf[x * PANEL_W + (PANEL_W - 1 - y)] = strip_buf[y * STRIP_W + x];
        }
    }
}

/* ── Picture layer ─────────────────────────────────────────────── */

static void load_picture(uint8_t pic) {
    for (int y = 0; y < ART_H; y++) {
        for (int x = 0; x < ART_W; x++) {
            base[y][x] = (rizvi_art[pic][y * ART_STRIDE + x / 8] >> (7 - x % 8)) & 1;
        }
    }
}

/* Sand cell (cx, cy), portrait, covers landscape x 139 - 2cy - {0,1},
 * y 2cx + {0,1}. */
#define CELL_LX(cy) (ART_W - CELL - (cy) * CELL)
#define CELL_LY(cx) ((cx) * CELL)

static int base_ink(int cx, int cy) {
    int lx = CELL_LX(cy), ly = CELL_LY(cx);
    return base[ly][lx] + base[ly][lx + 1] + base[ly + 1][lx] + base[ly + 1][lx + 1];
}

static void load_life_frame(void) {
    uint8_t on = DARK_THEME ? 0 : 1; /* a live cell: white on dark, black on light */
    for (int cy = 0; cy < ROWS; cy++) {
        for (int cx = 0; cx < COLS; cx++) {
            uint8_t v = life[cy][cx] ? on : !on;
            int lx = CELL_LX(cy), ly = CELL_LY(cx);
            base[ly][lx] = base[ly][lx + 1] = base[ly + 1][lx] = base[ly + 1][lx + 1] = v;
        }
    }
}

/* Start a dissolve from what is showing now to whatever base becomes next. */
static void begin_change(bool smooth) {
    memcpy(snap, base, sizeof(snap));
    fade = smooth ? 1 : FADE_STEPS;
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
            int j = rnd() % (i + 1);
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

static void show_next_picture(bool smooth, int64_t now) {
    begin_change(smooth);
    cur = next_picture();
    load_picture(cur);
    next_pic_at = now + ART_PERIOD_MS;
}

/* ── Sand ──────────────────────────────────────────────────────── */

static int key_column(uint32_t position) {
    if (keys && position < keys_len && keys[position].x >= RIGHT_HALF_MIN_X &&
        key_x_max > key_x_min) {
        int mid = keys[position].x + keys[position].width / 2;
        return CLAMP((mid - key_x_min) * COLS / (key_x_max - key_x_min), 0, COLS - 1);
    }
    return position % COLS;
}

static void drop_grain(int col) {
    /* A column either side at random, so a key's grains spread a little. */
    col = CLAMP(col + (int)(rnd() % 3) - 1, 0, COLS - 1);
    if (!sand[0][col]) {
        sand[0][col] = 1;
        sand_moving = true;
    }
}

/* One step of falling sand: straight down if free, else diagonally down to
 * a free side. Bottom row first, so each grain moves at most once. */
static bool sand_step(void) {
    bool moved = false;
    bool ltr = rnd() & 1;
    for (int cy = ROWS - 2; cy >= 0; cy--) {
        for (int i = 0; i < COLS; i++) {
            int cx = ltr ? i : COLS - 1 - i;
            if (!sand[cy][cx]) {
                continue;
            }
            if (!sand[cy + 1][cx]) {
                sand[cy][cx] = 0;
                sand[cy + 1][cx] = 1;
                moved = true;
                continue;
            }
            int d = (rnd() & 1) ? 1 : -1;
            for (int k = 0; k < 2; k++, d = -d) {
                int nx = cx + d;
                if (nx >= 0 && nx < COLS && !sand[cy + 1][nx] && !sand[cy][nx]) {
                    sand[cy][cx] = 0;
                    sand[cy + 1][nx] = 1;
                    moved = true;
                    break;
                }
            }
        }
    }
    return moved;
}

/* ── Life ──────────────────────────────────────────────────────── */

static void start_life(int64_t now) {
    int alive = 0;
    for (int cy = 0; cy < ROWS; cy++) {
        for (int cx = 0; cx < COLS; cx++) {
            int ink = base_ink(cx, cy);
            life[cy][cx] = sand[cy][cx] || (ink > 0 && ink < 4);
            alive += life[cy][cx];
        }
    }
    memset(sand, 0, sizeof(sand));
    sand_moving = false;
    if (!alive) {
        return;
    }
    life_on = true;
    life_until = now + LIFE_MAX_MS;
    life_linger = 0;
    memset(life_hash, 0, sizeof(life_hash));
    begin_change(false); /* the first generation is the picture's own edges */
    load_life_frame();
}

static void end_life(int64_t now) {
    life_on = false;
    show_next_picture(true, now);
}

/* One generation on a torus. Returns false once it has died out or has
 * settled (the same as 1 to 4 generations ago) and lingered a moment. */
static bool life_step(void) {
    uint32_t h = 2166136261u; /* FNV-1a of the new generation */
    int alive = 0;
    for (int cy = 0; cy < ROWS; cy++) {
        int up = (cy + ROWS - 1) % ROWS, dn = (cy + 1) % ROWS;
        for (int cx = 0; cx < COLS; cx++) {
            int l = (cx + COLS - 1) % COLS, r = (cx + 1) % COLS;
            int n = life[up][l] + life[up][cx] + life[up][r] + life[cy][l] + life[cy][r] +
                    life[dn][l] + life[dn][cx] + life[dn][r];
            uint8_t v = n == 3 || (n == 2 && life[cy][cx]);
            life_next[cy][cx] = v;
            alive += v;
            h = (h ^ v) * 16777619u;
        }
    }
    memcpy(life, life_next, sizeof(life));

    bool settled = !alive;
    for (int i = 0; i < ARRAY_SIZE(life_hash); i++) {
        settled |= life_hash[i] == h;
    }
    memmove(&life_hash[1], &life_hash[0], sizeof(life_hash) - sizeof(life_hash[0]));
    life_hash[0] = h;
    if (settled) {
        life_linger++;
    }
    return life_linger < LIFE_LINGER;
}

/* ── Frame ─────────────────────────────────────────────────────── */

static void render(void) {
    int level = fade * 16 / FADE_STEPS;
    for (int y = 0; y < ART_H; y++) {
        lv_color_t *row = &buf[y * PANEL_W];
        for (int x = 0; x < ART_W; x++) {
            uint8_t v = level >= 16 || BAYER[y % 4][x % 4] < level ? base[y][x] : snap[y][x];
            row[x] = v ? PANEL_BLACK : PANEL_WHITE;
        }
    }
    for (int cy = 0; cy < ROWS; cy++) {
        for (int cx = 0; cx < COLS; cx++) {
            if (!sand[cy][cx]) {
                continue;
            }
            /* Opposite ink to the picture under it. */
            lv_color_t col = base_ink(cx, cy) >= 2 ? PANEL_WHITE : PANEL_BLACK;
            int lx = CELL_LX(cy), ly = CELL_LY(cx);
            buf[ly * PANEL_W + lx] = buf[ly * PANEL_W + lx + 1] = col;
            buf[(ly + 1) * PANEL_W + lx] = buf[(ly + 1) * PANEL_W + lx + 1] = col;
        }
    }
}

static void tick_cb(struct k_work *work);
K_WORK_DELAYABLE_DEFINE(rizvi_art_tick_work, tick_cb);

static void kick(void) {
    if (zmk_display_is_initialized()) {
        k_work_reschedule_for_queue(zmk_display_work_q(), &rizvi_art_tick_work, K_NO_WAIT);
    }
}

static void tick_cb(struct k_work *work) {
    int64_t now = k_uptime_get();
    struct state s;
    uint8_t pending[PENDING_MAX];
    LOCKED(s = st; memcpy(pending, st.pending, sizeof(pending)); st.pending_n = 0;
           st.status_dirty = false);

    bool dirty = s.status_dirty;
    bool quiet = now - s.last_key >= QUIET_MS;

    if (s.pending_n && life_on) {
        end_life(now); /* a key wakes the picture */
        dirty = true;
    }
    for (int i = 0; i < s.pending_n; i++) {
        drop_grain(pending[i]);
    }

    if (life_on) {
        if (!life_step() || now >= life_until) {
            end_life(now);
        } else {
            load_life_frame();
        }
        dirty = true;
    } else {
        if (fade < FADE_STEPS) {
            fade++;
            dirty = true;
        }
        if (sand_moving) {
            sand_moving = sand_step();
            sand_moving |= sand_step();
            dirty = true;
        }
        if (fade >= FADE_STEPS && now >= next_pic_at) {
            show_next_picture(!quiet, now);
            dirty = true;
        }
        if (s.life_armed && quiet) {
            LOCKED(st.life_armed = false);
            start_life(now);
            dirty = true;
        }
    }

    if (dirty) {
        render();
        if (s.status_dirty) {
            draw_strip(&s);
        }
        lv_obj_invalidate(canvas);
    }

    int64_t wake;
    if (life_on) {
        wake = now + LIFE_FRAME_MS;
    } else if (fade < FADE_STEPS || sand_moving) {
        wake = now + FRAME_MS;
    } else {
        wake = next_pic_at;
        bool armed;
        int64_t last_key;
        LOCKED(armed = st.life_armed; last_key = st.last_key);
        if (armed) {
            wake = MIN(wake, last_key + QUIET_MS);
        }
    }
    k_work_reschedule_for_queue(zmk_display_work_q(), &rizvi_art_tick_work,
                                K_MSEC(MAX(wake - now, 1)));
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
    LOCKED(changed = st.vbus != v; st.vbus = v; st.status_dirty |= changed);
    if (changed) {
        kick();
    }
    k_work_schedule(&rizvi_art_vbus_work, VBUS_POLL);
}

/* ── Event listener ────────────────────────────────────────────── */

static int art_listener(const zmk_event_t *eh) {
    const struct zmk_position_state_changed *pos = as_zmk_position_state_changed(eh);
    if (pos) {
        if (pos->state) {
            uint8_t col = key_column(pos->position);
            int64_t now = k_uptime_get();
            LOCKED(if (st.pending_n < PENDING_MAX) { st.pending[st.pending_n++] = col; };
                   st.last_key = now; st.life_armed = true);
            kick();
        }
        return ZMK_EV_EVENT_BUBBLE;
    }
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
    const struct zmk_battery_state_changed *b = as_zmk_battery_state_changed(eh);
    if (b) {
        uint8_t v = b->state_of_charge;
        LOCKED(st.bat = v; st.bat_known = true; st.status_dirty = true);
        kick();
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
    const struct zmk_hid_indicators_changed *ind = as_zmk_hid_indicators_changed(eh);
    if (ind) {
        bool caps = ind->indicators & CAPS_LOCK_BIT;
        LOCKED(st.caps = caps; st.status_dirty = true);
        kick();
        return ZMK_EV_EVENT_BUBBLE;
    }
#endif
    const struct zmk_split_peripheral_status_changed *link =
        as_zmk_split_peripheral_status_changed(eh);
    if (link) {
        bool linked = link->connected;
        /* Caps Lock is only known while linked. */
        LOCKED(st.linked = linked; st.caps = st.caps && linked; st.status_dirty = true);
        kick();
    }
    return ZMK_EV_EVENT_BUBBLE;
}

ZMK_LISTENER(rizvi_art, art_listener);
ZMK_SUBSCRIPTION(rizvi_art, zmk_position_state_changed);
ZMK_SUBSCRIPTION(rizvi_art, zmk_split_peripheral_status_changed);
#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
ZMK_SUBSCRIPTION(rizvi_art, zmk_battery_state_changed);
#endif
#if IS_ENABLED(CONFIG_ZMK_HID_INDICATORS)
ZMK_SUBSCRIPTION(rizvi_art, zmk_hid_indicators_changed);
#endif

/* ── Entry point, called by ZMK on the display work queue ──────── */

static void read_layout(void) {
    struct zmk_physical_layout const *const *list;
    size_t n = zmk_physical_layouts_get_list(&list);
    int sel = zmk_physical_layouts_get_selected();
    if (sel < 0 || (size_t)sel >= n) {
        return;
    }
    keys = list[sel]->keys;
    keys_len = list[sel]->keys_len;
    key_x_min = INT16_MAX;
    key_x_max = INT16_MIN;
    for (size_t i = 0; i < keys_len; i++) {
        if (keys[i].x >= RIGHT_HALF_MIN_X) {
            key_x_min = MIN(key_x_min, keys[i].x);
            key_x_max = MAX(key_x_max, keys[i].x + keys[i].width);
        }
    }
}

lv_obj_t *zmk_display_status_screen(void) {
    lv_obj_t *screen = lv_obj_create(NULL);

    canvas = lv_canvas_create(screen);
    lv_obj_align(canvas, LV_ALIGN_TOP_LEFT, 0, 0);
    lv_canvas_set_buffer(canvas, buf, PANEL_W, PANEL_H, LV_IMG_CF_TRUE_COLOR);

    /* Off-screen: drawn on, then copied into buf turned. */
    strip = lv_canvas_create(screen);
    lv_canvas_set_buffer(strip, strip_buf, STRIP_W, STRIP_H, LV_IMG_CF_TRUE_COLOR);
    lv_obj_add_flag(strip, LV_OBJ_FLAG_HIDDEN);

    rng ^= sys_rand32_get() | 1;
    read_layout();

#if IS_ENABLED(CONFIG_ZMK_BATTERY_REPORTING)
    uint8_t bat = zmk_battery_state_of_charge();
    LOCKED(st.bat = bat; st.bat_known = true);
#endif
    bool linked = zmk_split_bt_peripheral_is_connected();
    bool vbus = read_vbus();
    LOCKED(st.linked = linked; st.vbus = vbus; st.status_dirty = true);

    int64_t now = k_uptime_get();
    cur = next_picture();
    load_picture(cur);
    next_pic_at = now + ART_PERIOD_MS;

    struct state s;
    LOCKED(s = st; st.status_dirty = false);
    render();
    draw_strip(&s);

    k_work_schedule_for_queue(zmk_display_work_q(), &rizvi_art_tick_work,
                              K_MSEC(ART_PERIOD_MS));
    k_work_schedule(&rizvi_art_vbus_work, VBUS_POLL);
    return screen;
}
