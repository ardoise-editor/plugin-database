//! The Database tool: its state (the connections, the tables open in tabs,
//! the console) and what its messages do. The logic is the editor's own,
//! moved here: what it asked of the editor's window (a tab, the
//! clipboard, the status bar) is now asked of the editor through effects.

mod database;
mod db_tools;
pub(crate) use db_tools::copy_database;
mod db_tree;
mod table_admin;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::database::{DbMsg, State, TableTab};
pub use crate::task::{Effect, Task};

#[derive(Debug, Clone)]
pub enum Message {
    Db(DbMsg),
}

/// A window of the tool (each in a tab of its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Dialog,
    Designer,
    Health,
    Import,
    Copy,
    Backup,
    /// A text, the linked rows, a new schema, a question, an SSH key.
    Text,
    Diagram,
    Plan,
}

/// The table a tab of the editor shows, kept from one run to the next: the
/// editor brings its tabs back, and asks for each when it is shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptTab {
    pub conn: u64,
    pub database: String,
    pub schema: String,
    pub table: String,
}

/// The tabs of tables kept, by the number of their id (`table-<n>`), and
/// the number the next tab takes: an id is never given twice, so a tab the
/// editor brought back is never taken for another table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptTabs {
    pub next: u64,
    pub tabs: BTreeMap<u64, KeptTab>,
}

/// The most tabs kept: the oldest go first (the editor lost them anyway).
const MAX_KEPT_TABS: usize = 200;

impl KeptTabs {
    pub fn read(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = crate::fsutil::write_atomic(path, text.as_bytes(), false);
        }
    }
}

/// The number of a tab id of a table (`table-7`: 7).
fn tab_number(id: &str) -> Option<u64> {
    id.strip_prefix("table-")?.parse().ok()
}

pub struct App {
    pub db: State,
    pub db_tabs: HashMap<PathBuf, TableTab>,
    pub db_counter: usize,
    /// The results opened so far: each is "Result n", counted apart from
    /// the tabs of tables.
    pub db_results: usize,
    /// The id of the tab of the editor each table tab is.
    pub tab_ids: HashMap<PathBuf, String>,
    /// The tables of the tabs, kept for the next run.
    pub kept: KeptTabs,
    /// Where they are kept (none: not kept, as in the tests).
    pub kept_file: Option<PathBuf>,
    /// The id the next table opened takes: a tab the editor brought back.
    reuse_id: Option<String>,
    /// The tab of the plugin in front, if one is.
    pub current_file: Option<PathBuf>,
    /// Keys held with the last click.
    pub mod_shift: bool,
    pub mod_alt: bool,
    /// What is asked of the editor once a message is handled.
    pub effects: Vec<Effect>,
    /// The text the diagram of a schema is copied as (Mermaid), and its
    /// picture, while its tab is open.
    pub diagram: Option<crate::database::diagram::Shown>,
    /// The plans of the statements explained last, in their tab.
    pub plan: Option<crate::database::plan::PlanView>,
}

impl App {
    pub fn new() -> Self {
        App {
            db: State::load(),
            db_tabs: HashMap::new(),
            db_counter: 0,
            db_results: 0,
            tab_ids: HashMap::new(),
            kept: KeptTabs::default(),
            kept_file: None,
            reuse_id: None,
            current_file: None,
            mod_shift: false,
            mod_alt: false,
            effects: Vec::new(),
            diagram: None,
            plan: None,
        }
    }

