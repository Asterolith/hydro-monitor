//! firmware/src/bin/wifi_cam_post.rs
//! Captures a JPEG with the Arducam Mini 2MP Plus and POSTs it over Wi-Fi to the axum server.
//!
//! Modularisation: Camera, Wi-Fi, upload and restart handling live in the library, 
//!this file wires them together.
//!
//! Failure policy:
//!   camera init fails, Wi-Fi fails        -> restart after a short pause
//!   upload fails or times out (10 s)      -> counted, restart after 10 failures in a row
//!   capture fails                         -> counted, restart after 5 failures in a row
//!   the server answers with an error code -> logged, counts as reachable
//!
//! Camera wiring: SCK=GP2, MOSI=GP3, MISO=GP4, CS=GP5, SDA=GP8, SCL=GP9, VCC=3V3.

#![no_std]
#![no_main]

use defmt::*;
use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::watchdog::Watchdog;
use embassy_rp::{i2c, spi};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use static_cell::{ConstStaticCell};
use {defmt_rtt as _, panic_probe as _};
use hydro_monitor_firmware::camera::{Camera, LightMode, Size};
use hydro_monitor_firmware::health::{self, Reason};
use hydro_monitor_firmware::secrets::{SERVER_URL, WIFI_NETWORK, WIFI_PASSWORD};
use hydro_monitor_firmware::upload;
use hydro_monitor_firmware::wifi::{self, Pins};

const SPI_HZ: u32 = 1_000_000;
const IMG_MAX: usize = 65536;   // RAM buffer for one image (FIFO length incl. padding must fit)
const WARMUP_FRAMES: u32 = 3;   // first frames after init are captured but not sent
const PERIOD_S: u64 = 30;
const UPLOAD_TIMEOUT_S: u64 = 10;
const MAX_UPLOAD_FAILS: u32 = 10;   // in a row, ca. 7 min with the settings above
const MAX_CAPTURE_FAILS: u32 = 5;   // in a row

static IMG: ConstStaticCell<[u8; IMG_MAX]> = ConstStaticCell::new([0; IMG_MAX]);


#[embassy_executor::main]
async fn main(spawner: Spawner) {
    info!("Hello World!");
    let p = embassy_rp::init(Default::default());

    let mut watchdog = Watchdog::new(p.WATCHDOG);
    health::log_last_reset(&mut watchdog);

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
            health::restart(&mut watchdog, Reason::CameraInit).await;
        }
    }
    let _ = camera.set_light_mode(LightMode::Home);

    // ---------------- Wi-Fi ----------------
    let net = match wifi::connect(
        spawner, 
        Pins { 
            pwr: p.PIN_23, 
            dio: p.PIN_24, 
            cs:  p.PIN_25, 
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
            health::restart(&mut watchdog, Reason::WifiJoin).await;
        }
    };
    let stack = net.stack; // 'net.control' stays alive in 'net' until the program ends


    // ---------------- capture + upload loop ----------------
    let img = IMG.take();
    let mut n: u32 = 0;
    let mut capture_fails: u32 = 0;
    let mut upload_fails: u32 = 0;

    loop {
        n += 1;

        let t0 = Instant::now();
        let cap = match camera.capture(&mut img[..]).await {
            Ok(c) => {
                capture_fails = 0;
                c
            }
            Err(e) => {
                capture_fails += 1;
                error!("capture {} failed ({} in a row): {:?}", n, capture_fails, e);
                if capture_fails >= MAX_CAPTURE_FAILS {
                    health::restart(&mut watchdog, Reason::CaptureFailures).await;
                }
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

        match with_timeout(
            Duration::from_secs(UPLOAD_TIMEOUT_S), 
            upload::post_bytes(stack, SERVER_URL, body),
        ).await {
            Ok(Ok(status)) => {
                //_the server answered, so it's reachable, even if the status code is an error
                upload_fails = 0;
                if status >= 400 {
                    warn!("server answered with status {}", status);
                } else {
                    info!("Response status: {} after {} ms", status, t1.elapsed().as_millis());
                }
            }
            Ok(Err(e)) => {
                upload_fails += 1;
                error!("upload failed ({} in a row): {:?}", upload_fails, e);
            }
            Err(_) => {
                upload_fails += 1;
                error!("upload timed out after {} s ({} in a row)", UPLOAD_TIMEOUT_S, upload_fails);
            }
        }
        if upload_fails >= MAX_UPLOAD_FAILS {
            health::restart(&mut watchdog, Reason::UploadFailures).await;
        }

        Timer::after_secs(PERIOD_S).await;
    }
}
