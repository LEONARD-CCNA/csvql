//! Writing the answer as a table, CSV or JSON.

use std::io::{self, Write};

use crate::query::Answer;
use crate::value::Value;

fn is_number(v: &Value) -> bool {
    matches!(v, Value::Int(_) | Value::Float(_))
}

/// A table for people. Long values are cut so that lines stay readable.
pub fn table(a: &Answer, w: &mut impl Write) -> io::Result<()> {
    const WIDEST: usize = 60;
    let clean = |s: String| {
        let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        if s.chars().count() > WIDEST { s.chars().take(WIDEST - 1).chain(['…']).collect() } else { s }
    };
    let head: Vec<String> = a.columns.iter().cloned().map(clean).collect();
    let rows: Vec<Vec<String>> =
        a.rows.iter().map(|r| r.iter().map(|v| if *v == Value::Null { String::new() } else { clean(v.to_string()) }).collect()).collect();
    let right: Vec<bool> =
        (0..head.len()).map(|i| a.rows.iter().any(|r| is_number(&r[i])) && a.rows.iter().all(|r| is_number(&r[i]) || r[i] == Value::Null)).collect();
    let widths: Vec<usize> = (0..head.len()).map(|i| rows.iter().chain([&head]).map(|r| r[i].chars().count()).max().unwrap_or(0)).collect();
    let mut line = |cells: &[String]| {
        let cells: Vec<String> = cells.iter().zip(&widths).zip(&right).map(|((c, w), r)| if *r { format!("{c:>w$}") } else { format!("{c:<w$}") }).collect();
        writeln!(w, "{}", cells.join("  ").trim_end())
    };
    line(&head)?;
    line(&widths.iter().map(|n| "─".repeat(*n)).collect::<Vec<_>>())?;
    rows.iter().try_for_each(|r| line(r))
}

pub fn csv(a: &Answer, w: &mut impl Write) -> io::Result<()> {
    let quote = |s: &str| {
        if s.contains([',', '"', '\n', '\r']) || s.trim() != s { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
    };
    let head: Vec<String> = a.columns.iter().map(|c| quote(c)).collect();
    writeln!(w, "{}", head.join(","))?;
    for r in &a.rows {
        // An empty text is written as "", to tell it from NULL.
        let cells: Vec<String> = r
            .iter()
            .map(|v| match v {
                Value::Null => String::new(),
                Value::Text(s) if s.is_empty() => "\"\"".into(),
                v => quote(&v.to_string()),
            })
            .collect();
        // A blank line would be skipped when read back.
        writeln!(w, "{}", if cells.len() == 1 && cells[0].is_empty() { "\"\"" } else { "" }.to_string() + &cells.join(","))?;
    }
    Ok(())
}

fn json_text(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out += "\\\"",
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c.is_control() => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

/// A JSON list with one object for each row.
pub fn json(a: &Answer, w: &mut impl Write) -> io::Result<()> {
    writeln!(w, "[")?;
    for (i, r) in a.rows.iter().enumerate() {
        let fields: Vec<String> = a
            .columns
            .iter()
            .zip(r)
            .map(|(c, v)| {
                let v = match v {
                    Value::Null => "null".to_string(),
                    Value::Text(s) => json_text(s),
                    v => v.to_string(),
                };
                format!("{}: {v}", json_text(c))
            })
            .collect();
        writeln!(w, "  {{{}}}{}", fields.join(", "), if i + 1 < a.rows.len() { "," } else { "" })?;
    }
    writeln!(w, "]")
}
