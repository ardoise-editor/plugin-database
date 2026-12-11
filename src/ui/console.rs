//! The console under the editor: its queries (in tabs of their own), the
//! connection and database they run on, the transaction, Run, Explain,
//! the values asked for and the guard before writes; and the log of what
//! was run.

use ardoise_plugin::ui::{
    column, fill, row, scroll, separator, text, ButtonStyle, Node, TextStyle,
};

use super::Ui;
use crate::app::App;
use crate::database::console::ConsoleTab;
use crate::database::{DbMsg, Driver, LogCopy, Tree};

/// The three views of the console, in the order of their tabs.
const VIEWS: [ConsoleTab; 3] = [ConsoleTab::Queries, ConsoleTab::Saved, ConsoleTab::Log];

fn view_label(tab: ConsoleTab) -> String {
    match tab {
        ConsoleTab::Queries => t!("db.console_queries"),
        ConsoleTab::Saved => t!("db.console_saved"),
        ConsoleTab::Log => t!("db.console_log"),
    }
    .to_string()
}

pub fn view(ui: &mut Ui, app: &App) -> Node {
    let state = &app.db;
    let c = &state.console;
    // The views in tabs; at the right, where the queries run.
    let mut header = vec![ui.tabs("console_view", &VIEWS, c.tab, view_label, DbMsg::ConsoleTab)];
    header.push(fill());
    if c.tab == ConsoleTab::Queries {
        let names: Vec<(u64, String)> = state
            .connections
            .iter()
            .map(|k| (k.id, k.label()))
            .collect();
        let chosen = c
            .connection
            .and_then(|id| names.iter().find(|(i, _)| *i == id).map(|(_, l)| l.clone()));
        let options: Vec<String> = names.iter().map(|(_, l)| l.clone()).collect();
        header.push(ui.select("connection", options, chosen, move |label| {
            let id = names
                .iter()
                .find(|(_, l)| *l == label)
                .map_or(0, |(i, _)| *i);
            DbMsg::ConsoleConnection(id)
        }));
        if let Some(Tree::Loaded(databases)) = c.connection.and_then(|id| state.trees.get(&id)) {
            if databases.len() > 1 {
                let names: Vec<String> = databases.iter().map(|d| d.name.clone()).collect();
                let current = databases.iter().find(|d| d.current).map(|d| d.name.clone());
                let chosen = if c.database.is_empty() {
                    current.clone()
                } else {
                    Some(c.database.clone())
                };
                header.push(ui.select("database", names, chosen, move |name| {
                    let own = current.as_deref() == Some(name.as_str());
                    DbMsg::ConsoleDatabase(if own { String::new() } else { name })
                }));
            }
        }
        let ready = !c.running && *state.driver_of(c.dialect) == Driver::Ready;
        if c.in_transaction {
            header.push(text(t!("db.tx_open").to_string()).style(TextStyle::Bold));
            header.push(ui.button_if(
                t!("db.tx_commit").to_string(),
                ready.then_some(DbMsg::EndTransaction(true)),
            ));
            header.push(ui.button_if(
                t!("db.tx_rollback").to_string(),
                ready.then_some(DbMsg::EndTransaction(false)),
            ));
        }
    }
    let content = match c.tab {
        ConsoleTab::Queries => queries(ui, app),
        ConsoleTab::Log => log(ui, app),
        ConsoleTab::Saved => saved(ui, app),
    };
    column([row(header).spacing(6.0), content])
        .spacing(6.0)
        .padding(6.0)
}

