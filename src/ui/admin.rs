//! The windows of the tool, each in a tab: the table designer, the health of
//! a database, an import, a copy of a table, a backup or a restore, the ER
//! diagram; and in one tab, what waits for an answer (a drop, an SSH key, a
//! new schema), a text to read whole and the rows a row is linked to.

use ardoise_plugin::ui::{
    column, fill, footer, image, row, scroll, separator, text, ButtonStyle, MenuItem, Node,
    TextStyle,
};

use super::Ui;
use crate::database::designer::{common_types, Designer, DesignerTab, Load, Problem, ON_DELETE};
use crate::database::human_size;
use crate::database::import::{delimiter_name, Format, DELIMITERS, ENCODINGS};
use crate::database::protocol::{self, quote_ident, ConstraintKind, Kind};
use crate::database::{
    BackupFlag, ColField, ConField, ConfirmAction, CopyField, CopyTable, DbMsg, DesignerMsg,
    HealthTab, HealthView, IdxField, Import, State,
};

fn say(msg: DesignerMsg) -> DbMsg {
    DbMsg::Designer(msg)
}

fn heading(label: String) -> Node {
    text(label).style(TextStyle::Heading)
}

fn muted(label: String) -> Node {
    text(label).style(TextStyle::Muted)
}

// ─── The titles of the windows (the frame of the popin draws them) ─────────

pub fn designer_title(d: &Designer) -> String {
    if d.creating {
        t!("db.designer_new_title", schema = d.schema.as_str()).to_string()
    } else {
        let full = format!("{}.{}", d.schema, d.table);
        t!("db.designer_title", name = full.as_str()).to_string()
    }
}

pub fn health_title(view: &HealthView) -> String {
    t!("db.health_title", name = view.database.as_str()).to_string()
}

pub fn import_title(im: &Import) -> String {
    // With its schema: two schemas may have a table of the name.
    let table = if im.schema.is_empty() {
        im.table.clone()
    } else {
        format!("{}.{}", im.schema, im.table)
    };
    t!("db.import_title", table = table).to_string()
}

pub fn copy_title(state: &State, copy: &CopyTable) -> String {
    let source = state
        .connections
        .iter()
        .find(|c| c.id == copy.from.0)
        .map(|c| c.label())
        .unwrap_or_default();
    t!(
        "db.copy_title",
        table = copy.from.3.as_str(),
        source = source.as_str()
    )
    .to_string()
}

pub fn backup_title(b: &crate::database::Backup) -> String {
    let scope = if !b.table.is_empty() {
        format!("{}.{}", b.schema, b.table)
    } else if !b.schema.is_empty() {
        b.schema.clone()
    } else {
        b.database.clone()
    };
    if b.restore {
        t!("db.restore_title", database = b.database.as_str()).to_string()
    } else {
        t!("db.backup_title", scope = scope.as_str()).to_string()
    }
}

/// The title of what waits for an answer, in the order `small` shows them.
pub fn small_title(state: &State) -> String {
    if state.console.guard.is_some() {
        return t!("db.guard_title").to_string();
    }
    if let Some(s) = &state.search_all {
        let name = if s.schema.is_empty() {
            s.database.as_str()
        } else {
            s.schema.as_str()
        };
        return t!("db.search_all_title", name = name).to_string();
    }
    if let Some(c) = &state.compare {
        return t!("db.compare_title", name = c.schema.as_str()).to_string();
    }
    if let Some(c) = &state.confirm {
        let name = format!("{}.{}", c.schema, c.table);
        return match c.action {
            ConfirmAction::Drop => t!("db.confirm_drop_title", name = name.as_str()),
            ConfirmAction::Empty => t!("db.confirm_empty_title", name = name.as_str()),
        }
        .to_string();
    }
    if let Some(t) = &state.ssh_trust {
        return t!("db.ssh_trust_title", host = t.host.as_str(), port = t.port).to_string();
    }
    if state.new_schema.is_some() {
        return t!("db.new_schema_title").to_string();
    }
    if state.links.is_some() {
        return t!("db.links_title").to_string();
    }
    match &state.text {
        Some(view) => view.title.clone(),
        None => t!("db.text_title").to_string(),
    }
}

/// A control with its label above it (small, muted).
fn labelled(label: String, node: Node) -> Node {
    column([muted(label), node]).spacing(4.0)
}

fn kind_name(kind: Kind) -> String {
    match kind {
        Kind::Table => t!("db.kind_table"),
        Kind::View => t!("db.kind_view"),
        Kind::Matview => t!("db.kind_matview"),
        Kind::Foreign => t!("db.kind_foreign"),
    }
    .to_string()
}

// ─── Designer ──────────────────────────────────────────────────────────────

fn tab_label(tab: DesignerTab) -> String {
    match tab {
        DesignerTab::Columns => t!("db.dtab_columns"),
        DesignerTab::Constraints => t!("db.dtab_constraints"),
        DesignerTab::Indexes => t!("db.dtab_indexes"),
        DesignerTab::General => t!("db.dtab_general"),
        DesignerTab::Sql => t!("db.dtab_sql"),
    }
    .to_string()
}

fn problem_text(problem: &Problem) -> String {
    match problem {
        Problem::EmptyTableName => t!("db.dp_empty_table").to_string(),
        Problem::EmptySchema => t!("db.dp_empty_schema").to_string(),
        Problem::NoColumns => t!("db.dp_no_columns").to_string(),
        Problem::EmptyColumnName => t!("db.dp_empty_column").to_string(),
        Problem::DuplicateColumn(name) => t!("db.dp_duplicate", name = name.as_str()).to_string(),
        Problem::EmptyType(name) => t!("db.dp_empty_type", name = name.as_str()).to_string(),
        Problem::NeedsColumns => t!("db.dp_needs_columns").to_string(),
        Problem::NeedsReference => t!("db.dp_needs_reference").to_string(),
        Problem::NeedsExpression => t!("db.dp_needs_expression").to_string(),
        Problem::SeveralKeys => t!("db.dp_several_keys").to_string(),
        Problem::DuckdbConstraint => t!("db.dp_duckdb_constraint").to_string(),
    }
}

fn constraint_label(kind: ConstraintKind) -> String {
    match kind {
        ConstraintKind::Primary => t!("db.dcon_primary"),
        ConstraintKind::Unique => t!("db.dcon_unique"),
        ConstraintKind::Foreign => t!("db.dcon_foreign"),
        ConstraintKind::Check => t!("db.dcon_check"),
        ConstraintKind::Other => t!("db.dcon_other"),
    }
    .to_string()
}

pub fn designer(ui: &mut Ui, d: &Designer) -> Node {
    let tabs = ui.tabs("designer_tab", &DesignerTab::ALL, d.tab, tab_label, |tab| {
        say(DesignerMsg::Tab(tab))
    });
    let content = if d.load == Load::Loading {
        muted(t!("db.designer_loading").to_string())
    } else {
        match d.tab {
            DesignerTab::Columns => columns_tab(ui, d),
            DesignerTab::Constraints => constraints_tab(ui, d),
            DesignerTab::Indexes => indexes_tab(ui, d),
            DesignerTab::General => general_tab(ui, d),
            DesignerTab::Sql => sql_tab(d),
        }
    };
    let problem = d.problem();
    let changes = d.has_changes();
    let status = match (&d.error, &problem) {
        (Some(error), _) => text(error.clone()).style(TextStyle::Error),
        (None, Some(problem)) if changes => text(problem_text(problem)).style(TextStyle::Error),
        _ if d.load == Load::Running => muted(t!("db.confirm_running").to_string()),
        _ => text(""),
    };
    let ready = d.load == Load::Ready && changes && problem.is_none();
    let apply = if d.creating {
        t!("db.dcreate")
    } else {
        t!("db.dapply")
    };
    column([
        tabs,
        scroll(content),
        status,
        footer(
            [],
            [
                ui.button(t!("db.cancel_dialog").to_string(), say(DesignerMsg::Close)),
                ui.button_if(apply.to_string(), ready.then_some(say(DesignerMsg::Apply)))
                    .button_style(ButtonStyle::Primary),
            ],
        ),
    ])
    .spacing(12.0)
}

