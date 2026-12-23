use std::io::Write;
use std::process::{Command, Stdio};

use csvql::csv::{self, Table};
use csvql::{Error, output, parser, query};

const PEOPLE: &str = "id,name,age,city,joined\n1,Achieng,31,Kisumu,2026-01-05\n2,Brian,25,Nairobi,2026-02-10\n3,Chebet,,Eldoret,2026-02-11\n4,Daudi,25,Nairobi,\n5,Esther,40,nairobi,2025-12-31\n";
const ORDERS: &str = "order_id,person,item,amount\n10,1,flour,210.5\n11,1,sugar,190\n12,2,flour,205\n13,9,milk,65\n14,,oil,380\n";

fn open(name: &str) -> csvql::Result<Table> {
    match name {
        "people" => csv::read(PEOPLE, None),
        "orders" => csv::read(ORDERS, None),
        "empty" => csv::read("a,b\n", None),
        _ => Err(Error::new("there's no such file")),
    }
}

/// Runs a query and gives the rows as CSV, joined with " | ".
fn ask(sql: &str) -> String {
    match parser::parse(sql).and_then(|q| query::run(&q, open)) {
        Ok(a) => {
            let mut out = Vec::new();
            output::csv(&a, &mut out).unwrap();
            String::from_utf8(out).unwrap().lines().skip(1).collect::<Vec<_>>().join(" | ")
        }
        Err(e) => format!("error: {}", e.show(sql)),
    }
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for (sql, want) in cases {
        assert_eq!(ask(sql), *want, "{sql}");
    }
}

#[test]
fn choosing_rows_and_columns() {
    check(&[
        ("select name from people where age > 30", "Achieng | Esther"),
        ("select NAME, People.Age + 1 from people where city = 'Nairobi' and joined is not null", "Brian,26"),
        ("select * from orders where item in ('milk', 'oil')", "13,9,milk,65 | 14,,oil,380"),
        ("select name from people where age is null", "Chebet"),
        ("select name from people where age <> 25", "Achieng | Esther"), // not Chebet: NULL is neither
        ("select name from people where not (age = 25 or age = 40)", "Achieng"),
        ("select name from people where age = 25 or city = 'Eldoret'", "Brian | Chebet | Daudi"),
        ("select name from people where age between 25 and 31", "Achieng | Brian | Daudi"),
        ("select name from people where age not between 25 and 31", "Esther"),
        ("select name from people where name like '%e%' and city not like 'nai%'", "Achieng | Chebet"),
        ("select name from people where joined >= '2026-02-01'", "Brian | Chebet"),
        ("select distinct age from people", "31 | 25 | \"\" | 40"),
        ("select name from people limit 2 offset 1", "Brian | Chebet"),
        ("select name from people limit 0", ""),
    ]);
}

#[test]
fn working_things_out() {
    check(&[
        ("select 7 / 2, 6 / 2, 7 % 3, 1.5 * 2, -(-3), 2 + 3 * 4 from people limit 1", "3.5,3,1,3,3,14"),
        ("select 0.1 + 0.2, round(2.345, 2), round(1250, -2), abs(-4), 'a' || 1 || null from people limit 1", "0.3,2.35,1300,4,"),
        ("select upper(name), length(city), substr(joined, 1, 4), substr(name, -3), replace(city, 'i', '!') from people limit 1", "ACHIENG,6,2026,eng,K!sumu"),
        ("select coalesce(age, 0), nullif(age, 25) from people where id in (2, 3)", "25, | 0,"),
        ("select int('1,250') + 1, float(' 2.5 '), text(age) || '!' from people limit 1", "1251,2.5,31!"),
        ("select case when age < 30 then 'young' when age >= 30 then 'older' else '?' end from people", "older | young | ? | young | older"),
        ("select case city when 'Nairobi' then 1 end from people limit 2", "\"\" | 1"),
        ("select 3 in (1, null), 1 in (1, null), 3 not in (1, 2) from people limit 1", ",true,true"),
        ("select null and false, null and true, null or true, not null from people limit 1", "false,,true,"),
    ]);
}

#[test]
fn groups_and_totals() {
    check(&[
        ("select count(*), count(age), count(distinct age), sum(age), avg(age), min(name), max(joined) from people", "5,4,3,121,30.25,Achieng,2026-02-11"),
        ("select city, count(*) as n from people group by city order by n desc, city", "Nairobi,2 | Eldoret,1 | Kisumu,1 | nairobi,1"),
        ("select lower(city) as town, count(*) from people group by town order by 1", "eldoret,1 | kisumu,1 | nairobi,3"),
        ("select lower(People.city) || '!', count(*) + 1 from people group by lower(city) having count(*) > 1", "nairobi!,4"),
        ("select person, sum(amount) from orders group by person order by sum(amount) desc", "1,400.5 | ,380 | 2,205 | 9,65"),
        ("select count(*), sum(a), min(b) from empty", "0,,"),
        ("select a, count(*) from empty group by a", ""),
        ("select age, count(*) from people group by age order by age", ",1 | 25,2 | 31,1 | 40,1"),
        ("select max(age) - min(age) from people having count(*) > 100", ""),
    ]);
}