fn queries(ui: &mut Ui, app: &App) -> Node {
    let state = &app.db;
    let c = &state.console;
    // The queries in tabs of their own: the one open framed.
    let mut tabs = Vec::new();
    for (at, doc) in c.docs.iter().enumerate() {
        let b = ui.button(doc.title.clone(), DbMsg::SwitchConsole(at));
        tabs.push(b.button_style(if at == c.active {
            ButtonStyle::Outline
        } else {
            ButtonStyle::Ghost
        }));
        if c.docs.len() > 1 {
            tabs.push(ui.icon_tool("x", t!("db.close").to_string(), DbMsg::CloseConsole(at)));
        }
    }
    tabs.push(ui.icon_tool("plus", t!("db.console_new").to_string(), DbMsg::NewConsole));
    let mut editor = ui
        .editor("sql", &c.editor.text(), "sql", DbMsg::SqlText)
        .with_completion()
        // No height: it takes the room the rows under it leave, so Run is
        // always in sight, however low the console.
        // The statement "Run" would run is framed by the editor.
        .regions(c.statement_regions());
    // On the color of its data source, as its tree and its tabs.
    if let Some(tint) = c
        .connection
        .and_then(|id| state.connection(id))
        .and_then(|conn| conn.color.rgb())
    {
        editor = editor.tinted(tint);
    }
    // A statement just written at the end: the cursor goes to it, in sight.
    if let Some(line) = c.reveal {
        let at = ardoise_plugin::ui::EditorPos { line, column: 0 };
        editor = editor.selection(ardoise_plugin::ui::EditorSelection {
            anchor: at,
            cursor: at,
        });
    }
    // The word the server blamed, underlined.
    if let Some(mark) = &c.error_mark {
        editor = editor.mark(ardoise_plugin::ui::EditorMark {
            line: mark.line,
            column: mark.column,
            len: mark.len,
        });
    }
    // Under the editor, one row: Run first, then the rest, then what was said.
    let ready = !c.running && *state.driver_of(c.dialect) == Driver::Ready;
    let has_sql = !c.editor.text().trim().is_empty();
    let can_run = ready && has_sql && c.connection.is_some();
    let mut actions = Vec::new();
    if c.running {
        actions.push(
            ui.button(t!("db.cancel").to_string(), DbMsg::Cancel)
                .button_style(ButtonStyle::Outline)
                .icon("square")
                .with_label(),
        );
    } else {
        actions.push(
            ui.button_if(
                t!("db.run").to_string(),
                can_run.then_some(DbMsg::Run(false)),
            )
            .button_style(ButtonStyle::Primary)
            .icon("play")
            .with_label()
            .tooltip(t!("db.run_tip").to_string())
            // Pressed from the editor too (Ardoise 2.23).
            .key("Ctrl+Enter"),
        );
    }
    actions.push(
        ui.button_if(
            t!("db.run_all").to_string(),
            can_run.then_some(DbMsg::Run(true)),
        )
        .button_style(ButtonStyle::Outline)
        .tooltip(t!("db.run_all_tip").to_string())
        .key("Ctrl+Shift+Enter"),
    );
    actions.push(ardoise_plugin::ui::divider());
    actions.push(
        ui.button_if(
            t!("db.explain").to_string(),
            can_run.then_some(DbMsg::Explain(false)),
        )
        .button_style(ButtonStyle::Ghost),
    );
    actions.push(
        ui.button_if(
            t!("db.explain_analyze").to_string(),
            can_run.then_some(DbMsg::Explain(true)),
        )
        .button_style(ButtonStyle::Ghost)
        .tooltip(t!("db.explain_analyze_tip").to_string()),
    );
    actions.push(
        ui.button_if(
            t!("db.format").to_string(),
            (has_sql && !c.running).then_some(DbMsg::FormatSql),
        )
        .button_style(ButtonStyle::Ghost),
    );
    // Saving is done in its tab, where the name is typed.
    actions.push(
        ui.button_if(
            t!("db.saved_go").to_string(),
            has_sql.then_some(DbMsg::ConsoleTab(ConsoleTab::Saved)),
        )
        .button_style(ButtonStyle::Ghost)
        .icon("save")
        .with_label()
        .tooltip(t!("db.saved_go_tip").to_string()),
    );
    actions.push(fill());
    actions.push(if c.running {
        text(t!("db.console_running").to_string()).style(TextStyle::Muted)
    } else if state.connections.is_empty() {
        text(t!("db.console_no_connection").to_string()).style(TextStyle::Muted)
    } else {
        match &c.last {
            Some((true, said)) => text(format!("✓ {said}")).style(TextStyle::Muted),
            Some((false, said)) => text(said.clone()).style(TextStyle::Error),
            None => text(t!("db.console_shortcuts").to_string()).style(TextStyle::Muted),
        }
    });
    let mut out = vec![row(tabs).spacing(2.0), editor, row(actions).spacing(4.0)];
    // The values the query asks for, before it runs.
    if let Some(binds) = &c.binds {
        let mut line = vec![text(t!("db.bind_title").to_string()).style(TextStyle::Bold)];
        for (at, name) in binds.names.iter().enumerate() {
            line.push(text(name.clone()).style(TextStyle::Mono));
            let value = binds.values.get(at).cloned().unwrap_or_default();
            let field = ui.input(&format!("bind_{at}"), &value, "", move |t| {
                DbMsg::BindValue(at, t)
            });
            line.push(ui.submit(field, DbMsg::BindRun));
        }
        line.push(ui.primary(t!("db.bind_run").to_string(), DbMsg::BindRun));
        line.push(ui.tool(t!("db.guard_cancel").to_string(), DbMsg::BindCancel));
        out.push(row(line).spacing(6.0));
    }
    if let Some(mark) = &c.error_mark {
        out.push(
            text(
                t!(
                    "db.error_at",
                    line = mark.line + 1,
                    column = mark.column + 1
                )
                .to_string(),
            )
            .style(TextStyle::Error),
        );
    }
    column(out).spacing(6.0)
}