/// The widths of the columns of the designer, the same for the titles and
/// the fields under them: the name, the type (its field and its list), not
/// null. The default takes the rest; the comments are in General.
const COL_NAME: f32 = 130.0;
const COL_TYPE: f32 = 170.0;
const COL_PICK: f32 = 34.0;
const COL_NULL: f32 = 56.0;
const COL_GAP: f32 = 6.0;
/// The kind of a constraint, before its fields: they start at one place.
const CON_KIND: f32 = 96.0;

/// A cell of the designer, of a width.
fn cell(node: Node, width: f32) -> Node {
    column([node]).width(width)
}

fn columns_tab(ui: &mut Ui, d: &Designer) -> Node {
    // A new table: its name first, where the keyboard is (it is asked for
    // before anything can be made).
    let mut head = Vec::new();
    if d.creating {
        let mut name = ui.input("new_table_name", &d.name, "", |t| {
            say(DesignerMsg::TableName(t))
        });
        if d.name.trim().is_empty() {
            name = name.focused();
        }
        head.push(
            row([cell(muted(t!("db.dgen_name").to_string()), COL_NAME), name]).spacing(COL_GAP),
        );
        head.push(separator());
    }
    let mut list = head;
    list.push(
        row([
            cell(muted(t!("db.dcol_name").to_string()), COL_NAME),
            cell(
                muted(t!("db.dcol_type").to_string()),
                COL_TYPE + COL_GAP + COL_PICK,
            ),
            cell(muted(t!("db.dcol_notnull").to_string()), COL_NULL),
            muted(t!("db.dcol_default").to_string()),
        ])
        .spacing(COL_GAP),
    );
    let types: Vec<String> = common_types(d.dialect)
        .iter()
        .map(|t| t.to_string())
        .collect();
    for (i, c) in d.columns.iter().enumerate() {
        if c.dropped {
            list.push(
                row([
                    cell(muted(c.name.clone()), COL_NAME),
                    cell(muted(c.kind.clone()), COL_TYPE + COL_GAP + COL_PICK),
                    text(t!("db.ddropped").to_string()).style(TextStyle::Error),
                    ui.icon_tool(
                        "rotate-ccw",
                        t!("db.drestore").to_string(),
                        say(DesignerMsg::ColDrop(i, false)),
                    ),
                ])
                .spacing(8.0),
            );
            continue;
        }
        let special = c
            .original
            .as_ref()
            .is_some_and(|o| o.generated || !o.identity.is_empty());
        let default = if special {
            muted(t!("db.dcol_managed").to_string())
        } else {
            ui.input(&format!("col_default_{i}"), &c.default, "", move |t| {
                say(DesignerMsg::Col(i, ColField::Default, t))
            })
        };
        let mut name = ui
            .input(&format!("col_name_{i}"), &c.name, "", move |t| {
                say(DesignerMsg::Col(i, ColField::Name, t))
            })
            .width(COL_NAME);
        // A column just added: its name is typed at once.
        if c.original.is_none() && c.name.is_empty() {
            name = name.focused();
        }
        list.push(
            row([
                name,
                ui.input(&format!("col_type_{i}"), &c.kind, "", move |t| {
                    say(DesignerMsg::Col(i, ColField::Type, t))
                })
                .width(COL_TYPE),
                // The usual types, beside the field: just an arrow, whose
                // menu is as wide as the names (a list is as narrow as its
                // button).
                cell(
                    ardoise_plugin::ui::button(t!("db.dcol_types").to_string(), "")
                        .button_style(ardoise_plugin::ui::ButtonStyle::Ghost)
                        .icon("chevron-down")
                        .dropdown(types.iter().map(|t| {
                            MenuItem::new(
                                t.clone(),
                                ui.act(say(DesignerMsg::Col(i, ColField::Type, t.clone()))),
                            )
                        })),
                    COL_PICK,
                ),
                cell(
                    ui.checkbox(&format!("col_null_{i}"), "", !c.nullable, move |on| {
                        say(DesignerMsg::ColNull(i, !on))
                    }),
                    COL_NULL,
                ),
                default,
                ui.icon_tool(
                    "trash-2",
                    t!("db.ddrop").to_string(),
                    say(DesignerMsg::ColDrop(i, true)),
                ),
            ])
            .spacing(COL_GAP),
        );
        // How the values are turned: PostgreSQL's USING only.
        if c.retyped() && d.dialect == protocol::Dialect::Postgres {
            let hint = format!("\"{}\"::{}", c.name.trim(), c.kind.trim());
            list.push(
                row([
                    muted(t!("db.dcol_using").to_string()),
                    ui.input(&format!("col_using_{i}"), &c.using, hint, move |t| {
                        say(DesignerMsg::Col(i, ColField::Using, t))
                    }),
                ])
                .spacing(6.0),
            );
        }
    }
    list.push(
        ui.tool(t!("db.dcol_add").to_string(), say(DesignerMsg::ColAdd))
            .icon("plus")
            .with_label(),
    );
    // Said of the system of the table: MySQL could move one, the designer
    // does not.
    list.push(muted(if d.dialect == protocol::Dialect::Mysql {
        t!("db.dcol_added_at_end").to_string()
    } else {
        t!("db.dcol_order_note", system = d.dialect.label()).to_string()
    }));
    column(list).spacing(6.0)
}

fn constraints_tab(ui: &mut Ui, d: &Designer) -> Node {
    let mut list = Vec::new();
    for (i, c) in d.constraints.iter().enumerate() {
        if let Some(original) = c.original.as_ref().filter(|_| c.dropped || !c.editable()) {
            let style = if c.dropped {
                TextStyle::Muted
            } else {
                TextStyle::Normal
            };
            list.push(
                row([
                    cell(
                        text(constraint_label(c.kind)).style(TextStyle::Bold),
                        CON_KIND,
                    ),
                    text(original.name.clone()).style(style),
                    text(original.definition.clone()).style(TextStyle::Mono),
                    if c.dropped {
                        ui.icon_tool(
                            "rotate-ccw",
                            t!("db.drestore").to_string(),
                            say(DesignerMsg::ConDrop(i, false)),
                        )
                    } else {
                        ui.icon_tool(
                            "trash-2",
                            t!("db.ddrop").to_string(),
                            say(DesignerMsg::ConDrop(i, true)),
                        )
                    },
                ])
                .spacing(8.0),
            );
            continue;
        }
        let mut line = vec![
            cell(
                text(constraint_label(c.kind)).style(TextStyle::Bold),
                CON_KIND,
            ),
            ui.input(
                &format!("con_name_{i}"),
                &c.name,
                t!("db.dcon_name"),
                move |t| say(DesignerMsg::Con(i, ConField::Name, t)),
            ),
        ];
        let columns = |ui: &mut Ui| {
            ui.input(
                &format!("con_cols_{i}"),
                &c.columns,
                t!("db.dcon_columns"),
                move |t| say(DesignerMsg::Con(i, ConField::Columns, t)),
            )
        };
        match c.kind {
            ConstraintKind::Primary | ConstraintKind::Unique | ConstraintKind::Other => {
                line.push(columns(ui));
            }
            ConstraintKind::Foreign => {
                line.push(columns(ui));
                line.push(ui.input(
                    &format!("con_ref_{i}"),
                    &c.reference,
                    t!("db.dcon_reference"),
                    move |t| say(DesignerMsg::Con(i, ConField::Reference, t)),
                ));
                line.push(ui.input(
                    &format!("con_refcols_{i}"),
                    &c.ref_columns,
                    t!("db.dcon_ref_columns"),
                    move |t| say(DesignerMsg::Con(i, ConField::RefColumns, t)),
                ));
                line.push(ui.select(
                    &format!("con_delete_{i}"),
                    ON_DELETE.iter().map(|s| s.to_string()).collect(),
                    Some(c.on_delete.clone()),
                    move |t| say(DesignerMsg::Con(i, ConField::OnDelete, t)),
                ));
            }
            ConstraintKind::Check => {
                line.push(ui.input(
                    &format!("con_expr_{i}"),
                    &c.expr,
                    t!("db.dcon_expr"),
                    move |t| say(DesignerMsg::Con(i, ConField::Expr, t)),
                ));
            }
        }
        let remove = if c.original.is_some() {
            t!("db.ddrop")
        } else {
            t!("db.dremove")
        };
        line.push(ui.icon_tool(
            "trash-2",
            remove.to_string(),
            say(DesignerMsg::ConDrop(i, true)),
        ));
        list.push(row(line).spacing(6.0));
    }
    // A primary key is offered only to a table without one.
    let mut add = Vec::new();
    if d.primary_keys() == 0 {
        add.push(ui.tool(
            t!("db.dcon_add_primary").to_string(),
            say(DesignerMsg::ConAdd(ConstraintKind::Primary)),
        ));
    }
    add.extend([
        ui.tool(
            t!("db.dcon_add_unique").to_string(),
            say(DesignerMsg::ConAdd(ConstraintKind::Unique)),
        ),
        ui.tool(
            t!("db.dcon_add_foreign").to_string(),
            say(DesignerMsg::ConAdd(ConstraintKind::Foreign)),
        ),
        ui.tool(
            t!("db.dcon_add_check").to_string(),
            say(DesignerMsg::ConAdd(ConstraintKind::Check)),
        ),
    ]);
    list.push(row(add).spacing(4.0));
    column(list).spacing(6.0)
}

