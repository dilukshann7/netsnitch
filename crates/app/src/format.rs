//! Turning numbers into text, and text back into numbers.

use netsnitch_protocol::Traffic;

const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// Value and unit, e.g. `("12.4", "MB")`. Three significant digits, 1024-based
/// like Windows Explorer.
pub fn split_bytes(bytes: f64) -> (String, &'static str) {
    let mut value = bytes.max(0.0);
    let mut unit = 0;
    // 999.5 would print as a four-digit "1000".
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if unit == 0 || value >= 99.95 {
        format!("{value:.0}")
    } else if value >= 9.995 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    (text, UNITS[unit])
}

pub fn bytes(bytes: u64) -> String {
    let (value, unit) = split_bytes(bytes as f64);
    format!("{value} {unit}")
}

/// Bytes per second.
pub fn rate(per_second: f64) -> String {
    let (value, unit) = split_bytes(per_second);
    format!("{value} {unit}/s")
}

pub fn link_speed(bits_per_second: u64) -> String {
    let mbps = bits_per_second as f64 / 1e6;
    if mbps >= 1000.0 {
        let gbps = mbps / 1000.0;
        if gbps.fract() < 0.05 {
            format!("{gbps:.0} Gbps")
        } else {
            format!("{gbps:.1} Gbps")
        }
    } else if mbps >= 10.0 || mbps.fract() < 0.05 {
        format!("{mbps:.0} Mbps")
    } else {
        format!("{mbps:.1} Mbps")
    }
}

/// `part` of `whole` in percent. Small but real shares never print as zero.
pub fn percent(part: u64, whole: u64) -> String {
    if whole == 0 || part == 0 {
        return "0%".into();
    }
    let share = part as f64 / whole as f64 * 100.0;
    if share < 1.0 {
        "<1%".into()
    } else {
        format!("{share:.0}%")
    }
}

/// Starts a message from elsewhere with a capital letter.
pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// A round axis maximum at or above `max`, so gridlines read as whole numbers.
pub fn nice_ceiling(max: f64) -> f64 {
    if max <= 0.0 {
        return 1024.0 * 1024.0;
    }
    let mut unit = 1.0;
    while max / unit >= 1000.0 {
        unit *= 1024.0;
    }
    let value = max / unit;
    let magnitude = 10f64.powf(value.log10().floor());
    let step = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0]
        .into_iter()
        .find(|s| s * magnitude >= value - 1e-9)
        .unwrap_or(10.0);
    step * magnitude * unit
}

/// Axis labels want no trailing zeros: `1.5 GB`, `300 MB`, `0`.
pub fn axis(bytes: f64) -> String {
    if bytes <= 0.0 {
        return "0".into();
    }
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = format!("{value:.2}");
    format!(
        "{} {}",
        text.trim_end_matches('0').trim_end_matches('.'),
        UNITS[unit]
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedUnit {
    Kb,
    Mb,
}

impl SpeedUnit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Kb => "KB/s",
            Self::Mb => "MB/s",
        }
    }

    fn bytes(self) -> f64 {
        match self {
            Self::Kb => 1024.0,
            Self::Mb => 1024.0 * 1024.0,
        }
    }
}

/// Parses what someone typed into a limit field into bytes per second.
pub fn parse_speed(text: &str, unit: SpeedUnit, min: u64) -> Result<u64, String> {
    let value: f64 = text
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| "Enter a number".to_owned())?;
    let bytes = value * unit.bytes();
    if !bytes.is_finite() || bytes > 1e13 {
        return Err("That is too high to have an effect".into());
    }
    if bytes < min as f64 {
        return Err(format!("The lowest limit is {} KB/s", min / 1024));
    }
    Ok(bytes.round() as u64)
}

/// A speed limit as short as it can be said exactly: `512 KB/s`.
pub fn limit(bytes: u64) -> String {
    let (text, unit) = speed_input(bytes);
    format!("{text} {}", unit.label())
}

/// Parses an amount of data typed in MB or GB.
pub fn parse_amount(text: &str, unit: SizeUnit) -> Result<u64, &'static str> {
    let value: f64 = text
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| "Enter a number")?;
    let bytes = value * unit.bytes();
    if !bytes.is_finite() || !(0.0..1e18).contains(&bytes) {
        return Err("Enter a smaller, positive number");
    }
    Ok(bytes.round() as u64)
}

