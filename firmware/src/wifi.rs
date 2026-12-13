//! firmware/src/wifi.rs
//! Wi-Fi driver for the CYW43 chip, using the embassy-cyw43 crate.
//! 
//! Starts the cyw43 driver and the embassy-net stack, joins the network and waits for DHCP.
//! Every wait has a time limit, so `connect()` always returns, either with a connection or an error.
//! `connect()` can only be called once per program, it owns static buffers.

use cyw43::{Control, JoinOptions, aligned_bytes};
use cyw43_pio::{PioSpi, RM2_CLOCK_DIVIDER};
use embassy_executor::Spawner;
use embassy_net::{Config, Stack, StackResources};
use embassy_rp::clocks::RoscRng;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH0, PIN_23, PIN_24, PIN_25, PIN_29, PIO0};
use embassy_rp::pio::{InterruptHandler, Pio};
use embassy_rp::{Peri, bind_interrupts, dma};
use embassy_time::{Duration, Timer, with_timeout};
use static_cell::StaticCell;


//.The interrupt of PIO0 and DMA are bound here, for the embassy-cyw43 driver to use.
bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => InterruptHandler<PIO0>;
    DMA_IRQ_0 => dma::InterruptHandler<DMA_CH0>;
});

const JOIN_ATTEMPTS: u32 = 5;
const RETRY_DELAY_SECS: u64 = 5;
const LINK_TIMEOUT_S: u64 = 10;
const DHCP_TIMEOUT_S: u64 = 30;

//.Pins and peripherals only used by CYW43 on the Pico2W.
pub struct Pins {
    //_WL_ON (power)
    pub pwr: Peri<'static, PIN_23>,
    //_data line (shared with interrupt line)
    pub dio: Peri<'static, PIN_24>,
    //_chip select
    pub cs: Peri<'static, PIN_25>,
    //_clock
    pub clk: Peri<'static, PIN_29>,
    //_PIO0 peripheral
    pub pio: Peri<'static, PIO0>,
    //_DMA channel 0
    pub dma: Peri<'static, DMA_CH0>,
}

//.a running Wi-Fi connection, with a network stack and control interface.
pub struct Wifi {
    pub stack: Stack<'static>,
    //_keep it alive, needed for the on-board LED and for leaving the network
    pub control: Control<'static>,
}

#[derive(Debug, defmt::Format)]
pub enum Error {
    //_Falled joining the network wrong password, network not in range)
    JoinFailed {attempts: u32},
    //_Joined, but the link didnot come up in time
    NoLink,
    //_Joined, but but no DHCP address within the time limit
    NoAddress,
}


#[embassy_executor::task]
async fn cyw43_task(
    runner: cyw43::Runner<'static, 
        cyw43::SpiBus<Output<'static>, 
            PioSpi<'static, PIO0, 0>>>) -> ! {
                runner.run().await
}

#[embassy_executor::task]
async fn net_task(
    mut runner: embassy_net::Runner<'static,
        cyw43::NetDriver<'static>>) -> ! {
            runner.run().await
}

//.Starts the driver, joins 'ssid' and waits until DHCP has given an address.
pub async fn connect(spawner: Spawner, pins: Pins, ssid: &str, password: &str) -> Result<Wifi, Error> {
    //_paths are relavtive to this file: /src/ -> prject root
    let fw = aligned_bytes!("../cyw43-firmware/43439A0.bin");
    let clm = aligned_bytes!("../cyw43-firmware/43439A0_clm.bin");
    let nvram = aligned_bytes!("../cyw43-firmware/nvram_rp2040.bin");

    let pwr = Output::new(pins.pwr, Level::Low);
    let cs = Output::new(pins.cs, Level::High);
    //_the unused rest of 'pio' is dropped whe this function returns. The PIO stays active as long as 'sm0',
    //_which lives inside the driver, exists (user counter in embassy-rp)
    let mut pio = Pio::new(pins.pio, Irqs);
    let spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        RM2_CLOCK_DIVIDER,
        pio.irq0,
        cs,
        pins.dio,
        pins.clk,
        dma::Channel::new(pins.dma, Irqs),
    );

    static STATE: StaticCell<cyw43::State> = StaticCell::new();
    let state = STATE.init(cyw43::State::new());
    let (net_device, mut control, runner) = cyw43::new(state, pwr, spi, fw, nvram).await;
    spawner.spawn(defmt::unwrap!(cyw43_task(runner)));

    control.init(clm).await;
    control 
        .set_power_management(cyw43::PowerManagementMode::Performance)
        .await;

    let mut rng = RoscRng;
    let seed = rng.next_u64();

    static RESOURCES: StaticCell<StackResources<5>> = StaticCell::new();
    let (stack, runner) = embassy_net::new(
        net_device,
        Config::dhcpv4(Default::default()),
        RESOURCES.init(StackResources::new()),
        seed,
    );
    spawner.spawn(defmt::unwrap!(net_task(runner)));


    let mut attempts: u32 = 0;
    loop {
        match control.join(ssid, JoinOptions::new(password.as_bytes())).await {
            Ok(_) => break,
            Err(err) => {
                attempts += 1;
                defmt::info!("join attempt {} failed: {:?}", attempts, err);
                if attempts >= JOIN_ATTEMPTS {
                    return Err(Error::JoinFailed { attempts });
                }
                Timer::after_secs(RETRY_DELAY_SECS).await;
            }
        }
    }

    defmt::info!("waiting for link...");
    with_timeout(Duration::from_secs(LINK_TIMEOUT_S), stack.wait_link_up())
        .await
        .map_err(|_| Error::NoLink)?;
    defmt::info!("waiting for DHCP...");
    with_timeout(Duration::from_secs(DHCP_TIMEOUT_S), stack.wait_config_up())
        .await
        .map_err(|_| Error::NoAddress)?;
    defmt::info!("Stack is up!");

    Ok( Wifi {stack, control })
}