fn indexes_tab(ui: &mut Ui, d: &Designer) -> Node {
    let mut list = Vec::new();
    for (i, x) in d.indexes.iter().enumerate() {
        if let Some(original) = x.original.as_ref().filter(|_| x.dropped || !x.editable()) {
            list.push(
                row([
                    text(original.name.clone()).style(if x.dropped {
                        TextStyle::Muted
                    } else {
                        TextStyle::Normal
                    }),
                    text(original.definition.clone()).style(TextStyle::Mono),
                    if x.dropped {
                        ui.icon_tool(
                            "rotate-ccw",
                            t!("db.drestore").to_string(),
                            say(DesignerMsg::IdxDrop(i, false)),
                        )
                    } else {
                        ui.icon_tool(
                            "trash-2",
                            t!("db.ddrop").to_string(),
                            say(DesignerMsg::IdxDrop(i, true)),
                        )
                    },
                ])
                .spacing(8.0),
            );
            continue;
        }
        let remove = if x.original.is_some() {
            t!("db.ddrop")
        } else {
            t!("db.dremove")
        };
        list.push(
            row([
                ui.input(
                    &format!("idx_name_{i}"),
                    &x.name,
                    t!("db.dcon_name"),
                    move |t| say(DesignerMsg::Idx(i, IdxField::Name, t)),
                ),
                ui.input(
                    &format!("idx_cols_{i}"),
                    &x.columns,
                    t!("db.dcon_columns"),
                    move |t| say(DesignerMsg::Idx(i, IdxField::Columns, t)),
                ),
                ui.checkbox(
                    &format!("idx_unique_{i}"),
                    t!("db.didx_unique"),
                    x.unique,
                    move |on| say(DesignerMsg::IdxUnique(i, on)),
                ),
                ui.icon_tool(
                    "trash-2",
                    remove.to_string(),
                    say(DesignerMsg::IdxDrop(i, true)),
                ),
            ])
            .spacing(6.0),
        );
    }
    list.push(
        ui.tool(t!("db.didx_add").to_string(), say(DesignerMsg::IdxAdd))
            .icon("plus")
            .with_label(),
    );
    column(list).spacing(6.0)
}

fn general_tab(ui: &mut Ui, d: &Designer) -> Node {
    // The labels in a column of their own: the fields start at one place.
    const LABEL: f32 = 150.0;
    let line = |label: String, field: Node| row([cell(muted(label), LABEL), field]).spacing(8.0);
    // A table that exists stays in its schema where it cannot move.
    let schema = if d.creating || d.can_move() {
        ui.input("table_schema", &d.schema_to, "", |t| {
            say(DesignerMsg::TableSchema(t))
        })
    } else {
        text(d.schema.clone())
    };
    let mut list = vec![
        line(t!("db.dgen_schema").to_string(), schema),
        line(
            t!("db.dgen_name").to_string(),
            ui.input("table_name", &d.name, "", |t| {
                say(DesignerMsg::TableName(t))
            }),
        ),
    ];
    if !d.has_comments() {
        return column(list).spacing(8.0);
    }
    list.push(line(
        t!("db.dgen_comment").to_string(),
        ui.input("table_comment", &d.comment, "", |t| {
            say(DesignerMsg::TableComment(t))
        }),
    ));
    // The comments of the columns: here, so that the columns tab has the
    // room for their names and types.
    let columns: Vec<(usize, &crate::database::designer::EditColumn)> = d
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.dropped)
        .collect();
    if !columns.is_empty() {
        list.push(separator());
        list.push(text(t!("db.dcol_comments").to_string()).style(TextStyle::Bold));
        for (i, c) in columns {
            let name = if c.name.trim().is_empty() {
                t!("db.dcol_unnamed").to_string()
            } else {
                c.name.clone()
            };
            list.push(line(
                name,
                ui.input(&format!("col_comment_{i}"), &c.comment, "", move |t| {
                    say(DesignerMsg::Col(i, ColField::Comment, t))
                }),
            ));
        }
    }
    column(list).spacing(8.0)
}

fn sql_tab(d: &Designer) -> Node {
    let statements = d.statements();
    if statements.is_empty() {
        return muted(t!("db.dsql_none").to_string());
    }
    // MySQL commits each change of structure at once: no all or nothing.
    let hint = if d.dialect == protocol::Dialect::Mysql {
        t!("db.dsql_hint_mysql")
    } else {
        t!("db.dsql_hint")
    };
    let mut list = vec![muted(hint.to_string())];
    for statement in statements {
        list.push(text(format!("{statement};")).style(TextStyle::Mono));
    }
    column(list).spacing(6.0)
}

// ─── Health ────────────────────────────────────────────────────────────────

/// The word of the statement that cleans a table, in a kind of source.
fn clean_word(dialect: protocol::Dialect) -> &'static str {
    match dialect {
        protocol::Dialect::Mysql => "OPTIMIZE",
        protocol::Dialect::Duckdb => "CHECKPOINT",
        _ => "VACUUM",
    }
}

/// The statement that cleans a table.
pub fn clean_statement(dialect: protocol::Dialect, table: &str) -> String {
    match dialect {
        protocol::Dialect::Mysql => format!("OPTIMIZE TABLE {table}"),
        // SQLite cleans the whole file.
        protocol::Dialect::Sqlite => "VACUUM".to_string(),
        protocol::Dialect::Duckdb => "CHECKPOINT".to_string(),
        _ => format!("VACUUM {table}"),
    }
}

/// The statement that drops an index (MySQL: from its table).
pub fn drop_index_statement(dialect: protocol::Dialect, i: &protocol::IndexHealth) -> String {
    let q = |name: &str| protocol::quote_ident_in(dialect, name);
    match dialect {
        protocol::Dialect::Mysql => format!(
            "DROP INDEX {} ON {}.{};",
            q(&i.name),
            q(&i.schema),
            q(&i.table)
        ),
        _ => format!("DROP INDEX {}.{};", q(&i.schema), q(&i.name)),
    }
}

pub fn analyze_statement(dialect: protocol::Dialect, table: &str) -> String {
    match dialect {
        protocol::Dialect::Mysql => format!("ANALYZE TABLE {table}"),
        _ => format!("ANALYZE {table}"),
    }
}

/// The statements that stop what a session runs, or the session.
pub fn stop_statement(dialect: protocol::Dialect, id: i64, whole: bool) -> String {
    match (dialect, whole) {
        (protocol::Dialect::Mysql, false) => format!("KILL QUERY {id}"),
        (protocol::Dialect::Mysql, true) => format!("KILL {id}"),
        (_, false) => format!("SELECT pg_cancel_backend({id})"),
        (_, true) => format!("SELECT pg_terminate_backend({id})"),
    }
}

