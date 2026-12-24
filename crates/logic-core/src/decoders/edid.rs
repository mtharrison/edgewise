//! Clean-room MIT VESA E-EDID 1.3 / 1.4 I²C stacked decoder.
//!
//! Implemented strictly from the VESA Enhanced Extended Display Identification
//! Data (E-EDID) Standard Release A, Rev. 1.4 and the public UEFI Forum PNP ID
//! registry (I²C DDC2B slave address `0x50`).

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const EDID_ADDR: u8 = 0x50;
const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EdidConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

/// Public UEFI Forum 3-letter Plug-and-Play (PNP) vendor ID lookup.
fn pnp_vendor_name(code: &str) -> Option<&'static str> {
    match code {
        "ACI" => Some("Ancor Communications (ASUS)"),
        "ACR" => Some("Acer Technologies"),
        "AOC" => Some("AOC International"),
        "APP" => Some("Apple Computer"),
        "AUO" => Some("AU Optronics"),
        "AUS" => Some("ASUSTek Computer"),
        "BNQ" => Some("BenQ Corporation"),
        "BOE" => Some("BOE Technology Group"),
        "CMN" => Some("Chi Mei Innolux"),
        "DEL" => Some("Dell Inc."),
        "EIZ" | "ENC" => Some("Eizo Nanao Corporation"),
        "FUS" => Some("Fujitsu Siemens"),
        "GBT" => Some("Giga-Byte Technology"),
        "GSM" => Some("LG Electronics (Goldstar)"),
        "HPN" | "HWP" => Some("Hewlett-Packard"),
        "IBM" => Some("IBM Corporation"),
        "IVM" => Some("Iiyama Corporation"),
        "LEN" => Some("Lenovo Group Limited"),
        "LGD" => Some("LG Display"),
        "MEL" => Some("Mitsubishi Electric"),
        "MSI" => Some("Micro-Star International"),
        "NEC" => Some("NEC Corporation"),
        "PHL" => Some("Philips Consumer Electronics"),
        "SAM" => Some("Samsung Electric Company"),
        "SEC" => Some("Seiko Epson Corporation"),
        "SHP" => Some("Sharp Corporation"),
        "SNY" => Some("Sony Corporation"),
        "TOS" => Some("Toshiba Corporation"),
        "VSC" => Some("ViewSonic Corporation"),
        _ => None,
    }
}

/// Standard VESA Established Timings I & II + Manufacturer's Timing table (bytes 35..38).
const ESTABLISHED_TIMINGS: [(usize, u8, &str); 17] = [
    (0, 7, "720x400@70Hz"),
    (0, 6, "720x400@88Hz"),
    (0, 5, "640x480@60Hz"),
    (0, 4, "640x480@67Hz"),
    (0, 3, "640x480@72Hz"),
    (0, 2, "640x480@75Hz"),
    (0, 1, "800x600@56Hz"),
    (0, 0, "800x600@60Hz"),
    (1, 7, "800x600@72Hz"),
    (1, 6, "800x600@75Hz"),
    (1, 5, "832x624@75Hz"),
    (1, 4, "1024x768@87Hz(i)"),
    (1, 3, "1024x768@60Hz"),
    (1, 2, "1024x768@70Hz"),
    (1, 1, "1024x768@75Hz"),
    (1, 0, "1280x1024@75Hz"),
    (2, 7, "1152x870@75Hz"),
];

#[derive(Clone, Copy)]
struct EdidByte {
    start: u64,
    end: u64,
    val: u8,
}

fn decode_edid_text(slice: &[EdidByte]) -> String {
    let mut s = String::new();
    for b in slice {
        if b.val == 0x0A || b.val == 0x00 {
            break;
        }
        if (0x20..=0x7E).contains(&b.val) {
            s.push(b.val as char);
        }
    }
    s.trim_end().to_string()
}

