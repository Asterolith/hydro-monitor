//! firmware/src/camera.rs
//! Driver for the Arducam Mini 2MP Plus (ArduChip + OV2640), JPEG output.
//!
//! The driver is generic over the embedded-hal 1.0 traits, so it does not depend on the RP2350.
//! Register tables and the capture procedure follow Arducam's C example
//! (https://github.com/ArduCAM/PICO_SPI_CAM, commit 378f3c0).


use embassy_time::Timer;
use embedded_hal_1::digital::OutputPin;
use embedded_hal_1::i2c::I2c;
use embedded_hal_1::spi::SpiBus;

use crate::ov2640_regs;

//.7-bit I2C address of the OV2640 (datasheet: 0x60 write / 0x61 read).
const OV2640_ADDR: u8 = 0x30;

//.ArduChip registers (bit 7 of the command byte: 1 = write, 0 = read)
const REG_TEST: u8 = 0x00;
const REG_RESET: u8 = 0x07; // reset used in Arducam's example, not in the old hardware note
const REG_FIFO: u8 = 0x04;  // 0x01 = clear flag, 0x02 = start capture
const REG_TRIG: u8 = 0x41;  // bit 3 = capture done
const REG_LEN0: u8 = 0x42;
const REG_LEN1: u8 = 0x43;
const REG_LEN2: u8 = 0x44;
const BURST_READ: u8 = 0x3C;

#[derive(Debug, Clone, Copy, defmt::Format)]
pub enum Error {
    /// SPI transfer failed
    Spi,
    /// I2C transfer failed
    I2c,
    /// Chip select pin failed
    Pin,
    /// Test register read back a different value than written (value read)
    SpiSelfTest(u8),
    /// OV2640 did not answer with ID 26 41 or 26 42
    SensorNotFound,
    /// No capture done flag within 2 s (last value of register 0x41)
    CaptureTimeout(u8),
    /// FIFO length is zero
    EmptyFifo,
    /// FIFO length does not fit the buffer (FIFO length)
    BufferTooSmall(usize),
    /// No JPEG start and end marker found in the data
    NoJpeg,
}

//.Image size for JPEG output.
#[derive(Debug, Clone, Copy, defmt::Format)]
pub enum Size {
    S160x120,
    S176x144,
    S320x240,
    S352x288,
    S640x480,
    S800x600,
    S1024x768,
    S1280x1024,
    S1600x1200,
}

impl Size {
    fn table(self) -> &'static [(u8, u8)] {
        match self {
            Size::S160x120 => ov2640_regs::OV2640_160X120_JPEG,
            Size::S176x144 => ov2640_regs::OV2640_176X144_JPEG,
            Size::S320x240 => ov2640_regs::OV2640_320X240_JPEG,
            Size::S352x288 => ov2640_regs::OV2640_352X288_JPEG,
            Size::S640x480 => ov2640_regs::OV2640_640X480_JPEG,
            Size::S800x600 => ov2640_regs::OV2640_800X600_JPEG,
            Size::S1024x768 => ov2640_regs::OV2640_1024X768_JPEG,
            Size::S1280x1024 => ov2640_regs::OV2640_1280X1024_JPEG,
            Size::S1600x1200 => ov2640_regs::OV2640_1600X1200_JPEG,
        }
    }
}

//.Light settings for the OV2640, copied from Arducam's OV2640_set_Light_Mode
#[derive(Debug, Clone, Copy, defmt::Format)]
pub enum LightMode {
    Auto, Sunny, Cloudy, Office, Home,
}

//.Result of one capture.
#[derive(Debug, Clone, Copy, defmt::Format)]
pub struct Capture {
    /// Bytes read from the FIFO (JPEG plus padding)
    pub fifo_len: usize,
    /// Length of the JPEG itself (up to and including the end marker FF D9)
    pub jpeg_len: usize,
}

//.Length of the JPEG in `data` (index after the first FF D9), None if there is no valid JPEG.
pub fn jpeg_len(data: &[u8]) -> Option<usize> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 1 < data.len() {
        if data[i] == 0xFF && data[i + 1] == 0xD9 {
            return Some(i + 2);
        }
        i += 1;
    }
    None
}

//.A camera instance.
pub struct Camera<SPI, CS, I2C> {
    spi: SPI,
    cs: CS,
    i2c: I2C,
    write_terminator: bool,
}


