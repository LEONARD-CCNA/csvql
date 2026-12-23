//! Reading CSV, with quotes, line breaks inside quotes and any one-byte separator.

use std::collections::HashSet;

use crate::value::Value;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Text,
}

/// A file in memory. Every row has as many values as there are columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    pub kinds: Vec<Kind>,
    pub rows: Vec<Vec<Value>>,
}

/// A field, and whether it was in quotes.
type Field = (String, bool);

/// Splits text into rows of fields, each with the line it starts on. Errors give the
/// line that's wrong.
fn split(text: &str, sep: u8) -> Result<Vec<(usize, Vec<Field>)>> {
    let b = text.as_bytes();
    let (mut rows, mut row) = (Vec::new(), Vec::new());
    let (mut i, mut line, mut row_line) = (0, 1, 1);
    while i < b.len() {
        let (field, quoted);
        if b[i] == b'"' {
            let (opened, mut out) = (line, String::new());
            i += 1;
            loop {
                let from = i;
                while i < b.len() && b[i] != b'"' {
                    line += usize::from(b[i] == b'\n');
                    i += 1;
                }
                if i >= b.len() {
                    return Err(Error::new(format!("line {opened}: a quoted value never ends")));
                }
                out.push_str(&text[from..i]);
                i += 1;
                if b.get(i) != Some(&b'"') {
                    break;
                }
                out.push('"'); // two quotes in a row stand for one
                i += 1;
            }
            if i < b.len() && b[i] != sep && b[i] != b'\n' && b[i] != b'\r' {
                return Err(Error::new(format!("line {line}: something follows a closing quote; write a quote inside a value as \"\"")));
            }
            (field, quoted) = (out, true);
        } else {
            let from = i;
            while i < b.len() && b[i] != sep && b[i] != b'\n' && b[i] != b'\r' {
                i += 1;
            }
            (field, quoted) = (text[from..i].to_string(), false);
        }
        row.push((field, quoted));
        if i < b.len() && b[i] == sep {
            i += 1;
            if i == b.len() || b[i] == b'\n' || b[i] == b'\r' {
                row.push((String::new(), false)); // the line ends with an empty value
            } else {
                continue;
            }
        }
        if b.get(i) == Some(&b'\r') {
            i += 1;
        }
        if b.get(i) == Some(&b'\n') {
            i += 1;
        }
        line += 1;
        if row.len() > 1 || row[0].1 || !row[0].0.is_empty() {
            rows.push((row_line, std::mem::take(&mut row)));
        }
        row.clear();
        row_line = line;
    }
    Ok(rows)
}

/// The separator that appears most in the first line, outside quotes.
fn guess_separator(text: &str) -> u8 {
    let mut counts = [(b',', 0), (b';', 0), (b'\t', 0), (b'|', 0)];
    let mut quoted = false;
    for c in text.bytes().take_while(|c| *c != b'\n') {
        quoted ^= c == b'"';
        if !quoted && let Some(x) = counts.iter_mut().find(|x| x.0 == c) {
            x.1 += 1;
        }
    }
    // max_by_key takes the last of equals, so look from the back to prefer a comma.
    counts.iter().rev().max_by_key(|x| x.1).map_or(b',', |x| x.0)
}

/// Reads a number as a person would write it in a column of numbers. "0713" stays
/// text: it's a phone number or a code, and dropping its zero would spoil it.
fn number(s: &str) -> Option<Value> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty()
        || !digits.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'-' | b'+'))
        || !digits.as_bytes()[0].is_ascii_digit()
    {
        return None;
    }
    if digits.len() > 1 && digits.starts_with('0') && digits.as_bytes()[1].is_ascii_digit() {
        return None;
    }
    if digits.bytes().all(|c| c.is_ascii_digit()) {
        // A whole number too big for 64 bits is an id, not a quantity.
        return s.parse().ok().map(Value::Int);
    }
    s.parse().ok().filter(|f: &f64| f.is_finite()).map(Value::Float)
}