/// The SQL that makes a role, to be changed and run in the console.
pub fn new_role_statement(dialect: protocol::Dialect) -> String {
    match dialect {
        protocol::Dialect::Mysql => {
            "CREATE USER 'name'@'%' IDENTIFIED BY 'password';\nGRANT SELECT ON shop.* TO 'name'@'%';"
                .to_string()
        }
        _ => "CREATE ROLE name LOGIN PASSWORD 'password';\nGRANT SELECT ON ALL TABLES IN SCHEMA public TO name;"
            .to_string(),
    }
}

/// The SQL that gives a role a right, and the one that drops it.
pub fn grant_statement(dialect: protocol::Dialect, role: &str) -> String {
    match dialect {
        protocol::Dialect::Mysql => format!("GRANT SELECT ON shop.* TO {role};"),
        _ => format!(
            "GRANT SELECT ON ALL TABLES IN SCHEMA public TO {};",
            quote_ident(role)
        ),
    }
}

pub fn drop_role_statement(dialect: protocol::Dialect, role: &str) -> String {
    match dialect {
        protocol::Dialect::Mysql => format!("DROP USER {role};"),
        _ => format!("DROP ROLE {};", quote_ident(role)),
    }
}

/// The roles: who may log in, what they may do, and the way to change it.
fn roles(ui: &mut Ui, view: &HealthView, list: &mut Vec<Node>) {
    list.push(ui.tool(
        t!("db.roles_new").to_string(),
        DbMsg::HealthToConsole(new_role_statement(view.dialect)),
    ));
    let Some(all) = &view.roles else {
        list.push(muted(if view.roles_loading {
            t!("db.loading").to_string()
        } else {
            String::new()
        }));
        return;
    };
    for r in all {
        let mut flags = Vec::new();
        if r.superuser {
            flags.push(t!("db.roles_superuser").to_string());
        }
        if r.create_db {
            flags.push(t!("db.roles_create_db").to_string());
        }
        if r.create_role {
            flags.push(t!("db.roles_create_role").to_string());
        }
        if !r.login {
            flags.push(t!("db.roles_no_login").to_string());
        }
        // The name and its buttons on a line (they stay in the window), what
        // it may do under them.
        let mut head = vec![text(r.name.clone()).style(TextStyle::Bold), fill()];
        let mut says = flags;
        if !r.member_of.is_empty() {
            says.push(t!("db.roles_member_of", roles = r.member_of.join(", ")).to_string());
        }
        head.push(ui.tool(
            t!("db.roles_grant").to_string(),
            DbMsg::HealthToConsole(grant_statement(view.dialect, &r.name)),
        ));
        head.push(ui.tool(
            t!("db.roles_drop").to_string(),
            DbMsg::HealthToConsole(drop_role_statement(view.dialect, &r.name)),
        ));
        list.push(row(head).spacing(10.0));
        if !says.is_empty() {
            list.push(muted(says.join(" · ")));
        }
        if r.grants.is_empty() {
            list.push(muted(t!("db.roles_no_grants").to_string()));
        }
        for g in &r.grants {
            list.push(text(g.clone()).style(TextStyle::Mono));
        }
        list.push(separator());
    }
}

/// The monitor: what each session runs, for how long, who blocks it.
fn sessions(ui: &mut Ui, view: &HealthView, list: &mut Vec<Node>) {
    let Some(all) = &view.sessions else {
        list.push(muted(if view.sessions_loading {
            t!("db.loading").to_string()
        } else {
            String::new()
        }));
        return;
    };
    if all.is_empty() {
        list.push(muted(t!("db.sessions_none").to_string()));
        return;
    }
    // Cells of a width, the same under each title; what a session runs on
    // a line of its own under it, and stopping it by two pictos: the
    // buttons in words did not fit, and went on three lines.
    const ID: f32 = 56.0;
    const USER: f32 = 80.0;
    const BASE: f32 = 80.0;
    const STATE: f32 = 70.0;
    const SINCE: f32 = 52.0;
    const BLOCKED: f32 = 84.0;
    const GAP: f32 = 6.0;
    list.push(
        row([
            cell(muted(t!("db.sessions_id").to_string()), ID),
            cell(muted(t!("db.field_user").to_string()), USER),
            cell(muted(t!("db.field_database").to_string()), BASE),
            cell(muted(t!("db.sessions_state").to_string()), STATE),
            cell(muted(t!("db.sessions_seconds").to_string()), SINCE),
            cell(muted(t!("db.sessions_blocked").to_string()), BLOCKED),
        ])
        .spacing(GAP),
    );
    let free = view.running.is_none();
    for s in all {
        let style = if !s.blocked_by.is_empty() || s.slow() {
            TextStyle::Error
        } else {
            TextStyle::Normal
        };
        let blocked = s
            .blocked_by
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let query: String = s.query.split_whitespace().collect::<Vec<_>>().join(" ");
        let query = if query.chars().count() > 140 {
            format!("{}…", query.chars().take(140).collect::<String>())
        } else {
            query
        };
        list.push(
            row([
                cell(text(s.id.to_string()), ID),
                cell(text(s.user.clone()), USER),
                cell(text(s.database.clone()), BASE),
                cell(text(s.state.clone()).style(style), STATE),
                cell(text(format!("{} s", s.seconds)).style(style), SINCE),
                cell(text(blocked).style(TextStyle::Error), BLOCKED),
                ui.icon_tool_if(
                    "square",
                    t!("db.sessions_stop").to_string(),
                    free.then(|| DbMsg::HealthRun(stop_statement(view.dialect, s.id, false))),
                ),
                ui.icon_tool_if(
                    "log-out",
                    t!("db.sessions_end").to_string(),
                    free.then(|| DbMsg::HealthRun(stop_statement(view.dialect, s.id, true))),
                ),
            ])
            .spacing(GAP),
        );
        if !query.is_empty() {
            list.push(text(query).style(TextStyle::Mono));
        }
    }
}

