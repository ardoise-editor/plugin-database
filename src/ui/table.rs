//! A table (or the result of a query) in a tab: its bar (rows shown, count,
//! pending edits, pages, reload, export), the WHERE and search fields, the
//! grid, and the row as a form, the SQL of the pending edits or the date
//! picker when they are open.

use std::path::Path;

use ardoise_plugin::ui::{
    column, grid, row, scroll, separator, text, GridCell, GridColumn, GridEditing, GridEvent,
    GridRow, GridSelection, MenuItem, Node, RowState, TextStyle,
};

use super::Ui;
use crate::database::grid::{Cell, PickKind, TimePart};
use crate::database::{protocol, DbMsg, TableTab, PAGE_SIZES};

/// What an event of the grid of a table tab stands for.
pub fn grid_message(path: &Path, event: GridEvent) -> Option<DbMsg> {
    Some(DbMsg::Grid(path.to_path_buf(), event))
}

/// The items of the menu of a cell, by action: the message they make for a
/// row and a column of the grid.
pub fn menu_message(path: &Path, action: &str, row: usize, col: usize) -> Option<DbMsg> {
    Some(DbMsg::GridMenu(
        path.to_path_buf(),
        action.to_string(),
        row,
        col,
    ))
}

pub(crate) fn menu(tab: &TableTab) -> Vec<MenuItem> {
    // (action, label, picto, enabled), from what is done most to what is
    // most risky; the changes only when the table can be changed.
    let editable = tab.editable();
    let mut groups = vec![
        vec![
            ("view", t!("db.cell_view"), Some("eye"), true),
            ("form", t!("db.form_open"), Some("text-cursor-input"), true),
            (
                "links",
                t!("db.links_menu"),
                Some("link"),
                tab.structure.is_some() && tab.query.is_none(),
            ),
        ],
        vec![
            ("copy", t!("db.cell_copy"), Some("copy"), true),
            ("row_copy", t!("db.row_copy"), Some("rows-2"), true),
            ("copy_csv", t!("db.copy_csv"), Some("table-2"), true),
            ("copy_insert", t!("db.copy_insert"), Some("code-xml"), true),
            (
                "copy_markdown",
                t!("db.copy_markdown"),
                Some("file-text"),
                true,
            ),
            ("copy_tsv", t!("db.copy_tsv"), Some("columns-2"), true),
        ],
        vec![
            (
                "filter",
                t!("db.filter_by_value"),
                Some("funnel"),
                tab.query.is_none() || tab.paged,
            ),
            ("hide", t!("db.hide_column"), Some("eye-off"), true),
        ],
    ];
    // A block of several rows: what is done to a row is done to all of them.
    let rows = tab
        .block()
        .map_or(1, |((first, _), (last, _))| last - first + 1);
    let (revert, delete) = if rows > 1 {
        (
            t!("db.rows_revert", n = rows),
            t!("db.rows_delete", n = rows),
        )
    } else {
        (t!("db.row_revert"), t!("db.row_delete"))
    };
    if editable {
        groups.extend([
            vec![
                ("edit", t!("db.cell_edit"), Some("pencil"), true),
                ("null", t!("db.cell_null"), Some("minus"), true),
                ("default", t!("db.cell_default"), Some("rotate-ccw"), true),
                ("pick", t!("db.pick_date"), Some("calendar"), true),
            ],
            vec![
                ("add", t!("db.row_add"), Some("plus"), true),
                ("revert", revert, Some("undo-2"), true),
                ("delete", delete, Some("trash-2"), true),
            ],
        ]);
    }
    super::tree::menu_of(groups, |(action, label, icon, enabled)| {
        let mut item = MenuItem::new(label.to_string(), format!("menu:{action}")).enabled(enabled);
        if let Some(icon) = icon {
            item = item.icon(icon);
        }
        match action {
            // F4 opens the form of the row, as it did.
            "form" => item.key("F4"),
            "delete" => item.danger(),
            _ => item,
        }
    })
}

