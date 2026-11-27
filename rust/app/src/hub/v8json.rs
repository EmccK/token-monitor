//! A `JSON.parse` clone: the grammar plus V8's exact error messages. Positions
//! are UTF-16 code unit offsets, matching V8's reporting.

use serde_json::{Map, Value};

/// Parse like `JSON.parse(text)`: numbers become f64-semantic values (integers
/// past 2^53 round, overflow becomes the `$num` Infinity marker), object keys
/// land in V8 order (canonical array-index keys numerically first).
pub fn parse(text: &str) -> Result<Value, String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut parser = Parser {
        units: &units,
        pos: 0,
    };
    parser.skip_whitespace();
    let value = parser.parse_value(true)?;
    parser.skip_whitespace();
    if parser.pos < parser.units.len() {
        return Err(
            parser.trailing_error("Unexpected non-whitespace character after JSON", parser.pos)
        );
    }
    Ok(value)
}

struct Parser<'a> {
    units: &'a [u16],
    pos: usize,
}

fn is_ws(unit: u16) -> bool {
    matches!(unit, 0x20 | 0x09 | 0x0A | 0x0D)
}

impl<'a> Parser<'a> {
    fn skip_whitespace(&mut self) {
        while self.pos < self.units.len() && is_ws(self.units[self.pos]) {
            self.pos += 1;
        }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.units.len()
    }

    fn peek(&self) -> Option<u16> {
        self.units.get(self.pos).copied()
    }

    /// `<message> in JSON at position <pos> (line <l> column <c>)` — most V8
    /// JSON errors; the trailing-content error is the exception, see parse().
    fn position_error(&self, message: &str, pos: usize) -> String {
        let (line, column) = self.line_column(pos);
        format!("{message} in JSON at position {pos} (line {line} column {column})")
    }

    /// `<message> at position <pos> (line <l> column <c>)` — V8 formats the
    /// trailing-content error without the `in JSON` the other errors carry.
    fn trailing_error(&self, message: &str, pos: usize) -> String {
        let (line, column) = self.line_column(pos);
        format!("{message} at position {pos} (line {line} column {column})")
    }

    fn line_column(&self, pos: usize) -> (usize, usize) {
        let mut line = 1usize;
        let mut line_start = 0usize;
        for (index, unit) in self.units.iter().enumerate().take(pos) {
            if *unit == 0x0A {
                line += 1;
                line_start = index + 1;
            }
        }
        (line, pos - line_start + 1)
    }

    fn end_of_input<T>(&self) -> Result<T, String> {
        Err(String::from("Unexpected end of JSON input"))
    }

    /// `Unexpected token '<c>', "<snippet>"[...] is not valid JSON` — the
    /// snippet is the full input up to 20 UTF-16 units, else a window of the
    /// ten units before and after the offending character.
    fn token_error(&self, pos: usize) -> String {
        let full_len = self.units.len();
        let snippet: String = if full_len <= 20 {
            String::from_utf16_lossy(self.units)
        } else {
            let start = pos.saturating_sub(10);
            let end = (pos + 10).min(full_len);
            String::from_utf16_lossy(&self.units[start..end])
        };
        let ellipsis = if full_len > 20 { "..." } else { "" };
        let offending = self.units.get(pos).copied().unwrap_or(0);
        // The exact words undefined/NaN/Infinity report no token at all.
        let rest: String = String::from_utf16_lossy(&self.units[pos..]);
        if pos == 0
            || rest.starts_with("undefined")
            || rest.starts_with("NaN")
            || rest.starts_with("Infinity")
        {
            // Only the whole word forms drop the token part; verified inputs
            // are exactly `undefined`, `NaN`, `Infinity` at the value position.
            if rest == "undefined" || rest == "NaN" || rest == "Infinity" {
                return format!("\"{snippet}\"{ellipsis} is not valid JSON");
            }
        }
        let token = char::from_u32(u32::from(offending))
            .map(|c| c.to_string())
            .unwrap_or_else(|| String::from("\u{FFFD}"));
        format!("Unexpected token '{token}', \"{snippet}\"{ellipsis} is not valid JSON")
    }