pub fn health(ui: &mut Ui, view: &HealthView) -> Node {
    let mut head = Vec::new();
    if let Some(data) = &view.data {
        head.push(muted(human_size(data.database_size)));
    }
    head.push(fill());
    head.push(ui.icon_tool_if(
        "refresh-cw",
        t!("db.refresh").to_string(),
        (!view.loading && view.running.is_none()).then_some(DbMsg::HealthRefresh),
    ));
    let tabs = ui.tabs(
        "health_tab",
        HealthTab::of(view.dialect),
        view.tab,
        |tab| match tab {
            HealthTab::Tables => t!("db.health_tables").to_string(),
            HealthTab::Indexes => t!("db.health_indexes").to_string(),
            HealthTab::Sessions => t!("db.health_sessions").to_string(),
            HealthTab::Roles => t!("db.health_roles").to_string(),
        },
        DbMsg::HealthTab,
    );
    let mut list = Vec::new();
    match (&view.data, view.tab) {
        (_, HealthTab::Sessions) => sessions(ui, view, &mut list),
        (_, HealthTab::Roles) => roles(ui, view, &mut list),
        (None, _) => list.push(muted(if view.loading {
            t!("db.loading").to_string()
        } else {
            String::new()
        })),
        (Some(data), HealthTab::Tables) => {
            // Cells of a width, the same under each title; the dates of the
            // last vacuum and analyze are said by their buttons, the size of
            // each index by the Indexes tab: the buttons fit in the window.
            const NAME: f32 = 130.0;
            const NUMBER: f32 = 58.0;
            const GAP: f32 = 6.0;
            // What the system says: only PostgreSQL counts dead rows and
            // dates its cleaning; DuckDB gives no size of a table.
            let postgres = view.dialect == protocol::Dialect::Postgres;
            let sizes = view.dialect != protocol::Dialect::Duckdb;
            let mut titles = vec![
                cell(muted(t!("db.health_table").to_string()), NAME),
                cell(muted(t!("db.health_rows").to_string()), NUMBER),
            ];
            if sizes {
                titles.push(cell(muted(t!("db.health_size").to_string()), NUMBER));
            }
            if postgres {
                titles.push(cell(muted(t!("db.health_dead").to_string()), NUMBER));
            }
            list.push(row(titles).spacing(GAP));
            for t in &data.tables {
                let qualified = format!(
                    "{}.{}",
                    protocol::quote_ident_in(view.dialect, &t.schema),
                    protocol::quote_ident_in(view.dialect, &t.name)
                );
                let dirty = t.dead_rows > 1000 && t.dead_rows * 5 > t.rows.max(1);
                let free = view.running.is_none();
                let when = |date: &str| {
                    if date.trim().is_empty() {
                        "–".to_string()
                    } else {
                        date.to_string()
                    }
                };
                let mut line = vec![
                    cell(text(format!("{}.{}", t.schema, t.name)), NAME),
                    cell(text(t.rows.to_string()), NUMBER),
                ];
                if sizes {
                    line.push(cell(text(human_size(t.total_size)), NUMBER));
                }
                if postgres {
                    line.push(cell(
                        text(t.dead_rows.to_string()).style(if dirty {
                            TextStyle::Error
                        } else {
                            TextStyle::Normal
                        }),
                        NUMBER,
                    ));
                }
                let mut clean = ui.button_if(
                    clean_word(view.dialect),
                    free.then(|| DbMsg::HealthRun(clean_statement(view.dialect, &qualified))),
                );
                let mut analyze = ui.button_if(
                    "ANALYZE",
                    free.then(|| DbMsg::HealthRun(analyze_statement(view.dialect, &qualified))),
                );
                if postgres {
                    clean = clean.tooltip(t!("db.health_last_vacuum", when = when(&t.last_vacuum)));
                    analyze =
                        analyze.tooltip(t!("db.health_last_analyze", when = when(&t.last_analyze)));
                }
                line.push(clean);
                line.push(analyze);
                list.push(row(line).spacing(GAP));
            }
        }
        (Some(data), HealthTab::Indexes) => {
            const NAME: f32 = 170.0;
            const TABLE: f32 = 150.0;
            const NUMBER: f32 = 64.0;
            const GAP: f32 = 6.0;
            let sizes = view.dialect != protocol::Dialect::Duckdb;
            let mut titles = vec![
                cell(muted(t!("db.health_index").to_string()), NAME),
                cell(muted(t!("db.health_table").to_string()), TABLE),
            ];
            if sizes {
                titles.push(cell(muted(t!("db.health_size").to_string()), NUMBER));
            }
            titles.push(cell(muted(t!("db.health_scans").to_string()), NUMBER));
            list.push(row(titles).spacing(GAP));
            for i in &data.indexes {
                let mut line = vec![
                    cell(
                        text(i.name.clone()).style(if i.unused() {
                            TextStyle::Error
                        } else {
                            TextStyle::Normal
                        }),
                        NAME,
                    ),
                    cell(text(format!("{}.{}", i.schema, i.table)), TABLE),
                ];
                if sizes {
                    line.push(cell(text(human_size(i.size)), NUMBER));
                }
                line.push(cell(
                    text(if i.scans < 0 {
                        "–".to_string()
                    } else {
                        i.scans.to_string()
                    }),
                    NUMBER,
                ));
                // Never read: in red, and its DROP to read in the console.
                if i.unused() {
                    line.push(ui.icon_tool(
                        "trash-2",
                        format!(
                            "{} · {}",
                            t!("db.health_unused"),
                            t!("db.health_drop_in_console")
                        ),
                        DbMsg::HealthToConsole(drop_index_statement(view.dialect, i)),
                    ));
                }
                list.push(row(line).spacing(GAP));
            }
        }
    }
    let mut body = vec![
        tabs,
        row(head).spacing(8.0),
        scroll(column(list).spacing(4.0)),
    ];
    if let Some(running) = &view.running {
        body.push(muted(running.clone()));
    }
    if let Some(done) = &view.done {
        body.push(ardoise_plugin::ui::notice(
            t!("db.health_done", statement = done.as_str()).to_string(),
            ardoise_plugin::ui::Tone::Good,
        ));
    }
    if let Some(error) = &view.error {
        body.push(text(error.clone()).style(TextStyle::Error));
    }
    column(body).spacing(12.0)
}

// ─── Import ────────────────────────────────────────────────────────────────

pub fn import(ui: &mut Ui, im: &Import) -> Node {
    let mut body = vec![row([
        ui.button_if(
            t!("db.import_choose").to_string(),
            (!im.running).then_some(DbMsg::ImportPick),
        ),
        muted(
            im.path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        ),
    ])
    .spacing(8.0)];
    if im.path.is_some() {
        let format = |ui: &mut Ui, label: &str, which: Format| {
            let b = ui.button(label, DbMsg::ImportFormat(which));
            if im.format == which {
                b.button_style(ButtonStyle::Primary)
            } else {
                b.button_style(ButtonStyle::Ghost)
            }
        };
        // The format and how its fields are cut; then what the lines say:
        // each on a line of its own, held in the width of the window.
        let mut line = vec![
            format(ui, "CSV", Format::Csv),
            format(ui, "JSON", Format::Json),
        ];
        let mut checks = Vec::new();
        if im.format == Format::Csv {
            line.push(muted(t!("db.import_delimiter").to_string()));
            for delimiter in DELIMITERS {
                let b = ui.button(delimiter_name(delimiter), DbMsg::ImportDelimiter(delimiter));
                line.push(if im.delimiter == delimiter {
                    b.button_style(ButtonStyle::Primary)
                } else {
                    b.button_style(ButtonStyle::Ghost)
                });
            }
            checks.push(ui.checkbox(
                "header",
                t!("db.import_header"),
                im.header,
                DbMsg::ImportHeader,
            ));
        }
        checks.push(ui.checkbox(
            "empty_null",
            t!("db.import_empty_null"),
            im.empty_null,
            DbMsg::ImportEmptyNull,
        ));
        body.push(row(line).spacing(6.0));
        body.push(row(checks).spacing(16.0));
        if im.format == Format::Csv {
            // A list: the seven buttons went out of the window.
            let shown = if im.encoding == crate::encoding::Encoding::Utf8Bom {
                crate::encoding::Encoding::Utf8
            } else {
                im.encoding
            };
            let labels: Vec<String> = ENCODINGS.iter().map(|e| e.label().to_string()).collect();
            body.push(
                row([
                    muted(t!("db.import_encoding").to_string()),
                    ui.select(
                        "encoding",
                        labels,
                        Some(shown.label().to_string()),
                        |label| {
                            let picked = ENCODINGS
                                .into_iter()
                                .find(|e| e.label() == label)
                                .unwrap_or(crate::encoding::Encoding::Utf8);
                            DbMsg::ImportEncoding(picked)
                        },
                    )
                    .width(200.0),
                ])
                .spacing(8.0),
            );
        }
        // Each field of the file goes to a column, or is left out.
        let skip = t!("db.import_skip").to_string();
        let mut choices = vec![skip.clone()];
        choices.extend(im.targets.iter().map(|t| t.name.clone()));
        // In columns: each list under the other.
        const FIELD: f32 = 170.0;
        const EXAMPLE: f32 = 190.0;
        let mut map = vec![row([
            cell(muted(t!("db.import_field").to_string()), FIELD),
            cell(muted(t!("db.import_example").to_string()), EXAMPLE),
            muted(t!("db.import_column").to_string()),
        ])
        .spacing(10.0)];
        for (i, name) in im.sample.names.iter().enumerate() {
            let example = im
                .sample
                .rows
                .first()
                .and_then(|r| r.get(i))
                .cloned()
                .unwrap_or_default();
            let chosen = im
                .mapping
                .get(i)
                .cloned()
                .flatten()
                .unwrap_or_else(|| skip.clone());
            let skip_label = skip.clone();
            map.push(
                row([
                    cell(text(name.clone()).style(TextStyle::Bold), FIELD),
                    cell(muted(example), EXAMPLE),
                    ui.select(
                        &format!("map_{i}"),
                        choices.clone(),
                        Some(chosen),
                        move |c| DbMsg::ImportMap(i, (c != skip_label).then_some(c)),
                    ),
                ])
                .spacing(10.0),
            );
        }
        body.push(scroll(column(map).spacing(4.0)).height(260.0));
    }
    if let Some(error) = &im.error {
        body.push(text(error.clone()).style(TextStyle::Error));
    }
    if let Some(n) = im.imported {
        body.push(text(crate::database::counted("db.import_done", n)));
    }
    // Done, it is not run twice by a second click (a file picked again runs
    // again).
    let ready = im.path.is_some()
        && im.mapping.iter().any(Option::is_some)
        && !im.running
        && im.imported.is_none();
    if im.running {
        body.push(muted(t!("db.import_running").to_string()));
    }
    body.push(footer(
        [],
        [
            ui.button(
                if im.imported.is_some() {
                    t!("db.close")
                } else {
                    t!("db.cancel_dialog")
                }
                .to_string(),
                DbMsg::ImportClose,
            ),
            ui.button_if(
                t!("db.import_run").to_string(),
                ready.then_some(DbMsg::ImportRun),
            )
            .button_style(ButtonStyle::Primary),
        ],
    ));
    column(body).spacing(12.0)
}

