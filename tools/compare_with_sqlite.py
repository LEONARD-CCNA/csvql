"""Makes random tables and random queries, and checks that csvql and SQLite agree.

    python3 tools/compare_with_sqlite.py path/to/csvql [how many queries]
"""

import csv
import json
import os
import random
import sqlite3
import subprocess
import sys
import tempfile

TOWNS = ["Nairobi", "Kisumu", "Thika", "Nakuru", "", "Mombasa"]


def make_table(rng, rows):
    return [
        [i, rng.choice(TOWNS), rng.choice(["", rng.randint(-5, 5)]), rng.randint(1, 20), rng.choice(["x", "y", "zz", ""])]
        for i in range(rows)
    ]


def value(rng, t):
    return rng.choice([f"{t}n", f"{t}m", f"{t}id", str(rng.randint(-3, 9)), f"{t}n + {t}m", f"{t}m * 2 - {t}n", f"abs({t}n)", f"coalesce({t}n, 0)"])


def condition(rng, t, depth=0):
    if depth < 2 and rng.random() < 0.5:
        a, b = condition(rng, t, depth + 1), condition(rng, t, depth + 1)
        return rng.choice([f"({a} AND {b})", f"({a} OR {b})", f"NOT ({a})"])
    return rng.choice([
        f"{value(rng, t)} {rng.choice(['=', '<>', '<', '<=', '>', '>='])} {value(rng, t)}",
        f"{t}town {rng.choice(['=', '<>', '<'])} '{rng.choice(TOWNS[:4])}'",
        f"{t}town LIKE '{rng.choice(['N%', '%u', '%i%', 'thi__'])}'",
        f"{t}n IS {rng.choice(['', 'NOT '])}NULL",
        f"{t}n {rng.choice(['', 'NOT '])}IN (1, 2, -3)",
        f"{t}m BETWEEN 3 AND {rng.randint(3, 15)}",
    ])


def query(rng):
    kind = rng.random()
    if kind < 0.35:
        cols = ", ".join(f"{value(rng, '')} AS c{i}" for i in range(rng.randint(1, 3)))
        return f"SELECT {rng.choice(['', 'DISTINCT '])}town, {cols} FROM a WHERE {condition(rng, '')}"
    if kind < 0.7:
        key = rng.choice(["town", "tag", "m % 3", "upper(town)"])
        total = rng.choice(["count(*)", "count(n)", "sum(n)", "sum(m * n)", "min(m)", "max(town)", "count(DISTINCT n)", "avg(m)"])
        return f"SELECT {key} AS k, {total} AS v, max(id) AS w FROM a WHERE {condition(rng, '')} GROUP BY {key} HAVING count(*) > {rng.randint(0, 3)}"
    join = rng.choice(["JOIN", "LEFT JOIN"])
    on = rng.choice(["a.m = b.m", "a.town = b.town AND a.id < b.id", "a.n = b.n AND b.m > 5", "a.id = b.id"])
    return f"SELECT a.id, b.id AS other, a.n, b.town FROM a {join} b ON {on} WHERE {condition(rng, 'a.')}"


def tidy(rows):
    out = [tuple(round(v, 9) if isinstance(v, float) else v for v in r) for r in rows]
    return sorted(out, key=repr)


def main():
    program, count = os.path.abspath(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 500
    seed = random.randrange(10**6)
    rng = random.Random(seed)
    print("seed", seed)
    with tempfile.TemporaryDirectory() as d:
        db = sqlite3.connect(":memory:")
        for name in "ab":
            rows = make_table(rng, 60)
            with open(f"{d}/{name}.csv", "w", newline="") as f:
                w = csv.writer(f)
                w.writerow(["id", "town", "n", "m", "tag"])
                w.writerows(rows)
            db.execute(f"CREATE TABLE {name} (id INTEGER, town TEXT, n INTEGER, m INTEGER, tag TEXT)")
            db.executemany(f"INSERT INTO {name} VALUES (?, ?, ?, ?, ?)", [[None if v == "" else v for v in r] for r in rows])
        found = 0
        for _ in range(count):
            sql = query(rng)
            want = tidy(db.execute(sql))
            run = subprocess.run([program, "--as", "json", sql], cwd=d, capture_output=True, text=True)
            if run.returncode:
                sys.exit(f"{sql}\ncsvql failed: {run.stderr}")
            got = tidy(tuple(r.values()) for r in json.loads(run.stdout))
            # 2.0 in SQLite may be 2 here; Python counts them as equal, but repr doesn't.
            if sorted(map(str, [[float(v) if isinstance(v, (int, float)) else v for v in r] for r in got])) != sorted(
                map(str, [[float(v) if isinstance(v, (int, float)) else v for v in r] for r in want])
            ):
                sys.exit(f"{sql}\ncsvql:  {got}\nSQLite: {want}")
            found += len(want)
    print(f"{count} random queries gave the same {found} rows in csvql and SQLite")


main()
