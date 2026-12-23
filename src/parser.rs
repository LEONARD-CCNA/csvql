//! A hand-written parser: one function for each level of an expression, from OR, which
//! binds loosest, down to a single value.

use crate::lexer::{Spanned, Token, lex};
use crate::value::Value;
use crate::{Error, Result};

pub type Span = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggregate {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Literal(Value),
    Column {
        table: Option<String>,
        name: String,
        span: Span,
    },
    Negate(Box<Expr>, Span),
    Not(Box<Expr>, Span),
    Binary(Op, Box<Expr>, Box<Expr>, Span),
    IsNull(Box<Expr>, bool),
    /// value, pattern, negated
    Like(Box<Expr>, Box<Expr>, bool, Span),
    In(Box<Expr>, Vec<Expr>, bool, Span),
    Case {
        operand: Option<Box<Expr>>,
        arms: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
        span: Span,
    },
    Call {
        name: String,
        args: Vec<Expr>,
        span: Span,
    },
    /// `None` for COUNT(*)
    Aggregate {
        f: Aggregate,
        arg: Option<Box<Expr>>,
        distinct: bool,
        span: Span,
    },
}

#[derive(Clone, Debug)]
pub enum Item {
    /// `*` or `t.*`
    All {
        table: Option<String>,
        span: Span,
    },
    Expr {
        expr: Expr,
        name: String,
    },
}

