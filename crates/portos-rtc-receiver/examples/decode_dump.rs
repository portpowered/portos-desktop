//! Debugging: replays a session's H.264 dump (`debug_dump_dir`) through the
//! receiver's decoder, one access unit at a time, and counts the pictures.
//!
//! `cargo run -p portos-rtc-receiver --example decode_dump -- <file.h264>`

use portos_rtc_receiver::Decoder;

/// Splits Annex B data into access units: one starts at a parameter set
/// unless parameter sets precede it, or at a slice whose first macroblock is 0.
fn access_units(data: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i).collect();
    let mut units = Vec::new();
    let mut unit_start: Option<usize> = None;
    let mut previous_was_parameter_set = false;
    for &s in &starts {
        let Some(&header) = data.get(s + 3) else { continue };
        let kind = header & 31;
        let first_mb_zero = data.get(s + 4).is_some_and(|b| b & 0x80 != 0);
        let begins = match kind {
            7 | 8 => !previous_was_parameter_set,
            1 | 5 => first_mb_zero && !previous_was_parameter_set,
            _ => false,
        };
        if begins {
            if let Some(u) = unit_start {
                units.push(&data[u..s]);
            }
            unit_start = Some(s);
        }
        previous_was_parameter_set = matches!(kind, 7 | 8);
    }
    if let Some(u) = unit_start {
        units.push(&data[u..]);
    }
    units
}

fn main() -> Result<(), String> {
    let path = std::env::args().nth(1).ok_or("usage: decode_dump <file.h264>")?;
    let data = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    let mut decoder = Decoder::new()?;
    let (mut pictures, mut pending, mut errors) = (0, 0, 0);
    let mut size = (0, 0);
    for unit in access_units(&data) {
        match decoder.decode(unit) {
            Ok(Some(p)) => {
                pictures += 1;
                size = (p.width, p.height);
            }
            Ok(None) => pending += 1,
            Err(e) => {
                errors += 1;
                eprintln!("{e}");
                decoder = Decoder::new()?;
            }
        }
    }
    println!("pictures={pictures} pending={pending} errors={errors} size={}x{}", size.0, size.1);
    Ok(())
}