/// Turns CSV text into a table. The first row names the columns. A column is numeric if
/// every value in it is; empty values are NULL.
pub fn read(text: &str, separator: Option<u8>) -> Result<Table> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let sep = separator.unwrap_or_else(|| guess_separator(text));
    let mut rows = split(text, sep)?.into_iter();
    let Some((_, head)) = rows.next() else { return Err(Error::new("the file is empty")) };
    let mut columns = Vec::with_capacity(head.len());
    let mut seen = HashSet::new();
    for (i, (name, _)) in head.into_iter().enumerate() {
        let base = if name.trim().is_empty() { format!("column{}", i + 1) } else { name.trim().to_string() };
        let (mut unique, mut n) = (base.clone(), 2);
        while !seen.insert(unique.to_lowercase()) {
            unique = format!("{base}_{n}");
            n += 1;
        }
        columns.push(unique);
    }
    let mut kinds = vec![None; columns.len()];
    let mut raw = Vec::new();
    for (line, row) in rows {
        if row.len() != columns.len() {
            return Err(Error::new(format!("line {line} has {} values, but there are {} columns", row.len(), columns.len())));
        }
        for (kind, (field, _)) in kinds.iter_mut().zip(&row) {
            if field.is_empty() || *kind == Some(Kind::Text) {
                continue;
            }
            *kind = Some(match (number(field.trim()), *kind) {
                (Some(Value::Int(_)), None | Some(Kind::Int)) => Kind::Int,
                (Some(_), _) => Kind::Float,
                (None, _) => Kind::Text,
            });
        }
        raw.push(row);
    }
    let kinds: Vec<Kind> = kinds.into_iter().map(|k| k.unwrap_or(Kind::Text)).collect();
    let rows = raw
        .into_iter()
        .map(|row| {
            row.into_iter()
                .zip(&kinds)
                .map(|((f, quoted), kind)| match kind {
                    _ if f.is_empty() && !quoted => Value::Null,
                    Kind::Text => Value::Text(f),
                    Kind::Int => number(f.trim()).unwrap_or(Value::Null),
                    Kind::Float => match number(f.trim()) {
                        Some(Value::Int(n)) => Value::Float(n as f64),
                        v => v.unwrap_or(Value::Null),
                    },
                })
                .collect()
        })
        .collect();
    Ok(Table { columns, kinds, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn quotes_and_line_ends() {
        let x = read("name,note\r\n\"Otieno, Achieng\",\"said \"\"hi\"\"\r\ntwice\"\r\nBrian,\r\n\r\n\"\",x", None).unwrap();
        assert_eq!(x.rows, [vec![t("Otieno, Achieng"), t("said \"hi\"\r\ntwice")], vec![t("Brian"), Value::Null], vec![t(""), t("x")]]);
    }

    #[test]
    fn kinds() {
        let x = read("i,f,phone,mixed,blank,big\n1,1.5,0713,1,,99999999999999999999\n-2,3,0722,x,,1\n,1e3,,2,,2\n", None).unwrap();
        assert_eq!(x.kinds, [Kind::Int, Kind::Float, Kind::Text, Kind::Text, Kind::Text, Kind::Text]);
        assert_eq!(x.rows[1], [Value::Int(-2), Value::Float(3.0), t("0722"), t("x"), Value::Null, t("1")]);
        for s in ["", "-", ".5", "1.2.3", "nan", "inf", "0x10", "1,000", "007", "+1"] {
            assert_eq!(number(s), None, "{s}");
        }
        assert_eq!((number("0"), number("0.5"), number("-0.25")), (Some(Value::Int(0)), Some(Value::Float(0.5)), Some(Value::Float(-0.25))));
    }

    #[test]
    fn column_names() {
        assert_eq!(read("\u{feff}a, A,,a\n", None).unwrap().columns, ["a", "A_2", "column3", "a_3"]);
    }

    #[test]
    fn separators() {
        assert_eq!(read("a;b,c;d\n1;2;3", None).unwrap().columns, ["a", "b,c", "d"]);
        assert_eq!(read("\"a,b\"\tc\n1\t2", None).unwrap().columns, ["a,b", "c"]);
        assert_eq!(read("only\n1\n", None).unwrap().rows.len(), 1);
    }

    #[test]
    fn mistakes_name_the_line() {
        for (s, want) in [
            ("a,b\n1,2\n3\n", "line 3 has 1 values"),
            ("a\n\"x\ny\n", "line 2: a quoted value never ends"),
            ("a\n\"x\"y\n", "line 2: something follows"),
            ("", "empty"),
        ] {
            let e = read(s, None).unwrap_err().message;
            assert!(e.contains(want), "{e}");
        }
        // Line numbers count line breaks inside quotes.
        assert!(read("a,b\n\"x\ny\",1\n2\n", None).unwrap_err().message.contains("line 4 has 1"));
    }
}