#[derive(Clone, Debug)]
pub struct Source {
    pub file: String,
    pub alias: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Join {
    pub source: Source,
    pub left: bool,
    /// `None` for CROSS JOIN
    pub on: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct Order {
    pub expr: Expr,
    pub descending: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Query {
    pub distinct: bool,
    pub items: Vec<Item>,
    pub from: Source,
    pub joins: Vec<Join>,
    pub filter: Option<Expr>,
    pub group: Vec<Expr>,
    pub having: Option<Expr>,
    pub order: Vec<Order>,
    pub limit: Option<usize>,
    pub offset: usize,
}

const RESERVED: [&str; 34] = [
    "SELECT", "DISTINCT", "FROM", "WHERE", "GROUP", "BY", "HAVING", "ORDER", "LIMIT", "OFFSET", "JOIN", "INNER", "LEFT", "OUTER", "CROSS", "ON", "AS", "AND",
    "OR", "NOT", "IN", "IS", "NULL", "LIKE", "BETWEEN", "CASE", "WHEN", "THEN", "ELSE", "END", "TRUE", "FALSE", "ASC", "DESC",
];

/// Limits that stop a silly query from using up the stack.
const MAX_DEPTH: usize = 50;
const MAX_TOKENS: usize = 10_000;

struct Parser<'a> {
    sql: &'a str,
    tokens: Vec<Spanned>,
    at: usize,
    depth: usize,
}

pub fn parse(sql: &str) -> Result<Query> {
    let mut p = Parser { sql, tokens: lex(sql)?, at: 0, depth: 0 };
    if p.tokens.len() > MAX_TOKENS {
        return Err(Error::new("the query is too long"));
    }
    let q = p.query()?;
    match p.peek() {
        Token::End => Ok(q),
        _ => Err(p.unexpected("the end of the query")),
    }
}

impl Parser<'_> {
    fn peek(&self) -> &Token {
        &self.tokens[self.at].token
    }
    fn span(&self) -> Span {
        self.tokens[self.at].span
    }
    /// From a start to the end of the last token taken.
    fn since(&self, from: Span) -> Span {
        (from.0, self.tokens[self.at.saturating_sub(1)].span.1.max(from.1))
    }
    fn next(&mut self) -> Token {
        let t = self.tokens[self.at].token.clone();
        self.at = (self.at + 1).min(self.tokens.len() - 1);
        t
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Token::Word(x) if x.eq_ignore_ascii_case(w))
    }
    fn word(&mut self, w: &str) -> bool {
        let yes = self.is_word(w);
        if yes {
            self.next();
        }
        yes
    }
    fn symbol(&mut self, s: &str) -> bool {
        let yes = matches!(self.peek(), Token::Symbol(x) if *x == s);
        if yes {
            self.next();
        }
        yes
    }
    fn unexpected(&self, wanted: &str) -> Error {
        let span = self.span();
        let found = if *self.peek() == Token::End { "the query ends here".to_string() } else { format!("found {}", &self.sql[span.0..span.1]) };
        Error::at(format!("expected {wanted}, but {found}"), span)
    }
    fn need_word(&mut self, w: &str) -> Result<()> {
        if self.word(w) { Ok(()) } else { Err(self.unexpected(w)) }
    }
    fn need_symbol(&mut self, s: &str) -> Result<()> {
        if self.symbol(s) { Ok(()) } else { Err(self.unexpected(s)) }
    }
    /// A name that isn't a keyword.
    fn name(&mut self) -> Option<String> {
        match self.peek() {
            Token::Word(w) if !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(w)) => {}
            Token::Name(_) => {}
            _ => return None,
        }
        match self.next() {
            Token::Word(s) | Token::Name(s) => Some(s),
            _ => None,
        }
    }

    fn query(&mut self) -> Result<Query> {
        self.need_word("SELECT")?;
        let distinct = self.word("DISTINCT");
        let mut items = vec![self.item()?];
        while self.symbol(",") {
            items.push(self.item()?);
        }
        self.need_word("FROM")?;
        let from = self.source()?;
        let mut joins = Vec::new();
        loop {
            let (left, cross) = if self.word("LEFT") {
                self.word("OUTER");
                (true, false)
            } else if self.word("CROSS") {
                (false, true)
            } else if self.word("INNER") || self.is_word("JOIN") {
                (false, false)
            } else {
                break;
            };
            self.need_word("JOIN")?;
            let source = self.source()?;
            let on = if cross {
                None
            } else {
                self.need_word("ON")?;
                Some(self.expr()?)
            };
            joins.push(Join { source, left, on });
        }
        let filter = if self.word("WHERE") { Some(self.expr()?) } else { None };
        let mut group = Vec::new();
        if self.word("GROUP") {
            self.need_word("BY")?;
            group.push(self.expr()?);
            while self.symbol(",") {
                group.push(self.expr()?);
            }
        }
        let having = if self.word("HAVING") { Some(self.expr()?) } else { None };
        let mut order = Vec::new();
        if self.word("ORDER") {
            self.need_word("BY")?;
            loop {
                let from = self.span();
                let expr = self.expr()?;
                let span = self.since(from);
                let descending = {
                    let desc = self.word("DESC");
                    if !desc {
                        self.word("ASC");
                    }
                    desc
                };
                order.push(Order { expr, descending, span });
                if !self.symbol(",") {
                    break;
                }
            }
        }
        let limit = if self.word("LIMIT") { Some(self.count()?) } else { None };
        let offset = if self.word("OFFSET") { self.count()? } else { 0 };
        Ok(Query { distinct, items, from, joins, filter, group, having, order, limit, offset })
    }

    fn count(&mut self) -> Result<usize> {
        match *self.peek() {
            Token::Int(n) if n >= 0 => {
                self.next();
                Ok(n as usize)
            }
            _ => Err(self.unexpected("a whole number")),
        }
    }

    fn item(&mut self) -> Result<Item> {
        let from = self.span();
        if self.symbol("*") {
            return Ok(Item::All { table: None, span: from });
        }
        if matches!(self.tokens.get(self.at + 1..self.at + 3), Some([a, b]) if a.token == Token::Symbol(".") && b.token == Token::Symbol("*"))
            && let Some(table) = self.name()
        {
            self.next();
            self.next();
            return Ok(Item::All { table: Some(table), span: self.since(from) });
        }
        let expr = self.expr()?;
        let span = self.since(from);
        let given = if self.word("AS") { Some(self.name().ok_or_else(|| self.unexpected("a name"))?) } else { self.name() };
        let name = given.unwrap_or_else(|| match &expr {
            Expr::Column { name, .. } => name.clone(),
            _ => self.sql[span.0..span.1].split_whitespace().collect::<Vec<_>>().join(" "),
        });
        Ok(Item::Expr { expr, name })
    }

    /// A file: 'some file.csv' in quotes, or sales, sales.csv, data/2026/sales.csv without.
    fn source(&mut self) -> Result<Source> {
        let from = self.span();
        let file = match self.peek().clone() {
            Token::Text(s) | Token::Name(s) => {
                self.next();
                s
            }
            Token::End => return Err(self.unexpected("a file name")),
            Token::Word(w) if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&w)) => return Err(self.unexpected("a file name")),
            _ => {
                // Take every token that touches the one before it.
                let mut end = from.0;
                while *self.peek() != Token::End && self.span().0 == end && !matches!(self.peek(), Token::Symbol("," | "(" | ")")) {
                    end = self.span().1;
                    self.next();
                }
                if end == from.0 {
                    return Err(self.unexpected("a file name"));
                }
                self.sql[from.0..end].to_string()
            }
        };
        let span = self.since(from);
        let alias = if self.word("AS") { Some(self.name().ok_or_else(|| self.unexpected("a name"))?) } else { self.name() };
        Ok(Source { file, alias, span })
    }

    fn expr(&mut self) -> Result<Expr> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::at("this is nested too deeply", self.span()));
        }
        let e = self.or();
        self.depth -= 1;
        e
    }

    fn or(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut e = self.and()?;
        while self.word("OR") {
            e = Expr::Binary(Op::Or, Box::new(e), Box::new(self.and()?), self.since(from));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut e = self.not()?;
        while self.word("AND") {
            e = Expr::Binary(Op::And, Box::new(e), Box::new(self.not()?), self.since(from));
        }
        Ok(e)
    }

    fn not(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut nots = 0;
        while self.word("NOT") {
            nots += 1;
        }
        let mut e = self.comparison()?;
        if nots % 2 == 1 {
            e = Expr::Not(Box::new(e), self.since(from));
        }
        Ok(e)
    }

    fn comparison(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut left = self.sum()?;
        loop {
            let op = match self.peek() {
                Token::Symbol("=") => Op::Eq,
                Token::Symbol("<>") => Op::Ne,
                Token::Symbol("<") => Op::Lt,
                Token::Symbol("<=") => Op::Le,
                Token::Symbol(">") => Op::Gt,
                Token::Symbol(">=") => Op::Ge,
                Token::Word(_) => {
                    if self.word("IS") {
                        let not = self.word("NOT");
                        self.need_word("NULL")?;
                        left = Expr::IsNull(Box::new(left), not);
                        continue;
                    }
                    let start = self.at;
                    let not = self.word("NOT");
                    if self.word("LIKE") {
                        let pattern = self.sum()?;
                        left = Expr::Like(Box::new(left), Box::new(pattern), not, self.since(from));
                    } else if self.word("BETWEEN") {
                        let low = self.sum()?;
                        self.need_word("AND")?;
                        let high = self.sum()?;
                        let span = self.since(from);
                        let above = Expr::Binary(Op::Ge, Box::new(left.clone()), Box::new(low), span);
                        let below = Expr::Binary(Op::Le, Box::new(left), Box::new(high), span);
                        left = Expr::Binary(Op::And, Box::new(above), Box::new(below), span);
                        if not {
                            left = Expr::Not(Box::new(left), span);
                        }
                    } else if self.word("IN") {
                        self.need_symbol("(")?;
                        let mut list = vec![self.expr()?];
                        while self.symbol(",") {
                            list.push(self.expr()?);
                        }
                        self.need_symbol(")")?;
                        left = Expr::In(Box::new(left), list, not, self.since(from));
                    } else {
                        self.at = start;
                        return Ok(left);
                    }
                    continue;
                }
                _ => return Ok(left),
            };
            self.next();
            let right = self.sum()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right), self.since(from));
        }
    }

    fn sum(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut e = self.product()?;
        loop {
            let op = match self.peek() {
                Token::Symbol("+") => Op::Add,
                Token::Symbol("-") => Op::Sub,
                Token::Symbol("||") => Op::Concat,
                _ => return Ok(e),
            };
            self.next();
            e = Expr::Binary(op, Box::new(e), Box::new(self.product()?), self.since(from));
        }
    }

    fn product(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut e = self.unary()?;
        loop {
            let op = match self.peek() {
                Token::Symbol("*") => Op::Mul,
                Token::Symbol("/") => Op::Div,
                Token::Symbol("%") => Op::Rem,
                _ => return Ok(e),
            };
            self.next();
            e = Expr::Binary(op, Box::new(e), Box::new(self.unary()?), self.since(from));
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        let from = self.span();
        let mut minus = false;
        loop {
            if self.symbol("-") {
                minus = !minus;
            } else if !self.symbol("+") {
                break;
            }
        }
        let e = self.primary()?;
        Ok(if minus { Expr::Negate(Box::new(e), self.since(from)) } else { e })
    }

    fn primary(&mut self) -> Result<Expr> {
        let from = self.span();
        match self.peek().clone() {
            Token::Int(n) => {
                self.next();
                Ok(Expr::Literal(Value::Int(n)))
            }
            Token::Float(n) => {
                self.next();
                Ok(Expr::Literal(Value::Float(n)))
            }
            Token::Text(s) => {
                self.next();
                Ok(Expr::Literal(Value::Text(s)))
            }
            Token::Symbol("(") => {
                self.next();
                let e = self.expr()?;
                self.need_symbol(")")?;
                Ok(e)
            }
            Token::Word(w) if w.eq_ignore_ascii_case("CASE") => self.case(),
            Token::Word(w) if ["NULL", "TRUE", "FALSE"].iter().any(|k| w.eq_ignore_ascii_case(k)) => {
                self.next();
                Ok(Expr::Literal(match w.to_ascii_uppercase().as_str() {
                    "TRUE" => Value::Bool(true),
                    "FALSE" => Value::Bool(false),
                    _ => Value::Null,
                }))
            }
            _ => {
                let Some(name) = self.name() else { return Err(self.unexpected("a value")) };
                if self.symbol("(") {
                    return self.call(name, from);
                }
                if self.symbol(".") {
                    let column = self.name().ok_or_else(|| self.unexpected("a column name"))?;
                    return Ok(Expr::Column { table: Some(name), name: column, span: self.since(from) });
                }
                Ok(Expr::Column { table: None, name, span: from })
            }
        }
    }

    fn case(&mut self) -> Result<Expr> {
        let from = self.span();
        self.next();
        let operand = if self.is_word("WHEN") { None } else { Some(Box::new(self.expr()?)) };
        let mut arms = Vec::new();
        while self.word("WHEN") {
            let when = self.expr()?;
            self.need_word("THEN")?;
            arms.push((when, self.expr()?));
        }
        if arms.is_empty() {
            return Err(self.unexpected("WHEN"));
        }
        let otherwise = if self.word("ELSE") { Some(Box::new(self.expr()?)) } else { None };
        self.need_word("END")?;
        Ok(Expr::Case { operand, arms, otherwise, span: self.since(from) })
    }

    fn call(&mut self, name: String, from: Span) -> Result<Expr> {
        let upper = name.to_ascii_uppercase();
        let f = match upper.as_str() {
            "COUNT" => Some(Aggregate::Count),
            "SUM" => Some(Aggregate::Sum),
            "AVG" => Some(Aggregate::Avg),
            "MIN" => Some(Aggregate::Min),
            "MAX" => Some(Aggregate::Max),
            _ => None,
        };
        if let Some(f) = f {
            if f == Aggregate::Count && self.symbol("*") {
                self.need_symbol(")")?;
                return Ok(Expr::Aggregate { f, arg: None, distinct: false, span: self.since(from) });
            }
            let distinct = self.word("DISTINCT");
            let arg = Some(Box::new(self.expr()?));
            self.need_symbol(")")?;
            return Ok(Expr::Aggregate { f, arg, distinct, span: self.since(from) });
        }
        let mut args = Vec::new();
        if !self.symbol(")") {
            args.push(self.expr()?);
            while self.symbol(",") {
                args.push(self.expr()?);
            }
            self.need_symbol(")")?;
        }
        Ok(Expr::Call { name: upper, args, span: self.since(from) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes an expression with every bracket shown.
    fn show(e: &Expr) -> String {
        match e {
            Expr::Literal(v) => v.to_string(),
            Expr::Column { table: Some(t), name, .. } => format!("{t}.{name}"),
            Expr::Column { name, .. } => name.clone(),
            Expr::Negate(e, _) => format!("(-{})", show(e)),
            Expr::Not(e, _) => format!("(NOT {})", show(e)),
            Expr::Binary(op, a, b, _) => format!("({} {op:?} {})", show(a), show(b)),
            Expr::IsNull(e, not) => format!("({} IS{} NULL)", show(e), if *not { " NOT" } else { "" }),
            Expr::Like(a, b, not, _) => format!("({}{} LIKE {})", show(a), if *not { " NOT" } else { "" }, show(b)),
            _ => format!("{e:?}"),
        }
    }

    #[test]
    fn what_binds_tighter() {
        for (sql, want) in [
            ("a or b and not c = 1 + 2 * 3", "(a Or (b And (NOT (c Eq (1 Add (2 Mul 3))))))"),
            ("a - b - c", "((a Sub b) Sub c)"),
            ("-a * b", "((-a) Mul b)"),
            ("(a or b) and c", "((a Or b) And c)"),
            ("a between 1 and 2 and b", "(((a Ge 1) And (a Le 2)) And b)"),
            ("a not like 'x' or t.b is not null", "((a NOT LIKE x) Or (t.b IS NOT NULL))"),
            ("not not a", "a"),
        ] {
            let q = parse(&format!("select {sql} from t")).unwrap();
            let Item::Expr { expr, .. } = &q.items[0] else { panic!() };
            assert_eq!(show(expr), want, "{sql}");
        }
    }

    #[test]
    fn whole_query() {
        let q = parse("SELECT DISTINCT t.*, count(*) AS n, a  +  1 FROM data/2026/my-sales.csv t LEFT JOIN 'other file.csv' AS o ON t.id = o.id WHERE a > 1 GROUP BY a, b HAVING n > 1 ORDER BY n DESC, a LIMIT 5 OFFSET 2;").unwrap();
        assert_eq!((q.from.file.as_str(), q.from.alias.as_deref()), ("data/2026/my-sales.csv", Some("t")));
        assert_eq!((q.joins[0].source.file.as_str(), q.joins[0].left), ("other file.csv", true));
        assert_eq!((q.group.len(), q.order[0].descending, q.order[1].descending, q.limit, q.offset), (2, true, false, Some(5), 2));
        assert!(matches!(&q.items[2], Item::Expr { name, .. } if name == "a + 1"));
    }

    #[test]
    fn mistakes_point_at_the_place() {
        for (sql, message, at) in [
            ("SELECT a FRM t", "expected FROM, but found t", 13),
            ("SELECT FROM t", "expected a value, but found FROM", 7),
            ("SELECT a FROM", "expected a file name, but the query ends here", 13),
            ("SELECT a FROM t WHERE", "expected a value, but the query ends here", 21),
            ("SELECT (a FROM t", "expected ), but found FROM", 10),
            ("SELECT a FROM t LIMIT x", "expected a whole number", 22),
            ("SELECT a FROM t u v", "expected the end of the query, but found v", 18),
            ("SELECT a FROM t JOIN u", "expected ON", 22),
        ] {
            let e = parse(sql).unwrap_err();
            assert!(e.message.starts_with(message), "{sql}: {}", e.message);
            assert_eq!(e.at.unwrap().0, at, "{sql}");
        }
        assert!(parse(&format!("SELECT {}1 FROM t", "(".repeat(5000))).unwrap_err().message.contains("nested"));
    }
}
