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

/// What is put before a statement to have its plan: in a form read as a
/// tree, measured (the statement run) or estimated.
pub fn prefix(dialect: Dialect, analyze: bool) -> &'static str {
    match (dialect, analyze) {
        // In JSON: read as a tree, with what each step takes.
        (Dialect::Postgres, true) => "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ",
        (Dialect::Postgres, false) => "EXPLAIN (FORMAT JSON) ",
        (Dialect::Duckdb, true) => "EXPLAIN (ANALYZE, FORMAT JSON) ",
        (Dialect::Duckdb, false) => "EXPLAIN (FORMAT JSON) ",
        // A tree in text (the driver asks MariaDB in JSON).
        (Dialect::Mysql, true) => "EXPLAIN ANALYZE ",
        (Dialect::Mysql, false) => "EXPLAIN FORMAT=TREE ",
        // SQLite measures nothing: its plan is all there is.
        (Dialect::Sqlite, _) => "EXPLAIN QUERY PLAN ",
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
    // DuckDB, in JSON: its key, then the plan.
    if dialect == Dialect::Duckdb && result.columns.len() == 2 {
        let cell = result.rows.first()?.get(1)?.as_deref()?;
        let value: Value = serde_json::from_str(cell).ok()?;
        return Some(duckdb(sql, &value, cell));
    }
    // MariaDB, in JSON: one cell.
    if dialect == Dialect::Mysql && cells.len() == 1 && cells[0].trim_start().starts_with('{') {
        let value: Value = serde_json::from_str(cells[0]).ok()?;
        return Some(mariadb(sql, &value, cells[0]));
    }
    // A plan in text, as a tree (MySQL, or PostgreSQL asked by hand).
    if result.columns.len() == 1 {
        let text = cells.join("\n");
        if text.contains("->") {
            let (steps, summary) = text_tree(&text);
            let whole = whole_of(&steps);
            let mut summary = summary;
            if summary.is_empty() && whole > 0.0 {
                summary.push(if measured {
                    t!("db.plan_execution", ms = ms(whole)).to_string()
                } else {
                    t!("db.plan_total_cost", cost = number(whole)).to_string()
                });
            }
            return Some(Plan {
                sql,
                measured,
                summary,
                nodes: finish(steps, whole),
                raw: text,
            });
        }
    }
    None
}

/// A step being read, before its share is known: what it costs or takes
/// (with the steps under it, unless `own`).
#[derive(Debug, Default)]
struct Step {
    node: PlanNode,
    amount: Option<f64>,
    /// `amount` is the step's own, not with the steps under it (DuckDB).
    own: bool,
    children: Vec<Step>,
}

impl Step {
    fn under(&self) -> f64 {
        self.children.iter().map(Step::total).sum()
    }

    /// What it takes with the steps under it. A server that gives less for
    /// a step than for those under it (a sort of MariaDB) gave its own.
    fn total(&self) -> f64 {
        let under = self.under();
        match self.amount {
            Some(a) if self.own || a < under => a + under,
            Some(a) => a,
            None => under,
        }
    }

    fn own(&self) -> Option<f64> {
        let under = self.under();
        self.amount
            .map(|a| if self.own || a < under { a } else { a - under })
    }
}

fn whole_of(steps: &[Step]) -> f64 {
    steps.iter().map(Step::total).sum()
}

/// The steps with their share of the whole.
fn finish(steps: Vec<Step>, whole: f64) -> Vec<PlanNode> {
    steps
        .into_iter()
        .map(|step| {
            let share = step
                .own()
                .filter(|_| whole > 0.0)
                .map(|own| (own / whole).clamp(0.0, 1.0));
            PlanNode {
                share,
                children: finish(step.children, whole),
                ..step.node
            }
        })
        .collect()
}

/// What a measured step took: its time, its rows, its loops, and what was
/// estimated when it was wrong by ten times or more.
fn measured_detail(time: Option<f64>, rows: f64, loops: f64, estimated: Option<f64>) -> String {
    if loops == 0.0 {
        return t!("db.plan_never").to_string();
    }
    let mut detail = Vec::new();
    if let Some(time) = time {
        detail.push(format!("{} ms", ms(time)));
    }
    detail.push(t!("db.plan_rows", n = number(rows)).to_string());
    if loops > 1.0 {
        detail.push(t!("db.plan_loops", n = number(loops)).to_string());
    }
    if let Some(estimated) = estimated {
        let (low, high) = (rows.min(estimated).max(1.0), rows.max(estimated).max(1.0));
        if high / low >= 10.0 {
            detail.push(t!("db.plan_estimated", n = number(estimated)).to_string());
        }
    }
    detail.join(" · ")
}