fn decode_descriptor(index: usize, d: &[EdidByte], rows: &mut [Vec<Annotation>]) {
    if d.len() < 18 {
        return;
    }
    let start = d[0].start;
    let end = d[17].end;

    if d[0].val != 0 || d[1].val != 0 {
        // Detailed Timing Descriptor (DTD)
        let title = if index == 0 {
            "Preferred timing descriptor"
        } else {
            "Detailed timing descriptor"
        };
        let pclk_mhz = u16::from_le_bytes([d[0].val, d[1].val]) as f64 / 100.0;
        let h_active = (d[2].val as u16) | (((d[4].val >> 4) as u16) << 8);
        let h_blank = (d[3].val as u16) | (((d[4].val & 0x0F) as u16) << 8);
        let v_active = (d[5].val as u16) | (((d[7].val >> 4) as u16) << 8);
        let v_blank = (d[6].val as u16) | (((d[7].val & 0x0F) as u16) << 8);
        let h_so = (d[8].val as u16) | ((((d[11].val >> 6) & 0x03) as u16) << 8);
        let h_spw = (d[9].val as u16) | ((((d[11].val >> 4) & 0x03) as u16) << 8);
        let v_so = ((d[10].val >> 4) as u16) | ((((d[11].val >> 2) & 0x03) as u16) << 4);
        let v_spw = ((d[10].val & 0x0F) as u16) | (((d[11].val & 0x03) as u16) << 4);
        let h_mm = (d[12].val as u16) | (((d[14].val >> 4) as u16) << 8);
        let v_mm = (d[13].val as u16) | (((d[14].val & 0x0F) as u16) << 8);
        let h_border = d[15].val;
        let v_border = d[16].val;
        let flags = d[17].val;

        rows[0].push(Annotation {
            start,
            end,
            row: 0,
            class: class::ADDRESS,
            text: format!("{title}: {h_active}x{v_active} ({pclk_mhz:.2} MHz)"),
        });
        rows[1].push(Annotation {
            start: d[0].start,
            end: d[1].end,
            row: 1,
            class: class::DATA,
            text: format!("Pixel clock: {pclk_mhz:.2} MHz"),
        });
        rows[1].push(Annotation {
            start: d[2].start,
            end: d[4].end,
            row: 1,
            class: class::DATA,
            text: format!("Horizontal active: {h_active}, blanking: {h_blank}"),
        });
        rows[1].push(Annotation {
            start: d[5].start,
            end: d[7].end,
            row: 1,
            class: class::DATA,
            text: format!("Vertical active: {v_active}, blanking: {v_blank}"),
        });
        rows[1].push(Annotation {
            start: d[8].start,
            end: d[11].end,
            row: 1,
            class: class::DATA,
            text: format!(
                "Horizontal sync offset: {h_so}, pulse width: {h_spw}, Vertical sync offset: {v_so}, pulse width: {v_spw}"
            ),
        });
        rows[1].push(Annotation {
            start: d[12].start,
            end: d[14].end,
            row: 1,
            class: class::DATA,
            text: format!("Physical size: {h_mm}x{v_mm}mm"),
        });
        rows[1].push(Annotation {
            start: d[15].start,
            end: d[15].end,
            row: 1,
            class: class::DATA,
            text: format!("Horizontal border: {h_border} pixels"),
        });
        rows[1].push(Annotation {
            start: d[16].start,
            end: d[16].end,
            row: 1,
            class: class::DATA,
            text: format!("Vertical border: {v_border} lines"),
        });

        let sync_desc = match (flags >> 3) & 0x03 {
            0b00 => "analog composite".to_string(),
            0b01 => "bipolar analog composite".to_string(),
            0b10 => "digital composite".to_string(),
            _ => {
                let vpol = if (flags & 0x04) != 0 { "positive" } else { "negative" };
                let hpol = if (flags & 0x02) != 0 { "positive" } else { "negative" };
                format!("digital separate (Vsync {vpol}, Hsync {hpol})")
            }
        };
        let interlaced = if (flags & 0x80) != 0 { ", interlaced" } else { "" };
        rows[1].push(Annotation {
            start: d[17].start,
            end: d[17].end,
            row: 1,
            class: class::CONTROL,
            text: format!("Flags: sync {sync_desc}{interlaced}"),
        });
        return;
    }

    // Display Descriptor (d[0] == 0 && d[1] == 0)
    let tag = d[3].val;
    match tag {
        0xFC => {
            let name = decode_edid_text(&d[5..18]);
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::ADDRESS,
                text: format!("Monitor name: {name}"),
            });
            rows[1].push(Annotation {
                start: d[5].start,
                end: d[17].end,
                row: 1,
                class: class::DATA,
                text: name,
            });
        }
        0xFF => {
            let serial = decode_edid_text(&d[5..18]);
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::ADDRESS,
                text: format!("Serial number: {serial}"),
            });
            rows[1].push(Annotation {
                start: d[5].start,
                end: d[17].end,
                row: 1,
                class: class::DATA,
                text: serial,
            });
        }
        0xFE => {
            let txt = decode_edid_text(&d[5..18]);
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::ADDRESS,
                text: format!("ASCII string: {txt}"),
            });
            rows[1].push(Annotation {
                start: d[5].start,
                end: d[17].end,
                row: 1,
                class: class::DATA,
                text: txt,
            });
        }
        0xFD => {
            let min_v = d[5].val;
            let max_v = d[6].val;
            let min_h = d[7].val;
            let max_h = d[8].val;
            let max_pclk = (d[9].val as u16) * 10;
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::ADDRESS,
                text: format!("Monitor range limits: {min_v}-{max_v}Hz V, {min_h}-{max_h}kHz H, max {max_pclk}MHz"),
            });
            rows[1].push(Annotation {
                start: d[5].start,
                end: d[5].end,
                row: 1,
                class: class::DATA,
                text: format!("Minimum vertical rate: {min_v}Hz"),
            });
            rows[1].push(Annotation {
                start: d[6].start,
                end: d[6].end,
                row: 1,
                class: class::DATA,
                text: format!("Maximum vertical rate: {max_v}Hz"),
            });
            rows[1].push(Annotation {
                start: d[7].start,
                end: d[7].end,
                row: 1,
                class: class::DATA,
                text: format!("Minimum horizontal rate: {min_h}kHz"),
            });
            rows[1].push(Annotation {
                start: d[8].start,
                end: d[8].end,
                row: 1,
                class: class::DATA,
                text: format!("Maximum horizontal rate: {max_h}kHz"),
            });
            rows[1].push(Annotation {
                start: d[9].start,
                end: d[9].end,
                row: 1,
                class: class::DATA,
                text: format!("Maximum pixel clock: {max_pclk}MHz"),
            });
        }
        0x10 => {
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::CONTROL,
                text: "Dummy descriptor".into(),
            });
        }
        _ => {
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::CONTROL,
                text: format!("Display descriptor (tag 0x{tag:02X})"),
            });
        }
    }
}