impl<SPI, CS, I2C> Camera<SPI, CS, I2C>
where
    SPI: SpiBus<u8>,
    CS: OutputPin,
    I2C: I2c,
{
    //_SPI mode 0, at most 8 MHz. The chip select pin is controlled by the driver.
    pub fn new(spi: SPI, cs: CS, i2c: I2C) -> Self {
        Self { spi, cs, i2c, write_terminator: false }
    }

    //_Arducam's C code writes the table terminator (0xff, 0xff) to the sensor, the Python
    //_version does not. Default is false. Set to true if images look wrong.
    pub fn set_write_terminator(&mut self, on: bool) {
        self.write_terminator = on;
    }

    //_White balance presets copied from Arducam's OV2640_set_Light_Mode
    pub fn set_light_mode(&mut self, mode: LightMode) -> Result<(), Error> {
        self.sensor_write(0xFF, 0x00)?;
        let gains = match mode {
            LightMode::Auto => None,
            LightMode::Sunny => Some((0x5e, 0x41, 0x54)),
            LightMode::Cloudy => Some((0x65, 0x41, 0x4f)),
            LightMode::Office => Some((0x52, 0x41, 0x66)),
            LightMode::Home => Some((0x42, 0x3f, 0x71)),
        };
        match gains {
            None => self.sensor_write(0xC7, 0x00), //_Auto White Balance on
            Some((r , g , b)) => {
                self.sensor_write(0xC7, 0x40)?; //_Auto White Balance off
                self.sensor_write(0xCC, r)?;
                self.sensor_write(0xCD, g)?;
                self.sensor_write(0xCE, b)
            }            
        }
    }

    // ---------------- ArduChip over SPI ----------------
    fn ac_xfer(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        self.cs.set_low().map_err(|_| Error::Pin)?;
        let r = self.spi.transfer_in_place(buf).and_then(|()| self.spi.flush());
        let hi = self.cs.set_high().map_err(|_| Error::Pin);
        r.map_err(|_| Error::Spi)?;
        hi
    }

    fn ac_write(&mut self, reg: u8, val: u8) -> Result<(), Error> {
        let mut buf = [reg | 0x80, val];
        self.ac_xfer(&mut buf)
    }

    fn ac_read(&mut self, reg: u8) -> Result<u8, Error> {
        let mut buf = [reg & 0x7f, 0x00];
        self.ac_xfer(&mut buf)?;
        Ok(buf[1])
    }

    //_Burst read of the FIFO. Chip select stays low for the whole transfer.
    //_On the Mini 2MP Plus the image data starts right after the command byte (no dummy byte).
    fn burst_read(&mut self, out: &mut [u8]) -> Result<(), Error> {
        self.cs.set_low().map_err(|_| Error::Pin)?;
        let r = self.burst_inner(out);
        let hi = self.cs.set_high().map_err(|_| Error::Pin);
        r?;
        hi
    }

    fn burst_inner(&mut self, out: &mut [u8]) -> Result<(), Error> {
        let mut cmd = [BURST_READ];
        self.spi.transfer_in_place(&mut cmd).map_err(|_| Error::Spi)?;
        out.fill(0);
        self.spi.transfer_in_place(out).map_err(|_| Error::Spi)?;
        self.spi.flush().map_err(|_| Error::Spi)
    }

    // ---------------- OV2640 over I2C ----------------
    fn sensor_write(&mut self, reg: u8, val: u8) -> Result<(), Error> {
        self.i2c.write(OV2640_ADDR, &[reg, val]).map_err(|_| Error::I2c)
    }

    //_Two separate transactions (SCCB), no repeated start.
    fn sensor_read(&mut self, reg: u8) -> Result<u8, Error> {
        let mut b = [0u8];
        self.i2c.write(OV2640_ADDR, &[reg]).map_err(|_| Error::I2c)?;
        self.i2c.read(OV2640_ADDR, &mut b).map_err(|_| Error::I2c)?;
        Ok(b[0])
    }

    //_Writes a register table with 1 ms between writes. One retry per failed write.
    //_Returns the number of writes that failed twice.
    async fn write_table(&mut self, name: &str, table: &[(u8, u8)]) -> u32 {
        let mut failed: u32 = 0;
        for (idx, &(reg, val)) in table.iter().enumerate() {
            if self.sensor_write(reg, val).is_err() {
                defmt::warn!("I2C write failed in {=str} entry {}: reg {:02x} val {:02x}", name, idx, reg, val);
                Timer::after_millis(5).await;
                if self.sensor_write(reg, val).is_err() {
                    failed += 1;
                }
            }
            Timer::after_millis(1).await;
        }
        if self.write_terminator {
            let _ = self.sensor_write(0xFF, 0xFF);
        }
        failed
    }

    // ---------------- public API ----------------
    //_Resets the ArduChip, checks SPI and the sensor ID, and configures the sensor for JPEG.
    //_Returns the number of register writes that failed (0 is expected).
    pub async fn init(&mut self, size: Size) -> Result<u32, Error> {
        Timer::after_millis(100).await;

        //_reset like Arducam's example
        self.ac_write(REG_RESET, 0x80)?;
        Timer::after_millis(100).await;
        self.ac_write(REG_RESET, 0x00)?;
        Timer::after_millis(100).await;

        //_SPI self test
        self.ac_write(REG_TEST, 0x55)?;
        let t = self.ac_read(REG_TEST)?;
        if t != 0x55 {
            return Err(Error::SpiSelfTest(t));
        }

        //_sensor ID (select sensor bank 1 first)
        let _ = self.sensor_write(0xFF, 0x01);
        let vid = self.sensor_read(0x0A).ok();
        let pid = self.sensor_read(0x0B).ok();
        match (vid, pid) {
            (Some(0x26), Some(0x41 | 0x42)) => {}
            _ => return Err(Error::SensorNotFound),
        }

        //_same order as InitCAM() in Arducam's driver
        let mut failed: u32 = 0;
        let _ = self.sensor_write(0xFF, 0x01);
        let _ = self.sensor_write(0x12, 0x80); // sensor reset
        Timer::after_millis(100).await;
        failed += self.write_table("JPEG_INIT", ov2640_regs::OV2640_JPEG_INIT).await;
        failed += self.write_table("YUV422", ov2640_regs::OV2640_YUV422).await;
        failed += self.write_table("JPEG", ov2640_regs::OV2640_JPEG).await;
        let _ = self.sensor_write(0xFF, 0x01);
        let _ = self.sensor_write(0x15, 0x00);
        //_Brightness +2, copied from Arducam's OV2640_set_Brightness
        // let _ = self.sensor_write( 0xFF_u8, 0x00_u8);
        // let _ = self.sensor_write( 0x7c_u8, 0x00_u8);
        // let _ = self.sensor_write( 0x7d_u8, 0x04_u8);
        // let _ = self.sensor_write( 0x7c_u8, 0x09_u8);
        // let _ = self.sensor_write( 0x7d_u8, 0x40_u8);
        // let _ = self.sensor_write( 0x7d_u8, 0x00_u8);
        failed += self.write_table("SIZE", size.table()).await;

        Timer::after_millis(1000).await; // let exposure settle, as in the example
        self.ac_write(REG_FIFO, 0x01)?; // clear FIFO flag
        Timer::after_millis(1).await;
        Ok(failed)
    }

    //.Captures one frame and reads it into `buf`.
    //.The JPEG is `buf[..capture.jpeg_len]`, the FIFO has a few hundred bytes of padding behind it.
    pub async fn capture(&mut self, buf: &mut [u8]) -> Result<Capture, Error> {
        // flush + clear + start
        self.ac_write(REG_FIFO, 0x01)?;
        Timer::after_millis(1).await;
        self.ac_write(REG_FIFO, 0x01)?;
        Timer::after_millis(1).await;
        self.ac_write(REG_FIFO, 0x02)?;
        Timer::after_millis(1).await;

        // wait for "capture done"
        let mut waited: u32 = 0;
        loop {
            let trig = self.ac_read(REG_TRIG)?;
            if trig != 0xFF && (trig & 0x08) != 0 {
                break;
            }
            if waited >= 2000 {
                return Err(Error::CaptureTimeout(trig));
            }
            Timer::after_millis(5).await;
            waited += 5;
        }

        let l0 = self.ac_read(REG_LEN0)? as usize;
        let l1 = self.ac_read(REG_LEN1)? as usize;
        let l2 = (self.ac_read(REG_LEN2)? & 0x7f) as usize;
        let fifo_len = ((l2 << 16) | (l1 << 8) | l0) & 0x007f_ffff;
        if fifo_len == 0 {
            return Err(Error::EmptyFifo);
        }
        if fifo_len > buf.len() {
            self.ac_write(REG_FIFO, 0x01)?;
            return Err(Error::BufferTooSmall(fifo_len));
        }

        self.burst_read(&mut buf[..fifo_len])?;

        self.ac_write(REG_FIFO, 0x01)?; // clear the capture done flag
        Timer::after_millis(1).await;

        let jpeg = jpeg_len(&buf[..fifo_len]).ok_or(Error::NoJpeg)?;
        Ok(Capture { fifo_len, jpeg_len: jpeg })
    }
}