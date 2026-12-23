//! Working out expressions. Names have already been turned into positions by then.

use std::cmp::Ordering;

use crate::parser::{Aggregate, Op, Span};
use crate::value::Value;
use crate::{Error, Result};

/// An expression ready to run on a row.
#[derive(Clone, Debug)]
pub enum Plan {
    Literal(Value),
    Column(usize),
    Negate(Box<Plan>, Span),
    Not(Box<Plan>, Span),
    Binary(Op, Box<Plan>, Box<Plan>, Span),
    IsNull(Box<Plan>, bool),
    Like(Box<Plan>, Box<Plan>, bool, Span),
    In(Box<Plan>, Vec<Plan>, bool, Span),
    Case { operand: Option<Box<Plan>>, arms: Vec<(Plan, Plan)>, otherwise: Option<Box<Plan>>, span: Span },
    Call(Function, Vec<Plan>, Span),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    Lower,
    Upper,
    Trim,
    Length,
    Substr,
    Replace,
    Round,
    Abs,
    Coalesce,
    NullIf,
    Int,
    Float,
    Text,
}

impl Function {
    /// Looks a function up, checking how many values it's given.
    pub fn find(name: &str, args: usize) -> std::result::Result<Function, String> {
        let (f, least, most) = match name {
            "LOWER" => (Function::Lower, 1, 1),
            "UPPER" => (Function::Upper, 1, 1),
            "TRIM" => (Function::Trim, 1, 1),
            "LENGTH" | "LEN" => (Function::Length, 1, 1),
            "SUBSTR" | "SUBSTRING" => (Function::Substr, 2, 3),
            "REPLACE" => (Function::Replace, 3, 3),
            "ROUND" => (Function::Round, 1, 2),
            "ABS" => (Function::Abs, 1, 1),
            "COALESCE" => (Function::Coalesce, 1, usize::MAX),
            "NULLIF" => (Function::NullIf, 2, 2),
            "INT" => (Function::Int, 1, 1),
            "FLOAT" => (Function::Float, 1, 1),
            "TEXT" => (Function::Text, 1, 1),
            _ => return Err(format!("there's no function called {name}")),
        };
        if args < least || args > most {
            let wants = if least == most { least.to_string() } else { format!("{least} to {most}") };
            return Err(format!("{name} takes {wants} value{}, not {args}", if most == 1 { "" } else { "s" }));
        }
        Ok(f)
    }
}

fn wrong(msg: String, span: Span) -> Error {
    Error::at(msg, span)
}

/// The truth of a value: `None` for NULL, which is neither true nor false.
pub fn truth(v: &Value, span: Span) -> Result<Option<bool>> {
    match v {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(*b)),
        v => Err(wrong(format!("this should be true or false, but it's {} ({v})", v.kind()), span)),
    }
}

fn logic(v: Option<bool>) -> Value {
    v.map_or(Value::Null, Value::Bool)
}