fn saved(ui: &mut Ui, app: &App) -> Node {
    let c = &app.db.console;
    let has_sql = !c.editor.text().trim().is_empty();
    // The keyboard is in it on arriving (by Save, or by the tab): the name
    // is typed at once, and Enter keeps the query.
    let name = ui
        .input(
            "saved_name",
            &c.save_name,
            t!("db.saved_name"),
            DbMsg::SavedName,
        )
        .focused();
    let name = if has_sql {
        ui.submit(name, DbMsg::SavedKeep)
    } else {
        name
    };
    let keep = row([
        name,
        ui.button_if(
            t!("db.saved_keep").to_string(),
            has_sql.then_some(DbMsg::SavedKeep),
        )
        .button_style(ButtonStyle::Primary),
    ])
    .spacing(6.0);
    if c.saved.is_empty() {
        return column([
            keep,
            text(t!("db.saved_empty").to_string()).style(TextStyle::Muted),
        ])
        .spacing(8.0);
    }
    let mut list = Vec::new();
    for (at, query) in c.saved.iter().enumerate() {
        list.push(
            row([
                text(query.name.clone()).style(TextStyle::Bold),
                fill(),
                ui.icon_tool(
                    "undo-2",
                    t!("db.log_reuse").to_string(),
                    DbMsg::SavedUse(at),
                ),
                ui.icon_tool(
                    "trash-2",
                    t!("db.saved_delete").to_string(),
                    DbMsg::SavedDelete(at),
                ),
            ])
            .spacing(6.0),
        );
        list.push(text(query.sql.clone()).style(TextStyle::Mono));
        list.push(separator());
    }
    column([keep, scroll(column(list).spacing(2.0))]).spacing(8.0)
}

/// A query on one line: its blanks made one, cut after about 140
/// characters.
pub(super) fn one_line(sql: &str) -> String {
    const MAX: usize = 140;
    let flat = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX {
        return flat;
    }
    let cut: String = flat.chars().take(MAX).collect();
    format!("{}…", cut.trim_end())
}

