//! 外部クレート不要の軽量ビルトイン電卓・基数変換・単位換算エンジン。

use serde::{Deserialize, Serialize};

/// 電卓評価結果。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CalcResult {
    /// カンマ区切りや単位記号を含む表示用文字列（例: `"1,024"`, `"2.54 cm"`, `"1e-11"`）。
    pub display_value: String,
    /// クリップボードコピー用の生値文字列（例: `"1024"`, `"2.54"`, `"1e-11"`）。
    pub raw_value: String,
    /// サブタイトル（元の式・単位換算・DEC/HEX/BIN マルチ基数併記）。
    pub subtitle: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    Int(i128),
    Float(f64),
}

impl Value {
    fn as_f64(self) -> f64 {
        match self {
            Value::Int(n) => n as f64,
            Value::Float(f) => f,
        }
    }

    fn as_i128_exact(self) -> Option<i128> {
        match self {
            Value::Int(n) => Some(n),
            Value::Float(f) => {
                const MAX_EXACT_FLOAT_INT: f64 = 9_007_199_254_740_992.0;
                if f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_EXACT_FLOAT_INT {
                    Some(f as i128)
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RadixTarget {
    Hex,
    Bin,
    Oct,
    Dec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitKind {
    Data,
    CssLength,
    Length,
    Mass,
    Temperature,
    Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Byte,
    Kilobyte,
    Megabyte,
    Gigabyte,
    Terabyte,
    Petabyte,
    Px,
    Rem,
    Em,
    Pt,
    Millimeter,
    Centimeter,
    Meter,
    Kilometer,
    Inch,
    Foot,
    Yard,
    Mile,
    Milligram,
    Gram,
    Kilogram,
    Ton,
    Ounce,
    Pound,
    Celsius,
    Fahrenheit,
    Kelvin,
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
}

impl Unit {
    fn kind(self) -> UnitKind {
        match self {
            Unit::Byte
            | Unit::Kilobyte
            | Unit::Megabyte
            | Unit::Gigabyte
            | Unit::Terabyte
            | Unit::Petabyte => UnitKind::Data,
            Unit::Px | Unit::Rem | Unit::Em | Unit::Pt => UnitKind::CssLength,
            Unit::Millimeter
            | Unit::Centimeter
            | Unit::Meter
            | Unit::Kilometer
            | Unit::Inch
            | Unit::Foot
            | Unit::Yard
            | Unit::Mile => UnitKind::Length,
            Unit::Milligram
            | Unit::Gram
            | Unit::Kilogram
            | Unit::Ton
            | Unit::Ounce
            | Unit::Pound => UnitKind::Mass,
            Unit::Celsius | Unit::Fahrenheit | Unit::Kelvin => UnitKind::Temperature,
            Unit::Millisecond | Unit::Second | Unit::Minute | Unit::Hour | Unit::Day => {
                UnitKind::Time
            }
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Unit::Byte => "B",
            Unit::Kilobyte => "KB",
            Unit::Megabyte => "MB",
            Unit::Gigabyte => "GB",
            Unit::Terabyte => "TB",
            Unit::Petabyte => "PB",
            Unit::Px => "px",
            Unit::Rem => "rem",
            Unit::Em => "em",
            Unit::Pt => "pt",
            Unit::Millimeter => "mm",
            Unit::Centimeter => "cm",
            Unit::Meter => "m",
            Unit::Kilometer => "km",
            Unit::Inch => "in",
            Unit::Foot => "ft",
            Unit::Yard => "yd",
            Unit::Mile => "mi",
            Unit::Milligram => "mg",
            Unit::Gram => "g",
            Unit::Kilogram => "kg",
            Unit::Ton => "t",
            Unit::Ounce => "oz",
            Unit::Pound => "lb",
            Unit::Celsius => "°C",
            Unit::Fahrenheit => "°F",
            Unit::Kelvin => "K",
            Unit::Millisecond => "ms",
            Unit::Second => "s",
            Unit::Minute => "min",
            Unit::Hour => "h",
            Unit::Day => "d",
        }
    }

    fn factor_to_base(self) -> f64 {
        match self {
            Unit::Byte => 1.0,
            Unit::Kilobyte => 1024.0,
            Unit::Megabyte => 1024.0 * 1024.0,
            Unit::Gigabyte => 1024.0 * 1024.0 * 1024.0,
            Unit::Terabyte => 1024.0 * 1024.0 * 1024.0 * 1024.0,
            Unit::Petabyte => 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0,
            Unit::Px => 1.0,
            Unit::Rem | Unit::Em => 16.0,
            Unit::Pt => 16.0 / 12.0,
            Unit::Millimeter => 0.001,
            Unit::Centimeter => 0.01,
            Unit::Meter => 1.0,
            Unit::Kilometer => 1000.0,
            Unit::Inch => 0.0254,
            Unit::Foot => 0.3048,
            Unit::Yard => 0.9144,
            Unit::Mile => 1609.344,
            Unit::Milligram => 1e-6,
            Unit::Gram => 0.001,
            Unit::Kilogram => 1.0,
            Unit::Ton => 1000.0,
            Unit::Ounce => 0.028_349_523_125,
            Unit::Pound => 0.453_592_37,
            Unit::Celsius | Unit::Fahrenheit | Unit::Kelvin => 1.0,
            Unit::Millisecond => 0.001,
            Unit::Second => 1.0,
            Unit::Minute => 60.0,
            Unit::Hour => 3600.0,
            Unit::Day => 86_400.0,
        }
    }
}

fn parse_unit(s: &str) -> Option<Unit> {
    match s.trim().to_ascii_lowercase().as_str() {
        "b" | "byte" | "bytes" => Some(Unit::Byte),
        "kb" | "kib" | "kilobyte" | "kilobytes" => Some(Unit::Kilobyte),
        "mb" | "mib" | "megabyte" | "megabytes" => Some(Unit::Megabyte),
        "gb" | "gib" | "gigabyte" | "gigabytes" => Some(Unit::Gigabyte),
        "tb" | "tib" | "terabyte" | "terabytes" => Some(Unit::Terabyte),
        "pb" | "pib" | "petabyte" | "petabytes" => Some(Unit::Petabyte),
        "px" | "pixel" | "pixels" => Some(Unit::Px),
        "rem" => Some(Unit::Rem),
        "em" => Some(Unit::Em),
        "pt" | "point" | "points" => Some(Unit::Pt),
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => {
            Some(Unit::Millimeter)
        }
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => {
            Some(Unit::Centimeter)
        }
        "m" | "meter" | "meters" | "metre" | "metres" => Some(Unit::Meter),
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => Some(Unit::Kilometer),
        "in" | "inch" | "inches" => Some(Unit::Inch),
        "ft" | "foot" | "feet" => Some(Unit::Foot),
        "yd" | "yard" | "yards" => Some(Unit::Yard),
        "mi" | "mile" | "miles" => Some(Unit::Mile),
        "mg" | "milligram" | "milligrams" => Some(Unit::Milligram),
        "g" | "gram" | "grams" => Some(Unit::Gram),
        "kg" | "kilogram" | "kilograms" => Some(Unit::Kilogram),
        "t" | "ton" | "tons" | "tonne" | "tonnes" => Some(Unit::Ton),
        "oz" | "ounce" | "ounces" => Some(Unit::Ounce),
        "lb" | "lbs" | "pound" | "pounds" => Some(Unit::Pound),
        "c" | "celsius" | "degc" => Some(Unit::Celsius),
        "f" | "fahrenheit" | "degf" => Some(Unit::Fahrenheit),
        "k" | "kelvin" | "kelvins" => Some(Unit::Kelvin),
        "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => Some(Unit::Millisecond),
        "s" | "sec" | "secs" | "second" | "seconds" => Some(Unit::Second),
        "min" | "mins" | "minute" | "minutes" => Some(Unit::Minute),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(Unit::Hour),
        "d" | "day" | "days" => Some(Unit::Day),
        _ => None,
    }
}

fn convert_units(val: f64, from: Unit, to: Unit) -> Option<f64> {
    if from.kind() != to.kind() {
        return None;
    }
    if from == to {
        return Some(val);
    }
    if from.kind() == UnitKind::Temperature {
        let celsius = match from {
            Unit::Celsius => val,
            Unit::Fahrenheit => (val - 32.0) * 5.0 / 9.0,
            Unit::Kelvin => val - 273.15,
            _ => unreachable!(),
        };
        let out = match to {
            Unit::Celsius => celsius,
            Unit::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
            Unit::Kelvin => celsius + 273.15,
            _ => unreachable!(),
        };
        Some(out)
    } else {
        Some(val * from.factor_to_base() / to.factor_to_base())
    }
}

fn parse_radix_target(s: &str) -> Option<RadixTarget> {
    match s.trim().to_ascii_lowercase().as_str() {
        "hex" | "hexadecimal" => Some(RadixTarget::Hex),
        "bin" | "binary" => Some(RadixTarget::Bin),
        "oct" | "octal" => Some(RadixTarget::Oct),
        "dec" | "decimal" => Some(RadixTarget::Dec),
        _ => None,
    }
}

fn normalize_query(query: &str) -> Option<String> {
    let mut mapped = String::with_capacity(query.len());
    for ch in query.chars() {
        match ch {
            '０'..='９' => mapped.push(char::from_u32((ch as u32) - 0xFEE0)?),
            'Ａ'..='Ｚ' | 'ａ'..='ｚ' => mapped.push(char::from_u32((ch as u32) - 0xFEE0)?),
            '＋' => mapped.push('+'),
            '－' | '−' | '–' => mapped.push('-'),
            '×' | '＊' => mapped.push('*'),
            '÷' | '／' => mapped.push('/'),
            '（' => mapped.push('('),
            '）' => mapped.push(')'),
            '，' => mapped.push(','),
            '．' => mapped.push('.'),
            '＝' => mapped.push('='),
            '％' => mapped.push('%'),
            '＾' => mapped.push('^'),
            '＜' => mapped.push('<'),
            '＞' => mapped.push('>'),
            '＆' => mapped.push('&'),
            '｜' => mapped.push('|'),
            '℃' => mapped.push_str(" degc "),
            '℉' => mapped.push_str(" degf "),
            'π' => mapped.push_str("pi"),
            '　' | '\t' => mapped.push(' '),
            _ => mapped.push(ch),
        }
    }

    let collapsed = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }

    let converted = collapsed
        .replace(" を ", " to ")
        .replace(" から ", " to ");

    if !converted.is_ascii() {
        return None;
    }
    Some(converted)
}

#[derive(Clone, Debug, PartialEq)]
enum TokenKind {
    Number(Value),
    RadixNumber(i128),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    Xor,
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Option<Vec<TokenKind>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0;
    let mut tokens = Vec::new();

    while pos < len {
        let b = bytes[pos];
        if b.is_ascii_whitespace() {
            pos += 1;
            continue;
        }

        if b == b'0' && pos + 1 < len {
            let prefix = bytes[pos + 1].to_ascii_lowercase();
            let radix = match prefix {
                b'x' => Some(16),
                b'b' => Some(2),
                b'o' => Some(8),
                _ => None,
            };
            if let Some(r) = radix {
                pos += 2;
                let mut digits = String::new();
                while pos < len {
                    let c = bytes[pos] as char;
                    if c == '_' {
                        pos += 1;
                    } else if c.is_digit(r) {
                        digits.push(c);
                        pos += 1;
                    } else {
                        break;
                    }
                }
                if digits.is_empty() || (pos < len && (bytes[pos] as char).is_ascii_alphanumeric()) {
                    return None;
                }
                let val = i128::from_str_radix(&digits, r).ok()?;
                tokens.push(TokenKind::RadixNumber(val));
                continue;
            }
        }

        if b.is_ascii_digit() || (b == b'.' && pos + 1 < len && bytes[pos + 1].is_ascii_digit()) {
            let mut num_str = String::new();
            let mut is_float = false;

            while pos < len {
                let c = bytes[pos];
                if c.is_ascii_digit() {
                    num_str.push(c as char);
                    pos += 1;
                } else if c == b'_' {
                    pos += 1;
                } else if c == b',' && pos + 1 < len && bytes[pos + 1].is_ascii_digit() {
                    pos += 1;
                } else {
                    break;
                }
            }

            if pos < len && bytes[pos] == b'.' {
                is_float = true;
                num_str.push('.');
                pos += 1;
                let frac_start = pos;
                while pos < len {
                    let c = bytes[pos];
                    if c.is_ascii_digit() {
                        num_str.push(c as char);
                        pos += 1;
                    } else if c == b'_' {
                        pos += 1;
                    } else {
                        break;
                    }
                }
                if pos == frac_start && num_str == "." {
                    return None;
                }
            }

            if pos < len && (bytes[pos] == b'e' || bytes[pos] == b'E') {
                let mut look = pos + 1;
                if look < len && (bytes[look] == b'+' || bytes[look] == b'-') {
                    look += 1;
                }
                let exp_start = look;
                while look < len && bytes[look].is_ascii_digit() {
                    look += 1;
                }
                if look > exp_start {
                    is_float = true;
                    num_str.push('e');
                    pos += 1;
                    if bytes[pos] == b'+' || bytes[pos] == b'-' {
                        num_str.push(bytes[pos] as char);
                        pos += 1;
                    }
                    while pos < look {
                        num_str.push(bytes[pos] as char);
                        pos += 1;
                    }
                }
            }

            if pos < len && (bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'.') {
                return None;
            }

            let val = if !is_float {
                if let Ok(n) = num_str.parse::<i128>() {
                    Value::Int(n)
                } else {
                    let f = num_str.parse::<f64>().ok()?;
                    if !f.is_finite() {
                        return None;
                    }
                    Value::Float(f)
                }
            } else {
                let f = num_str.parse::<f64>().ok()?;
                if !f.is_finite() {
                    return None;
                }
                Value::Float(f)
            };
            tokens.push(TokenKind::Number(val));
            continue;
        }

        if b.is_ascii_alphabetic() {
            let start = pos;
            while pos < len && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
            }
            let ident = input[start..pos].to_ascii_lowercase();
            if ident == "xor" {
                tokens.push(TokenKind::Xor);
            } else {
                tokens.push(TokenKind::Ident(ident));
            }
            continue;
        }

        if pos + 1 < len {
            match (b, bytes[pos + 1]) {
                (b'<', b'<') => {
                    pos += 2;
                    tokens.push(TokenKind::Shl);
                    continue;
                }
                (b'>', b'>') => {
                    pos += 2;
                    tokens.push(TokenKind::Shr);
                    continue;
                }
                (b'*', b'*') => {
                    pos += 2;
                    tokens.push(TokenKind::Caret);
                    continue;
                }
                _ => {}
            }
        }

        let kind = match b {
            b'+' => TokenKind::Plus,
            b'-' => TokenKind::Minus,
            b'*' => TokenKind::Star,
            b'/' => TokenKind::Slash,
            b'%' => TokenKind::Percent,
            b'^' => TokenKind::Caret,
            b'&' => TokenKind::BitAnd,
            b'|' => TokenKind::BitOr,
            b'(' => TokenKind::LParen,
            b')' => TokenKind::RParen,
            _ => return None,
        };
        pos += 1;
        tokens.push(kind);
    }

    if tokens.is_empty() {
        None
    } else {
        Some(tokens)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnaryOp {
    Plus,
    Neg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Shl,
    Shr,
    BitAnd,
    BitXor,
    BitOr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Func {
    Sqrt,
    Abs,
    Log2,
    Log10,
    Ln,
    Round,
    Floor,
    Ceil,
}

#[derive(Clone, Debug)]
enum Expr {
    Literal(Value),
    Percent(Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(Func, Box<Expr>),
}

struct Parser {
    tokens: Vec<TokenKind>,
    pos: usize,
    has_calc_action: bool,
    has_radix_literal: bool,
    has_bitwise_op: bool,
}

impl Parser {
    fn new(tokens: Vec<TokenKind>) -> Self {
        Self {
            tokens,
            pos: 0,
            has_calc_action: false,
            has_radix_literal: false,
            has_bitwise_op: false,
        }
    }

    fn peek(&self) -> Option<&TokenKind> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<TokenKind> {
        let t = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(t)
    }

    fn is_percent_postfix(&self) -> bool {
        if !matches!(self.peek(), Some(TokenKind::Percent)) {
            return false;
        }
        // Treat `%` as postfix percent (`10%`) when at end of sub-expression or followed by `+`, `-`, `)`, etc.,
        // and as modulo (`10 % 3`) when followed by the start of a primary/unary operand!
        !matches!(
            self.tokens.get(self.pos + 1),
            Some(
                TokenKind::Number(_)
                    | TokenKind::RadixNumber(_)
                    | TokenKind::Ident(_)
                    | TokenKind::LParen
            )
        )
    }

    fn parse_all(&mut self) -> Option<Expr> {
        let expr = self.parse_bitor()?;
        if self.pos != self.tokens.len() {
            return None;
        }
        Some(expr)
    }

    fn parse_bitor(&mut self) -> Option<Expr> {
        let mut node = self.parse_bitxor()?;
        while matches!(self.peek(), Some(TokenKind::BitOr)) {
            self.next();
            self.has_calc_action = true;
            self.has_bitwise_op = true;
            let rhs = self.parse_bitxor()?;
            node = Expr::Binary(BinOp::BitOr, Box::new(node), Box::new(rhs));
        }
        Some(node)
    }

    fn parse_bitxor(&mut self) -> Option<Expr> {
        let mut node = self.parse_bitand()?;
        while matches!(self.peek(), Some(TokenKind::Xor)) {
            self.next();
            self.has_calc_action = true;
            self.has_bitwise_op = true;
            let rhs = self.parse_bitand()?;
            node = Expr::Binary(BinOp::BitXor, Box::new(node), Box::new(rhs));
        }
        Some(node)
    }

    fn parse_bitand(&mut self) -> Option<Expr> {
        let mut node = self.parse_shift()?;
        while matches!(self.peek(), Some(TokenKind::BitAnd)) {
            self.next();
            self.has_calc_action = true;
            self.has_bitwise_op = true;
            let rhs = self.parse_shift()?;
            node = Expr::Binary(BinOp::BitAnd, Box::new(node), Box::new(rhs));
        }
        Some(node)
    }

    fn parse_shift(&mut self) -> Option<Expr> {
        let mut node = self.parse_add_sub()?;
        loop {
            let op = match self.peek() {
                Some(TokenKind::Shl) => BinOp::Shl,
                Some(TokenKind::Shr) => BinOp::Shr,
                _ => break,
            };
            self.next();
            self.has_calc_action = true;
            self.has_bitwise_op = true;
            let rhs = self.parse_add_sub()?;
            node = Expr::Binary(op, Box::new(node), Box::new(rhs));
        }
        Some(node)
    }

    fn parse_add_sub(&mut self) -> Option<Expr> {
        let mut node = self.parse_mul_div()?;
        loop {
            let op = match self.peek() {
                Some(TokenKind::Plus) => BinOp::Add,
                Some(TokenKind::Minus) => BinOp::Sub,
                _ => break,
            };
            self.next();
            self.has_calc_action = true;
            let rhs = self.parse_mul_div()?;
            node = Expr::Binary(op, Box::new(node), Box::new(rhs));
        }
        Some(node)
    }

    fn parse_mul_div(&mut self) -> Option<Expr> {
        let mut node = self.parse_unary()?;
        loop {
            if matches!(self.peek(), Some(TokenKind::Percent)) && self.is_percent_postfix() {
                break;
            }
            let op = match self.peek() {
                Some(TokenKind::Star) => BinOp::Mul,
                Some(TokenKind::Slash) => BinOp::Div,
                Some(TokenKind::Percent) => BinOp::Rem,
                _ => break,
            };
            self.next();
            self.has_calc_action = true;
            let rhs = self.parse_unary()?;
            node = Expr::Binary(op, Box::new(node), Box::new(rhs));
        }
        Some(node)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        match self.peek() {
            Some(TokenKind::Plus) => {
                self.next();
                let inner = self.parse_unary()?;
                Some(Expr::Unary(UnaryOp::Plus, Box::new(inner)))
            }
            Some(TokenKind::Minus) => {
                self.next();
                let inner = self.parse_unary()?;
                Some(Expr::Unary(UnaryOp::Neg, Box::new(inner)))
            }
            _ => self.parse_pow(),
        }
    }

    fn parse_pow(&mut self) -> Option<Expr> {
        let base = self.parse_postfix()?;
        if matches!(self.peek(), Some(TokenKind::Caret)) {
            self.next();
            self.has_calc_action = true;
            let exp = self.parse_unary()?;
            Some(Expr::Binary(BinOp::Pow, Box::new(base), Box::new(exp)))
        } else {
            Some(base)
        }
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        let mut node = self.parse_primary()?;
        if self.is_percent_postfix() {
            self.next();
            self.has_calc_action = true;
            node = Expr::Percent(Box::new(node));
        }
        Some(node)
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        match self.next()? {
            TokenKind::Number(v) => Some(Expr::Literal(v)),
            TokenKind::RadixNumber(n) => {
                self.has_radix_literal = true;
                Some(Expr::Literal(Value::Int(n)))
            }
            TokenKind::LParen => {
                let inner = self.parse_bitor()?;
                if !matches!(self.next(), Some(TokenKind::RParen)) {
                    return None;
                }
                Some(inner)
            }
            TokenKind::Ident(name) => {
                if matches!(self.peek(), Some(TokenKind::LParen)) {
                    let func = match name.as_str() {
                        "sqrt" => Func::Sqrt,
                        "abs" => Func::Abs,
                        "log2" => Func::Log2,
                        "log10" => Func::Log10,
                        "ln" => Func::Ln,
                        "round" => Func::Round,
                        "floor" => Func::Floor,
                        "ceil" => Func::Ceil,
                        _ => return None,
                    };
                    self.next(); // consume '('
                    self.has_calc_action = true;
                    let arg = self.parse_bitor()?;
                    if !matches!(self.next(), Some(TokenKind::RParen)) {
                        return None;
                    }
                    Some(Expr::Call(func, Box::new(arg)))
                } else {
                    match name.as_str() {
                        "pi" => Some(Expr::Literal(Value::Float(std::f64::consts::PI))),
                        "e" => Some(Expr::Literal(Value::Float(std::f64::consts::E))),
                        _ => None,
                    }
                }
            }
            _ => None,
        }
    }
}

fn eval_expr(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::Literal(v) => Some(*v),
        Expr::Percent(inner) => {
            let v = eval_expr(inner)?.as_f64() / 100.0;
            v.is_finite().then_some(Value::Float(v))
        }
        Expr::Unary(UnaryOp::Plus, inner) => eval_expr(inner),
        Expr::Unary(UnaryOp::Neg, inner) => match eval_expr(inner)? {
            Value::Int(n) => n.checked_neg().map(Value::Int),
            Value::Float(f) => Some(Value::Float(-f)),
        },
        Expr::Call(func, inner) => {
            let v = eval_expr(inner)?;
            match func {
                Func::Abs => match v {
                    Value::Int(n) => n.checked_abs().map(Value::Int),
                    Value::Float(f) => Some(Value::Float(f.abs())),
                },
                Func::Sqrt => {
                    let f = v.as_f64();
                    (f >= 0.0).then(|| f.sqrt()).filter(|r| r.is_finite()).map(Value::Float)
                }
                Func::Log2 => {
                    let f = v.as_f64();
                    (f > 0.0).then(|| f.log2()).filter(|r| r.is_finite()).map(Value::Float)
                }
                Func::Log10 => {
                    let f = v.as_f64();
                    (f > 0.0).then(|| f.log10()).filter(|r| r.is_finite()).map(Value::Float)
                }
                Func::Ln => {
                    let f = v.as_f64();
                    (f > 0.0).then(|| f.ln()).filter(|r| r.is_finite()).map(Value::Float)
                }
                Func::Round => {
                    let f = v.as_f64().round();
                    f.is_finite().then_some(Value::Float(f))
                }
                Func::Floor => {
                    let f = v.as_f64().floor();
                    f.is_finite().then_some(Value::Float(f))
                }
                Func::Ceil => {
                    let f = v.as_f64().ceil();
                    f.is_finite().then_some(Value::Float(f))
                }
            }
        }
        Expr::Binary(op, lhs_expr, rhs_expr) => {
            // Special handling for `A + B%` -> `A * (1 + B/100)` and `A - B%` -> `A * (1 - B/100)`
            if matches!(op, BinOp::Add | BinOp::Sub) {
                if let Expr::Percent(pct_inner) = rhs_expr.as_ref() {
                    let a = eval_expr(lhs_expr)?.as_f64();
                    let b = eval_expr(pct_inner)?.as_f64() / 100.0;
                    let res = if *op == BinOp::Add {
                        a * (1.0 + b)
                    } else {
                        a * (1.0 - b)
                    };
                    return res.is_finite().then_some(Value::Float(res));
                }
            }

            let lhs = eval_expr(lhs_expr)?;
            let rhs = eval_expr(rhs_expr)?;

            match op {
                BinOp::Add => match (lhs, rhs) {
                    (Value::Int(a), Value::Int(b)) => a
                        .checked_add(b)
                        .map(Value::Int)
                        .or_else(|| Some(Value::Float((a as f64) + (b as f64)))),
                    _ => {
                        let f = lhs.as_f64() + rhs.as_f64();
                        f.is_finite().then_some(Value::Float(f))
                    }
                },
                BinOp::Sub => match (lhs, rhs) {
                    (Value::Int(a), Value::Int(b)) => a
                        .checked_sub(b)
                        .map(Value::Int)
                        .or_else(|| Some(Value::Float((a as f64) - (b as f64)))),
                    _ => {
                        let f = lhs.as_f64() - rhs.as_f64();
                        f.is_finite().then_some(Value::Float(f))
                    }
                },
                BinOp::Mul => match (lhs, rhs) {
                    (Value::Int(a), Value::Int(b)) => a
                        .checked_mul(b)
                        .map(Value::Int)
                        .or_else(|| Some(Value::Float((a as f64) * (b as f64)))),
                    _ => {
                        let f = lhs.as_f64() * rhs.as_f64();
                        f.is_finite().then_some(Value::Float(f))
                    }
                },
                BinOp::Div => {
                    let rf = rhs.as_f64();
                    if rf == 0.0 {
                        return None;
                    }
                    if let (Value::Int(a), Value::Int(b)) = (lhs, rhs) {
                        if b != 0 && a % b == 0 {
                            if let Some(q) = a.checked_div(b) {
                                return Some(Value::Int(q));
                            }
                        }
                    }
                    let f = lhs.as_f64() / rf;
                    f.is_finite().then_some(Value::Float(f))
                }
                BinOp::Rem => {
                    let rf = rhs.as_f64();
                    if rf == 0.0 {
                        return None;
                    }
                    if let (Value::Int(a), Value::Int(b)) = (lhs, rhs) {
                        return a.checked_rem(b).map(Value::Int);
                    }
                    let f = lhs.as_f64() % rf;
                    f.is_finite().then_some(Value::Float(f))
                }
                BinOp::Pow => {
                    if let (Value::Int(base), Value::Int(exp)) = (lhs, rhs) {
                        if (0..=127).contains(&exp) {
                            if let Some(p) = checked_pow_i128(base, exp as u32) {
                                return Some(Value::Int(p));
                            }
                        }
                    }
                    let f = lhs.as_f64().powf(rhs.as_f64());
                    f.is_finite().then_some(Value::Float(f))
                }
                BinOp::Shl => {
                    let a = lhs.as_i128_exact()?;
                    let b = rhs.as_i128_exact()?;
                    if !(0..127).contains(&b) {
                        return None;
                    }
                    a.checked_shl(b as u32).map(Value::Int)
                }
                BinOp::Shr => {
                    let a = lhs.as_i128_exact()?;
                    let b = rhs.as_i128_exact()?;
                    if !(0..127).contains(&b) {
                        return None;
                    }
                    a.checked_shr(b as u32).map(Value::Int)
                }
                BinOp::BitAnd => Some(Value::Int(lhs.as_i128_exact()? & rhs.as_i128_exact()?)),
                BinOp::BitXor => Some(Value::Int(lhs.as_i128_exact()? ^ rhs.as_i128_exact()?)),
                BinOp::BitOr => Some(Value::Int(lhs.as_i128_exact()? | rhs.as_i128_exact()?)),
            }
        }
    }
}

fn checked_pow_i128(mut base: i128, mut exp: u32) -> Option<i128> {
    let mut acc: i128 = 1;
    while exp > 0 {
        if exp & 1 == 1 {
            acc = acc.checked_mul(base)?;
        }
        exp >>= 1;
        if exp > 0 {
            base = base.checked_mul(base)?;
        }
    }
    Some(acc)
}

fn insert_thousands_commas(int_digits: &str) -> String {
    let (sign, digits) = if let Some(rest) = int_digits.strip_prefix('-') {
        ("-", rest)
    } else {
        ("", int_digits)
    };
    let len = digits.len();
    if len <= 3 {
        return int_digits.to_string();
    }
    let mut out = String::with_capacity(int_digits.len() + len / 3);
    out.push_str(sign);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_scientific(val: f64) -> String {
    let s = format!("{val:.11e}");
    if let Some((mantissa, exp_str)) = s.split_once('e') {
        let trimmed_mantissa = if mantissa.contains('.') {
            mantissa.trim_end_matches('0').trim_end_matches('.')
        } else {
            mantissa
        };
        let exp_num: i32 = exp_str.parse().unwrap_or(0);
        format!("{trimmed_mantissa}e{exp_num}")
    } else {
        s
    }
}

fn format_float_raw_and_display(val: f64) -> Option<(String, String)> {
    if !val.is_finite() {
        return None;
    }
    if val == 0.0 {
        return Some(("0".to_string(), "0".to_string()));
    }
    let abs = val.abs();
    if abs < 1e-6 || abs >= 1e15 {
        let sci = format_scientific(val);
        return Some((sci.clone(), sci));
    }

    // Round to 12 significant digits so `0.1 + 0.2 == 0.3` cleanly without zeroing small values.
    let order = abs.log10().floor() as i32;
    let decimals = (11 - order).clamp(0, 12) as usize;
    let formatted = format!("{val:.decimals$}");
    let raw = if formatted.contains('.') {
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        formatted
    };
    if raw == "-0" {
        return Some(("0".to_string(), "0".to_string()));
    }

    let display = if let Some((int_part, frac_part)) = raw.split_once('.') {
        format!("{}.{}", insert_thousands_commas(int_part), frac_part)
    } else {
        insert_thousands_commas(&raw)
    };
    Some((raw, display))
}

fn format_value(val: Value) -> Option<(String, String)> {
    match val {
        Value::Int(n) => {
            if n.unsigned_abs() >= 1_000_000_000_000_000_000_000 {
                return format_float_raw_and_display(n as f64);
            }
            let raw = n.to_string();
            let display = insert_thousands_commas(&raw);
            Some((raw, display))
        }
        Value::Float(f) => {
            if let Some(exact_n) = Value::Float(f).as_i128_exact() {
                let raw = exact_n.to_string();
                let display = insert_thousands_commas(&raw);
                Some((raw, display))
            } else {
                format_float_raw_and_display(f)
            }
        }
    }
}

fn split_conversion_clause(s: &str) -> Option<(&str, &str)> {
    for sep in [" to ", " in ", " -> ", " => "] {
        if let Some((lhs, rhs)) = s.rsplit_once(sep) {
            let l = lhs.trim();
            let r = rhs.trim();
            if !l.is_empty() && !r.is_empty() {
                return Some((l, r));
            }
        }
    }
    None
}

fn split_trailing_unit(lhs: &str) -> Option<(&str, Unit)> {
    let trimmed = lhs.trim();
    if let Some((expr_part, unit_tok)) = trimmed.rsplit_once(' ') {
        if let Some(unit) = parse_unit(unit_tok) {
            if !expr_part.trim().is_empty() {
                return Some((expr_part.trim(), unit));
            }
        }
    }
    // Attached unit without space (e.g. `16px`, `100c`, `500ms`)
    let bytes = trimmed.as_bytes();
    let mut split_idx = bytes.len();
    while split_idx > 0 && bytes[split_idx - 1].is_ascii_alphabetic() {
        split_idx -= 1;
    }
    if split_idx > 0 && split_idx < bytes.len() {
        let expr_part = trimmed[..split_idx].trim();
        let unit_part = &trimmed[split_idx..];
        // Do not misparse scientific notation (`1e5`) or hex (`0xff`) as attached units!
        let lower_expr = expr_part.to_ascii_lowercase();
        if !lower_expr.starts_with("0x")
            && !lower_expr.starts_with("0b")
            && !lower_expr.starts_with("0o")
        {
            if let Some(unit) = parse_unit(unit_part) {
                return Some((expr_part, unit));
            }
        }
    }
    None
}

fn eval_standalone_expr(expr_src: &str) -> Option<(Value, bool, bool, bool)> {
    let tokens = tokenize(expr_src)?;
    let mut parser = Parser::new(tokens);
    let ast = parser.parse_all()?;
    let val = eval_expr(&ast)?;
    Some((
        val,
        parser.has_calc_action,
        parser.has_radix_literal,
        parser.has_bitwise_op,
    ))
}

fn format_multi_radix_suffix(n: i128) -> Option<String> {
    if !(0..=i128::from(u64::MAX)).contains(&n) {
        return None;
    }
    if n <= 0xFFFF {
        Some(format!("0x{n:x} / 0b{n:b}"))
    } else {
        Some(format!("0x{n:x} / 0o{n:o}"))
    }
}

/// クエリ文字列を数式・基数変換・単位換算として評価する。
/// アプリ検索と誤爆しうる単なる数値や識別子は `None` を返す。
pub fn evaluate_expression(query: &str) -> Option<CalcResult> {
    let normalized = normalize_query(query)?;
    let (has_leading_eq, body) = if let Some(rest) = normalized.strip_prefix('=') {
        let r = rest.trim();
        if r.is_empty() {
            return None;
        }
        (true, r)
    } else {
        (false, normalized.as_str())
    };

    if let Some((lhs_str, target_str)) = split_conversion_clause(body) {
        if let Some(radix_target) = parse_radix_target(target_str) {
            let (val, _, _, _) = eval_standalone_expr(lhs_str)?;
            let int_val = val.as_i128_exact()?;
            let formatted = match radix_target {
                RadixTarget::Hex => {
                    if int_val < 0 {
                        format!("-0x{:x}", int_val.unsigned_abs())
                    } else {
                        format!("0x{int_val:x}")
                    }
                }
                RadixTarget::Bin => {
                    if int_val < 0 {
                        format!("-0b{:b}", int_val.unsigned_abs())
                    } else {
                        format!("0b{int_val:b}")
                    }
                }
                RadixTarget::Oct => {
                    if int_val < 0 {
                        format!("-0o{:o}", int_val.unsigned_abs())
                    } else {
                        format!("0o{int_val:o}")
                    }
                }
                RadixTarget::Dec => int_val.to_string(),
            };
            let display_value = if radix_target == RadixTarget::Dec {
                insert_thousands_commas(&formatted)
            } else {
                formatted.clone()
            };
            return Some(CalcResult {
                display_value,
                raw_value: formatted.clone(),
                subtitle: format!("{body} → {formatted}"),
            });
        }

        if let Some(to_unit) = parse_unit(target_str) {
            let (expr_part, from_unit) = split_trailing_unit(lhs_str)?;
            let (val, _, _, _) = eval_standalone_expr(expr_part)?;
            let converted = convert_units(val.as_f64(), from_unit, to_unit)?;
            let (raw_num, disp_num) = format_float_raw_and_display(converted)?;
            let display_value = format!("{disp_num} {}", to_unit.symbol());
            return Some(CalcResult {
                subtitle: format!(
                    "{expr_part} {} → {display_value}",
                    from_unit.symbol()
                ),
                display_value,
                raw_value: raw_num,
            });
        }
    }

    let (val, has_calc_action, has_radix_literal, has_bitwise_op) = eval_standalone_expr(body)?;
    if !has_leading_eq && !has_calc_action && !has_radix_literal {
        return None;
    }

    let (raw_value, display_value) = format_value(val)?;
    let subtitle = if has_radix_literal || has_bitwise_op {
        if let Some(int_val) = val.as_i128_exact() {
            if let Some(radix_info) = format_multi_radix_suffix(int_val) {
                format!("{body} → {display_value} ({radix_info})")
            } else {
                format!("計算結果: {body}")
            }
        } else {
            format!("計算結果: {body}")
        }
    } else {
        format!("計算結果: {body}")
    };

    Some(CalcResult {
        display_value,
        raw_value,
        subtitle,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_precedence_fullwidth_and_percent() {
        assert_eq!(evaluate_expression("1 + 2 * 3").unwrap().raw_value, "7");
        assert_eq!(evaluate_expression("(1 + 2) * 3").unwrap().raw_value, "9");
        let p = evaluate_expression("2 ^ 10").unwrap();
        assert_eq!(p.raw_value, "1024");
        assert_eq!(p.display_value, "1,024");
        assert_eq!(evaluate_expression("0.1 + 0.2").unwrap().raw_value, "0.3");
        assert_eq!(
            evaluate_expression("１，０００ ＋ ２，５００ × ２").unwrap().raw_value,
            "6000"
        );
        assert_eq!(evaluate_expression("= 42").unwrap().raw_value, "42");
        assert_eq!(evaluate_expression("10 % 3").unwrap().raw_value, "1");
        assert_eq!(evaluate_expression("1980 + 10%").unwrap().raw_value, "2178");
        assert_eq!(evaluate_expression("1980 - 15%").unwrap().raw_value, "1683");
        assert_eq!(evaluate_expression("1980 * 10%").unwrap().raw_value, "198");
    }

    #[test]
    fn small_and_large_precision_and_functions() {
        let tiny = evaluate_expression("1 / 100000000000").unwrap();
        assert_eq!(tiny.raw_value, "1e-11");
        assert_ne!(tiny.raw_value, "0");

        let huge_float = evaluate_expression("1.5e10 * 1e10").unwrap();
        assert_eq!(huge_float.raw_value, "1.5e20");

        assert_eq!(evaluate_expression("sqrt(144)").unwrap().raw_value, "12");
        assert_eq!(evaluate_expression("log2(1024)").unwrap().raw_value, "10");
        assert_eq!(evaluate_expression("log10(1000)").unwrap().raw_value, "3");
        assert_eq!(evaluate_expression("abs(-42)").unwrap().raw_value, "42");
        assert_eq!(evaluate_expression("round(3.6)").unwrap().raw_value, "4");
        assert_eq!(evaluate_expression("floor(3.9)").unwrap().raw_value, "3");
        assert_eq!(evaluate_expression("ceil(3.1)").unwrap().raw_value, "4");
        assert!(evaluate_expression("= pi").unwrap().raw_value.starts_with("3.14159"));
        assert_eq!(evaluate_expression("ln(e)").unwrap().raw_value, "1");
    }

    #[test]
    fn radix_bitwise_and_multi_radix_subtitle() {
        let hex = evaluate_expression("0xff").unwrap();
        assert_eq!(hex.raw_value, "255");
        assert!(hex.subtitle.contains("0xff") && hex.subtitle.contains("0b11111111"));

        assert_eq!(evaluate_expression("0b1010").unwrap().raw_value, "10");
        assert_eq!(evaluate_expression("0o755").unwrap().raw_value, "493");
        assert_eq!(evaluate_expression("255 to hex").unwrap().raw_value, "0xff");
        assert_eq!(evaluate_expression("0xff to dec").unwrap().raw_value, "255");
        assert_eq!(evaluate_expression("42 to bin").unwrap().raw_value, "0b101010");
        assert_eq!(evaluate_expression("0xff & 0x0f").unwrap().raw_value, "15");
        assert_eq!(evaluate_expression("1 << 16").unwrap().raw_value, "65536");
        assert_eq!(evaluate_expression("0xff xor 0x0f").unwrap().raw_value, "240");
    }

    #[test]
    fn unit_conversions_including_time_and_japanese_connectors() {
        assert_eq!(evaluate_expression("1024 mb to gb").unwrap().raw_value, "1");
        assert_eq!(evaluate_expression("2 gb to mb").unwrap().raw_value, "2048");
        assert_eq!(evaluate_expression("16px to rem").unwrap().raw_value, "1");
        assert_eq!(evaluate_expression("16px を rem").unwrap().raw_value, "1");
        assert_eq!(evaluate_expression("1 inch to cm").unwrap().raw_value, "2.54");
        assert_eq!(evaluate_expression("100 c to f").unwrap().raw_value, "212");
        assert_eq!(evaluate_expression("100 c から f").unwrap().raw_value, "212");
        assert_eq!(evaluate_expression("212 f to c").unwrap().raw_value, "100");
        assert!(evaluate_expression("1 kg to lb").unwrap().raw_value.starts_with("2.2046"));
        assert_eq!(evaluate_expression("90 min to h").unwrap().raw_value, "1.5");
        assert_eq!(evaluate_expression("1500 ms を s").unwrap().raw_value, "1.5");
    }

    #[test]
    fn non_math_and_app_names_return_none() {
        for q in [
            "", "=", "42", "3.14", "1,000", "1e5", "pi", "e", "notepad", "7zip", "7-zip",
            "1 / 0", "10 kg to cm",
        ] {
            assert_eq!(evaluate_expression(q), None, "expected None for {q:?}");
        }
    }
}
