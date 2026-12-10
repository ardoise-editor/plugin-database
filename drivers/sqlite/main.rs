//! The SQLite driver of Ardoise's Database panel: a separate program, as
//! the PostgreSQL one, speaking the same protocol. The "database" of a data
//! source is the path of the file.

#[allow(dead_code)]
#[path = "../../src/database/protocol.rs"]
mod protocol;

#[path = "../common/mod.rs"]
mod common;

#[allow(dead_code)]
#[path = "../../src/encoding.rs"]
mod encoding;

#[allow(dead_code)]
#[path = "../../src/database/import.rs"]
mod import;

use common::{Engine, Row, Shape};
use protocol::{
    Column, ColumnDef, ConstraintDef, ConstraintKind, Database, ForeignKey, IndexDef, Kind,
    Reference, Request, Schema, Structure, Table, TableColumn,
};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

fn main() {
    common::main_loop(|request| Session::open(request).map(|s| Box::new(s) as Box<dyn Engine>));
}

struct Session {
    conn: Connection,
    /// The name of the file, for the tree.
    name: String,
    /// A transaction begun by this driver (not one the user ran).
    begun: bool,
    /// When the request being answered must be over (milliseconds after
    /// `epoch`, 0: no limit); SQLite is told to stop what runs past it.
    deadline: std::sync::Arc<std::sync::atomic::AtomicU64>,
    epoch: std::time::Instant,
    limit_ms: u64,
}

impl Session {
    fn open(request: &Request) -> Result<Session, String> {
        let target = &request.target;
        let path = target.database.trim();
        if path.is_empty() {
            return Err("no file: give the path of the SQLite database".to_string());
        }
        if path != ":memory:" && !std::path::Path::new(path).is_file() {
            return Err(format!("{path}: no such file"));
        }
        let flags = if target.read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(path, flags).map_err(clean)?;
        let wait = if target.query_timeout == 0 {
            5000
        } else {
            target.query_timeout * 1000
        };
        conn.busy_timeout(std::time::Duration::from_millis(wait))
            .map_err(clean)?;
        // A real time limit: the statement that runs past it is interrupted
        // (the busy timeout only bounds the wait for a lock).
        let deadline = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let epoch = std::time::Instant::now();
        let seen = deadline.clone();
        conn.progress_handler(
            1000,
            Some(move || {
                let end = seen.load(std::sync::atomic::Ordering::Relaxed);
                end != 0 && epoch.elapsed().as_millis() as u64 >= end
            }),
        )
        .map_err(clean)?;
        conn.execute_batch("PRAGMA foreign_keys = ON")
            .map_err(clean)?;
        if !target.startup_script.trim().is_empty() {
            conn.execute_batch(&target.startup_script).map_err(clean)?;
        }
        let name = std::path::Path::new(path)
            .file_name()
            .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        Ok(Session {
            conn,
            name,
            begun: false,
            deadline,
            epoch,
            limit_ms: target.query_timeout * 1000,
        })
    }
}

fn clean(error: rusqlite::Error) -> String {
    if matches!(
        &error,
        rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ffi::ErrorCode::OperationInterrupted
    ) {
        return "the query was stopped: it ran past the time limit".to_string();
    }
    // What SQLite says alone: the statement it is in is known (shown with
    // its number), it was written out in full after it.
    if let rusqlite::Error::SqlInputError { msg, .. } = &error {
        return msg.clone();
    }
    error.to_string()
}

fn quote(name: &str) -> String {
    protocol::quote_ident(name)
}

/// A value as the driver says it: text, with NULL apart.
fn text_of(value: ValueRef<'_>) -> (Option<String>, bool) {
    match value {
        ValueRef::Null => (None, false),
        ValueRef::Integer(n) => (Some(n.to_string()), true),
        ValueRef::Real(f) => (Some(f.to_string()), true),
        ValueRef::Text(bytes) => (Some(String::from_utf8_lossy(bytes).into_owned()), false),
        ValueRef::Blob(bytes) => (
            Some(format!(
                "x'{}'",
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            )),
            false,
        ),
    }
}

impl Engine for Session {
    fn start_request(&mut self) {
        let end = if self.limit_ms == 0 {
            0
        } else {
            self.epoch.elapsed().as_millis() as u64 + self.limit_ms
        };
        self.deadline
            .store(end, std::sync::atomic::Ordering::Relaxed);
    }

    fn quote(&self, name: &str) -> String {
        quote(name)
    }

    fn same(&self, column: &str, literal: &str) -> String {
        // The text is what the grid shows: a number in a column without
        // affinity, or a blob, is not equal to it as such.
        format!(
            "({column} IS {literal} \
             OR (typeof({column}) = 'integer' AND CAST({column} AS TEXT) = {literal}) \
             OR (typeof({column}) = 'real' AND {column} = CAST({literal} AS REAL)) \
             OR (typeof({column}) = 'blob' AND 'x''' || lower(hex({column})) || '''' = {literal}))"
        )
    }

    fn key_equals(&self, column: &str, literal: &str) -> String {
        self.same(column, literal)
    }

