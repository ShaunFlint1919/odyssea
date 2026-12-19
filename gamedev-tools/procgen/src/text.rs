//! Text utilities shared by several generators (edit distance, casing, inflection).

/// Levenshtein distance using a caller-provided scratch row (no allocation
/// when `row` already has capacity).
pub fn levenshtein_with(a: &[u8], b: &[u8], row: &mut Vec<usize>) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    row.clear();
    row.extend(0..=b.len());
    for (i, &ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            let sub = prev + usize::from(ca != cb);
            row[j + 1] = sub.min(cur + 1).min(row[j] + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Levenshtein distance normalised to `[0, 1]` by the longer length.
pub fn norm_distance(a: &[u8], b: &[u8], row: &mut Vec<usize>) -> f64 {
    let m = a.len().max(b.len());
    if m == 0 {
        return 0.0;
    }
    levenshtein_with(a, b, row) as f64 / m as f64
}

/// Exactly `norm_distance(a, b, row) < min`, but much cheaper: skips pairs
/// whose length difference alone rules it out and stops the DP as soon as
/// a whole row is at or above the threshold (row minima never decrease).
pub fn norm_distance_below(a: &[u8], b: &[u8], min: f64, row: &mut Vec<usize>) -> bool {
    let m = a.len().max(b.len());
    if m == 0 {
        return 0.0 < min;
    }
    // Smallest distance d that is *not* below `min`, using the same float
    // expression as `norm_distance`; then `lev < t` is the answer.
    let mf = m as f64;
    let mut t = 0usize;
    while t <= m && (t as f64 / mf) < min {
        t += 1;
    }
    if t == 0 {
        return false;
    }
    if t > m {
        return true; // lev <= m always
    }
    if a.len().abs_diff(b.len()) >= t {
        return false;
    }
    if a.is_empty() || b.is_empty() {
        return m < t;
    }
    row.clear();
    row.extend(0..=b.len());
    for (i, &ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        let mut row_min = row[0];
        for (j, &cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            let sub = prev + usize::from(ca != cb);
            let v = sub.min(cur + 1).min(row[j] + 1);
            row[j + 1] = v;
            row_min = row_min.min(v);
            prev = cur;
        }
        if row_min >= t {
            return false;
        }
    }
    row[b.len()] < t
}

/// Append `x` formatted exactly like `format!("{:.prec$}", x)` (prec <= 6),
/// without going through `core::fmt`. Rust prints the correctly rounded
/// decimal value of the binary double (ties to even) and keeps the sign of
/// negative values that round to zero; this does the same with integer
/// arithmetic and falls back to `write!` for huge or non-finite values.
pub fn push_fixed(out: &mut String, x: f64, prec: u32) {
    use std::fmt::Write as _;
    if prec > 6 || !x.is_finite() || x.abs() >= 1e12 {
        let _ = write!(out, "{:.*}", prec as usize, x);
        return;
    }
    let bits = x.to_bits();
    let neg = bits >> 63 == 1;
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mant, e) = if exp_bits == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), exp_bits - 1075)
    };
    let p10 = 10u128.pow(prec);
    // |x| < 1e12 < 2^52 so e < 0 whenever mant != 0.
    let n = mant as u128 * p10;
    let q: u128 = if e >= 0 {
        n << e
    } else {
        let sh = (-e) as u32;
        if sh >= 100 {
            0 // n < 2^73, so x * 10^prec < 2^-27: rounds to zero
        } else {
            let q = n >> sh;
            let r = n & ((1u128 << sh) - 1);
            let half = 1u128 << (sh - 1);
            if r > half || (r == half && q & 1 == 1) {
                q + 1
            } else {
                q
            }
        }
    };
    if neg {
        out.push('-');
    }
    let int = (q / p10) as u64;
    push_u64(out, int);
    if prec > 0 {
        out.push('.');
        let mut f = (q % p10) as u64;
        let mut digits = [b'0'; 6];
        for d in digits[..prec as usize].iter_mut().rev() {
            *d = b'0' + (f % 10) as u8;
            f /= 10;
        }
        for &d in &digits[..prec as usize] {
            out.push(d as char);
        }
    }
}

/// Append an unsigned integer in decimal (same as `{}`).
pub fn push_u64(out: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &d in &buf[i..] {
        out.push(d as char);
    }
}

/// Uppercase the first character.
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Capitalize every whitespace-separated word.
pub fn capitalize_all(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut at_start = true;
    for ch in s.chars() {
        if at_start && ch.is_alphabetic() {
            out.extend(ch.to_uppercase());
            at_start = false;
        } else {
            if ch.is_whitespace() {
                at_start = true;
            }
            out.push(ch);
        }
    }
    out
}