// ─── Copy of a table ───────────────────────────────────────────────────────

pub fn copy(ui: &mut Ui, state: &State, copy: &CopyTable) -> Node {
    let names: Vec<(u64, String)> = state
        .connections
        .iter()
        .map(|c| (c.id, c.label()))
        .collect();
    let chosen = copy
        .dest
        .and_then(|id| names.iter().find(|(i, _)| *i == id).map(|(_, l)| l.clone()));
    let options: Vec<String> = names.iter().map(|(_, l)| l.clone()).collect();
    let field = |ui: &mut Ui, label: String, value: &str, hint: String, which: CopyField| {
        labelled(
            label,
            ui.input(&format!("copy_{which:?}"), value, hint, move |t| {
                DbMsg::CopyField(which, t)
            }),
        )
    };
    // A table of that name already where it goes: said before, not after.
    let taken = copy.dest.is_some_and(|dest| {
        let Some(crate::database::Tree::Loaded(databases)) = state.trees.get(&dest) else {
            return false;
        };
        let postgres = state
            .connection(dest)
            .is_some_and(|c| c.dialect == crate::database::protocol::Dialect::Postgres);
        let wanted = copy.name.trim();
        crate::app::copy_database(databases, &copy.database)
            .and_then(|d| d.schemas.iter().find(|s| s.name == copy.schema))
            .is_some_and(|s| {
                s.tables.iter().any(|t| {
                    if postgres {
                        t.name == wanted
                    } else {
                        t.name.eq_ignore_ascii_case(wanted)
                    }
                })
            })
    });
    let ready = copy.dest.is_some() && !copy.name.trim().is_empty() && !copy.running && !taken;
    let mut body = vec![labelled(
        t!("db.copy_to").to_string(),
        ui.select("copy_dest", options, chosen, move |label| {
            DbMsg::CopyDest(
                names
                    .iter()
                    .find(|(_, l)| *l == label)
                    .map_or(0, |(i, _)| *i),
            )
        }),
    )];
    // The tree of the source read: its databases and schemas to pick from.
    let tree = match copy.dest.and_then(|d| state.trees.get(&d)) {
        Some(crate::database::Tree::Loaded(databases)) => Some(databases),
        _ => None,
    };
    match tree {
        Some(databases) => {
            let own = crate::app::copy_database(databases, "").map(|d| d.name.clone());
            let shown = crate::app::copy_database(databases, &copy.database);
            let names: Vec<String> = databases.iter().map(|d| d.name.clone()).collect();
            // A source with one database (a file, a MySQL whose databases
            // are the schemas): nothing to pick.
            if names.len() > 1 {
                body.push(labelled(
                    t!("db.copy_database").to_string(),
                    ui.select(
                        "copy_database",
                        names,
                        shown.map(|d| d.name.clone()),
                        move |name| {
                            // Its own database is said as none: the connection's.
                            let name = if Some(&name) == own.as_ref() {
                                String::new()
                            } else {
                                name
                            };
                            DbMsg::CopyField(CopyField::Database, name)
                        },
                    ),
                ));
            }
            let schemas: Vec<String> = shown
                .map(|d| d.schemas.iter().map(|s| s.name.clone()).collect())
                .unwrap_or_default();
            let chosen = schemas.contains(&copy.schema).then(|| copy.schema.clone());
            body.push(labelled(
                t!("db.copy_schema").to_string(),
                ui.select("copy_schema", schemas, chosen, |name| {
                    DbMsg::CopyField(CopyField::Schema, name)
                }),
            ));
        }
        None => {
            body.push(field(
                ui,
                t!("db.copy_database").to_string(),
                &copy.database,
                t!("db.copy_database_hint").to_string(),
                CopyField::Database,
            ));
            body.push(field(
                ui,
                t!("db.copy_schema").to_string(),
                &copy.schema,
                String::new(),
                CopyField::Schema,
            ));
        }
    }
    body.extend([
        field(
            ui,
            t!("db.copy_name").to_string(),
            &copy.name,
            String::new(),
            CopyField::Name,
        ),
        ui.checkbox(
            "copy_data",
            t!("db.copy_with_data"),
            copy.with_data,
            DbMsg::CopyData,
        ),
        muted(t!("db.copy_hint").to_string()),
    ]);
    // To another system: its types are not those of the source.
    let dialect = |id: u64| state.connection(id).map(|c| c.dialect);
    if copy
        .dest
        .is_some_and(|dest| dialect(dest) != dialect(copy.from.0))
    {
        body.push(muted(t!("db.copy_other_system").to_string()));
    }
    if taken && copy.copied.is_none() {
        body.push(
            text(t!("db.copy_exists", name = copy.name.trim()).to_string()).style(TextStyle::Error),
        );
    }
    if let Some(error) = &copy.error {
        body.push(text(error.clone()).style(TextStyle::Error));
    }
    if let Some(rows) = copy.copied {
        body.push(text(crate::database::counted("db.copy_done", rows)));
    }
    if copy.running {
        body.push(muted(t!("db.copy_running").to_string()));
    }
    body.push(footer(
        [],
        [
            // Done: nothing left to cancel.
            ui.button(
                if copy.copied.is_some() {
                    t!("db.close").to_string()
                } else {
                    t!("db.cancel_dialog").to_string()
                },
                DbMsg::CopyClose,
            ),
            ui.button_if(
                t!("db.copy_run").to_string(),
                ready.then_some(DbMsg::CopyRun),
            )
            .button_style(ButtonStyle::Primary),
        ],
    ));
    column(body).spacing(12.0)
}

// ─── Backup and restore ────────────────────────────────────────────────────