fn the_grid(ui: &mut Ui, path: &Path, tab: &TableTab) -> Node {
    let Some(page) = &tab.page else {
        return text(t!("db.loading").to_string()).style(TextStyle::Muted);
    };
    let shown = tab.shown_columns();
    let place = |c: usize| shown.iter().position(|s| *s == c);
    let columns = shown.iter().map(|&c| {
        let column = &page.columns[c];
        GridColumn {
            name: column.name.clone(),
            detail: column.kind.clone(),
            width: tab.widths.get(c).copied(),
            sort: tab
                .order
                .iter()
                .find(|(name, _)| *name == column.name)
                .map(|(_, desc)| !desc),
            filter: tab
                .column_text
                .get(&column.name)
                .cloned()
                .unwrap_or_default(),
            // A date is picked in a column of dates, times or both only;
            // NULL is offered where it may go.
            menu_off: [
                (PickKind::of(&column.kind).is_none(), "menu:pick"),
                (!column.nullable, "menu:null"),
            ]
            .into_iter()
            .filter(|(off, _)| *off)
            .map(|(_, action)| action.to_string())
            .collect(),
        }
    });
    // Under an error, the rows of the last read are not shown.
    let count = if tab.error.is_some() {
        0
    } else {
        tab.pending.rows(page)
    };
    let rows = (0..count).map(|r| {
        let state = if tab.pending.is_new(page, r) {
            RowState::New
        } else if tab.pending.is_deleted(r) {
            RowState::Deleted
        } else if tab.pending.edits.keys().any(|(row, _)| *row == r) {
            RowState::Edited
        } else {
            RowState::Saved
        };
        let cells = shown
            .iter()
            .map(|&c| match tab.pending.cell(page, r, c) {
                Cell::Value(v) => GridCell {
                    text: if page.truncated.contains(&(r, c)) {
                        format!("{} …", crate::database::grid::shown(v))
                    } else {
                        crate::database::grid::shown(v).to_string()
                    },
                    null: false,
                    edited: tab.pending.is_edited(r, c),
                },
                Cell::Null => GridCell {
                    text: String::new(),
                    null: true,
                    edited: tab.pending.is_edited(r, c),
                },
                Cell::Default => GridCell {
                    text: "DEFAULT".into(),
                    null: false,
                    edited: true,
                },
            })
            .collect();
        GridRow { cells, state }
    });
    let mut g = grid("rows", columns, rows);
    g.selection = tab.selected.and_then(|(r, c)| {
        let cursor = (r, place(c)?);
        let anchor = tab
            .anchor
            .and_then(|(ar, ac)| Some((ar, place(ac)?)))
            .unwrap_or(cursor);
        Some(GridSelection { anchor, cursor })
    });
    g.editing = tab.editing.as_ref().and_then(|e| {
        Some(GridEditing {
            row: e.row,
            col: place(e.col)?,
            value: e.text.clone(),
        })
    });
    g.filters = tab.show_filters;
    // On a page further on, the numbers go on from the pages before.
    g.first_row = usize::try_from(page.offset).unwrap_or(usize::MAX);
    g.menu = menu(tab);
    // The lines between groups send nothing.
    for item in g.menu.iter().filter(|m| !m.separator) {
        ui.menu(&item.action, path);
    }
    ui.grid("rows", path);
    g.into()
}

