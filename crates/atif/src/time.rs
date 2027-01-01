//! Times in the one form that harbormaster writes,
//! `YYYY-MM-DDTHH:MM:SS.mmmZ`, so that two of them compare as text.

const DAY_MILLIS: u64 = 86_400_000;
/// The first millisecond of the year 10000.
const END_MILLIS: u64 = 253_402_300_800_000;

/// Unix milliseconds as text. `None` after the year 9999.
pub fn time_from_millis(millis: u64) -> Option<String> {
    (millis < END_MILLIS).then(|| {
        let (year, month, day) = date(millis / DAY_MILLIS);
        let rest = millis % DAY_MILLIS;
        let (hour, minute) = (rest / 3_600_000, rest / 60_000 % 60);
        let (second, milli) = (rest / 1000 % 60, rest % 1000);
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
    })
}

/// The year, month and day of a count of days since 1970, by the
/// [civil-from-days method](https://howardhinnant.github.io/date_algorithms.html),
/// which counts years from March in eras of 400 years.
fn date(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let from_march = (5 * day + 2) / 153;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = era * 400 + year + u64::from(month <= 2);
    (year, month, day - (153 * from_march + 2) / 5 + 1)
}

/// `text` with three fraction digits, further digits cut off. `None` unless it
/// is `YYYY-MM-DDTHH:MM:SS`, at most nine fraction digits and `Z`.
pub fn canonical_time(text: &str) -> Option<String> {
    let text = text.strip_suffix('Z')?;
    let (whole, fraction) = match text.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (text, ""),
    };
    let shape = b"0000-00-00T00:00:00";
    let fits = |(byte, &form): (u8, &u8)| match form {
        b'0' => byte.is_ascii_digit(),
        _ => byte == form,
    };
    let shaped = whole.len() == shape.len() && whole.bytes().zip(shape).all(fits);
    if !shaped || fraction.len() > 9 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |from: usize, to: usize| whole[from..to].parse::<u32>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last_day = match month {
        1..=12 if month == 2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    let in_range = (1..=last_day).contains(&day)
        && number(11, 13)? < 24
        && number(14, 16)? < 60
        && number(17, 19)? < 60;
    in_range.then(|| format!("{whole}.{:0<3}Z", &fraction[..fraction.len().min(3)]))
}
