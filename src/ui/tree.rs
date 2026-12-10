//! The Database panel of the sidebar: the data sources, their databases,
//! schemas, tables (and what a table is made of), functions, sequences and
//! types; under the tree, what can be done to the node picked.

use ardoise_plugin::ui::{
    column, fill, row, scroll, separator, text, tree, ButtonStyle, MenuItem, Node, TextStyle,
    TreeItem,
};

use super::Ui;
use crate::app::App;
use crate::database::protocol::{Dialect, Kind};
use crate::database::{DbMsg, Picked, SqlTemplate, Tree};

fn glyph(kind: Kind) -> &'static str {
    match kind {
        Kind::Table => "▦",
        Kind::View => "◫",
        Kind::Matview => "◨",
        Kind::Foreign => "▤",
    }
}

pub fn view(ui: &mut Ui, app: &App) -> Node {
    let state = &app.db;
    // The title, then the pictos: add (the accent), console, refresh, fold.
    let header = vec![
        // The title is the panel's own (its header), not repeated here.
        fill(),
        ui.icon_tool("plus", t!("db.add").to_string(), DbMsg::OpenDialog(None))
            .button_style(ButtonStyle::Primary),
        ui.icon_tool("terminal", t!("db.console").to_string(), DbMsg::ShowConsole),
        ui.icon_tool("refresh-cw", t!("db.refresh").to_string(), DbMsg::ReloadAll),
        ui.icon_tool(
            "chevrons-up-down",
            t!("db.collapse_all").to_string(),
            DbMsg::CollapseAll,
        ),
    ];
    if state.connections.is_empty() {
        return column([
            row(header).spacing(4.0),
            text(t!("db.empty").to_string()).style(TextStyle::Muted),
            ui.primary(t!("db.add").to_string(), DbMsg::OpenDialog(None)),
        ])
        .spacing(8.0)
        .padding(8.0);
    }
    let needle = state.tree_filter.trim().to_lowercase();
    let filtering = !needle.is_empty();
    let hit = |name: &str| !filtering || name.to_lowercase().contains(&needle);
    let is_open = |key: &str| filtering || state.open.contains(key);
    let picked = state.tree_picked.clone();
    // What stands at the top: a data source, or the folder of a group (its
    // place in `folders`).
    let mut slots: Vec<Result<TreeItem, usize>> = Vec::new();
    let mut folders: Vec<(String, Vec<TreeItem>)> = Vec::new();
    for connection in &state.connections {
        let id = connection.id;
        let key = id.to_string();
        let open = state.open.contains(&key)
            || (filtering && matches!(state.trees.get(&id), Some(Tree::Loaded(_))));
        let mut children: Vec<TreeItem> = Vec::new();
        let note = |ui: &mut Ui, label: String, msg: DbMsg| ui.tree_item(label, msg);
        match state.trees.get(&id) {
            None | Some(Tree::Loading) if open => {
                children.push(note(ui, t!("db.loading").to_string(), DbMsg::Reload(id)))
            }
            None | Some(Tree::Loading) => {}
            Some(Tree::Failed(error)) => {
                children.push(note(ui, error.clone(), DbMsg::OpenDialog(Some(id))).icon("⚠"))
            }
            Some(Tree::Loaded(databases)) if databases.iter().all(|d| d.schemas.is_empty()) => {
                children.push(note(ui, t!("db.no_tables").to_string(), DbMsg::Reload(id)))
            }
            Some(Tree::Loaded(databases)) => {
                let several = databases.len() > 1;
                for database in databases {
                    let database_key = format!("{id}/{}", database.name);
                    // Menus only on the rows that can be seen: a closed
                    // branch would carry them for nothing.
                    let schemas_seen = open && (!several || is_open(&database_key));
                    let mut schemas: Vec<TreeItem> = Vec::new();
                    for schema in &database.schemas {
                        let tables: Vec<_> =
                            schema.tables.iter().filter(|t| hit(&t.name)).collect();
                        let routines: Vec<_> =
                            schema.routines.iter().filter(|r| hit(&r.name)).collect();
                        let sequences: Vec<_> =
                            schema.sequences.iter().filter(|n| hit(n)).collect();
                        let types: Vec<_> = schema.types.iter().filter(|n| hit(n)).collect();
                        if filtering
                            && tables.is_empty()
                            && routines.is_empty()
                            && sequences.is_empty()
                            && types.is_empty()
                        {
                            continue;
                        }
                        let schema_key = format!("{database_key}/{}", schema.name);
                        let tables_seen = schemas_seen && is_open(&schema_key);
                        let mut items: Vec<TreeItem> = Vec::new();
                        for table in tables {
                            let table_key = (
                                id,
                                database.name.clone(),
                                schema.name.clone(),
                                table.name.clone(),
                            );
                            // What the table is made of, read when it opens.
                            let shown: Vec<TreeItem> = match state.structures.get(&table_key) {
                                Some(structure) => {
                                    let mut lines: Vec<TreeItem> = structure_lines(structure)
                                        .into_iter()
                                        .map(|(g, label, detail)| {
                                            let line = ui
                                                .tree_item(
                                                    label,
                                                    DbMsg::Picked(Picked::Table(
                                                        id,
                                                        database.name.clone(),
                                                        schema.name.clone(),
                                                        table.name.clone(),
                                                        table.kind,
                                                    )),
                                                )
                                                .icon(g);
                                            match detail {
                                                Some(d) => line.detail(d),
                                                None => line,
                                            }
                                        })
                                        .collect();
                                    lines.extend(trigger_items(
                                        ui,
                                        &table_key,
                                        structure,
                                        connection.dialect,
                                    ));
                                    lines
                                }
                                None => Vec::new(),
                            };
                            let picked = Picked::Table(
                                id,
                                database.name.clone(),
                                schema.name.clone(),
                                table.name.clone(),
                                table.kind,
                            );
                            let mut line = ui
                                .tree_item(table.name.clone(), DbMsg::Picked(picked.clone()))
                                .icon(glyph(table.kind));
                            if tables_seen {
                                line = line.menu(menu(ui, &picked, connection.dialect));
                            }
                            let toggle = DbMsg::ToggleTable(
                                id,
                                database.name.clone(),
                                schema.name.clone(),
                                table.name.clone(),
                            );
                            ui.on_toggle(&line, toggle);
                            let line = line
                                .expandable()
                                .expanded(
                                    state.open.contains(&format!("{schema_key}/{}", table.name)),
                                )
                                .children(shown);
                            items.push(line);
                        }
                        // Functions, sequences and types, each in a folder.
                        let folder = |ui: &mut Ui,
                                      name: &str,
                                      icon: &str,
                                      label: String,
                                      rows: Vec<TreeItem>| {
                            let key = format!("{schema_key}/{name}");
                            ui.tree_item(label, DbMsg::Toggle(key.clone()))
                                .icon(icon)
                                .detail(rows.len().to_string())
                                .expandable()
                                .expanded(is_open(&key))
                                .children(rows)
                        };
                        if !routines.is_empty() {
                            let rows = routines
                                .iter()
                                .map(|r| {
                                    let picked = Picked::Routine(
                                        id,
                                        database.name.clone(),
                                        schema.name.clone(),
                                        r.name.clone(),
                                        r.args.clone(),
                                        r.procedure,
                                    );
                                    ui.tree_item(
                                        format!("{}({})", r.name, r.args),
                                        DbMsg::ShowFunction(
                                            id,
                                            database.name.clone(),
                                            schema.name.clone(),
                                            r.name.clone(),
                                            r.args.clone(),
                                        ),
                                    )
                                    .icon("ƒ")
                                    .menu(menu(
                                        ui,
                                        &picked,
                                        connection.dialect,
                                    ))
                                })
                                .collect();
                            items.push(folder(
                                ui,
                                "routines",
                                "ƒ",
                                t!("db.tree_routines").to_string(),
                                rows,
                            ));
                        }
                        if !sequences.is_empty() {
                            let rows = sequences
                                .iter()
                                .map(|n| {
                                    let picked = Picked::Sequence(
                                        id,
                                        database.name.clone(),
                                        schema.name.clone(),
                                        n.to_string(),
                                    );
                                    ui.tree_item(n.to_string(), DbMsg::Toggle(schema_key.clone()))
                                        .icon("hash")
                                        .menu(menu(ui, &picked, connection.dialect))
                                })
                                .collect();
                            items.push(folder(
                                ui,
                                "sequences",
                                "hash",
                                t!("db.tree_sequences").to_string(),
                                rows,
                            ));
                        }
                        if !types.is_empty() {
                            let rows = types
                                .iter()
                                .map(|n| {
                                    let picked = Picked::Type(
                                        id,
                                        database.name.clone(),
                                        schema.name.clone(),
                                        n.to_string(),
                                    );
                                    ui.tree_item(n.to_string(), DbMsg::Toggle(schema_key.clone()))
                                        .icon("τ")
                                        .menu(menu(ui, &picked, connection.dialect))
                                })
                                .collect();
                            items.push(folder(
                                ui,
                                "types",
                                "τ",
                                t!("db.tree_types").to_string(),
                                rows,
                            ));
                        }
                        let picked = Picked::Schema(id, database.name.clone(), schema.name.clone());
                        let mut line = ui
                            .tree_item(schema.name.clone(), DbMsg::Picked(picked.clone()))
                            .icon("◇");
                        // How many tables, when they are all there.
                        if !filtering {
                            line = line.detail(schema.tables.len().to_string());
                        }
                        if schemas_seen {
                            line = line.menu(menu(ui, &picked, connection.dialect));
                        }
                        ui.on_toggle(&line, DbMsg::Toggle(schema_key.clone()));
                        schemas.push(
                            line.expandable()
                                .expanded(is_open(&schema_key))
                                .children(items),
                        );
                    }
                    if several {
                        let picked = Picked::Database(id, database.name.clone());
                        let mut line = ui
                            .tree_item(database.name.clone(), DbMsg::Picked(picked.clone()))
                            .icon("⛁");
                        if open {
                            line = line.menu(menu(ui, &picked, connection.dialect));
                        }
                        ui.on_toggle(&line, DbMsg::Toggle(database_key.clone()));
                        children.push(
                            line.expandable()
                                .expanded(is_open(&database_key))
                                .children(schemas),
                        );
                    } else {
                        children.extend(schemas);
                    }
                }
            }
        }
        let line = ui
            .tree_item(connection.label(), DbMsg::Picked(Picked::Connection(id)))
            .icon("⛃")
            .menu(menu(ui, &Picked::Connection(id), connection.dialect));
        ui.on_toggle(&line, DbMsg::Toggle(key.clone()));
        let item = line.expandable().expanded(open).children(children);
        // A data source of a group goes into the folder of that name.
        let group = connection.group.trim();
        if group.is_empty() {
            slots.push(Ok(item));
        } else if let Some(at) = folders.iter().position(|(name, _)| name == group) {
            folders[at].1.push(item);
        } else {
            folders.push((group.to_string(), vec![item]));
            // The folder stands where its first data source was.
            slots.push(Err(folders.len() - 1));
        }
    }
    let mut folders: Vec<Option<(String, Vec<TreeItem>)>> = folders.into_iter().map(Some).collect();
    let mut roots: Vec<TreeItem> = Vec::new();
    for slot in slots {
        match slot {
            Ok(item) => roots.push(item),
            Err(at) => {
                let Some((name, items)) = folders[at].take() else {
                    continue;
                };
                let key = format!("group:{name}");
                let line = ui.tree_item(name, DbMsg::Toggle(key.clone())).icon("📁");
                ui.on_toggle(&line, DbMsg::Toggle(key.clone()));
                roots.push(line.expandable().expanded(is_open(&key)).children(items));
            }
        }
    }
    let filter = ui.input(
        "tree_filter",
        &state.tree_filter,
        t!("db.tree_filter"),
        DbMsg::TreeFilter,
    );
    let mut body = vec![
        row(header).spacing(4.0),
        filter,
        scroll(tree("tree", roots)),
    ];
    if let Some(picked) = &picked {
        body.push(separator());
        body.push(bar(ui, app, picked));
    }
    column(body).spacing(6.0).padding(8.0)
}

