//! Native protocol decoders. Each walks edges via the capture's summary tree
//! and emits annotations grouped into rows.

pub(crate) mod adns5020;
pub(crate) mod can;
pub(crate) mod dcf77;
pub(crate) mod dmx512;
pub(crate) mod edid;
pub(crate) mod i2c;
pub(crate) mod i2cfilter;
pub(crate) mod i2s;
pub(crate) mod ir_nec;
pub(crate) mod ir_rc5;
pub(crate) mod ir_rc6;
pub(crate) mod jtag;
pub(crate) mod jtag_stm32;
pub(crate) mod lin;
pub(crate) mod mdio;
pub(crate) mod mlx90614;
pub(crate) mod modbus_rtu;
pub(crate) mod mxc6225xu;
pub(crate) mod nunchuk;
pub(crate) mod onewire;
pub(crate) mod pan1321;
pub(crate) mod parallel;
pub(crate) mod ps2;
pub(crate) mod pwm;
pub(crate) mod rtc8564;
pub(crate) mod sdcard_sd;
pub(crate) mod sdcard_spi;
pub(crate) mod seven_segment;
pub(crate) mod spi;
pub(crate) mod spiflash;
pub(crate) mod swd;
pub(crate) mod timing;
pub(crate) mod uart;
pub(crate) mod usb_packet;
pub(crate) mod usb_request;
pub(crate) mod usb_signalling;
pub(crate) mod wiegand;
pub(crate) mod ws2812;

use crate::capture::Snapshot;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

pub use adns5020::Adns5020Config;
pub use can::CanConfig;
pub use dcf77::Dcf77Config;
pub use dmx512::Dmx512Config;
pub use edid::EdidConfig;
pub use i2c::I2cConfig;
pub use i2cfilter::I2cFilterConfig;
pub use i2s::{I2sConfig, I2sVariant};
pub use ir_nec::{IrNecConfig, NecMode};
pub use ir_rc5::IrRc5Config;
pub use ir_rc6::IrRc6Config;
pub use jtag::JtagConfig;
pub use jtag_stm32::JtagStm32Config;
pub use lin::{LinConfig, LinVersion};
pub use mdio::MdioConfig;
pub use mlx90614::Mlx90614Config;
pub use modbus_rtu::ModbusRtuConfig;
pub use mxc6225xu::Mxc6225xuConfig;
pub use nunchuk::NunchukConfig;
pub use onewire::OneWireConfig;
pub use pan1321::Pan1321Config;
pub use parallel::{ClkEdge, ParallelConfig};
pub use ps2::Ps2Config;
pub use pwm::PwmConfig;
pub use rtc8564::Rtc8564Config;
pub use sdcard_sd::SdCardSdConfig;
pub use sdcard_spi::SdCardSpiConfig;
pub use seven_segment::SevenSegmentConfig;
pub use spi::SpiConfig;
pub use spiflash::SpiFlashConfig;
pub use swd::SwdConfig;
pub use timing::{TimingConfig, TimingEdge};
pub use uart::{Parity, UartConfig};
pub use usb_packet::UsbPacketConfig;
pub use usb_request::UsbRequestConfig;
pub use usb_signalling::UsbSignallingConfig;
pub use wiegand::WiegandConfig;
pub use ws2812::{Ws2812Config, Ws2812Order};

/// Annotation classes; the UI maps these to colours.
pub mod class {
    pub const DATA: u8 = 0;
    pub const ADDRESS: u8 = 1;
    pub const CONTROL: u8 = 2;
    pub const ACK: u8 = 3;
    pub const WARN: u8 = 4;
    pub const ERROR: u8 = 5;
    /// Several annotations merged because they are too narrow to draw.
    pub const DENSE: u8 = 255;