pub fn backup(ui: &mut Ui, b: &crate::database::Backup) -> Node {
    let flag = |ui: &mut Ui, label: String, on: bool, which: BackupFlag| {
        ui.checkbox(&format!("backup_{which:?}"), label, on, move |v| {
            DbMsg::BackupFlag(which, v)
        })
    };
    let postgres = b.dialect == protocol::Dialect::Postgres;
    let mut options = Vec::new();
    if !b.restore && postgres {
        options.push(flag(
            ui,
            t!("db.backup_plain").to_string(),
            b.spec.format == "plain",
            BackupFlag::Plain,
        ));
        options.push(flag(
            ui,
            t!("db.backup_schema_only").to_string(),
            b.spec.schema_only,
            BackupFlag::SchemaOnly,
        ));
        options.push(flag(
            ui,
            t!("db.backup_data_only").to_string(),
            b.spec.data_only,
            BackupFlag::DataOnly,
        ));
        // A SQL file drops what it makes, if asked, when it is run: the
        // compressed one is told so when it is restored.
        if b.spec.format == "plain" {
            options.push(flag(
                ui,
                t!("db.backup_clean").to_string(),
                b.spec.clean,
                BackupFlag::Clean,
            ));
        }
    }
    if postgres {
        options.push(flag(
            ui,
            t!("db.backup_no_owner").to_string(),
            b.spec.no_owner,
            BackupFlag::NoOwner,
        ));
        options.push(flag(
            ui,
            t!("db.backup_no_privileges").to_string(),
            b.spec.no_privileges,
            BackupFlag::NoPrivileges,
        ));
    }
    // A SQL file is run as it is: what it drops first is in it.
    if b.restore && postgres && !b.sql_file {
        options.push(flag(
            ui,
            t!("db.restore_clean").to_string(),
            b.spec.clean,
            BackupFlag::Clean,
        ));
    }
    if b.restore && postgres {
        options.push(flag(
            ui,
            t!("db.restore_single").to_string(),
            b.spec.single_transaction,
            BackupFlag::SingleTransaction,
        ));
    }
    let mut body = vec![
        column(options).spacing(6.0),
        row([
            ui.button_if(
                t!("db.import_choose").to_string(),
                (!b.running).then_some(DbMsg::BackupPick),
            ),
            muted(
                b.path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            ),
        ])
        .spacing(8.0),
    ];
    if b.restore && b.sql_file {
        body.push(muted(t!("db.restore_sql_as_is").to_string()));
    } else if b.restore && b.spec.clean {
        body.push(text(t!("db.restore_warning_clean").to_string()).style(TextStyle::Error));
    }
    if let Some(error) = &b.error {
        body.push(text(error.clone()).style(TextStyle::Error));
    }
    if let Some(said) = &b.done {
        body.push(text(if b.restore {
            said.clone()
        } else {
            t!("db.backup_done", size = said.as_str()).to_string()
        }));
    }
    let run = if b.restore {
        t!("db.restore_run")
    } else {
        t!("db.backup_run")
    };
    if b.running {
        body.push(muted(t!("db.backup_running").to_string()));
    }
    body.push(footer(
        [],
        [
            // Once done there is nothing left to cancel.
            ui.button(
                if b.done.is_some() {
                    t!("db.close")
                } else {
                    t!("db.cancel_dialog")
                }
                .to_string(),
                DbMsg::BackupClose,
            ),
            ui.button_if(
                run.to_string(),
                (b.path.is_some() && !b.running).then_some(DbMsg::BackupRun),
            )
            .button_style(ButtonStyle::Primary),
        ],
    ));
    column(body).spacing(12.0)
}

// ─── What waits for an answer, a text, the linked rows ─────────────────────

/// What waits for an answer, one at a time (the next shows when this one is
/// answered): a drop, an SSH key, a new schema, the rows linked, a text.
pub fn small(ui: &mut Ui, state: &State) -> Node {
    if let Some(guard) = &state.console.guard {
        let said = match guard.risk {
            protocol::Risk::NoWhere => t!("db.guard_no_where").to_string(),
            protocol::Risk::Writes => t!("db.guard_writes").to_string(),
            protocol::Risk::Confirm => t!("db.guard_confirm").to_string(),
        };
        let style = if guard.risk == protocol::Risk::Confirm {
            TextStyle::Muted
        } else {
            TextStyle::Error
        };
        let mut out = vec![text(said).style(style)];
        for sql in &guard.statements {
            out.push(text(sql.clone()).style(TextStyle::Mono));
        }
        out.push(footer(
            [],
            [
                ui.button(t!("db.guard_cancel").to_string(), DbMsg::GuardCancel),
                ui.button(t!("db.guard_run").to_string(), DbMsg::GuardRun)
                    .button_style(ButtonStyle::Primary),
            ],
        ));
        return column(out).spacing(12.0);
    }
    if let Some(s) = &state.search_all {
        let field = ui
            .input(
                "search_all_text",
                &s.text,
                t!("db.search_all_hint"),
                DbMsg::SearchAllText,
            )
            // Typed in at once, as the window opens.
            .focused();
        let mut out = vec![ui.submit(field, DbMsg::SearchAllRun)];
        if s.running {
            out.push(muted(t!("db.loading").to_string()));
        }
        if let Some(error) = &s.error {
            out.push(text(error.clone()).style(TextStyle::Error));
        }
        match &s.hits {
            Some(hits) if hits.is_empty() => out.push(muted(t!("db.search_all_none").to_string())),
            Some(hits) => {
                let mut list = Vec::new();
                for (at, hit) in hits.iter().enumerate() {
                    list.push(
                        // In columns: the buttons one under the other.
                        row([
                            cell(text(format!("{}.{}", hit.schema, hit.table)), 260.0),
                            cell(
                                muted(crate::database::counted("db.search_all_rows", hit.count)),
                                110.0,
                            ),
                            ui.tool(t!("db.table_open").to_string(), DbMsg::SearchAllShow(at)),
                        ])
                        .spacing(10.0),
                    );
                }
                out.push(scroll(column(list).spacing(4.0)).height(280.0));
            }
            None => {}
        }
        out.push(footer(
            [],
            [
                ui.button(t!("db.close").to_string(), DbMsg::SearchAllClose),
                ui.button_if(
                    t!("db.search_all_run").to_string(),
                    (!s.running && !s.text.trim().is_empty()).then_some(DbMsg::SearchAllRun),
                )
                .button_style(ButtonStyle::Primary),
            ],
        ));
        return column(out).spacing(12.0);
    }
    if let Some(c) = &state.compare {
        let labels: Vec<String> = c
            .choices
            .iter()
            .map(|(conn, database, schema)| {
                let who = state
                    .connection(*conn)
                    .map_or_else(String::new, |k| k.label());
                format!("{who} / {database}.{schema}")
            })
            .collect();
        let chosen = c.picked.and_then(|at| labels.get(at).cloned());
        let all = labels.clone();
        let mut out = vec![muted(t!("db.compare_hint").to_string())];
        if labels.is_empty() {
            out.push(muted(t!("db.compare_none").to_string()));
        } else {
            out.push(ui.select("compare_with", labels, chosen, move |label| {
                DbMsg::ComparePick(all.iter().position(|l| *l == label).unwrap_or(0))
            }));
        }
        if let Some(error) = &c.error {
            out.push(text(error.clone()).style(TextStyle::Error));
        }
        if c.running {
            out.push(muted(t!("db.loading").to_string()));
        }
        out.push(footer(
            [],
            [
                ui.button(t!("db.guard_cancel").to_string(), DbMsg::CompareClose),
                ui.button_if(
                    t!("db.compare_run").to_string(),
                    (!c.running && c.picked.is_some()).then_some(DbMsg::CompareRun),
                )
                .button_style(ButtonStyle::Primary),
            ],
        ));
        return column(out).spacing(12.0);
    }
    if let Some(c) = &state.confirm {
        let name = format!("{}.{}", c.schema, c.table);
        let (message, action) = match c.action {
            ConfirmAction::Drop => (
                t!("db.confirm_drop_text", kind = kind_name(c.kind).as_str()).to_string(),
                t!("db.confirm_drop_button").to_string(),
            ),
            ConfirmAction::Empty => (
                t!("db.confirm_empty_text").to_string(),
                t!("db.confirm_empty_button").to_string(),
            ),
        };
        let _ = name;
        let mut out = vec![muted(message), text(c.statement()).style(TextStyle::Mono)];
        if c.action == ConfirmAction::Drop && c.dialect == protocol::Dialect::Postgres {
            out.push(ui.checkbox(
                "cascade",
                t!("db.confirm_cascade"),
                c.cascade,
                DbMsg::ConfirmCascade,
            ));
        }
        if let Some(error) = &c.error {
            out.push(text(error.clone()).style(TextStyle::Error));
        }
        if c.running {
            out.push(muted(t!("db.confirm_running").to_string()));
        }
        out.push(footer(
            [],
            [
                ui.button(t!("db.guard_cancel").to_string(), DbMsg::ConfirmClose),
                ui.button_if(action, (!c.running).then_some(DbMsg::ConfirmRun))
                    .button_style(ButtonStyle::Danger),
            ],
        ));
        return column(out).spacing(12.0);
    }
    if let Some(t) = &state.ssh_trust {
        let mut out = vec![muted(t!("db.ssh_trust_text").to_string())];
        for key in &t.keys {
            out.push(text(key.fingerprint.clone()).style(TextStyle::Mono));
        }
        if t.scanning {
            out.push(muted(t!("db.ssh_scanning").to_string()));
        }
        if let Some(error) = &t.error {
            out.push(text(error.clone()).style(TextStyle::Error));
        }
        out.push(footer(
            [],
            [
                ui.button(t!("db.guard_cancel").to_string(), DbMsg::SshTrustNo),
                ui.button_if(
                    t!("db.ssh_trust_yes").to_string(),
                    (!t.keys.is_empty()).then_some(DbMsg::SshTrustYes),
                )
                .button_style(ButtonStyle::Primary),
            ],
        ));
        return column(out).spacing(12.0);
    }
    if let Some(n) = &state.new_schema {
        let field = ui
            .input(
                "schema_name",
                &n.name,
                t!("db.new_schema_name"),
                DbMsg::SchemaName,
            )
            .focused();
        let mut out = vec![ui.submit(field, DbMsg::SchemaCreate)];
        if let Some(error) = &n.error {
            out.push(text(error.clone()).style(TextStyle::Error));
        }
        out.push(footer(
            [],
            [
                ui.button(t!("db.guard_cancel").to_string(), DbMsg::SchemaClose),
                ui.button_if(
                    t!("db.dcreate").to_string(),
                    (!n.running && !n.name.trim().is_empty()).then_some(DbMsg::SchemaCreate),
                )
                .button_style(ButtonStyle::Primary),
            ],
        ));
        return column(out).spacing(12.0);
    }
    let mut out = Vec::new();
    if let Some(view) = &state.links {
        for (outgoing, title, hint) in [
            (
                true,
                t!("db.links_out").to_string(),
                t!("db.links_out_hint").to_string(),
            ),
            (
                false,
                t!("db.links_in").to_string(),
                t!("db.links_in_hint").to_string(),
            ),
        ] {
            let group: Vec<_> = view
                .links
                .iter()
                .filter(|l| l.outgoing == outgoing)
                .collect();
            if group.is_empty() {
                continue;
            }
            out.push(text(title).style(TextStyle::Bold));
            out.push(muted(hint));
            for link in group {
                let name = if link.schema == "public" || link.schema == view.schema {
                    link.table.clone()
                } else {
                    format!("{}.{}", link.schema, link.table)
                };
                out.push(ui.tool(
                    format!("{name}  {}", crate::database::ddl::short_label(&link.label)),
                    DbMsg::OpenRelated(
                        view.conn,
                        view.database.clone(),
                        link.schema.clone(),
                        link.table.clone(),
                        link.filter.clone(),
                    ),
                ));
            }
        }
        return column(out).spacing(8.0);
    }
    if let Some(view) = &state.text {
        if let Some(svg) = &view.image {
            out.push(image(svg.clone()).height(240.0));
        }
        // Only read, but selected and copied as one wants (its menu too).
        let language = if view.sql { "sql" } else { "" };
        out.push(
            ardoise_plugin::ui::editor("text_view", view.text.clone(), language)
                .read_only()
                .height(320.0),
        );
        out.push(muted(crate::database::counted(
            "db.text_size",
            view.text.chars().count(),
        )));
        let mut actions = Vec::new();
        if view.sql {
            actions.push(
                ui.button(t!("db.text_modify").to_string(), DbMsg::TextToConsole)
                    .button_style(ButtonStyle::Primary),
            );
        }
        out.push(footer(
            [
                ui.icon_tool("copy", t!("db.text_copy").to_string(), DbMsg::TextCopy)
                    .button_style(ButtonStyle::Outline),
            ],
            actions,
        ));
    }
    column(out).spacing(12.0)
}

