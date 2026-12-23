//! Values, and how they compare and print.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

impl Value {
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Null => "NULL",
            Value::Bool(_) => "true or false",
            Value::Int(_) | Value::Float(_) => "a number",
            Value::Text(_) => "text",
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(n) => Some(*n as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    /// Compares two values of the same sort. `None` if either is NULL; an error if they
    /// can't be compared, such as a number with text.
    pub fn compare(&self, other: &Value) -> Result<Option<Ordering>, String> {
        Ok(Some(match (self, other) {
            (Value::Null, _) | (_, Value::Null) => return Ok(None),
            (Value::Int(a), Value::Int(b)) => a.cmp(b),
            (Value::Text(a), Value::Text(b)) => a.cmp(b),
            (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
            (a, b) => match (a.as_f64(), b.as_f64()) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                _ => return Err(format!("can't compare {} with {} ({a} and {b})", a.kind(), b.kind())),
            },
        }))
    }

    /// An order for any two values, for sorting: NULLs first, then truth values, numbers, text.
    pub fn sort_order(&self, other: &Value) -> Ordering {
        let rank = |v: &Value| match v {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Int(_) | Value::Float(_) => 2,
            Value::Text(_) => 3,
        };
        rank(self).cmp(&rank(other)).then_with(|| self.compare(other).ok().flatten().unwrap_or(Ordering::Equal))
    }
}

/// A value used to group, join or remove duplicates: 2 and 2.0 are the same, and so are two NULLs.
#[derive(Clone, Debug)]
pub struct Key(pub Value);

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.0.sort_order(&other.0) == Ordering::Equal
    }
}
impl Eq for Key {}
impl Hash for Key {
    fn hash<H: Hasher>(&self, h: &mut H) {
        match &self.0 {
            Value::Null => 0.hash(h),
            Value::Bool(b) => b.hash(h),
            Value::Int(n) => (*n as f64).to_bits().hash(h),
            Value::Float(f) => f.to_bits().hash(h),
            Value::Text(s) => s.hash(h),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("NULL"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(n) => write!(f, "{n}"),
            Value::Text(s) => f.write_str(s),
            Value::Float(x) => f.write_str(&float(*x)),
        }
    }
}

/// Prints 15 significant digits at most, so that 0.1 + 0.2 shows as 0.3.
fn float(x: f64) -> String {
    let y: f64 = format!("{x:.14e}").parse().unwrap_or(x);
    if y != 0.0 && !(1e-6..1e17).contains(&y.abs()) { format!("{y:e}") } else { format!("{y}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_print_cleanly() {
        for (x, want) in [(0.1 + 0.2, "0.3"), (1e3, "1000"), (2.5, "2.5"), (1.0 / 3.0, "0.333333333333333"), (1e-9, "1e-9"), (1e20, "1e20"), (0.0, "0")] {
            assert_eq!(float(x), want);
        }
    }

    #[test]
    fn comparing() {
        assert_eq!(Value::Int(2).compare(&Value::Float(2.0)), Ok(Some(Ordering::Equal)));
        assert_eq!(Value::Int(2).compare(&Value::Null), Ok(None));
        assert!(Value::Int(2).compare(&Value::Text("2".into())).is_err());
        assert_eq!(Key(Value::Int(2)), Key(Value::Float(2.0)));
        assert_ne!(Key(Value::Int(2)), Key(Value::Text("2".into())));
    }
}