pub fn view(ui: &mut Ui, path: &Path, tab: &TableTab) -> Node {
    let owned = || path.to_path_buf();
    let shown = tab.page.as_ref();
    let is_query = tab.is_static_result();
    // The total, once counted for this filter, goes with the range: one
    // text, so the bar holds at a tab's width.
    let total = tab
        .total
        .as_ref()
        .filter(|(filter, _)| *filter == tab.where_clause() && !is_query)
        .map(|(_, total)| *total);
    let range = match shown {
        // The rows of the last read are not shown under an error.
        _ if tab.error.is_some() => String::new(),
        Some(page) if !page.rows.is_empty() => {
            let (from, to) = (page.offset + 1, page.offset + page.rows.len() as u64);
            match total {
                Some(total) => t!("db.rows_range_of", from = from, to = to, total = total),
                None => t!("db.rows_range", from = from, to = to),
            }
            .to_string()
        }
        Some(_) => t!("db.no_rows").to_string(),
        None => String::new(),
    };
    let title = if tab.query.is_some() {
        tab.title.clone()
    } else {
        format!("{}.{}", tab.schema, tab.table)
    };
    let mut bar = vec![text(title).style(TextStyle::Bold)];
    if tab.editable() && shown.is_some_and(|page| page.primary_key.is_empty()) && !is_query {
        bar.push(text(t!("db.keyless_table").to_string()).style(TextStyle::Muted));
    }
    if shown.is_some() && !tab.editable() && !is_query {
        bar.push(text(t!("db.read_only_table").to_string()).style(TextStyle::Muted));
    }
    // What waits for Commit has a line of its own, under the bar: the bar
    // keeps its size, and nothing of it is pushed out of the tab.
    let pending = tab.pending.count();
    let waiting = (pending > 0 || tab.editing.is_some()).then(|| {
        let mut line = Vec::new();
        // Nothing is counted while the first cell is still being typed in.
        if pending > 0 {
            let count = if pending == 1 {
                t!("db.pending_one")
            } else {
                t!("db.pending", n = pending)
            };
            line.push(text(count.to_string()).style(TextStyle::Bold));
        }
        line.push(ui.tool(t!("db.revert").to_string(), DbMsg::RevertAll(owned())));
        line.push(ui.tool(t!("db.preview").to_string(), DbMsg::Preview(owned(), true)));
        line.push(ui.button_if(
            t!("db.commit").to_string(),
            (!tab.committing).then(|| DbMsg::Commit(owned())),
        ));
        row(line).spacing(6.0)
    });
    if tab.editable() {
        bar.push(
            ui.tool(t!("db.row_add").to_string(), DbMsg::AddRow(owned()))
                .icon("plus")
                .with_label(),
        );
    }
    if is_query {
        if let Some(sql) = &tab.query {
            // On one line, cut: a long query would push the bar out.
            bar.push(text(super::console::one_line(sql)).style(TextStyle::Mono));
        }
        if shown.is_some_and(|page| page.has_more) {
            bar.push(
                text(t!("db.result_truncated", n = protocol::MAX_RESULT_ROWS).to_string())
                    .style(TextStyle::Muted),
            );
        }
    } else {
        let mut sizes = PAGE_SIZES.to_vec();
        if !sizes.contains(&tab.page_size) {
            sizes.push(tab.page_size);
            sizes.sort_unstable();
        }
        let p = owned();
        bar.push(ui.select(
            "page_size",
            sizes.iter().map(|n| n.to_string()).collect(),
            Some(tab.page_size.to_string()),
            move |n| DbMsg::PageSize(p.clone(), n.parse().unwrap_or(500)),
        ));
        bar.push(
            ui.button_if("‹", (tab.offset() > 0).then(|| DbMsg::Turn(owned(), -1)))
                .tooltip(t!("db.page_previous").to_string()),
        );
        bar.push(
            ui.button_if(
                "›",
                shown
                    .is_some_and(|page| page.has_more)
                    .then(|| DbMsg::Turn(owned(), 1)),
            )
            .tooltip(t!("db.page_next").to_string()),
        );
    }
    bar.push(
        ui.button_if("⟳", (!tab.loading).then(|| DbMsg::Refresh(owned())))
            .tooltip(t!("db.refresh").to_string()),
    );
    if tab.loading && tab.stop.is_some() {
        bar.push(
            ui.tool(t!("db.stop_load").to_string(), DbMsg::StopLoad(owned()))
                .icon("square")
                .with_label(),
        );
    }
    if tab.query.is_none() || tab.paged {
        // The formats in the menu of one button: five buttons pushed the
        // end of the bar out of a narrow tab.
        let ready = !tab.loading && tab.error.is_none();
        let formats = [
            ("CSV", "csv", "table-2"),
            ("JSON", "json", "code-xml"),
            ("SQL (INSERT)", "sql", "database"),
            ("Excel (XLSX)", "xlsx", "columns-2"),
            ("Markdown", "md", "file-text"),
        ]
        .map(|(label, format, icon)| {
            MenuItem::new(label, ui.act(DbMsg::Export(owned(), format))).icon(icon)
        });
        bar.push(
            ardoise_plugin::ui::button(t!("db.export").to_string(), "")
                .button_style(ardoise_plugin::ui::ButtonStyle::Ghost)
                .icon("download")
                .with_label()
                .enabled(ready)
                .dropdown(formats),
        );
    }
    // The rows shown, and how many there are, last: as they change (a page
    // further on, the total counted), nothing of the bar moves.
    bar.push(text(range).style(TextStyle::Muted));
    if shown.is_some() && !is_query {
        bar.push(
            ui.tool("Σ", DbMsg::Count(owned()))
                .tooltip(t!("db.count_rows").to_string()),
        );
    }
    // All that is above the grid is one node: what comes and goes there (the
    // changes waiting, a notice, the form, an error) leaves the grid in its
    // place, and the grid keeps where it was scrolled to.
    let mut page = vec![row(bar).spacing(6.0)];
    page.extend(waiting);
    if !is_query {
        let p = owned();
        // A field of SQL: the columns of the table come as one types.
        let filter = ui
            .editor("where", &tab.filter_text, "sql", move |t| {
                DbMsg::Filter(p.clone(), t)
            })
            .with_completion()
            .one_line(t!("db.where_hint"));
        let filter = ui.submit(filter, DbMsg::ApplyFilter(owned()));
        let p = owned();
        let search = ui.input("search", &tab.search_text, t!("db.search_hint"), move |t| {
            DbMsg::SearchText(p.clone(), t)
        });
        let search = ui.submit(search, DbMsg::ApplyFilter(owned()));
        let mut line = vec![
            text("WHERE").style(TextStyle::Mono),
            filter,
            ui.tool("✓", DbMsg::ApplyFilter(owned())),
            search,
            ui.tool(
                format!("▽ {}", t!("db.column_filters")),
                DbMsg::ToggleColumnFilters(owned()),
            ),
        ];
        if tab.is_filtered() {
            line.push(ui.icon_tool("x", t!("db.close").to_string(), DbMsg::ClearFilter(owned())));
        }
        // With the filters, what else leaves out of the grid: the bar keeps
        // its width.
        if !tab.hidden.is_empty() {
            let label = match tab.hidden.len() {
                1 => t!("db.show_column"),
                n => t!("db.show_columns", n = n),
            };
            line.push(
                ui.tool(label.to_string(), DbMsg::ShowColumns(owned()))
                    .icon("eye")
                    .with_label(),
            );
        }
        page.push(row(line).spacing(6.0));
    }
    page.push(separator());
    // What went well is said apart from what went wrong.
    if let Some(done) = &tab.done {
        page.push(
            row([
                ardoise_plugin::ui::notice(done.clone(), ardoise_plugin::ui::Tone::Good),
                ui.icon_tool(
                    "x",
                    t!("db.close").to_string(),
                    DbMsg::DismissNotice(owned()),
                ),
            ])
            .spacing(6.0),
        );
    }
    if let Some(notice) = &tab.notice {
        page.push(
            row([
                text(notice.clone()).style(TextStyle::Error),
                ui.icon_tool(
                    "x",
                    t!("db.close").to_string(),
                    DbMsg::DismissNotice(owned()),
                ),
            ])
            .spacing(6.0),
        );
    }
    // What opens over the grid in the editor: here, above it.
    if let Some(picker) = &tab.picker {
        page.push(date_picker(ui, path, picker));
        page.push(separator());
    } else if tab.preview {
        page.push(preview(ui, path, tab));
        page.push(separator());
    } else if let Some(r) = tab.form {
        page.push(form(ui, path, tab, r));
        page.push(separator());
    }
    if let Some(error) = &tab.error {
        page.push(text(error.clone()).style(TextStyle::Error));
    }
    let mut whole = vec![column(page).spacing(6.0)];
    // A filter typed under a column may be what failed: under an error, the
    // grid stays for its fields.
    if tab.error.is_none() || (tab.show_filters && tab.page.is_some()) {
        whole.push(the_grid(ui, path, tab));
    }
    column(whole).spacing(6.0).padding(8.0)
}

