// Copied from mctechnology17/zmk-nice-oled (MIT, (c) 2024 Marcos Chow Castro),
// itself based on zzeneg/zmk-raw-hid. Only the Kconfig names changed.
#pragma once

#include <zmk/event_manager.h>

struct raw_hid_received_event {
    uint8_t *data;
    uint8_t length;
};

ZMK_EVENT_DECLARE(raw_hid_received_event);

struct raw_hid_sent_event {
    uint8_t *data;
    uint8_t length;
};

ZMK_EVENT_DECLARE(raw_hid_sent_event);