impl Plan {
    pub fn eval(&self, row: &[Value]) -> Result<Value> {
        Ok(match self {
            Plan::Literal(v) => v.clone(),
            Plan::Column(i) => row[*i].clone(),
            Plan::Negate(e, span) => match e.eval(row)? {
                Value::Null => Value::Null,
                Value::Int(n) => n.checked_neg().map(Value::Int).ok_or_else(|| wrong("the result is too large".into(), *span))?,
                Value::Float(f) => Value::Float(-f),
                v => return Err(wrong(format!("can't negate {} ({v})", v.kind()), *span)),
            },
            Plan::Not(e, span) => logic(truth(&e.eval(row)?, *span)?.map(|b| !b)),
            Plan::Binary(op @ (Op::And | Op::Or), a, b, span) => {
                // FALSE AND NULL is false, and TRUE OR NULL is true, whatever the NULL stands for.
                let decides = *op == Op::Or;
                let x = truth(&a.eval(row)?, *span)?;
                if x == Some(decides) {
                    return Ok(Value::Bool(decides));
                }
                match (x, truth(&b.eval(row)?, *span)?) {
                    (_, Some(y)) if y == decides => Value::Bool(decides),
                    (None, _) | (_, None) => Value::Null,
                    _ => Value::Bool(!decides),
                }
            }
            Plan::Binary(op, a, b, span) => binary(*op, a.eval(row)?, b.eval(row)?, *span)?,
            Plan::IsNull(e, not) => Value::Bool((e.eval(row)? == Value::Null) != *not),
            Plan::Like(e, p, not, span) => match (e.eval(row)?, p.eval(row)?) {
                (Value::Null, _) | (_, Value::Null) => Value::Null,
                (Value::Text(s), Value::Text(p)) => Value::Bool(like(&s, &p) != *not),
                (a, b) => return Err(wrong(format!("LIKE works on text, not {} ({a})", if matches!(a, Value::Text(_)) { b.kind() } else { a.kind() }), *span)),
            },
            Plan::In(e, list, not, span) => {
                let v = e.eval(row)?;
                let mut unknown = false;
                for x in list {
                    match v.compare(&x.eval(row)?).map_err(|m| wrong(m, *span))? {
                        Some(Ordering::Equal) => return Ok(Value::Bool(!*not)),
                        None => unknown = true,
                        _ => {}
                    }
                }
                if unknown { Value::Null } else { Value::Bool(*not) }
            }
            Plan::Case { operand, arms, otherwise, span } => {
                let of = operand.as_ref().map(|o| o.eval(row)).transpose()?;
                for (when, then) in arms {
                    let w = when.eval(row)?;
                    let hit = match &of {
                        Some(v) => v.compare(&w).map_err(|m| wrong(m, *span))? == Some(Ordering::Equal),
                        None => truth(&w, *span)? == Some(true),
                    };
                    if hit {
                        return then.eval(row);
                    }
                }
                otherwise.as_ref().map_or(Ok(Value::Null), |o| o.eval(row))?
            }
            Plan::Call(f, args, span) => {
                let args = args.iter().map(|a| a.eval(row)).collect::<Result<Vec<_>>>()?;
                call(*f, args).map_err(|m| wrong(m, *span))?
            }
        })
    }
}

fn binary(op: Op, a: Value, b: Value, span: Span) -> Result<Value> {
    if a == Value::Null || b == Value::Null {
        return Ok(Value::Null);
    }
    if matches!(op, Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge) {
        let order = a.compare(&b).map_err(|m| wrong(m, span))?;
        return Ok(logic(order.map(|o| match op {
            Op::Eq => o.is_eq(),
            Op::Ne => o.is_ne(),
            Op::Lt => o.is_lt(),
            Op::Le => o.is_le(),
            Op::Gt => o.is_gt(),
            _ => o.is_ge(),
        })));
    }
    if op == Op::Concat {
        return Ok(Value::Text(format!("{a}{b}")));
    }
    let too_large = || wrong("the result is too large".into(), span);
    let by_zero = || wrong("division by zero; NULLIF(x, 0) avoids it".into(), span);
    match (&a, &b) {
        (Value::Int(x), Value::Int(y)) => match op {
            Op::Add => x.checked_add(*y).map(Value::Int).ok_or_else(too_large),
            Op::Sub => x.checked_sub(*y).map(Value::Int).ok_or_else(too_large),
            Op::Mul => x.checked_mul(*y).map(Value::Int).ok_or_else(too_large),
            _ if *y == 0 => Err(by_zero()),
            Op::Rem => Ok(Value::Int(x.checked_rem(*y).unwrap_or(0))),
            // 7 / 2 is 3.5 here. In many databases it's 3, which surprises people.
            _ if x.checked_rem(*y) == Some(0) => Ok(Value::Int(x / y)),
            _ => Ok(Value::Float(*x as f64 / *y as f64)),
        },
        _ => {
            let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else {
                let bad = if a.as_f64().is_none() { &a } else { &b };
                return Err(wrong(format!("arithmetic needs numbers, but this is {} ({bad})", bad.kind()), span));
            };
            let r = match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
                _ if y == 0.0 => return Err(by_zero()),
                Op::Rem => x % y,
                _ => x / y,
            };
            if r.is_finite() { Ok(Value::Float(r)) } else { Err(too_large()) }
        }
    }
}