/// A row as a form: a field for each column, typed by what it holds.
fn form(ui: &mut Ui, path: &Path, tab: &TableTab, r: usize) -> Node {
    let Some(page) = &tab.page else {
        return text("");
    };
    let owned = || path.to_path_buf();
    let count = tab.pending.rows(page);
    let editable = page.editable && !tab.pending.is_deleted(r);
    let mut fields = Vec::new();
    for (c, col) in page.columns.iter().enumerate() {
        let cell = tab.pending.cell(page, r, c);
        let current = match cell {
            Cell::Value(v) => v.to_string(),
            _ => String::new(),
        };
        let placeholder = match cell {
            Cell::Null => "NULL",
            Cell::Default => "DEFAULT",
            Cell::Value(_) => "",
        };
        let kind = col.kind.to_lowercase();
        let listed = tab
            .choices
            .as_ref()
            .and_then(|all| all.iter().find(|ch| ch.column == col.name));
        let id = format!("form_{c}");
        let p = owned();
        let on = move |t: String| DbMsg::FormInput(p.clone(), c, t);
        let mut control = vec![];
        if !editable {
            control.push(text(if current.is_empty() {
                placeholder.to_string()
            } else {
                current.clone()
            }));
        } else if kind == "boolean" || kind == "bool" {
            let chosen = match current.to_lowercase().as_str() {
                "t" | "true" => Some("true".to_string()),
                "f" | "false" => Some("false".to_string()),
                _ => None,
            };
            control.push(ui.select(&id, vec!["true".into(), "false".into()], chosen, on));
        } else if let Some(list) = listed {
            let mut values = list.values.clone();
            if !current.is_empty() && !values.contains(&current) {
                values.insert(0, current.clone());
            }
            let chosen = (!current.is_empty()).then_some(current.clone());
            control.push(ui.select(&id, values, chosen, on));
            if list.more {
                control.push(
                    text(t!("db.choices_more", n = protocol::MAX_CHOICES).to_string())
                        .style(TextStyle::Muted),
                );
            }
        } else {
            control.push(ui.input(&id, &current, placeholder, on));
        }
        if editable && (kind == "json" || kind == "jsonb") && !current.is_empty() {
            let valid = serde_json::from_str::<serde_json::Value>(&current).is_ok();
            control.push(
                text(if valid { "✓ JSON" } else { "✗ JSON" }).style(if valid {
                    TextStyle::Muted
                } else {
                    TextStyle::Error
                }),
            );
            control.push(ui.button_if(
                t!("db.form_format").to_string(),
                valid.then(|| DbMsg::FormJson(owned(), c)),
            ));
        }
        if editable && col.nullable && !matches!(cell, Cell::Null) {
            control.push(ui.tool("NULL", DbMsg::FormNull(owned(), c)));
        }
        // The name and type in a box of one width: every field starts at
        // the same place.
        let mut line = vec![column([row([
            text(col.name.clone()).style(TextStyle::Bold),
            text(col.kind.clone()).style(TextStyle::Muted),
        ])
        .spacing(8.0)])
        .width(240.0)];
        line.extend(control);
        fields.push(row(line).spacing(8.0));
    }
    column([
        row([
            text(t!("db.form_title", n = r + 1, total = count).to_string())
                .style(TextStyle::Heading),
            ui.button_if("‹", (r > 0).then(|| DbMsg::FormMove(owned(), -1))),
            ui.button_if("›", (r + 1 < count).then(|| DbMsg::FormMove(owned(), 1))),
            ui.icon_tool("x", t!("db.close").to_string(), DbMsg::CloseForm(owned())),
        ])
        .spacing(6.0),
        // As high as its fields, up to a part of the tab.
        scroll(column(fields).spacing(6.0)).height((35.0 * page.columns.len() as f32).min(320.0)),
    ])
    .spacing(6.0)
}