/// One thing that can be done to a node of the tree: in its right-click
/// menu, and in the bar under the tree when `bar`.
struct Action {
    label: String,
    icon: Option<&'static str>,
    danger: bool,
    bar: bool,
    msg: DbMsg,
}

fn action(label: impl ToString, icon: Option<&'static str>, msg: DbMsg) -> Action {
    Action {
        label: label.to_string(),
        icon,
        danger: false,
        bar: false,
        msg,
    }
}

impl Action {
    /// Also a picto of the bar.
    fn bar(mut self) -> Self {
        self.bar = true;
        self
    }

    /// What cannot be undone: in red, in the last group.
    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// What can be done to a node, in groups: the menu draws a line between two
/// groups, and the bar shows those marked for it. Both come from here, so
/// they never say different things.
fn groups(picked: &Picked, dialect: Dialect) -> Vec<Vec<Action>> {
    // SQLite makes no schema (another file is attached instead).
    let schemas = dialect != Dialect::Sqlite;
    // Functions, sequences and types are those of PostgreSQL.
    let quoted = |name: &str| crate::database::completion::quoted(name, Dialect::Postgres);
    // A function, a sequence, a type: its name, and the statement that
    // drops it, written in the console to be read before it is run.
    let object = |conn: u64, database: String, schema: &str, name: &str, drop: String| {
        vec![
            action(
                t!("db.copy_object_name"),
                Some("copy"),
                DbMsg::CopyName(conn, schema.to_string(), name.to_string()),
            ),
            action(
                t!("db.drop_to_console"),
                Some("trash-2"),
                DbMsg::ObjectToConsole(conn, database, drop),
            )
            .danger(),
        ]
    };
    match picked.clone() {
        Picked::Routine(id, database, schema, name, args, procedure) => {
            let what = if procedure { "PROCEDURE" } else { "FUNCTION" };
            let drop = format!("DROP {what} {}.{}({args});", quoted(&schema), quoted(&name));
            let mut first = object(id, database.clone(), &schema, &name, drop);
            let drop = first.pop().expect("drop");
            first.insert(
                0,
                action(
                    t!("db.show_definition"),
                    Some("code-xml"),
                    DbMsg::ShowFunction(id, database, schema, name, args),
                ),
            );
            vec![first, vec![drop]]
        }
        Picked::Sequence(id, database, schema, name) => {
            let sequence = format!("{}.{}", quoted(&schema), quoted(&name));
            let drop = format!("DROP SEQUENCE {sequence};");
            let mut both = object(id, database.clone(), &schema, &name, drop);
            let drop = both.pop().expect("drop");
            // Back to its first value: written, to be read before it runs.
            both.push(action(
                t!("db.sequence_restart"),
                Some("rotate-ccw"),
                DbMsg::ObjectToConsole(id, database, format!("ALTER SEQUENCE {sequence} RESTART;")),
            ));
            vec![both, vec![drop]]
        }
        Picked::Type(id, database, schema, name) => {
            let drop = format!("DROP TYPE {}.{};", quoted(&schema), quoted(&name));
            let mut both = object(id, database, &schema, &name, drop);
            let drop = both.pop().expect("drop");
            vec![both, vec![drop]]
        }
        Picked::Connection(id) => vec![
            vec![
                action(t!("db.refresh"), Some("refresh-cw"), DbMsg::Reload(id)).bar(),
                action(
                    t!("db.console"),
                    Some("terminal"),
                    DbMsg::ConsoleConnection(id),
                )
                .bar(),
            ],
            vec![
                action(
                    t!("db.edit_source"),
                    Some("pencil"),
                    DbMsg::OpenDialog(Some(id)),
                )
                .bar(),
                action(t!("db.duplicate"), Some("copy"), DbMsg::Duplicate(id)).bar(),
            ],
        ],
        Picked::Database(id, database) => vec![
            schemas
                .then(|| {
                    action(
                        t!("db.new_schema"),
                        Some("plus"),
                        DbMsg::NewSchema(id, database.clone()),
                    )
                    .bar()
                })
                .into_iter()
                .collect(),
            vec![
                action(
                    t!("db.search_all"),
                    Some("search"),
                    DbMsg::SearchAllOpen(id, database.clone(), String::new()),
                ),
                action(
                    t!("db.health_short"),
                    Some("heart-pulse"),
                    DbMsg::OpenHealth(id, database.clone()),
                )
                .bar(),
            ],
            vec![
                action(
                    t!("db.backup"),
                    Some("archive"),
                    DbMsg::BackupOpen(id, database.clone(), String::new(), String::new(), false),
                )
                .bar(),
                action(
                    t!("db.restore_short"),
                    Some("archive-restore"),
                    DbMsg::BackupOpen(id, database, String::new(), String::new(), true),
                )
                .bar(),
            ],
        ],
        Picked::Schema(id, database, schema) => vec![
            vec![action(
                t!("db.new_table"),
                Some("plus"),
                DbMsg::NewTable(id, database.clone(), schema.clone()),
            )
            .bar()]
            .into_iter()
            .chain(schemas.then(|| {
                action(
                    t!("db.new_schema"),
                    Some("folder-plus"),
                    DbMsg::NewSchema(id, database.clone()),
                )
            }))
            .collect(),
            vec![
                action(
                    t!("db.diagram_short"),
                    Some("git-fork"),
                    DbMsg::ShowDiagram(id, database.clone(), schema.clone()),
                )
                .bar(),
                action(
                    t!("db.compare"),
                    Some("git-compare"),
                    DbMsg::CompareOpen(id, database.clone(), schema.clone()),
                ),
                action(
                    t!("db.search_all"),
                    Some("search"),
                    DbMsg::SearchAllOpen(id, database.clone(), schema.clone()),
                ),
                action(
                    t!("db.health_short"),
                    Some("heart-pulse"),
                    DbMsg::OpenHealth(id, database.clone()),
                )
                .bar(),
            ],
            vec![
                action(
                    t!("db.backup"),
                    Some("archive"),
                    DbMsg::BackupOpen(id, database.clone(), schema.clone(), String::new(), false),
                )
                .bar(),
                action(
                    t!("db.restore_short"),
                    Some("archive-restore"),
                    DbMsg::BackupOpen(id, database, schema, String::new(), true),
                )
                .bar(),
            ],
        ],
        Picked::Table(a, b, c, d, kind) => {
            let open = action(
                t!("db.table_open"),
                Some("table-2"),
                DbMsg::OpenTable(a, b.clone(), c.clone(), d.clone()),
            );
            let drop_label = match kind {
                Kind::Table => t!("db.table_drop"),
                Kind::View => t!("db.view_drop"),
                Kind::Matview => t!("db.matview_drop"),
                Kind::Foreign => t!("db.foreign_drop"),
            };
            let drop = action(
                drop_label,
                Some("trash-2"),
                DbMsg::AskDrop(a, b.clone(), c.clone(), d.clone(), kind),
            )
            .danger();
            // From the table to the console: a query to start from, and its
            // name to type it elsewhere.
            let new_query = action(
                t!("db.table_new_query"),
                Some("terminal"),
                DbMsg::TableSql(a, b.clone(), c.clone(), d.clone(), SqlTemplate::Select),
            );
            let copy_name = action(
                t!("db.copy_object_name"),
                Some("copy"),
                DbMsg::CopyName(a, c.clone(), d.clone()),
            );
            if kind != Kind::Table {
                return vec![
                    vec![
                        open,
                        action(
                            t!("db.show_definition"),
                            Some("code-xml"),
                            DbMsg::ShowDefinition(a, b, c, d, kind),
                        )
                        .bar(),
                    ],
                    vec![new_query, copy_name],
                    vec![drop],
                ];
            }
            vec![
                vec![
                    open,
                    action(
                        t!("db.table_modify"),
                        Some("pencil"),
                        DbMsg::OpenDesigner(a, b.clone(), c.clone(), d.clone()),
                    )
                    .bar(),
                    action(
                        t!("db.table_ddl"),
                        Some("code-xml"),
                        DbMsg::ShowDdl(a, b.clone(), c.clone(), d.clone()),
                    )
                    .bar(),
                ],
                vec![
                    new_query,
                    action(
                        t!("db.table_insert"),
                        Some("file-plus"),
                        DbMsg::TableSql(a, b.clone(), c.clone(), d.clone(), SqlTemplate::Insert),
                    ),
                    action(
                        t!("db.table_update"),
                        Some("text-cursor-input"),
                        DbMsg::TableSql(a, b.clone(), c.clone(), d.clone(), SqlTemplate::Update),
                    ),
                    copy_name,
                ],
                vec![
                    action(
                        t!("db.import"),
                        Some("upload"),
                        DbMsg::ImportOpen(a, b.clone(), c.clone(), d.clone()),
                    )
                    .bar(),
                    action(
                        t!("db.seed"),
                        Some("sparkles"),
                        DbMsg::SeedOpen(a, b.clone(), c.clone(), d.clone()),
                    ),
                ],
                vec![
                    action(
                        t!("db.copy_table"),
                        Some("copy"),
                        DbMsg::CopyOpen(a, b.clone(), c.clone(), d.clone()),
                    )
                    .bar(),
                    action(
                        t!("db.backup"),
                        Some("archive"),
                        DbMsg::BackupOpen(a, b.clone(), c.clone(), d.clone(), false),
                    )
                    .bar(),
                ],
                vec![
                    action(
                        t!("db.table_empty"),
                        Some("x"),
                        DbMsg::AskEmpty(a, b.clone(), c.clone(), d.clone()),
                    )
                    .danger(),
                    drop,
                ],
            ]
        }
    }
}

/// Groups as the items of a menu: a line between two groups that have
/// something, never at the top nor at the bottom.
pub(super) fn menu_of<T>(
    groups: Vec<Vec<T>>,
    mut item: impl FnMut(T) -> MenuItem,
) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::new();
    for group in groups.into_iter().filter(|g| !g.is_empty()) {
        if !out.is_empty() {
            out.push(MenuItem::separator());
        }
        out.extend(group.into_iter().map(&mut item));
    }
    out
}

