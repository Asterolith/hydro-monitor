//! .firmware/src/bin/cam_capture.rs
//! Diagnostic: capture frames with the camera driver, no Wi-Fi.

#![no_std]
#![no_main]

use defmt::*;
use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::{i2c, spi};
use embassy_time::{Instant, Timer};
use hydro_monitor_firmware::camera::{Camera, Size};
use static_cell::ConstStaticCell;
use {defmt_rtt as _, panic_probe as _};

const SPI_HZ: u32 = 1_000_000;
const IMG_MAX: usize = 65536;
static IMG: ConstStaticCell<[u8; IMG_MAX]> = ConstStaticCell::new([0; IMG_MAX]);

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let p = embassy_rp::init(Default::default());
    info!("camera capture diagnostic");

    let mut cfg = spi::Config::default();
    cfg.frequency = SPI_HZ;
    let cam_spi = spi::Spi::new_blocking(p.SPI0, p.PIN_2, p.PIN_3, p.PIN_4, cfg);
    let cam_cs = Output::new(p.PIN_5, Level::High);
    let cam_i2c = i2c::I2c::new_blocking(p.I2C0, p.PIN_9, p.PIN_8, i2c::Config::default());
    let mut camera = Camera::new(cam_spi, cam_cs, cam_i2c);

    match camera.init(Size::S640x480).await {
        Ok(failed) => info!("camera ready, {} failed register writes", failed),
        Err(e) => {
            error!("camera init failed: {:?}", e);
            loop {
                Timer::after_secs(1).await;
            }
        }
    }

    let img = IMG.take();
    let mut n: u32 = 0;
    loop {
        n += 1;
        let t0 = Instant::now();
        match camera.capture(&mut img[..]).await {
            Ok(c) => info!(
                "capture {}: FIFO {} bytes, JPEG {} bytes, {} bytes padding, {} ms",
                n,
                c.fifo_len,
                c.jpeg_len,
                c.fifo_len - c.jpeg_len,
                t0.elapsed().as_millis()
            ),
            Err(e) => error!("capture {} failed: {:?}", n, e),
        }
        Timer::after_secs(5).await;
    }
}