fn decode_edid_block(block: &[EdidByte], rows: &mut [Vec<Annotation>]) {
    let n = block.len();
    if n < 8 {
        return;
    }

    // 1. Header (bytes 0..8)
    let hdr_ok = (0..8).all(|i| block[i].val == EDID_HEADER[i]);
    rows[0].push(Annotation {
        start: block[0].start,
        end: block[7].end,
        row: 0,
        class: if hdr_ok { class::CONTROL } else { class::ERROR },
        text: if hdr_ok { "Header".into() } else { "Header (invalid)".into() },
    });
    rows[1].push(Annotation {
        start: block[0].start,
        end: block[7].end,
        row: 1,
        class: if hdr_ok { class::ACK } else { class::ERROR },
        text: if hdr_ok { "Header pattern OK".into() } else { "Invalid header pattern".into() },
    });

    if n < 18 {
        return;
    }
    // 2. Vendor / Product Identification (bytes 8..18)
    let b8 = block[8].val;
    let b9 = block[9].val;
    let c1 = (((b8 >> 2) & 0x1F) + b'A' - 1) as char;
    let c2 = ((((b8 & 0x03) << 3) | ((b9 >> 5) & 0x07)) + b'A' - 1) as char;
    let c3 = ((b9 & 0x1F) + b'A' - 1) as char;
    let pnp = format!("{c1}{c2}{c3}");
    let vendor_label = match pnp_vendor_name(&pnp) {
        Some(full) => format!("{pnp} ({full})"),
        None => pnp.clone(),
    };
    let prod_code = u16::from_le_bytes([block[10].val, block[11].val]);
    let ser_ascii = [block[15].val, block[14].val, block[13].val, block[12].val];
    let serial_str = if ser_ascii.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
        ser_ascii.iter().map(|&b| b as char).collect::<String>()
    } else {
        u32::from_le_bytes([block[12].val, block[13].val, block[14].val, block[15].val]).to_string()
    };
    let mfg_week = block[16].val;
    let mfg_year = 1990u16 + block[17].val as u16;
    let mfg_str = if mfg_week == 0xFF {
        format!("Model year {mfg_year}")
    } else if mfg_week == 0 {
        format!("Manufactured {mfg_year}")
    } else {
        format!("Manufactured week {mfg_week}, {mfg_year}")
    };

    rows[0].push(Annotation {
        start: block[8].start,
        end: block[17].end,
        row: 0,
        class: class::ADDRESS,
        text: format!("Vendor/product: {vendor_label} 0x{prod_code:04x}"),
    });
    rows[1].push(Annotation { start: block[8].start, end: block[9].end, row: 1, class: class::DATA, text: vendor_label });
    rows[1].push(Annotation {
        start: block[10].start,
        end: block[11].end,
        row: 1,
        class: class::DATA,
        text: format!("Product 0x{prod_code:04x}"),
    });
    rows[1].push(Annotation {
        start: block[12].start,
        end: block[15].end,
        row: 1,
        class: class::DATA,
        text: format!("Serial {serial_str}"),
    });
    rows[1].push(Annotation { start: block[16].start, end: block[17].end, row: 1, class: class::DATA, text: mfg_str });

    if n < 20 {
        return;
    }
    // 3. EDID Structure Version / Revision (bytes 18..20)
    let ver = block[18].val;
    let rev = block[19].val;
    rows[0].push(Annotation {
        start: block[18].start,
        end: block[19].end,
        row: 0,
        class: class::CONTROL,
        text: format!("EDID Version {ver}.{rev}"),
    });
    rows[1].push(Annotation {
        start: block[18].start,
        end: block[18].end,
        row: 1,
        class: class::DATA,
        text: format!("Version {ver}"),
    });
    rows[1].push(Annotation {
        start: block[19].start,
        end: block[19].end,
        row: 1,
        class: class::DATA,
        text: format!("Revision {rev}"),
    });

    if n < 25 {
        return;
    }
    // 4. Basic Display Parameters & Features (bytes 20..25)
    let vid = block[20].val;
    let is_digital = (vid & 0x80) != 0;
    let vid_desc = if is_digital {
        if ver == 1 && rev >= 4 {
            let depth = match (vid >> 4) & 0x07 {
                1 => "6-bit",
                2 => "8-bit",
                3 => "10-bit",
                4 => "12-bit",
                5 => "14-bit",
                6 => "16-bit",
                _ => "undef depth",
            };
            let iface = match vid & 0x0F {
                1 => "DVI",
                2 => "HDMI-a",
                3 => "HDMI-b",
                4 => "MDDI",
                5 => "DisplayPort",
                _ => "undef iface",
            };
            format!("Digital input: {depth}, {iface}")
        } else {
            format!("Digital input (DFP 1.x={})", vid & 1)
        }
    } else {
        let sig = (vid >> 5) & 0x03;
        let mut syncs = Vec::new();
        if (vid & 0x08) != 0 { syncs.push("separate syncs"); }
        if (vid & 0x04) != 0 { syncs.push("composite syncs"); }
        if (vid & 0x02) != 0 { syncs.push("sync on green"); }
        if (vid & 0x01) != 0 { syncs.push("serration"); }
        format!(
            "Analog input (signal {:02b}, syncs: {})",
            sig,
            if syncs.is_empty() { "none".into() } else { syncs.join(", ") }
        )
    };
    let h_cm = block[21].val;
    let v_cm = block[22].val;
    let size_desc = if h_cm > 0 && v_cm > 0 {
        format!("Physical size: {h_cm}x{v_cm}cm")
    } else {
        "Physical size: undefined / aspect ratio".into()
    };
    let gamma_desc = if block[23].val == 0xFF {
        "Gamma: defined in DI-EXT".into()
    } else {
        format!("Gamma: {:.2}", (block[23].val as f64 + 100.0) / 100.0)
    };
    let feat = block[24].val;
    let mut dpms = Vec::new();
    if (feat & 0x80) != 0 { dpms.push("standby"); }
    if (feat & 0x40) != 0 { dpms.push("suspend"); }
    if (feat & 0x20) != 0 { dpms.push("active off"); }
    let disp_type = match (feat >> 3) & 0x03 {
        0 => "Monochrome/grayscale",
        1 => "RGB color",
        2 => "Non-RGB color",
        _ => "Undefined",
    };

    rows[0].push(Annotation {
        start: block[20].start,
        end: block[24].end,
        row: 0,
        class: class::ADDRESS,
        text: "Basic display".into(),
    });
    rows[1].push(Annotation { start: block[20].start, end: block[20].end, row: 1, class: class::DATA, text: vid_desc });
    rows[1].push(Annotation { start: block[21].start, end: block[22].end, row: 1, class: class::DATA, text: size_desc });
    rows[1].push(Annotation { start: block[23].start, end: block[23].end, row: 1, class: class::DATA, text: gamma_desc });
    rows[1].push(Annotation {
        start: block[24].start,
        end: block[24].end,
        row: 1,
        class: class::DATA,
        text: format!(
            "DPMS: {}, Display: {disp_type}, GTF: {}",
            if dpms.is_empty() { "none".into() } else { dpms.join(", ") },
            if (feat & 1) != 0 { "supported" } else { "not supported" }
        ),
    });

    if n < 35 {
        return;
    }
    // 5. Color Characteristics / Chromaticity (bytes 25..35)
    let rg_lo = block[25].val;
    let bw_lo = block[26].val;
    let coord = |hi: u8, lo_bits: u8| -> f64 { (((hi as u16) << 2) | (lo_bits & 0x03) as u16) as f64 / 1024.0 };
    let rx = coord(block[27].val, rg_lo >> 6);
    let ry = coord(block[28].val, rg_lo >> 4);
    let gx = coord(block[29].val, rg_lo >> 2);
    let gy = coord(block[30].val, rg_lo);
    let bx = coord(block[31].val, bw_lo >> 6);
    let by = coord(block[32].val, bw_lo >> 4);
    let wx = coord(block[33].val, bw_lo >> 2);
    let wy = coord(block[34].val, bw_lo);

    rows[0].push(Annotation {
        start: block[25].start,
        end: block[34].end,
        row: 0,
        class: class::ADDRESS,
        text: "Color characteristics".into(),
    });
    rows[1].push(Annotation {
        start: block[25].start,
        end: block[34].end,
        row: 1,
        class: class::DATA,
        text: format!("Chromaticity R({rx:.3},{ry:.3}) G({gx:.3},{gy:.3}) B({bx:.3},{by:.3}) W({wx:.3},{wy:.3})"),
    });

    if n < 38 {
        return;
    }
    // 6. Established Timings (bytes 35..38)
    let est_bytes = [block[35].val, block[36].val, block[37].val];
    let mut est_modes = Vec::new();
    for &(byte_i, bit_i, label) in &ESTABLISHED_TIMINGS {
        if (est_bytes[byte_i] & (1 << bit_i)) != 0 {
            est_modes.push(label);
        }
    }
    rows[0].push(Annotation {
        start: block[35].start,
        end: block[37].end,
        row: 0,
        class: class::ADDRESS,
        text: format!("Established timings ({})", est_modes.len()),
    });
    if !est_modes.is_empty() {
        rows[1].push(Annotation {
            start: block[35].start,
            end: block[37].end,
            row: 1,
            class: class::DATA,
            text: format!("Supported established modes: {}", est_modes.join(", ")),
        });
    }

    if n < 54 {
        return;
    }
    // 7. Standard Timings (bytes 38..54)
    let mut std_modes = Vec::new();
    for slot in 0..8 {
        let a = block[38 + slot * 2].val;
        let b = block[39 + slot * 2].val;
        if (a == 0x01 && b == 0x01) || (a == 0x00 && b == 0x00) {
            continue;
        }
        let h = (a as u32 + 31) * 8;
        let v = match (b >> 6) & 0x03 {
            0 => if ver == 1 && rev < 3 { h } else { (h * 10) / 16 },
            1 => (h * 3) / 4,
            2 => (h * 4) / 5,
            _ => (h * 9) / 16,
        };
        let hz = (b & 0x3F) as u32 + 60;
        std_modes.push(format!("{h}x{v}@{hz}Hz"));
    }
    rows[0].push(Annotation {
        start: block[38].start,
        end: block[53].end,
        row: 0,
        class: class::ADDRESS,
        text: format!("Standard timings ({})", std_modes.len()),
    });
    if !std_modes.is_empty() {
        rows[1].push(Annotation {
            start: block[38].start,
            end: block[53].end,
            row: 1,
            class: class::DATA,
            text: format!("Supported standard modes: {}", std_modes.join(", ")),
        });
    }

    // 8. Four 18-byte Descriptor Blocks (bytes 54..126)
    for desc_idx in 0..4 {
        let off = 54 + desc_idx * 18;
        if n >= off + 18 {
            decode_descriptor(desc_idx, &block[off..off + 18], rows);
        }
    }

    if n < 127 {
        return;
    }
    // 9. Extension Flag (byte 126)
    rows[0].push(Annotation {
        start: block[126].start,
        end: block[126].end,
        row: 0,
        class: class::CONTROL,
        text: format!("Extensions present: {}", block[126].val),
    });

    if n < 128 {
        return;
    }
    // 10. Checksum (byte 127): sum of all 128 bytes mod 256 == 0
    let sum: u8 = block[..128].iter().fold(0u8, |acc, b| acc.wrapping_add(b.val));
    let ok = sum == 0;
    let csum = block[127].val;
    rows[0].push(Annotation {
        start: block[127].start,
        end: block[127].end,
        row: 0,
        class: if ok { class::ACK } else { class::ERROR },
        text: if ok {
            format!("Checksum: {csum} (OK)")
        } else {
            format!("Checksum: {csum} (BAD, sum=0x{sum:02X})")
        },
    });
}