/// The right-click menu of a node.
fn menu(ui: &mut Ui, picked: &Picked, dialect: Dialect) -> Vec<MenuItem> {
    menu_from(ui, groups(picked, dialect))
}

/// The items of a menu, from its groups of actions.
fn menu_from(ui: &mut Ui, groups: Vec<Vec<Action>>) -> Vec<MenuItem> {
    menu_of(groups, |a| {
        let mut item = MenuItem::new(a.label, ui.act(a.msg));
        if let Some(icon) = a.icon {
            item = item.icon(icon);
        }
        if a.danger {
            item = item.danger();
        }
        item
    })
}

/// Under the tree, for the node picked: its name, the pictos of what is
/// done most, and where the rest is.
fn bar(ui: &mut Ui, app: &App, picked: &Picked) -> Node {
    let label = |id: u64| {
        app.db
            .connections
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.label())
            .unwrap_or_default()
    };
    let name = match picked {
        Picked::Connection(id) => label(*id),
        Picked::Database(id, database) => format!("{} · {database}", label(*id)),
        Picked::Schema(_, _, schema) => schema.clone(),
        Picked::Table(_, _, schema, table, _)
        | Picked::Sequence(_, _, schema, table)
        | Picked::Type(_, _, schema, table) => format!("{schema}.{table}"),
        Picked::Routine(_, _, schema, name, args, _) => format!("{schema}.{name}({args})"),
    };
    let id = match picked {
        Picked::Connection(id)
        | Picked::Database(id, ..)
        | Picked::Schema(id, ..)
        | Picked::Table(id, ..)
        | Picked::Routine(id, ..)
        | Picked::Sequence(id, ..)
        | Picked::Type(id, ..) => *id,
    };
    let dialect = app.db.connection(id).map(|c| c.dialect).unwrap_or_default();
    let mut tools: Vec<Node> = groups(picked, dialect)
        .into_iter()
        .flatten()
        .filter(|a| a.bar)
        .map(|a| ui.icon_tool(a.icon.unwrap_or("ellipsis"), a.label, a.msg))
        .collect();
    tools.push(fill());
    tools.push(text(t!("db.tree_hint").to_string()).style(TextStyle::Muted));
    column([text(name).style(TextStyle::Mono), row(tools).spacing(2.0)]).spacing(4.0)
}