#[test]
fn joins() {
    check(&[
        ("select name, item from people join orders on people.id = person", "Achieng,flour | Achieng,sugar | Brian,flour"),
        ("select name, item from orders o join people p on p.id = o.person and amount > 200", "Achieng,flour | Brian,flour"),
        ("select name, count(order_id) from people left join orders on id = person group by name", "Achieng,2 | Brian,1 | Chebet,0 | Daudi,0 | Esther,0"),
        ("select name, item from people left join orders on id = person and item = 'sugar' where id < 3", "Achieng,sugar | Brian,"),
        ("select a.name, b.name from people a join people b on a.age = b.age and a.id < b.id", "Brian,Daudi"),
        ("select count(*) from people cross join orders", "25"),
        ("select p.*, amount from people p join orders on id = person where order_id = 12", "2,Brian,25,Nairobi,2026-02-10,205"),
        (
            "select a.name, b.item, c.item from people a join orders b on b.person = a.id join orders c on c.person = b.person and c.order_id > b.order_id",
            "Achieng,flour,sugar",
        ),
    ]);
}

#[test]
fn ordering() {
    check(&[
        ("select name from people order by age, name desc", "Chebet | Daudi | Brian | Achieng | Esther"),
        ("select name, age * 2 as twice from people order by twice desc limit 2", "Esther,80 | Achieng,62"),
        ("select name from people order by length(name), 1", "Brian | Daudi | Chebet | Esther | Achieng"),
        ("select distinct city from people order by city desc", "nairobi | Nairobi | Kisumu | Eldoret"),
    ]);
}

#[test]
fn mistakes_are_explained() {
    for (sql, want) in [
        ("select nme from people", "there's no column called nme; did you mean name?\n  select nme from people\n         ^^^"),
        ("select x.name from people", "there's no table called x"),
        ("select name from peeple", "peeple: there's no such file\n  select name from peeple\n                   ^^^^^^"),
        ("select a.name from people a join people b on name = 'x'", "name is in more than one table; write a.name or b.name"),
        ("select 1 from people join people on true", "two tables are called people"),
        ("select name, count(*) from people", "name has many values in each group; add it to GROUP BY"),
        ("select city, name from people group by city", "name has many values"),
        ("select name from people where count(*) > 1", "to filter by one, use HAVING"),
        ("select sum(count(*)) from people", "can't be used here"),
        ("select name from people having age > 1", "use WHERE"),
        ("select name from people where age = '25'", "can't compare a number with text (31 and 25)"),
        ("select name from people where age", "this should be true or false, but it's a number"),
        ("select name + 1 from people", "arithmetic needs numbers, but this is text (Achieng)"),
        ("select sum(name) from people", "can't add up text"),
        ("select age / 0 from people", "division by zero"),
        ("select 9223372036854775807 + 1 from people", "too large"),
        ("select upper(name, 1) from people", "UPPER takes 1 value, not 2"),
        ("select shout(name) from people", "there's no function called SHOUT"),
        ("select name from people order by 4", "there's no column 4; the query has 1"),
        ("select int(name) from people", "\"Achieng\" can't be read as a number"),
        ("select 1 from people join orders on name = person", "can't compare text with a number"),
    ] {
        let got = ask(sql);
        assert!(got.starts_with("error: ") && got.contains(want), "{sql}\n{got}");
    }
}

fn csvql(args: &[&str], input: &str) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_csvql"))
        .args(args)
        .current_dir("examples")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
}

#[test]
fn the_program() {
    let (ok, out) = csvql(&["select shop, sum(quantity * price) as total from sales group by shop order by total desc"], "");
    assert!(ok);
    assert_eq!(out, "shop      total\n────────  ─────\nRoysambu   2610\nKasarani   1795\nThika      1170\n");
    let (_, out) = csvql(&["--as", "json", "select 'a\"b' as x, 1.5 as y, null as z from shops.csv limit 1"], "");
    assert_eq!(out, "[\n  {\"x\": \"a\\\"b\", \"y\": 1.5, \"z\": null}\n]\n");
    let (_, out) = csvql(&["--as", "csv", "select b, a from - where a > 1"], "a;b\n1;x\n2;\"y,z\"\n");
    assert_eq!(out, "b,a\n\"y,z\",2\n");
    let (_, out) = csvql(&["--columns", "shops.csv"], "");
    assert!(out.contains("phone    text") && out.contains("0700000001"), "{out}");
    let (ok, out) = csvql(&["--as", "csv"], "select count(*)\nfrom sales;\nselect name from shops where name like 'r%'");
    assert!(ok);
    assert_eq!(out, "count(*)\n10\nname\nRoysambu\nRuiru\n");
    let (ok, out) = csvql(&["select a from nowhere"], "");
    assert!(!ok && out.contains("nowhere: there's no such file"), "{out}");
    let long = format!("select 1 from shops where {} limit 1", vec!["name = 'x'"; 2400].join(" or "));
    let (ok, out) = csvql(&["--as", "csv", &long], "");
    assert!(ok, "{out}");
}
