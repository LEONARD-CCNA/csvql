//! Running a query: find the files, turn names into positions, join, filter, group, sort.

use std::collections::{HashMap, HashSet};

use crate::csv::Table;
use crate::eval::{Function, Plan, Running, truth};
use crate::parser::{Aggregate, Expr, Item, Join, Op, Query, Source, Span};
use crate::value::{Key, Value};
use crate::{Error, Result};

/// The answer to a query.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

struct Column {
    table: String,
    name: String,
}

/// The columns that names can refer to, in the order they sit in a row.
struct Scope(Vec<Column>);

impl Scope {
    fn add(&mut self, table: &str, t: &Table) {
        self.0.extend(t.columns.iter().map(|c| Column { table: table.to_string(), name: c.clone() }));
    }

    fn find(&self, table: Option<&str>, name: &str, span: Span) -> Result<usize> {
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let hits: Vec<usize> = (0..self.0.len()).filter(|i| same(&self.0[*i].name, name) && table.is_none_or(|t| same(&self.0[*i].table, t))).collect();
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => {
                if let Some(t) = table.filter(|t| !self.0.iter().any(|c| same(&c.table, t))) {
                    return Err(Error::at(format!("there's no table called {t} in this query"), span));
                }
                let near = self
                    .0
                    .iter()
                    .filter(|c| table.is_none_or(|t| same(&c.table, t)))
                    .map(|c| (distance(&c.name.to_lowercase(), &name.to_lowercase()), &c.name))
                    .min();
                let hint = match near {
                    Some((d, n)) if d <= 1 + name.chars().count() / 4 => format!("; did you mean {n}?"),
                    _ => String::new(),
                };
                Err(Error::at(format!("there's no column called {name}{hint}"), span))
            }
            many => {
                let ways: Vec<String> = many.iter().map(|i| format!("{}.{}", self.0[*i].table, self.0[*i].name)).collect();
                Err(Error::at(format!("{name} is in more than one table; write {}", ways.join(" or ")), span))
            }
        }
    }
}

/// How many letters have to change to turn one word into another.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (corner + usize::from(ca != *cb)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}

/// Turns the names in an expression into positions. Aggregates are only allowed where
/// `totals` is given; each one found is added to it.
struct Planner<'a> {
    scope: &'a Scope,
    /// The GROUP BY expressions, as text, once rows have been grouped.
    grouped: Option<&'a [String]>,
    totals: Option<&'a mut Vec<Total>>,
}

/// An aggregate to work out for each group.
struct Total {
    f: Aggregate,
    arg: Option<Plan>,
    distinct: bool,
    span: Span,
    text: String,
}

/// Writes an expression out in one fixed way, so that two can be compared: `Age+1`
/// and `t.age + 1` come out the same.
fn canonical(e: &Expr, scope: &Scope) -> Result<String> {
    // Resolved plans hold positions instead of names. Their spans differ, so cut those out.
    let plan = Planner { scope, grouped: None, totals: None }.plan(e)?;
    fn write(p: &Plan) -> String {
        let all = |ps: &[Plan]| ps.iter().map(write).collect::<Vec<_>>().join(",");
        match p {
            Plan::Literal(v) => format!("{v:?}"),
            Plan::Column(i) => format!("#{i}"),
            Plan::Negate(e, _) => format!("-({})", write(e)),
            Plan::Not(e, _) => format!("not({})", write(e)),
            Plan::Binary(op, a, b, _) => format!("{op:?}({},{})", write(a), write(b)),
            Plan::IsNull(e, n) => format!("null{n}({})", write(e)),
            Plan::Like(a, b, n, _) => format!("like{n}({},{})", write(a), write(b)),
            Plan::In(e, l, n, _) => format!("in{n}({};{})", write(e), all(l)),
            Plan::Case { operand, arms, otherwise, .. } => {
                let arms: Vec<String> = arms.iter().map(|(a, b)| format!("{}:{}", write(a), write(b))).collect();
                format!(
                    "case({};{};{})",
                    operand.as_ref().map_or(String::new(), |o| write(o)),
                    arms.join(","),
                    otherwise.as_ref().map_or(String::new(), |o| write(o))
                )
            }
            Plan::Call(f, a, _) => format!("{f:?}({})", all(a)),
        }
    }
    Ok(write(&plan))
}

