//! Changes one part of a JSON file and leaves every other byte as it was. Many people have these files in a git
//! repo, where a new format of the whole file would hide the real change.
//!
//! `serde_json` can't do that, because it loses the white space. So [`Scan`] finds the position of each part in
//! the text, and [`Doc`] changes the text there.

use anyhow::{Result, bail};
use serde_json::Value;

/// The text of a JSON file. It is always a valid JSON object.
pub struct Doc {
    text: String,
}

/// Where a value is in the text. An object or an array also has `parts`.
#[derive(Debug, Clone)]
struct Span {
    start: usize,
    end: usize,
    parts: Vec<Part>,
}
/// A member of an object, or an item of an array.
#[derive(Debug, Clone)]
struct Part {
    key: Option<String>,
    start: usize,
    value: Span,
}

/// One step of a path into a document.
#[derive(Debug, Clone, Copy)]
pub enum At<'a> {
    Key(&'a str),
    Item(usize),
}

impl Doc {
    pub fn parse(text: &str) -> Result<Doc> {
        // Some editors on Windows put a byte order mark at the start. An empty file means no settings.
        let text = if text.trim_start_matches('\u{feff}').trim().is_empty() { "{}\n" } else { text };
        let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        if !v.is_object() {
            bail!("it is not a JSON object");
        }
        Ok(Doc { text: text.to_string() })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn value(&self) -> Value {
        serde_json::from_str(self.text.trim_start_matches('\u{feff}')).unwrap_or(Value::Null)
    }

    /// Where the value at `path` is.
    fn find(&self, path: &[At]) -> Option<Span> {
        let mut at = Scan { s: self.text.as_bytes(), i: 0 }.root();
        for step in path {
            at = match step {
                // If a key is there twice, the last one counts, as in most JSON parsers.
                At::Key(k) => at.parts.iter().rfind(|p| p.key.as_deref() == Some(k))?.value.clone(),
                At::Item(n) => at.parts.get(*n).filter(|p| p.key.is_none())?.value.clone(),
            };
        }
        Some(at)
    }

    /// Replace the value at `path`.
    pub fn replace(&mut self, path: &[At], value: &Value) {
        let Some(span) = self.find(path) else { return };
        let one_line =
            !self.text.contains('\n') || (!span.parts.is_empty() && !self.text[span.start..span.end].contains('\n'));
        let new = self.render(value, (!one_line).then(|| self.line_indent(span.start)));
        self.text.replace_range(span.start..span.end, &new);
    }

    /// Set a member of the object at `path`. A new member goes at the end.
    pub fn set(&mut self, path: &[At], key: &str, value: &Value) {
        let mut member = path.to_vec();
        member.push(At::Key(key));
        if self.find(&member).is_some() { self.replace(&member, value) } else { self.add(path, Some(key), value) }
    }

    /// Append to the array at `path`.
    pub fn push(&mut self, path: &[At], value: &Value) {
        self.add(path, None, value);
    }

    /// Add a part at the end of the object or array at `path`, in the style of the parts around it.
    fn add(&mut self, path: &[At], key: Option<&str>, value: &Value) {
        let Some(span) = self.find(path) else { return };
        let inside = &self.text[span.start..span.end];
        let tight =
            !inside.contains(": ") && !inside.contains(", ") && !inside.contains('\n') && !span.parts.is_empty();
        let key = key.map(|k| format!("{}:{}", Value::from(k), if tight { "" } else { " " })).unwrap_or_default();
        let Some(last) = span.parts.last() else {
            let new = if self.text.trim_end().contains('\n') || path.is_empty() {
                let outer = self.line_indent(span.start);
                let inner = format!("{outer}{}", self.unit());
                let nl = self.newline();
                format!("{nl}{inner}{key}{}{nl}{outer}", self.render(value, Some(inner.clone())))
            } else {
                format!("{key}{}", self.render(value, None))
            };
            self.text.replace_range(span.start + 1..span.end - 1, &new);
            return;
        };
        // Put the same white space before the new part as before the last one.
        let before = &self.text[..last.start];
        let gap = &before[before.trim_end().len()..];
        let new = match gap.rfind('\n') {
            Some(n) => {
                let indent = gap[n + 1..].to_string();
                format!(",{}{indent}{key}{}", self.newline(), self.render(value, Some(indent.clone())))
            }
            None => format!(",{}{key}{}", if tight { "" } else { " " }, self.render(value, None)),
        };
        self.text.insert_str(last.value.end, &new);
    }

    /// Remove the value at `path` and its comma.
    pub fn remove(&mut self, path: &[At]) {
        let Some((step, parent)) = path.split_last() else { return };
        let Some(span) = self.find(parent) else { return };
        let found = match step {
            At::Key(k) => span.parts.iter().rposition(|p| p.key.as_deref() == Some(k)),
            At::Item(n) => (*n < span.parts.len()).then_some(*n),
        };
        let Some(i) = found else { return };
        let range = match (i, span.parts.len()) {
            (_, 1) => span.start + 1..span.end - 1,
            (i, n) if i + 1 < n => span.parts[i].start..span.parts[i + 1].start,
            (i, _) => span.parts[i - 1].value.end..span.parts[i].value.end,
        };
        self.text.replace_range(range, "");
    }

    fn newline(&self) -> &'static str {
        if self.text.contains("\r\n") { "\r\n" } else { "\n" }
    }