/// What an estimated step costs, and the rows it should give.
fn estimated_detail(cost: Option<f64>, rows: Option<f64>) -> String {
    let mut detail = Vec::new();
    if let Some(cost) = cost {
        detail.push(t!("db.plan_cost", cost = number(cost)).to_string());
    }
    if let Some(rows) = rows {
        detail.push(t!("db.plan_rows_est", n = number(rows)).to_string());
    }
    detail.join(" · ")
}

/// A name of the server's (`HASH_JOIN`, `temporary_table`) as words.
fn words(name: &str) -> String {
    let lower = name.replace('_', " ").to_lowercase();
    let mut chars = lower.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// A value of JSON as text: a list joined.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(text_of).collect::<Vec<_>>().join(", "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A number given in JSON as a number or as a text.
fn number_in(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

/// The plan DuckDB gives in JSON: `EXPLAIN (FORMAT JSON)` a list of steps,
/// `EXPLAIN (ANALYZE, FORMAT JSON)` the profile, each step its own time.
fn duckdb(sql: String, value: &Value, raw: &str) -> Plan {
    let measured = value.get("operator").is_some() || value.get("children").is_some();
    let roots: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        _ => value["operator"]
            .as_array()
            .or_else(|| value["children"].as_array())
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
    };
    fn steps(nodes: Vec<&Value>, measured: bool) -> Vec<Step> {
        let mut out = Vec::new();
        for node in nodes {
            let name = node["name"]
                .as_str()
                .or_else(|| node["operator_name"].as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            let children: Vec<&Value> = node["children"]
                .as_array()
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            // What wraps the query to run and measure it.
            if matches!(
                name.as_str(),
                "RESULT_COLLECTOR" | "EXECUTE" | "EXPLAIN_ANALYZE" | "Query" | "QUERY"
            ) || name.is_empty()
            {
                out.extend(steps(children, measured));
                continue;
            }
            let extra = &node["extra_info"];
            let mut label = words(&name);
            let join = extra["Join Type"].as_str().unwrap_or_default();
            if !join.is_empty() && join != "INNER" {
                label = format!("{label} ({})", join.to_lowercase());
            }
            if let Some(table) = extra["Table"].as_str() {
                // Without its catalog: `main.orders`.
                let parts: Vec<&str> = table.split('.').collect();
                let short = if parts.len() == 3 {
                    parts[1..].join(".")
                } else {
                    table.to_string()
                };
                label = format!("{label} on {short}");
            }
            let estimated = number_in(&extra["Estimated Cardinality"]);
            let mut amount = None;
            let detail = if measured {
                let time =
                    number_in(&node["timing"]).or_else(|| number_in(&node["operator_timing"]));
                amount = time.map(|t| t * 1000.0);
                let rows = number_in(&node["intermediate_rows"])
                    .or_else(|| number_in(&node["operator_cardinality"]))
                    .unwrap_or(0.0);
                measured_detail(amount, rows, 1.0, estimated)
            } else {
                estimated_detail(None, estimated)
            };
            let mut notes = Vec::new();
            if let Some(extra) = extra.as_object() {
                for (key, value) in extra {
                    let what = match key.as_str() {
                        "Projections"
                        | "Estimated Cardinality"
                        | "Table"
                        | "Type"
                        | "Join Type" => continue,
                        "Conditions" => t!("db.plan_hash_cond").to_string(),
                        "Filters" => t!("db.plan_filter").to_string(),
                        "Order By" => t!("db.plan_sort_key").to_string(),
                        "Groups" => t!("db.plan_group_key").to_string(),
                        other => other.to_string(),
                    };
                    let value = text_of(value);
                    if !value.is_empty() {
                        notes.push((what, value));
                    }
                }
            }
            out.push(Step {
                node: PlanNode {
                    label,
                    detail,
                    notes,
                    ..PlanNode::default()
                },
                amount,
                own: true,
                children: steps(children, measured),
            });
        }
        out
    }
    let steps = steps(roots, measured);
    let whole = whole_of(&steps);
    let mut summary = Vec::new();
    if measured {
        if let Some(planning) = number_in(&value["planner"]["total_time"]) {
            summary.push(t!("db.plan_planning", ms = ms(planning * 1000.0)).to_string());
        }
        let total =
            number_in(&value["query"]["total_time"]).or_else(|| number_in(&value["latency"]));
        if let Some(total) = total {
            summary.push(t!("db.plan_execution", ms = ms(total * 1000.0)).to_string());
        }
    }
    Plan {
        sql,
        measured,
        summary,
        nodes: finish(steps, whole),
        raw: serde_json::to_string_pretty(value).unwrap_or_else(|_| raw.to_string()),
    }
}

/// The plan MariaDB gives in JSON (`EXPLAIN FORMAT=JSON`, `ANALYZE
/// FORMAT=JSON`): blocks in blocks, the tables at the bottom.
fn mariadb(sql: String, value: &Value, raw: &str) -> Plan {
    let measured =
        value.get("query_optimization").is_some() || value["query_block"].get("r_loops").is_some();
    fn step(key: &str, node: &Value, measured: bool) -> Step {
        let text = |k: &str| node[k].as_str().unwrap_or_default().to_string();
        let mut label = if key == "table" {
            let mut label = format!("{} {}", words(key), text("table_name"));
            let access = text("access_type");
            if !access.is_empty() {
                label = format!("{label} ({access})");
            }
            let index = text("key");
            if !index.is_empty() {
                label = format!("{label} using {index}");
            }
            label
        } else {
            words(key)
        };
        if let Some(id) = node["select_id"].as_u64() {
            label = format!("{label} #{id}");
        }
        let amount;
        let detail = if measured {
            let time = number_in(&node["r_total_time_ms"]).or_else(|| {
                let table = number_in(&node["r_table_time_ms"])?;
                Some(table + number_in(&node["r_other_time_ms"]).unwrap_or(0.0))
            });
            amount = time;
            match number_in(&node["r_rows"]).or_else(|| number_in(&node["r_output_rows"])) {
                Some(rows) => measured_detail(
                    time,
                    rows,
                    number_in(&node["r_loops"]).unwrap_or(1.0),
                    number_in(&node["rows"]),
                ),
                None => time.map(|t| format!("{} ms", ms(t))).unwrap_or_default(),
            }
        } else {
            amount = number_in(&node["cost"]);
            estimated_detail(amount, number_in(&node["rows"]))
        };
        let mut notes = Vec::new();
        for (k, name) in [
            ("attached_condition", "db.plan_filter"),
            ("sort_key", "db.plan_sort_key"),
            ("ref", "db.plan_index_cond"),
        ] {
            let value = text_of(&node[k]);
            if !value.is_empty() {
                notes.push((t!(name).to_string(), value));
            }
        }
        if let Some(message) = node["message"].as_str() {
            notes.push((String::new(), message.to_string()));
        }
        let mut children = Vec::new();
        if let Some(fields) = node.as_object() {
            for (k, v) in fields {
                if k.starts_with("r_") || k == "query_optimization" {
                    continue;
                }
                match v {
                    Value::Object(_) => children.push(step(k, v, measured)),
                    Value::Array(items) if items.iter().any(Value::is_object) => {
                        // `nested_loop`: the tables one after the other.
                        let mut group = Step {
                            node: PlanNode {
                                label: words(k),
                                ..PlanNode::default()
                            },
                            ..Step::default()
                        };
                        for item in items.iter().filter_map(Value::as_object) {
                            for (ik, iv) in item {
                                if iv.is_object() {
                                    group.children.push(step(ik, iv, measured));
                                }
                            }
                        }
                        children.push(group);
                    }
                    _ => {}
                }
            }
        }
        Step {
            node: PlanNode {
                label,
                detail,
                notes,
                ..PlanNode::default()
            },
            amount,
            own: false,
            children,
        }
    }
    let steps: Vec<Step> = value
        .as_object()
        .map(|top| {
            top.iter()
                .filter(|(k, v)| *k != "query_optimization" && v.is_object())
                .map(|(k, v)| step(k, v, measured))
                .collect()
        })
        .unwrap_or_default();
    let whole = whole_of(&steps);
    let mut summary = Vec::new();
    if let Some(planning) = number_in(&value["query_optimization"]["r_total_time_ms"]) {
        summary.push(t!("db.plan_planning", ms = ms(planning)).to_string());
    }
    if measured {
        if let Some(total) = number_in(&value["query_block"]["r_total_time_ms"]) {
            summary.push(t!("db.plan_execution", ms = ms(total)).to_string());
        }
    } else if whole > 0.0 {
        summary.push(t!("db.plan_total_cost", cost = number(whole)).to_string());
    }
    Plan {
        sql,
        measured,
        summary,
        nodes: finish(steps, whole),
        raw: serde_json::to_string_pretty(value).unwrap_or_else(|_| raw.to_string()),
    }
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
    if value > 0.0 && value < 0.1 {
        format!("{value:.4}")
    } else if value.fract() == 0.0 || value >= 100.0 {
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

/// What is between the parentheses of a step in text: `(cost=0.5..9.1
/// rows=3 width=8)`, `(actual time=0.1..0.2 rows=3 loops=1)`, `(never
/// executed)`. Gives its detail and what it takes with the steps under it
/// (its time over its loops, else its cost).
fn text_measures(groups: &str) -> (String, Option<f64>) {
    let last = |value: &str| {
        value
            .rsplit("..")
            .next()
            .and_then(|v| v.parse::<f64>().ok())
    };
    let (mut cost, mut estimated, mut time, mut rows, mut loops) = (None, None, None, None, None);
    let mut never = false;
    for group in groups.split('(').map(|g| g.trim().trim_end_matches(')')) {
        if group.starts_with("never executed") {
            never = true;
        }
        let actual = group.starts_with("actual");
        for pair in group.split_whitespace() {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            match (key, actual) {
                ("cost", _) => cost = last(value),
                ("rows", false) => estimated = last(value),
                ("time", true) => time = last(value),
                ("rows", true) => rows = last(value),
                ("loops", true) => loops = last(value),
                _ => {}
            }
        }
    }
    if never {
        return (t!("db.plan_never").to_string(), Some(0.0));
    }
    match (time, rows) {
        (Some(time), Some(rows)) => {
            let loops = loops.unwrap_or(1.0);
            let total = time * loops;
            (
                measured_detail(Some(total), rows, loops, estimated),
                Some(total),
            )
        }
        _ => (estimated_detail(cost, estimated), cost),
    }
}

/// A plan in text whose steps begin with `->`, deeper as they go right:
/// what is between parentheses after two spaces is the detail, the other
/// lines are notes of the step above them. The times PostgreSQL gives at
/// the end are the summary.
fn text_tree(text: &str) -> (Vec<Step>, Vec<String>) {
    fn split(line: &str) -> Step {
        let (label, groups) = match line.find("  (") {
            Some(at) => (line[..at].trim(), line[at..].trim()),
            None => (line.trim(), ""),
        };
        let (detail, amount) = text_measures(groups);
        Step {
            node: PlanNode {
                label: label.to_string(),
                detail,
                ..PlanNode::default()
            },
            amount,
            ..Step::default()
        }
    }
    fn at<'a>(roots: &'a mut [Step], path: &[usize]) -> Option<&'a mut Step> {
        let (first, rest) = path.split_first()?;
        let mut node = roots.get_mut(*first)?;
        for i in rest {
            node = node.children.get_mut(*i)?;
        }
        Some(node)
    }
    let mut roots: Vec<Step> = Vec::new();
    let mut summary = Vec::new();
    // The steps open above the current line: (indent, path).
    let mut open: Vec<(usize, Vec<usize>)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let trimmed = line.trim_start();
        let time = |name: &str| {
            trimmed
                .strip_prefix(name)
                .map(|t| t.trim().trim_end_matches("ms").trim().parse::<f64>())
        };
        if let Some(Ok(planning)) = time("Planning Time:") {
            summary.push(t!("db.plan_planning", ms = ms(planning)).to_string());
            continue;
        }
        if let Some(Ok(execution)) = time("Execution Time:") {
            summary.push(t!("db.plan_execution", ms = ms(execution)).to_string());
            continue;
        }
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
                    node.node.notes.push((what, value));
                }
            }
        }
    }
    (roots, summary)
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
        // Its time, its rows, read from the parentheses.
        assert_eq!(
            plan.nodes[0].detail,
            format!("0.200 ms · {}", t!("db.plan_rows", n = "3"))
        );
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
        // Its times, at the end, are the summary.
        let timed: &[&[&str]] = &[
            &["Limit  (cost=0.00..1.03 rows=3 width=4) (actual time=0.010..0.030 rows=3 loops=1)"],
            &["  ->  Seq Scan on t  (cost=0.00..1.03 rows=3 width=4) (actual time=0.010..0.020 rows=3 loops=1)"],
            &["Planning Time: 0.050 ms"],
            &["Execution Time: 0.040 ms"],
        ];
        let plan = read(
            Dialect::Postgres,
            &result("EXPLAIN ANALYZE SELECT * FROM t", &["QUERY PLAN"], timed),
        )
        .unwrap();
        assert_eq!(
            plan.summary,
            vec![
                t!("db.plan_planning", ms = "0.050").to_string(),
                t!("db.plan_execution", ms = "0.040").to_string()
            ]
        );
        assert!(plan.nodes[0].notes.is_empty());
        // Not a plan: its rows stay rows.
        assert!(read(Dialect::Postgres, &result("SELECT 1", &["a"], &[&["1"]])).is_none());
    }

    /// What MySQL 8.4 gives, as it gave it.
    const MYSQL_TREE: &str = "-> Sort: sum(o.total)\n    -> Table scan on <temporary>\n        -> Aggregate using temporary table\n            -> Nested loop inner join  (cost=0.9 rows=1)\n                -> Filter: ((o.total > 1) and (o.c_id is not null))  (cost=0.55 rows=1)\n                    -> Table scan on o  (cost=0.55 rows=3)\n                -> Single-row index lookup on c using PRIMARY (id=o.c_id)  (cost=0.35 rows=1)\n";
    const MYSQL_ANALYZE: &str = "-> Sort: `sum(o.total)`  (actual time=0.998..1 rows=2 loops=1)\n    -> Table scan on <temporary>  (actual time=0.546..0.553 rows=2 loops=1)\n        -> Aggregate using temporary table  (actual time=0.538..0.538 rows=2 loops=1)\n            -> Nested loop inner join  (cost=0.9 rows=1) (actual time=0.354..0.394 rows=3 loops=1)\n                -> Filter: ((o.total > 1) and (o.c_id is not null))  (cost=0.55 rows=1) (actual time=0.099..0.113 rows=3 loops=1)\n                    -> Table scan on o  (cost=0.55 rows=3) (actual time=0.0246..0.0314 rows=3 loops=1)\n                -> Single-row index lookup on c using PRIMARY (id=o.c_id)  (cost=0.35 rows=1) (actual time=0.00745..0.00857 rows=1 loops=3)\n";

    #[test]
    fn the_plan_of_mysql_says_its_costs_and_times() {
        let sql = "EXPLAIN FORMAT=TREE SELECT c.name FROM c";
        let plan = read(Dialect::Mysql, &result(sql, &["EXPLAIN"], &[&[MYSQL_TREE]])).unwrap();
        assert_eq!(plan.sql, "SELECT c.name FROM c");
        assert!(!plan.measured);
        let join = &plan.nodes[0].children[0].children[0].children[0];
        assert_eq!(join.label, "Nested loop inner join");
        assert_eq!(
            join.detail,
            format!(
                "{} · {}",
                t!("db.plan_cost", cost = "0.90"),
                t!("db.plan_rows_est", n = "1")
            )
        );
        // The sort has no cost: no share; the join its own of 0.9.
        assert_eq!(plan.nodes[0].share, None);
        assert!((join.share.unwrap()).abs() < 1e-9);
        assert_eq!(
            plan.summary,
            vec![t!("db.plan_total_cost", cost = "0.90").to_string()]
        );

        let sql = "EXPLAIN ANALYZE SELECT c.name FROM c";
        let plan = read(
            Dialect::Mysql,
            &result(sql, &["EXPLAIN"], &[&[MYSQL_ANALYZE]]),
        )
        .unwrap();
        assert!(plan.measured);
        let sort = &plan.nodes[0];
        assert_eq!(sort.label, "Sort: `sum(o.total)`");
        assert_eq!(
            sort.detail,
            format!("1.0 ms · {}", t!("db.plan_rows", n = "2"))
        );
        assert_eq!(
            plan.summary,
            vec![t!("db.plan_execution", ms = "1.0").to_string()]
        );
        // Three loops: its time is over all of them.
        let lookup = &plan.nodes[0].children[0].children[0].children[0].children[1];
        assert!(lookup.detail.starts_with("0.026 ms"), "{}", lookup.detail);
        assert!(lookup
            .detail
            .contains(&t!("db.plan_loops", n = "3").to_string()));
        // The sort took 0.447 of the 1 ms itself.
        assert!((sort.share.unwrap() - 0.447).abs() < 1e-3);
    }

    /// What DuckDB gives, cut to its steps.
    const DUCKDB_JSON: &str = r#"[{"name": "ORDER_BY", "extra_info": {"Order By": "sum(o.total) ASC", "Estimated Cardinality": "2"},
        "children": [{"name": "HASH_JOIN", "extra_info": {"Join Type": "INNER", "Conditions": "id = c_id", "Estimated Cardinality": "3"},
          "children": [
            {"name": "SEQ_SCAN", "children": [], "extra_info": {"Table": "memory.main.c", "Type": "Sequential Scan", "Projections": ["id", "name"], "Estimated Cardinality": "2"}},
            {"name": "SEQ_SCAN", "children": [], "extra_info": {"Table": "memory.main.o", "Filters": "total>1", "Estimated Cardinality": "3"}}]}]}]"#;
    const DUCKDB_PROFILE: &str = r#"{"planner": {"total_time": 0.0028}, "query": {"total_time": 0.0405},
        "operator": [{"name": "RESULT_COLLECTOR", "timing": 0.0, "intermediate_rows": 0, "extra_info": {}, "children": [
          {"name": "EXPLAIN_ANALYZE", "timing": 0.0, "intermediate_rows": 0, "extra_info": {}, "children": [
            {"name": "ORDER_BY", "timing": 0.0005, "intermediate_rows": 2, "extra_info": {"Order By": "sum(o.total) ASC", "Estimated Cardinality": "2"}, "children": [
              {"name": "HASH_JOIN", "timing": 0.0006, "intermediate_rows": 3, "extra_info": {"Join Type": "LEFT", "Conditions": "id = c_id", "Estimated Cardinality": "300"}, "children": [
                {"name": "SEQ_SCAN", "timing": 0.0003, "intermediate_rows": 2, "extra_info": {"Table": "memory.main.c", "Estimated Cardinality": "2"}, "children": []},
                {"name": "SEQ_SCAN", "timing": 0.0001, "intermediate_rows": 3, "extra_info": {"Table": "memory.main.o", "Estimated Cardinality": "3"}, "children": []}]}]}]}]}]}"#;

    #[test]
    fn the_plan_of_duckdb_is_its_json() {
        let sql = "EXPLAIN (FORMAT JSON) SELECT 1";
        let columns = ["explain_key", "explain_value"];
        let plan = read(
            Dialect::Duckdb,
            &result(sql, &columns, &[&["physical_plan", DUCKDB_JSON]]),
        )
        .unwrap();
        assert!(!plan.measured);
        let join = &plan.nodes[0].children[0];
        assert_eq!(join.label, "Hash join");
        assert_eq!(
            join.notes,
            vec![(t!("db.plan_hash_cond").to_string(), "id = c_id".into())]
        );
        assert_eq!(join.detail, t!("db.plan_rows_est", n = "3"));
        assert_eq!(join.children[0].label, "Seq scan on main.c");
        // What it reads is said, not what it gives back.
        assert!(join.children[0].notes.is_empty());
        assert_eq!(
            join.children[1].notes,
            vec![(t!("db.plan_filter").to_string(), "total>1".into())]
        );
        assert_eq!(join.share, None);

        let sql = "EXPLAIN (ANALYZE, FORMAT JSON) SELECT 1";
        let plan = read(
            Dialect::Duckdb,
            &result(sql, &columns, &[&["analyzed_plan", DUCKDB_PROFILE]]),
        )
        .unwrap();
        assert!(plan.measured);
        // What wraps the query to measure it is not a step.
        let sort = &plan.nodes[0];
        assert_eq!(sort.label, "Order by");
        assert_eq!(
            plan.summary,
            vec![
                t!("db.plan_planning", ms = "2.8").to_string(),
                t!("db.plan_execution", ms = "40.5").to_string()
            ]
        );
        // Each step its own time: the join 0.6 of 1.5 ms.
        let join = &sort.children[0];
        assert_eq!(join.label, "Hash join (left)");
        assert!((join.share.unwrap() - 0.4).abs() < 1e-9);
        assert!(join.detail.starts_with("0.600 ms"));
        // Three rows where three hundred were thought.
        assert!(join
            .detail
            .contains(&t!("db.plan_estimated", n = "300").to_string()));
    }

    /// What MariaDB 11.4 gives, as it gave it.
    const MARIADB_ANALYZE: &str = r#"{"query_optimization": {"r_total_time_ms": 0.214128155},
      "query_block": {"select_id": 1, "cost": 0.01484632, "r_loops": 1, "r_total_time_ms": 0.614994114,
        "filesort": {"sort_key": "sum(o.total)", "r_loops": 1, "r_total_time_ms": 0.025033437, "r_output_rows": 2,
          "temporary_table": {"nested_loop": [
            {"table": {"table_name": "o", "access_type": "ALL", "loops": 1, "r_loops": 1, "rows": 3, "r_rows": 3,
              "cost": 0.0113438, "r_table_time_ms": 0.016598693, "r_other_time_ms": 0.008936215,
              "r_engine_stats": {"pages_accessed": 1}, "filtered": 100, "r_filtered": 100,
              "attached_condition": "o.total > 1 and o.c_id is not null"}},
            {"table": {"table_name": "c", "access_type": "eq_ref", "possible_keys": ["PRIMARY"], "key": "PRIMARY",
              "key_length": "4", "used_key_parts": ["id"], "ref": ["shop.o.c_id"], "loops": 3, "r_loops": 3,
              "rows": 1, "r_rows": 1, "cost": 0.00350252, "r_table_time_ms": 0.007311448,
              "r_other_time_ms": 0.446489799, "r_engine_stats": {"pages_accessed": 3}, "filtered": 100, "r_filtered": 100}}]}}}}"#;

    #[test]
    fn the_plan_of_mariadb_is_its_json() {
        let sql = "EXPLAIN ANALYZE SELECT 1";
        let plan = read(
            Dialect::Mysql,
            &result(sql, &["ANALYZE"], &[&[MARIADB_ANALYZE]]),
        )
        .unwrap();
        assert!(plan.measured);
        assert_eq!(
            plan.summary,
            vec![
                t!("db.plan_planning", ms = "0.214").to_string(),
                t!("db.plan_execution", ms = "0.615").to_string()
            ]
        );
        let block = &plan.nodes[0];
        assert_eq!(block.label, "Query block #1");
        let sort = &block.children[0];
        assert_eq!(sort.label, "Filesort");
        assert_eq!(
            sort.notes,
            vec![(t!("db.plan_sort_key").to_string(), "sum(o.total)".into())]
        );
        let tables = &sort.children[0].children[0];
        assert_eq!(tables.label, "Nested loop");
        let (o, c) = (&tables.children[0], &tables.children[1]);
        assert_eq!(o.label, "Table o (ALL)");
        assert_eq!(c.label, "Table c (eq_ref) using PRIMARY");
        assert!(o.notes.contains(&(
            t!("db.plan_filter").to_string(),
            "o.total > 1 and o.c_id is not null".into()
        )));
        assert!(c.detail.contains(&t!("db.plan_loops", n = "3").to_string()));
        // The lookups of c took the most of it.
        assert!(c.share.unwrap() > 0.7, "{:?}", c.share);
        // Estimated: the costs, the whole of them.
        let estimated = MARIADB_ANALYZE.replace("\"r_", "\"x_").replace(
            "\"query_optimization\": {\"x_total_time_ms\": 0.214128155},",
            "",
        );
        let plan = read(
            Dialect::Mysql,
            &result(
                "EXPLAIN FORMAT=TREE SELECT 1",
                &["EXPLAIN"],
                &[&[&estimated]],
            ),
        )
        .unwrap();
        assert!(!plan.measured);
        assert_eq!(
            plan.summary,
            vec![t!("db.plan_total_cost", cost = "0.0148").to_string()]
        );
    }
}
