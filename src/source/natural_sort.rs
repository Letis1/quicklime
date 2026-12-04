use std::cmp::Ordering;

/// Compares two strings in human-friendly natural order (ASCII case-insensitive, ASCII & full-width numeric runs by value).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = 0;
    let mut ib = 0;

    while let (Some(ca), Some(cb)) = (a[ia..].chars().next(), b[ib..].chars().next()) {
        if decimal_digit(ca).is_some() && decimal_digit(cb).is_some() {
            let run_a = scan_digit_run(&a[ia..]);
            let run_b = scan_digit_run(&b[ib..]);

            let ord = run_a
                .nonzero_len
                .cmp(&run_b.nonzero_len)
                .then_with(|| {
                    compare_digit_values(
                        &a[ia + run_a.nonzero_start..],
                        &b[ib + run_b.nonzero_start..],
                        run_a.nonzero_len,
                    )
                })
                // More leading zeros sort earlier when numeric values match (e.g., "01" before "1").
                .then_with(|| run_b.total_len.cmp(&run_a.total_len));
            if ord != Ordering::Equal {
                return ord;
            }

            ia += run_a.byte_len;
            ib += run_b.byte_len;
        } else {
            let ord = normalize_char(ca).cmp(&normalize_char(cb));
            if ord != Ordering::Equal {
                return ord;
            }
            ia += ca.len_utf8();
            ib += cb.len_utf8();
        }
    }

    (a.len() - ia).cmp(&(b.len() - ib)).then_with(|| a.cmp(b))
}

/// Compares archive/filesystem paths segment-by-segment in natural order so directories stay grouped.
pub fn natural_path_cmp(a: &str, b: &str) -> Ordering {
    let (dirs_a, file_a) = split_path_segments(a);
    let (dirs_b, file_b) = split_path_segments(b);

    let common = dirs_a.len().min(dirs_b.len());
    for i in 0..common {
        let ord = natural_cmp(dirs_a[i], dirs_b[i]);
        if ord != Ordering::Equal {
            return ord;
        }
    }

    dirs_a
        .len()
        .cmp(&dirs_b.len())
        .then_with(|| natural_cmp(file_a, file_b))
        .then_with(|| a.cmp(b))
}

fn split_path_segments(path: &str) -> (Vec<&str>, &str) {
    let mut parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let file = parts.pop().unwrap_or("");
    (parts, file)
}

#[derive(Clone, Copy)]
struct DigitRun {
    byte_len: usize,
    total_len: usize,
    nonzero_start: usize,
    nonzero_len: usize,
}

fn decimal_digit(c: char) -> Option<u8> {
    match c {
        '0'..='9' => Some(c as u8 - b'0'),
        '\u{FF10}'..='\u{FF19}' => Some((c as u32 - 0xFF10) as u8),
        _ => None,
    }
}

fn normalize_char(c: char) -> char {
    if let Some(digit) = decimal_digit(c) {
        (b'0' + digit) as char
    } else {
        c.to_ascii_lowercase()
    }
}

fn scan_digit_run(s: &str) -> DigitRun {
    let mut byte_len = 0;
    let mut total_len = 0;
    let mut nonzero_start = None;
    let mut nonzero_len = 0;

    for (offset, ch) in s.char_indices() {
        let Some(digit) = decimal_digit(ch) else {
            break;
        };
        if nonzero_start.is_none() && digit != 0 {
            nonzero_start = Some(offset);
        }
        if nonzero_start.is_some() {
            nonzero_len += 1;
        }
        total_len += 1;
        byte_len = offset + ch.len_utf8();
    }

    DigitRun {
        byte_len,
        total_len,
        nonzero_start: nonzero_start.unwrap_or(byte_len),
        nonzero_len,
    }
}

fn compare_digit_values(a: &str, b: &str, count: usize) -> Ordering {
    let mut ca = a.chars();
    let mut cb = b.chars();
    for _ in 0..count {
        let da = ca.next().and_then(decimal_digit);
        let db = cb.next().and_then(decimal_digit);
        let ord = da.cmp(&db);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::{natural_cmp, natural_path_cmp};

    #[test]
    fn sorts_numeric_runs_by_value() {
        let mut names = ["img100.png", "img2.png", "img10.png", "img1.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["img1.png", "img2.png", "img10.png", "img100.png"]);
    }

    #[test]
    fn sorts_case_insensitively_with_leading_zero_tiebreak() {
        let mut names = ["a2.png", "A1.png", "a01.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["a01.png", "A1.png", "a2.png"]);
    }

    #[test]
    fn sorts_fullwidth_and_mixed_width_digits_without_transitivity_cycles() {
        let mut jp = ["第１０巻", "第２巻", "第１巻", "第０１巻"];
        jp.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(jp, ["第０１巻", "第１巻", "第２巻", "第１０巻"]);

        let mut mixed = ["Vol １０", "Vol 2", "Vol １"];
        mixed.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(mixed, ["Vol １", "Vol 2", "Vol １０"]);

        let mut items = [
            "2.png",
            "a.png",
            "１.png",
            "1.png",
            "10.png",
            "０１.png",
            "b.png",
        ];
        items.sort_by(|a, b| natural_cmp(a, b));
        for &x in &items {
            for &y in &items {
                for &z in &items {
                    let xy = natural_cmp(x, y);
                    let yz = natural_cmp(y, z);
                    let xz = natural_cmp(x, z);
                    if xy == std::cmp::Ordering::Less && yz == std::cmp::Ordering::Less {
                        assert_eq!(xz, std::cmp::Ordering::Less, "cycle: {x} < {y} < {z}");
                    }
                }
            }
        }
    }

    #[test]
    fn groups_archive_subfolders_and_sorts_segments_naturally() {
        let mut paths = [
            "ch10/01.jpg",
            "ch1-extra/01.jpg",
            "ch2\\01.jpg",
            "ch1/10.jpg",
            "ch1/2.jpg",
            "cover.jpg",
            "a/sub/1.jpg",
            "a/2.jpg",
            "a/1.jpg",
        ];
        paths.sort_by(|a, b| natural_path_cmp(a, b));
        assert_eq!(
            paths,
            [
                "cover.jpg",
                "a/1.jpg",
                "a/2.jpg",
                "a/sub/1.jpg",
                "ch1/2.jpg",
                "ch1/10.jpg",
                "ch1-extra/01.jpg",
                "ch2\\01.jpg",
                "ch10/01.jpg",
            ]
        );
    }
}