    fn parse_value(&mut self, top: bool) -> Result<Value, String> {
        let _ = top;
        let Some(unit) = self.peek() else {
            return self.end_of_input();
        };
        match unit {
            123 => self.parse_object(),
            91 => self.parse_array(),
            34 => self.parse_string().map(Value::String),
            116 => self.parse_literal("true", Value::Bool(true)),
            102 => self.parse_literal("false", Value::Bool(false)),
            110 => self.parse_literal("null", Value::Null),
            45 | 48..=57 => self.parse_number(),
            _ => Err(self.token_error(self.pos)),
        }
    }

    fn parse_literal(&mut self, word: &str, value: Value) -> Result<Value, String> {
        for (offset, expected) in word.encode_utf16().enumerate() {
            match self.units.get(self.pos + offset) {
                None => return self.end_of_input(),
                Some(&found) if found == expected => {}
                Some(_) => return Err(self.token_error(self.pos + offset)),
            }
        }
        self.pos += word.len();
        Ok(value)
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.pos += 1; // consume '{'
        let mut entries: Vec<(String, Value)> = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(125) {
            self.pos += 1;
            return Ok(object_in_v8_order(entries));
        }
        // First key expectation reports "'}' or property name"; after a comma
        // it is the double-quoted-only variant. Both fire even at EOF.
        let mut first_key = true;
        loop {
            self.skip_whitespace();
            if self.peek() != Some(34) {
                let message = if first_key {
                    "Expected property name or '}'"
                } else {
                    "Expected double-quoted property name"
                };
                return Err(self.position_error(message, self.pos));
            }
            first_key = false;
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.peek() != Some(58) {
                if self.at_end() {
                    return self.end_of_input();
                }
                return Err(self.position_error("Expected ':' after property name", self.pos));
            }
            self.pos += 1;
            self.skip_whitespace();
            let value = self.parse_value(false)?;
            entries.push((key, value));
            self.skip_whitespace();
            match self.peek() {
                Some(44) => {
                    self.pos += 1;
                }
                Some(125) => {
                    self.pos += 1;
                    return Ok(object_in_v8_order(entries));
                }
                _ => {
                    return Err(
                        self.position_error("Expected ',' or '}' after property value", self.pos)
                    );
                }
            }
        }
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.pos += 1; // consume '['
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(93) {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_whitespace();
            // In the expect-value state a stray ']' (or anything else that is
            // not a value start) is a token error; EOF is end-of-input.
            let value = self.parse_value(false)?;
            items.push(value);
            self.skip_whitespace();
            match self.peek() {
                Some(44) => {
                    self.pos += 1;
                }
                Some(93) => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => {
                    return Err(
                        self.position_error("Expected ',' or ']' after array element", self.pos)
                    );
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // consume opening quote
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(unit) = self.peek() else {
                return Err(self.position_error("Unterminated string", self.units.len()));
            };
            match unit {
                34 => {
                    self.pos += 1;
                    return Ok(String::from_utf16_lossy(&out));
                }
                92 => {
                    self.pos += 1;
                    let Some(escape) = self.peek() else {
                        return Err(self.position_error("Unterminated string", self.units.len()));
                    };
                    match escape {
                        34 => out.push(34),
                        92 => out.push(92),
                        47 => out.push(47),
                        98 => out.push(0x08),
                        102 => out.push(0x0C),
                        110 => out.push(0x0A),
                        114 => out.push(0x0D),
                        116 => out.push(0x09),
                        117 => {
                            let mut value = 0u16;
                            for digit_index in 1..=4 {
                                let Some(hex) = self.units.get(self.pos + digit_index) else {
                                    return Err(
                                        self.position_error("Bad Unicode escape", self.units.len())
                                    );
                                };
                                let Some(nibble) = hex_digit(*hex) else {
                                    return Err(self.position_error(
                                        "Bad Unicode escape",
                                        self.pos + digit_index,
                                    ));
                                };
                                value = value * 16 + nibble;
                            }
                            self.pos += 4;
                            out.push(value);
                        }
                        _ => {
                            // The offending escape character position.
                            return Err(self.position_error("Bad escaped character", self.pos));
                        }
                    }
                    self.pos += 1;
                }
                0x0000..=0x001F => {
                    return Err(
                        self.position_error("Bad control character in string literal", self.pos)
                    );
                }
                _ => {
                    out.push(unit);
                    self.pos += 1;
                }
            }
        }
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some(45) {
            self.pos += 1;
            match self.peek() {
                Some(48..=57) => {}
                Some(_) => {
                    return Err(self.position_error("No number after minus sign", self.pos));
                }
                None => return self.end_of_input(),
            }
        }
        // Integer part: 0 alone, or [1-9] digits.
        match self.peek() {
            Some(48) => {
                self.pos += 1;
                if matches!(self.peek(), Some(48..=57)) {
                    return Err(self.position_error("Unexpected number", self.pos));
                }
            }
            Some(49..=57) => {
                while matches!(self.peek(), Some(48..=57)) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.token_error(self.pos)),
        }
        if self.peek() == Some(46) {
            self.pos += 1;
            if !matches!(self.peek(), Some(48..=57)) {
                if self.at_end() {
                    return Err(self.position_error("Unterminated fractional number", self.pos));
                }
                return Err(self.position_error("Unterminated fractional number", self.pos));
            }
            while matches!(self.peek(), Some(48..=57)) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(101) | Some(69)) {
            self.pos += 1;
            if matches!(self.peek(), Some(43) | Some(45)) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(48..=57)) {
                return Err(self.position_error("Exponent part is missing a number", self.pos));
            }
            while matches!(self.peek(), Some(48..=57)) {
                self.pos += 1;
            }
        }
        let literal: String = String::from_utf16_lossy(&self.units[start..self.pos]);
        Ok(number_value(&literal))
    }
}

fn hex_digit(unit: u16) -> Option<u16> {
    match unit {
        48..=57 => Some(unit - u16::from(b'0')),
        97..=102 => Some(unit - u16::from(b'a') + 10),
        65..=70 => Some(unit - u16::from(b'A') + 10),
        _ => None,
    }
}

/// A JSON number literal as a wire value with f64 semantics: integral values
/// inside the exact range become integers, the rest floats, non-finite results
/// the `$num` marker.
fn number_value(literal: &str) -> Value {
    let parsed: f64 = literal.parse().unwrap_or(f64::NAN);
    if parsed.is_nan() {
        return serde_json::json!({ "$num": "NaN" });
    }
    if parsed.is_infinite() {
        return serde_json::json!({ "$num": if parsed > 0.0 { "Infinity" } else { "-Infinity" } });
    }
    if parsed == 0.0 && parsed.is_sign_negative() {
        return Value::from(-0.0f64);
    }
    if parsed.fract() == 0.0 && parsed.abs() < 9_007_199_254_740_992.0 {
        return Value::from(parsed as i64);
    }
    Value::from(parsed)
}

/// Insert keys in V8 order: canonical array-index keys numerically first.
fn object_in_v8_order(entries: Vec<(String, Value)>) -> Value {
    let mut map = Map::new();
    let mut keyed: Vec<(String, Value)> = Vec::new();
    // Later duplicate keys overwrite the value but keep the first position.
    for (key, value) in entries {
        if let Some(existing) = keyed.iter_mut().find(|(k, _)| *k == key) {
            existing.1 = value;
        } else {
            keyed.push((key, value));
        }
    }
    for key in jssemantics::key_order(keyed.iter().map(|(k, _)| k.clone())) {
        let (_, value) = keyed.iter().find(|(k, _)| *k == key).expect("keyed");
        map.insert(key, value.clone());
    }
    Value::Object(map)
}
