//! A plan of execution, read from what `EXPLAIN` gives, as a tree: each step,
//! what it costs or took, and its share of the whole.

use serde_json::Value;

use super::protocol::{Dialect, QueryResult};

/// A step of a plan.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanNode {
    /// `Seq Scan on orders`.
    pub label: String,
    /// What it costs or took, and how many rows.
    pub detail: String,
    /// What it filters or joins on: (what it is, the condition).
    pub notes: Vec<(String, String)>,
    /// Its own share of the whole (without the steps under it), from 0 to 1.
    pub share: Option<f64>,
    pub children: Vec<PlanNode>,
}

/// The plan of one statement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// The statement explained (without `EXPLAIN`).
    pub sql: String,
    /// Run to be measured (times and real rows), not only estimated.
    pub measured: bool,
    /// The times of planning and execution, or the total cost.
    pub summary: Vec<String>,
    pub nodes: Vec<PlanNode>,
    /// What the server gave, as it gave it.
    pub raw: String,
}

/// The plans of the statements explained, in a tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanView {
    pub plans: Vec<Plan>,
    /// The steps folded, by their place (`0/1/2`: plan, then children).
    pub folded: std::collections::HashSet<String>,
}

impl PlanView {
    pub fn measured(&self) -> bool {
        self.plans.iter().any(|p| p.measured)
    }