// ─── Diagram ───────────────────────────────────────────────────────────────

pub fn diagram(ui: &mut Ui, shown: &crate::database::diagram::Shown) -> Node {
    column([
        row([
            heading(t!("db.diagram_title", schema = shown.title.as_str()).to_string()),
            ui.tool(t!("db.diagram_mermaid").to_string(), DbMsg::CopyDiagram),
        ])
        .spacing(8.0),
        scroll(image(crate::database::diagram::svg(
            &shown.diagram,
            ui.dark,
        ))),
    ])
    .spacing(8.0)
    .padding(12.0)
}

// ─── Plan ──────────────────────────────────────────────────────────────────

/// The share from which a step is said to weigh (its badge in orange).
const HEAVY: f64 = 0.25;

/// The picto of a step, by what it does.
fn plan_icon(label: &str) -> &'static str {
    let l = label.to_lowercase();
    if l.contains("index") {
        "key-round"
    } else if l.contains("scan") || l.contains("search") {
        "table-2"
    } else if l.contains("join") || l.contains("nested loop") {
        "git-merge"
    } else if l.contains("sort") {
        "arrow-down-up"
    } else if l.contains("aggregate") || l.contains("group") {
        "layers"
    } else if l.contains("hash") {
        "hash"
    } else if l.contains("limit") {
        "minus"
    } else {
        "circle-dot"
    }
}

fn plan_items(
    ui: &mut Ui,
    view: &crate::database::plan::PlanView,
    nodes: &[crate::database::plan::PlanNode],
    place: &str,
) -> Vec<ardoise_plugin::ui::TreeItem> {
    use ardoise_plugin::ui::Tone;
    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let place = format!("{place}/{i}");
            let toggle = DbMsg::PlanToggle(place.clone());
            let mut item = ui
                .tree_item(node.label.clone(), toggle.clone())
                .icon(plan_icon(&node.label));
            if !node.detail.is_empty() {
                item = item.detail(node.detail.clone());
            }
            // Its own share of the whole: in orange when it weighs.
            if let Some(share) = node.share.filter(|s| *s >= 0.01) {
                let tone = if share >= HEAVY {
                    Tone::Warn
                } else {
                    Tone::Quiet
                };
                item = item.status(format!("{:.0} %", share * 100.0), tone);
            }
            let mut children: Vec<ardoise_plugin::ui::TreeItem> = node
                .notes
                .iter()
                .map(|(what, value)| {
                    let note = ui
                        .tree_item(value.clone(), DbMsg::PlanToggle(place.clone()))
                        .icon("funnel");
                    if what.is_empty() {
                        note
                    } else {
                        note.detail(what.clone())
                    }
                })
                .collect();
            children.extend(plan_items(ui, view, &node.children, &place));
            if !children.is_empty() {
                ui.on_toggle(&item, toggle);
                item = item
                    .expandable()
                    .expanded(!view.folded.contains(&place))
                    .children(children);
            }
            item
        })
        .collect()
}

/// The plans of the statements explained: each step in a tree, what it
/// takes and its own share of the whole.
pub fn plan(ui: &mut Ui, view: &crate::database::plan::PlanView) -> Node {
    let mut body = vec![row([
        heading(super::plan_title(view)),
        fill(),
        ui.tool(t!("db.plan_copy").to_string(), DbMsg::CopyText(view.raw())),
    ])
    .spacing(8.0)];
    let mut items = Vec::new();
    for (i, plan) in view.plans.iter().enumerate() {
        body.push(text(super::console::one_line(&plan.sql)).style(TextStyle::Mono));
        if !plan.summary.is_empty() {
            body.push(muted(plan.summary.join(" · ")));
        }
        let nodes = plan_items(ui, view, &plan.nodes, &i.to_string());
        if view.plans.len() == 1 {
            items = nodes;
        } else {
            body.push(ardoise_plugin::ui::tree(format!("plan{i}"), nodes));
        }
    }
    if view.plans.len() == 1 {
        body.push(scroll(ardoise_plugin::ui::tree("plan", items)));
        return column(body).spacing(8.0).padding(12.0);
    }
    scroll(column(body).spacing(8.0).padding(12.0))
}