    /// The white space at the start of the line that contains the position `at`.
    fn line_indent(&self, at: usize) -> String {
        let line = &self.text[self.text[..at].rfind('\n').map_or(0, |n| n + 1)..at];
        line.chars().take_while(|c| matches!(c, ' ' | '\t')).collect()
    }

    /// One level of indentation. The first indented line of the file shows it.
    fn unit(&self) -> String {
        self.text
            .lines()
            .skip(1)
            .map(|l| l.chars().take_while(|c| matches!(c, ' ' | '\t')).collect::<String>())
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| "  ".into())
    }

    /// `value` as text. With `indent`, this uses several lines, and each new line starts with `indent`.
    fn render(&self, value: &Value, indent: Option<String>) -> String {
        let Some(indent) = indent else { return value.to_string() };
        let unit = self.unit();
        let mut out = Vec::new();
        let style = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
        let mut to = serde_json::Serializer::with_formatter(&mut out, style);
        if serde::Serialize::serialize(value, &mut to).is_err() {
            return value.to_string();
        }
        String::from_utf8_lossy(&out).replace('\n', &format!("{}{indent}", self.newline()))
    }
}

/// Reads a text that is valid JSON and finds the position of each value.
struct Scan<'a> {
    s: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    fn root(mut self) -> Span {
        if self.s.starts_with("\u{feff}".as_bytes()) {
            self.i = 3;
        }
        self.space();
        self.value()
    }

    fn peek(&self) -> u8 {
        self.s.get(self.i).copied().unwrap_or(0)
    }

    fn space(&mut self) {
        while matches!(self.peek(), b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn string(&mut self) -> Option<String> {
        let start = self.i;
        self.i += 1;
        while self.i < self.s.len() && self.peek() != b'"' {
            self.i += if self.peek() == b'\\' { 2 } else { 1 };
        }
        self.i = (self.i + 1).min(self.s.len());
        serde_json::from_slice(&self.s[start..self.i]).ok()
    }

    fn value(&mut self) -> Span {
        let start = self.i;
        let mut parts = Vec::new();
        match self.peek() {
            open @ (b'{' | b'[') => {
                let close = if open == b'{' { b'}' } else { b']' };
                self.i += 1;
                self.space();
                while self.i < self.s.len() && self.peek() != close {
                    let from = self.i;
                    let mut key = None;
                    if open == b'{' {
                        key = Some(self.string().unwrap_or_default());
                        self.space();
                        self.i += 1; // the colon
                        self.space();
                    }
                    let value = self.value();
                    parts.push(Part { key, start: from, value });
                    self.space();
                    if self.peek() == b',' {
                        self.i += 1;
                        self.space();
                    }
                }
                self.i += 1;
            }
            b'"' => {
                self.string();
            }
            _ => {
                while self.i < self.s.len() && !matches!(self.peek(), b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
                {
                    self.i += 1;
                }
            }
        }
        Span { start, end: self.i.min(self.s.len()), parts }
    }
}

#[cfg(test)]
mod tests {
    use super::At::{Item, Key};
    use super::*;
    use serde_json::json;

    fn doc(s: &str) -> Doc {
        Doc::parse(s).unwrap()
    }

    #[test]
    fn adds_in_the_style_of_the_file_and_takes_it_out_again() {
        let styles = [
            "{\n  \"b\": 1,\n  \"a\": [1, 2,  3],\n  \"é\\\"\": {\"x\": \"}\"}\n}\n",
            "{\n\t\"b\": 1,\n\t\"a\": [\n\t\t1\n\t]\n}",
            "{\r\n    \"b\": 1,\r\n    \"a\": []\r\n}\r\n",
            "{\"b\":1,\"a\":[1,2]}",
            "{\"b\": 1, \"a\": [1, 2]}\n",
            "\u{feff}{\n  \"b\": 1, \"a\": [ 1 ]\n}\n",
        ];
        for s in styles {
            let mut d = doc(s);
            d.set(&[], "new", &json!({"k": [{"v": 1}], "e": []}));
            d.push(&[Key("a")], &json!({"n": null}));
            let v = d.value();
            assert_eq!(v["new"], json!({"k": [{"v": 1}], "e": []}), "{s:?}");
            assert_eq!(v["a"].as_array().unwrap().last().unwrap(), &json!({"n": null}), "{s:?}");
            assert_eq!(v["b"], 1);
            let n = v["a"].as_array().unwrap().len();
            d.remove(&[Key("a"), Item(n - 1)]);
            d.remove(&[Key("new")]);
            assert_eq!(d.text(), s);
        }
    }

    #[test]
    fn looks_hand_written() {
        let mut d = doc("{\n    \"a\": {\n        \"b\": []\n    }\n}\n");
        d.push(&[Key("a"), Key("b")], &json!({"c": 1}));
        d.set(&[Key("a")], "d", &json!([true]));
        assert_eq!(
            d.text(),
            "{\n    \"a\": {\n        \"b\": [\n            {\n                \"c\": 1\n            }\n        ],\n        \"d\": [\n            true\n        ]\n    }\n}\n"
        );
        let mut d = doc("");
        d.set(&[], "a", &json!({"b": 1}));
        assert_eq!(d.text(), "{\n  \"a\": {\n    \"b\": 1\n  }\n}\n");
        let mut d = doc("{\"a\":1}");
        d.set(&[], "b", &json!({"c": [1]}));
        assert_eq!(d.text(), "{\"a\":1,\"b\":{\"c\":[1]}}");
    }

    #[test]
    fn replaces_and_removes_in_the_middle() {
        let mut d = doc("{\n  \"a\": 1,\n  \"b\": {\"x\": 1},\n  \"c\": [1, \"]\", {}]\n}");
        d.replace(&[Key("b"), Key("x")], &json!("y"));
        d.replace(&[Key("c"), Item(1)], &json!(7));
        d.remove(&[Key("c"), Item(0)]);
        assert_eq!(d.text(), "{\n  \"a\": 1,\n  \"b\": {\"x\": \"y\"},\n  \"c\": [7, {}]\n}");
        d.remove(&[Key("a")]);
        d.remove(&[Key("nothing")]);
        d.remove(&[Key("b"), Key("x")]);
        assert_eq!(d.text(), "{\n  \"b\": {},\n  \"c\": [7, {}]\n}");
    }

    #[test]
    fn the_last_of_two_equal_keys_counts() {
        let mut d = doc("{\"a\": 1, \"a\": 2}");
        d.replace(&[Key("a")], &json!(3));
        assert_eq!(d.text(), "{\"a\": 1, \"a\": 3}");
    }

    #[test]
    fn refuses_what_is_not_an_object() {
        for bad in ["[]", "{", "{\"a\": 1,}", "// x\n{}", "nope"] {
            assert!(Doc::parse(bad).is_err(), "{bad}");
        }
    }
}
