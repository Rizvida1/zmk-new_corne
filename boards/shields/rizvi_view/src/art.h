/* Hammerbeam's 1-bit art for the right screen; data in art.c. */

#pragma once

#include <stdint.h>

#define ART_COUNT 30
#define ART_W 140 /* landscape */
#define ART_H 68
#define ART_STRIDE 18 /* bytes per row */
#define ART_BYTES (ART_STRIDE * ART_H)

extern const uint8_t rizvi_art[ART_COUNT][ART_BYTES];
