# csvql

Run SQL straight on CSV files, with no database to set up. It's written in Rust with no dependencies: the CSV reader, the SQL parser and the query engine are all in this repository.

```text
$ csvql "SELECT s.item, m.manager, SUM(s.quantity) AS sold
         FROM sales s JOIN shops m ON s.shop = m.name
         WHERE s.paid_by = 'mpesa'
         GROUP BY s.item, m.manager ORDER BY sold DESC LIMIT 3"

item             manager         sold
───────────────  ──────────────  ────
Milk 500ml       Brian Mwangi       6
Maize flour 2kg  Brian Mwangi       5
Maize flour 2kg  Achieng Otieno     3
```

## Try it

You need [Rust 1.88](https://rustup.rs) or newer.

```bash
cargo install --path .
cd examples
csvql "SELECT shop, SUM(quantity * price) AS total FROM sales GROUP BY shop ORDER BY total DESC"
```

`sales` finds `sales.csv`. You can also write `data/sales.csv`, `'my sales.csv'`, or `-` for whatever is piped in:

```bash
curl -s https://example.com/export.csv | csvql "SELECT COUNT(*) FROM -"
```

See what's in a file you've never opened:

```text
$ csvql --columns sales
column    holds         empty  different  first
────────  ────────────  ─────  ─────────  ───────────────
date      text              0          5  2026-12-01
shop      text              0          3  Roysambu
item      text              0          4  Maize flour 2kg
quantity  whole number      0          7  3
price     whole number      0          7  210
paid_by   text              1          2  mpesa
```

Run `csvql` with nothing after it to type queries one after another. Add `--as csv` or `--as json` to pass the answer on to another program.

## When something's wrong, it says what and where

```text
$ csvql "SELECT shp, SUM(price) FROM sales GROUP BY shop"
there's no column called shp; did you mean shop?
  SELECT shp, SUM(price) FROM sales GROUP BY shop
         ^^^
```

It won't guess. Comparing a number with text is an error, not a silent `false`, and so is choosing a column that has many values in each group.

## What it understands

| | |
|---|---|
| Clauses | `SELECT [DISTINCT]`, `FROM`, `[INNER]`/`LEFT`/`CROSS JOIN ... ON`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT`, `OFFSET` |
| Conditions | `=` `<>` `<` `<=` `>` `>=`, `AND` `OR` `NOT`, `IN`, `BETWEEN`, `LIKE`, `IS [NOT] NULL` |
| Values | `+` `-` `*` `/` `%`, `\|\|` to join text, `CASE WHEN` |
| Totals | `COUNT` `SUM` `AVG` `MIN` `MAX`, each with `DISTINCT` if you like |
| Functions | `ROUND` `ABS` `INT` `FLOAT` `TEXT` `LOWER` `UPPER` `TRIM` `LENGTH` `SUBSTR` `REPLACE` `COALESCE` `NULLIF` |

There are no subqueries, window functions or `UNION`, and it only reads: it never changes a file.

Some choices worth knowing:

- **A column is numeric only if every value in it is.** `0712345678` stays text, so phone numbers keep their first zero. For numbers written like `1,250`, use `INT(price)`.
- **An empty value is NULL.** Dates are text; written as `2026-12-23`, they sort and compare correctly.
- **`7 / 2` is `3.5`**, not `3`.
- `LIKE` ignores capitals. `=` doesn't.
- Commas, semicolons, tabs and bars are recognised as separators by looking at the first line.

## How it works

```text
src/csv.rs      reads the file: quotes, line breaks inside quotes, column types
src/lexer.rs    splits the query into words and symbols
src/parser.rs   builds a tree, one function for each level of "what binds tighter"
src/query.rs    turns names into column positions, then joins, filters, groups and sorts
src/eval.rs     works out expressions, with SQL's three-valued logic for NULL
src/output.rs   table, CSV and JSON
```

A join on `a.x = b.y` uses a hash table, so two files of 100,000 rows don't mean ten billion comparisons. Files are read into memory. Grouping and sorting a million rows (31 MB) took 1.4 seconds on a small cloud machine.

## Tests

```bash
cargo test
python3 tools/compare_with_sqlite.py target/release/csvql 1500
```

The second one makes random tables full of NULLs, writes random queries with nested conditions, groups and joins, and checks that SQLite gives exactly the same rows. CI runs 3,000 of them on every push.

## Licence

MIT