/// A trigger as the tree says it: its name, and when it fires (`BEFORE
/// UPDATE`), read from its definition.
pub(crate) fn trigger_parts(definition: &str) -> Option<(String, String)> {
    let upper = definition.to_ascii_uppercase();
    let at = upper.find("TRIGGER ")? + "TRIGGER ".len();
    let rest = definition[at..].trim_start();
    let (name, after) = match rest.chars().next()? {
        quote @ ('"' | '`') => {
            let end = rest[1..].find(quote)? + 1;
            (rest[1..end].to_string(), &rest[end + 1..])
        }
        _ => {
            let end = rest.find(char::is_whitespace)?;
            (rest[..end].to_string(), &rest[end..])
        }
    };
    let on = after.to_ascii_uppercase().find(" ON ")?;
    let when = after[..on].split_whitespace().collect::<Vec<_>>().join(" ");
    Some((name, when))
}

/// The triggers of a table, under it: a click shows the definition, the
/// menu writes the statement that drops it in the console.
fn trigger_items(
    ui: &mut Ui,
    key: &crate::database::TableKey,
    structure: &crate::database::protocol::Structure,
    dialect: Dialect,
) -> Vec<TreeItem> {
    let (conn, database, schema, table) = key;
    structure
        .extra
        .triggers
        .iter()
        .filter_map(|definition| {
            let (name, when) = trigger_parts(definition)?;
            let drop = crate::database::ddl::drop_trigger(dialect, schema, table, &name);
            let show = DbMsg::ShowText(
                name.clone(),
                definition.clone(),
                Some((*conn, database.clone())),
            );
            let groups = vec![
                vec![action(
                    t!("db.show_definition"),
                    Some("code-xml"),
                    show.clone(),
                )],
                vec![action(
                    t!("db.drop_to_console"),
                    Some("trash-2"),
                    DbMsg::ObjectToConsole(*conn, database.clone(), drop),
                )
                .danger()],
            ];
            let menu = menu_from(ui, groups);
            let item = ui.tree_item(name, show).icon("zap").detail(format!(
                "{} · {}",
                t!("db.tree_trigger"),
                when.to_lowercase()
            ));
            Some(item.menu(menu))
        })
        .collect()
}