/// The inverse of [`parse_amount`].
pub fn amount_input(bytes: u64) -> (String, SizeUnit) {
    let gb = bytes == 0 || bytes >= 1 << 30;
    let unit = if gb { SizeUnit::Gb } else { SizeUnit::Mb };
    let text = format!("{:.2}", bytes as f64 / unit.bytes());
    let text = text.trim_end_matches('0').trim_end_matches('.');
    (text.to_owned(), unit)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeUnit {
    Mb,
    Gb,
}

impl SizeUnit {
    pub const ALL: [(Self, &'static str); 2] = [(Self::Mb, "MB"), (Self::Gb, "GB")];

    fn bytes(self) -> f64 {
        match self {
            Self::Mb => 1024.0 * 1024.0,
            Self::Gb => 1024.0 * 1024.0 * 1024.0,
        }
    }
}

/// The inverse of [`parse_speed`], in whichever unit reads better.
pub fn speed_input(bytes: u64) -> (String, SpeedUnit) {
    let unit = if bytes >= 1024 * 1024 {
        SpeedUnit::Mb
    } else {
        SpeedUnit::Kb
    };
    let text = format!("{:.2}", bytes as f64 / unit.bytes());
    (
        text.trim_end_matches('0').trim_end_matches('.').to_owned(),
        unit,
    )
}

#[derive(Clone)]
pub struct CsvRow {
    pub cells: Vec<String>,
}

pub fn csv(rows: &[CsvRow]) -> String {
    // The byte order mark makes Excel read the file as UTF-8.
    let mut out = String::from("\u{feff}");
    for row in rows {
        for (i, cell) in row.cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            // An app can name itself anything; never let a name run as a formula.
            let guard = if cell.starts_with(['=', '+', '-', '@']) {
                "'"
            } else {
                ""
            };
            if !guard.is_empty() || cell.contains([',', '"', '\n', '\r']) {
                out.push_str(&format!("\"{guard}{}\"", cell.replace('"', "\"\"")));
            } else {
                out.push_str(cell);
            }
        }
        out.push_str("\r\n");
    }
    out
}

pub fn scaled(traffic: Traffic, interval_ms: u32) -> (f64, f64) {
    let factor = 1000.0 / f64::from(interval_ms.max(1));
    (traffic.down as f64 * factor, traffic.up as f64 * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_keep_three_digits() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1000), "0.98 KB");
        assert_eq!(bytes(1024), "1.00 KB");
        assert_eq!(bytes(12_997_100), "12.4 MB");
        assert_eq!(bytes(1023 * 1024), "1.00 MB");
        assert_eq!(bytes(5 * 1024 * 1024 * 1024), "5.00 GB");
        assert_eq!(bytes(u64::MAX), "16777216 TB");
    }

    #[test]
    fn small_shares_are_not_zero() {
        assert_eq!(percent(1, 1_000_000), "<1%");
        assert_eq!(percent(0, 10), "0%");
        assert_eq!(percent(1, 0), "0%");
        assert_eq!(percent(1, 3), "33%");
    }

    #[test]
    fn ceilings_are_round_and_never_below() {
        let mb = 1024.0 * 1024.0;
        assert_eq!(nice_ceiling(245.0 * mb), 250.0 * mb);
        assert_eq!(nice_ceiling(251.0 * mb), 300.0 * mb);
        assert_eq!(nice_ceiling(300.0 * mb), 300.0 * mb);
        assert_eq!(axis(nice_ceiling(1.2 * 1024.0 * mb)), "1.5 GB");
        for exponent in 0..45 {
            let value = 1.37f64 * 2f64.powi(exponent);
            assert!(nice_ceiling(value) >= value);
        }
    }

    #[test]
    fn speeds_round_trip() {
        for speed in [2048, 300 * 1024, 1024 * 1024, 2_621_440] {
            let (text, unit) = speed_input(speed);
            assert_eq!(parse_speed(&text, unit, 2048), Ok(speed));
        }
        assert_eq!(parse_speed("1,5", SpeedUnit::Mb, 2048), Ok(1_572_864));
        assert!(parse_speed("1", SpeedUnit::Kb, 2048).is_err());
        assert!(parse_speed("nan", SpeedUnit::Kb, 2048).is_err());
        assert!(parse_speed("-3", SpeedUnit::Mb, 2048).is_err());
        assert!(parse_speed("", SpeedUnit::Mb, 2048).is_err());
    }

    #[test]
    fn amounts_round_trip() {
        for bytes in [100 << 20, 1 << 30, 50 << 30, 3 << 29] {
            let (text, unit) = amount_input(bytes);
            assert_eq!(parse_amount(&text, unit), Ok(bytes));
        }
        assert_eq!(amount_input(0), ("0".into(), SizeUnit::Gb));
        assert_eq!(parse_amount("1,5", SizeUnit::Gb), Ok(3 << 29));
        assert!(parse_amount("-1", SizeUnit::Gb).is_err());
        assert!(parse_amount("many", SizeUnit::Gb).is_err());
        assert_eq!(limit(512 * 1024), "512 KB/s");
    }

    #[test]
    fn csv_quotes_and_defuses() {
        let rows = [CsvRow {
            cells: vec!["a,\"b\"".into(), "=1+1".into(), "ok".into()],
        }];
        assert_eq!(csv(&rows), "\u{feff}\"a,\"\"b\"\"\",\"'=1+1\",ok\r\n");
    }
}