/// `%` stands for any text and `_` for one character. Capitals don't matter, as in SQLite and MySQL.
pub fn like(s: &str, pattern: &str) -> bool {
    let lower = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<Vec<char>>();
    let (s, p) = (lower(s), lower(pattern));
    let (mut i, mut j) = (0, 0);
    let mut retry = None; // where the last % was, and how much it covers so far
    while i < s.len() {
        if j < p.len() && p[j] == '%' {
            retry = Some((j, i));
            j += 1;
        } else if j < p.len() && (p[j] == '_' || p[j] == s[i]) {
            i += 1;
            j += 1;
        } else if let Some((pj, pi)) = retry {
            (i, j) = (pi + 1, pj + 1);
            retry = Some((pj, pi + 1));
        } else {
            return false;
        }
    }
    p[j..].iter().all(|c| *c == '%')
}

fn call(f: Function, mut args: Vec<Value>) -> std::result::Result<Value, String> {
    if f == Function::Coalesce {
        return Ok(args.into_iter().find(|v| *v != Value::Null).unwrap_or(Value::Null));
    }
    if f == Function::NullIf {
        let same = args[0].compare(&args[1])? == Some(Ordering::Equal);
        return Ok(if same { Value::Null } else { args.swap_remove(0) });
    }
    if args.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let text = |v: &Value| match v {
        Value::Text(s) => Ok(s.clone()),
        v => Err(format!("this needs text, not {} ({v})", v.kind())),
    };
    let int = |v: &Value| match v {
        Value::Int(n) => Ok(*n),
        v => Err(format!("this needs a whole number, not {v}")),
    };
    let number = |v: &Value| v.as_f64().ok_or_else(|| format!("this needs a number, not {} ({v})", v.kind()));
    Ok(match f {
        Function::Lower => Value::Text(text(&args[0])?.to_lowercase()),
        Function::Upper => Value::Text(text(&args[0])?.to_uppercase()),
        Function::Trim => Value::Text(text(&args[0])?.trim().to_string()),
        Function::Length => Value::Int(args[0].to_string().chars().count() as i64),
        Function::Replace => {
            let from = text(&args[1])?;
            let s = text(&args[0])?;
            Value::Text(if from.is_empty() { s } else { s.replace(&from, &text(&args[2])?) })
        }
        Function::Substr => {
            // Counts from 1; a negative start counts from the end.
            let s: Vec<char> = args[0].to_string().chars().collect();
            let start = int(&args[1])?;
            let from = if start < 0 { (s.len() as i64).saturating_add(start).max(0) } else { (start - 1).max(0) } as usize;
            let len = args.get(2).map(int).transpose()?.map_or(usize::MAX, |n| n.max(0) as usize);
            Value::Text(s.into_iter().skip(from).take(len).collect())
        }
        Function::Round => {
            let places = args.get(1).map(int).transpose()?.unwrap_or(0).clamp(-15, 15) as i32;
            match args[0] {
                Value::Int(n) if places >= 0 => Value::Int(n),
                ref v => {
                    let x = number(v)?;
                    let by = 10f64.powi(places.abs());
                    let r = if places >= 0 {
                        // 1.005 is stored a hair below; nudging by one part in 10^15 rounds it as written.
                        let y = x * by;
                        (y + y.signum() * y.abs() * 1e-15).round() / by
                    } else {
                        (x / by).round() * by
                    };
                    if places <= 0 && r.abs() < 9e15 { Value::Int(r as i64) } else { Value::Float(r) }
                }
            }
        }
        Function::Abs => match args[0] {
            Value::Int(n) => Value::Int(n.checked_abs().ok_or("the result is too large")?),
            ref v => Value::Float(number(v)?.abs()),
        },
        Function::Text => Value::Text(args[0].to_string()),
        Function::Int | Function::Float => {
            let x = match &args[0] {
                // Take out thousands commas: "1,250" is a common reason a column isn't numeric.
                Value::Text(s) => s.replace(',', "").trim().parse().map_err(|_| format!("{s:?} can't be read as a number"))?,
                Value::Int(n) if f == Function::Int => return Ok(Value::Int(*n)),
                v => number(v)?,
            };
            if f == Function::Float {
                Value::Float(x)
            } else if x.abs() < 9.2e18 {
                Value::Int(x.trunc() as i64)
            } else {
                return Err(format!("{x} is too large for a whole number"));
            }
        }
        Function::Coalesce | Function::NullIf => return Err("handled above".into()),
    })
}