fn has_aggregate(e: &Expr) -> bool {
    match e {
        Expr::Aggregate { .. } => true,
        Expr::Literal(_) | Expr::Column { .. } => false,
        Expr::Negate(e, _) | Expr::Not(e, _) | Expr::IsNull(e, _) => has_aggregate(e),
        Expr::Binary(_, a, b, _) | Expr::Like(a, b, _, _) => has_aggregate(a) || has_aggregate(b),
        Expr::In(e, l, _, _) => has_aggregate(e) || l.iter().any(has_aggregate),
        Expr::Case { operand, arms, otherwise, .. } => {
            operand.iter().chain(otherwise.iter()).any(|e| has_aggregate(e)) || arms.iter().any(|(a, b)| has_aggregate(a) || has_aggregate(b))
        }
        Expr::Call { args, .. } => args.iter().any(has_aggregate),
    }
}

impl Planner<'_> {
    fn boxed(&mut self, e: &Expr) -> Result<Box<Plan>> {
        self.plan(e).map(Box::new)
    }

    fn plan(&mut self, e: &Expr) -> Result<Plan> {
        // After grouping, a row holds the group's keys and then its totals.
        if let Some(keys) = self.grouped
            && !matches!(e, Expr::Literal(_))
            && !has_aggregate(e)
            && let Ok(text) = canonical(e, self.scope)
            && let Some(i) = keys.iter().position(|k| *k == text)
        {
            return Ok(Plan::Column(i));
        }
        Ok(match e {
            Expr::Literal(v) => Plan::Literal(v.clone()),
            Expr::Column { table, name, span } => {
                let i = self.scope.find(table.as_deref(), name, *span)?;
                if self.grouped.is_some() {
                    return Err(Error::at(format!("{name} has many values in each group; add it to GROUP BY, or use something like MAX({name})"), *span));
                }
                Plan::Column(i)
            }
            Expr::Negate(e, s) => Plan::Negate(self.boxed(e)?, *s),
            Expr::Not(e, s) => Plan::Not(self.boxed(e)?, *s),
            Expr::Binary(op, a, b, s) => Plan::Binary(*op, self.boxed(a)?, self.boxed(b)?, *s),
            Expr::IsNull(e, not) => Plan::IsNull(self.boxed(e)?, *not),
            Expr::Like(a, b, not, s) => Plan::Like(self.boxed(a)?, self.boxed(b)?, *not, *s),
            Expr::In(e, list, not, s) => {
                let list = list.iter().map(|x| self.plan(x)).collect::<Result<_>>()?;
                Plan::In(self.boxed(e)?, list, *not, *s)
            }
            Expr::Case { operand, arms, otherwise, span } => Plan::Case {
                operand: operand.as_ref().map(|o| self.boxed(o)).transpose()?,
                arms: arms.iter().map(|(a, b)| Ok((self.plan(a)?, self.plan(b)?))).collect::<Result<_>>()?,
                otherwise: otherwise.as_ref().map(|o| self.boxed(o)).transpose()?,
                span: *span,
            },
            Expr::Call { name, args, span } => {
                let f = Function::find(name, args.len()).map_err(|m| Error::at(m, *span))?;
                Plan::Call(f, args.iter().map(|a| self.plan(a)).collect::<Result<_>>()?, *span)
            }
            Expr::Aggregate { f, arg, distinct, span } => {
                let (Some(keys), Some(totals)) = (self.grouped, self.totals.as_mut()) else {
                    return Err(Error::at("totals like this can't be used here; to filter by one, use HAVING", *span));
                };
                let text = format!("{f:?} {distinct} {}", arg.as_ref().map_or(Ok("*".into()), |a| canonical(a, self.scope))?);
                let i = match totals.iter().position(|t| t.text == text) {
                    Some(i) => i,
                    None => {
                        let mut inner = Planner { scope: self.scope, grouped: None, totals: None };
                        let arg = arg.as_ref().map(|a| inner.plan(a)).transpose()?;
                        totals.push(Total { f: *f, arg, distinct: *distinct, span: *span, text });
                        totals.len() - 1
                    }
                };
                Plan::Column(keys.len() + i)
            }
        })
    }
}

/// The name a file goes by when the query doesn't give it one: "data/sales.csv" is "sales".
fn table_name(s: &Source) -> String {
    s.alias.clone().unwrap_or_else(|| {
        let file = s.file.rsplit(['/', '\\']).next().unwrap_or(&s.file);
        file.split_once('.').map_or(file, |(stem, _)| if stem.is_empty() { file } else { stem }).to_string()
    })
}

type Rows = Vec<Vec<Value>>;

