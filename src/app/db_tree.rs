//! What the tree of the data sources and the grid add to the base: the
//! structure of a table in the tree, its DDL, a new table or schema, the rows
//! a row is linked to, a value shown whole, the width of a column.

use super::Task;

use super::{App, Message};
use crate::database::designer::Designer;
use crate::database::{self, ddl, AlterKind, DbMsg, NewSchema, TableKey, TableRef, TextView};

fn key_name(key: &TableKey) -> String {
    if key.2 == "public" {
        key.3.clone()
    } else {
        format!("{}.{}", key.2, key.3)
    }
}

/// A value for the viewer: JSON is indented, the rest is as it is.
pub(super) fn readable(value: &str) -> String {
    let trimmed = value.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(value) {
            if let Ok(pretty) = serde_json::to_string_pretty(&json) {
                return pretty;
            }
        }
    }
    value.to_string()
}

impl App {
    /// Reads the structure of a table (for the tree, the DDL, the links).
    pub(super) fn db_read_structure(&mut self, key: TableKey, show: bool) -> Task<Message> {
        let Some(params) = self.db_params(key.0, false) else {
            return Task::none();
        };
        let table = TableRef {
            database: key.1.clone(),
            schema: key.2.clone(),
            table: key.3.clone(),
        };
        Task::perform(database::structure(params, table), move |done| {
            Message::Db(DbMsg::StructureRead(key.clone(), show, done))
        })
    }