/// What a table is made of, as lines of the tree: a glyph, the name, and
/// grey after it what it is (`text · NOT NULL`, `unique`).
fn structure_lines(
    s: &crate::database::protocol::Structure,
) -> Vec<(&'static str, String, Option<String>)> {
    use crate::database::designer::{list, parse_constraint};
    use crate::database::protocol::ConstraintKind;
    let columns_of = |kind: ConstraintKind| -> Vec<String> {
        s.constraints
            .iter()
            .filter(|c| c.kind == kind)
            .filter_map(|c| parse_constraint(kind, &c.definition))
            .flat_map(|p| list(&p.columns))
            .collect()
    };
    let (keys, foreign) = (
        columns_of(ConstraintKind::Primary),
        columns_of(ConstraintKind::Foreign),
    );
    let mut out = Vec::new();
    for c in &s.columns {
        let key = keys.contains(&c.name);
        let glyph = if key {
            "⚷"
        } else if foreign.contains(&c.name) {
            "→"
        } else {
            "·"
        };
        // A key is never NULL: said only of the other columns.
        let detail = if c.nullable || key {
            c.kind.clone()
        } else {
            format!("{} · NOT NULL", c.kind)
        };
        out.push((glyph, c.name.clone(), Some(detail)));
    }
    for i in &s.indexes {
        let (glyph, what) = if i.unique {
            ("◆", t!("db.tree_unique_index"))
        } else {
            ("◇", t!("db.tree_index"))
        };
        out.push((glyph, i.name.clone(), Some(what.to_string())));
    }
    for c in s
        .constraints
        .iter()
        .filter(|c| c.kind != ConstraintKind::Primary)
    {
        let (glyph, what) = match c.kind {
            ConstraintKind::Unique => ("◆", Some(t!("db.tree_unique"))),
            ConstraintKind::Foreign => ("→", Some(t!("db.tree_foreign"))),
            ConstraintKind::Check => ("✓", Some(t!("db.tree_check"))),
            _ => ("·", None),
        };
        out.push((glyph, c.name.clone(), what.map(|w| w.to_string())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::protocol::{
        ColumnDef, ConstraintDef, ConstraintKind, Database, IndexDef, Schema, Structure, Table,
    };
    use crate::database::{Dialog, Field};
    use ardoise_plugin::protocol::UiEvent;

    #[test]
    fn sqlite_is_not_offered_a_new_schema() {
        let made = |picked: &Picked, dialect| {
            groups(picked, dialect)
                .into_iter()
                .flatten()
                .any(|a| matches!(a.msg, DbMsg::NewSchema(..)))
        };
        let database = Picked::Database(1, "main".into());
        let schema = Picked::Schema(1, "main".into(), "main".into());
        for picked in [&database, &schema] {
            assert!(made(picked, Dialect::Postgres));
            assert!(made(picked, Dialect::Mysql));
            assert!(!made(picked, Dialect::Sqlite));
        }
    }

    /// A data source `shop` open on its schema `public`: a table `items`,
    /// open on its structure, and a view.
    fn app() -> (App, u64) {
        let mut app = App::new();
        app.db.connections.clear();
        let mut form = Dialog::new();
        form.set(Field::Name, "Test".into());
        let id = app.db.apply(&form).unwrap();
        let table = |name: &str, kind| Table {
            name: name.into(),
            kind,
        };
        app.db.trees.insert(
            id,
            Tree::Loaded(vec![Database {
                name: "shop".into(),
                current: true,
                schemas: vec![Schema {
                    name: "public".into(),
                    tables: vec![table("items", Kind::Table), table("totals", Kind::View)],
                    sequences: vec!["invoice_number".into()],
                    ..Schema::default()
                }],
            }]),
        );
        for key in [
            id.to_string(),
            format!("{id}/shop/public"),
            format!("{id}/shop/public/items"),
        ] {
            app.db.open.insert(key);
        }
        let column = |name: &str, kind: &str, nullable: bool| ColumnDef {
            name: name.into(),
            kind: kind.into(),
            nullable,
            default: None,
            identity: String::new(),
            generated: false,
            comment: String::new(),
        };
        app.db.structures.insert(
            (id, "shop".into(), "public".into(), "items".into()),
            Structure {
                columns: vec![
                    column("id", "integer", false),
                    column("label", "text", false),
                    column("note", "text", true),
                ],
                constraints: vec![
                    ConstraintDef {
                        name: "items_pkey".into(),
                        kind: ConstraintKind::Primary,
                        definition: "PRIMARY KEY (id)".into(),
                    },
                    ConstraintDef {
                        name: "items_label_key".into(),
                        kind: ConstraintKind::Unique,
                        definition: "UNIQUE (label)".into(),
                    },
                ],
                indexes: vec![IndexDef {
                    name: "items_note".into(),
                    definition: "CREATE INDEX items_note ON items (note)".into(),
                    unique: false,
                }],
                ..Structure::default()
            },
        );
        (app, id)
    }

    /// The rows of the tree, depth first.
    fn rows(node: &Node) -> Vec<TreeItem> {
        fn walk(items: &[TreeItem], out: &mut Vec<TreeItem>) {
            for item in items {
                out.push(item.clone());
                walk(&item.children, out);
            }
        }
        fn find(node: &Node, out: &mut Vec<TreeItem>) {
            match node {
                Node::Tree { items, .. } => walk(items, out),
                Node::Column { children, .. } | Node::Row { children, .. } => {
                    children.iter().for_each(|c| find(c, out))
                }
                Node::Scroll { child, .. } => find(child, out),
                _ => {}
            }
        }
        let mut out = Vec::new();
        find(node, &mut out);
        out
    }

    fn row_of<'a>(rows: &'a [TreeItem], label: &str) -> &'a TreeItem {
        rows.iter().find(|r| r.label == label).unwrap()
    }

    /// The message an item of a menu sends, as the editor sends it.
    fn picked(ui: &Ui, row: &TreeItem, item: &MenuItem) -> DbMsg {
        let event = UiEvent {
            panel: "database".into(),
            action: item.action.clone(),
            value: Some(serde_json::json!({ "item": row.id })),
        };
        ui.message(&event).unwrap()
    }

    #[test]
    fn the_structure_says_the_type_beside_the_name_and_not_null_once() {
        let (app, _) = app();
        let mut ui = Ui::new(true);
        let rows = rows(&view(&mut ui, &app));
        let detail = |label: &str| row_of(&rows, label).detail.clone();
        // The key is never NULL: not said again.
        assert_eq!(detail("id").as_deref(), Some("integer"));
        assert_eq!(detail("label").as_deref(), Some("text · NOT NULL"));
        assert_eq!(detail("note").as_deref(), Some("text"));
        assert_eq!(
            detail("items_label_key"),
            Some(t!("db.tree_unique").to_string())
        );
        assert_eq!(detail("items_note"), Some(t!("db.tree_index").to_string()));
        // The folders: a glyph, and their count apart.
        let folder = row_of(&rows, &t!("db.tree_sequences"));
        assert_eq!(folder.icon.as_deref(), Some("hash"));
        assert_eq!(folder.detail.as_deref(), Some("1"));
        // A schema says how many tables it has, when nothing is filtered.
        assert_eq!(row_of(&rows, "public").detail.as_deref(), Some("2"));
        // The lines of a structure have no menu.
        assert!(row_of(&rows, "label").menu.is_empty());
    }

    #[test]
    fn the_triggers_of_a_table_are_under_it_with_their_definition_and_drop() {
        let (mut app, id) = app();
        let key = (
            id,
            "shop".to_string(),
            "public".to_string(),
            "items".to_string(),
        );
        let definition =
            "CREATE TRIGGER touch_items BEFORE INSERT OR UPDATE ON public.items FOR EACH ROW EXECUTE FUNCTION touch()";
        app.db.structures.get_mut(&key).unwrap().extra.triggers = vec![definition.into()];
        let mut ui = Ui::new(true);
        let rows = rows(&view(&mut ui, &app));
        let line = row_of(&rows, "touch_items");
        assert_eq!(
            line.detail.as_deref(),
            Some(format!("{} · before insert or update", t!("db.tree_trigger")).as_str())
        );
        let sent: Vec<DbMsg> = line
            .menu
            .iter()
            .filter(|m| !m.separator)
            .map(|m| picked(&ui, line, m))
            .collect();
        assert!(
            matches!(&sent[0], DbMsg::ShowText(n, d, _) if n == "touch_items" && d == definition)
        );
        assert!(matches!(&sent[1], DbMsg::ObjectToConsole(i, d, sql)
            if *i == id && d == "shop" && sql == "DROP TRIGGER touch_items ON public.items;"));
        assert!(line.menu.last().unwrap().danger);
        // A name between quotes, and how MySQL writes them.
        assert_eq!(
            trigger_parts("CREATE TRIGGER \"Audit It\" AFTER DELETE ON t FOR EACH ROW BEGIN END"),
            Some(("Audit It".into(), "AFTER DELETE".into()))
        );
        assert_eq!(
            trigger_parts("CREATE DEFINER=`root`@`%` TRIGGER `stamp` BEFORE UPDATE ON `t` FOR EACH ROW SET NEW.at = NOW()"),
            Some(("stamp".into(), "BEFORE UPDATE".into()))
        );
    }

    #[test]
    fn a_function_a_sequence_a_type_have_a_menu_too() {
        let (mut app, id) = app();
        if let Some(Tree::Loaded(databases)) = app.db.trees.get_mut(&id) {
            let schema = &mut databases[0].schemas[0];
            schema.routines = vec![crate::database::protocol::Routine {
                name: "total_of".into(),
                args: "integer".into(),
                procedure: false,
            }];
            schema.types = vec!["Mood".into()];
        }
        let mut ui = Ui::new(true);
        let rows = rows(&view(&mut ui, &app));
        let sent = |label: &str| -> Vec<DbMsg> {
            let row = row_of(&rows, label);
            // What cannot be undone, last, after a line.
            let last = row.menu.last().unwrap();
            assert!(
                last.danger && row.menu[row.menu.len() - 2].separator,
                "{label}"
            );
            row.menu
                .iter()
                .filter(|m| !m.separator)
                .map(|m| picked(&ui, row, m))
                .collect()
        };
        let routine = sent("total_of(integer)");
        assert!(
            matches!(&routine[0], DbMsg::ShowFunction(_, _, _, n, a) if n == "total_of" && a == "integer")
        );
        assert!(
            matches!(&routine[1], DbMsg::CopyName(i, s, n) if *i == id && s == "public" && n == "total_of")
        );
        assert!(matches!(&routine[2], DbMsg::ObjectToConsole(i, d, sql)
            if *i == id && d == "shop" && sql == "DROP FUNCTION public.total_of(integer);"));
        let sequence = sent("invoice_number");
        // Back to its first value, written in the console to be read.
        assert!(matches!(&sequence[1], DbMsg::ObjectToConsole(_, _, sql)
            if sql == "ALTER SEQUENCE public.invoice_number RESTART;"));
        assert!(matches!(&sequence[2], DbMsg::ObjectToConsole(_, _, sql)
            if sql == "DROP SEQUENCE public.invoice_number;"));
        // A name that needs quotes has them.
        let kind = sent("Mood");
        assert!(matches!(&kind[0], DbMsg::CopyName(_, _, n) if n == "Mood"));
        assert!(matches!(&kind[1], DbMsg::ObjectToConsole(_, _, sql)
            if sql == "DROP TYPE public.\"Mood\";"));
    }

    #[test]
    fn each_node_has_its_menu_in_groups_that_send_their_messages() {
        let (app, id) = app();
        let mut ui = Ui::new(true);
        let rows = rows(&view(&mut ui, &app));
        for label in ["Test", "public", "items", "totals"] {
            let menu = &row_of(&rows, label).menu;
            assert!(!menu.is_empty(), "{label}");
            // A line between groups, never at an end nor twice in a row.
            assert!(!menu[0].separator && !menu[menu.len() - 1].separator);
            assert!(menu.windows(2).all(|w| !(w[0].separator && w[1].separator)));
            // What cannot be undone is in the last group.
            if let Some(first) = menu.iter().position(|m| m.danger) {
                assert!(menu[first..].iter().all(|m| m.danger), "{label}");
            }
        }
        let items = row_of(&rows, "items");
        let labels: Vec<&str> = items.menu.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels[0], t!("db.table_open"));
        assert_eq!(labels.iter().filter(|l| l.is_empty()).count(), 4);
        // Each item sends what the old buttons sent.
        let sent: Vec<DbMsg> = items
            .menu
            .iter()
            .filter(|m| !m.separator)
            .map(|m| picked(&ui, items, m))
            .collect();
        let (d, s, t) = (
            "shop".to_string(),
            "public".to_string(),
            "items".to_string(),
        );
        assert!(
            matches!(&sent[0], DbMsg::OpenTable(i, a, b, c) if (*i, a, b, c) == (id, &d, &s, &t))
        );
        assert!(matches!(sent[1], DbMsg::OpenDesigner(..)));
        // From the table to the console: a query, a row to add or change,
        // and its name.
        assert!(matches!(sent[3], DbMsg::TableSql(.., SqlTemplate::Select)));
        assert!(matches!(sent[4], DbMsg::TableSql(.., SqlTemplate::Insert)));
        assert!(matches!(sent[5], DbMsg::TableSql(.., SqlTemplate::Update)));
        assert!(matches!(&sent[6], DbMsg::CopyName(_, s, t) if s == "public" && t == "items"));
        assert!(matches!(sent[8], DbMsg::SeedOpen(..)));
        assert!(matches!(sent[11], DbMsg::AskEmpty(..)));
        assert!(matches!(sent[12], DbMsg::AskDrop(_, _, _, _, Kind::Table)));
        // A view: open, its definition, then drop it.
        let totals = row_of(&rows, "totals");
        let sent: Vec<DbMsg> = totals
            .menu
            .iter()
            .filter(|m| !m.separator)
            .map(|m| picked(&ui, totals, m))
            .collect();
        assert!(matches!(
            sent[1],
            DbMsg::ShowDefinition(_, _, _, _, Kind::View)
        ));
        assert!(matches!(sent[2], DbMsg::TableSql(.., SqlTemplate::Select)));
        assert!(matches!(sent[4], DbMsg::AskDrop(_, _, _, _, Kind::View)));
        let source = row_of(&rows, "Test");
        assert!(matches!(
            picked(&ui, source, &source.menu[0]),
            DbMsg::Reload(i) if i == id
        ));
    }

    #[test]
    fn the_bar_shows_the_name_and_pictos_and_nothing_that_deletes() {
        let (mut app, id) = app();
        app.db.tree_picked = Some(Picked::Table(
            id,
            "shop".into(),
            "public".into(),
            "items".into(),
            Kind::Table,
        ));
        let mut ui = Ui::new(true);
        let json = serde_json::to_value(view(&mut ui, &app))
            .unwrap()
            .to_string();
        assert!(json.contains("\"public.items\""));
        assert!(json.contains(&t!("db.tree_hint").to_string()));
        let mut buttons = Vec::new();
        buttons_of(&view(&mut Ui::new(true), &app), &mut buttons);
        assert!(buttons.contains(&t!("db.table_modify").to_string()));
        // These are in the menu of the row only.
        for gone in [
            t!("db.table_empty"),
            t!("db.table_drop"),
            t!("db.table_open"),
            t!("db.table_structure"),
            t!("db.seed"),
        ] {
            assert!(!buttons.contains(&gone.to_string()), "{gone}");
        }
    }

    /// The labels of the buttons of a render.
    fn buttons_of(node: &Node, out: &mut Vec<String>) {
        match node {
            Node::Button { label, .. } => out.push(label.clone()),
            Node::Column { children, .. } | Node::Row { children, .. } => {
                children.iter().for_each(|c| buttons_of(c, out))
            }
            Node::Scroll { child, .. } => buttons_of(child, out),
            _ => {}
        }
    }
}
