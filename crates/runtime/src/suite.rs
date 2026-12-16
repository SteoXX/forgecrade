//! Parser for the small JavaScript assertion subset that can justify test repair.

use std::ops::Range;

pub(crate) struct Row {
    pub(crate) input: String,
    pub(crate) expected: String,
    pub(crate) expected_span: Range<usize>,
}

struct Tokens<'a> {
    text: &'a str,
    position: usize,
}

fn js_space(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, position: 0 }
    }

    fn rest(&mut self) -> &'a str {
        let remaining = &self.text[self.position..];
        let trimmed = remaining.trim_start_matches(js_space);
        self.position += remaining.len() - trimmed.len();
        trimmed
    }

    fn take(&mut self, symbol: &str) -> bool {
        let Some(suffix) = self.rest().strip_prefix(symbol) else {
            return false;
        };
        let word = symbol.as_bytes().iter().all(u8::is_ascii_alphabetic);
        if word
            && suffix
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
        {
            return false;
        }
        self.position += symbol.len();
        true
    }

    fn need(&mut self, token: &str) -> Option<()> {
        self.take(token).then_some(())
    }

    fn literal(&mut self) -> Option<(String, Range<usize>)> {
        let mut chars = self.rest().char_indices();
        let start = self.position;
        let quote = chars.next()?.1;
        if quote != '\'' && quote != '"' {
            return None;
        }
        let mut result = String::new();
        while let Some((index, c)) = chars.next() {
            if c == quote {
                let end = start + index + 1;
                if self.text[start + 1..end - 1].encode_utf16().count() > 256 {
                    return None;
                }
                self.position = end;
                return Some((result, start..end));
            }
            result.push(match c {
                '\r' | '\n' => return None,
                '\\' => match chars.next()?.1 {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    _ => return None,
                },
                c => c,
            });
        }
        None
    }

    fn import(&mut self, name: &str, path: &str, named: bool) -> Option<()> {
        self.need("import")?;
        if named {
            self.need("{")?;
        }
        self.need(name)?;
        if named {
            self.need("}")?;
        }
        self.need("from")?;
        if self.literal()?.0 != path {
            return None;
        }
        self.take(";");
        Some(())
    }

    fn test_case(&mut self) -> Option<Row> {
        self.need("test")?;
        self.need("(")?;
        self.literal()?;
        self.need(",")?;
        self.need("(")?;
        self.need(")")?;
        self.need("=>")?;
        let block = self.take("{");
        let value = if block && self.take("const") {
            self.need("value")?;
            self.need("=")?;
            let value = self.literal()?.0;
            self.take(";");
            Some(value)
        } else {
            None
        };
        for token in ["assert", ".", "equal", "(", "format", "("] {
            self.need(token)?;
        }
        let input = match value {
            Some(value) => {
                self.need("value")?;
                value
            }
            None => self.literal()?.0,
        };
        self.need(")")?;
        self.need(",")?;
        let (expected, expected_span) = self.literal()?;
        self.need(")")?;
        if block {
            self.take(";");
            self.need("}")?;
        }
        self.need(")")?;
        self.take(";");
        Some(Row {
            input,
            expected,
            expected_span,
        })
    }
}

pub(crate) fn parse(text: &str, module: &str) -> Option<Vec<Row>> {
    if text.len() > 256 * 1024 {
        return None;
    }
    let mut tokens = Tokens::new(text);
    tokens.import("test", "node:test", false)?;
    tokens.import("assert", "node:assert/strict", false)?;
    tokens.import("format", &format!("./{module}"), true)?;
    let mut rows = Vec::new();
    while !tokens.rest().is_empty() {
        if rows.len() == 16 {
            return None;
        }
        rows.push(tokens.test_case()?);
    }
    (!rows.is_empty()).then_some(rows)
}

pub(crate) fn render_literal(text: &str) -> Option<String> {
    let quote = if !text.contains('"') {
        '"'
    } else if !text.contains('\'') {
        '\''
    } else {
        return None;
    };
    let mut literal = String::from(quote);
    for c in text.chars() {
        match c {
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            '\\' | '\0' | '\u{2028}' | '\u{2029}' => return None,
            c => literal.push(c),
        }
    }
    literal.push(quote);
    (literal.encode_utf16().count() <= 258).then_some(literal)
}