    pub(super) fn db_tree_message(&mut self, msg: DbMsg) -> Task<Message> {
        match msg {
            DbMsg::NewTable(conn, database, schema) => {
                let dialect = self
                    .db
                    .connection(conn)
                    .map(|c| c.dialect)
                    .unwrap_or_default();
                self.db.designer =
                    Some(Designer::for_new_table(conn, database, schema).for_dialect(dialect));
                Task::none()
            }
            DbMsg::ShowDiagram(conn, database, schema) => {
                let Some(params) = self.db_params(conn, false) else {
                    return self.db_ask_password(conn);
                };
                Task::perform(database::table_columns(params, database), move |done| {
                    Message::Db(DbMsg::DiagramLoaded(schema.clone(), done))
                })
            }
            DbMsg::DiagramLoaded(schema, done) => {
                match done.result {
                    Ok(catalog) => {
                        let diagram = database::diagram::build(&catalog, &schema);
                        if diagram.tables.is_empty() {
                            self.set_status(t!("db.diagram_empty"), false);
                        } else {
                            let mermaid = database::diagram::to_mermaid(&diagram);
                            // The tab says what it shows, as the tab of a
                            // table does: "Diagram of public".
                            let title = t!("db.diagram_title", schema = schema).to_string();
                            self.diagram = Some(database::diagram::Shown {
                                title: schema,
                                diagram,
                                mermaid,
                            });
                            return Task::effect(crate::task::Effect::OpenTab(
                                crate::ui::DIAGRAM.into(),
                                title,
                                None,
                            ));
                        }
                    }
                    Err(error) => self.set_status(error, true),
                }
                Task::none()
            }
            DbMsg::PlanToggle(place) => {
                if let Some(plan) = self.plan.as_mut() {
                    if !plan.folded.remove(&place) {
                        plan.folded.insert(place);
                    }
                }
                Task::none()
            }
            DbMsg::CopyDiagram => {
                let Some(text) = self.diagram.as_ref().map(|d| d.mermaid.clone()) else {
                    return Task::none();
                };
                self.set_status(t!("db.diagram_copied"), false);
                crate::task::copy(text)
            }
            DbMsg::NewSchema(conn, database) => {
                self.db.new_schema = Some(NewSchema {
                    conn,
                    database,
                    name: String::new(),
                    running: false,
                    error: None,
                });
                Task::none()
            }
            DbMsg::SchemaName(name) => {
                if let Some(n) = self.db.new_schema.as_mut().filter(|n| !n.running) {
                    n.name = name;
                    n.error = None;
                }
                Task::none()
            }
            DbMsg::SchemaClose => {
                if self.db.new_schema.as_ref().is_some_and(|n| !n.running) {
                    self.db.new_schema = None;
                }
                Task::none()
            }
            DbMsg::SchemaCreate => {
                let Some(n) = self.db.new_schema.as_mut() else {
                    return Task::none();
                };
                if n.running || n.name.trim().is_empty() {
                    return Task::none();
                }
                n.running = true;
                n.error = None;
                // Quoted as its system quotes (MySQL: backticks).
                let conn = n.conn;
                let dialect = self
                    .db
                    .connection(conn)
                    .map(|c| c.dialect)
                    .unwrap_or_default();
                let Some(n) = self.db.new_schema.as_ref() else {
                    return Task::none();
                };
                let statement = database::ddl::create_schema(dialect, &n.name);
                let target = (n.conn, n.database.clone(), n.name.trim().to_string());
                self.admin_run_schema(target, statement)
            }
            DbMsg::ToggleTable(conn, database, schema, table) => {
                let key = format!("{conn}/{database}/{schema}/{table}");
                if self.db.open.remove(&key) {
                    return Task::none();
                }
                self.db.open.insert(key);
                let table_key = (conn, database, schema, table);
                if self.db.structures.contains_key(&table_key) {
                    return Task::none();
                }
                self.db_read_structure(table_key, false)
            }
            DbMsg::StructureRead(key, show, done) => {
                let log = self.db_log(key.0, &done.executed);
                match done.result {
                    Ok(structure) => {
                        if show {
                            self.db.text = Some(TextView {
                                title: key_name(&key),
                                text: ddl::table_ddl(&key.2, &key.3, &structure),
                                sql: true,
                                image: None,
                                source: Some((key.0, key.1.clone())),
                            });
                        }
                        for tab in self.db_tabs.values_mut() {
                            if (tab.conn, &tab.database, &tab.schema, &tab.table)
                                == (key.0, &key.1, &key.2, &key.3)
                            {
                                tab.structure = Some(structure.clone());
                            }
                        }
                        self.db.structures.insert(key, structure);
                    }
                    Err(error) => {
                        if show {
                            self.db.text = Some(TextView {
                                title: key_name(&key),
                                text: error,
                                sql: false,
                                image: None,
                                source: None,
                            });
                        }
                    }
                }
                log
            }
            DbMsg::ShowDdl(conn, database, schema, table) => {
                let key = (conn, database, schema, table);
                if let Some(structure) = self.db.structures.get(&key) {
                    self.db.text = Some(TextView {
                        title: key_name(&key),
                        text: ddl::table_ddl(&key.2, &key.3, structure),
                        sql: true,
                        image: None,
                        source: Some((key.0, key.1.clone())),
                    });
                    return Task::none();
                }
                self.db_read_structure(key, true)
            }
            DbMsg::SeedOpen(conn, database, schema, table) => {
                let Some(params) = self.db_params(conn, false) else {
                    return self.db_ask_password(conn);
                };
                let key = (conn, database.clone(), schema.clone(), table.clone());
                let at = TableRef {
                    database,
                    schema,
                    table,
                };
                Task::perform(database::structure(params, at), move |done| {
                    Message::Db(DbMsg::SeedRead(key.clone(), done))
                })
            }
            DbMsg::SeedRead(key, done) => {
                let log = self.db_log(key.0, &done.executed);
                match done.result {
                    Ok(structure) => {
                        let dialect = self
                            .db
                            .connection(key.0)
                            .map_or_else(Default::default, |c| c.dialect);
                        let sql = database::seed::insert_rows(
                            dialect,
                            &key.2,
                            &key.3,
                            &structure,
                            database::seed::ROWS,
                        );
                        let on = self.db_console_to(key.0, key.1.clone());
                        self.db.console.append_query(&sql);
                        self.db.console.save();
                        self.db.console.tab = database::console::ConsoleTab::Queries;
                        return Task::batch([log, on, self.db_show_console(true)]);
                    }
                    Err(error) => self.set_status(error, true),
                }
                log
            }
            DbMsg::ShowDefinition(conn, database, schema, name, kind) => {
                let Some(params) = self.db_params(conn, false) else {
                    return self.db_ask_password(conn);
                };
                let table = database::TableRef {
                    database: database.clone(),
                    schema: schema.clone(),
                    table: name.clone(),
                };
                Task::perform(database::definition(params, table, kind), move |done| {
                    Message::Db(DbMsg::Definition(
                        conn,
                        database.clone(),
                        schema.clone(),
                        name.clone(),
                        done,
                    ))
                })
            }
            DbMsg::ShowFunction(conn, database, schema, name, args) => {
                let Some(params) = self.db_params(conn, false) else {
                    return self.db_ask_password(conn);
                };
                let shown = (database.clone(), schema.clone(), name.clone());
                Task::perform(
                    database::function_definition(params, database, schema, name, args),
                    move |done| {
                        Message::Db(DbMsg::Definition(
                            conn,
                            shown.0.clone(),
                            shown.1.clone(),
                            shown.2.clone(),
                            done,
                        ))
                    },
                )
            }
            DbMsg::Definition(conn, database, schema, name, done) => {
                let log = self.db_log(conn, &done.executed);
                let sql = done.result.is_ok();
                self.db.text = Some(TextView {
                    title: format!("{schema}.{name}"),
                    text: match done.result {
                        Ok(text) => text,
                        Err(error) => error,
                    },
                    sql,
                    image: None,
                    source: Some((conn, database)),
                });
                log
            }
            DbMsg::TreeFilter(text) => {
                self.db.tree_filter = text;
                Task::none()
            }
            DbMsg::ViewValue(path, row, col) => {
                if let Some(tab) = self.db_tabs.get(&path) {
                    if let Some(page) = &tab.page {
                        let title = page
                            .columns
                            .get(col)
                            .map(|c| c.name.clone())
                            .unwrap_or_default();
                        let value = tab.pending.value(page, row, col).unwrap_or_default();
                        // Bytes are shown as bytes: what they are, a dump of
                        // them, and the picture when they are one.
                        let (title, text, image) = match database::binary::bytes_of(value) {
                            Some(bytes) => {
                                let what = database::binary::kind_of(&bytes)
                                    .map_or_else(String::new, |(name, _)| format!(", {name}"));
                                (
                                    format!(
                                        "{title} ({}{what})",
                                        database::human_size(bytes.len() as i64)
                                    ),
                                    database::binary::hex_dump(&bytes),
                                    database::binary::image_svg(&bytes),
                                )
                            }
                            None => (title, readable(value), None),
                        };
                        self.db.text = Some(TextView {
                            title,
                            text,
                            sql: false,
                            image,
                            source: None,
                        });
                    }
                }
                Task::none()
            }
            DbMsg::CopyRow(path, row) => {
                let Some(tab) = self.db_tabs.get(&path) else {
                    return Task::none();
                };
                let Some(page) = &tab.page else {
                    return Task::none();
                };
                let line: Vec<String> = (0..page.columns.len())
                    .map(|c| tab.pending.value(page, row, c).unwrap_or("").to_string())
                    .collect();
                crate::task::copy(line.join("\t"))
            }
            DbMsg::CopyCell(path, row, col) => {
                let value = self.db_tabs.get(&path).and_then(|tab| {
                    let page = tab.page.as_ref()?;
                    tab.pending.value(page, row, col).map(str::to_string)
                });
                match value {
                    Some(value) => crate::task::copy(value),
                    None => Task::none(),
                }
            }
            DbMsg::CopySelection(path, format) => {
                let Some(tab) = self.db_tabs.get(&path) else {
                    return Task::none();
                };
                let Some(page) = &tab.page else {
                    return Task::none();
                };
                let Some(cell) = tab.selected else {
                    return Task::none();
                };
                let (from, to) = tab.block().unwrap_or((cell, cell));
                let table = tab.table_ref();
                let name = format!(
                    "{}.{}",
                    database::protocol::quote_ident_in(tab.dialect, &table.schema),
                    database::protocol::quote_ident_in(tab.dialect, &table.table)
                );
                crate::task::copy(database::grid::block_text(
                    page,
                    &tab.pending,
                    from,
                    to,
                    format,
                    &name,
                    tab.dialect,
                ))
            }
            DbMsg::TextToConsole => {
                if self.db.text.as_ref().is_some_and(|v| v.sql) {
                    let view = self.db.text.take().expect("checked");
                    // To the console of the data source it is written for.
                    let on = match view.source.clone() {
                        Some((conn, database)) => self.db_console_to(conn, database),
                        None => Task::none(),
                    };
                    self.db.console.append_query(&view.text);
                    self.db.console.save();
                    self.db.console.tab = database::console::ConsoleTab::Queries;
                    return Task::batch([on, self.db_show_console(true)]);
                }
                Task::none()
            }
            DbMsg::TextCopy => match &self.db.text {
                Some(view) => crate::task::copy(view.text.clone()),
                None => Task::none(),
            },
            DbMsg::ShowLinks(view) => {
                self.db.links = Some(*view);
                Task::none()
            }
            DbMsg::OpenRelated(conn, database, schema, table, filter) => {
                self.db.links = None;
                self.db_open_table_with(conn, database, schema, table, Some(filter))
            }
            _ => Task::none(),
        }
    }

    /// Runs `CREATE SCHEMA`.
    fn admin_run_schema(
        &mut self,
        target: (u64, String, String),
        statement: String,
    ) -> Task<Message> {
        let (conn, database, name) = target;
        let Some(params) = self.db_params(conn, false) else {
            if let Some(n) = self.db.new_schema.as_mut() {
                n.running = false;
            }
            return self.db_ask_password(conn);
        };
        let target_db = database.clone();
        Task::perform(
            database::run_statements_in(params, target_db, vec![statement]),
            move |done| {
                Message::Db(DbMsg::Altered(Box::new(database::Altered {
                    what: AlterKind::Schema,
                    conn,
                    database: database.clone(),
                    schema: name.clone(),
                    table: String::new(),
                    done,
                })))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn json_is_indented_and_the_rest_is_left_alone() {
        assert_eq!(
            readable("{\"a\":[1,2]}"),
            "{\n  \"a\": [\n    1,\n    2\n  ]\n}"
        );
        assert_eq!(readable("[1]"), "[\n  1\n]");
        assert_eq!(readable("{not json"), "{not json");
        assert_eq!(readable("plain text"), "plain text");
    }
}
