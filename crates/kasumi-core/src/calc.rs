//! 外部クレート不要の軽量電卓・基数変換・単位換算エンジン。

use serde::{Deserialize, Serialize};

/// 数式・基数・単位換算の評価結果。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CalcResult {
    pub display_value: String,
    pub raw_value: String,
    pub subtitle: String,
}

/// クエリを数式・基数変換・単位換算として評価する。
///
/// 単なるアプリ名や、先頭 `=` のない純粋な10進数値のみのクエリでは `None` を返す。
pub fn evaluate_expression(query: &str) -> Option<CalcResult> {
    let norm = normalize_calc_input(query)?;
    let trimmed = norm.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (body, has_leading_eq) = match trimmed.strip_prefix('=') {
        Some(rest) => (rest.trim(), true),
        None => (trimmed, false),
    };
    if body.is_empty() {
        return None;
    }

    if let Some(conv) = try_evaluate_conversion(body) {
        return Some(conv);
    }

    let mut parser = Parser::new(body.as_bytes());
    let val = parser.parse_expr(0)?;
    parser.skip_ws();
    if parser.pos != parser.input.len() || !val.is_finite() {
        return None;
    }
    if !has_leading_eq && !parser.binary_or_paren && parser.radix_literal_count == 0 {
        return None;
    }

    let raw = format_raw_number(val);
    let display = format_display_number(val);
    let subtitle = if parser.radix_literal_count > 0 && !parser.binary_or_paren {
        format!("{body} → 10進数")
    } else {
        format!("{body} = {display}")
    };
    Some(CalcResult {
        display_value: display,
        raw_value: raw,
        subtitle,
    })
}

fn normalize_calc_input(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        let mapped = match c {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32((c as u32) - 0xFEE0)?,
            '×' => '*',
            '÷' => '/',
            '−' | '–' => '-',
            ',' | '_' => continue,
            '°' => continue,
            c if c.is_ascii() => c,
            _ => return None,
        };
        if matches!(mapped, ',' | '_') {
            continue;
        }
        out.push(mapped);
    }
    Some(out)
}

