//! 
//! Restart handling: restart the chip om purpose and log why last restart happenned
//! 
//! The restart used the forced watchdog reset of embassy-rp('trigger_reset'), which
//! resets the whole chip including the peripherals.


use embassy_rp::watchdog::{ResetReason, Watchdog};
use embassy_time::Timer;

//.pause before restart. avoids tight reboot loop and leaves time to read the log.
const RESTART_DELAY_S: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Reason {
    CameraInit = 1,
    WifiJoin = 2,
    UploadFailures = 3,
    CaptureFailures = 4,
}

impl Reason {
    fn from_code(code:u32) -> Option<Reason> {
        match code {
            1 => Some(Reason::CameraInit),
            2 => Some(Reason::WifiJoin),
            3 => Some(Reason::UploadFailures),
            4 => Some(Reason::CaptureFailures),
            _ => None,
        }
    }
}

//.Call once at the start. Logs how the chip was reset last time and cleasrs the stored reason.
// If the scrath=ch register survives the reset hasnot been verified on the hardware.
pub fn log_last_reset(watchdog: &mut Watchdog) {
    let code = watchdog.get_scratch(0);
    watchdog.set_scratch(0, 0);
    match watchdog.reset_reason() {
        Some(ResetReason::Forced) => match Reason::from_code(code) {
            Some(r) => defmt::info!("last reset: forced by the program, reason {:?}", r),
            None => defmt::info!("last reset: forced (reason code {}", code),
        },
        Some(ResetReason::TimedOut) =>
            defmt::info!("last reset: watchdog timed out"),
        None => defmt::info!("normal start"),
    }
}

//.Stored the reason and then restart the chip
pub async fn restart(watchdog: &mut Watchdog, reason: Reason) -> ! {
    defmt::error!("reastarting in {} s, reason {:?}", RESTART_DELAY_S, reason);
    watchdog.set_scratch(0, reason as u32);
    Timer:: after_secs(RESTART_DELAY_S).await;
    watchdog.trigger_reset();
    loop {
        core::hint::spin_loop();
    }
}
