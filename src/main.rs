use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs, thread};

use csvql::csv::{self, Kind, Table};
use csvql::query::Answer;
use csvql::{Error, output, parser, query};

const USAGE: &str = r#"csvql: SQL on CSV files.

  csvql "SELECT item, SUM(amount) FROM sales.csv GROUP BY item"
  csvql --columns sales.csv         show a file's columns and what's in them
  csvql                             type queries one after another

  --as table|csv|json   how to print the answer (default: table)
  --separator ';'       for files that don't use commas (default: worked out)

A file is named after FROM or JOIN: sales, sales.csv, data/sales.csv or 'my sales.csv'.
Use - for standard input.
"#;

#[derive(Clone, Copy)]
enum Format {
    Table,
    Csv,
    Json,
}

struct Options {
    format: Format,
    separator: Option<u8>,
}

fn main() -> ExitCode {
    // A long chain of ANDs and ORs is worked out by a function calling itself, so give it room.
    let work = thread::Builder::new().stack_size(256 << 20).spawn(|| run(env::args().skip(1).collect()));
    match work.map_err(|e| e.to_string()).and_then(|t| t.join().unwrap_or_else(|_| Err("something went wrong inside csvql".into()))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn open(file: &str, separator: Option<u8>) -> csvql::Result<Table> {
    let bytes = if file == "-" {
        let mut b = Vec::new();
        io::stdin().read_to_end(&mut b).map(|_| b)
    } else {
        let with_ending = format!("{file}.csv");
        let name = if !Path::new(file).is_file() && Path::new(&with_ending).is_file() { &with_ending } else { file };
        fs::read(name)
    };
    let bytes = bytes.map_err(|e| Error::new(if e.kind() == io::ErrorKind::NotFound { "there's no such file".to_string() } else { e.to_string() }))?;
    // Old spreadsheets save in Windows-1252. For everyday letters that's the same as Latin-1,
    // where each byte is the character with that number.
    let text = String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|b| char::from(*b)).collect());
    csv::read(&text, separator)
}

fn answer(sql: &str, o: &Options) -> Result<Answer, String> {
    parser::parse(sql).and_then(|q| query::run(&q, |f| open(f, o.separator))).map_err(|e| e.show(sql))
}

fn print(a: &Answer, o: &Options) -> Result<(), String> {
    let mut w = BufWriter::new(io::stdout().lock());
    let done = match o.format {
        Format::Table => output::table(a, &mut w),
        Format::Csv => output::csv(a, &mut w),
        Format::Json => output::json(a, &mut w),
    };
    match done.and_then(|()| w.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.to_string()), // `| head` closing early is fine
        _ => Ok(()),
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let mut o = Options { format: Format::Table, separator: None };
    let (mut words, mut columns) = (Vec::new(), false);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(());
            }
            "--columns" => columns = true,
            "--as" => {
                o.format = match it.next().as_deref() {
                    Some("table") => Format::Table,
                    Some("csv") => Format::Csv,
                    Some("json") => Format::Json,
                    _ => return Err("--as needs table, csv or json".into()),
                }
            }
            "--separator" => {
                o.separator = match it.next().as_deref() {
                    Some("tab" | "\\t" | "\t") => Some(b'\t'),
                    Some(s) if s.len() == 1 && s != "\"" => Some(s.as_bytes()[0]),
                    _ => return Err("--separator needs one character, or the word tab".into()),
                }
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}\n\n{USAGE}")),
            _ => words.push(a),
        }
    }
    match words.as_slice() {
        [file] if columns => print(&describe(&open(file, o.separator).map_err(|e| format!("{file}: {e}"))?), &o),
        [sql] => print(&answer(sql, &o)?, &o),
        [] if !columns => shell(&o),
        _ => Err(USAGE.into()),
    }
}

fn describe(t: &Table) -> Answer {
    use csvql::value::{Key, Value};
    let rows = t.columns.iter().enumerate().map(|(i, name)| {
        let values: Vec<&Value> = t.rows.iter().map(|r| &r[i]).filter(|v| **v != Value::Null).collect();
        let distinct = values.iter().map(|v| Key((*v).clone())).collect::<std::collections::HashSet<_>>().len();
        let kind = match t.kinds[i] {
            Kind::Int => "whole number",
            Kind::Float => "number",
            Kind::Text => "text",
        };
        vec![
            Value::Text(name.clone()),
            Value::Text(kind.into()),
            Value::Int((t.rows.len() - values.len()) as i64),
            Value::Int(distinct as i64),
            values.first().map_or(Value::Null, |v| Value::Text(v.to_string())),
        ]
    });
    Answer { columns: ["column", "holds", "empty", "different", "first"].map(String::from).to_vec(), rows: rows.collect() }
}

fn shell(o: &Options) -> Result<(), String> {
    let person = io::stdin().is_terminal();
    if person {
        println!("End a query with ; to run it. Ctrl+D to leave.");
    }
    let mut sql = String::new();
    loop {
        if person {
            print!("{}", if sql.is_empty() { "csvql> " } else { "  ...> " });
            let _ = io::stdout().flush();
        }
        let mut line = String::new();
        let ended = io::stdin().read_line(&mut line).map_err(|e| e.to_string())? == 0;
        sql.push_str(&line);
        if !sql.trim().is_empty() && (ended || line.trim_end().ends_with(';')) {
            match answer(sql.trim(), o).and_then(|a| print(&a, o)) {
                Err(e) if person => eprintln!("{e}"),
                r => r?,
            }
            sql.clear();
        }
        if ended {
            return Ok(());
        }
    }
}