fn log(ui: &mut Ui, app: &App) -> Node {
    let c = &app.db.console;
    let tools = row([
        ui.input(
            "log_filter",
            &c.log_filter,
            t!("db.log_search"),
            DbMsg::LogFilter,
        ),
        ui.checkbox(
            "internal",
            t!("db.log_internal"),
            c.show_internal,
            DbMsg::ShowInternal,
        ),
        ui.button_if(
            t!("db.log_clear").to_string(),
            (!c.log.is_empty()).then_some(DbMsg::ClearLog),
        ),
    ])
    .spacing(8.0);
    if c.log.is_empty() {
        return column([
            tools,
            text(t!("db.log_empty").to_string()).style(TextStyle::Muted),
        ])
        .spacing(8.0);
    }
    let kept: Vec<_> = c
        .log
        .iter()
        .enumerate()
        .filter(|(_, e)| c.show_internal || !e.internal)
        .filter(|(_, e)| c.matches(e))
        .collect();
    // Only what is hidden (the app's own queries) or nothing the search
    // finds: said, not a blank.
    if kept.is_empty() {
        let why = if c.log_filter.trim().is_empty() {
            t!("db.log_empty")
        } else {
            t!("db.log_no_match")
        };
        return column([tools, text(why.to_string()).style(TextStyle::Muted)]).spacing(8.0);
    }
    let older = kept.len().saturating_sub(c.log_limit);
    let mut list = Vec::new();
    if older > 0 {
        list.push(ui.tool(
            crate::database::counted("db.log_older", older),
            DbMsg::LogMore,
        ));
    }
    for (at, entry) in kept.into_iter().skip(older) {
        let ok = entry.error.is_none();
        let picked = c.selected_log == Some(at);
        // When, how it went, where, how long, how many rows; then what can
        // be done with it.
        let mut head = vec![
            text(entry.time.clone()).style(TextStyle::Muted),
            text(if ok { "✓" } else { "✗" }).style(if ok {
                TextStyle::Muted
            } else {
                TextStyle::Error
            }),
            text(entry.connection.clone()).style(TextStyle::Muted),
            text(format!("{} ms", entry.ms)).style(TextStyle::Muted),
        ];
        if let Some(rows) = entry.rows {
            head.push(text(crate::database::counted("db.log_rows", rows)).style(TextStyle::Muted));
        }
        head.push(fill());
        head.push(ui.icon_tool(
            "undo-2",
            t!("db.log_reuse").to_string(),
            DbMsg::LogReuse(at),
        ));
        let copy_sql = ui.icon_tool(
            "copy",
            t!("db.log_copy_sql").to_string(),
            DbMsg::CopyLog(at, LogCopy::Sql),
        );
        // The entry clicked: Cmd/Ctrl+C copies its SQL, and it has its
        // other copies.
        if picked {
            head.push(copy_sql.key("Ctrl+C"));
            head.push(ui.icon_tool(
                "file-text",
                t!("db.log_copy_entry").to_string(),
                DbMsg::CopyLog(at, LogCopy::Entry),
            ));
            if !ok {
                head.push(ui.icon_tool(
                    "triangle-alert",
                    t!("db.log_copy_error").to_string(),
                    DbMsg::CopyLog(at, LogCopy::Error),
                ));
            }
        } else {
            head.push(copy_sql);
        }
        list.push(row(head).spacing(6.0));
        // The query on one line; the entry clicked shows it whole. A click
        // on it picks the entry.
        let shown = if picked {
            entry.sql.clone()
        } else {
            one_line(&entry.sql)
        };
        let mut sql = ardoise_plugin::ui::list(
            "log_entry",
            [ardoise_plugin::ui::item(
                ui.act(DbMsg::SelectLog(at)),
                shown,
            )],
        );
        if picked {
            if let Node::List {
                selected, items, ..
            } = &mut sql
            {
                *selected = items.first().map(|i| i.id.clone());
            }
        }
        list.push(sql);
        if let Some(error) = &entry.error {
            list.push(text(error.clone()).style(TextStyle::Error));
        }
        list.push(separator());
    }
    column([tools, scroll(column(list).spacing(2.0)).stick_to_bottom()]).spacing(8.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::console::LogEntry;

    fn buttons(node: &Node, out: &mut Vec<Node>) {
        match node {
            Node::Button { .. } => out.push(node.clone()),
            Node::Column { children, .. } | Node::Row { children, .. } => {
                children.iter().for_each(|c| buttons(c, out))
            }
            Node::Scroll { child, .. } => buttons(child, out),
            _ => {}
        }
    }

    fn button<'a>(all: &'a [Node], label: &str) -> &'a Node {
        all.iter()
            .find(|b| matches!(b, Node::Button { label: l, .. } if l == label))
            .unwrap_or_else(|| panic!("{label}"))
    }

    #[test]
    fn the_views_are_tabs_and_run_leads_the_row_under_the_editor() {
        let mut app = App::new();
        app.db.console.open = true;
        app.db.console.tab = ConsoleTab::Queries;
        app.db.console.editor = crate::text_editor::Content::with_text("SELECT 1");
        let mut ui = Ui::new(true);
        let node = view(&mut ui, &app);
        let json = serde_json::to_value(&node).unwrap();
        // The first node of the header: the three views as tabs.
        let header = &json["children"][0]["children"][0];
        assert_eq!(header["type"], "tabs");
        assert_eq!(header["items"].as_array().unwrap().len(), 3);
        let mut all = Vec::new();
        buttons(&node, &mut all);
        // One Primary only: Run, with its picto and its label.
        let primary: Vec<&Node> = all
            .iter()
            .filter(|b| {
                matches!(
                    b,
                    Node::Button {
                        style: ButtonStyle::Primary,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(primary.len(), 1);
        assert!(
            matches!(primary[0], Node::Button { label, icon: Some(i), show_label: true, .. }
            if *label == t!("db.run") && i == "play")
        );
        // The measured plan warns that it runs the query.
        assert!(
            matches!(button(&all, &t!("db.explain_analyze")), Node::Button { tooltip: Some(t), .. }
            if *t == t!("db.explain_analyze_tip"))
        );
        // Save goes to the tab where the name is typed.
        let Node::Button { action, .. } = button(&all, &t!("db.saved_go")) else {
            unreachable!()
        };
        let event = ardoise_plugin::protocol::UiEvent {
            panel: "console".into(),
            action: action.clone(),
            value: None,
        };
        assert!(matches!(
            ui.message(&event),
            Some(DbMsg::ConsoleTab(ConsoleTab::Saved))
        ));
        // There, the name takes the keyboard.
        app.db.console.tab = ConsoleTab::Saved;
        let json = serde_json::to_value(view(&mut Ui::new(true), &app)).unwrap();
        let mut found = None;
        fn field<'a>(v: &'a serde_json::Value, out: &mut Option<&'a serde_json::Value>) {
            if v["id"] == "saved_name" {
                *out = Some(v);
            }
            match v {
                serde_json::Value::Object(m) => m.values().for_each(|c| field(c, out)),
                serde_json::Value::Array(l) => l.iter().for_each(|c| field(c, out)),
                _ => {}
            }
        }
        field(&json, &mut found);
        assert_eq!(found.unwrap()["focus"], true);
        let submit = found.unwrap()["submit"].as_str().unwrap().to_string();
        let ui = {
            let mut ui = Ui::new(true);
            let _ = view(&mut ui, &app);
            ui
        };
        let event = ardoise_plugin::protocol::UiEvent {
            panel: "console".into(),
            action: submit,
            value: None,
        };
        assert!(matches!(ui.message(&event), Some(DbMsg::SavedKeep)));
    }

    #[test]
    fn the_log_hides_the_internal_queries_and_shows_each_on_one_line() {
        let mut app = App::new();
        app.db.console.tab = ConsoleTab::Log;
        assert!(!app.db.console.show_internal);
        let entry = |sql: &str, internal: bool| LogEntry {
            time: "10:00:00".into(),
            connection: "Test".into(),
            sql: sql.into(),
            ms: 3,
            rows: Some(2),
            error: None,
            internal,
        };
        let long = format!("SELECT\n    {}", "a, ".repeat(80));
        app.db
            .console
            .log
            .push(entry("SELECT * FROM pg_class", true));
        app.db.console.log.push(entry(&long, false));
        let json = serde_json::to_value(view(&mut Ui::new(true), &app))
            .unwrap()
            .to_string();
        assert!(!json.contains("pg_class"));
        let shown = one_line(&long);
        assert!(json.contains(&serde_json::to_string(&shown).unwrap()));
        assert!(!shown.contains('\n') && shown.ends_with('…'));
        assert_eq!(shown.chars().count(), 141);
        assert_eq!(one_line("SELECT  1\n"), "SELECT 1");
    }
}