pub fn decode_stacked(
    _c: &EdidConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut addressed = false;
    let mut is_write = false;
    let mut read_buf: Vec<EdidByte> = Vec::with_capacity(128);

    let flush_read = |read_buf: &mut Vec<EdidByte>, rows: &mut [Vec<Annotation>]| {
        if read_buf.len() >= 8 {
            decode_edid_block(read_buf, rows);
        }
        read_buf.clear();
    };

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "START" | "START REPEAT" => {
                if !read_buf.is_empty() {
                    flush_read(&mut read_buf, rows);
                }
                addressed = false;
            }
            "STOP" => {
                if !read_buf.is_empty() {
                    flush_read(&mut read_buf, rows);
                }
                addressed = false;
            }
            "ADDRESS WRITE" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == EDID_ADDR;
                is_write = true;
                if addressed {
                    rows[0].push(Annotation {
                        start: frame.start,
                        end: frame.end,
                        row: 0,
                        class: class::CONTROL,
                        text: "EDID".into(),
                    });
                }
            }
            "ADDRESS READ" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == EDID_ADDR;
                is_write = false;
                if addressed {
                    rows[0].push(Annotation {
                        start: frame.start,
                        end: frame.end,
                        row: 0,
                        class: class::CONTROL,
                        text: "EDID".into(),
                    });
                }
            }
            "DATA WRITE" if addressed && is_write => {
                let offset = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                rows[1].push(Annotation {
                    start: frame.start,
                    end: frame.end,
                    row: 1,
                    class: class::CONTROL,
                    text: format!("Offset: {offset}"),
                });
            }
            "DATA READ" if addressed && !is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                read_buf.push(EdidByte { start: frame.start, end: frame.end, val });
                if read_buf.len() == 128 {
                    flush_read(&mut read_buf, rows);
                }
            }
            _ => {}
        }
    }

    if !read_buf.is_empty() {
        flush_read(&mut read_buf, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_valid_128_byte_edid_block() {
        // Construct a valid minimal 128-byte VESA E-EDID 1.3 block for SAM (Samsung), 1920x1080@60Hz
        let mut edid = [0u8; 128];
        edid[0..8].copy_from_slice(&EDID_HEADER);
        // SAM: S=19 (10011), A=1 (00001), M=13 (01101) -> 0x4C2D
        edid[8] = 0x4C;
        edid[9] = 0x2D;
        // Product 0x0508 (LE)
        edid[10] = 0x08;
        edid[11] = 0x05;
        // Week 48, Year 2008 (18)
        edid[16] = 48;
        edid[17] = 18;
        // Version 1.3
        edid[18] = 1;
        edid[19] = 3;
        // Analog input, separate sync, 88x50cm, gamma 2.20 (120), RGB color + active off
        edid[20] = 0x28;
        edid[21] = 88;
        edid[22] = 50;
        edid[23] = 120;
        edid[24] = 0x28;
        // Established timings: 640x480@60Hz
        edid[35] = 0x20;
        // Standard timings unused (0x01, 0x01)
        for i in (38..54).step_by(2) {
            edid[i] = 0x01;
            edid[i + 1] = 0x01;
        }
        // Descriptor 0: 1920x1080 @ 148.50 MHz (14850 = 0x3A02)
        edid[54] = 0x02;
        edid[55] = 0x3A;
        edid[56] = 0x80; // h_active low = 0x80
        edid[57] = 0x18; // h_blank low = 0x18
        edid[58] = 0x71; // h_active hi = 7 (1920), h_blank hi = 1 (280)
        edid[59] = 0x38; // v_active low = 0x38
        edid[60] = 0x2D; // v_blank low = 45
        edid[61] = 0x40; // v_active hi = 4 (1080)
        edid[71] = 0x1E; // digital separate +V +H
        // Descriptor 1: Monitor Name "SAMSUNG\n"
        edid[72..77].copy_from_slice(&[0x00, 0x00, 0x00, 0xFC, 0x00]);
        edid[77..85].copy_from_slice(b"SAMSUNG\n");
        // Checksum
        let sum: u8 = edid[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[127] = sum.wrapping_neg();

        let mut frames = vec![
            ProtocolFrame { start: 0, end: 0, data: json!(["START", null]) },
            ProtocolFrame { start: 10, end: 20, data: json!(["ADDRESS WRITE", 0x50]) },
            ProtocolFrame { start: 21, end: 30, data: json!(["DATA WRITE", 0x00]) },
            ProtocolFrame { start: 35, end: 35, data: json!(["START REPEAT", null]) },
            ProtocolFrame { start: 40, end: 50, data: json!(["ADDRESS READ", 0x50]) },
        ];
        for (i, &b) in edid.iter().enumerate() {
            let s = 60 + (i as u64) * 10;
            frames.push(ProtocolFrame { start: s, end: s + 8, data: json!(["DATA READ", b]) });
        }
        frames.push(ProtocolFrame { start: 2000, end: 2000, data: json!(["STOP", null]) });

        let mut rows = vec![Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&EdidConfig::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert!(rows[0].iter().any(|a| a.text.contains("SAM (Samsung Electric Company)")));
        assert!(rows[0].iter().any(|a| a.text.contains("1920x1080")));
        assert!(rows[0].iter().any(|a| a.text.contains("Monitor name: SAMSUNG")));
        assert!(rows[0].iter().any(|a| a.text.contains("(OK)")));
    }
}
