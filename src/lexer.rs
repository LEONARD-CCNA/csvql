//! Splits a query into words, numbers, strings and symbols.

use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// A plain word: a keyword or a name.
    Word(String),
    /// A name in "double quotes" or `backticks`, never a keyword.
    Name(String),
    Text(String),
    Int(i64),
    Float(f64),
    Symbol(&'static str),
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spanned {
    pub token: Token,
    pub span: (usize, usize),
}

const SYMBOLS: [&str; 18] = ["<=", ">=", "<>", "!=", "||", "==", "(", ")", ",", ".", "*", "+", "-", "/", "%", "=", "<", ">"];

pub fn lex(sql: &str) -> Result<Vec<Spanned>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(c) = sql[i..].chars().next() {
        let from = i;
        let rest = &sql[i..];
        let token = if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        } else if rest.starts_with("--") {
            i += rest.find('\n').unwrap_or(rest.len());
            continue;
        } else if c == ';' && rest[1..].trim().is_empty() {
            break;
        } else if c.is_alphabetic() || c == '_' {
            i += rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
            Token::Word(sql[from..i].to_string())
        } else if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
            let b = rest.as_bytes();
            let mut n = 0;
            while n < b.len() && (b[n].is_ascii_digit() || b[n] == b'.' || (matches!(b[n], b'e' | b'E') && b.get(n + 1).is_some_and(u8::is_ascii_digit))) {
                n += 1;
            }
            i += n;
            let s = &sql[from..i];
            match (s.parse(), s.parse()) {
                (Ok(int), _) => Token::Int(int),
                (_, Ok(float)) => Token::Float(float),
                _ => return Err(Error::at(format!("{s} is not a number"), (from, i))),
            }
        } else if matches!(c, '\'' | '"' | '`') {
            let mut text = String::new();
            i += 1;
            loop {
                let Some(end) = sql[i..].find(c) else {
                    let hint = if c == '\'' { "this text has no closing quote" } else { "this name has no closing quote" };
                    return Err(Error::at(hint, (from, from + 1)));
                };
                text.push_str(&sql[i..i + end]);
                i += end + 1;
                if !sql[i..].starts_with(c) {
                    break;
                }
                text.push(c);
                i += 1;
            }
            if c == '\'' { Token::Text(text) } else { Token::Name(text) }
        } else if let Some(s) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            i += s.len();
            Token::Symbol(match *s {
                "!=" => "<>",
                "==" => "=",
                s => s,
            })
        } else {
            return Err(Error::at(format!("{c:?} doesn't belong in a query"), (from, from + c.len_utf8())));
        };
        out.push(Spanned { token, span: (from, i) });
    }
    out.push(Spanned { token: Token::End, span: (sql.trim_end().len(), sql.trim_end().len()) });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let got: Vec<Token> = lex("a.\"b c\"!=1.5e3 -- note\n||'it''s' 12;").unwrap().into_iter().map(|s| s.token).collect();
        use Token::*;
        assert_eq!(got, [Word("a".into()), Symbol("."), Name("b c".into()), Symbol("<>"), Float(1500.0), Symbol("||"), Text("it's".into()), Int(12), End]);
    }

    #[test]
    fn mistakes() {
        for (s, at) in [("a 'b", 2), ("1.2.3", 0), ("a # b", 2), ("a; b", 1)] {
            assert_eq!(lex(s).unwrap_err().at.unwrap().0, at, "{s}");
        }
    }
}
