//! Numbers written without digits, as a few languages do in dates.

/// A number in Hebrew letters: 787 is "תשפ״ז".
pub(crate) fn hebrew(number: i64) -> String {
    const VALUES: [(i64, char); 22] = [
        (400, 'ת'),
        (300, 'ש'),
        (200, 'ר'),
        (100, 'ק'),
        (90, 'צ'),
        (80, 'פ'),
        (70, 'ע'),
        (60, 'ס'),
        (50, 'נ'),
        (40, 'מ'),
        (30, 'ל'),
        (20, 'כ'),
        (10, 'י'),
        (9, 'ט'),
        (8, 'ח'),
        (7, 'ז'),
        (6, 'ו'),
        (5, 'ה'),
        (4, 'ד'),
        (3, 'ג'),
        (2, 'ב'),
        (1, 'א'),
    ];
    if number <= 0 {
        return number.to_string();
    }
    let mut rest = number % 1000;
    let mut letters: Vec<char> = Vec::new();
    while rest > 0 {
        // 15 and 16 are 9 and 6, 9 and 7: with 10 they would be the name of God.
        if matches!(rest, 15 | 16) {
            letters.push('ט');
            rest -= 9;
            continue;
        }
        let Some((value, letter)) = VALUES.iter().find(|(value, _)| *value <= rest) else {
            break;
        };
        letters.push(*letter);
        rest -= value;
    }
    let mut text = if number >= 1000 {
        format!("{} ", hebrew(number / 1000))
    } else {
        String::new()
    };
    match letters.len() {
        0 => {}
        1 => {
            text.extend(letters);
            text.push('\u{5f3}');
        }
        count => {
            text.extend(letters.iter().take(count - 1));
            text.push('\u{5f4}');
            text.extend(letters.last());
        }
    }
    text
}

/// A day of the Chinese month: 3 is "初三", 21 is "廿一".
pub(crate) fn chinese_day(day: i64) -> String {
    const NUMBERS: [&str; 11] = [
        "", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十",
    ];
    let number = |at: i64| {
        usize::try_from(at)
            .ok()
            .and_then(|at| NUMBERS.get(at))
            .copied()
            .unwrap_or_default()
    };
    match day {
        1..=10 => format!("初{}", number(day)),
        11..=19 => format!("十{}", number(day - 10)),
        20 => "二十".to_string(),
        21..=29 => format!("廿{}", number(day - 20)),
        30 => "三十".to_string(),
        _ => day.to_string(),
    }
}

/// A small number in Roman letters: 9 is "ix".
pub(crate) fn roman(number: i64) -> String {
    let mut rest = number;
    let mut text = String::new();
    for (value, letters) in [(10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
        while rest >= value {
            text.push_str(letters);
            rest -= value;
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hebrew_chinese_day_and_roman_numerals_format_expected_values() {
        assert_eq!(hebrew(0), "0");
        assert_eq!(hebrew(1), "א׳");
        assert_eq!(hebrew(15), "ט״ו");
        assert_eq!(hebrew(16), "ט״ז");
        assert_eq!(hebrew(786), "תשפ״ו");
        assert_eq!(hebrew(5786), "ה׳ תשפ״ו");

        assert_eq!(chinese_day(1), "初一");
        assert_eq!(chinese_day(10), "初十");
        assert_eq!(chinese_day(11), "十一");
        assert_eq!(chinese_day(20), "二十");
        assert_eq!(chinese_day(21), "廿一");
        assert_eq!(chinese_day(30), "三十");
        assert_eq!(chinese_day(31), "31");

        assert_eq!(roman(1), "i");
        assert_eq!(roman(4), "iv");
        assert_eq!(roman(9), "ix");
        assert_eq!(roman(12), "xii");
    }
}