    pub fn name(c: u8) -> &'static str {
        match c {
            DATA => "data",
            ADDRESS => "address",
            CONTROL => "control",
            ACK => "ack",
            WARN => "warning",
            ERROR => "error",
            DENSE => "dense",
            _ => "other",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Annotation {
    pub start: u64,
    pub end: u64,
    pub row: u8,
    pub class: u8,
    pub text: String,
}

/// Structured protocol frame compatible with sigrok's `OUTPUT_PYTHON` model
/// (`(start_sample, end_sample, data)`), used to feed stacked higher-level decoders.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProtocolFrame {
    pub start: u64,
    pub end: u64,
    pub data: serde_json::Value,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedAnnotation {
    pub index: usize,
    pub start: u64,
    pub end: u64,
    pub row: u8,
    pub class: u8,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilteredPage {
    pub total: usize,
    pub total_all: usize,
    pub items: Vec<IndexedAnnotation>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalLine {
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub hex: String,
    pub count: usize,
    pub has_error: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Hex,
    Dec,
    Bin,
    Ascii,
}

pub fn fmt_value(v: u32, bits: u8, f: Format) -> String {
    match f {
        Format::Hex => format!("0x{:0w$X}", v, w = (bits as usize).div_ceil(4)),
        Format::Dec => v.to_string(),
        Format::Bin => format!("{:0w$b}", v, w = bits as usize),
        Format::Ascii => match v {
            0x20 => "SP".into(),
            0x21..=0x7e => (v as u8 as char).to_string(),
            0x0a => "\\n".into(),
            0x0d => "\\r".into(),
            0x09 => "\\t".into(),
            _ => format!("0x{:02X}", v),
        },
    }
}

#[cfg(test)]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestStackedConfig {
    #[serde(default)]
    pub parent_id: Option<u32>,
    #[serde(default = "default_test_input_proto")]
    pub input_protocol: String,
    #[serde(default)]
    pub output_protocol: Option<String>,
    /// Optional prefix prepended to each decoded annotation & emitted frame tag.
    #[serde(default)]
    pub tag_prefix: String,
    /// Optional filter matching the parent frame's `data[0]` string tag.
    #[serde(default)]
    pub filter_tag: Option<String>,
}

#[cfg(test)]
fn default_test_input_proto() -> String {
    "i2c".into()
}

#[cfg(test)]
impl TestStackedConfig {
    fn decode_stacked(
        &self,
        samplerate: u64,
        total_samples: u64,
        parent_frames: &[ProtocolFrame],
        cancel: &AtomicBool,
        rows: &mut [Vec<Annotation>],
        frames: &mut Vec<ProtocolFrame>,
    ) {
        for f in parent_frames {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let tag = f.data.get(0).and_then(|v| v.as_str()).unwrap_or("");
            if let Some(want) = self.filter_tag.as_deref() {
                if tag != want {
                    continue;
                }
            }
            let val = f.data.get(1).cloned().unwrap_or(serde_json::Value::Null);
            let label = if self.tag_prefix.is_empty() {
                format!("{tag}:{val}@{samplerate}/{total_samples}")
            } else {
                format!("{}:{tag}:{val}", self.tag_prefix)
            };
            rows[0].push(Annotation {
                start: f.start,
                end: f.end,
                row: 0,
                class: class::DATA,
                text: label.clone(),
            });
            frames.push(ProtocolFrame {
                start: f.start,
                end: f.end,
                data: serde_json::json!([
                    if self.tag_prefix.is_empty() { tag } else { self.tag_prefix.as_str() },
                    val,
                    samplerate
                ]),
            });
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DecoderConfig {
    Uart(UartConfig),
    I2c(I2cConfig),
    Spi(SpiConfig),
    Can(CanConfig),
    OneWire(OneWireConfig),
    I2s(I2sConfig),
    Parallel(ParallelConfig),
    Ws2812(Ws2812Config),
    Pwm(PwmConfig),
    Timing(TimingConfig),
    Jtag(JtagConfig),
    Dcf77(Dcf77Config),
    #[serde(rename = "modbus_rtu", alias = "modbusrtu")]
    ModbusRtu(ModbusRtuConfig),
    #[serde(rename = "sdcard_spi", alias = "sdcardspi")]
    SdCardSpi(SdCardSpiConfig),
    #[serde(rename = "sdcard_sd", alias = "sdcardsd")]
    SdCardSd(SdCardSdConfig),
    Dmx512(Dmx512Config),
    #[serde(rename = "ir_nec", alias = "irnec")]
    IrNec(IrNecConfig),
    #[serde(rename = "ir_rc5", alias = "irrc5")]
    IrRc5(IrRc5Config),
    #[serde(rename = "ir_rc6", alias = "irrc6")]
    IrRc6(IrRc6Config),
    Ps2(Ps2Config),
    Wiegand(WiegandConfig),
    #[serde(rename = "seven_segment", alias = "sevensegment", alias = "7seg")]
    SevenSegment(SevenSegmentConfig),
    Swd(SwdConfig),
    Lin(LinConfig),
    Mdio(MdioConfig),
    I2cFilter(I2cFilterConfig),
    #[serde(rename = "jtag_stm32")]
    JtagStm32(JtagStm32Config),
    Rtc8564(Rtc8564Config),
    Mlx90614(Mlx90614Config),
    Mxc6225xu(Mxc6225xuConfig),
    Nunchuk(NunchukConfig),
    Pan1321(Pan1321Config),
    Adns5020(Adns5020Config),
    SpiFlash(SpiFlashConfig),
    Edid(EdidConfig),
    #[serde(rename = "usb_signalling", alias = "usbsignalling")]
    UsbSignalling(UsbSignallingConfig),
    #[serde(rename = "usb_packet", alias = "usbpacket")]
    UsbPacket(UsbPacketConfig),
    #[serde(rename = "usb_request", alias = "usbrequest")]
    UsbRequest(UsbRequestConfig),
    #[cfg(test)]
    TestStacked(TestStackedConfig),
}

impl DecoderConfig {
    pub fn kind_name(&self) -> &'static str {
        match self {
            DecoderConfig::Uart(_) => "UART",
            DecoderConfig::I2c(_) => "I²C",
            DecoderConfig::Spi(_) => "SPI",
            DecoderConfig::Can(_) => "CAN",
            DecoderConfig::OneWire(_) => "1-Wire",
            DecoderConfig::I2s(_) => "I²S",
            DecoderConfig::Parallel(_) => "Parallel",
            DecoderConfig::Ws2812(_) => "WS2812",
            DecoderConfig::Pwm(_) => "PWM",
            DecoderConfig::Timing(_) => "Timing",
            DecoderConfig::Jtag(_) => "JTAG",
            DecoderConfig::Dcf77(_) => "DCF77",
            DecoderConfig::ModbusRtu(_) => "Modbus RTU",
            DecoderConfig::SdCardSpi(_) => "SD Card (SPI)",
            DecoderConfig::SdCardSd(_) => "SD Card (SD)",
            DecoderConfig::Dmx512(_) => "DMX512",
            DecoderConfig::IrNec(_) => "IR NEC",
            DecoderConfig::IrRc5(_) => "IR RC-5",
            DecoderConfig::IrRc6(_) => "IR RC-6",
            DecoderConfig::Ps2(_) => "PS/2",
            DecoderConfig::Wiegand(_) => "Wiegand",
            DecoderConfig::SevenSegment(_) => "7-Segment",
            DecoderConfig::Swd(_) => "SWD",
            DecoderConfig::Lin(_) => "LIN",
            DecoderConfig::Mdio(_) => "MDIO",
            DecoderConfig::I2cFilter(_) => "I²C Filter",
            DecoderConfig::JtagStm32(_) => "JTAG STM32",
            DecoderConfig::Rtc8564(_) => "RTC-8564",
            DecoderConfig::Mlx90614(_) => "MLX90614",
            DecoderConfig::Mxc6225xu(_) => "MXC6225XU",
            DecoderConfig::Nunchuk(_) => "Wii Nunchuk",
            DecoderConfig::Pan1321(_) => "PAN1321",
            DecoderConfig::Adns5020(_) => "ADNS-5020",
            DecoderConfig::SpiFlash(_) => "SPI Flash",
            DecoderConfig::Edid(_) => "EDID",
            DecoderConfig::UsbSignalling(_) => "USB Signalling",
            DecoderConfig::UsbPacket(_) => "USB Packet",
            DecoderConfig::UsbRequest(_) => "USB Request",
            #[cfg(test)]
            DecoderConfig::TestStacked(_) => "TestStacked",
        }
    }

    pub(crate) fn value_format(&self) -> Option<Format> {
        match self {
            DecoderConfig::Uart(c) => Some(c.format),
            DecoderConfig::I2c(c) => Some(c.format),
            DecoderConfig::Spi(c) => Some(c.format),
            DecoderConfig::Can(c) => Some(c.format),
            DecoderConfig::OneWire(c) => Some(c.format),
            DecoderConfig::I2s(c) => Some(c.format),
            DecoderConfig::Parallel(c) => Some(c.format),
            DecoderConfig::UsbPacket(c) => Some(c.format),
            DecoderConfig::Jtag(c) => Some(c.format),
            DecoderConfig::Dmx512(c) => Some(c.format),
            DecoderConfig::IrNec(c) => Some(c.format),
            DecoderConfig::IrRc5(c) => Some(c.format),
            DecoderConfig::IrRc6(c) => Some(c.format),
            DecoderConfig::Ps2(c) => Some(c.format),
            DecoderConfig::Wiegand(c) => Some(c.format),
            DecoderConfig::Swd(c) => Some(c.format),
            DecoderConfig::Lin(c) => Some(c.format),
            DecoderConfig::Mdio(c) => Some(c.format),
            DecoderConfig::Ws2812(_)
            | DecoderConfig::Pwm(_)
            | DecoderConfig::Timing(_)
            | DecoderConfig::Dcf77(_)
            | DecoderConfig::ModbusRtu(_)
            | DecoderConfig::SdCardSpi(_)
            | DecoderConfig::SdCardSd(_)
            | DecoderConfig::SevenSegment(_)
            | DecoderConfig::I2cFilter(_)
            | DecoderConfig::JtagStm32(_)
            | DecoderConfig::Rtc8564(_)
            | DecoderConfig::Mlx90614(_)
            | DecoderConfig::Mxc6225xu(_)
            | DecoderConfig::Nunchuk(_)
            | DecoderConfig::Pan1321(_)
            | DecoderConfig::Adns5020(_)
            | DecoderConfig::SpiFlash(_)
            | DecoderConfig::Edid(_)
            | DecoderConfig::UsbSignalling(_)
            | DecoderConfig::UsbRequest(_) => None,
            #[cfg(test)]
            DecoderConfig::TestStacked(_) => None,
        }
    }

    pub fn rows(&self) -> Vec<&'static str> {
        match self {
            DecoderConfig::Uart(c) => {
                if c.tx.is_some() {
                    vec!["RX Data", "RX Errors", "TX Data", "TX Errors"]
                } else {
                    vec!["Data", "Errors"]
                }
            }
            DecoderConfig::I2c(_) => vec!["Data", "Events"],
            DecoderConfig::Spi(_) => vec!["MOSI", "MISO"],
            DecoderConfig::Can(_) => vec!["Frames", "Fields", "Errors"],
            DecoderConfig::OneWire(_) => vec!["Data", "Events"],
            DecoderConfig::I2s(_) => vec!["Left", "Right"],
            DecoderConfig::Parallel(_) => vec!["Data"],
            DecoderConfig::Ws2812(_) => vec!["Pixels", "Events"],
            DecoderConfig::Pwm(_) => vec!["Cycles"],
            DecoderConfig::Timing(_) => vec!["Delta / Freq", "Edge Count", "Jitter"],
            DecoderConfig::Jtag(_) => vec!["TDI", "TDO", "States"],
            DecoderConfig::Dcf77(_) => vec!["Time", "Fields", "Bits"],
            DecoderConfig::ModbusRtu(c) => {
                if c.tx.is_some() {
                    vec!["RX Frames", "RX Fields", "TX Frames", "TX Fields", "Errors"]
                } else {
                    vec!["Frames", "Fields", "Errors"]
                }
            }
            DecoderConfig::SdCardSpi(_) => vec!["Commands", "Responses", "Fields"],
            DecoderConfig::SdCardSd(c) => {
                if c.dat0.is_some() {
                    vec!["Commands", "Responses", "Data", "Fields"]
                } else {
                    vec!["Commands", "Responses", "Fields"]
                }
            }
            DecoderConfig::Dmx512(_) => vec!["Packets", "Slots", "Errors"],
            DecoderConfig::IrNec(_) => vec!["Frames", "Fields", "Bits"],
            DecoderConfig::IrRc5(_) => vec!["Frames", "Fields", "Bits"],
            DecoderConfig::IrRc6(_) => vec!["Frames", "Fields", "Bits"],
            DecoderConfig::Ps2(_) => vec!["Data", "Events", "Bits"],
            DecoderConfig::Wiegand(_) => vec!["Frames", "Fields", "Bits"],
            DecoderConfig::SevenSegment(_) => vec!["Display", "Segments"],
            DecoderConfig::Swd(_) => vec!["Transactions", "Fields", "Errors"],
            DecoderConfig::Lin(_) => vec!["Frames", "Fields", "Errors"],
            DecoderConfig::Mdio(_) => vec!["Frames", "Fields", "Errors"],
            DecoderConfig::I2cFilter(_) => vec!["Filtered"],
            DecoderConfig::JtagStm32(_) => vec!["IR", "DR", "Fields"],
            DecoderConfig::Rtc8564(_) => vec!["Date/Time", "Registers", "Fields"],
            DecoderConfig::Mlx90614(_) => vec!["Temperature (°C)", "Temperature (K)", "Registers / PEC"],
            DecoderConfig::Mxc6225xu(_) => vec!["Registers", "Details"],
            DecoderConfig::Nunchuk(_) => vec!["Summary", "Fields"],
            DecoderConfig::Pan1321(_) => vec!["Host (TX)", "Device (RX)"],
            DecoderConfig::Adns5020(_) => vec!["Reads", "Writes"],
            DecoderConfig::SpiFlash(_) => vec!["Commands", "Fields"],
            DecoderConfig::Edid(_) => vec!["Sections", "Fields"],
            DecoderConfig::UsbSignalling(_) => vec!["Bits", "Symbols", "Events"],
            DecoderConfig::UsbPacket(_) => vec!["Packets", "Fields", "Errors"],
            DecoderConfig::UsbRequest(_) => vec!["Requests", "Descriptors", "Errors"],
            #[cfg(test)]
            DecoderConfig::TestStacked(_) => vec!["Frames"],
        }
    }

    pub fn output_protocol(&self) -> Option<&'static str> {
        match self {
            DecoderConfig::I2c(_) | DecoderConfig::I2cFilter(_) => Some("i2c"),
            DecoderConfig::Spi(_) => Some("spi"),
            DecoderConfig::Uart(_) => Some("uart"),
            DecoderConfig::OneWire(_) => Some("onewire_link"),
            DecoderConfig::Can(_) => Some("can"),
            DecoderConfig::I2s(_) => Some("i2s"),
            DecoderConfig::UsbSignalling(_) => Some("usb_signalling"),
            DecoderConfig::UsbPacket(_) => Some("usb_packet"),
            DecoderConfig::Jtag(_) => Some("jtag"),
            DecoderConfig::Swd(_) => Some("swd"),
            DecoderConfig::Lin(_) => Some("lin"),
            DecoderConfig::Mdio(_) => Some("mdio"),
            #[cfg(test)]
            DecoderConfig::TestStacked(c) => match c.output_protocol.as_deref() {
                Some("i2c") => Some("i2c"),
                Some("test_mid") => Some("test_mid"),
                Some(_) => Some("test"),
                None => None,
            },
            _ => None,
        }
    }

    /// True if this native decoder stacks on top of a parent decoder's structured
    /// `ProtocolFrame`s instead of reading raw digital capture channels directly.
    pub fn is_stacked(&self) -> bool {
        matches!(
            self,
            DecoderConfig::I2cFilter(_)
                | DecoderConfig::JtagStm32(_)
                | DecoderConfig::Rtc8564(_)
                | DecoderConfig::Mlx90614(_)
                | DecoderConfig::Mxc6225xu(_)
                | DecoderConfig::Nunchuk(_)
                | DecoderConfig::Pan1321(_)
                | DecoderConfig::Adns5020(_)
                | DecoderConfig::SpiFlash(_)
                | DecoderConfig::SdCardSpi(_)
                | DecoderConfig::Edid(_)
                | DecoderConfig::UsbPacket(_)
                | DecoderConfig::UsbRequest(_)
        ) || {
            #[cfg(test)]
            {
                matches!(self, DecoderConfig::TestStacked(_))
            }
            #[cfg(not(test))]
            {
                false
            }
        }
    }

    /// Parent decoder instance ID for stacked native decoders.
    pub fn parent_id(&self) -> Option<u32> {
        match self {
            DecoderConfig::I2cFilter(c) => c.parent_id,
            DecoderConfig::JtagStm32(c) => c.parent_id,
            DecoderConfig::Rtc8564(c) => c.parent_id,
            DecoderConfig::Mlx90614(c) => c.parent_id,
            DecoderConfig::Mxc6225xu(c) => c.parent_id,
            DecoderConfig::Nunchuk(c) => c.parent_id,
            DecoderConfig::Pan1321(c) => c.parent_id,
            DecoderConfig::Adns5020(c) => c.parent_id,
            DecoderConfig::SpiFlash(c) => c.parent_id,
            DecoderConfig::SdCardSpi(c) => c.parent_id,
            DecoderConfig::Edid(c) => c.parent_id,
            DecoderConfig::UsbPacket(c) => c.parent_id,
            DecoderConfig::UsbRequest(c) => c.parent_id,
            #[cfg(test)]
            DecoderConfig::TestStacked(c) => c.parent_id,
            _ => None,
        }
    }

    /// Update the parent decoder instance ID for stacked native decoders (no-op for raw decoders).
    pub fn set_parent_id(&mut self, parent_id: u32) {
        match self {
            DecoderConfig::I2cFilter(c) => c.parent_id = Some(parent_id),
            DecoderConfig::JtagStm32(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Rtc8564(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Mlx90614(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Mxc6225xu(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Nunchuk(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Pan1321(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Adns5020(c) => c.parent_id = Some(parent_id),
            DecoderConfig::SpiFlash(c) => c.parent_id = Some(parent_id),
            DecoderConfig::SdCardSpi(c) => c.parent_id = Some(parent_id),
            DecoderConfig::Edid(c) => c.parent_id = Some(parent_id),
            DecoderConfig::UsbPacket(c) => c.parent_id = Some(parent_id),
            DecoderConfig::UsbRequest(c) => c.parent_id = Some(parent_id),
            #[cfg(test)]
            DecoderConfig::TestStacked(c) => c.parent_id = Some(parent_id),
            _ => {}
        }
    }

    /// Protocol identifier consumed by a stacked native decoder (e.g. `"i2c"`, `"spi"`, `"uart"`).
    pub fn input_protocol(&self) -> Option<&'static str> {
        match self {
            DecoderConfig::I2cFilter(_)
            | DecoderConfig::Rtc8564(_)
            | DecoderConfig::Mlx90614(_)
            | DecoderConfig::Mxc6225xu(_)
            | DecoderConfig::Nunchuk(_)
            | DecoderConfig::Edid(_) => Some("i2c"),
            DecoderConfig::JtagStm32(_) => Some("jtag"),
            DecoderConfig::Pan1321(_) => Some("uart"),
            DecoderConfig::Adns5020(_) | DecoderConfig::SpiFlash(_) | DecoderConfig::SdCardSpi(_) => Some("spi"),
            DecoderConfig::UsbPacket(_) => Some("usb_signalling"),
            DecoderConfig::UsbRequest(_) => Some("usb_packet"),
            #[cfg(test)]
            DecoderConfig::TestStacked(c) => Some(match c.input_protocol.as_str() {
                "i2c" => "i2c",
                "test_mid" => "test_mid",
                _ => "test",
            }),
            _ => None,
        }
    }

    /// Decode structured `ProtocolFrame`s produced by a parent decoder, returning both
    /// visual annotations per row (sorted by `start`) and structured frames for any
    /// further downstream stacked decoder.
    pub fn decode_stacked(
        &self,
        samplerate: u64,
        total_samples: u64,
        parent_frames: &[ProtocolFrame],
        cancel: &AtomicBool,
    ) -> (Vec<Vec<Annotation>>, Vec<ProtocolFrame>) {
        let mut rows: Vec<Vec<Annotation>> = vec![Vec::new(); self.rows().len()];
        let mut frames: Vec<ProtocolFrame> = Vec::new();
        let _ = (samplerate, total_samples);
        match self {
            DecoderConfig::I2cFilter(c) => i2cfilter::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::JtagStm32(c) => jtag_stm32::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Rtc8564(c) => rtc8564::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Mlx90614(c) => mlx90614::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Mxc6225xu(c) => mxc6225xu::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Nunchuk(c) => nunchuk::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Pan1321(c) => pan1321::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Adns5020(c) => adns5020::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::SpiFlash(c) => spiflash::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::SdCardSpi(c) => sdcard_spi::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::Edid(c) => edid::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames),
            DecoderConfig::UsbPacket(c) => {
                usb_packet::decode_stacked(c, parent_frames, cancel, &mut rows, &mut frames);
            }
            DecoderConfig::UsbRequest(c) => {
                usb_request::decode_stacked(c, parent_frames, cancel, &mut rows);
            }
            #[cfg(test)]
            DecoderConfig::TestStacked(c) => {
                c.decode_stacked(samplerate, total_samples, parent_frames, cancel, &mut rows, &mut frames);
            }
            _ => {}
        }
        for r in &mut rows {
            r.sort_by_key(|a| a.start);
        }
        (rows, frames)
    }

    /// Decode the snapshot. Returns annotations per row, each sorted by start.
    pub fn decode(&self, snap: &Snapshot, cancel: &AtomicBool) -> Vec<Vec<Annotation>> {
        self.decode_with_frames(snap, cancel).0
    }

    /// Decode the snapshot, returning both visual annotations per row and structured
    /// `OUTPUT_PYTHON`-compatible frames for downstream stacked decoders.
    pub fn decode_with_frames(
        &self,
        snap: &Snapshot,
        cancel: &AtomicBool,
    ) -> (Vec<Vec<Annotation>>, Vec<ProtocolFrame>) {
        let mut rows = vec![Vec::new(); self.rows().len()];
        let mut frames = Vec::new();
        if snap.len < 2 || self.is_stacked() {
            return (rows, frames);
        }
        let mut out = |a: Annotation| rows[a.row as usize].push(a);
        let mut fout = |f: ProtocolFrame| frames.push(f);
        match self {
            DecoderConfig::Uart(c) => uart::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::I2c(c) => i2c::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Spi(c) => spi::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Can(c) => can::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::OneWire(c) => onewire::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::I2s(c) => i2s::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Parallel(c) => parallel::decode(c, snap, cancel, &mut out),
            DecoderConfig::Ws2812(c) => ws2812::decode(c, snap, cancel, &mut out),
            DecoderConfig::Pwm(c) => pwm::decode(c, snap, cancel, &mut out),
            DecoderConfig::Timing(c) => timing::decode(c, snap, cancel, &mut out),
            DecoderConfig::UsbSignalling(c) => usb_signalling::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Jtag(c) => jtag::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Dcf77(c) => dcf77::decode(c, snap, cancel, &mut out),
            DecoderConfig::ModbusRtu(c) => modbus_rtu::decode(c, snap, cancel, &mut out),
            DecoderConfig::SdCardSd(c) => sdcard_sd::decode(c, snap, cancel, &mut out),
            DecoderConfig::Dmx512(c) => dmx512::decode(c, snap, cancel, &mut out),
            DecoderConfig::IrNec(c) => ir_nec::decode(c, snap, cancel, &mut out),
            DecoderConfig::IrRc5(c) => ir_rc5::decode(c, snap, cancel, &mut out),
            DecoderConfig::IrRc6(c) => ir_rc6::decode(c, snap, cancel, &mut out),
            DecoderConfig::Ps2(c) => ps2::decode(c, snap, cancel, &mut out),
            DecoderConfig::Wiegand(c) => wiegand::decode(c, snap, cancel, &mut out),
            DecoderConfig::SevenSegment(c) => seven_segment::decode(c, snap, cancel, &mut out),
            DecoderConfig::Swd(c) => swd::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Lin(c) => lin::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::Mdio(c) => mdio::decode_with_frames(c, snap, cancel, &mut out, &mut fout),
            DecoderConfig::I2cFilter(_)
            | DecoderConfig::JtagStm32(_)
            | DecoderConfig::Rtc8564(_)
            | DecoderConfig::Mlx90614(_)
            | DecoderConfig::Mxc6225xu(_)
            | DecoderConfig::Nunchuk(_)
            | DecoderConfig::Pan1321(_)
            | DecoderConfig::Adns5020(_)
            | DecoderConfig::SpiFlash(_)
            | DecoderConfig::SdCardSpi(_)
            | DecoderConfig::Edid(_)
            | DecoderConfig::UsbPacket(_)
            | DecoderConfig::UsbRequest(_) => {}
            #[cfg(test)]
            DecoderConfig::TestStacked(_) => {}
        }
        for r in &mut rows {
            r.sort_by_key(|a| a.start);
        }
        (rows, frames)
    }
}

#[inline]
pub(crate) fn bit(snap: &Snapshot, ch: u8, i: u64) -> bool {
    (snap.get(i) & crate::capture::channel_mask(ch)) != 0
}

/// Annotations visible in [start, end], merging ones narrower than `min_w`
/// samples into DENSE blocks so the renderer never draws millions of boxes.
pub fn query(row: &[Annotation], start: u64, end: u64, min_w: f64, limit: usize) -> Vec<Annotation> {
    let first = row.partition_point(|a| a.end < start);
    let mut out: Vec<Annotation> = Vec::new();
    for a in &row[first..] {
        if a.start > end || out.len() >= limit {
            break;
        }
        if a.end < start {
            continue;
        }
        // Treat zero-width (start == end) annotations as 1-sample points so they
        // remain visible with labels when zoomed in (min_w <= 1.0) and never underflow.
        let width = a.end.saturating_sub(a.start).max(1) as f64;
        let narrow = width < min_w;
        if narrow {
            if let Some(last) = out.last_mut() {
                if last.class == class::DENSE && (a.start as f64 - last.end as f64) < min_w {
                    last.end = last.end.max(a.end);
                    continue;
                }
            }
            out.push(Annotation { start: a.start, end: a.end, row: a.row, class: class::DENSE, text: String::new() });
        } else {
            out.push(a.clone());
        }
    }
    out
}

/// Filter annotations by case-insensitive substring and optional class filter
/// ("all", "errors", "data", "address", "control"), returning one page with
/// original row indices preserved.
pub fn search_page(row: &[Annotation], offset: usize, limit: usize, needle: &str, class_filter: &str) -> FilteredPage {
    let q = needle.trim().to_ascii_lowercase();
    let matches_class = |c: u8| -> bool {
        match class_filter {
            "" | "all" => true,
            "errors" => c == class::ERROR || c == class::WARN,
            "data" => c == class::DATA,
            "address" => c == class::ADDRESS,
            "control" => c == class::CONTROL || c == class::ACK,
            _ => true,
        }
    };
    if q.is_empty() && (class_filter.is_empty() || class_filter == "all") {
        let end = (offset + limit).min(row.len());
        let items = row[offset.min(end)..end]
            .iter()
            .enumerate()
            .map(|(i, a)| IndexedAnnotation {
                index: offset + i,
                start: a.start,
                end: a.end,
                row: a.row,
                class: a.class,
                text: a.text.clone(),
            })
            .collect();
        return FilteredPage { total: row.len(), total_all: row.len(), items };
    }
    let mut total = 0usize;
    let mut items = Vec::with_capacity(limit.min(128));
    for (idx, a) in row.iter().enumerate() {
        if !matches_class(a.class) {
            continue;
        }
        if !q.is_empty() && !a.text.to_ascii_lowercase().contains(&q) {
            continue;
        }
        if total >= offset && items.len() < limit {
            items.push(IndexedAnnotation {
                index: idx,
                start: a.start,
                end: a.end,
                row: a.row,
                class: a.class,
                text: a.text.clone(),
            });
        }
        total += 1;
    }
    FilteredPage { total, total_all: row.len(), items }
}

pub(crate) fn parse_byte_token_with_dec(text: &str, decimal_mode: bool) -> Option<u8> {
    if text == "\\n" {
        return Some(b'\n');
    }
    if text == "\\r" {
        return Some(b'\r');
    }
    if text == "\\t" {
        return Some(b'\t');
    }
    if text == "SP" {
        return Some(b' ');
    }
    let bytes = text.as_bytes();
    if bytes.len() == 3 && bytes[0] == b'\'' && bytes[2] == b'\'' && (0x20..=0x7E).contains(&bytes[1]) {
        return Some(bytes[1]);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        if !hex.is_empty() && hex.len() <= 2 {
            return u8::from_str_radix(hex, 16).ok();
        }
    }
    if bytes.len() == 8 && bytes.iter().all(|&b| b == b'0' || b == b'1') {
        return u8::from_str_radix(text, 2).ok();
    }
    if decimal_mode {
        if let Ok(v) = text.parse::<u16>() {
            if v <= 255 {
                return Some(v as u8);
            }
        }
    }
    if bytes.len() == 1 && (0x20..=0x7E).contains(&bytes[0]) {
        return Some(bytes[0]);
    }
    if !decimal_mode {
        if let Ok(v) = text.parse::<u16>() {
            if v <= 255 {
                return Some(v as u8);
            }
        }
    }
    None
}

#[cfg(test)]
pub(crate) fn parse_byte_token(text: &str) -> Option<u8> {
    parse_byte_token_with_dec(text, false)
}

fn is_decimal_byte_row(row: &[Annotation]) -> bool {
    let mut saw_multi_digit = false;
    for a in row {
        let b = a.text.as_bytes();
        if !(1..=3).contains(&b.len()) || !b.iter().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if a.text.parse::<u16>().map_or(true, |v| v > 255) {
            return false;
        }
        if b.len() >= 2 {
            saw_multi_digit = true;
        }
    }
    saw_multi_digit
}

/// Group byte/packet annotations into timestamped terminal lines, breaking on
/// newlines (`\n`), idle gaps, or max line length.
pub fn terminal_lines(row: &[Annotation], samplerate: u64, max_lines: usize) -> Vec<TerminalLine> {
    if row.is_empty() || max_lines == 0 {
        return vec![];
    }
    let decimal_mode = is_decimal_byte_row(row);
    let gap_min = (samplerate as f64 * 0.002).max(16.0) as u64; // >= 2 ms
    let mut out = Vec::new();
    let mut cur_start = 0u64;
    let mut cur_end = 0u64;
    let mut cur_text = String::new();
    let mut cur_hex = String::new();
    let mut cur_count = 0usize;
    let mut cur_err = false;
    let mut last_dur = 0u64;

    let flush = |out: &mut Vec<TerminalLine>,
                 start: u64,
                 end: u64,
                 text: &mut String,
                 hex: &mut String,
                 count: &mut usize,
                 has_err: &mut bool| {
        if *count == 0 {
            return;
        }
        out.push(TerminalLine {
            start,
            end,
            text: std::mem::take(text),
            hex: std::mem::take(hex),
            count: *count,
            has_error: *has_err,
        });
        *count = 0;
        *has_err = false;
    };

    for a in row {
        if out.len() >= max_lines {
            break;
        }
        let gap_thresh = (last_dur.saturating_mul(12)).max(gap_min);
        if cur_count > 0 && (a.start.saturating_sub(cur_end) > gap_thresh || cur_count >= 120) {
            flush(&mut out, cur_start, cur_end, &mut cur_text, &mut cur_hex, &mut cur_count, &mut cur_err);
            if out.len() >= max_lines {
                break;
            }
        }
        if cur_count == 0 {
            cur_start = a.start;
        }
        cur_end = a.end;
        cur_count += 1;
        last_dur = a.end.saturating_sub(a.start).max(1);
        if a.class == class::ERROR || a.class == class::WARN {
            cur_err = true;
        }

        let parsed = if a.class != class::CONTROL && a.class != class::ACK {
            parse_byte_token_with_dec(&a.text, decimal_mode)
        } else {
            None
        };
        if let Some(b) = parsed {
            if !cur_hex.is_empty() {
                cur_hex.push(' ');
            }
            cur_hex.push_str(&format!("{b:02X}"));
            match b {
                b'\n' => {
                    flush(&mut out, cur_start, cur_end, &mut cur_text, &mut cur_hex, &mut cur_count, &mut cur_err);
                }
                b'\r' => {} // omit raw CR from printable line (kept in hex)
                b'\t' => cur_text.push_str("    "),
                0x20..=0x7E => cur_text.push(b as char),
                _ => cur_text.push_str(&format!("\\x{b:02X}")),
            }
        } else {
            if !cur_text.is_empty() {
                cur_text.push(' ');
            }
            cur_text.push_str(&a.text);
            if !cur_hex.is_empty() {
                cur_hex.push(' ');
            }
            cur_hex.push_str(&a.text);
        }
    }
    if out.len() < max_lines {
        flush(&mut out, cur_start, cur_end, &mut cur_text, &mut cur_hex, &mut cur_count, &mut cur_err);
    }
    out
}

#[cfg(test)]
pub(crate) mod testutil {
    use crate::capture::{Capture, Snapshot};

    /// Builds a capture from per-sample closures.
    pub struct Builder {
        pub samples: Vec<u8>,
    }

    impl Builder {
        pub fn new(idle: u8) -> Builder {
            Builder { samples: vec![idle; 100] }
        }
        pub fn cur(&self) -> u8 {
            *self.samples.last().unwrap()
        }
        pub fn hold(&mut self, n: usize) {
            let v = self.cur();
            self.samples.extend(std::iter::repeat(v).take(n));
        }
        pub fn set(&mut self, ch: u8, level: bool) {
            let mut v = self.cur();
            if level {
                v |= 1 << ch
            } else {
                v &= !(1 << ch)
            }
            self.samples.push(v);
        }
        pub fn snap(&self, rate: u64) -> Snapshot {
            let c = Capture::new(rate, 8);
            c.append(&self.samples);
            c.snapshot()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_value_ascii_without_single_quotes() {
        assert_eq!(fmt_value(b'H' as u32, 8, Format::Ascii), "H");
        assert_eq!(fmt_value(b'i' as u32, 8, Format::Ascii), "i");
        assert_eq!(fmt_value(b'0' as u32, 8, Format::Ascii), "0");
        assert_eq!(fmt_value(b'!' as u32, 8, Format::Ascii), "!");
        assert_eq!(fmt_value(b'\'' as u32, 8, Format::Ascii), "'");
        assert_eq!(fmt_value(b'~' as u32, 8, Format::Ascii), "~");
        assert_eq!(fmt_value(b' ' as u32, 8, Format::Ascii), "SP");
        assert_eq!(fmt_value(b'\n' as u32, 8, Format::Ascii), "\\n");
        assert_eq!(fmt_value(b'\r' as u32, 8, Format::Ascii), "\\r");
        assert_eq!(fmt_value(b'\t' as u32, 8, Format::Ascii), "\\t");
        assert_eq!(fmt_value(0x00, 8, Format::Ascii), "0x00");
        assert_eq!(fmt_value(0x1F, 8, Format::Ascii), "0x1F");
        assert_eq!(fmt_value(0x7F, 8, Format::Ascii), "0x7F");
        assert_eq!(fmt_value(0xFF, 8, Format::Ascii), "0xFF");
        assert_eq!(fmt_value(0x48, 8, Format::Hex), "0x48");
        assert_eq!(fmt_value(72, 8, Format::Dec), "72");
        assert_eq!(fmt_value(0x48, 8, Format::Bin), "01001000");
    }

    #[test]
    fn parse_byte_token_handles_unquoted_and_legacy_tokens() {
        assert_eq!(parse_byte_token("H"), Some(b'H'));
        assert_eq!(parse_byte_token("i"), Some(b'i'));
        assert_eq!(parse_byte_token("2"), Some(b'2'));
        assert_eq!(parse_byte_token("SP"), Some(b' '));
        assert_eq!(parse_byte_token(" "), Some(b' '));
        assert_eq!(parse_byte_token("'H'"), Some(b'H'));
        assert_eq!(parse_byte_token("' '"), Some(b' '));
        assert_eq!(parse_byte_token("\\n"), Some(b'\n'));
        assert_eq!(parse_byte_token("\\r"), Some(b'\r'));
        assert_eq!(parse_byte_token("\\t"), Some(b'\t'));
        assert_eq!(parse_byte_token("0xFF"), Some(0xFF));
        assert_eq!(parse_byte_token("01001000"), Some(b'H'));
        assert_eq!(parse_byte_token("72"), Some(72));
        assert_eq!(parse_byte_token_with_dec("2", true), Some(2));
        assert_eq!(parse_byte_token("ACK"), None);
        assert_eq!(parse_byte_token("Write 0x50"), None);
    }

    #[test]
    fn search_and_terminal_lines_work() {
        let anns = vec![
            Annotation { start: 100, end: 200, row: 0, class: class::DATA, text: "H".into() },
            Annotation { start: 200, end: 300, row: 0, class: class::DATA, text: "i".into() },
            Annotation { start: 300, end: 400, row: 0, class: class::DATA, text: "SP".into() },
            Annotation { start: 400, end: 500, row: 0, class: class::DATA, text: "2".into() },
            Annotation { start: 500, end: 600, row: 0, class: class::DATA, text: "3".into() },
            Annotation { start: 600, end: 700, row: 0, class: class::DATA, text: "\\r".into() },
            Annotation { start: 700, end: 800, row: 0, class: class::DATA, text: "\\n".into() },
            Annotation { start: 900, end: 1000, row: 0, class: class::WARN, text: "0xFF".into() },
        ];
        let p = search_page(&anns, 0, 10, "ff", "all");
        assert_eq!((p.total, p.total_all, p.items[0].index), (1, 8, 7));
        let errs = search_page(&anns, 0, 10, "", "errors");
        assert_eq!(errs.total, 1);
        let lines = terminal_lines(&anns, 1_000_000, 10);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hi 23");
        assert_eq!(lines[0].hex, "48 69 20 32 33 0D 0A");
        assert_eq!(lines[1].text, "\\xFF");
        assert!(lines[1].has_error);

        // Decimal-formatted bytes preserve single-digit control codes (e.g. 9 = TAB).
        let dec_anns = vec![
            Annotation { start: 100, end: 200, row: 0, class: class::DATA, text: "72".into() },
            Annotation { start: 200, end: 300, row: 0, class: class::DATA, text: "9".into() },
            Annotation { start: 300, end: 400, row: 0, class: class::DATA, text: "105".into() },
            Annotation { start: 400, end: 500, row: 0, class: class::DATA, text: "10".into() },
        ];
        let dec_lines = terminal_lines(&dec_anns, 1_000_000, 10);
        assert_eq!(dec_lines.len(), 1);
        assert_eq!(dec_lines[0].text, "H    i");
        assert_eq!(dec_lines[0].hex, "48 09 69 0A");

        // Control symbols (like I2C S/P/ACK) stay verbatim rather than turning into hex bytes.
        let ctrl_anns = vec![
            Annotation { start: 100, end: 200, row: 1, class: class::CONTROL, text: "S".into() },
            Annotation { start: 200, end: 300, row: 1, class: class::ACK, text: "ACK".into() },
            Annotation { start: 300, end: 400, row: 1, class: class::CONTROL, text: "P".into() },
        ];
        let ctrl_lines = terminal_lines(&ctrl_anns, 1_000_000, 10);
        assert_eq!(ctrl_lines.len(), 1);
        assert_eq!(ctrl_lines[0].text, "S ACK P");
        assert_eq!(ctrl_lines[0].hex, "S ACK P");
    }

    #[test]
    fn native_decoders_emit_structured_protocol_frames() {
        use crate::capture::Capture;
        let cancel = AtomicBool::new(false);

        // I2C: write 0x42 to 7-bit address 0x50 on ch0=SCL, ch1=SDA
        let i2c_cfg = DecoderConfig::I2c(i2c::I2cConfig { scl: 0, sda: 1, format: Format::Hex });
        assert_eq!(i2c_cfg.output_protocol(), Some("i2c"));
        let mut i2c_samples = Vec::new();
        let push_i2c = |buf: &mut Vec<u8>, scl: u8, sda: u8, n: usize| {
            let v = scl | (sda << 1);
            buf.extend(std::iter::repeat(v).take(n));
        };
        let write_byte = |buf: &mut Vec<u8>, byte: u8| {
            for b in (0..8).rev() {
                let bit = (byte >> b) & 1;
                buf.extend(std::iter::repeat(bit << 1).take(4));
                buf.extend(std::iter::repeat(1 | (bit << 1)).take(4));
                buf.extend(std::iter::repeat(bit << 1).take(2));
            }
            buf.extend(std::iter::repeat(0u8).take(4));
            buf.extend(std::iter::repeat(1u8).take(4));
            buf.extend(std::iter::repeat(0u8).take(2));
        };
        push_i2c(&mut i2c_samples, 1, 1, 10);
        push_i2c(&mut i2c_samples, 1, 0, 5);
        push_i2c(&mut i2c_samples, 0, 0, 5);
        write_byte(&mut i2c_samples, (0x50 << 1) | 0);
        write_byte(&mut i2c_samples, 0x42);
        push_i2c(&mut i2c_samples, 0, 0, 4);
        push_i2c(&mut i2c_samples, 1, 0, 4);
        push_i2c(&mut i2c_samples, 1, 1, 10);
        let cap_i2c = Capture::new(1_000_000, 2);
        cap_i2c.append(&i2c_samples);
        let (_rows, i2c_frames) = i2c_cfg.decode_with_frames(&cap_i2c.snapshot(), &cancel);
        let tags: Vec<&str> = i2c_frames
            .iter()
            .filter_map(|f| f.data.get(0).and_then(|v| v.as_str()))
            .collect();
        assert!(tags.contains(&"START"), "{tags:?}");
        assert!(tags.contains(&"BITS"), "{tags:?}");
        assert!(tags.contains(&"ADDRESS WRITE"), "{tags:?}");
        assert!(tags.contains(&"DATA WRITE"), "{tags:?}");
        assert!(tags.contains(&"ACK"), "{tags:?}");
        assert!(tags.contains(&"STOP"), "{tags:?}");

        // SPI: mode 0 word 0xA5/0x3C on ch0=CLK, ch1=MOSI, ch2=MISO, ch3=CS#
        let spi_cfg = DecoderConfig::Spi(spi::SpiConfig {
            clk: 0,
            mosi: Some(1),
            miso: Some(2),
            cs: Some(3),
            cs_active_low: true,
            cpol: 0,
            cpha: 0,
            word_bits: 8,
            msb_first: true,
            format: Format::Hex,
        });
        assert_eq!(spi_cfg.output_protocol(), Some("spi"));
        let mut spi_samples = Vec::new();
        let mut push_spi = |clk: u8, mosi: u8, miso: u8, cs: u8, n: usize| {
            let v = clk | (mosi << 1) | (miso << 2) | (cs << 3);
            spi_samples.extend(std::iter::repeat(v).take(n));
        };
        push_spi(0, 0, 0, 1, 8);
        push_spi(0, 0, 0, 0, 4);
        for b in (0..8).rev() {
            let mo = (0xA5u8 >> b) & 1;
            let mi = (0x3Cu8 >> b) & 1;
            push_spi(0, mo, mi, 0, 4);
            push_spi(1, mo, mi, 0, 4);
        }
        push_spi(0, 0, 0, 1, 8);
        let cap_spi = Capture::new(1_000_000, 4);
        cap_spi.append(&spi_samples);
        let (_rows, spi_frames) = spi_cfg.decode_with_frames(&cap_spi.snapshot(), &cancel);
        assert!(spi_frames.iter().any(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("CS-CHANGE")));
        assert!(spi_frames.iter().any(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("BITS")));
        assert!(spi_frames.iter().any(|f| {
            f.data.get(0).and_then(|v| v.as_str()) == Some("DATA")
                && f.data.get(1).and_then(|v| v.as_u64()) == Some(0xA5)
                && f.data.get(2).and_then(|v| v.as_u64()) == Some(0x3C)
        }));
        assert!(spi_frames.iter().any(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("TRANSFER")));

        // UART: 8N1 byte 'H' (0x48) at 100kbaud / 1MHz
        let uart_cfg = DecoderConfig::Uart(uart::UartConfig {
            channel: 0,
            tx: None,
            baud: 100_000.0,
            data_bits: 8,
            parity: uart::Parity::None,
            stop_bits: 1.0,
            invert: false,
            msb_first: false,
            format: Format::Hex,
        });
        assert_eq!(uart_cfg.output_protocol(), Some("uart"));
        let mut uart_samples = vec![1u8; 20];
        uart_samples.extend(std::iter::repeat(0u8).take(10)); // start bit
        for b in 0..8 {
            uart_samples.extend(std::iter::repeat((0x48u8 >> b) & 1).take(10));
        }
        uart_samples.extend(std::iter::repeat(1u8).take(20)); // stop + idle
        let cap_uart = Capture::new(1_000_000, 1);
        cap_uart.append(&uart_samples);
        let (_rows, uart_frames) = uart_cfg.decode_with_frames(&cap_uart.snapshot(), &cancel);
        assert!(uart_frames.iter().any(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("FRAME")));

        // 1-Wire reset + presence
        let ow_cfg = DecoderConfig::OneWire(onewire::OneWireConfig {
            channel: 0,
            overdrive: false,
            format: Format::Hex,
        });
        assert_eq!(ow_cfg.output_protocol(), Some("onewire_link"));
        let mut ow_samples = vec![1u8; 20];
        ow_samples.extend(std::iter::repeat(0u8).take(500)); // 500 us reset low
        ow_samples.extend(std::iter::repeat(1u8).take(30));  // 30 us release
        ow_samples.extend(std::iter::repeat(0u8).take(100)); // 100 us presence low
        ow_samples.extend(std::iter::repeat(1u8).take(400)); // recovery high
        let cap_ow = Capture::new(1_000_000, 1);
        cap_ow.append(&ow_samples);
        let (_rows, ow_frames) = ow_cfg.decode_with_frames(&cap_ow.snapshot(), &cancel);
        assert!(ow_frames.iter().any(|f| {
            f.data.get(0).and_then(|v| v.as_str()) == Some("RESET/PRESENCE")
                && f.data.get(1).and_then(|v| v.as_bool()) == Some(true)
        }));

        // CAN, I2S, and JTAG output protocols declared
        let can_cfg = DecoderConfig::Can(can::CanConfig::default());
        assert_eq!(can_cfg.output_protocol(), Some("can"));
        let i2s_cfg = DecoderConfig::I2s(i2s::I2sConfig::default());
        assert_eq!(i2s_cfg.output_protocol(), Some("i2s"));
        let jtag_cfg = DecoderConfig::Jtag(jtag::JtagConfig::default());
        assert_eq!(jtag_cfg.output_protocol(), Some("jtag"));
        let dcf77_cfg = DecoderConfig::Dcf77(dcf77::Dcf77Config::default());
        assert_eq!(dcf77_cfg.output_protocol(), None);
        let timing_cfg = DecoderConfig::Timing(timing::TimingConfig::default());
        assert_eq!(timing_cfg.output_protocol(), None);
        assert!(!timing_cfg.is_stacked());
        assert_eq!(timing_cfg.rows(), vec!["Delta / Freq", "Edge Count", "Jitter"]);
        let timing_json = serde_json::to_string(&timing_cfg).unwrap();
        let timing_back: DecoderConfig = serde_json::from_str(&timing_json).unwrap();
        assert_eq!(timing_back.kind_name(), "Timing");
        let swd_cfg = DecoderConfig::Swd(swd::SwdConfig::default());
        assert_eq!(swd_cfg.output_protocol(), Some("swd"));
        let lin_cfg = DecoderConfig::Lin(lin::LinConfig::default());
        assert_eq!(lin_cfg.output_protocol(), Some("lin"));
        let mdio_cfg = DecoderConfig::Mdio(mdio::MdioConfig::default());
        assert_eq!(mdio_cfg.output_protocol(), Some("mdio"));

        // Verify serde roundtrip + rows + diff/bursts wiring for SWD, LIN, MDIO
        for raw in [
            r#"{"kind":"swd","swclk":0,"swdio":1,"turnaround":1,"format":"hex"}"#,
            r#"{"kind":"lin","channel":0,"baud":19200,"version":"2","invert":false,"format":"hex"}"#,
            r#"{"kind":"mdio","mdc":0,"mdio":1,"minPreamble":32,"format":"hex"}"#,
        ] {
            let cfg: DecoderConfig = serde_json::from_str(raw).unwrap();
            assert!(!cfg.is_stacked());
            assert_eq!(cfg.rows().len(), 3);
            let back = serde_json::to_string(&cfg).unwrap();
            let _: DecoderConfig = serde_json::from_str(&back).unwrap();
        }
    }

    #[test]
    fn query_handles_zero_width_annotations_safely() {
        let row = vec![
            Annotation { start: 100, end: 100, row: 0, class: class::CONTROL, text: "Start".into() },
            Annotation { start: 100, end: 200, row: 0, class: class::DATA, text: "0x50".into() },
            Annotation { start: 250, end: 250, row: 0, class: class::CONTROL, text: "Stop".into() },
        ];
        // Zoomed in (min_w = 0.0 and min_w = 0.5): zero-width annotations stay visible with labels.
        let q0 = query(&row, 100, 250, 0.0, 100);
        assert_eq!(q0.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(), ["Start", "0x50", "Stop"]);
        let q_zoom = query(&row, 100, 250, 0.5, 100);
        assert_eq!(q_zoom.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(), ["Start", "0x50", "Stop"]);
        // Querying exact point [250, 250] returns the zero-width Stop annotation.
        let q_pt = query(&row, 250, 250, 0.0, 100);
        assert_eq!(q_pt.len(), 1);
        assert_eq!(q_pt[0].text, "Stop");
        // Zoomed far out (min_w = 10.0): zero-width annotations safely collapse to DENSE without panic.
        let q_out = query(&row, 0, 500, 10.0, 100);
        assert_eq!(q_out.len(), 3);
        assert_eq!(q_out[0].class, class::DENSE);
        assert_eq!(q_out[1].text, "0x50");
        assert_eq!(q_out[2].class, class::DENSE);
    }

    #[test]
    fn multilevel_i2c_i2cfilter_edid_and_mxc6225xu_chains() {
        use crate::capture::Capture;
        let cancel = AtomicBool::new(false);

        // Build a raw digital I2C waveform containing:
        // 1) A transaction for MXC6225XU (0x15): write reg 0x02, Sr, read 0x1A
        // 2) A transaction for EDID (0x50): write offset 0x00, Sr, read 128-byte EDID
        let mut buf: Vec<u8> = Vec::new();
        let push = |buf: &mut Vec<u8>, scl: u8, sda: u8, n: usize| {
            buf.extend(std::iter::repeat(scl | (sda << 1)).take(n));
        };
        let i2c_start = |buf: &mut Vec<u8>| {
            push(buf, 1, 1, 4);
            push(buf, 1, 0, 4);
            push(buf, 0, 0, 4);
        };
        let i2c_stop = |buf: &mut Vec<u8>| {
            push(buf, 0, 0, 4);
            push(buf, 1, 0, 4);
            push(buf, 1, 1, 8);
        };
        let i2c_byte = |buf: &mut Vec<u8>, byte: u8, ack: bool| {
            for b in (0..8).rev() {
                let bit = (byte >> b) & 1;
                push(buf, 0, bit, 3);
                push(buf, 1, bit, 3);
                push(buf, 0, bit, 2);
            }
            let ack_bit = if ack { 0 } else { 1 };
            push(buf, 0, ack_bit, 3);
            push(buf, 1, ack_bit, 3);
            push(buf, 0, ack_bit, 2);
        };

        // Transaction 1: MXC6225XU @ 0x15
        i2c_start(&mut buf);
        i2c_byte(&mut buf, (0x15 << 1) | 0, true);
        i2c_byte(&mut buf, 0x02, true);
        i2c_start(&mut buf); // Sr
        i2c_byte(&mut buf, (0x15 << 1) | 1, true);
        i2c_byte(&mut buf, 0x1A, false);
        i2c_stop(&mut buf);

        // Transaction 2: EDID @ 0x50 (valid 128-byte block for SAM)
        let mut edid = [0u8; 128];
        edid[0..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        edid[8] = 0x4C;
        edid[9] = 0x2D; // SAM
        edid[18] = 1;
        edid[19] = 3;
        let sum: u8 = edid[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[127] = sum.wrapping_neg();

        i2c_start(&mut buf);
        i2c_byte(&mut buf, (0x50 << 1) | 0, true);
        i2c_byte(&mut buf, 0x00, true);
        i2c_start(&mut buf); // Sr
        i2c_byte(&mut buf, (0x50 << 1) | 1, true);
        for (idx, &b) in edid.iter().enumerate() {
            i2c_byte(&mut buf, b, idx + 1 < edid.len());
        }
        i2c_stop(&mut buf);

        let cap = Capture::new(1_000_000, 2);
        cap.append(&buf);
        let snap = cap.snapshot();

        // Level 1: I2C
        let i2c_cfg = DecoderConfig::I2c(I2cConfig { scl: 0, sda: 1, format: Format::Hex });
        let (_i2c_rows, i2c_frames) = i2c_cfg.decode_with_frames(&snap, &cancel);

        // Level 2 -> 3 chain A: i2c -> i2cfilter(0x50) -> edid
        let filt_edid = DecoderConfig::I2cFilter(I2cFilterConfig {
            parent_id: Some(0),
            address: 0x50,
            direction: "both".into(),
        });
        assert!(filt_edid.is_stacked());
        assert_eq!(filt_edid.input_protocol(), Some("i2c"));
        assert_eq!(filt_edid.output_protocol(), Some("i2c"));
        let (_f_rows, filt_edid_frames) = filt_edid.decode_stacked(snap.meta.samplerate, snap.len, &i2c_frames, &cancel);
        let edid_cfg = DecoderConfig::Edid(EdidConfig { parent_id: Some(1) });
        let (edid_rows, _) = edid_cfg.decode_stacked(snap.meta.samplerate, snap.len, &filt_edid_frames, &cancel);
        assert!(edid_rows[0].iter().any(|a| a.text.contains("SAM (Samsung Electric Company)")));
        assert!(edid_rows[0].iter().any(|a| a.text.contains("(OK)")));

        // Level 2 -> 3 chain B: i2c -> i2cfilter(0x15) -> mxc6225xu
        let filt_mxc = DecoderConfig::I2cFilter(I2cFilterConfig {
            parent_id: Some(0),
            address: 0x15,
            direction: "both".into(),
        });
        let (_fm_rows, filt_mxc_frames) = filt_mxc.decode_stacked(snap.meta.samplerate, snap.len, &i2c_frames, &cancel);
        let mxc_cfg = DecoderConfig::Mxc6225xu(Mxc6225xuConfig { parent_id: Some(2) });
        let (mxc_rows, _) = mxc_cfg.decode_stacked(snap.meta.samplerate, snap.len, &filt_mxc_frames, &cancel);
        assert_eq!(mxc_rows[0].len(), 1);
        assert!(mxc_rows[0][0].text.contains("STATUS (0x1A)") && mxc_rows[0][0].text.contains("TILT=1"));
    }

    #[test]
    fn serde_roundtrips_all_10_stacked_decoder_configs() {
        let cases = [
            r#"{"kind":"i2cfilter","parentId":1,"address":80,"direction":"both"}"#,
            r#"{"kind":"jtag_stm32","parentId":1}"#,
            r#"{"kind":"rtc8564","parentId":1}"#,
            r#"{"kind":"mlx90614","parentId":1}"#,
            r#"{"kind":"mxc6225xu","parentId":1}"#,
            r#"{"kind":"nunchuk","parentId":1}"#,
            r#"{"kind":"pan1321","parentId":1}"#,
            r#"{"kind":"adns5020","parentId":1}"#,
            r#"{"kind":"spiflash","parentId":1,"chip":"macronix_mx25l1605d"}"#,
            r#"{"kind":"sdcard_spi","parentId":1,"blockLen":512}"#,
            r#"{"kind":"edid","parentId":1}"#,
        ];
        for raw in cases {
            let mut cfg: DecoderConfig = serde_json::from_str(raw).unwrap_or_else(|e| panic!("failed {raw}: {e}"));
            assert!(cfg.is_stacked(), "expected stacked for {raw}");
            assert_eq!(cfg.parent_id(), Some(1), "parent_id for {raw}");
            assert!(cfg.input_protocol().is_some(), "input_protocol for {raw}");
            assert!(!cfg.rows().is_empty(), "rows for {raw}");
            cfg.set_parent_id(42);
            assert_eq!(cfg.parent_id(), Some(42));
            let back = serde_json::to_string(&cfg).unwrap();
            let parsed: DecoderConfig = serde_json::from_str(&back).unwrap();
            assert_eq!(parsed.parent_id(), Some(42));
        }
    }

    #[test]
    fn industrial_decoders_serde_rows_and_stacked_spi_dispatch() {
        let mb_single: DecoderConfig =
            serde_json::from_str(r#"{"kind":"modbus_rtu","channel":0,"baud":19200,"parity":"even"}"#).unwrap();
        assert!(!mb_single.is_stacked());
        assert_eq!(mb_single.kind_name(), "Modbus RTU");
        assert_eq!(mb_single.rows(), vec!["Frames", "Fields", "Errors"]);

        let mb_dual: DecoderConfig =
            serde_json::from_str(r#"{"kind":"modbus_rtu","channel":0,"tx":1,"baud":9600}"#).unwrap();
        assert_eq!(mb_dual.rows(), vec!["RX Frames", "RX Fields", "TX Frames", "TX Fields", "Errors"]);

        let sd_cmd_only: DecoderConfig = serde_json::from_str(r#"{"kind":"sdcard_sd","clk":0,"cmd":1}"#).unwrap();
        assert_eq!(sd_cmd_only.kind_name(), "SD Card (SD)");
        assert_eq!(sd_cmd_only.rows(), vec!["Commands", "Responses", "Fields"]);

        let sd_with_dat: DecoderConfig =
            serde_json::from_str(r#"{"kind":"sdcard_sd","clk":0,"cmd":1,"dat0":2,"dat1":3,"dat2":4,"dat3":5}"#).unwrap();
        assert_eq!(sd_with_dat.rows(), vec!["Commands", "Responses", "Data", "Fields"]);

        let dmx: DecoderConfig = serde_json::from_str(r#"{"kind":"dmx512","channel":0,"invert":true}"#).unwrap();
        assert_eq!(dmx.kind_name(), "DMX512");
        assert_eq!(dmx.rows(), vec!["Packets", "Slots", "Errors"]);

        // Verify DecoderConfig::decode_stacked dispatches spi -> sdcard_spi end-to-end
        let sd_spi = DecoderConfig::SdCardSpi(SdCardSpiConfig { parent_id: Some(0), block_len: 512 });
        assert!(sd_spi.is_stacked());
        assert_eq!(sd_spi.input_protocol(), Some("spi"));
        assert_eq!(sd_spi.rows(), vec!["Commands", "Responses", "Fields"]);
        let frames = vec![
            ProtocolFrame { start: 0, end: 0, data: serde_json::json!(["CS-CHANGE", 1, 0]) },
            ProtocolFrame { start: 10, end: 18, data: serde_json::json!(["DATA", 0x40, 0xFF]) },
            ProtocolFrame { start: 20, end: 28, data: serde_json::json!(["DATA", 0x00, 0xFF]) },
            ProtocolFrame { start: 30, end: 38, data: serde_json::json!(["DATA", 0x00, 0xFF]) },
            ProtocolFrame { start: 40, end: 48, data: serde_json::json!(["DATA", 0x00, 0xFF]) },
            ProtocolFrame { start: 50, end: 58, data: serde_json::json!(["DATA", 0x00, 0xFF]) },
            ProtocolFrame { start: 60, end: 68, data: serde_json::json!(["DATA", 0x95, 0xFF]) },
            ProtocolFrame { start: 70, end: 78, data: serde_json::json!(["DATA", 0xFF, 0x01]) },
            ProtocolFrame { start: 85, end: 85, data: serde_json::json!(["CS-CHANGE", 0, 1]) },
        ];
        let (rows, _) = sd_spi.decode_stacked(1_000_000, 100, &frames, &AtomicBool::new(false));
        assert!(rows[0][0].text.contains("CMD0 GO_IDLE_STATE"));
        assert!(rows[1][0].text.contains("R1: 0x01 (Idle)"));
    }
}
