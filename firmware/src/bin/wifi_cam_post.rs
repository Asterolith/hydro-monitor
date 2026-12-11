//! firmware/src/bin/wifi_cam_post.rs
//! Captures a JPEG with the Arducam Mini 2MP Plus and POSTs it over Wi-Fi to the axum server.
//!
//! Modularisation: the camera lives in the library (hydro_monitor_firmware::camera).
//! Wi-Fi bring-up and the POST are still inline here and move into wifi.rs and upload.rs later.
//!
//! Camera wiring: SCK=GP2, MOSI=GP3, MISO=GP4, CS=GP5, SDA=GP8, SCL=GP9, VCC=3V3.


#![no_std]
#![no_main]

use cyw43::{JoinOptions, aligned_bytes};
use cyw43_pio::{PioSpi, RM2_CLOCK_DIVIDER};
use defmt::*;
use embassy_executor::Spawner;
// use embassy_net::dns::DnsSocket;
// use embassy_net::tcp::client::{TcpClient, TcpClientState};
use embassy_net::{Config, StackResources};
use embassy_rp::clocks::RoscRng;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH0, PIO0};
use embassy_rp::pio::{InterruptHandler, Pio};
use embassy_rp::{bind_interrupts, dma, i2c, spi};
use embassy_time::{Instant, Timer};
use hydro_monitor_firmware::camera::{Camera, LightMode, Size};
use hydro_monitor_firmware::secrets::{SERVER_URL, WIFI_NETWORK, WIFI_PASSWORD};
use hydro_monitor_firmware::upload;
// use reqwless::client::HttpClient;
// use reqwless::headers::ContentType;
// use reqwless::request::{Method, RequestBuilder};
use static_cell::{ConstStaticCell, StaticCell};
use {defmt_rtt as _, panic_probe as _};

bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => InterruptHandler<PIO0>;
    DMA_IRQ_0  => dma::InterruptHandler<DMA_CH0>;
});

const SPI_HZ: u32 = 1_000_000;
const IMG_MAX: usize = 65536; // RAM buffer for one image (FIFO length incl. padding must fit)
const WARMUP_FRAMES: u32 = 3; // first frames after init are captured but not sent
const PERIOD_S: u64 = 30;

static IMG: ConstStaticCell<[u8; IMG_MAX]> = ConstStaticCell::new([0; IMG_MAX]);

#[embassy_executor::task]
async fn cyw43_task(runner: cyw43::Runner<'static, cyw43::SpiBus<Output<'static>, PioSpi<'static, PIO0, 0>>>) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static, cyw43::NetDriver<'static>>) -> ! {
    runner.run().await
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    info!("Hello World!");
    let p = embassy_rp::init(Default::default());
    let mut rng = RoscRng;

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
    let _ = camera.set_light_mode(LightMode::Auto);

    // ---------------- Wi-Fi ----------------
    //_path is relative to this file: src/bin/ -> project root
    let fw = aligned_bytes!("../../cyw43-firmware/43439A0.bin");
    let clm = aligned_bytes!("../../cyw43-firmware/43439A0_clm.bin");
    let nvram = aligned_bytes!("../../cyw43-firmware/nvram_rp2040.bin");

    let pwr = Output::new(p.PIN_23, Level::Low);
    let wifi_cs = Output::new(p.PIN_25, Level::High);
    let mut pio = Pio::new(p.PIO0, Irqs);
    let wifi_spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        RM2_CLOCK_DIVIDER,
        pio.irq0,
        wifi_cs,
        p.PIN_24,
        p.PIN_29,
        dma::Channel::new(p.DMA_CH0, Irqs),
    );

    static STATE: StaticCell<cyw43::State> = StaticCell::new();
    let state = STATE.init(cyw43::State::new());
    let (net_device, mut control, runner) = cyw43::new(state, pwr, wifi_spi, fw, nvram).await;
    spawner.spawn(unwrap!(cyw43_task(runner)));

    control.init(clm).await;
    control
        .set_power_management(cyw43::PowerManagementMode::Performance)
        .await;

    let config = Config::dhcpv4(Default::default());
    let seed = rng.next_u64();

    static RESOURCES: StaticCell<StackResources<5>> = StaticCell::new();
    let (stack, runner) = embassy_net::new(net_device, config, RESOURCES.init(StackResources::new()), seed);
    spawner.spawn(unwrap!(net_task(runner)));

    // while let Err(err) = control
    //     .join(WIFI_NETWORK, JoinOptions::new(WIFI_PASSWORD.as_bytes()))
    //     .await
    // {
    //     info!("join failed: {:?}", err);
    // }
    let mut attempts: u32 = 0;
    loop {
        match control
            .join(WIFI_NETWORK, JoinOptions::new(WIFI_PASSWORD.as_bytes()))
            .await
        {
            Ok(_) => break,
            Err(err) => {
                attempts += 1;
                info!("join attempt {} failed: {:?}", attempts, err);
                if attempts >= 5 {
                    error!("giving up, check Wi-Fi credentials in src/secrets.rs");
                    loop {
                        Timer::after_secs(1).await;
                    }
                }
                Timer::after_secs(5).await;
            }
        }
    }
    info!("waiting for link...");
    stack.wait_link_up().await;
    info!("waiting for DHCP...");
    stack.wait_config_up().await;
    info!("Stack is up!");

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
        // let mut rx_buffer = [0u8; 512];
        // let client_state = TcpClientState::<1, 4096, 1024>::new();
        // let tcp_client = TcpClient::new(stack, &client_state);
        // let dns_client = DnsSocket::new(stack);
        // let mut http_client = HttpClient::new(&tcp_client, &dns_client);

        info!("POST {} ({} bytes)", SERVER_URL, body.len());
        let t1 = Instant::now();
        // match http_client.request(Method::POST, SERVER_URL).await {
        //     Ok(request) => {
        //         let mut request = request
        //             .body(body)
        //             .content_type(ContentType::ApplicationOctetStream);
        //         match request.send(&mut rx_buffer).await {
        //             Ok(response) => info!("Response status: {} after {} ms", response.status.0, t1.elapsed().as_millis()),
        //             Err(e) => error!("send failed: {:?}", e),
        //         }
        //     }
        //     Err(e) => error!("request failed: {:?}", e),
        // }
        match upload::post_bytes(stack, SERVER_URL, body).await {
            Ok(status) => info!("Response status: {} after {} ms", status, t1.elapsed().as_millis()),
            Err(e) => error!("POST failed: {:?}", e),
        }

        Timer::after_secs(PERIOD_S).await;
    }
}
