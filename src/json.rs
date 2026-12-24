//! A small JSON reader: the panel reads two documents — the provider's tool-call
//! chunks and the search reply — and for those a JSON crate is more surface than
//! the reading needs.
//!
//! Nothing read here is trusted: anything malformed is refused with `None`, and
//! nesting is bounded so a payload cannot exhaust the stack.

/// How deep a value may nest before the document is refused.
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    /// The value under `key`, when this is an object that has it.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => Some(*n as u64),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The string under `key`, when there is one.
    pub fn str_field(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }
}

/// Read one whole document. A trailing non-space character refuses it.
pub fn parse(text: &str) -> Option<Value> {
    let mut cur = Cursor { s: text };
    cur.space();
    let value = cur.value(0)?;
    cur.space();
    cur.s.is_empty().then_some(value)
}

struct Cursor<'a> {
    s: &'a str,
}

impl Cursor<'_> {
    fn space(&mut self) {
        self.s = self.s.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        match self.s.chars().next()? {
            '{' => self.object(depth),
            '[' => self.array(depth),
            '"' => self.string().map(Value::String),
            't' => self.literal("true", Value::Bool(true)),
            'f' => self.literal("false", Value::Bool(false)),
            'n' => self.literal("null", Value::Null),
            '-' | '0'..='9' => self.number(),
            _ => None,
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> Option<Value> {
        self.s = self.s.strip_prefix(word)?;
        Some(value)
    }

    fn array(&mut self, depth: usize) -> Option<Value> {
        self.s = self.s.strip_prefix('[')?;
        let mut items = Vec::new();
        self.space();
        if let Some(rest) = self.s.strip_prefix(']') {
            self.s = rest;
            return Some(Value::Array(items));
        }
        loop {
            self.space();
            items.push(self.value(depth + 1)?);
            self.space();
            if let Some(rest) = self.s.strip_prefix(',') {
                self.s = rest;
                continue;
            }
            if let Some(rest) = self.s.strip_prefix(']') {
                self.s = rest;
                return Some(Value::Array(items));
            }
            return None;
        }
    }

    fn object(&mut self, depth: usize) -> Option<Value> {
        self.s = self.s.strip_prefix('{')?;
        let mut items = Vec::new();
        self.space();
        if let Some(rest) = self.s.strip_prefix('}') {
            self.s = rest;
            return Some(Value::Object(items));
        }
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            self.s = self.s.strip_prefix(':')?;
            self.space();
            let value = self.value(depth + 1)?;
            items.push((key, value));
            self.space();
            if let Some(rest) = self.s.strip_prefix(',') {
                self.s = rest;
                continue;
            }
            if let Some(rest) = self.s.strip_prefix('}') {
                self.s = rest;
                return Some(Value::Object(items));
            }
            return None;
        }
    }

    fn string(&mut self) -> Option<String> {
        self.s = self.s.strip_prefix('"')?;
        let mut out = String::new();
        loop {
            let c = self.s.chars().next()?;
            match c {
                '"' => {
                    self.s = &self.s[1..];
                    return Some(out);
                }
                '\\' => {
                    self.s = &self.s[1..];
                    let esc = self.s.chars().next()?;
                    self.s = &self.s[esc.len_utf8()..];
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => out.push(self.unicode_escape()?),
                        _ => return None,
                    }
                }
                // A raw control character is not allowed inside a JSON string.
                c if (c as u32) < 0x20 => return None,
                c => {
                    out.push(c);
                    self.s = &self.s[c.len_utf8()..];
                }
            }
        }
    }

    /// The four hex digits after `\u`, or a surrogate pair's two escapes.
    fn unicode_escape(&mut self) -> Option<char> {
        let high = self.hex4()?;
        if (0xD800..0xDC00).contains(&high) {
            self.s = self.s.strip_prefix("\\u")?;
            let low = self.hex4()?;
            if !(0xDC00..0xE000).contains(&low) {
                return None;
            }
            let code = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
            char::from_u32(code)
        } else {
            char::from_u32(high)
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let head = self.s.get(..4)?;
        if !head.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(head, 16).ok()?;
        self.s = &self.s[4..];
        Some(value)
    }

    fn number(&mut self) -> Option<Value> {
        let bytes = self.s.as_bytes();
        let mut i = 0;
        if bytes.first() == Some(&b'-') {
            i += 1;
        }
        let digits = i;
        // A leading zero is the whole integer part: `01` is not a JSON number.
        if bytes.get(i) == Some(&b'0') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == digits {
            return None;
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == start {
                return None;
            }
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == start {
                return None;
            }
        }
        let (number, rest) = self.s.split_at(i);
        let value: f64 = number.parse().ok()?;
        self.s = rest;
        Some(Value::Number(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_holds_its_fields_at_any_depth() {
        let doc = parse(r#"{"a":{"b":[1,2,{"c":"x"}]},"d":true,"e":null}"#).expect("valid");
        assert_eq!(
            doc.get("a")
                .and_then(|a| a.get("b"))
                .and_then(Value::as_array)
                .map(<[Value]>::len),
            Some(3)
        );
        assert_eq!(
            doc.get("a")
                .and_then(|a| a.get("b"))
                .and_then(Value::as_array)
                .and_then(|b| b.get(2))
                .and_then(|o| o.str_field("c")),
            Some("x")
        );
        assert_eq!(doc.get("d"), Some(&Value::Bool(true)));
        assert_eq!(doc.get("e"), Some(&Value::Null));
    }

    #[test]
    fn strings_come_back_unescaped_including_a_surrogate_pair() {
        let doc = parse(r#"{"s":"q\"b\\n\u00e9\ud83d\ude00\n"}"#).expect("valid");
        assert_eq!(
            doc.str_field("s"),
            Some("q\"b\\n\u{e9}\u{1f600}\n".to_string().as_str())
        );
    }

    #[test]
    fn numbers_read_as_they_were_written() {
        assert_eq!(parse("0"), Some(Value::Number(0.0)));
        assert_eq!(parse("-12.5e1"), Some(Value::Number(-125.0)));
        assert_eq!(parse("3").and_then(|v| v.as_u64()), Some(3));
        assert_eq!(parse("3.5").and_then(|v| v.as_u64()), None);
    }

    #[test]
    fn malformed_documents_are_refused() {
        for bad in [
            "",
            "{",
            r#"{"a":}"#,
            r#"{"a":1,}"#,
            "[1,]",
            r#""unterminated"#,
            "01",
            r#""\ud800""#,
            "{\"a\":1} extra",
            "\"raw\nnewline\"",
        ] {
            assert_eq!(parse(bad), None, "refused: {bad}");
        }
    }

    #[test]
    fn nesting_past_the_limit_is_refused_not_overflowed() {
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 2), "]".repeat(MAX_DEPTH + 2));
        assert_eq!(parse(&deep), None);
        let fine = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(&fine).is_some());
    }
}