/// The SQL that Commit would run.
fn preview(ui: &mut Ui, path: &Path, tab: &TableTab) -> Node {
    let table = tab.table_ref();
    let changes = tab
        .page
        .as_ref()
        .map(|page| tab.pending.changes(page))
        .unwrap_or_default();
    let mut lines = vec![
        row([
            text(t!("db.preview_title").to_string()).style(TextStyle::Heading),
            ui.icon_tool(
                "x",
                t!("db.close").to_string(),
                DbMsg::Preview(path.to_path_buf(), false),
            ),
        ])
        .spacing(6.0),
        text(t!("db.preview_hint").to_string()).style(TextStyle::Muted),
    ];
    if changes.is_empty() {
        // Changes that make no SQL: the table has no key to find their row.
        let why = if tab.pending.count() == 0 {
            t!("db.no_pending")
        } else {
            t!("db.no_changes")
        };
        lines.push(text(why.to_string()).style(TextStyle::Muted));
    }
    for change in &changes {
        lines.push(
            text(protocol::display_change(
                change,
                tab.dialect,
                &table.schema,
                &table.table,
            ))
            .style(TextStyle::Mono),
        );
    }
    // As high as what it says, up to a part of the tab: the grid stays in
    // sight under a change or two.
    let high = 70.0 + 24.0 * changes.len().max(1) as f32;
    scroll(column(lines).spacing(6.0)).height(high.min(280.0))
}