fn is_vowel(c: char) -> bool {
    matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u')
}

/// English-ish pluralisation (good enough for procedural nouns).
pub fn plural(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    if n == 0 {
        return String::new();
    }
    if lower.ends_with('s')
        || lower.ends_with('x')
        || lower.ends_with('z')
        || lower.ends_with("ch")
        || lower.ends_with("sh")
    {
        return format!("{s}es");
    }
    if n >= 2 && lower.ends_with('y') && !is_vowel(chars[n - 2]) {
        let stem: String = chars[..n - 1].iter().collect();
        return format!("{stem}ies");
    }
    format!("{s}s")
}

/// Prefix with "a" or "an".
pub fn article(s: &str) -> String {
    match s.chars().next() {
        Some(c) if is_vowel(c) => format!("an {s}"),
        _ => format!("a {s}"),
    }
}

/// Possessive form ("Ana's", "boss'").
pub fn possessive(s: &str) -> String {
    if s.ends_with('s') {
        format!("{s}'")
    } else {
        format!("{s}'s")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn push_fixed_matches_core_fmt() {
        let mut rng = crate::rng::Rng::new(5);
        let mut vals: Vec<f64> = vec![
            0.0,
            -0.0,
            0.5,
            1.5,
            2.5,
            -2.5,
            0.125,
            0.375,
            -0.125,
            0.005,
            0.015,
            0.025,
            1e-300,
            -1e-300,
            5e-324,
            -5e-324,
            0.0049999999999999,
            0.00499999,
            999999.995,
            1e11,
            -99999999999.99999,
            123.456789,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e12,
            -3e15,
            0.000005,
            0.0000005,
            0.0000015,
            0.0000025,
        ];
        for _ in 0..400_000 {
            let mag = 10f64.powi(rng.index(16) as i32 - 9);
            let v = (rng.f64() * 2.0 - 1.0) * mag;
            vals.push(v);
            // exact ties at every precision: k / 2^m
            let t = rng.index(1 << 20) as f64 / (1u64 << rng.index(21)) as f64;
            vals.push(if rng.chance(0.5) { t } else { -t });
            // values with few significant decimals, as produced by layouts
            vals.push((rng.index(2_000_000) as f64 - 1_000_000.0) / 1000.0);
        }
        let mut s = String::new();
        for &v in &vals {
            for prec in 0..=6u32 {
                s.clear();
                push_fixed(&mut s, v, prec);
                assert_eq!(s, format!("{:.*}", prec as usize, v), "{v:e} prec {prec}");
            }
        }
        for v in [0u64, 7, 10, 99, 100, 12345, u64::MAX] {
            s.clear();
            push_u64(&mut s, v);
            assert_eq!(s, v.to_string());
        }
    }

    #[test]
    fn norm_distance_below_matches_full_dp() {
        let mut rng = crate::rng::Rng::new(11);
        let (mut r1, mut r2) = (Vec::new(), Vec::new());
        let word = |rng: &mut crate::rng::Rng| -> Vec<u8> {
            let n = rng.below(9) as usize;
            (0..n).map(|_| b"abcd"[rng.below(4) as usize]).collect()
        };
        for _ in 0..20_000 {
            let (a, b) = (word(&mut rng), word(&mut rng));
            for min in [0.0, 0.1, 0.2, 0.25, 1.0 / 3.0, 0.5, 0.75, 1.0, 1.5] {
                assert_eq!(
                    norm_distance_below(&a, &b, min, &mut r1),
                    norm_distance(&a, &b, &mut r2) < min,
                    "{a:?} {b:?} {min}"
                );
            }
        }
    }

    use super::*;

    #[test]
    fn distance_basics() {
        let mut row = Vec::new();
        assert_eq!(levenshtein_with(b"kitten", b"sitting", &mut row), 3);
        assert_eq!(levenshtein_with(b"", b"abc", &mut row), 3);
        assert!((norm_distance(b"abcd", b"abcd", &mut row)).abs() < 1e-12);
    }

    #[test]
    fn inflection() {
        assert_eq!(plural("berry"), "berries");
        assert_eq!(plural("box"), "boxes");
        assert_eq!(plural("day"), "days");
        assert_eq!(article("owl"), "an owl");
        assert_eq!(article("kite"), "a kite");
        assert_eq!(capitalize_all("the iron gate"), "The Iron Gate");
        assert_eq!(possessive("Ilis"), "Ilis'");
    }
}