/// Runs a query. `open` finds the table for a file name.
pub fn run(q: &Query, mut open: impl FnMut(&str) -> Result<Table>) -> Result<Answer> {
    let mut load = |s: &Source| open(&s.file).map_err(|e| Error::at(format!("{}: {}", s.file, e.message), s.span));
    let mut scope = Scope(Vec::new());
    let first = load(&q.from)?;
    scope.add(&table_name(&q.from), &first);
    let mut rows = first.rows;
    for j in &q.joins {
        let name = table_name(&j.source);
        if scope.0.iter().any(|c| c.table.eq_ignore_ascii_case(&name)) {
            return Err(Error::at(format!("two tables are called {name}; give one another name with AS"), j.source.span));
        }
        let right = load(&j.source)?;
        let split = scope.0.len();
        scope.add(&name, &right);
        rows = join(rows, right, j, &scope, split)?;
    }
    if let Some(f) = &q.filter {
        let plan = Planner { scope: &scope, grouped: None, totals: None }.plan(f)?;
        rows = keep(rows, &plan)?;
    }

    // SELECT and ORDER BY, with * spelled out.
    let mut names = Vec::new();
    let mut outputs: Vec<Expr> = Vec::new();
    for item in &q.items {
        match item {
            Item::Expr { expr, name } => {
                names.push(name.clone());
                outputs.push(expr.clone());
            }
            Item::All { table, span } => {
                let before = outputs.len();
                for c in scope.0.iter().filter(|c| table.as_ref().is_none_or(|t| c.table.eq_ignore_ascii_case(t))) {
                    names.push(c.name.clone());
                    outputs.push(Expr::Column { table: Some(c.table.clone()), name: c.name.clone(), span: *span });
                }
                if outputs.len() == before {
                    return Err(Error::at(format!("there's no table called {} in this query", table.as_deref().unwrap_or("")), *span));
                }
            }
        }
    }
    let mut sort = Vec::new();
    for o in &q.order {
        // ORDER BY 2 means the second column, and ORDER BY total means the one named total.
        let expr = match &o.expr {
            Expr::Literal(Value::Int(n)) => {
                let i = usize::try_from(*n).ok().filter(|n| (1..=outputs.len()).contains(n));
                outputs[i.ok_or_else(|| Error::at(format!("there's no column {n}; the query has {}", outputs.len()), o.span))? - 1].clone()
            }
            Expr::Column { table: None, name, .. } => match names.iter().position(|n| n.to_lowercase() == name.to_lowercase()) {
                Some(i) => outputs[i].clone(),
                None => o.expr.clone(),
            },
            e => e.clone(),
        };
        sort.push((expr, o.descending));
    }

    let everything = || outputs.iter().chain(sort.iter().map(|(e, _)| e)).chain(&q.having);
    let grouping = !q.group.is_empty() || everything().any(has_aggregate);
    let mut plans = Vec::new();
    if grouping {
        let mut keys = Vec::new();
        for g in &q.group {
            // GROUP BY may also use a name given in SELECT, unless a real column has it.
            let expr = match g {
                Expr::Column { table: None, name, span } if scope.find(None, name, *span).is_err() => {
                    names.iter().position(|n| n.to_lowercase() == name.to_lowercase()).map_or(g, |i| &outputs[i])
                }
                g => g,
            };
            keys.push(expr);
        }
        let mut plain = Planner { scope: &scope, grouped: None, totals: None };
        let key_plans = keys.iter().map(|k| plain.plan(k)).collect::<Result<Vec<_>>>()?;
        let texts = keys.iter().map(|k| canonical(k, &scope)).collect::<Result<Vec<_>>>()?;
        let mut totals = Vec::new();
        let mut p = Planner { scope: &scope, grouped: Some(&texts), totals: Some(&mut totals) };
        let having = q.having.as_ref().map(|h| p.plan(h)).transpose()?;
        for e in outputs.iter().chain(sort.iter().map(|(e, _)| e)) {
            plans.push(p.plan(e)?);
        }
        rows = group(rows, &key_plans, &totals)?;
        if let Some(h) = having {
            rows = keep(rows, &h)?;
        }
    } else {
        if q.having.is_some() {
            return Err(Error::new("HAVING filters groups; to filter rows, use WHERE"));
        }
        let mut p = Planner { scope: &scope, grouped: None, totals: None };
        for e in outputs.iter().chain(sort.iter().map(|(e, _)| e)) {
            plans.push(p.plan(e)?);
        }
    }

    // Each row becomes its output columns followed by what it's sorted by.
    let width = outputs.len();
    let mut out: Rows = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(plans.iter().map(|p| p.eval(&r)).collect::<Result<_>>()?);
    }
    if q.distinct {
        let mut seen = HashSet::new();
        out.retain(|r| seen.insert(r[..width].iter().cloned().map(Key).collect::<Vec<_>>()));
    }
    if !sort.is_empty() {
        out.sort_by(|a, b| {
            sort.iter()
                .enumerate()
                .map(|(i, (_, desc))| {
                    let o = a[width + i].sort_order(&b[width + i]);
                    if *desc { o.reverse() } else { o }
                })
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    let rows = out.into_iter().skip(q.offset).take(q.limit.unwrap_or(usize::MAX)).map(|mut r| {
        r.truncate(width);
        r
    });
    Ok(Answer { columns: names, rows: rows.collect() })
}

fn keep(rows: Rows, plan: &Plan) -> Result<Rows> {
    let mut out = Vec::new();
    for r in rows {
        if truth(&plan.eval(&r)?, (0, 0)).map_err(|e| Error::new(e.message))? == Some(true) {
            out.push(r);
        }
    }
    Ok(out)
}

/// Splits `a AND b AND c` into its parts.
fn parts(p: Plan, out: &mut Vec<Plan>) {
    match p {
        Plan::Binary(Op::And, a, b, _) => {
            parts(*a, out);
            parts(*b, out);
        }
        p => out.push(p),
    }
}

/// Joins two tables. Conditions like `a.x = b.y` are answered from a hash table, so a
/// join of two big files doesn't have to compare every row with every other.
fn join(left: Rows, right: Table, j: &Join, scope: &Scope, split: usize) -> Result<Rows> {
    let mut conditions = Vec::new();
    if let Some(on) = &j.on {
        parts(Planner { scope, grouped: None, totals: None }.plan(on)?, &mut conditions);
    }
    let (mut left_keys, mut right_keys, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    for c in conditions {
        match c {
            Plan::Binary(Op::Eq, a, b, span) => match (*a, *b) {
                (Plan::Column(x), Plan::Column(y)) if (x < split) != (y < split) => {
                    left_keys.push(x.min(y));
                    right_keys.push(x.max(y) - split);
                    // Columns of numbers and text never match, which is almost surely a mistake.
                    let sample = |rows: &[Vec<Value>], i: usize| rows.iter().map(|r| &r[i]).find(|v| **v != Value::Null).cloned().unwrap_or(Value::Null);
                    sample(&left, x.min(y)).compare(&sample(&right.rows, x.max(y) - split)).map_err(|m| Error::at(m, span))?;
                }
                (a, b) => rest.push(Plan::Binary(Op::Eq, Box::new(a), Box::new(b), span)),
            },
            c => rest.push(c),
        }
    }
    let key = |row: &[Value], cols: &[usize]| -> Option<Vec<Key>> {
        cols.iter().map(|c| (row[*c] != Value::Null).then(|| Key(row[*c].clone()))).collect() // NULL matches nothing
    };
    let mut index: HashMap<Vec<Key>, Vec<usize>> = HashMap::new();
    for (i, r) in right.rows.iter().enumerate() {
        if let Some(k) = key(r, &right_keys) {
            index.entry(k).or_default().push(i);
        }
    }
    let mut out = Vec::new();
    for l in left {
        let mut matched = false;
        let hits = key(&l, &left_keys).and_then(|k| index.get(&k));
        'next: for i in hits.into_iter().flatten() {
            let mut row = l.clone();
            row.extend(right.rows[*i].iter().cloned());
            for c in &rest {
                if truth(&c.eval(&row)?, (0, 0)).map_err(|e| Error::new(e.message))? != Some(true) {
                    continue 'next;
                }
            }
            matched = true;
            out.push(row);
        }
        if j.left && !matched {
            let mut row = l;
            row.extend(std::iter::repeat_n(Value::Null, right.columns.len()));
            out.push(row);
        }
    }
    Ok(out)
}

struct Group {
    keys: Vec<Value>,
    totals: Vec<(Running, HashSet<Key>)>,
}

/// Makes one row for each group, in the order groups first appear: its keys, then its totals.
fn group(rows: Rows, keys: &[Plan], totals: &[Total]) -> Result<Rows> {
    let new = |keys| Group { keys, totals: totals.iter().map(|t| (Running::new(t.f), HashSet::new())).collect() };
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<Vec<Key>, usize> = HashMap::new();
    if keys.is_empty() {
        groups.push(new(Vec::new())); // totals over everything: one row, even for an empty table
        index.insert(Vec::new(), 0);
    }
    for r in rows {
        let k = keys.iter().map(|k| k.eval(&r)).collect::<Result<Vec<_>>>()?;
        let i = *index.entry(k.iter().cloned().map(Key).collect()).or_insert_with(|| {
            groups.push(new(k));
            groups.len() - 1
        });
        for (t, (running, seen)) in totals.iter().zip(&mut groups[i].totals) {
            let v = t.arg.as_ref().map_or(Ok(Value::Int(1)), |a| a.eval(&r))?;
            if !t.distinct || seen.insert(Key(v.clone())) {
                running.add(v, t.span)?;
            }
        }
    }
    Ok(groups.into_iter().map(|g| g.keys.into_iter().chain(g.totals.into_iter().map(|(r, _)| r.finish())).collect()).collect())
}
