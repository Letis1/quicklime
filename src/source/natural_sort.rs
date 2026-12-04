use std::cmp::Ordering;

/// Compares two strings in human-friendly natural order (case-insensitive text, numeric runs by value).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = 0;
    let mut ib = 0;
    let ba = a.as_bytes();
    let bb = b.as_bytes();

    while ia < ba.len() && ib < bb.len() {
        let ca = ba[ia];
        let cb = bb[ib];

        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let end_a = scan_digits(ba, ia);
            let end_b = scan_digits(bb, ib);
            let num_a = &ba[ia..end_a];
            let num_b = &bb[ib..end_b];

            let trim_a = strip_leading_zeros(num_a);
            let trim_b = strip_leading_zeros(num_b);

            let ord = trim_a
                .len()
                .cmp(&trim_b.len())
                .then_with(|| trim_a.cmp(trim_b))
                // More leading zeros sort earlier when numeric values match (e.g., "01" before "1").
                .then_with(|| num_b.len().cmp(&num_a.len()));
            if ord != Ordering::Equal {
                return ord;
            }

            ia = end_a;
            ib = end_b;
        } else {
            let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            ia += 1;
            ib += 1;
        }
    }

    ba.len().cmp(&bb.len()).then_with(|| a.cmp(b))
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

fn scan_digits(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i
}

fn strip_leading_zeros(digits: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < digits.len() && digits[i] == b'0' {
        i += 1;
    }
    &digits[i..]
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