    /// Handles a message (what the editor did, or the answer of a task).
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let Message::Db(msg) = message;
        self.db_message(msg)
    }

    /// Closes a window, unless it is working (it stays then): whether it
    /// closed.
    pub fn close_window(&mut self, window: Window) -> bool {
        use crate::database::designer::Load;
        let db = &mut self.db;
        match window {
            Window::Dialog => db.dialog.take().is_some(),
            Window::Designer
                if db
                    .designer
                    .as_ref()
                    .is_some_and(|d| d.load == Load::Running) =>
            {
                false
            }
            Window::Designer => db.designer.take().is_some(),
            Window::Health => db.health.take().is_some(),
            Window::Import if db.import.as_ref().is_some_and(|i| i.running) => false,
            Window::Import => db.import.take().is_some(),
            Window::Copy if db.copy_table.as_ref().is_some_and(|c| c.running) => false,
            Window::Copy => db.copy_table.take().is_some(),
            Window::Backup if db.backup.as_ref().is_some_and(|b| b.running) => false,
            Window::Backup => db.backup.take().is_some(),
            Window::Text => {
                if db.new_schema.as_ref().is_some_and(|n| n.running)
                    || db.compare.as_ref().is_some_and(|c| c.running)
                    || db.search_all.as_ref().is_some_and(|s| s.running)
                    || db.confirm.as_ref().is_some_and(|c| c.running)
                {
                    return false;
                }
                // One section shows at a time (see `ui::admin::small`): the
                // one in front is closed, the next one shows.
                if db.console.guard.is_some() {
                    db.console.guard = None;
                } else if db.search_all.is_some() {
                    db.search_all = None;
                } else if db.compare.is_some() {
                    db.compare = None;
                } else if db.confirm.is_some() {
                    db.confirm = None;
                } else if db.ssh_trust.is_some() {
                    db.ssh_trust = None;
                } else if db.new_schema.is_some() {
                    db.new_schema = None;
                } else if db.links.is_some() {
                    db.links = None;
                } else {
                    return db.text.take().is_some();
                }
                true
            }
            Window::Diagram => self.diagram.take().is_some(),
            Window::Plan => self.plan.take().is_some(),
        }
    }

    pub fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.effects.push(Effect::Say(text.into(), error));
    }

    /// Reads the tables of the tabs of the last run, from `path`.
    pub fn keep_tabs_in(&mut self, path: PathBuf) {
        self.kept = KeptTabs::read(&path);
        self.kept_file = Some(path);
    }

    fn save_kept(&mut self) {
        while self.kept.tabs.len() > MAX_KEPT_TABS {
            self.kept.tabs.pop_first();
        }
        if let Some(path) = &self.kept_file {
            self.kept.write(path);
        }
    }

    /// The id of the tab of a table (made the first time): a number never
    /// given before, even in an earlier run.
    pub fn tab_id(&mut self, path: &std::path::Path) -> String {
        if let Some(id) = self.tab_ids.get(path) {
            return id.clone();
        }
        let id = match self.reuse_id.take() {
            Some(id) => id,
            None => {
                let used = self.tab_ids.values().filter_map(|id| tab_number(id)).max();
                let n = self.kept.next.max(used.unwrap_or(0) + 1).max(1);
                self.kept.next = n + 1;
                format!("table-{n}")
            }
        };
        self.tab_ids.insert(path.to_path_buf(), id.clone());
        // A table (not the rows of a query) is opened again next time.
        if let (Some(n), Some(tab)) = (
            tab_number(&id),
            self.db_tabs.get(path).filter(|t| t.query.is_none()),
        ) {
            self.kept.tabs.insert(
                n,
                KeptTab {
                    conn: tab.conn,
                    database: tab.database.clone(),
                    schema: tab.schema.clone(),
                    table: tab.table.clone(),
                },
            );
        }
        self.save_kept();
        id
    }

    /// A tab closed: its table is not opened again.
    pub fn forget_tab(&mut self, id: &str) {
        if let Some(n) = tab_number(id) {
            if self.kept.tabs.remove(&n).is_some() {
                self.save_kept();
            }
        }
    }

    /// Whether `id` is a tab of the last run whose table is kept, and not
    /// open yet in this one.
    pub fn kept_table(&self, id: &str) -> bool {
        self.path_of(id).is_none()
            && tab_number(id).is_some_and(|n| self.kept.tabs.contains_key(&n))
    }

    /// A tab the editor brought back from the last run, shown: its table is
    /// opened in it again. None: nothing is known of it.
    pub fn restore_tab(&mut self, id: &str) -> Option<Task<Message>> {
        let n = tab_number(id)?;
        let kept = self.kept.tabs.get(&n).cloned()?;
        if self.db.connection(kept.conn).is_none() {
            // Its data source was removed since.
            self.forget_tab(id);
            return None;
        }
        let open = self.db_tabs.values().any(|t| {
            t.conn == kept.conn
                && t.database == kept.database
                && t.schema == kept.schema
                && t.table == kept.table
        });
        if open {
            // Already in another tab: that one is enough.
            self.forget_tab(id);
            return None;
        }
        self.reuse_id = Some(id.to_string());
        let task = self.db_open_table(kept.conn, kept.database, kept.schema, kept.table);
        self.reuse_id = None;
        Some(task)
    }

    /// The table tab an id of the editor stands for.
    pub fn path_of(&self, id: &str) -> Option<PathBuf> {
        self.tab_ids
            .iter()
            .find(|(_, tab)| *tab == id)
            .map(|(path, _)| path.clone())
    }

    /// Brings a tab to the front (it is opened if it was not).
    pub fn activate(&mut self, path: PathBuf) -> Task<Message> {
        let id = self.tab_id(&path);
        let title = self
            .db_tabs
            .get(&path)
            .map(|t| {
                if t.title.is_empty() {
                    t.table.clone()
                } else {
                    t.title.clone()
                }
            })
            .unwrap_or_default();
        // The color of its data source.
        let tint = self
            .db_tabs
            .get(&path)
            .and_then(|t| self.db.connection(t.conn))
            .and_then(|c| c.color.rgb());
        self.current_file = Some(path);
        Task::effect(Effect::OpenTab(id, title, tint))
    }

    pub fn close_path(&mut self, path: PathBuf) -> Task<Message> {
        self.db_tabs.remove(&path);
        match self.tab_ids.remove(&path) {
            Some(id) => {
                self.forget_tab(&id);
                Task::effect(Effect::CloseTab(id))
            }
            None => Task::none(),
        }
    }

    /// The tabs of a data source had a color in the editor's tab bar: the
    /// tabs of a plugin are grouped under the plugin.
    pub fn assign_db_color(&mut self, _conn: u64) {}

    /// What may come at a place (in characters) of the console's text: where
    /// the replaced fragment starts (in characters), and the items.
    pub fn console_completions(
        &mut self,
        text: &str,
        offset: usize,
    ) -> (usize, Vec<ardoise_plugin::protocol::CompletionItem>) {
        let Some(conn) = self.db.console.connection else {
            return (offset, Vec::new());
        };
        let known = self.db.known(conn);
        let caret = text
            .char_indices()
            .nth(offset)
            .map_or(text.len(), |(i, _)| i);
        match crate::database::completion::suggest(text, caret, &known, true) {
            Some(found) => (text[..found.start].chars().count(), items(found)),
            None => (offset, Vec::new()),
        }
    }

    /// What may come at a place (in characters) of the condition of the
    /// table of the tab drawn in `panel`: its columns, the keywords and the
    /// functions, as after the WHERE of a SELECT of that table.
    pub fn where_completions(
        &self,
        panel: &str,
        text: &str,
        offset: usize,
    ) -> (usize, Vec<ardoise_plugin::protocol::CompletionItem>) {
        use crate::database::completion::{quoted, suggest, Known};
        let tab = self
            .tab_ids
            .iter()
            .find(|(_, id)| *id == panel)
            .and_then(|(path, _)| self.db_tabs.get(path));
        let Some((tab, page)) = tab.and_then(|t| Some((t, t.page.as_ref()?))) else {
            return (offset, Vec::new());
        };
        let key = (tab.schema.clone(), tab.table.clone());
        let known = Known {
            tables: vec![(
                key.0.clone(),
                key.1.clone(),
                crate::database::protocol::Kind::Table,
            )],
            columns: [(
                key,
                page.columns
                    .iter()
                    .map(|c| (c.name.clone(), c.kind.clone()))
                    .collect(),
            )]
            .into(),
            dialect: tab.dialect,
            ..Known::default()
        };
        let head = format!("SELECT * FROM {} WHERE ", quoted(&tab.table, tab.dialect));
        let caret = text
            .char_indices()
            .nth(offset)
            .map_or(text.len(), |(i, _)| i);
        let whole = format!("{head}{text}");
        match suggest(&whole, head.len() + caret, &known, true) {
            Some(found) if found.start >= head.len() => (
                text[..found.start - head.len()].chars().count(),
                items(found),
            ),
            _ => (offset, Vec::new()),
        }
    }

    /// The console is a tab among the files: opened, or brought in front.
    pub fn open_console_tab(&mut self) {
        let title = t!("db.console").to_string();
        self.effects
            .push(Effect::OpenTab(crate::CONSOLE.into(), title, None));
    }
}

/// The items of the completion, as the editor shows them.
fn items(
    found: crate::database::completion::Suggestions,
) -> Vec<ardoise_plugin::protocol::CompletionItem> {
    found
        .items
        .into_iter()
        .map(|item| ardoise_plugin::protocol::CompletionItem {
            label: item.label,
            insert: Some(item.insert),
            detail: item.detail,
        })
        .collect()
}