    fn version(&mut self) -> Result<String, String> {
        let version: String = self
            .conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))
            .map_err(clean)?;
        Ok(format!("SQLite {version}"))
    }

    fn tree(&mut self, request: &Request) -> Result<Vec<Database>, String> {
        let started = std::time::Instant::now();
        let sql = "SELECT name, type FROM sqlite_master \
                   WHERE type IN ('table', 'view') AND (?1 OR name NOT LIKE 'sqlite\\_%' ESCAPE '\\') \
                   ORDER BY name";
        let mut statement = self.conn.prepare(sql).map_err(clean)?;
        let tables: Vec<Table> = statement
            .query_map([request.scope.system_schemas], |r| {
                let kind: String = r.get(1)?;
                Ok(Table {
                    name: r.get(0)?,
                    kind: if kind == "view" {
                        Kind::View
                    } else {
                        Kind::Table
                    },
                })
            })
            .map_err(clean)?
            .collect::<Result<_, _>>()
            .map_err(clean)?;
        common::record_internal(sql, started, Some(tables.len() as u64), None);
        Ok(vec![Database {
            name: self.name.clone(),
            current: true,
            schemas: vec![Schema {
                name: "main".to_string(),
                tables,
                ..Schema::default()
            }],
        }])
    }

    fn shape(&mut self, _schema: &str, table: &str) -> Result<Shape, String> {
        let started = std::time::Instant::now();
        let mut statement = self
            .conn
            .prepare(&format!("PRAGMA table_info({})", quote(table)))
            .map_err(clean)?;
        let found: Vec<(String, String, bool, i64)> = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? == 0,
                    r.get::<_, i64>(5)?,
                ))
            })
            .map_err(clean)?
            .collect::<Result<_, _>>()
            .map_err(clean)?;
        common::record_internal(
            &format!("PRAGMA table_info({})", quote(table)),
            started,
            Some(found.len() as u64),
            None,
        );
        if found.is_empty() {
            return Err(format!("{table}: no such table"));
        }
        let mut keyed: Vec<&(String, String, bool, i64)> =
            found.iter().filter(|c| c.3 > 0).collect();
        keyed.sort_by_key(|c| c.3);
        let kind: String = self
            .conn
            .query_row(
                "SELECT type FROM sqlite_master WHERE name = ?1",
                [table],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "table".into());
        Ok(Shape {
            primary_key: keyed.iter().map(|c| c.0.clone()).collect(),
            columns: found
                .iter()
                .map(|(name, kind, nullable, _)| Column {
                    name: name.clone(),
                    kind: kind.clone(),
                    nullable: *nullable,
                })
                .collect(),
            is_table: kind == "table",
            row_id: Some("rowid"),
        })
    }

    fn fetch(&mut self, sql: &str, limit: usize) -> Result<(Vec<String>, Vec<Row>, bool), String> {
        let mut statement = self.conn.prepare(sql).map_err(clean)?;
        let names: Vec<String> = statement.column_names().map(|n| n.to_string()).collect();
        let mut rows = statement.query([]).map_err(clean)?;
        let mut data: Vec<Row> = Vec::new();
        let mut more = false;
        while let Some(row) = rows.next().map_err(clean)? {
            if data.len() > limit {
                more = true;
                break;
            }
            data.push(
                (0..names.len())
                    .map(|i| text_of(row.get_ref_unwrap(i)).0)
                    .collect(),
            );
        }
        Ok((names, data, more))
    }

    fn each(&mut self, sql: &str, sink: &mut common::Sink<'_>) -> Result<(), String> {
        let mut statement = self.conn.prepare(sql).map_err(clean)?;
        let names: Vec<String> = statement.column_names().map(|n| n.to_string()).collect();
        let mut rows = statement.query([]).map_err(clean)?;
        while let Some(row) = rows.next().map_err(clean)? {
            let cells: Vec<(Option<String>, bool)> = (0..names.len())
                .map(|i| text_of(row.get_ref_unwrap(i)))
                .collect();
            let numeric: Vec<bool> = cells.iter().map(|c| c.1).collect();
            sink(&names, &numeric, cells.into_iter().map(|c| c.0).collect())?;
        }
        Ok(())
    }

    fn execute(&mut self, sql: &str) -> Result<u64, String> {
        self.conn.execute_batch(sql).map_err(clean)?;
        Ok(self.conn.changes())
    }

    fn columns_of(&mut self, sql: &str) -> Result<Option<Vec<String>>, String> {
        let statement = self.conn.prepare(sql).map_err(clean)?;
        Ok((statement.column_count() > 0)
            .then(|| statement.column_names().map(|n| n.to_string()).collect()))
    }

    fn begin(&mut self) -> Result<(), String> {
        if self.conn.is_autocommit() {
            self.conn.execute_batch("BEGIN").map_err(clean)?;
            self.begun = true;
        }
        Ok(())
    }

    fn commit(&mut self) -> Result<(), String> {
        if !self.conn.is_autocommit() && self.begun {
            self.conn.execute_batch("COMMIT").map_err(clean)?;
        }
        self.begun = false;
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), String> {
        if !self.conn.is_autocommit() {
            self.conn.execute_batch("ROLLBACK").map_err(clean)?;
        }
        self.begun = false;
        Ok(())
    }

    fn in_transaction(&mut self) -> bool {
        !self.conn.is_autocommit()
    }

    fn structure(&mut self, _schema: &str, table: &str) -> Result<Structure, String> {
        let infos: Vec<(String, String, bool, Option<String>, i64)> = {
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA table_xinfo({})", quote(table)))
                .map_err(clean)?;
            let found: Vec<_> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)? == 0,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(6)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            found
        };
        if infos.is_empty() {
            return Err(format!("{table}: no such table"));
        }
        let mut keyed: Vec<(i64, String)> = {
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA table_info({})", quote(table)))
                .map_err(clean)?;
            let found: Vec<(i64, String)> = s
                .query_map([], |r| Ok((r.get::<_, i64>(5)?, r.get::<_, String>(1)?)))
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            found.into_iter().filter(|(pk, _)| *pk > 0).collect()
        };
        keyed.sort();
        let columns: Vec<ColumnDef> = infos
            .iter()
            .map(|(name, kind, nullable, default, hidden)| ColumnDef {
                name: name.clone(),
                kind: kind.clone(),
                nullable: *nullable,
                default: default.clone(),
                identity: String::new(),
                generated: *hidden >= 2,
                comment: String::new(),
            })
            .collect();
        let mut constraints = Vec::new();
        if !keyed.is_empty() {
            constraints.push(ConstraintDef {
                name: "PRIMARY".into(),
                kind: ConstraintKind::Primary,
                definition: format!(
                    "PRIMARY KEY ({})",
                    keyed
                        .iter()
                        .map(|(_, n)| quote(n))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
        // The foreign keys of the table.
        {
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA foreign_key_list({})", quote(table)))
                .map_err(clean)?;
            let list: Vec<(i64, String, String, Option<String>)> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            let mut ids: Vec<i64> = list.iter().map(|f| f.0).collect();
            ids.dedup();
            for id in ids {
                let mine: Vec<&(i64, String, String, Option<String>)> =
                    list.iter().filter(|f| f.0 == id).collect();
                let target = &mine[0].1;
                constraints.push(ConstraintDef {
                    name: format!("fk_{id}"),
                    kind: ConstraintKind::Foreign,
                    definition: format!(
                        "FOREIGN KEY ({}) REFERENCES {}({})",
                        mine.iter()
                            .map(|f| quote(&f.2))
                            .collect::<Vec<_>>()
                            .join(", "),
                        quote(target),
                        mine.iter()
                            .map(|f| quote(f.3.as_deref().unwrap_or("")))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
        }
        // Indexes: those of a UNIQUE constraint are constraints.
        let mut indexes = Vec::new();
        {
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA index_list({})", quote(table)))
                .map_err(clean)?;
            let list: Vec<(String, bool, String)> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            for (name, unique, origin) in list {
                if origin == "pk" {
                    continue;
                }
                let sql: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT sql FROM sqlite_master WHERE name = ?1",
                        [&name],
                        |r| r.get(0),
                    )
                    .ok()
                    .flatten();
                if origin == "u" {
                    let mut s = self
                        .conn
                        .prepare(&format!("PRAGMA index_info({})", quote(&name)))
                        .map_err(clean)?;
                    let names: Vec<String> = s
                        .query_map([], |r| r.get::<_, String>(2))
                        .map_err(clean)?
                        .collect::<Result<_, _>>()
                        .map_err(clean)?;
                    constraints.push(ConstraintDef {
                        name,
                        kind: ConstraintKind::Unique,
                        definition: format!(
                            "UNIQUE ({})",
                            names
                                .iter()
                                .map(|n| quote(n))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    });
                } else {
                    indexes.push(IndexDef {
                        definition: sql.unwrap_or_default(),
                        name,
                        unique,
                    });
                }
            }
        }
        // The checks, as the statement that made the table writes them.
        let made: Option<String> = self
            .conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        for (i, (name, condition)) in checks(made.as_deref().unwrap_or(""))
            .into_iter()
            .enumerate()
        {
            constraints.push(ConstraintDef {
                name: name.unwrap_or_else(|| format!("check_{}", i + 1)),
                kind: ConstraintKind::Check,
                definition: format!("CHECK ({condition})"),
            });
        }
        // The foreign keys of other tables that point to this one.
        let mut referenced_by = Vec::new();
        let others: Vec<String> = {
            let mut s = self
                .conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'")
                .map_err(clean)?;
            let found: Vec<String> = s
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            found
        };
        for other in others {
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA foreign_key_list({})", quote(&other)))
                .map_err(clean)?;
            let list: Vec<(i64, String, String, Option<String>)> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            let mut ids: Vec<i64> = list.iter().filter(|f| f.1 == table).map(|f| f.0).collect();
            ids.dedup();
            for id in ids {
                let mine: Vec<_> = list.iter().filter(|f| f.0 == id).collect();
                referenced_by.push(Reference {
                    name: format!("fk_{id}"),
                    schema: "main".into(),
                    table: other.clone(),
                    definition: format!(
                        "FOREIGN KEY ({}) REFERENCES {}({})",
                        mine.iter()
                            .map(|f| quote(&f.2))
                            .collect::<Vec<_>>()
                            .join(", "),
                        quote(table),
                        mine.iter()
                            .map(|f| quote(f.3.as_deref().unwrap_or("")))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
        }
        // Its triggers, as they were written.
        let triggers: Vec<String> = self
            .conn
            .prepare(
                "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1 \
                 AND sql IS NOT NULL ORDER BY name",
            )
            .map_err(clean)?
            .query_map([table], |r| r.get::<_, String>(0))
            .map_err(clean)?
            .collect::<Result<_, _>>()
            .map_err(clean)?;
        Ok(Structure {
            columns,
            constraints,
            indexes,
            comment: String::new(),
            referenced_by,
            extra: Box::new(protocol::TableExtra {
                triggers,
                ..Default::default()
            }),
        })
    }

    fn health(&mut self, _request: &Request) -> Result<protocol::Health, String> {
        let started = std::time::Instant::now();
        let number = |sql: &str| -> i64 {
            self.conn
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
        };
        let database_size = number("PRAGMA page_count") * number("PRAGMA page_size");
        common::record_internal("PRAGMA page_count", started, Some(1), None);
        // The bytes of each table and index, when the build can tell.
        let sizes: std::collections::HashMap<String, i64> = (|| -> Result<_, rusqlite::Error> {
            let mut s = self
                .conn
                .prepare("SELECT name, SUM(pgsize) FROM dbstat GROUP BY name")?;
            let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            rows.collect()
        })()
        .unwrap_or_default();
        let names: Vec<String> = {
            let mut s = self
                .conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' \
                     AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name LIMIT 500",
                )
                .map_err(clean)?;
            let rows = s.query_map([], |r| r.get::<_, String>(0)).map_err(clean)?;
            rows.collect::<Result<_, _>>().map_err(clean)?
        };
        let mut tables = Vec::new();
        let mut indexes = Vec::new();
        for name in names {
            let rows = self
                .conn
                .query_row(&format!("SELECT count(*) FROM {}", quote(&name)), [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap_or(0);
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA index_list({})", quote(&name)))
                .map_err(clean)?;
            let listed: Vec<(String, bool, String)> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            let mut indexes_size = 0;
            for (index, unique, origin) in listed {
                let size = sizes.get(&index).copied().unwrap_or(0);
                indexes_size += size;
                indexes.push(protocol::IndexHealth {
                    schema: "main".into(),
                    table: name.clone(),
                    name: index,
                    size,
                    // SQLite does not count the reads of an index.
                    scans: -1,
                    unique,
                    primary: origin == "pk",
                });
            }
            let table_size = sizes.get(&name).copied().unwrap_or(0);
            tables.push(protocol::TableHealth {
                schema: "main".into(),
                name,
                rows,
                table_size,
                indexes_size,
                total_size: table_size + indexes_size,
                dead_rows: 0,
                last_vacuum: String::new(),
                last_analyze: String::new(),
            });
        }
        tables.sort_by(|a, b| b.total_size.cmp(&a.total_size).then(a.name.cmp(&b.name)));
        indexes.sort_by(|a, b| b.size.cmp(&a.size).then(a.name.cmp(&b.name)));
        Ok(protocol::Health {
            database_size,
            tables,
            indexes,
        })
    }

    fn definition(&mut self, request: &Request) -> Result<String, String> {
        let name = &request.table;
        let sql: Option<String> = self
            .conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = ?1",
                [name],
                |r| r.get(0),
            )
            .map_err(|_| format!("{name}: no such table or view"))?;
        let sql = sql.ok_or_else(|| format!("{name}: no definition"))?;
        Ok(format!("{};\n", sql.trim_end().trim_end_matches(';')))
    }

    fn catalog(
        &mut self,
        request: &Request,
    ) -> Result<(Vec<TableColumn>, Vec<ForeignKey>), String> {
        let tables = self.tree(request)?.remove(0).schemas.remove(0).tables;
        let mut columns = Vec::new();
        let mut keys = Vec::new();
        for table in tables {
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA table_info({})", quote(&table.name)))
                .map_err(clean)?;
            let found: Vec<(String, String, i64)> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            columns.extend(found.into_iter().map(|(name, kind, pk)| TableColumn {
                schema: "main".into(),
                table: table.name.clone(),
                name,
                kind,
                key: pk > 0,
            }));
            let mut s = self
                .conn
                .prepare(&format!("PRAGMA foreign_key_list({})", quote(&table.name)))
                .map_err(clean)?;
            let list: Vec<(i64, String, String, Option<String>)> = s
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })
                .map_err(clean)?
                .collect::<Result<_, _>>()
                .map_err(clean)?;
            let mut ids: Vec<i64> = list.iter().map(|f| f.0).collect();
            ids.dedup();
            for id in ids {
                let mine: Vec<_> = list.iter().filter(|f| f.0 == id).collect();
                keys.push(ForeignKey {
                    schema: "main".into(),
                    table: table.name.clone(),
                    columns: mine.iter().map(|f| f.2.clone()).collect(),
                    ref_schema: "main".into(),
                    ref_table: mine[0].1.clone(),
                    ref_columns: mine
                        .iter()
                        .map(|f| f.3.clone().unwrap_or_default())
                        .collect(),
                });
            }
        }
        Ok((columns, keys))
    }
}

/// The `CHECK (…)` of a `CREATE TABLE`, with the name given to each after
/// `CONSTRAINT`: what is between its parentheses. A word inside a text or a
/// quoted name is not one.
fn checks(sql: &str) -> Vec<(Option<String>, String)> {
    // The statement as words and parentheses, texts and names whole.
    let chars: Vec<char> = sql.chars().collect();
    let mut tokens: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        if c == '\'' || c == '"' || c == '`' || c == '[' {
            let close = if c == '[' { ']' } else { c };
            i += 1;
            while i < chars.len() {
                if chars[i] == close {
                    if close != ']' && chars.get(i + 1) == Some(&close) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if c.is_alphanumeric() || c == '_' {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
        } else {
            i += 1;
        }
        let token: String = chars[start..i.min(chars.len())].iter().collect();
        if !token.trim().is_empty() {
            tokens.push((token, start));
        }
    }
    let mut found = Vec::new();
    for (t, (token, _)) in tokens.iter().enumerate() {
        if !token.eq_ignore_ascii_case("check")
            || tokens.get(t + 1).map(|n| n.0.as_str()) != Some("(")
        {
            continue;
        }
        let open = tokens[t + 1].1;
        let mut depth = 0;
        let mut end = None;
        for (token, at) in &tokens[t + 1..] {
            match token.as_str() {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(*at);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { continue };
        let condition: String = chars[open + 1..end].iter().collect();
        let name = (t >= 2 && tokens[t - 2].0.eq_ignore_ascii_case("constraint")).then(|| {
            let n = &tokens[t - 1].0;
            match n.chars().next() {
                Some('"' | '`' | '\'') => n[1..n.len() - 1].to_string(),
                Some('[') => n[1..n.len() - 1].to_string(),
                _ => n.clone(),
            }
        });
        found.push((name, condition.trim().to_string()));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A database file with a few tables.
    fn database() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.db").to_string_lossy().into_owned();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, note TEXT);
             CREATE TABLE \"Order Items\" (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), qty REAL);
             CREATE TABLE log (msg TEXT, at TEXT);
             CREATE UNIQUE INDEX customers_name ON customers (name);
             CREATE INDEX items_customer ON \"Order Items\" (customer_id);
             CREATE VIEW named AS SELECT name FROM customers;
             INSERT INTO customers (id, name, note) VALUES (1, 'Ann', NULL), (2, 'Bob', ''), (3, 'Cé, \"d\"', 'x');
             INSERT INTO \"Order Items\" VALUES (1, 1, 2.5), (2, 1, 3.0);
             INSERT INTO log VALUES ('a', NULL), ('b', 'now');",
        )
        .unwrap();
        (dir, path)
    }

    fn call(path: &str, request: Value) -> Result<Value, String> {
        let mut request = request;
        request["target"] = json!({ "database": path, "dialect": "sqlite" });
        let open = |r: &Request| Session::open(r).map(|s| Box::new(s) as Box<dyn Engine>);
        common::run(&request.to_string(), &mut None, &open, false)
    }

    #[test]
    fn the_checks_of_a_table_are_read() {
        let found = checks(
            "CREATE TABLE t (a INT CHECK (a > 0), \"check\" TEXT DEFAULT 'check (x)', \
             b INT, CONSTRAINT \"b big\" CHECK (b < (a * 2)), [c] INT check(c IN (1, 2)))",
        );
        assert_eq!(
            found,
            vec![
                (None, "a > 0".to_string()),
                (Some("b big".to_string()), "b < (a * 2)".to_string()),
                (None, "c IN (1, 2)".to_string()),
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db").to_string_lossy().into_owned();
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE p (price NUMERIC CHECK (price >= 0))")
            .unwrap();
        let read = call(&path, json!({"op": "structure", "table": "p"})).unwrap();
        let structure: Structure = serde_json::from_value(read["structure"].clone()).unwrap();
        assert_eq!(structure.constraints[0].kind, ConstraintKind::Check);
        assert_eq!(structure.constraints[0].definition, "CHECK (price >= 0)");
    }

    #[test]
    fn the_version_and_the_tree_are_read() {
        let (_dir, path) = database();
        let version = call(&path, json!({"op": "test"})).unwrap();
        assert!(version["version"]
            .as_str()
            .unwrap()
            .starts_with("SQLite 3."));
        let tree = call(&path, json!({"op": "tree"})).unwrap();
        let databases: Vec<Database> = serde_json::from_value(tree["databases"].clone()).unwrap();
        assert_eq!(databases[0].name, "shop.db");
        let tables = &databases[0].schemas[0].tables;
        let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["Order Items", "customers", "log", "named"]);
        assert_eq!(tables[3].kind, Kind::View);
        assert!(call("/no/such/file.db", json!({"op": "test"}))
            .unwrap_err()
            .contains("no such file"));
        assert!(call("", json!({"op": "test"})).is_err());
    }

    #[test]
    fn rows_are_counted_under_a_filter() {
        let (_dir, path) = database();
        let all = call(&path, json!({"op": "count", "table": "customers"})).unwrap();
        assert_eq!(all["total"], 3);
        let some = call(
            &path,
            json!({"op": "count", "table": "customers", "filter": "name LIKE 'B%'",
                   "order": [{"column": "zzz", "desc": false}]}),
        )
        .unwrap();
        assert_eq!(some["total"], 1);
        let query = call(
            &path,
            json!({"op": "count", "sql": "SELECT id FROM customers WHERE id > 1"}),
        )
        .unwrap();
        assert_eq!(query["total"], 2);
        assert!(call(
            &path,
            json!({"op": "count", "table": "customers", "filter": "1; SELECT 2"})
        )
        .is_err());
    }

    #[test]
    fn a_table_is_read_by_pages_sorted_and_filtered() {
        let (_dir, path) = database();
        let page = |extra: Value| {
            let mut r = json!({"op": "rows", "schema": "main", "table": "customers", "limit": 2});
            for (k, v) in extra.as_object().unwrap() {
                r[k] = v.clone();
            }
            call(&path, r).unwrap()
        };
        let first = page(json!({}));
        assert_eq!(first["columns"][0]["name"], "id");
        assert_eq!(first["rows"], json!([["1", "Ann", null], ["2", "Bob", ""]]));
        assert_eq!(first["has_more"], true);
        assert_eq!(first["primary_key"], json!(["id"]));
        assert_eq!(first["editable"], true);
        let second = page(json!({"offset": 2}));
        assert_eq!(second["rows"].as_array().unwrap().len(), 1);
        assert_eq!(second["has_more"], false);
        let sorted = page(json!({"order": [{"column": "name", "desc": true}]}));
        assert_eq!(sorted["rows"][0][1], "Cé, \"d\"");
        let filtered = page(json!({"filter": "name LIKE 'B%'"}));
        assert_eq!(filtered["rows"], json!([["2", "Bob", ""]]));
        assert!(call(&path, json!({"op": "rows", "table": "customers", "limit": 5, "order": [{"column": "zzz", "desc": false}]})).is_err());
        assert!(call(
            &path,
            json!({"op": "rows", "table": "customers", "limit": 5, "filter": "1; DROP TABLE log"})
        )
        .is_err());
        // A table named with a space, a view, a table without a key.
        let items = call(
            &path,
            json!({"op": "rows", "table": "Order Items", "limit": 10}),
        )
        .unwrap();
        assert_eq!(items["rows"][0], json!(["1", "1", "2.5"]));
        let view = call(&path, json!({"op": "rows", "table": "named", "limit": 10})).unwrap();
        assert_eq!(view["editable"], false);
        let log = call(&path, json!({"op": "rows", "table": "log", "limit": 10})).unwrap();
        assert_eq!(log["ctids"], json!(["1", "2"]));
        assert_eq!(
            log["rows"][0],
            json!(["a", null]),
            "the row id is not a column"
        );
        assert_eq!(log["editable"], true);
    }

    #[test]
    fn a_file_has_no_other_session_to_list() {
        let (_dir, path) = database();
        assert!(call(&path, json!({"op": "sessions"}))
            .unwrap_err()
            .contains("not available"));
        assert!(call(&path, json!({"op": "roles"}))
            .unwrap_err()
            .contains("not available"));
    }

    #[test]
    fn the_health_of_a_file_lists_its_tables_and_indexes() {
        let (_dir, path) = database();
        let health = call(&path, json!({"op": "health"})).unwrap()["health"].clone();
        assert!(health["database_size"].as_i64().unwrap() > 0);
        let customers = health["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "customers")
            .expect("the table is listed");
        assert_eq!(customers["rows"], 3);
        let index = health["indexes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "items_customer")
            .expect("the index is listed");
        // SQLite does not count the reads of an index: not known.
        assert_eq!(index["scans"], -1);
        assert_eq!(index["unique"], false);
        let unique = health["indexes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "customers_name")
            .unwrap();
        assert_eq!(unique["unique"], true);
    }

    #[test]
    fn changes_are_all_or_none_and_a_changed_row_is_refused() {
        let (_dir, path) = database();
        let change = |changes: Value| {
            call(
                &path,
                json!({"op": "apply", "schema": "main", "table": "customers", "changes": changes}),
            )
        };
        let done = change(json!([
            {"kind": "update", "key": [["id", "1"]], "set": [["name", "Anna"], ["note", null]]},
            {"kind": "insert", "key": [], "set": [["id", "9"], ["name", "Zed"]]},
            {"kind": "delete", "key": [["id", "2"]], "set": []},
        ]))
        .unwrap();
        assert_eq!(done["applied"], 3);
        let page = call(
            &path,
            json!({"op": "rows", "table": "customers", "limit": 10}),
        )
        .unwrap();
        assert_eq!(page["rows"][0], json!(["1", "Anna", null]));
        assert_eq!(page["rows"].as_array().unwrap().len(), 3);
        // One of them is wrong: nothing is made.
        let refused = change(json!([
            {"kind": "update", "key": [["id", "1"]], "set": [["name", "Again"]]},
            {"kind": "update", "key": [["id", "404"]], "set": [["name", "Nobody"]]},
        ]));
        assert!(refused.unwrap_err().contains("0 rows touched"));
        let page = call(
            &path,
            json!({"op": "rows", "table": "customers", "limit": 10}),
        )
        .unwrap();
        assert_eq!(page["rows"][0][1], "Anna");
        // A quote in a value is a value.
        change(json!([{"kind": "update", "key": [["id", "1"]], "set": [["name", "O'Hara"]]}]))
            .unwrap();
        // A table without a key: the row's place and what it was read with.
        let by_place = |original: Value| {
            call(
                &path,
                json!({"op": "apply", "table": "log", "changes": [
                {"kind": "update", "key": [["rowid", "1"]], "set": [["msg", "A"]], "original": original}]}),
            )
        };
        assert!(by_place(json!([["msg", "changed meanwhile"]])).is_err());
        assert_eq!(
            by_place(json!([["msg", "a"], ["at", null]])).unwrap()["applied"],
            1
        );
        // Read only.
        let mut request = json!({"op": "apply", "table": "customers", "changes": []});
        request["target"] = json!({"database": path, "read_only": true});
        let open = |r: &Request| Session::open(r).map(|s| Box::new(s) as Box<dyn Engine>);
        let refused = common::run(&request.to_string(), &mut None, &open, false);
        assert!(refused.unwrap_err().contains("read-only"));
    }

    #[test]
    fn rows_without_type_affinity_or_with_blobs_are_found_by_what_is_shown() {
        let (_dir, path) = database();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE loose (a, b);
                 INSERT INTO loose VALUES (5, x'9f00'), (2.0, 'z');
                 CREATE TABLE untyped_key (k PRIMARY KEY, v);
                 INSERT INTO untyped_key VALUES (7, 'q');",
            )
            .unwrap();
        let apply = |table: &str, change: Value| {
            call(
                &path,
                json!({"op": "apply", "table": table, "changes": [change]}),
            )
        };
        let done = apply(
            "loose",
            json!({"kind": "update", "key": [["rowid", "1"]], "set": [["a", "6"]],
                   "original": [["a", "5"], ["b", "x'9f00'"]]}),
        )
        .unwrap();
        assert_eq!(done["applied"], 1);
        // The app names the place as PostgreSQL does.
        let done = apply(
            "loose",
            json!({"kind": "delete", "key": [["ctid", "2"]], "set": [],
                   "original": [["a", "2"], ["b", "z"]]}),
        )
        .unwrap();
        assert_eq!(done["applied"], 1);
        let done = apply(
            "untyped_key",
            json!({"kind": "delete", "key": [["k", "7"]], "set": []}),
        )
        .unwrap();
        assert_eq!(done["applied"], 1);
    }

    #[test]
    fn the_console_runs_statements_in_order_and_stops_at_the_first_error() {
        let (_dir, path) = database();
        let answer = call(
            &path,
            json!({"op": "query", "statements": [
                "SELECT id FROM customers",
                "INSERT INTO log VALUES ('c', 'x'); INSERT INTO log VALUES ('d', 'y')",
                "UPDATE customers SET note = 'n' WHERE id < 3",
                "SELEKT 1",
                "SELECT 2",
            ]}),
        )
        .unwrap();
        let results = answer["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        // Writes come after it: read at once, as the rows were before them.
        assert_eq!(results[0]["deferred"], false);
        assert!(!results[0]["rows"].as_array().unwrap().is_empty());
        assert_eq!(results[2]["affected"], 2);
        assert_eq!(answer["failed"]["index"], 3);
        assert!(answer["failed"]["error"]
            .as_str()
            .unwrap()
            .contains("syntax"));
        // Nothing written after it: a reading is left to the tab.
        let answer = call(
            &path,
            json!({"op": "query", "statements": [
                "UPDATE customers SET note = 'm' WHERE id < 2",
                "SELECT id FROM customers",
            ]}),
        )
        .unwrap();
        assert_eq!(answer["results"][1]["deferred"], true);
        // All or none.
        let answer = call(
            &path,
            json!({"op": "query", "transaction": true, "statements": [
            "DELETE FROM log", "BAD"]}),
        )
        .unwrap();
        assert!(answer["failed"].is_object());
        let log = call(&path, json!({"op": "rows", "table": "log", "limit": 10})).unwrap();
        assert!(
            log["rows"].as_array().unwrap().len() >= 2,
            "the delete was undone"
        );
        // A query is paged by wrapping it.
        let page = call(
            &path,
            json!({"op": "rows", "sql": "SELECT name, id FROM customers", "limit": 2,
            "order": [{"column": "id", "desc": true}]}),
        )
        .unwrap();
        assert_eq!(page["rows"][0][1], "3");
        assert_eq!(page["has_more"], true);
        assert_eq!(page["editable"], false);
    }

    #[test]
    fn a_session_that_stays_keeps_its_transaction() {
        let (_dir, path) = database();
        let open = |r: &Request| Session::open(r).map(|s| Box::new(s) as Box<dyn Engine>);
        let mut slot = None;
        let mut ask = |statements: Value| {
            let request =
                json!({"op": "query", "target": {"database": path}, "statements": statements});
            common::run(&request.to_string(), &mut slot, &open, true).unwrap()
        };
        let began = ask(json!(["BEGIN", "DELETE FROM log"]));
        assert_eq!(began["in_transaction"], true);
        let ended = ask(json!(["ROLLBACK"]));
        assert_eq!(ended["in_transaction"], false);
        let count = ask(json!(["SELECT count(*) FROM log"]));
        assert_eq!(count["results"][0]["deferred"], true);
    }

    #[test]
    fn a_csv_and_a_json_file_are_imported_in_one_transaction() {
        let (dir, path) = database();
        let csv = dir.path().join("in.csv");
        std::fs::write(&csv, "name,note\nZed,\"a, b\"\nYan,\n").unwrap();
        let spec = |format: &str, key0: &str, key1: &str| {
            json!({"format": format, "delimiter": ",", "header": true, "file_columns": 2,
                   "empty_null": true,
                   "mapping": [
                       {"index": 0, "key": key0, "column": "name", "kind": "TEXT"},
                       {"index": 1, "key": key1, "column": "note", "kind": "TEXT"}]})
        };
        let done = call(
            &path,
            json!({"op": "import", "schema": "main", "table": "customers",
                   "path": csv.to_string_lossy(), "import": spec("csv", "", "")}),
        )
        .unwrap();
        assert_eq!(done["imported"], 2);
        let json_file = dir.path().join("in.json");
        std::fs::write(&json_file, r#"[{"n": "Xi", "t": 5}, {"n": "Wu"}]"#).unwrap();
        let done = call(
            &path,
            json!({"op": "import", "schema": "main", "table": "customers",
                   "path": json_file.to_string_lossy(), "import": spec("json", "n", "t")}),
        )
        .unwrap();
        assert_eq!(done["imported"], 2);
        let conn = Connection::open(&path).unwrap();
        let note: Option<String> = conn
            .query_row("SELECT note FROM customers WHERE name = 'Zed'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(note.as_deref(), Some("a, b"));
        let empty: Option<String> = conn
            .query_row("SELECT note FROM customers WHERE name = 'Yan'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(empty, None);
        let five: String = conn
            .query_row("SELECT note FROM customers WHERE name = 'Xi'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(five, "5");
        // A duplicate name fails the whole file: nothing of it is kept.
        let again = call(
            &path,
            json!({"op": "import", "schema": "main", "table": "customers",
                   "path": csv.to_string_lossy(), "import": spec("csv", "", "")}),
        );
        assert!(again.is_err());
        let count: i64 = conn
            .query_row("SELECT count(*) FROM customers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 7);
    }

    #[test]
    fn a_truth_goes_into_a_boolean_as_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.db").to_string_lossy().into_owned();
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE flags (name TEXT, on_ BOOLEAN)")
            .unwrap();
        let file = dir.path().join("in.json");
        std::fs::write(
            &file,
            r#"[{"n": "a", "o": true}, {"n": "b", "o": "false"}, {"n": "c", "o": "t"}]"#,
        )
        .unwrap();
        let spec = json!({"format": "json", "delimiter": ",", "header": true, "file_columns": 2,
            "empty_null": false,
            "mapping": [
                {"index": 0, "key": "n", "column": "name", "kind": "TEXT"},
                {"index": 1, "key": "o", "column": "on_", "kind": "BOOLEAN"}]});
        let done = call(
            &path,
            json!({"op": "import", "schema": "main", "table": "flags",
                   "path": file.to_string_lossy(), "import": spec}),
        )
        .unwrap();
        assert_eq!(done["imported"], 3);
        let conn = Connection::open(&path).unwrap();
        let read: Vec<i64> = conn
            .prepare("SELECT on_ FROM flags ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(read, vec![1, 0, 1]);
    }

    #[test]
    fn a_csv_in_windows_1252_is_imported_with_its_accents() {
        let (dir, path) = database();
        let csv = dir.path().join("excel.csv");
        // « Élodie;café » as Excel writes it in French.
        std::fs::write(&csv, b"name;note\n\xc9lodie;caf\xe9\n").unwrap();
        let spec = |encoding: &str| {
            json!({"format": "csv", "delimiter": ";", "header": true, "file_columns": 2,
                   "empty_null": true, "encoding": encoding,
                   "mapping": [
                       {"index": 0, "key": "", "column": "name", "kind": "TEXT"},
                       {"index": 1, "key": "", "column": "note", "kind": "TEXT"}]})
        };
        // Said to be UTF-8 it is refused, in nothing half done.
        let refused = call(
            &path,
            json!({"op": "import", "schema": "main", "table": "customers",
                   "path": csv.to_string_lossy(), "import": spec("UTF-8")}),
        );
        assert!(refused.unwrap_err().contains("not valid UTF-8"));
        let done = call(
            &path,
            json!({"op": "import", "schema": "main", "table": "customers",
                   "path": csv.to_string_lossy(), "import": spec("Windows-1252")}),
        )
        .unwrap();
        assert_eq!(done["imported"], 1);
        let conn = Connection::open(&path).unwrap();
        let note: String = conn
            .query_row(
                "SELECT note FROM customers WHERE name = 'Élodie'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(note, "café");
    }

    #[test]
    fn a_mistake_is_said_without_the_whole_statement_after_it() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (a)").unwrap();
        let said = clean(conn.execute_batch("CREATE TABLE t (b)").unwrap_err());
        assert_eq!(said, "table t already exists");
        let said = clean(conn.prepare("SELEC 1").unwrap_err());
        assert!(
            said.contains("syntax error") && !said.contains("offset"),
            "{said}"
        );
    }

    #[test]
    fn a_dump_restores_into_an_empty_file_with_the_same_rows() {
        let (dir, path) = database();
        let sql = dir.path().join("backup.sql");
        let done = call(
            &path,
            json!({"op": "dump", "path": sql.to_string_lossy(), "tool": {"format": "plain"}}),
        )
        .unwrap();
        assert!(done["size"].as_u64().unwrap() > 0);
        let text = std::fs::read_to_string(&sql).unwrap();
        assert!(text.contains("CREATE TABLE customers"), "{text}");
        assert!(text.contains("INSERT INTO \"customers\""), "{text}");
        // Into a fresh file: the tables, the rows (a quote, a NULL, a comma).
        let other = dir.path().join("fresh.db");
        Connection::open(&other).unwrap();
        let other_path = other.to_string_lossy().into_owned();
        call(
            &other_path,
            json!({"op": "restore", "path": sql.to_string_lossy()}),
        )
        .unwrap();
        let (a, b) = (
            Connection::open(&path).unwrap(),
            Connection::open(&other).unwrap(),
        );
        let rows = |c: &Connection| -> Vec<(i64, String, Option<String>)> {
            c.prepare("SELECT id, name, note FROM customers ORDER BY id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(rows(&a), rows(&b));
        assert_eq!(rows(&b).len(), 3);
        let items: i64 = b
            .query_row("SELECT count(*) FROM \"Order Items\"", [], |r| r.get(0))
            .unwrap();
        assert_eq!(items, 2);
        // One table only, and the structure alone.
        let one = dir.path().join("one.sql");
        call(
            &path,
            json!({"op": "dump", "table": "log", "path": one.to_string_lossy(),
                   "tool": {"schema_only": true}}),
        )
        .unwrap();
        let text = std::fs::read_to_string(&one).unwrap();
        assert!(
            text.contains("CREATE TABLE log") && !text.contains("INSERT"),
            "{text}"
        );
    }

    #[test]
    fn a_query_that_runs_past_the_time_limit_is_interrupted() {
        let (_dir, path) = database();
        let open = |r: &Request| Session::open(r).map(|s| Box::new(s) as Box<dyn Engine>);
        let mut slot = None;
        let request = json!({"op": "query", "target": {"database": path, "query_timeout": 1},
            "statements": ["CREATE TEMP TABLE big AS WITH RECURSIVE c(x) AS \
                            (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT x FROM c"]});
        let started = std::time::Instant::now();
        let answer = common::run(&request.to_string(), &mut slot, &open, true);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let shown = format!("{answer:?}");
        assert!(shown.contains("time limit"), "{shown}");
    }

    #[test]
    fn a_commit_that_fails_leaves_no_transaction_and_a_retry_writes_once() {
        let (_dir, path) = database();
        let open = |r: &Request| Session::open(r).map(|s| Box::new(s) as Box<dyn Engine>);
        let mut slot = None;
        let mut ask = |request: Value| {
            let mut request = request;
            request["target"] = json!({"database": path, "query_timeout": 1});
            common::run(&request.to_string(), &mut slot, &open, true)
        };
        let insert = json!({"op": "apply", "table": "log", "changes": [
            {"kind": "insert", "key": [], "set": [["msg", "once"]]}]});
        // A reader holds the file: the commit waits for it, then gives up.
        let reader = Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader
            .query_row("SELECT count(*) FROM log", [], |r| r.get(0))
            .unwrap();
        assert!(ask(insert.clone()).is_err());
        let console = json!({"op": "query", "transaction": true, "statements": [
            "INSERT INTO log VALUES ('console', NULL)"]});
        assert!(ask(console).is_err());
        reader.execute_batch("COMMIT").unwrap();
        let ended = ask(json!({"op": "query", "statements": ["SELECT 1"]})).unwrap();
        assert_eq!(ended["in_transaction"], false);
        assert_eq!(ask(insert).unwrap()["applied"], 1);
        let count: i64 = reader
            .query_row(
                "SELECT count(*) FROM log WHERE msg IN ('once', 'console')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn the_rows_are_exported_as_csv_and_json_with_nulls_apart() {
        let (dir, path) = database();
        let csv = dir.path().join("out.csv").to_string_lossy().into_owned();
        let done = call(
            &path,
            json!({"op": "export", "table": "customers", "format": "csv", "path": csv}),
        )
        .unwrap();
        assert_eq!(done["exported"], 3);
        assert_eq!(
            std::fs::read_to_string(&csv).unwrap(),
            "id,name,note\n1,Ann,\n2,Bob,\"\"\n3,\"Cé, \"\"d\"\"\",x\n"
        );
        let json_path = dir.path().join("out.json").to_string_lossy().into_owned();
        call(&path, json!({"op": "export", "sql": "SELECT id, note FROM customers WHERE id < 3", "format": "json", "path": json_path})).unwrap();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(
            written,
            json!([{"id": 1, "note": null}, {"id": 2, "note": ""}])
        );
        // A file that cannot be written leaves nothing and says why.
        assert!(call(
            &path,
            json!({"op": "export", "table": "log", "format": "csv", "path": "/no/such/dir/x.csv"})
        )
        .is_err());
    }

    #[test]
    fn the_structure_the_definition_and_the_catalog_are_read() {
        let (_dir, path) = database();
        let s = call(&path, json!({"op": "structure", "table": "Order Items"})).unwrap();
        let structure: Structure = serde_json::from_value(s["structure"].clone()).unwrap();
        assert_eq!(structure.columns[1].name, "customer_id");
        assert_eq!(structure.columns[2].kind, "REAL");
        assert!(structure
            .constraints
            .iter()
            .any(|c| c.kind == ConstraintKind::Primary));
        assert!(structure
            .constraints
            .iter()
            .any(|c| c.kind == ConstraintKind::Foreign
                && c.definition.contains("REFERENCES \"customers\"")));
        assert_eq!(structure.indexes[0].name, "items_customer");
        assert!(structure.extra.triggers.is_empty());
        // A trigger, as it was written.
        let trigger = "CREATE TRIGGER stamp AFTER INSERT ON customers BEGIN SELECT 1; END";
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!("{trigger};"))
            .unwrap();
        let c = call(&path, json!({"op": "structure", "table": "customers"})).unwrap();
        let customers: Structure = serde_json::from_value(c["structure"].clone()).unwrap();
        assert_eq!(customers.extra.triggers, vec![trigger.to_string()]);
        let c = call(&path, json!({"op": "structure", "table": "customers"})).unwrap();
        let customers: Structure = serde_json::from_value(c["structure"].clone()).unwrap();
        assert!(customers
            .indexes
            .iter()
            .any(|i| i.unique && i.name == "customers_name"));
        assert_eq!(customers.referenced_by[0].table, "Order Items");
        assert!(!customers.columns[1].nullable);
        let d = call(
            &path,
            json!({"op": "definition", "table": "named", "object": "view"}),
        )
        .unwrap();
        assert!(d["definition"]
            .as_str()
            .unwrap()
            .starts_with("CREATE VIEW named AS SELECT name"));
        let catalog = call(&path, json!({"op": "columns"})).unwrap();
        let keys: Vec<ForeignKey> =
            serde_json::from_value(catalog["foreign_keys"].clone()).unwrap();
        assert_eq!(
            (keys[0].table.as_str(), keys[0].ref_table.as_str()),
            ("Order Items", "customers")
        );
        let columns: Vec<TableColumn> = serde_json::from_value(catalog["columns"].clone()).unwrap();
        assert!(columns
            .iter()
            .any(|c| c.table == "customers" && c.name == "note"));
        // The key is the one of the table.
        assert!(columns
            .iter()
            .filter(|c| c.table == "customers")
            .all(|c| c.key == (c.name == "id")));
    }
}