/// A running total, count or extreme.
#[derive(Clone, Debug)]
pub struct Running {
    f: Aggregate,
    count: i64,
    int: i64,
    float: f64,
    /// What rounding has lost from `float` so far (Neumaier's method).
    lost: f64,
    is_float: bool,
    best: Value,
}

impl Running {
    pub fn new(f: Aggregate) -> Running {
        Running { f, count: 0, int: 0, float: 0.0, lost: 0.0, is_float: false, best: Value::Null }
    }

    /// Adds one value. NULLs are left out, as SQL says.
    pub fn add(&mut self, v: Value, span: Span) -> Result<()> {
        if v == Value::Null {
            return Ok(());
        }
        self.count += 1;
        match self.f {
            Aggregate::Count => {}
            Aggregate::Sum | Aggregate::Avg => match v {
                Value::Int(n) => self.int = self.int.checked_add(n).ok_or_else(|| wrong("the total is too large".into(), span))?,
                Value::Float(x) => {
                    self.is_float = true;
                    let sum = self.float + x;
                    self.lost += if self.float.abs() >= x.abs() { (self.float - sum) + x } else { (x - sum) + self.float };
                    self.float = sum;
                }
                v => return Err(wrong(format!("can't add up {} ({v})", v.kind()), span)),
            },
            Aggregate::Min | Aggregate::Max => {
                let want = if self.f == Aggregate::Min { Ordering::Less } else { Ordering::Greater };
                if self.best == Value::Null || v.compare(&self.best).map_err(|m| wrong(m, span))? == Some(want) {
                    self.best = v;
                }
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Value {
        let total = self.float + self.lost + self.int as f64;
        match self.f {
            Aggregate::Count => Value::Int(self.count),
            Aggregate::Min | Aggregate::Max => self.best,
            _ if self.count == 0 => Value::Null,
            Aggregate::Sum if !self.is_float => Value::Int(self.int),
            Aggregate::Sum => Value::Float(total),
            Aggregate::Avg => Value::Float(total / self.count as f64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_patterns() {
        for (s, p, want) in [
            ("Nairobi", "nai%", true),
            ("Nairobi", "%OBI", true),
            ("Nairobi", "N_irobi", true),
            ("Nairobi", "airobi", false),
            ("", "%", true),
            ("", "_", false),
            ("a%b", "a%b", true),
            ("mississippi", "%iss%pi", true),
            ("mississippi", "%iss%x", false),
            ("abc", "abc%%", true),
        ] {
            assert_eq!(like(s, p), want, "{s} like {p}");
        }
    }

    #[test]
    fn rounding() {
        let r = |x, n| call(Function::Round, vec![Value::Float(x), Value::Int(n)]).unwrap();
        assert_eq!(
            (r(1.005, 2), r(2.5, 0), r(-2.5, 0), r(1234.0, -2), r(0.125, 2)),
            (Value::Float(1.01), Value::Int(3), Value::Int(-3), Value::Int(1200), Value::Float(0.13))
        );
    }

    #[test]
    fn long_sums_stay_exact() {
        let mut r = Running::new(Aggregate::Sum);
        for x in [1e16, 1.0, -1e16] {
            r.add(Value::Float(x), (0, 0)).unwrap();
        }
        assert_eq!(r.finish(), Value::Float(1.0));
    }
}
