/// `2026-12-07T09:17:00.250Z` from Unix microseconds.
pub fn iso(micros: i64) -> String {
    let (date, (h, m, s, ms)) = parts(micros);
    format!("{date}T{h:02}:{m:02}:{s:02}.{ms:03}Z")
}

/// `20261207T091700.250Z`: the basic ISO 8601 form, which every file system accepts.
pub fn iso_basic(micros: i64) -> String {
    let (date, (h, m, s, ms)) = parts(micros);
    format!("{}T{h:02}{m:02}{s:02}.{ms:03}Z", date.replace('-', ""))
}

fn parts(micros: i64) -> (String, (i64, i64, i64, i64)) {
    let days = micros.div_euclid(86_400_000_000);
    let of_day = micros.rem_euclid(86_400_000_000);
    let ms = of_day / 1000 % 1000;
    let secs = of_day / 1_000_000;
    let (y, mo, d) = civil(days);
    (
        format!("{y:04}-{mo:02}-{d:02}"),
        (secs / 3600, secs / 60 % 60, secs % 60, ms),
    )
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_times() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_796_688_001_000_250), "2026-12-08T00:00:01.000Z");
        assert_eq!(iso(951_782_400_123_456), "2000-02-29T00:00:00.123Z");
        assert_eq!(iso(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(iso_basic(1_796_688_002_250_250), "20261208T000002.250Z");
    }

    #[test]
    fn extreme_times_do_not_panic() {
        iso(i64::MIN);
        iso(i64::MAX);
    }
}