/// A month to pick a day in, and a time to type, as the column asks.
fn date_picker(ui: &mut Ui, path: &Path, picker: &crate::database::grid::Picker) -> Node {
    let owned = || path.to_path_buf();
    let mut out = Vec::new();
    if picker.kind.has_date() {
        let months = t!("db.months").to_string();
        let name = months
            .split(',')
            .nth(picker.month as usize - 1)
            .unwrap_or_default();
        let month = format!("{name} {}", picker.year);
        out.push(
            row([
                // A year at a time too: a date of birth is decades away.
                ui.tool("«", DbMsg::PickerShift(owned(), -12))
                    .tooltip(t!("db.year_previous").to_string()),
                ui.tool("‹", DbMsg::PickerShift(owned(), -1))
                    .tooltip(t!("db.month_previous").to_string()),
                text(month).style(TextStyle::Bold),
                ui.tool("›", DbMsg::PickerShift(owned(), 1))
                    .tooltip(t!("db.month_next").to_string()),
                ui.tool("»", DbMsg::PickerShift(owned(), 12))
                    .tooltip(t!("db.year_next").to_string()),
                ui.tool(t!("db.today").to_string(), DbMsg::PickerToday(owned())),
            ])
            .spacing(6.0),
        );
        // The weeks of the month, Monday first, under the names of the days:
        // each in a box of one width, so that a day is under its name.
        let boxed = |node: Node| column([node]).width(48.0);
        let weekdays = t!("db.weekdays").to_string();
        out.push(
            row(weekdays
                .split(',')
                .map(|d| boxed(text(format!("  {d}")).style(TextStyle::Muted))))
            .spacing(2.0),
        );
        let first = picker.first_weekday() as usize;
        let days = picker.days_in_month() as usize;
        let mut cells: Vec<Node> = (0..first).map(|_| boxed(text(""))).collect();
        for day in 1..=days {
            let label = if picker.day == Some(day as u32) {
                format!("[{day}]")
            } else {
                day.to_string()
            };
            cells.push(boxed(ui.tool(label, DbMsg::PickerDay(owned(), day as u32))));
        }
        let mut weeks = Vec::new();
        let mut it = cells.into_iter().peekable();
        while it.peek().is_some() {
            weeks.push(row(it.by_ref().take(7)).spacing(2.0));
        }
        out.push(column(weeks).spacing(2.0));
    }
    if picker.kind.has_time() {
        let field = |ui: &mut Ui, id: &str, value: &str, part: TimePart| {
            let p = owned();
            ui.input(id, value, "", move |t| {
                DbMsg::PickerTime(p.clone(), part, t)
            })
        };
        out.push(
            row([
                field(ui, "hour", &picker.hour, TimePart::Hour),
                text(":"),
                field(ui, "minute", &picker.minute, TimePart::Minute),
                text(":"),
                field(ui, "second", &picker.second, TimePart::Second),
            ])
            .spacing(4.0),
        );
    }
    let _ = PickKind::Date;
    out.push(
        row([
            ui.primary(t!("db.apply").to_string(), DbMsg::PickerApply(owned())),
            ui.tool(
                t!("db.cancel_dialog").to_string(),
                DbMsg::PickerClose(owned()),
            ),
        ])
        .spacing(6.0),
    );
    column(out).spacing(6.0)
}