fn format_raw_number(val: f64) -> String {
    let clean = if val.abs() < 1e12 {
        (val * 1e10).round() / 1e10
    } else {
        val
    };
    let clean = if clean == 0.0 { 0.0 } else { clean };
    if (clean - clean.round()).abs() < 1e-10 && clean.abs() < 9e15 {
        format!("{}", clean.round() as i64)
    } else {
        let s = format!("{clean:.8}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn format_display_number(val: f64) -> String {
    let raw = format_raw_number(val);
    let (sign, rest) = match raw.strip_prefix('-') {
        Some(r) => ("-", r),
        None => ("", raw.as_str()),
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let mut grouped = String::with_capacity(int_part.len() + 4);
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (int_part.len() - idx) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match frac_part {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
    binary_or_paren: bool,
    radix_literal_count: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            binary_or_paren: false,
            radix_literal_count: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.input.len() && self.input[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_expr(&mut self, depth: usize) -> Option<f64> {
        if depth > 64 {
            return None;
        }
        let mut lhs = self.parse_mul(depth)?;
        loop {
            self.skip_ws();
            let Some(&op) = self.input.get(self.pos) else {
                break;
            };
            if op != b'+' && op != b'-' {
                break;
            }
            self.pos += 1;
            self.binary_or_paren = true;
            let rhs = self.parse_mul(depth)?;
            lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
        }
        Some(lhs)
    }

    fn parse_mul(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_unary(depth)?;
        loop {
            self.skip_ws();
            let Some(&op) = self.input.get(self.pos) else {
                break;
            };
            if !matches!(op, b'*' | b'/' | b'%') {
                break;
            }
            self.pos += 1;
            self.binary_or_paren = true;
            let rhs = self.parse_unary(depth)?;
            if matches!(op, b'/' | b'%') && rhs == 0.0 {
                return None;
            }
            lhs = match op {
                b'*' => lhs * rhs,
                b'/' => lhs / rhs,
                _ => lhs % rhs,
            };
        }
        Some(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Option<f64> {
        self.skip_ws();
        match self.input.get(self.pos).copied() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary(depth + 1)
            }
            Some(b'-') => {
                self.pos += 1;
                self.parse_unary(depth + 1).map(|v| -v)
            }
            _ => self.parse_power(depth),
        }
    }

    fn parse_power(&mut self, depth: usize) -> Option<f64> {
        let base = self.parse_primary(depth)?;
        self.skip_ws();
        if self.input.get(self.pos).copied() == Some(b'^') {
            self.pos += 1;
            self.binary_or_paren = true;
            let exp = self.parse_unary(depth + 1)?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Option<f64> {
        self.skip_ws();
        if self.input.get(self.pos).copied() == Some(b'(') {
            self.pos += 1;
            self.binary_or_paren = true;
            let val = self.parse_expr(depth + 1)?;
            self.skip_ws();
            if self.input.get(self.pos).copied() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(val);
        }
        self.parse_number()
    }

    fn parse_number(&mut self) -> Option<f64> {
        let rem = &self.input[self.pos..];
        if rem.len() >= 2 && rem[0] == b'0' {
            let radix = match rem[1].to_ascii_lowercase() {
                b'x' => Some(16),
                b'b' => Some(2),
                b'o' => Some(8),
                _ => None,
            };
            if let Some(r) = radix {
                let mut len = 2;
                while len < rem.len() && (rem[len] as char).is_digit(r) {
                    len += 1;
                }
                if len == 2 {
                    return None;
                }
                let s = std::str::from_utf8(&rem[2..len]).ok()?;
                let val = u128::from_str_radix(s, r).ok()?;
                self.pos += len;
                self.radix_literal_count += 1;
                return Some(val as f64);
            }
        }
        self.parse_decimal()
    }

    fn parse_decimal(&mut self) -> Option<f64> {
        let start = self.pos;
        let mut saw_digit = false;
        while self.pos < self.input.len() && self.input[self.pos].is_ascii_digit() {
            self.pos += 1;
            saw_digit = true;
        }
        if self.pos < self.input.len() && self.input[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.input.len() && self.input[self.pos].is_ascii_digit() {
                self.pos += 1;
                saw_digit = true;
            }
        }
        if !saw_digit {
            return None;
        }
        let s = std::str::from_utf8(&self.input[start..self.pos]).ok()?;
        s.parse::<f64>().ok()
    }
}

fn eval_any_expr(s: &str) -> Option<f64> {
    let mut p = Parser::new(s.trim().as_bytes());
    let v = p.parse_expr(0)?;
    p.skip_ws();
    if p.pos == p.input.len() && v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn try_evaluate_conversion(body: &str) -> Option<CalcResult> {
    let lower = body.to_ascii_lowercase();
    let (lhs, rhs) = if let Some(idx) = lower.rfind(" to ") {
        (&body[..idx], lower[idx + 4..].trim())
    } else if let Some(idx) = lower.rfind(" -> ") {
        (&body[..idx], lower[idx + 4..].trim())
    } else if let Some(idx) = lower.rfind(" in ") {
        (&body[..idx], lower[idx + 4..].trim())
    } else {
        return None;
    };

    if let Some(res) = try_radix_conversion(lhs.trim(), rhs) {
        return Some(res);
    }
    try_unit_conversion(lhs.trim(), rhs)
}

fn try_radix_conversion(lhs: &str, target: &str) -> Option<CalcResult> {
    let val = eval_any_expr(lhs)?;
    if (val - val.round()).abs() > 1e-9 || val.abs() > (i64::MAX as f64) {
        return None;
    }
    let n = val.round() as i128;
    let abs = n.unsigned_abs();
    let sign = if n < 0 { "-" } else { "" };
    let (formatted, label) = match target {
        "hex" | "0x" | "hexadecimal" => (format!("{sign}0x{abs:x}"), "16進数"),
        "bin" | "0b" | "binary" => (format!("{sign}0b{abs:b}"), "2進数"),
        "oct" | "0o" | "octal" => (format!("{sign}0o{abs:o}"), "8進数"),
        "dec" | "decimal" => (format!("{n}"), "10進数"),
        _ => return None,
    };
    Some(CalcResult {
        display_value: formatted.clone(),
        raw_value: formatted,
        subtitle: format!("{lhs} → {label}"),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Data,
    Css,
    Length,
    Mass,
    TempC,
    TempF,
    TempK,
}

fn parse_unit(u: &str) -> Option<(UnitKind, f64, &'static str)> {
    match u {
        "b" | "byte" | "bytes" => Some((UnitKind::Data, 1.0, "B")),
        "kb" | "kib" => Some((UnitKind::Data, 1024.0, "KB")),
        "mb" | "mib" => Some((UnitKind::Data, 1048576.0, "MB")),
        "gb" | "gib" => Some((UnitKind::Data, 1073741824.0, "GB")),
        "tb" | "tib" => Some((UnitKind::Data, 1099511627776.0, "TB")),
        "px" => Some((UnitKind::Css, 1.0, "px")),
        "rem" => Some((UnitKind::Css, 16.0, "rem")),
        "em" => Some((UnitKind::Css, 16.0, "em")),
        "pt" => Some((UnitKind::Css, 4.0 / 3.0, "pt")),
        "mm" => Some((UnitKind::Length, 0.1, "mm")),
        "cm" => Some((UnitKind::Length, 1.0, "cm")),
        "m" => Some((UnitKind::Length, 100.0, "m")),
        "km" => Some((UnitKind::Length, 100_000.0, "km")),
        "in" | "inch" | "inches" => Some((UnitKind::Length, 2.54, "inch")),
        "ft" | "foot" | "feet" => Some((UnitKind::Length, 30.48, "ft")),
        "mg" => Some((UnitKind::Mass, 1e-6, "mg")),
        "g" | "gram" | "grams" => Some((UnitKind::Mass, 0.001, "g")),
        "kg" | "kgs" | "kilogram" | "kilograms" => Some((UnitKind::Mass, 1.0, "kg")),
        "lb" | "lbs" | "pound" | "pounds" => Some((UnitKind::Mass, 0.45359237, "lb")),
        "oz" | "ounce" | "ounces" => Some((UnitKind::Mass, 0.028349523125, "oz")),
        "c" | "degc" | "celsius" => Some((UnitKind::TempC, 1.0, "°C")),
        "f" | "degf" | "fahrenheit" => Some((UnitKind::TempF, 1.0, "°F")),
        "k" | "kelvin" => Some((UnitKind::TempK, 1.0, "K")),
        _ => None,
    }
}

fn try_unit_conversion(lhs: &str, to_unit_raw: &str) -> Option<CalcResult> {
    let (to_kind, to_factor, to_label) = parse_unit(to_unit_raw.trim())?;
    let unit_start = lhs
        .bytes()
        .rposition(|b| !b.is_ascii_alphabetic())
        .map_or(0, |idx| idx + 1);
    if unit_start == 0 || unit_start >= lhs.len() {
        return None;
    }
    let expr_part = lhs[..unit_start].trim();
    let from_unit_raw = lhs[unit_start..].trim().to_ascii_lowercase();
    let (from_kind, from_factor, from_label) = parse_unit(&from_unit_raw)?;
    let val = eval_any_expr(expr_part)?;

    let is_temp = |k| matches!(k, UnitKind::TempC | UnitKind::TempF | UnitKind::TempK);
    let converted = if is_temp(from_kind) && is_temp(to_kind) {
        let celsius = match from_kind {
            UnitKind::TempC => val,
            UnitKind::TempF => (val - 32.0) * 5.0 / 9.0,
            UnitKind::TempK => val - 273.15,
            _ => unreachable!(),
        };
        match to_kind {
            UnitKind::TempC => celsius,
            UnitKind::TempF => celsius * 9.0 / 5.0 + 32.0,
            UnitKind::TempK => celsius + 273.15,
            _ => unreachable!(),
        }
    } else if from_kind == to_kind {
        (val * from_factor) / to_factor
    } else {
        return None;
    };

    if !converted.is_finite() {
        return None;
    }
    let raw = format_raw_number(converted);
    let disp = format_display_number(converted);
    Some(CalcResult {
        display_value: format!("{disp} {to_label}"),
        raw_value: raw,
        subtitle: format!("{expr_part} {from_label} → {to_label}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_fullwidth_and_precedence() {
        assert_eq!(evaluate_expression("1 + 2 * 3").unwrap().raw_value, "7");
        assert_eq!(evaluate_expression("(1 + 2) * 3").unwrap().raw_value, "9");
        assert_eq!(evaluate_expression("2 ^ 10").unwrap().raw_value, "1024");
        assert_eq!(evaluate_expression("2 ^ 10").unwrap().display_value, "1,024");
        assert_eq!(evaluate_expression("0.1 + 0.2").unwrap().raw_value, "0.3");
        assert_eq!(
            evaluate_expression("１，０００ ＋ ２，５００ × ２").unwrap().raw_value,
            "6000"
        );
        assert_eq!(evaluate_expression("= 42").unwrap().raw_value, "42");
        assert_eq!(evaluate_expression("10 % 3").unwrap().raw_value, "1");
    }

    #[test]
    fn radix_and_unit_conversions() {
        assert_eq!(evaluate_expression("0xff").unwrap().raw_value, "255");
        assert_eq!(evaluate_expression("0b1010").unwrap().raw_value, "10");
        assert_eq!(evaluate_expression("0o755").unwrap().raw_value, "493");
        assert_eq!(evaluate_expression("255 to hex").unwrap().raw_value, "0xff");
        assert_eq!(evaluate_expression("0xff to dec").unwrap().raw_value, "255");
        assert_eq!(evaluate_expression("42 to bin").unwrap().raw_value, "0b101010");

        assert_eq!(evaluate_expression("1024 mb to gb").unwrap().raw_value, "1");
        assert_eq!(evaluate_expression("2 gb to mb").unwrap().raw_value, "2048");
        assert_eq!(evaluate_expression("16px to rem").unwrap().raw_value, "1");
        assert_eq!(evaluate_expression("1 inch to cm").unwrap().raw_value, "2.54");
        assert_eq!(evaluate_expression("100 c to f").unwrap().raw_value, "212");
        assert_eq!(evaluate_expression("212 f to c").unwrap().raw_value, "100");
        assert!(evaluate_expression("1 kg to lb").unwrap().raw_value.starts_with("2.2046"));
    }

    #[test]
    fn ignores_app_names_bare_numbers_and_div_by_zero() {
        for q in ["", "=", "42", "3.14", "1,000", "notepad", "7zip", "7-zip", "1 / 0", "10 kg to cm"] {
            assert_eq!(evaluate_expression(q), None, "should reject {q:?}");
        }
    }
}
