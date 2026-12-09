if(CONFIG_ZMK_DISPLAY AND CONFIG_RIZVI_VIEW_STATUS)
  zephyr_library()
  zephyr_library_include_directories(include)
  zephyr_library_include_directories(${APPLICATION_SOURCE_DIR}/include)
  zephyr_library_include_directories(${ZEPHYR_LVGL_MODULE_DIR})

  zephyr_library_sources(src/fonts/pixel_operator_mono_12.c)

  if(NOT CONFIG_ZMK_SPLIT OR CONFIG_ZMK_SPLIT_ROLE_CENTRAL)
    # Left half: the status screen.
    zephyr_library_sources(src/screen.c)
  else()
    # Right half: Hammerbeam's art under a status strip.
    zephyr_library_sources(src/art.c)
    zephyr_library_sources(src/art_screen.c)
  endif()

  if(CONFIG_RIZVI_VIEW_RAW_HID)
    zephyr_library_sources(src/raw_hid/events.c)
    zephyr_library_sources(src/raw_hid/usb_hid.c)
    if(CONFIG_ZMK_BLE)
      zephyr_library_sources(src/raw_hid/hog.c)
    endif()
  endif()
endif()
