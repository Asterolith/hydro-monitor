//! firmware/src/bin/wifi_cam_post.rs
//! Captures a JPEG with the Arducam Mini 2MP Plus and POSTs it over Wi-Fi to the axum server.
//!
//! Modularisation: the camera lives in the library (hydro_monitor_firmware::camera).
//! Wi-Fi bring-up and the POST move into wifi.rs and upload.rs.
//!
//! Camera wiring: SCK=GP2, MOSI=GP3, MISO=GP4, CS=GP5, SDA=GP8, SCL=GP9, VCC=3V3.

#![no_std]
#![no_main]

use defmt::*;
use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::{i2c, spi};
use embassy_time::{Instant, Timer};
use static_cell::{ConstStaticCell};
use {defmt_rtt as _, panic_probe as _};

use hydro_monitor_firmware::camera::{Camera, LightMode, Size};
use hydro_monitor_firmware::secrets::{SERVER_URL, WIFI_NETWORK, WIFI_PASSWORD};
use hydro_monitor_firmware::upload;
use hydro_monitor_firmware::wifi::{self, Pins};


const SPI_HZ: u32 = 1_000_000;
const IMG_MAX: usize = 65536; // RAM buffer for one image (FIFO length incl. padding must fit)
const WARMUP_FRAMES: u32 = 3; // first frames after init are captured but not sent
const PERIOD_S: u64 = 30;

static IMG: ConstStaticCell<[u8; IMG_MAX]> = ConstStaticCell::new([0; IMG_MAX]);


#[embassy_executor::main]
async fn main(spawner: Spawner) {
    info!("Hello World!");
    let p = embassy_rp::init(Default::default());

    // ---------------- camera ----------------
    let mut spi_cfg = spi::Config::default();
    spi_cfg.frequency = SPI_HZ;
    let cam_spi = spi::Spi::new_blocking(p.SPI0, p.PIN_2, p.PIN_3, p.PIN_4, spi_cfg);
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
    let _ = camera.set_light_mode(LightMode::Home);

    // ---------------- Wi-Fi ----------------
    let net = match wifi::connect(
        spawner, 
        Pins { 
            pwr: p.PIN_23, 
            dio: p.PIN_24, 
            cs: p.PIN_25, 
            clk: p.PIN_29, 
            pio: p.PIO0, 
            dma: p.DMA_CH0
        }, 
        WIFI_NETWORK, 
        WIFI_PASSWORD,
    ).await {
        Ok(n) => n,
        Err(e) => {
            error!("Wi-Fi failed: {:?}, check credentials in src/secrets.rs", e);
            loop {
                Timer::after_secs(1).await;
            }
        }
    };
    let stack = net.stack; // 'net.control' stays alive in 'net' until the program ends


    // ---------------- capture + upload loop ----------------
    let img = IMG.take();
    let mut n: u32 = 0;
    loop {
        n += 1;

        let t0 = Instant::now();
        let cap = match camera.capture(&mut img[..]).await {
            Ok(c) => c,
            Err(e) => {
                error!("capture {} failed: {:?}", n, e);
                Timer::after_secs(5).await;
                continue;
            }
        };
        info!(
            "capture {}: FIFO {} bytes, JPEG {} bytes, {} ms",
            n,
            cap.fifo_len,
            cap.jpeg_len,
            t0.elapsed().as_millis()
        );

        if n <= WARMUP_FRAMES {
            info!("warm-up frame, not sent");
            Timer::after_secs(2).await;
            continue;
        }

        //.POST the JPEG up to the end marker, Content-Length comes from the slice length
        let body: &[u8] = &img[..cap.jpeg_len];


        info!("POST {} ({} bytes)", SERVER_URL, body.len());
        let t1 = Instant::now();

        match upload::post_bytes(stack, SERVER_URL, body).await {
            Ok(status) => info!("Response status: {} after {} ms", status, t1.elapsed().as_millis()),
            Err(e) => error!("POST failed: {:?}", e),
        }

        Timer::after_secs(PERIOD_S).await;
    }
}
