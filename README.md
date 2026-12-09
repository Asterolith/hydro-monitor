
# hydro-monitor

Raspberry Pi Pico 2 W (RP2350), Embedded Rust (Embassy).
Capture a JPEG with the Arducam Mini 2MP Plus (OV2640, SPI + I2C) and 
POSTs it over Wi-Fi to an axum server.


## Setup for firmware
1. Copy 'build.rs' and 'memory.x' from 'embassy/examples/rp235x' into the project root.
2. Copy the folder 'cyw43-firmware' from the Embassy repo into the project root.
3. Copy from 'firmware/src/secrets.rs.example' and create locally to 'firmware/src/secrets.rs' and enter Wi-Fi name, password and server URL.
4. Debug probe connected and run command in folder firmware
 'cargo run --release --bin wifi_cam_post'


## Layout
- 'src/camera.rs' camera driver (ArduChip over SPI, OV2640 over I2C), generic over embedded-hal 1.0
- 'src/ov2640_regs.rs' register table, generated from Arducam's C driver 9 (gen_ov2640_regs.py)
- 'src/secrets.rs' local settings, not in Git
- 'src/bin/wifi_cam_post.rs' main program

Register tables:  https://github.com/ArduCAM/PICO_SPI_CAM (commit 378f3c0).
The repository contains an ISC-style LICENSE file (Copyright (c) 2020 The6P4C).