    /// All the plans as the server gave them, one after the other.
    pub fn raw(&self) -> String {
        self.plans
            .iter()
            .map(|p| p.raw.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// The plan in a result, when the statement is an `EXPLAIN` whose answer
/// can be read as a tree (else its rows are shown as rows).
pub fn read(dialect: Dialect, result: &QueryResult) -> Option<Plan> {
    let sql = explained(&result.sql)?;
    let cells: Vec<&str> = result
        .rows
        .iter()
        .filter_map(|r| r.first().and_then(|c| c.as_deref()))
        .collect();
    if cells.is_empty() {
        return None;
    }
    let measured = result.sql.to_uppercase().contains("ANALYZE");
    // PostgreSQL, in JSON: one cell.
    if dialect == Dialect::Postgres && cells.len() == 1 && cells[0].trim_start().starts_with('[') {
        let value: Value = serde_json::from_str(cells[0]).ok()?;
        return Some(postgres(sql, &value, cells[0]));
    }
    // SQLite: id, parent, notused, detail.
    if dialect == Dialect::Sqlite && result.columns.len() == 4 {
        return sqlite(sql, &result.rows);
    }
    // A plan in text, as a tree (MySQL, or PostgreSQL asked by hand).
    if result.columns.len() == 1 {
        let text = cells.join("\n");
        if text.contains("->") {
            return Some(Plan {
                sql,
                measured,
                summary: Vec::new(),
                nodes: text_tree(&text),
                raw: text,
            });
        }
    }
    None
}

/// The statement of an `EXPLAIN …`, without its options.
fn explained(sql: &str) -> Option<String> {
    let trimmed = sql.trim_start();
    let head = trimmed.get(..7)?;
    if !head.eq_ignore_ascii_case("explain") {
        return None;
    }
    let mut rest = trimmed[7..].trim_start();
    if rest.starts_with('(') {
        // `(ANALYZE, BUFFERS, FORMAT JSON)`.
        rest = rest
            .find(')')
            .map_or(rest, |end| rest[end + 1..].trim_start());
    }
    for word in ["ANALYZE", "QUERY PLAN", "FORMAT=TREE", "FORMAT=JSON"] {
        if rest.len() >= word.len() && rest[..word.len()].eq_ignore_ascii_case(word) {
            rest = rest[word.len()..].trim_start();
        }
    }
    Some(rest.to_string())
}

/// A number of rows or a cost, short.
fn number(value: f64) -> String {
    if value.fract() == 0.0 || value >= 100.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn ms(value: f64) -> String {
    if value >= 100.0 {
        format!("{value:.0}")
    } else if value >= 1.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.3}")
    }
}

/// The plan PostgreSQL gives in JSON (`EXPLAIN (FORMAT JSON)`).
fn postgres(sql: String, value: &Value, raw: &str) -> Plan {
    let top = value.get(0).unwrap_or(value);
    let root = &top["Plan"];
    let measured = root.get("Actual Total Time").is_some();
    let whole = inclusive(root, measured).max(f64::EPSILON);
    let mut summary = Vec::new();
    if let Some(planning) = top["Planning Time"].as_f64() {
        summary.push(t!("db.plan_planning", ms = ms(planning)).to_string());
    }
    if let Some(execution) = top["Execution Time"].as_f64() {
        summary.push(t!("db.plan_execution", ms = ms(execution)).to_string());
    }
    if !measured {
        summary.push(t!("db.plan_total_cost", cost = number(whole)).to_string());
    }
    Plan {
        sql,
        measured,
        summary,
        nodes: vec![postgres_node(root, measured, whole)],
        raw: serde_json::to_string_pretty(value).unwrap_or_else(|_| raw.to_string()),
    }
}

/// What a step takes with the steps under it: its time over all its loops,
/// or its cost.
fn inclusive(node: &Value, measured: bool) -> f64 {
    if measured {
        let loops = node["Actual Loops"].as_f64().unwrap_or(1.0);
        node["Actual Total Time"].as_f64().unwrap_or(0.0) * loops
    } else {
        node["Total Cost"].as_f64().unwrap_or(0.0)
    }
}

fn postgres_node(node: &Value, measured: bool, whole: f64) -> PlanNode {
    let text = |key: &str| node[key].as_str().unwrap_or_default().to_string();
    let mut label = text("Node Type");
    let join = text("Join Type");
    if !join.is_empty() && join != "Inner" {
        label = format!("{label} ({join})");
    }
    let strategy = text("Strategy");
    if !strategy.is_empty() && strategy != "Plain" {
        label = format!("{label} ({strategy})");
    }
    let index = text("Index Name");
    if !index.is_empty() {
        label = format!("{label} using {index}");
    }
    let relation = text("Relation Name");
    if !relation.is_empty() {
        let schema = text("Schema");
        label = if schema.is_empty() {
            format!("{label} on {relation}")
        } else {
            format!("{label} on {schema}.{relation}")
        };
        let alias = text("Alias");
        if !alias.is_empty() && alias != relation {
            label = format!("{label} {alias}");
        }
    }
    let cte = text("CTE Name");
    if !cte.is_empty() {
        label = format!("{label} on {cte}");
    }
    let function = text("Function Name");
    if !function.is_empty() {
        label = format!("{label} on {function}()");
    }

    let estimated = node["Plan Rows"].as_f64().unwrap_or(0.0);
    let mut detail = Vec::new();
    if measured {
        let loops = node["Actual Loops"].as_f64().unwrap_or(1.0);
        let rows = node["Actual Rows"].as_f64().unwrap_or(0.0);
        if loops == 0.0 {
            detail.push(t!("db.plan_never").to_string());
        } else {
            detail.push(format!("{} ms", ms(inclusive(node, true))));
            detail.push(t!("db.plan_rows", n = number(rows)).to_string());
            if loops > 1.0 {
                detail.push(t!("db.plan_loops", n = number(loops)).to_string());
            }
            // The planner was wrong by ten times or more: what it thought.
            let (low, high) = (rows.min(estimated).max(1.0), rows.max(estimated).max(1.0));
            if high / low >= 10.0 {
                detail.push(t!("db.plan_estimated", n = number(estimated)).to_string());
            }
        }
    } else {
        detail.push(t!("db.plan_cost", cost = number(inclusive(node, false))).to_string());
        detail.push(t!("db.plan_rows_est", n = number(estimated)).to_string());
    }

    let mut notes = Vec::new();
    for (key, name) in [
        ("Index Cond", "db.plan_index_cond"),
        ("Recheck Cond", "db.plan_recheck_cond"),
        ("Hash Cond", "db.plan_hash_cond"),
        ("Merge Cond", "db.plan_merge_cond"),
        ("Join Filter", "db.plan_join_filter"),
        ("Filter", "db.plan_filter"),
    ] {
        let value = text(key);
        if !value.is_empty() {
            notes.push((t!(name).to_string(), value));
        }
    }
    for (key, name) in [
        ("Sort Key", "db.plan_sort_key"),
        ("Group Key", "db.plan_group_key"),
    ] {
        if let Some(keys) = node[key].as_array() {
            let keys: Vec<&str> = keys.iter().filter_map(Value::as_str).collect();
            if !keys.is_empty() {
                notes.push((t!(name).to_string(), keys.join(", ")));
            }
        }
    }
    if let Some(removed) = node["Rows Removed by Filter"].as_f64().filter(|n| *n > 0.0) {
        notes.push((
            t!("db.plan_filter").to_string(),
            t!("db.plan_removed", n = number(removed)).to_string(),
        ));
    }
    let hit = node["Shared Hit Blocks"].as_f64().unwrap_or(0.0);
    let read = node["Shared Read Blocks"].as_f64().unwrap_or(0.0);
    // Said only when the disk was read: from memory, all is well.
    if read > 0.0 {
        notes.push((
            t!("db.plan_buffers").to_string(),
            t!(
                "db.plan_buffers_detail",
                hit = number(hit),
                read = number(read)
            )
            .to_string(),
        ));
    }

    let children: Vec<&Value> = node["Plans"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let under: f64 = children.iter().map(|c| inclusive(c, measured)).sum();
    let own = (inclusive(node, measured) - under).max(0.0);
    PlanNode {
        label,
        detail: detail.join(" · "),
        notes,
        share: Some((own / whole).clamp(0.0, 1.0)),
        children: children
            .into_iter()
            .map(|c| postgres_node(c, measured, whole))
            .collect(),
    }
}

/// `EXPLAIN QUERY PLAN` of SQLite: each row its id, its parent, its text.
fn sqlite(sql: String, rows: &[Vec<Option<String>>]) -> Option<Plan> {
    let mut steps: Vec<(i64, i64, String)> = Vec::new();
    for row in rows {
        let at = |i: usize| row.get(i).and_then(|c| c.as_deref()).unwrap_or_default();
        steps.push((at(0).parse().ok()?, at(1).parse().ok()?, at(3).to_string()));
    }
    fn under(steps: &[(i64, i64, String)], parent: i64) -> Vec<PlanNode> {
        steps
            .iter()
            .filter(|(_, p, _)| *p == parent)
            .map(|(id, _, text)| PlanNode {
                label: text.clone(),
                children: under(steps, *id),
                ..PlanNode::default()
            })
            .collect()
    }
    let raw = steps
        .iter()
        .map(|(id, parent, text)| format!("{id}|{parent}|{text}"))
        .collect::<Vec<_>>()
        .join("\n");
    Some(Plan {
        sql,
        measured: false,
        summary: Vec::new(),
        nodes: under(&steps, 0),
        raw,
    })
}

/// A plan in text whose steps begin with `->`, deeper as they go right:
/// what is between parentheses after two spaces is the detail, the other
/// lines are notes of the step above them.
fn text_tree(text: &str) -> Vec<PlanNode> {
    fn split(line: &str) -> PlanNode {
        let (label, detail) = match line.find("  (") {
            Some(at) => (line[..at].trim(), line[at..].trim()),
            None => (line.trim(), ""),
        };
        PlanNode {
            label: label.to_string(),
            detail: detail.to_string(),
            ..PlanNode::default()
        }
    }
    fn at<'a>(roots: &'a mut [PlanNode], path: &[usize]) -> Option<&'a mut PlanNode> {
        let (first, rest) = path.split_first()?;
        let mut node = roots.get_mut(*first)?;
        for i in rest {
            node = node.children.get_mut(*i)?;
        }
        Some(node)
    }
    let mut roots: Vec<PlanNode> = Vec::new();
    // The steps open above the current line: (indent, path).
    let mut open: Vec<(usize, Vec<usize>)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let step = trimmed.strip_prefix("->").map(str::trim);
        match step {
            Some(step) => {
                while open.last().is_some_and(|(i, _)| *i >= indent) {
                    open.pop();
                }
                let path = match open.last() {
                    Some((_, parent)) => {
                        let mut path = parent.clone();
                        let Some(parent) = at(&mut roots, &path) else {
                            continue;
                        };
                        parent.children.push(split(step));
                        path.push(parent.children.len() - 1);
                        path
                    }
                    None => {
                        roots.push(split(step));
                        vec![roots.len() - 1]
                    }
                };
                open.push((indent, path));
            }
            None if open.is_empty() => {
                // The first step of PostgreSQL has no arrow.
                roots.push(split(trimmed));
                open.push((0, vec![roots.len() - 1]));
            }
            None => {
                let path = open.last().map(|(_, p)| p.clone()).unwrap_or_default();
                if let Some(node) = at(&mut roots, &path) {
                    let (what, value) = match trimmed.split_once(": ") {
                        Some((what, value)) => (what.to_string(), value.to_string()),
                        None => (String::new(), trimmed.to_string()),
                    };
                    node.notes.push((what, value));
                }
            }
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(sql: &str, columns: &[&str], rows: &[&[&str]]) -> QueryResult {
        QueryResult {
            sql: sql.into(),
            has_rows: true,
            columns: columns.iter().map(|c| c.to_string()).collect(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|c| Some(c.to_string())).collect())
                .collect(),
            ms: 0,
            affected: 0,
            truncated: false,
            deferred: false,
        }
    }

    const MEASURED: &str = r#"[{"Plan": {"Node Type": "Hash Join", "Join Type": "Inner",
        "Total Cost": 100.0, "Plan Rows": 10, "Actual Total Time": 5.0,
        "Actual Rows": 1000, "Actual Loops": 1, "Hash Cond": "(o.customer_id = c.id)",
        "Plans": [
          {"Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "o",
           "Total Cost": 60.0, "Plan Rows": 3000, "Actual Total Time": 3.0,
           "Actual Rows": 3000, "Actual Loops": 1, "Filter": "(total > 10)",
           "Rows Removed by Filter": 5, "Shared Hit Blocks": 30, "Shared Read Blocks": 2},
          {"Node Type": "Hash", "Total Cost": 30.0, "Plan Rows": 100,
           "Actual Total Time": 1.0, "Actual Rows": 100, "Actual Loops": 1,
           "Plans": [{"Node Type": "Seq Scan", "Relation Name": "customers", "Alias": "c",
             "Total Cost": 25.0, "Plan Rows": 100, "Actual Total Time": 0.8,
             "Actual Rows": 100, "Actual Loops": 1}]}]},
       "Planning Time": 0.2, "Execution Time": 5.3}]"#;

    #[test]
    fn a_measured_plan_of_postgres_says_what_each_step_takes_of_the_whole() {
        let sql = "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) SELECT * FROM orders o JOIN customers c ON o.customer_id = c.id";
        let plan = read(
            Dialect::Postgres,
            &result(sql, &["QUERY PLAN"], &[&[MEASURED]]),
        )
        .unwrap();
        assert!(plan.measured);
        assert_eq!(
            plan.sql,
            "SELECT * FROM orders o JOIN customers c ON o.customer_id = c.id"
        );
        assert_eq!(
            plan.summary,
            vec![
                t!("db.plan_planning", ms = "0.200").to_string(),
                t!("db.plan_execution", ms = "5.3").to_string()
            ]
        );
        let join = &plan.nodes[0];
        assert_eq!(join.label, "Hash Join");
        // Its own time, without the steps under it: 1 ms of 5.
        assert!((join.share.unwrap() - 0.2).abs() < 1e-9);
        // A thousand rows where ten were thought: said.
        assert!(join
            .detail
            .contains(&t!("db.plan_estimated", n = "10").to_string()));
        assert_eq!(
            join.notes[0],
            (
                t!("db.plan_hash_cond").to_string(),
                "(o.customer_id = c.id)".into()
            )
        );
        let scan = &join.children[0];
        assert_eq!(scan.label, "Seq Scan on orders o");
        assert!((scan.share.unwrap() - 0.6).abs() < 1e-9);
        assert!(scan.detail.starts_with("3.0 ms"));
        assert!(scan
            .notes
            .contains(&(t!("db.plan_filter").to_string(), "(total > 10)".into())));
        assert!(scan.notes.contains(&(
            t!("db.plan_filter").to_string(),
            t!("db.plan_removed", n = "5").to_string()
        )));
        assert_eq!(
            join.children[1].children[0].label,
            "Seq Scan on customers c"
        );
    }

    #[test]
    fn an_estimated_plan_says_the_costs() {
        let json = r#"[{"Plan": {"Node Type": "Index Scan", "Index Name": "orders_pkey",
            "Relation Name": "orders", "Alias": "orders", "Total Cost": 8.3, "Plan Rows": 1}}]"#;
        let plan = read(
            Dialect::Postgres,
            &result(
                "EXPLAIN (FORMAT JSON) SELECT 1",
                &["QUERY PLAN"],
                &[&[json]],
            ),
        )
        .unwrap();
        assert!(!plan.measured);
        let step = &plan.nodes[0];
        assert_eq!(step.label, "Index Scan using orders_pkey on orders");
        assert_eq!(
            step.detail,
            format!(
                "{} · {}",
                t!("db.plan_cost", cost = "8.30"),
                t!("db.plan_rows_est", n = "1")
            )
        );
        assert_eq!(step.share, Some(1.0));
        assert_eq!(
            plan.summary,
            vec![t!("db.plan_total_cost", cost = "8.30").to_string()]
        );
    }

    #[test]
    fn the_plan_of_sqlite_is_a_tree_by_its_parents() {
        let plan = read(
            Dialect::Sqlite,
            &result(
                "EXPLAIN QUERY PLAN SELECT * FROM a JOIN b",
                &["id", "parent", "notused", "detail"],
                &[
                    &["2", "0", "0", "SCAN a"],
                    &["5", "0", "0", "SEARCH b USING INDEX b_a (a=?)"],
                    &["7", "5", "0", "LIST SUBQUERY 1"],
                ],
            ),
        )
        .unwrap();
        assert_eq!(plan.sql, "SELECT * FROM a JOIN b");
        assert_eq!(plan.nodes.len(), 2);
        assert_eq!(plan.nodes[1].children[0].label, "LIST SUBQUERY 1");
    }

    #[test]
    fn a_plan_in_text_is_a_tree_by_its_arrows() {
        // MySQL: one cell, the steps deeper as they go right.
        let mysql = "-> Nested loop inner join  (cost=1.2 rows=3) (actual time=0.1..0.2 rows=3 loops=1)\n    -> Table scan on c  (cost=0.5 rows=3)\n    -> Index lookup on o using fk (customer_id=c.id)  (cost=0.3 rows=1)";
        let plan = read(
            Dialect::Mysql,
            &result("EXPLAIN ANALYZE SELECT 1", &["EXPLAIN"], &[&[mysql]]),
        )
        .unwrap();
        assert!(plan.measured);
        assert_eq!(plan.nodes[0].label, "Nested loop inner join");
        assert!(plan.nodes[0].detail.starts_with("(cost=1.2"));
        assert_eq!(plan.nodes[0].children.len(), 2);
        assert_eq!(
            plan.nodes[0].children[1].label,
            "Index lookup on o using fk (customer_id=c.id)"
        );
        // PostgreSQL in text, by hand: a line for each, the first without
        // an arrow, and the conditions under their step.
        let lines: &[&[&str]] = &[
            &["Hash Join  (cost=3.25..60.5 rows=3000 width=8)"],
            &["  Hash Cond: (o.customer_id = c.id)"],
            &["  ->  Seq Scan on orders o  (cost=0.00..50.00 rows=3000 width=8)"],
            &["        Filter: (total > 10)"],
            &["  ->  Hash  (cost=2.00..2.00 rows=100 width=4)"],
        ];
        let plan = read(
            Dialect::Postgres,
            &result("explain select 1", &["QUERY PLAN"], lines),
        )
        .unwrap();
        let join = &plan.nodes[0];
        assert_eq!(
            join.notes,
            vec![("Hash Cond".into(), "(o.customer_id = c.id)".into())]
        );
        assert_eq!(join.children.len(), 2);
        assert_eq!(
            join.children[0].notes,
            vec![("Filter".into(), "(total > 10)".into())]
        );
        // Not a plan: its rows stay rows.
        assert!(read(Dialect::Postgres, &result("SELECT 1", &["a"], &[&["1"]])).is_none());
    }
}
