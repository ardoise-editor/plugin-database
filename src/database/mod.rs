//! The Database panel: the connections, the PostgreSQL driver they go
//! through, and the tables opened as tabs.
//!
//! The driver is a separate program (`drivers/postgres`), downloaded on
//! demand like the JDBC drivers of a JetBrains IDE: the app talks to it in
//! JSON, one process per operation (see `protocol` for what is said).

pub mod binary;
pub mod compare;
pub mod completion;
pub mod console;
pub mod convert;
pub mod ddl;
pub mod designer;
pub mod diagram;
pub mod env;
pub mod grid;
pub mod import;
pub mod plan;
// The driver uses parts of it that the app does not.
#[allow(dead_code)]
pub mod protocol;
pub mod secrets;
pub mod seed;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::text_editor;
use console::Console;
use grid::{Editing, Pending, Picker};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub use protocol::{
    Auth, Database, Executed, Kind, Page, QueryResult, Scope, Ssh, SshAuth, Ssl, SslMode, Target,
    DEFAULT_PORT,
};

/// The protocol the app speaks with the driver; the driver's own number
/// (`--protocol`) must be the same.
pub const DRIVER_PROTOCOL: u32 = protocol::PROTOCOL;
/// Rows in a page of a table, as in a JetBrains IDE, and the other sizes
/// the user can choose.
pub const DEFAULT_PAGE_SIZE: u64 = 500;
pub const PAGE_SIZES: [u64; 6] = [50, 100, 200, 500, 1000, 5000];

/// Longest wait for the driver to answer (a tunnel takes a while to come up).
fn call_timeout() -> Duration {
    Duration::from_secs(crate::settings::value(0))
}
/// What a table page, an edit or an export may take when the connection sets
/// no query timeout: nothing waits for ever (the browse session is shared).
fn browse_timeout() -> Duration {
    Duration::from_secs(crate::settings::value(1) * 60)
}
/// The most the app reads of one answer of a driver: a page of huge values
/// would otherwise be held whole, by the driver and then here.
const MAX_ANSWER: u64 = 256 * 1024 * 1024;

// ---------------------------------------------------------------- messages

/// The window an answer is for: when another one (or none) is open by the
/// time it comes, it is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerFor {
    /// A table in the designer: connection, schema, table.
    Designer(u64, String, String),
    /// The health window: connection, database.
    Health(u64, String),
    /// The import window: connection, schema, table.
    Import(u64, String, String),
}

#[derive(Debug, Clone)]
pub enum DbMsg {
    /// An answer that goes on only if its window is still the one asked.
    Answer(AnswerFor, Box<DbMsg>),
    /// Opens the dialog: a new connection, or the one with this id.
    OpenDialog(Option<u64>),
    CloseDialog,
    Tab(DialogTab),
    Text(Field, String),
    Check(Flag, bool),
    Choose(Choice),
    /// The startup script, as typed in the editor's panel.
    ScriptText(String),
    PropKey(usize, String),
    PropValue(usize, String),
    PropAdd,
    PropRemove(usize),
    /// Asks for a file for this field.
    Browse(Field),
    Browsed(Field, Option<PathBuf>),
    Test,
    Tested(Done<String>),
    Save,
    /// Makes a copy of the connection and opens it.
    Duplicate(u64),
    /// Removes the connection being edited.
    Delete,
    DriverProbed(protocol::Dialect, Driver),
    /// Forgets the driver file picked by hand: the plugin's own is used.
    UseDownloadedDriver,
    /// Opens or folds a node of the tree.
    Toggle(String),
    /// A node of the tree clicked: what can be done to it shows under the
    /// tree (a table opens).
    Picked(Picked),
    /// What is done in the grid of a table tab (columns by their place
    /// among those shown).
    Grid(PathBuf, ardoise_plugin::ui::GridEvent),
    /// An item of the menu of a cell: the action, the row, the column shown.
    GridMenu(PathBuf, String, usize, usize),
    Reload(u64),
    /// Reloads every source that is open.
    ReloadAll,
    /// Closes every node of the tree.
    CollapseAll,
    TreeLoaded(u64, Done<Vec<Database>>),
    /// A table: connection, database, schema, table.
    OpenTable(u64, String, String, String),
    /// A page of a table: its tab, then the page.
    Rows(PathBuf, Done<Page>),
    /// The same, for the loading numbered so (an older answer is dropped).
    RowsFor(PathBuf, u64, Done<Page>),
    /// Text from the clipboard, tab-separated, pasted from the selected cell.
    Paste(PathBuf, Option<String>),
    /// Counts the rows of a table tab under its filter.
    Count(PathBuf),
    /// The count asked for under this filter.
    Counted(PathBuf, String, Done<u64>),
    /// Moves a table tab by this many pages.
    Turn(PathBuf, i64),
    Refresh(PathBuf),
    /// The WHERE field of a table tab was typed in, and was validated.
    Filter(PathBuf, String),
    ApplyFilter(PathBuf),
    ClearFilter(PathBuf),
    /// The search field, a field under a column, and the row of those.
    SearchText(PathBuf, String),
    ColumnFilter(PathBuf, String, String),
    /// Keep the rows whose cell has this value (row, column of the page).
    FilterByCell(PathBuf, usize, usize),
    /// The keys an SSH server offered (or why not).
    SshScanned(Result<Vec<crate::ssh_trust::HostKey>, String>),
    SshTrustYes,
    SshTrustNo,
    /// Stop showing the column (of the page) / show them all again.
    HideColumn(PathBuf, usize),
    ShowColumns(PathBuf),
    ToggleColumnFilters(PathBuf),
    /// A row as a form: open it, close it, go to the row before or after,
    /// type in a field, make it NULL, lay out its JSON.
    OpenForm(PathBuf, usize),
    CloseForm(PathBuf),
    FormMove(PathBuf, i32),
    FormInput(PathBuf, usize, String),
    FormNull(PathBuf, usize),
    FormJson(PathBuf, usize),
    ChoicesLoaded(PathBuf, Done<Vec<protocol::Choices>>),
    PageSize(PathBuf, u64),
    /// A column header was clicked: ascending, descending, then none.
    Sort(PathBuf, usize),
    /// A cell: start typing in it, type, validate (Escape gives up).
    Edit(PathBuf, usize, usize),
    EditInput(PathBuf, String),
    EditCommit(PathBuf),
    /// A cell made NULL, a row marked for deletion, taken back.
    SetNull(PathBuf, usize, usize),
    DeleteRow(PathBuf, usize),
    /// The rows of a block picked, from the first to the last.
    DeleteRows(PathBuf, usize, usize),
    RevertRows(PathBuf, usize, usize),
    RevertAll(PathBuf),
    /// Sends what is pending to the database.
    Commit(PathBuf),
    /// Shows, or hides, the SQL that Commit would run.
    Preview(PathBuf, bool),
    Committed(PathBuf, Done<u64>),
    /// A row is added after the others, and a cell of it left to its default.
    AddRow(PathBuf),
    SetDefault(PathBuf, usize, usize),
    /// A cell was clicked: it has the focus.
    Select(PathBuf, usize, usize),
    /// The console at the bottom: shown or hidden, its tab, its connection.
    ToggleConsole,
    /// The console shown, whatever it was (the button of the tree: the
    /// editor has no way to hide a panel, its own cross does).
    ShowConsole,
    /// A tab of the last run, shown: its table opened again in it, or the
    /// tab closed if that can't be.
    RestoreTab(String),
    ConsoleTab(console::ConsoleTab),
    ConsoleConnection(u64),
    /// The database of the server the console runs in (empty: the connection's own).
    ConsoleDatabase(String),
    /// The plan of the statement at the caret; with `true`, run for real
    /// (only a reading statement is).
    Explain(bool),
    /// The SQL of a view or a materialized view, shown whole.
    ShowDefinition(u64, String, String, String, Kind),
    Definition(u64, String, String, String, Done<String>),
    /// The SQL of a function: database, schema, name and arguments.
    ShowFunction(u64, String, String, String, String),
    /// The statement of a stopped session was stopped on the server too.
    Stopped(Done<bool>),
    /// Ends the transaction the console left open.
    EndTransaction(bool),
    /// The rows of a tab, all of them, written to a file: `csv` or `json`.
    Export(PathBuf, &'static str),
    /// `None`: the file dialog was closed.
    Exported(PathBuf, Option<Done<String>>),
    ColumnsLoaded(u64, Done<protocol::Catalog>),
    /// A table's menu: ask before dropping it, or deleting all its rows;
    /// open its designer.
    AskDrop(u64, String, String, String, Kind),
    AskEmpty(u64, String, String, String),
    ConfirmCascade(bool),
    ConfirmRun,
    ConfirmClose,
    OpenDesigner(u64, String, String, String),
    Designer(DesignerMsg),
    /// What an operation on a table gave.
    Altered(Box<Altered>),
    /// A schema's menu: a new table, a new schema in its database.
    NewTable(u64, String, String),
    NewSchema(u64, String),
    /// A schema's menu: the diagram of its tables; what the catalog gave.
    ShowDiagram(u64, String, String),
    DiagramLoaded(String, Done<protocol::Catalog>),
    CopyDiagram,
    /// A step of the plan folded or unfolded, by its place.
    PlanToggle(String),
    SchemaName(String),
    SchemaCreate,
    SchemaClose,
    /// A table of the tree opens or folds (its columns, keys and indexes).
    ToggleTable(u64, String, String, String),
    /// The structure of a table was read: for the tree, or for its DDL.
    StructureRead(TableKey, bool, Done<protocol::Structure>),
    /// The DDL of a table is shown.
    ShowDdl(u64, String, String, String),
    /// Rows of made-up data for a table: asked, and its structure read.
    SeedOpen(u64, String, String, String),
    SeedRead(TableKey, Done<protocol::Structure>),
    /// What is typed in the filter of the tree.
    TreeFilter(String),
    /// A value is shown whole, a row or a value is copied.
    ViewValue(PathBuf, usize, usize),
    CopyRow(PathBuf, usize),
    TextCopy,
    CopyCell(PathBuf, usize, usize),
    /// The block of selected cells, or the cell, in a format.
    CopySelection(PathBuf, grid::CopyFormat),
    /// The rows a row is linked to, in a window; closed.
    ShowLinks(Box<LinksView>),
    /// Opens a table with a condition on it (the rows another one points
    /// to, or the rows that point to this one).
    OpenRelated(u64, String, String, String, String),
    /// Stops the query that runs.
    Cancel,
    /// The risky statements that wait are run, or given up.
    /// What is typed to find an entry of the log; an entry goes back into
    /// the queries.
    /// The consoles: a new one, go to one, close one.
    NewConsole,
    SwitchConsole(usize),
    CloseConsole(usize),
    LogFilter(String),
    /// The queries kept: the name typed, keep the one written, put one in
    /// the editor, forget one.
    SavedName(String),
    SavedKeep,
    SavedUse(usize),
    SavedDelete(usize),
    /// The health window of a database: open, read, tab, clean a table,
    /// the answer, send a statement to the console, close.
    OpenHealth(u64, String),
    HealthLoaded(Done<protocol::Health>),
    HealthTab(HealthTab),
    HealthRefresh,
    /// Compare a schema with another: open, pick, run, the SQL that came,
    /// give up.
    CompareOpen(u64, String, String),
    ComparePick(usize),
    CompareRun,
    Compared(Result<String, String>),
    CompareClose,
    /// Looking for a text in every table: open, the text, run, what was
    /// found, open a table with its rows, give up.
    SearchAllOpen(u64, String, String),
    SearchAllText(String),
    SearchAllRun,
    SearchAllDone(Result<Vec<Hit>, String>),
    SearchAllShow(usize),
    SearchAllClose,
    /// The SQL on show goes to the console, to be changed and run.
    TextToConsole,
    SessionsLoaded(Done<Vec<protocol::SessionInfo>>),
    RolesLoaded(Done<Vec<protocol::RoleInfo>>),
    HealthRun(String),
    HealthRan(Done<Ran>),
    HealthToConsole(String),
    /// A statement for an object of the tree, written in the console on its
    /// connection and database, to be read and run: (connection, database,
    /// statement).
    ObjectToConsole(u64, String, String),
    /// Text to the clipboard.
    CopyText(String),
    /// The name of a table or another object, with its schema, as one
    /// types it in the SQL of its source: (connection, schema, name).
    CopyName(u64, String, String),
    /// A statement of a table written in the console: (connection,
    /// database, schema, table, which). Its structure is read first if
    /// it is not known.
    TableSql(u64, String, String, String, SqlTemplate),
    TableSqlRead(TableKey, SqlTemplate, Done<protocol::Structure>),
    /// A text of SQL shown whole (the definition of a trigger): (title,
    /// text).
    /// A text of SQL to show, and the connection and database it is of.
    ShowText(String, String, Option<(u64, String)>),
    /// The import window: open it for a table, the columns were read, choose
    /// the file, the file was read, its options, where a field goes, go,
    /// done, close.
    ImportOpen(u64, String, String, String),
    ImportStructure(Done<protocol::Structure>),
    ImportPick,
    ImportPicked(Option<PathBuf>),
    /// The start of the file picked, read in the background.
    ImportRead(PathBuf, Result<Vec<u8>, String>),
    ImportFormat(import::Format),
    ImportDelimiter(char),
    ImportEncoding(crate::encoding::Encoding),
    ImportHeader(bool),
    ImportEmptyNull(bool),
    ImportMap(usize, Option<String>),
    ImportRun,
    ImportDone(Done<u64>),
    ImportClose,
    /// The window that copies a table elsewhere: open it, where it goes, a
    /// field of it, with the rows or not, go, done, close.
    CopyOpen(u64, String, String, String),
    CopyDest(u64),
    CopyField(CopyField, String),
    CopyData(bool),
    CopyRun,
    CopyDone(Box<Copied>),
    CopyClose,
    /// The backup window: open it (for a database, a schema or a table; to
    /// restore or not), an option, the file, go, done, close.
    BackupOpen(u64, String, String, String, bool),
    BackupFlag(BackupFlag, bool),
    BackupPick,
    BackupPicked(Option<PathBuf>),
    BackupRun,
    BackupDone(Done<String>),
    BackupClose,
    /// Lays out the selection, or all the queries.
    FormatSql,
    /// The SQL of the file being edited (its selection, or all of it) runs
    /// on the data source of the console.
    RunFile(Box<ardoise_plugin::protocol::ActiveFile>),
    LogReuse(usize),
    GuardRun,
    GuardCancel,
    /// Show more of the older entries of the log.
    LogMore,
    /// Stops the page the tab is reading.
    StopLoad(PathBuf),
    /// The value of the parameter at this place was typed.
    BindValue(usize, String),
    BindRun,
    BindCancel,
    ClearLog,
    CopyLog(usize, LogCopy),
    /// An entry of the log clicked: Ctrl+C copies its SQL.
    SelectLog(usize),
    /// Shows or hides what the driver runs to know the database.
    ShowInternal(bool),
    /// The text of the console's editor, as typed in the editor's panel.
    SqlText(String),
    /// Where the cursor of the console's editor is (line, column) and the
    /// other end of its selection, as the editor says (asked before a run).
    SqlCursor(text_editor::Cursor),
    Run(bool),
    Ran(u64, Done<Ran>),
    /// The date picker of a cell.
    OpenPicker(PathBuf, usize, usize),
    PickerShift(PathBuf, i32),
    PickerDay(PathBuf, u32),
    PickerTime(PathBuf, grid::TimePart, String),
    PickerToday(PathBuf),
    PickerApply(PathBuf),
    PickerClose(PathBuf),
    /// Hides what the last action said.
    DismissNotice(PathBuf),
}

/// A table: connection, database, schema, table.
pub type TableKey = (u64, String, String, String);

/// A statement of a table to start from, written in the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlTemplate {
    Select,
    Insert,
    Update,
}

/// A node of the tree, for the actions shown under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    Connection(u64),
    Database(u64, String),
    Schema(u64, String, String),
    Table(u64, String, String, String, Kind),
    /// A function (its arguments; a procedure when true), a sequence, a
    /// type: what they offer is in their menu.
    Routine(u64, String, String, String, String, bool),
    Sequence(u64, String, String, String),
    Type(u64, String, String, String),
}

/// The window that puts the rows of a file into a table.
#[derive(Debug, Clone)]
pub struct Import {
    pub conn: u64,
    pub database: String,
    pub schema: String,
    pub table: String,
    /// The columns a file can fill (not the generated ones).
    pub targets: Vec<import::Target>,
    pub path: Option<PathBuf>,
    pub format: import::Format,
    pub delimiter: char,
    pub header: bool,
    pub empty_null: bool,
    /// How the bytes of the file are read.
    pub encoding: crate::encoding::Encoding,
    /// The start of the file as it is on disk, to read it in another encoding.
    pub raw: Vec<u8>,
    /// What was read of the file, to cut it again when an option changes.
    pub text: String,
    pub sample: import::Sample,
    /// For each field of the file, the column it goes to.
    pub mapping: Vec<Option<String>>,
    pub running: bool,
    pub error: Option<String>,
    pub imported: Option<u64>,
}

impl Import {
    /// Reads what the file holds again, with the options as they are now,
    /// and says where each field goes.
    pub fn reread(&mut self) {
        if self.text.is_empty() {
            self.sample = import::Sample::default();
            self.mapping.clear();
            return;
        }
        self.sample = match self.format {
            import::Format::Csv => import::csv_sample(&self.text, self.delimiter, self.header),
            import::Format::Json => match import::json_sample(&self.text) {
                Ok(sample) => sample,
                Err(error) => {
                    self.error = Some(error);
                    import::Sample::default()
                }
            },
        };
        let named = self.header || self.format == import::Format::Json;
        self.mapping = import::auto_map(&self.sample.names, named, &self.targets);
    }
}

/// What the health window of a database shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthTab {
    Tables,
    Indexes,
    Sessions,
    Roles,
}

impl HealthTab {
    /// The tabs of a kind of data source: SQLite has no other session.
    pub fn of(dialect: protocol::Dialect) -> &'static [HealthTab] {
        if matches!(
            dialect,
            protocol::Dialect::Sqlite | protocol::Dialect::Duckdb
        ) {
            &[HealthTab::Tables, HealthTab::Indexes]
        } else {
            &[
                HealthTab::Tables,
                HealthTab::Indexes,
                HealthTab::Sessions,
                HealthTab::Roles,
            ]
        }
    }
}

#[derive(Debug, Clone)]
pub struct HealthView {
    pub conn: u64,
    pub dialect: protocol::Dialect,
    /// The sessions of the server, read when their tab is shown.
    pub sessions: Option<Vec<protocol::SessionInfo>>,
    pub sessions_loading: bool,
    /// The roles of the server, read when their tab is shown.
    pub roles: Option<Vec<protocol::RoleInfo>>,
    /// Their own: the numbers of the tables (`loading`) arriving first
    /// left the roles blank, and the other way round.
    pub roles_loading: bool,
    pub database: String,
    pub data: Option<protocol::Health>,
    pub loading: bool,
    pub error: Option<String>,
    pub tab: HealthTab,
    /// The statement being run (a `VACUUM`, an `ANALYZE`).
    pub running: Option<String>,
    /// The last one that went well.
    pub done: Option<String>,
}

/// The rows a row is linked to, on show in a window.
#[derive(Debug, Clone)]
pub struct LinksView {
    pub conn: u64,
    pub database: String,
    /// The schema of the table: tables of it are shown without it.
    pub schema: String,
    pub links: Vec<ddl::Link>,
}

/// A text shown whole, to read and copy: a long value, a DDL.
#[derive(Debug, Clone)]
pub struct TextView {
    pub title: String,
    pub text: String,
    /// The text is SQL (a definition): it can be taken to the console to be
    /// changed and run.
    pub sql: bool,
    /// A picture of the value, when it is an image (the SVG that holds it).
    pub image: Option<String>,
    /// The connection and the database the SQL is written for: the console
    /// goes there when it is taken to it.
    pub source: Option<(u64, String)>,
}

/// A table where the text of a search in the whole database was found.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub schema: String,
    pub table: String,
    pub count: u64,
    /// The condition that keeps the rows found.
    pub filter: String,
}

/// A search for a text in every table of a database or a schema.
#[derive(Debug, Clone)]
pub struct SearchAll {
    pub conn: u64,
    pub database: String,
    /// Only this schema (the whole database when empty).
    pub schema: String,
    pub text: String,
    pub running: bool,
    pub hits: Option<Vec<Hit>>,
    pub error: Option<String>,
}

/// The most tables a search looks in.
pub const SEARCH_TABLES: usize = 300;

/// Looks for a text in every column of the tables: how many rows of each
/// table have it. A table that cannot be read the way a text is (a column of
/// a type the server will not compare) is passed over.
pub async fn search_all(
    params: Params,
    database: String,
    schema: String,
    text: String,
) -> Result<Vec<Hit>, String> {
    let dialect = params.target.dialect;
    let catalog = table_columns(params.clone(), database.clone())
        .await
        .result?;
    let mut tables: Vec<(String, String, String)> = Vec::new();
    let mut at = 0;
    while at < catalog.columns.len() && tables.len() < SEARCH_TABLES {
        let first = &catalog.columns[at];
        let names: Vec<&str> = catalog.columns[at..]
            .iter()
            .take_while(|c| c.schema == first.schema && c.table == first.table)
            .map(|c| c.name.as_str())
            .collect();
        at += names.len();
        if !schema.is_empty() && first.schema != schema {
            continue;
        }
        if let Some(condition) = protocol::search_condition(dialect, &names, &text) {
            tables.push((first.schema.clone(), first.table.clone(), condition));
        }
    }
    let mut hits = Vec::new();
    for (schema, table, condition) in tables {
        let at = TableRef {
            database: database.clone(),
            schema: schema.clone(),
            table: table.clone(),
        };
        let query = Query {
            filter: condition.clone(),
            ..Query::default()
        };
        // A table that cannot be read the way a text is (a column of a type
        // the server will not compare) is passed over.
        if let Ok(count) = count(None, params.clone(), at, query).await.result {
            if count > 0 {
                hits.push(Hit {
                    schema,
                    table,
                    count,
                    filter: condition,
                });
            }
        }
    }
    Ok(hits)
}

/// The question of which schema to compare one with.
#[derive(Debug, Clone)]
pub struct Compare {
    pub conn: u64,
    pub database: String,
    pub schema: String,
    /// What it can be compared with: connection, database, schema.
    pub choices: Vec<(u64, String, String)>,
    pub picked: Option<usize>,
    pub running: bool,
    pub error: Option<String>,
}

/// The question to make a schema.
#[derive(Debug, Clone)]
pub struct NewSchema {
    pub conn: u64,
    pub database: String,
    pub name: String,
    pub running: bool,
    pub error: Option<String>,
}

/// What an operation on a table was, and what it gave.
#[derive(Debug, Clone)]
pub struct Altered {
    pub what: AlterKind,
    pub conn: u64,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub done: Done<Ran>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlterKind {
    Drop,
    Empty,
    /// The table was modified; its new name if it was renamed.
    Modify(Option<String>),
    /// A schema was made.
    Schema,
}

/// A drop or a deletion that waits for the user to say yes.
#[derive(Debug, Clone)]
pub struct Confirm {
    pub conn: u64,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub kind: Kind,
    pub dialect: protocol::Dialect,
    pub action: ConfirmAction,
    /// For a drop: what depends on it goes too.
    pub cascade: bool,
    pub running: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    Drop,
    Empty,
}

impl Confirm {
    /// The SQL that is run when the user says yes.
    pub fn statement(&self) -> String {
        let name = format!(
            "{}.{}",
            protocol::quote_ident_in(self.dialect, &self.schema),
            protocol::quote_ident_in(self.dialect, &self.table)
        );
        match self.action {
            ConfirmAction::Empty => format!("DELETE FROM {name}"),
            ConfirmAction::Drop => {
                let what = match self.kind {
                    Kind::Table => "TABLE",
                    Kind::View => "VIEW",
                    Kind::Matview => "MATERIALIZED VIEW",
                    Kind::Foreign => "FOREIGN TABLE",
                };
                // Only PostgreSQL has CASCADE (MySQL accepts and ignores it).
                let cascade = self.cascade && self.dialect == protocol::Dialect::Postgres;
                format!(
                    "DROP {what} {name}{}",
                    if cascade { " CASCADE" } else { "" }
                )
            }
        }
    }
}

/// A host key to trust or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTrust {
    pub host: String,
    pub port: u16,
    pub keys: Vec<crate::ssh_trust::HostKey>,
    /// Looking at the server (the keys are not there yet).
    pub scanning: bool,
    pub error: Option<String>,
}

/// Which text of the table designer is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColField {
    Name,
    Type,
    Default,
    Comment,
    /// How the old values become the new ones, for a change of type.
    Using,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConField {
    Name,
    Columns,
    Reference,
    RefColumns,
    OnDelete,
    Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdxField {
    Name,
    Columns,
}

/// What is done in the table designer.
#[derive(Debug, Clone)]
pub enum DesignerMsg {
    Loaded(Done<protocol::Structure>),
    Tab(designer::DesignerTab),
    TableName(String),
    TableSchema(String),
    TableComment(String),
    Col(usize, ColField, String),
    ColNull(usize, bool),
    /// Drops a column that exists, or takes back the drop; one that is new
    /// is removed.
    ColDrop(usize, bool),
    ColAdd,
    Con(usize, ConField, String),
    ConDrop(usize, bool),
    ConAdd(protocol::ConstraintKind),
    Idx(usize, IdxField, String),
    IdxUnique(usize, bool),
    IdxDrop(usize, bool),
    IdxAdd,
    Apply,
    Close,
}

/// What is copied of an entry of the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogCopy {
    Sql,
    Error,
    Entry,
}

/// The tabs of the dialog, as in the Data Sources window of a JetBrains IDE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogTab {
    General,
    Options,
    SshSsl,
    Schemas,
    Advanced,
    Driver,
}

impl DialogTab {
    pub const ALL: [DialogTab; 6] = [
        DialogTab::General,
        DialogTab::Options,
        DialogTab::SshSsl,
        DialogTab::Schemas,
        DialogTab::Advanced,
        DialogTab::Driver,
    ];
}

/// A line of text of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Comment,
    Group,
    /// A `.env` file whose data source fills the form.
    EnvFile,
    Host,
    Port,
    Database,
    Url,
    User,
    Password,
    TimeZone,
    QueryTimeout,
    SshHost,
    SshPort,
    SshUser,
    SshKey,
    SshSecret,
    SshLocalPort,
    SslCa,
    SslCert,
    SslKey,
    SchemaPattern,
    ObjectFilter,
    DriverFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyField {
    Database,
    Schema,
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    ReadOnly,
    Production,
    ConfirmRuns,
    SingleDatabase,
    SystemSchemas,
    TemplateDatabases,
    SshEnabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// `true`: only the URL is asked for.
    UrlOnly(bool),
    Auth(Auth),
    Remember(Remember),
    SslMode(SslMode),
    SshAuth(SshAuth),
    Dialect(protocol::Dialect),
    Tint(Tint),
}

/// The colour of a data source: a dot before its name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tint {
    #[default]
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl Tint {
    pub const ALL: [Tint; 7] = [
        Tint::None,
        Tint::Red,
        Tint::Orange,
        Tint::Yellow,
        Tint::Green,
        Tint::Blue,
        Tint::Purple,
    ];

    /// The color everything of the data source is drawn on (its rows of
    /// the tree, its tabs, its console), or none.
    pub fn rgb(self) -> Option<[u8; 3]> {
        match self {
            Tint::None => None,
            Tint::Red => Some([224, 82, 82]),
            Tint::Orange => Some([230, 140, 60]),
            Tint::Yellow => Some([215, 185, 60]),
            Tint::Green => Some([90, 170, 90]),
            Tint::Blue => Some([70, 130, 220]),
            Tint::Purple => Some([150, 100, 210]),
        }
    }

    /// The dot, or nothing.
    pub fn dot(self) -> &'static str {
        match self {
            Tint::None => "",
            Tint::Red => "🔴",
            Tint::Orange => "🟠",
            Tint::Yellow => "🟡",
            Tint::Green => "🟢",
            Tint::Blue => "🔵",
            Tint::Purple => "🟣",
        }
    }
}

/// What is done with the password once it is typed, as in the
/// "Save" list of a JetBrains IDE.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Remember {
    /// Asked again at every connection.
    Never,
    /// Kept in memory until the app is closed.
    #[default]
    UntilRestart,
    /// Kept in the connections file.
    Forever,
}

impl Remember {}

// ------------------------------------------------------------- connections

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub id: u64,
    /// The database system: each has its own driver.
    #[serde(default)]
    pub dialect: protocol::Dialect,
    pub name: String,
    pub comment: String,
    /// Only the URL is given (host, port and database come out of it).
    pub url_only: bool,
    pub url: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub auth: Auth,
    pub remember: Remember,
    /// Kept in the file only when `remember` is `Forever`.
    pub password: String,
    pub ssl: Ssl,
    pub ssh: Ssh,
    /// The ssh password or key passphrase, kept like the password.
    pub ssh_secret: String,
    pub read_only: bool,
    /// A source where every change is asked about before it runs.
    pub production: bool,
    /// Every statement of the console is shown in a window and waits for a
    /// yes before it runs.
    pub confirm_runs: bool,
    /// A colour that tells it from the others at a glance.
    pub color: Tint,
    /// The folder of the tree it is in (none when empty).
    pub group: String,
    pub startup_script: String,
    pub time_zone: String,
    pub props: Vec<(String, String)>,
    pub scope: Scope,
    /// The longest a statement may run, in seconds (0: no limit).
    pub query_timeout: u64,
}

impl Default for Connection {
    fn default() -> Self {
        Connection {
            id: 0,
            dialect: protocol::Dialect::default(),
            name: String::new(),
            comment: String::new(),
            url_only: false,
            url: String::new(),
            host: "localhost".to_string(),
            port: DEFAULT_PORT,
            database: String::new(),
            user: String::new(),
            auth: Auth::default(),
            remember: Remember::default(),
            password: String::new(),
            ssl: Ssl::default(),
            ssh: Ssh::default(),
            ssh_secret: String::new(),
            read_only: false,
            production: false,
            confirm_runs: false,
            color: Tint::None,
            group: String::new(),
            startup_script: String::new(),
            time_zone: String::new(),
            props: Vec::new(),
            scope: Scope::default(),
            query_timeout: 0,
        }
    }
}

impl Connection {
    /// What the sidebar calls it: the name, or where it points to.
    pub fn label(&self) -> String {
        let name = if !self.name.trim().is_empty() {
            self.name.trim().to_string()
        } else if !self.database.is_empty() {
            format!("{}@{}", self.database, self.host)
        } else {
            self.host.clone()
        };
        if self.color == Tint::None {
            name
        } else {
            format!("{} {name}", self.color.dot())
        }
    }

    /// The JDBC URL the settings make.
    pub fn jdbc_url(&self) -> String {
        protocol::jdbc_url(self.dialect, &self.host, self.port, &self.database)
    }

    /// Whether the connection can't be made without asking for a password.
    fn needs_password(&self) -> bool {
        // A database in a file (SQLite, DuckDB) has none.
        let file = matches!(
            self.dialect,
            protocol::Dialect::Sqlite | protocol::Dialect::Duckdb
        );
        self.auth == Auth::UserPassword && !file
    }

    /// What the driver is given; the secrets come from outside.
    fn target(&self, password: String, ssh_secret: String) -> Target {
        Target {
            dialect: self.dialect,
            host: self.host.clone(),
            port: self.port,
            database: self.database.clone(),
            user: self.user.clone(),
            auth: self.auth,
            password,
            ssl: self.ssl.clone(),
            ssh: self.ssh.clone(),
            ssh_secret,
            read_only: self.read_only,
            startup_script: self.startup_script.clone(),
            time_zone: self.time_zone.clone(),
            props: self.props.clone(),
            query_timeout: self.query_timeout,
        }
    }

    /// `Forever` keeps the secrets in the file: the one typed goes in.
    fn remember_secrets(&mut self, password: &str) {
        if self.remember == Remember::Forever {
            self.password = password.to_string();
        } else {
            self.password.clear();
        }
    }
}

/// What is stored in the connections file.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    connections: Vec<Connection>,
    /// A driver file picked by hand, in place of the downloaded one.
    driver_path: String,
    /// Rows in a page of a table.
    page_size: u64,
}

fn connections_file() -> Option<PathBuf> {
    Some(crate::fsutil::data_dir()?.join("databases.json"))
}

fn load_stored() -> Stored {
    let Some(path) = connections_file() else {
        return Stored::default();
    };
    let mut stored: Stored = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    // What the keychain holds goes back into the connections.
    for c in stored
        .connections
        .iter_mut()
        .filter(|c| c.remember == Remember::Forever)
    {
        if c.password.is_empty() {
            c.password = secrets::load(c.id, secrets::PASSWORD).unwrap_or_default();
        }
        if c.ssh_secret.is_empty() {
            c.ssh_secret = secrets::load(c.id, secrets::SSH).unwrap_or_default();
        }
    }
    stored
}

fn save_stored(connections: &[Connection], driver_path: &str, page_size: u64) {
    let Some(path) = connections_file() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A password that is not to be kept never reaches the disk; one that is
    // kept goes to the keychain, and to the file only where there is none.
    let kept: Vec<Connection> = connections
        .iter()
        .map(|c| {
            if c.remember == Remember::Forever {
                let mut c = c.clone();
                if secrets::save(c.id, secrets::PASSWORD, &c.password) {
                    c.password.clear();
                }
                if secrets::save(c.id, secrets::SSH, &c.ssh_secret) {
                    c.ssh_secret.clear();
                }
                c
            } else {
                secrets::forget(c.id);
                Connection {
                    password: String::new(),
                    ssh_secret: String::new(),
                    ..c.clone()
                }
            }
        })
        .collect();
    let stored = Stored {
        connections: kept,
        driver_path: driver_path.to_string(),
        page_size,
    };
    if let Ok(json) = serde_json::to_vec_pretty(&stored) {
        // Owner only: it may hold passwords.
        let _ = crate::fsutil::write_atomic(&path, &json, true);
    }
}

// ------------------------------------------------------------------ driver

#[derive(Debug, Clone, PartialEq)]
pub enum Driver {
    /// Not looked at yet.
    Unknown,
    Missing,
    Ready,
    Downloading,
}

/// Where the driver is looked for: the file picked by hand, a developer's
/// override, next to the app (a build from source), then the folder the app
/// downloads it to.
fn driver_candidates(picked: &str, dialect: protocol::Dialect) -> Vec<PathBuf> {
    let mut found = Vec::new();
    // The file picked by hand is the PostgreSQL driver's: the others are
    // found where the app puts them.
    if dialect == protocol::Dialect::Postgres && !picked.trim().is_empty() {
        found.push(PathBuf::from(picked.trim()));
    }
    let variable = match dialect {
        protocol::Dialect::Postgres => "ARDOISE_DB_DRIVER",
        protocol::Dialect::Sqlite => "ARDOISE_DB_DRIVER_SQLITE",
        protocol::Dialect::Mysql => "ARDOISE_DB_DRIVER_MYSQL",
        protocol::Dialect::Duckdb => "ARDOISE_DB_DRIVER_DUCKDB",
    };
    if let Some(path) = std::env::var_os(variable) {
        found.push(PathBuf::from(path));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        found.push(dir.join(dialect.driver_name()));
    }
    found
}

type DriverStamp = (u64, Option<std::time::SystemTime>);

/// The drivers whose protocol was checked, with the size and date they had.
fn verified_drivers() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, DriverStamp>>
{
    static VERIFIED: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, DriverStamp>>,
    > = std::sync::LazyLock::new(Default::default);
    &VERIFIED
}

/// The same for the driver of a system.
pub async fn find_driver_for(dialect: protocol::Dialect, picked: &str) -> Option<PathBuf> {
    for path in driver_candidates(picked, dialect) {
        if !path.is_file() {
            continue;
        }
        // A binary already asked for its protocol (and not replaced since)
        // is not run again for every page, sort or refresh.
        let stamp = std::fs::metadata(&path)
            .ok()
            .map(|m| (m.len(), m.modified().ok()));
        if let Some(stamp) = stamp {
            if verified_drivers()
                .lock()
                .is_ok_and(|v| v.get(&path) == Some(&stamp))
            {
                return Some(path);
            }
        }
        let answer = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::process::Command::new(&path)
                .arg("--protocol")
                .kill_on_drop(true)
                .output(),
        )
        .await;
        if let Ok(Ok(out)) = answer {
            let said = String::from_utf8_lossy(&out.stdout);
            if said.trim().parse::<u32>() == Ok(DRIVER_PROTOCOL) {
                if let (Some(stamp), Ok(mut v)) = (stamp, verified_drivers().lock()) {
                    v.insert(path.clone(), stamp);
                }
                return Some(path);
            }
        }
    }
    None
}

pub async fn probe_driver_of(dialect: protocol::Dialect, picked: String) -> Driver {
    if find_driver_for(dialect, &picked).await.is_some() {
        Driver::Ready
    } else {
        Driver::Missing
    }
}

/// What a call to the driver gave, and the commands it ran (for the log,
/// whether it went well or not).
#[derive(Debug, Clone)]
pub struct Done<T> {
    pub result: Result<T, String>,
    pub executed: Vec<Executed>,
}

impl<T> Done<T> {
    /// A value, without anything run (for what is made by hand).
    #[cfg(test)]
    pub fn ok(value: T) -> Self {
        Done {
            result: Ok(value),
            executed: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn err(error: impl Into<String>) -> Self {
        Done::failed(error.into())
    }

    pub fn failed(error: String) -> Self {
        Done {
            result: Err(error),
            executed: Vec::new(),
        }
    }

    /// The same, with its value made into another.
    fn map<U>(self, f: impl FnOnce(T) -> Result<U, String>) -> Done<U> {
        Done {
            result: self.result.and_then(f),
            executed: self.executed,
        }
    }
}

/// One operation of the driver: the request on its standard input, its
/// answer on its standard output.
async fn call(picked: String, request: protocol::Request) -> Done<serde_json::Value> {
    call_with(None, picked, request).await
}

/// The one session of a DuckDB file. DuckDB lets a single process open a
/// file: the tree, the tables, the console and what is asked once all go
/// through this session, one request after the other.
fn duckdb_session(path: &str) -> Live {
    static SESSIONS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Live>>> =
        std::sync::OnceLock::new();
    SESSIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(path.trim().to_string())
        .or_default()
        .clone()
}

/// The same, in the session that stays when there is one (see `Live`).
async fn call_with(
    live: Option<Live>,
    picked: String,
    request: protocol::Request,
) -> Done<serde_json::Value> {
    let live = if request.target.dialect == protocol::Dialect::Duckdb {
        Some(duckdb_session(&request.target.database))
    } else {
        live
    };
    let result = match live {
        Some(live) => call_live(live, picked, request).await,
        None => call_inner(picked, request).await,
    };
    match result {
        Ok(done) => done,
        Err(error) => Done::failed(error),
    }
}

/// How long a request may take before the app gives up on the driver.
fn wait_limit(request: &protocol::Request) -> Option<Duration> {
    // What reads or changes data waits as long as the connection allows (the
    // server stops it), the rest does not wait for long.
    match request.op.as_str() {
        "rows" | "count" | "apply" | "export" if request.target.query_timeout == 0 => {
            Some(browse_timeout())
        }
        "query" | "rows" | "count" | "apply" | "export" | "import" | "dump" | "restore" => {
            match request.target.query_timeout {
                0 => None,
                seconds => Some(Duration::from_secs(seconds) + call_timeout()),
            }
        }
        _ => Some(call_timeout()),
    }
}

/// The messages of the drivers said in one piece, and their keys.
const DRIVER_FIXED: &[(&str, &str)] = &[
    ("this data source is read-only", "db.drv_read_only"),
    ("the condition cannot hold a `;`", "db.drv_condition_semicolon"),
    ("this query cannot be counted", "db.drv_not_counted"),
    ("this query cannot be paged", "db.drv_not_paged"),
    ("this query cannot be exported", "db.drv_not_exported"),
    ("this statement gives no rows", "db.drv_no_rows"),
    ("the row cannot be found: the table has no primary key", "db.drv_no_key"),
    ("the row cannot be found: it has no place to be found by", "db.drv_no_place"),
    ("the row cannot be found: the table has no usable primary key", "db.drv_no_usable_key"),
    ("a new row has no key", "db.drv_new_row_no_key"),
    ("nothing to change", "db.drv_nothing_to_change"),
    ("no file to write", "db.drv_no_file_to_write"),
    ("nothing to back up", "db.drv_nothing_to_back_up"),
    ("no file to read", "db.drv_no_file_to_read"),
    ("nothing to import", "db.drv_nothing_to_import"),
    ("no column to fill", "db.drv_no_column_to_fill"),
    ("only the rows of a table can be changed", "db.drv_only_tables"),
    ("roles are not available for this kind of data source", "db.drv_no_roles"),
    ("sessions are not available for this kind of data source", "db.drv_no_sessions"),
    ("health is not available for this kind of data source", "db.drv_no_health"),
    ("no file: give the path of the SQLite database", "db.drv_no_sqlite_file"),
    ("no file: give the path of the DuckDB database", "db.drv_no_duckdb_file"),
    ("the query was stopped: it ran past the time limit", "db.drv_time_limit"),
    ("the session was lost while a transaction was open: the transaction is rolled back by the server; run it again", "db.drv_session_lost"),
    ("the connection to the server was lost: its open transaction was rolled back", "db.drv_connection_lost"),
    ("SSH: the tunnel stopped as it came up", "db.drv_ssh_stopped"),
    ("SSH: the tunnel did not come up in time", "db.drv_ssh_timeout"),
    ("SSH: no host", "db.drv_ssh_no_host"),
    ("no host", "db.drv_no_host"),
    ("~/.pgpass is for PostgreSQL", "db.drv_pgpass"),
    ("unknown error", "db.drv_unknown"),
    (
        "a transaction of the console is open on this database: commit or roll it back first",
        "db.drv_console_transaction",
    ),
];

/// The messages the drivers write themselves (not those of the servers), in
/// the language of the app. What is not known is left as it is.
pub fn driver_words(message: &str) -> String {
    if let Some((_, key)) = DRIVER_FIXED.iter().find(|(text, _)| *text == message) {
        return t!(*key).to_string();
    }
    // `change 2: …`, `statement 3: …`: the number, then what was said.
    for (word, key) in [
        ("change ", "db.drv_change"),
        ("statement ", "db.drv_statement"),
    ] {
        if let Some((n, rest)) = message
            .strip_prefix(word)
            .and_then(|rest| rest.split_once(": "))
            .filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        {
            return t!(key, n = n, message = driver_words(rest)).to_string();
        }
    }
    if let Some(n) = message
        .strip_suffix(" rows touched instead of 1 (the row was changed or removed by someone else)")
    {
        return t!("db.drv_touched", n = n).to_string();
    }
    if let Some(path) = message.strip_suffix(": no such file") {
        return t!("db.drv_no_such_file", path = path).to_string();
    }
    if let Some(table) = message.strip_suffix(": no such table") {
        return t!("db.drv_no_such_table", table = table).to_string();
    }
    if let Some(name) = message.strip_prefix("no column ") {
        return t!("db.drv_no_column", name = name).to_string();
    }
    message.to_string()
}

/// What the driver answered, as a `Done`.
fn read_answer(out: &str) -> Result<Done<serde_json::Value>, String> {
    let answer: serde_json::Value =
        serde_json::from_str(out.trim()).map_err(|_| t!("db.err_driver_answer").to_string())?;
    let executed: Vec<Executed> =
        serde_json::from_value(answer["executed"].clone()).unwrap_or_default();
    let result = if answer["ok"].as_bool() == Some(true) {
        Ok(answer)
    } else {
        Err(driver_words(
            answer["error"].as_str().unwrap_or("unknown error"),
        ))
    };
    Ok(Done { result, executed })
}

async fn call_inner(
    picked: String,
    request: protocol::Request,
) -> Result<Done<serde_json::Value>, String> {
    let path = find_driver_for(request.target.dialect, &picked)
        .await
        .ok_or_else(|| {
            t!(
                "db.err_driver_missing",
                system = request.target.dialect.label()
            )
            .to_string()
        })?;
    let mut child = tokio::process::Command::new(path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let body = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    let work = async {
        stdin.write_all(&body).await.map_err(|e| e.to_string())?;
        drop(stdin);
        let mut out = String::new();
        (&mut stdout)
            .take(MAX_ANSWER + 1)
            .read_to_string(&mut out)
            .await
            .map_err(|e| e.to_string())?;
        if out.len() as u64 > MAX_ANSWER {
            return Err(t!("db.err_answer_too_large").to_string());
        }
        Ok::<String, String>(out)
    };
    let out = match wait_limit(&request) {
        Some(limit) => tokio::time::timeout(limit, work)
            .await
            .map_err(|_| t!("db.err_timeout").to_string())??,
        None => work.await?,
    };
    read_answer(&out)
}

/// A driver process that stays, with the connection it holds: a transaction
/// that was begun, temporary tables and `SET`s last from one request to the
/// next, as in a console of a JetBrains IDE. One per data source, for the
/// console and the result tabs it opened.
struct LiveProcess {
    _child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::BufReader<tokio::process::ChildStdout>,
}

#[derive(Clone, Default)]
pub struct Live(
    std::sync::Arc<tokio::sync::Mutex<Option<LiveProcess>>>,
    /// The backend of the server the session is (0: not known yet).
    std::sync::Arc<std::sync::atomic::AtomicI64>,
    /// A request is on its way (or was dropped on the way: the answer that
    /// is still to come would be taken for the next one's).
    std::sync::Arc<std::sync::atomic::AtomicBool>,
);

impl Live {
    pub fn pid(&self) -> i64 {
        self.1.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Live")
    }
}

async fn call_live(
    live: Live,
    picked: String,
    request: protocol::Request,
) -> Result<Done<serde_json::Value>, String> {
    use tokio::io::AsyncBufReadExt;
    let path = find_driver_for(request.target.dialect, &picked)
        .await
        .ok_or_else(|| {
            t!(
                "db.err_driver_missing",
                system = request.target.dialect.label()
            )
            .to_string()
        })?;
    let pid_cell = live.1.clone();
    // Waiting for the session (a console that holds it) counts too.
    let mut guard = match wait_limit(&request) {
        Some(limit) => tokio::time::timeout(limit, live.0.lock())
            .await
            .map_err(|_| t!("db.err_timeout").to_string())?,
        None => live.0.lock().await,
    };
    // The call before this one was stopped (its task dropped) before the
    // answer was read: the process would answer it first. It is left.
    if live.2.swap(true, std::sync::atomic::Ordering::SeqCst) {
        *guard = None;
        pid_cell.store(0, std::sync::atomic::Ordering::Relaxed);
    }
    let done_flag = live.2.clone();
    let mut line = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    line.push(b'\n');
    let work = async {
        if guard.is_none() {
            let mut child = tokio::process::Command::new(path)
                .arg("--serve")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| e.to_string())?;
            let stdin = child.stdin.take().ok_or("no stdin")?;
            let stdout = child.stdout.take().ok_or("no stdout")?;
            *guard = Some(LiveProcess {
                _child: child,
                stdin,
                stdout: tokio::io::BufReader::new(stdout),
            });
        }
        let process = guard.as_mut().ok_or("no driver")?;
        process
            .stdin
            .write_all(&line)
            .await
            .map_err(|e| e.to_string())?;
        process.stdin.flush().await.map_err(|e| e.to_string())?;
        // A line that says which backend the session is comes first when the
        // connection was just made; the answer is the line with `ok` in it.
        loop {
            let mut out = String::new();
            let read = (&mut process.stdout)
                .take(MAX_ANSWER + 1)
                .read_line(&mut out)
                .await
                .map_err(|e| e.to_string())?;
            if read == 0 {
                return Err(t!("db.err_driver_answer").to_string());
            }
            if read as u64 > MAX_ANSWER {
                return Err(t!("db.err_answer_too_large").to_string());
            }
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(out.trim()) {
                if value.get("ok").is_none() {
                    if let Some(pid) = value["backend_pid"].as_i64() {
                        pid_cell.store(pid, std::sync::atomic::Ordering::Relaxed);
                    }
                    continue;
                }
            }
            return Ok::<String, String>(out);
        }
    };
    let out = match wait_limit(&request) {
        Some(limit) => tokio::time::timeout(limit, work)
            .await
            .map_err(|_| t!("db.err_timeout").to_string()),
        None => Ok(work.await),
    };
    match out {
        Ok(Ok(out)) => {
            done_flag.store(false, std::sync::atomic::Ordering::SeqCst);
            read_answer(&out)
        }
        // The process can't be trusted any more (it may still be at work, or
        // gone): the next request starts another.
        Ok(Err(error)) | Err(error) => {
            *guard = None;
            pid_cell.store(0, std::sync::atomic::Ordering::Relaxed);
            done_flag.store(false, std::sync::atomic::Ordering::SeqCst);
            Err(error)
        }
    }
}

/// What a call needs: the connection's settings with their secrets, the
/// scope of the tree, and where the driver is.
#[derive(Debug, Clone)]
pub struct Params {
    pub target: Target,
    pub scope: Scope,
    pub driver: String,
    /// The session the tables and the tree are read through: connecting (and
    /// the tunnel, and TLS) is paid once, not for every page.
    pub browse: Option<Live>,
}

impl Params {
    fn request(&self, op: &str) -> protocol::Request {
        protocol::Request {
            op: op.to_string(),
            target: self.target.clone(),
            scope: self.scope.clone(),
            ..Default::default()
        }
    }
}

/// Connects and returns the server's version.
pub async fn test(params: Params) -> Done<String> {
    call(params.driver.clone(), params.request("test"))
        .await
        .map(|answer| {
            Ok(answer["version"]
                .as_str()
                .unwrap_or_default()
                .split(" on ")
                .next()
                .unwrap_or_default()
                .to_string())
        })
}

pub async fn tree(params: Params) -> Done<Vec<Database>> {
    call_with(
        params.browse.clone(),
        params.driver.clone(),
        params.request("tree"),
    )
    .await
    .map(|answer| serde_json::from_value(answer["databases"].clone()).map_err(|e| e.to_string()))
}

/// Which rows of a table, and how.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub offset: u64,
    pub limit: u64,
    /// A condition, as it follows `WHERE`.
    pub filter: String,
    /// Columns and whether each is descending.
    pub order: Vec<(String, bool)>,
    /// The rows of a query, in place of a table's.
    pub sql: Option<String>,
}

/// The table a page or a change is about.
#[derive(Debug, Clone)]
pub struct TableRef {
    pub database: String,
    pub schema: String,
    pub table: String,
}

fn table_request(params: &Params, op: &str, table: &TableRef) -> protocol::Request {
    let mut request = params.request(op);
    request.database = table.database.clone();
    request.schema = table.schema.clone();
    request.table = table.table.clone();
    request
}

#[cfg(test)]
pub async fn rows(params: Params, table: TableRef, query: Query) -> Done<Page> {
    rows_with(None, params, table, query).await
}

/// The same, in the session of the console when it is given.
pub async fn rows_with(
    live: Option<Live>,
    params: Params,
    table: TableRef,
    query: Query,
) -> Done<Page> {
    let mut request = table_request(&params, "rows", &table);
    request.limit = query.limit;
    request.offset = query.offset;
    request.filter = query.filter;
    request.sql = query.sql.unwrap_or_default();
    request.order = query
        .order
        .into_iter()
        .map(|(column, desc)| protocol::Sort { column, desc })
        .collect();
    let offset = query.offset;
    call_with(live, params.driver.clone(), request)
        .await
        .map(|answer| {
            let mut page: Page = serde_json::from_value(answer).map_err(|e| e.to_string())?;
            page.offset = offset;
            Ok(page)
        })
}

/// How many rows the table (or the query) has under the filter.
pub async fn count(live: Option<Live>, params: Params, table: TableRef, query: Query) -> Done<u64> {
    let mut request = table_request(&params, "count", &table);
    request.filter = query.filter;
    request.sql = query.sql.unwrap_or_default();
    call_with(
        live.or_else(|| params.browse.clone()),
        params.driver.clone(),
        request,
    )
    .await
    .map(|answer| {
        answer["total"]
            .as_u64()
            .ok_or_else(|| t!("db.err_driver_answer").to_string())
    })
}

/// Makes the changes in the table, all or none; how many rows were touched.
/// The changes of a table's rows, in one transaction. The rows of a result
/// that the console read are changed in the session of the console (with its
/// transaction, its temporary tables), the others in the session of the tree.
pub async fn apply(
    live: Option<Live>,
    params: Params,
    table: TableRef,
    changes: Vec<protocol::Change>,
) -> Done<u64> {
    let mut request = table_request(&params, "apply", &table);
    request.changes = changes;
    call_with(
        live.or_else(|| params.browse.clone()),
        params.driver.clone(),
        request,
    )
    .await
    .map(|answer| Ok(answer["applied"].as_u64().unwrap_or(0)))
}

/// The columns of every table of the database, for the completion.
pub async fn table_columns(params: Params, database: String) -> Done<protocol::Catalog> {
    let mut request = params.request("columns");
    request.database = database;
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| {
            Ok(protocol::Catalog {
                columns: serde_json::from_value(answer["columns"].clone())
                    .map_err(|e| e.to_string())?,
                foreign_keys: serde_json::from_value(answer["foreign_keys"].clone())
                    .unwrap_or_default(),
            })
        })
}

/// Writes a backup of the database, a schema or a table (with `pg_dump`): how
/// big the file is, as a person reads it.
pub async fn backup(
    params: Params,
    database: String,
    schema: String,
    table: String,
    path: String,
    spec: protocol::ToolSpec,
) -> Done<String> {
    let mut request = params.request("dump");
    request.database = database;
    request.schema = schema;
    request.table = table;
    request.path = path;
    request.tool = Some(spec);
    call_with(None, params.driver.clone(), request)
        .await
        .map(|answer| Ok(human_size(answer["size"].as_u64().unwrap_or(0) as i64)))
}

/// Puts a backup file into a database (with `pg_restore`, or `psql` for SQL):
/// the kind of file it was.
pub async fn restore_backup(
    params: Params,
    database: String,
    path: String,
    spec: protocol::ToolSpec,
) -> Done<String> {
    let mut request = params.request("restore");
    request.database = database;
    request.path = path;
    request.tool = Some(spec);
    call_with(None, params.driver.clone(), request)
        .await
        .map(|answer| Ok(restore_said(&answer)))
}

/// A count in words, its `_one` text for 1 ("1 ligne", not "1 lignes").
pub fn counted(key: &str, n: impl std::fmt::Display) -> String {
    let n = n.to_string();
    if n == "1" {
        let one = format!("{key}_one");
        t!(one.as_str(), n = n).to_string()
    } else {
        t!(key, n = n).to_string()
    }
}

/// What a restore says it did: the statements run (the drivers of the
/// plugin), or the kind of file its tool read (pg_restore, psql).
fn restore_said(answer: &serde_json::Value) -> String {
    match answer["statements"].as_u64() {
        Some(count) => counted("db.restore_done_statements", count),
        None => t!(
            "db.restore_done",
            kind = answer["kind"].as_str().unwrap_or_default()
        )
        .to_string(),
    }
}

/// What a copy of a table did, with what each of the two sources was asked.
#[derive(Debug, Clone)]
pub struct Copied {
    /// How many rows were loaded (none when only the structure is copied).
    pub result: Result<u64, String>,
    pub source_log: Vec<protocol::Executed>,
    pub dest_log: Vec<protocol::Executed>,
}

/// Copies a table to another data source (or another database of the same):
/// the table first, then, if asked, its rows through a file.
pub async fn copy_table(
    source: Params,
    dest: Params,
    from: TableRef,
    to: TableRef,
    with_data: bool,
) -> Copied {
    let mut source_log = Vec::new();
    let mut dest_log = Vec::new();
    let result = async {
        let read = structure(source.clone(), from.clone()).await;
        source_log.extend(read.executed);
        let shape = read.result?;
        let (from_dialect, to_dialect) = (source.target.dialect, dest.target.dialect);
        let made = run_transaction(
            dest.clone(),
            to.database.clone(),
            ddl::copy_statements(from_dialect, to_dialect, &to.schema, &to.table, &shape),
        )
        .await;
        dest_log.extend(made.executed);
        if let Some((_, error)) = made.result?.failed {
            return Err(error);
        }
        if !with_data {
            return Ok(0);
        }
        let made_shape = if from_dialect == protocol::Dialect::Postgres
            && to_dialect == protocol::Dialect::Postgres
        {
            shape.clone()
        } else {
            ddl::ported(from_dialect, to_dialect, &shape)
        };
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        // In JSON, a NULL is not an empty text.
        let file = dir.path().join("rows.json").to_string_lossy().to_string();
        let out = export(
            None,
            source.clone(),
            from.clone(),
            Query::default(),
            file.clone(),
            "json",
        )
        .await;
        source_log.extend(out.executed);
        out.result?;
        let spec = protocol::ImportSpec {
            format: "json".into(),
            delimiter: ",".into(),
            header: true,
            file_columns: shape.columns.len(),
            empty_null: false,
            // The copy of a table was written by this program.
            encoding: "UTF-8".into(),
            // The values as the columns that receive them are typed; a
            // column computed by PostgreSQL is computed again there.
            mapping: made_shape
                .columns
                .iter()
                .enumerate()
                .filter(|(_, c)| !c.generated)
                .map(|(index, c)| protocol::ImportColumn {
                    index,
                    key: c.name.clone(),
                    column: c.name.clone(),
                    kind: c.kind.clone(),
                })
                .collect(),
        };
        let loaded = import_file(dest.clone(), to.clone(), file, spec).await;
        dest_log.extend(loaded.executed);
        let rows = loaded
            .result
            .map_err(|e| format!("{} {e}", t!("db.copy_data_failed")))?;
        // The numbers of PostgreSQL go on after the rows; the other systems
        // go on by themselves.
        let restart = if to_dialect == protocol::Dialect::Postgres {
            ddl::restart_sequences(&to.schema, &to.table, &made_shape)
        } else {
            Vec::new()
        };
        if !restart.is_empty() {
            let put = run_statements_in(dest.clone(), to.database.clone(), restart).await;
            dest_log.extend(put.executed);
        }
        Ok(rows)
    }
    .await;
    Copied {
        result,
        source_log,
        dest_log,
    }
}

/// The options of a backup or a restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupFlag {
    /// A SQL file, not the compressed format of `pg_restore`.
    Plain,
    SchemaOnly,
    DataOnly,
    NoOwner,
    NoPrivileges,
    Clean,
    SingleTransaction,
}

/// The window that backs a database up, or puts a backup back.
#[derive(Debug, Clone)]
pub struct Backup {
    pub conn: u64,
    /// The system of the source: only PostgreSQL has the choice of formats.
    pub dialect: protocol::Dialect,
    pub database: String,
    /// What is backed up: all the database, a schema, or a table.
    pub schema: String,
    pub table: String,
    pub restore: bool,
    pub spec: protocol::ToolSpec,
    pub path: Option<PathBuf>,
    /// The file to restore is SQL: it is run as it is, nothing is dropped
    /// first unless it says so.
    pub sql_file: bool,
    pub running: bool,
    pub error: Option<String>,
    /// What it said when it went well.
    pub done: Option<String>,
}

/// The window that copies a table to another data source.
#[derive(Debug, Clone)]
pub struct CopyTable {
    pub from: TableKey,
    /// Where it goes: the data source, the database (empty: the data
    /// source's own), the schema, the name.
    pub dest: Option<u64>,
    pub database: String,
    pub schema: String,
    pub name: String,
    pub with_data: bool,
    pub running: bool,
    pub error: Option<String>,
    /// How many rows were copied, once it is done.
    pub copied: Option<u64>,
}

/// Puts the rows of a CSV or JSON file into a table, all or none; how many.
pub async fn import_file(
    params: Params,
    table: TableRef,
    path: String,
    spec: protocol::ImportSpec,
) -> Done<u64> {
    let mut request = table_request(&params, "import", &table);
    request.path = path;
    request.import = Some(spec);
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| Ok(answer["imported"].as_u64().unwrap_or(0)))
}

/// How a database is doing: sizes, what waits to be cleaned, unused indexes.
pub async fn health(params: Params, database: String) -> Done<protocol::Health> {
    let mut request = params.request("health");
    request.database = database;
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| serde_json::from_value(answer["health"].clone()).map_err(|e| e.to_string()))
}

/// The roles of the server and what they may do.
pub async fn roles(params: Params, database: String) -> Done<Vec<protocol::RoleInfo>> {
    let mut request = params.request("roles");
    request.database = database;
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| serde_json::from_value(answer["roles"].clone()).map_err(|e| e.to_string()))
}

/// The sessions of the server and what they run.
pub async fn sessions(params: Params, database: String) -> Done<Vec<protocol::SessionInfo>> {
    let mut request = params.request("sessions");
    request.database = database;
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| serde_json::from_value(answer["sessions"].clone()).map_err(|e| e.to_string()))
}

/// The columns of a table that take their values from a list.
pub async fn table_choices(params: Params, table: TableRef) -> Done<Vec<protocol::Choices>> {
    let request = table_request(&params, "choices", &table);
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| serde_json::from_value(answer["choices"].clone()).map_err(|e| e.to_string()))
}

/// What running statements gave: a result for each that went well, and the
/// one that failed, if one did (the ones after it did not run).
#[derive(Debug, Clone)]
pub struct Ran {
    pub results: Vec<QueryResult>,
    pub failed: Option<(usize, String)>,
    /// Where the failed statement went wrong: a character, from 1.
    pub position: Option<usize>,
    /// A transaction is open on the session when the statements ended.
    pub in_transaction: bool,
}

/// What a table is made of.
pub async fn structure(params: Params, table: TableRef) -> Done<protocol::Structure> {
    let request = table_request(&params, "structure", &table);
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| {
            serde_json::from_value(answer["structure"].clone()).map_err(|e| e.to_string())
        })
}

/// Stops the statement a session is running, on the server. It is asked from
/// another connection: a server before PostgreSQL 14 does not notice that the
/// client went away.
pub async fn cancel(params: Params, pid: i64) -> Done<bool> {
    let mut request = params.request("cancel");
    request.pid = pid;
    call(params.driver.clone(), request)
        .await
        .map(|answer| Ok(answer["stopped"].as_bool().unwrap_or(false)))
}

/// The SQL of a function or a procedure.
pub async fn function_definition(
    params: Params,
    database: String,
    schema: String,
    name: String,
    args: String,
) -> Done<String> {
    let mut request = params.request("definition");
    request.database = database;
    request.schema = schema;
    request.table = name;
    request.sql = args;
    request.object = "function".to_string();
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| {
            Ok(answer["definition"]
                .as_str()
                .unwrap_or_default()
                .to_string())
        })
}

/// The SQL that makes a view or a materialized view.
pub async fn definition(params: Params, table: TableRef, kind: Kind) -> Done<String> {
    let mut request = table_request(&params, "definition", &table);
    request.object = match kind {
        Kind::Matview => "matview",
        Kind::Table => "table",
        _ => "view",
    }
    .to_string();
    call_with(params.browse.clone(), params.driver.clone(), request)
        .await
        .map(|answer| {
            Ok(answer["definition"]
                .as_str()
                .unwrap_or_default()
                .to_string())
        })
}

/// Runs statements one after the other in one session.
#[cfg(test)]
pub async fn run_statements(params: Params, statements: Vec<String>) -> Done<Ran> {
    run_statements_in(params, String::new(), statements).await
}

/// The same, in a database of the server (the connection's own when empty).
pub async fn run_statements_in(
    params: Params,
    database: String,
    statements: Vec<String>,
) -> Done<Ran> {
    run_with(None, params, database, statements, false).await
}

/// Runs statements as one transaction: if one fails, none is made.
pub async fn run_transaction(
    params: Params,
    database: String,
    statements: Vec<String>,
) -> Done<Ran> {
    run_with(None, params, database, statements, true).await
}

/// Runs statements in the session that stays, if one is given: what an
/// earlier run left (a transaction, a temporary table) is still there.
pub async fn run_with(
    live: Option<Live>,
    params: Params,
    database: String,
    statements: Vec<String>,
    transaction: bool,
) -> Done<Ran> {
    let mut request = params.request("query");
    request.database = database;
    request.statements = statements;
    request.transaction = transaction;
    call_with(live, params.driver.clone(), request)
        .await
        .map(|answer| {
            let results: Vec<QueryResult> =
                serde_json::from_value(answer["results"].clone()).map_err(|e| e.to_string())?;
            let failed = answer["failed"].as_object().map(|f| {
                (
                    f["index"].as_u64().unwrap_or(0) as usize,
                    driver_words(f["error"].as_str().unwrap_or("")),
                )
            });
            let position = answer["failed"]["position"].as_u64().map(|p| p as usize);
            Ok(Ran {
                results,
                failed,
                position,
                in_transaction: answer["in_transaction"].as_bool().unwrap_or(false),
            })
        })
}

/// Writes all the rows of a table (with its filter and sort) or of a query to
/// a file; how many there were (CSV counts none).
pub async fn export(
    live: Option<Live>,
    params: Params,
    table: TableRef,
    query: Query,
    path: String,
    format: &str,
) -> Done<String> {
    let mut request = table_request(&params, "export", &table);
    request.filter = query.filter;
    request.sql = query.sql.unwrap_or_default();
    request.order = query
        .order
        .into_iter()
        .map(|(column, desc)| protocol::Sort { column, desc })
        .collect();
    request.path = path;
    request.format = format.to_string();
    call_with(live, params.driver.clone(), request)
        .await
        .map(|answer| Ok(answer["path"].as_str().unwrap_or_default().to_string()))
}

/// Writes the rows as `sql` (INSERT statements), `md` (a Markdown table) or
/// `xlsx` (an Excel sheet): the driver writes a CSV, which is read and
/// written again in the format.
pub async fn export_converted(
    live: Option<Live>,
    params: Params,
    table: TableRef,
    query: Query,
    path: String,
    format: &str,
) -> Done<String> {
    let scratch = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(e) => {
            return Done {
                result: Err(e.to_string()),
                executed: Vec::new(),
            }
        }
    };
    let temp = scratch.path().join("export.csv");
    let dialect = params.target.dialect;
    let name = if query.sql.is_some() || table.table.is_empty() {
        "result".to_string()
    } else {
        format!(
            "{}.{}",
            protocol::quote_ident_in(dialect, &table.schema),
            protocol::quote_ident_in(dialect, &table.table)
        )
    };
    let mut done = export(
        live,
        params,
        table,
        query,
        temp.to_string_lossy().into_owned(),
        "csv",
    )
    .await;
    if done.result.is_ok() {
        let format = format.to_string();
        let target = path.clone();
        let source = temp.clone();
        let converted = tokio::task::spawn_blocking(move || -> Result<String, String> {
            let fail = |e: std::io::Error| format!("{target}: {e}");
            if format == "xlsx" {
                let text = std::fs::read_to_string(&source).map_err(|e| e.to_string())?;
                let rows = convert::parse_csv(&text);
                return convert::write_xlsx(Path::new(&target), &rows).map(|_| target);
            }
            if !matches!(format.as_str(), "sql" | "md") {
                return Err(format!("no format {format}"));
            }
            // The others are read and written a record at a time.
            let input = std::fs::File::open(&source).map_err(|e| e.to_string())?;
            let mut records = convert::csv_records(std::io::BufReader::new(input));
            let mut out = std::io::BufWriter::new(std::fs::File::create(&target).map_err(fail)?);
            match format.as_str() {
                "sql" => convert::write_inserts(&mut out, &name, &mut records, dialect),
                "md" => convert::write_markdown(&mut out, &mut records),
                _ => Ok(()),
            }
            .and_then(|_| std::io::Write::flush(&mut out))
            .map(|_| target.clone())
            .map_err(fail)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        done.result = converted;
    }
    drop(scratch);
    done
}

/// The rows a statement gave, as a page; its place is the first one.
pub fn result_page(result: &QueryResult) -> Page {
    Page {
        columns: result
            .columns
            .iter()
            .map(|name| protocol::Column {
                name: name.clone(),
                kind: String::new(),
                nullable: true,
            })
            .collect(),
        rows: result.rows.clone(),
        has_more: result.truncated,
        primary_key: Vec::new(),
        ctids: Vec::new(),
        truncated: Vec::new(),
        editable: false,
        source: None,
        offset: 0,
    }
}

// -------------------------------------------------------------------- tree

#[derive(Debug, Clone, PartialEq)]
pub enum Tree {
    Loading,
    Loaded(Vec<Database>),
    Failed(String),
}

// ------------------------------------------------------------------- pages

/// A table opened in a tab.
#[derive(Debug, Clone)]
pub struct TableTab {
    pub conn: u64,
    /// The SQL of the connection: its quotes, its text search.
    pub dialect: protocol::Dialect,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub page: Option<Page>,
    pub loading: bool,
    /// Stops the page being read.
    pub stop: Option<crate::task::Handle>,
    /// The number of the last loading asked for: only its answer counts.
    pub load_no: u64,
    pub error: Option<String>,
    /// What the grid shows: the offset and the height of its viewport.
    pub scroll: (f32, f32),
    /// The width of each column, worked out when a page arrives.
    pub widths: Vec<f32>,
    /// What is typed in the WHERE field, and what was applied of it.
    pub filter_text: String,
    pub filter: String,
    /// What is typed in the search field and under the columns, and what was
    /// applied of it.
    pub search_text: String,
    pub search: String,
    pub column_text: std::collections::BTreeMap<String, String>,
    pub column_filters: std::collections::BTreeMap<String, String>,
    /// The columns that are not shown (by name).
    pub hidden: std::collections::BTreeSet<String>,
    /// The fields under the column names are shown.
    pub show_filters: bool,
    /// The row shown as a form, if one is.
    pub form: Option<usize>,
    /// The columns that take their values from a list (read when the form
    /// opens first).
    pub choices: Option<Vec<protocol::Choices>>,
    /// The sort that was applied: columns, and whether each is descending.
    pub order: Vec<(String, bool)>,
    pub page_size: u64,
    /// The edits and deletions that wait for Commit.
    pub pending: Pending,
    /// The cell being typed in, and the date picker, if any.
    pub editing: Option<Editing>,
    pub picker: Option<Picker>,
    /// What the last action said (a failure of the commit, mostly).
    pub notice: Option<String>,
    /// What the last action did as asked (an export: where it went).
    pub done: Option<String>,
    pub committing: bool,
    /// The SQL of what is pending is on show.
    pub preview: bool,
    /// The cell that has the focus, by row of the page and column.
    pub selected: Option<(usize, usize)>,
    /// Where a block of cells started, when more than one is selected: the
    /// block runs from here to `selected`.
    pub anchor: Option<(usize, usize)>,
    /// The SQL of a result tab: it shows what a query gave, not a table.
    pub query: Option<String>,
    /// What a result tab is called; a table tab when its name is not
    /// enough (another of that name is open).
    pub title: String,
    /// The query can be sorted, filtered and paged (it only reads).
    pub paged: bool,
    /// The widths the user gave to columns, by name: kept when a page comes.
    pub custom_widths: HashMap<String, f32>,
    /// The number of rows under a filter (counted when asked for).
    pub total: Option<(String, u64)>,
    /// What the table is made of, once read: for the links of its rows.
    pub structure: Option<protocol::Structure>,
    /// The tab shows a query of the console: its rows are asked for in the
    /// session of the console, which may hold what the query needs.
    pub live: bool,
}

impl TableTab {
    pub fn new(conn: u64, database: String, schema: String, table: String, page_size: u64) -> Self {
        TableTab {
            conn,
            dialect: protocol::Dialect::default(),
            database,
            schema,
            table,
            page: None,
            loading: true,
            stop: None,
            load_no: 0,
            error: None,
            scroll: (0.0, 900.0),
            widths: Vec::new(),
            custom_widths: HashMap::new(),
            total: None,
            structure: None,
            filter_text: String::new(),
            filter: String::new(),
            search_text: String::new(),
            search: String::new(),
            column_text: Default::default(),
            column_filters: Default::default(),
            hidden: Default::default(),
            show_filters: false,
            form: None,
            choices: None,
            order: Vec::new(),
            page_size,
            pending: Pending::default(),
            editing: None,
            picker: None,
            notice: None,
            done: None,
            committing: false,
            preview: false,
            selected: None,
            anchor: None,
            query: None,
            title: String::new(),
            paged: false,
            live: false,
        }
    }

    /// The table that rows are read from and changed in: the one a query
    /// comes from, if it does from one.
    pub fn table_ref(&self) -> TableRef {
        match self.page.as_ref().and_then(|p| p.source.as_ref()) {
            Some(source) => TableRef {
                database: self.database.clone(),
                schema: source.schema.clone(),
                table: source.table.clone(),
            },
            None => TableRef {
                database: self.database.clone(),
                schema: self.schema.clone(),
                table: self.table.clone(),
            },
        }
    }

    /// A tab of a query that gave all it has, with no sort, filter or page.
    /// The columns shown (those not hidden), by their place in the page.
    pub fn shown_columns(&self) -> Vec<usize> {
        let Some(page) = &self.page else {
            return Vec::new();
        };
        page.columns
            .iter()
            .enumerate()
            .filter(|(_, c)| !self.hidden.contains(&c.name))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn is_static_result(&self) -> bool {
        self.query.is_some() && !self.paged
    }

    /// What the rows are kept by: the WHERE typed, the search and the filters
    /// of the columns, all of them at once.
    pub fn where_clause(&self) -> String {
        let columns: Vec<&str> = self
            .page
            .as_ref()
            .map(|p| p.columns.iter().map(|c| c.name.as_str()).collect())
            .unwrap_or_default();
        let mut parts: Vec<String> = Vec::new();
        if !self.filter.trim().is_empty() {
            parts.push(format!("({})", self.filter.trim()));
        }
        if let Some(search) = protocol::search_condition(self.dialect, &columns, &self.search) {
            parts.push(format!("({search})"));
        }
        for (column, text) in &self.column_filters {
            // Under a date, `> 1990` is a year.
            let dated = self.page.as_ref().is_some_and(|p| {
                p.columns.iter().any(|c| {
                    c.name == *column
                        && grid::PickKind::of(&c.kind).is_some_and(|k| k != grid::PickKind::Time)
                })
            });
            let year = dated
                .then(|| protocol::year_condition(self.dialect, column, text))
                .flatten();
            if let Some(condition) =
                year.or_else(|| protocol::column_condition(self.dialect, column, text))
            {
                parts.push(format!("({condition})"));
            }
        }
        // One condition alone is sent as it was written.
        if parts.len() == 1 && self.search.trim().is_empty() && self.column_filters.is_empty() {
            return self.filter.trim().to_string();
        }
        parts.join(" AND ")
    }

    /// Something is kept by: the typed condition, a search or a column.
    pub fn is_filtered(&self) -> bool {
        !self.filter.is_empty()
            || !self.filter_text.is_empty()
            || !self.search_text.is_empty()
            || self.column_text.values().any(|t| !t.is_empty())
    }

    /// The query that gives the page at `offset`.
    pub fn query(&self, offset: u64) -> Query {
        Query {
            offset,
            limit: self.page_size,
            filter: self.where_clause(),
            order: self.order.clone(),
            sql: self.query.clone().filter(|_| self.paged),
        }
    }

    /// Whether rows can be changed here.
    pub fn editable(&self) -> bool {
        self.page.as_ref().is_some_and(|p| p.editable)
    }

    /// The new order after a click on a column: ascending, descending, none.
    pub fn sorted_by(&self, column: &str, add: bool) -> Vec<(String, bool)> {
        if add {
            // Stacked: this column is added, turned over, then taken out.
            let mut order = self.order.clone();
            match order.iter().position(|(name, _)| name == column) {
                Some(at) if !order[at].1 => order[at].1 = true,
                Some(at) => {
                    order.remove(at);
                }
                None => order.push((column.to_string(), false)),
            }
            return order;
        }
        match self.order.first() {
            Some((name, false)) if name == column && self.order.len() == 1 => {
                vec![(column.to_string(), true)]
            }
            Some((name, true)) if name == column && self.order.len() == 1 => Vec::new(),
            _ => vec![(column.to_string(), false)],
        }
    }

    /// The offset of the page that is shown (0 before any arrived).
    pub fn offset(&self) -> u64 {
        self.page.as_ref().map_or(0, |p| p.offset)
    }

    pub fn set_page(&mut self, page: Page) {
        self.widths = page
            .columns
            .iter()
            .enumerate()
            .map(|(i, column)| {
                // The title shows the name and the type side by side: both
                // count, with the room around them and the sort arrow.
                let kind = column.kind.chars().count() as f32;
                let title = column.name.chars().count() as f32 * 7.6
                    + if kind > 0.0 { 6.0 + kind * 7.0 } else { 0.0 }
                    + 40.0;
                // 7.4 px a character of a value, from the longest of the
                // first rows.
                let longest = page
                    .rows
                    .iter()
                    .take(200)
                    .filter_map(|row| row[i].as_deref())
                    .map(|v| v.chars().take(60).count())
                    .max()
                    .unwrap_or(0);
                let value = longest as f32 * 7.4 + 24.0;
                let worked = title.max(value).clamp(80.0, 420.0);
                self.custom_widths
                    .get(&column.name)
                    .copied()
                    .unwrap_or(worked)
            })
            .collect();
        self.page = Some(page);
        self.loading = false;
        self.error = None;
        self.scroll.0 = 0.0;
        self.pending = Pending::default();
        self.editing = None;
        self.picker = None;
        self.selected = None;
        self.anchor = None;
        self.form = None;
    }

    /// The block of cells that is selected, when it is more than one.
    pub fn block(&self) -> Option<((usize, usize), (usize, usize))> {
        let (anchor, head) = (self.anchor?, self.selected?);
        (anchor != head).then(|| grid::block(anchor, head))
    }
}

// ------------------------------------------------------------------ dialog

/// The form to add or change a connection: a copy of it that is only kept
/// when the user says OK.
pub struct Dialog {
    pub editing: Option<u64>,
    pub tab: DialogTab,
    pub draft: Connection,
    /// The port as typed, until it is a number.
    pub port: String,
    pub ssh_port: String,
    pub password: String,
    pub script: text_editor::Content,
    /// The password was asked for: this connection has none to use yet.
    pub needs_password: bool,
    pub test: TestState,
    /// The driver file, as typed.
    pub driver_file: String,
    /// The first click on Delete was made: the next one deletes.
    pub confirm_delete: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TestState {
    Idle,
    Running,
    Ok(String),
    Failed(String),
}

impl Dialog {
    pub fn new() -> Self {
        Dialog::from(Connection::default(), String::new(), String::new())
    }

    fn from(draft: Connection, password: String, driver_file: String) -> Self {
        Dialog {
            editing: None,
            tab: DialogTab::General,
            port: draft.port.to_string(),
            ssh_port: draft.ssh.port.to_string(),
            script: text_editor::Content::with_text(&draft.startup_script),
            draft,
            password,
            needs_password: false,
            test: TestState::Idle,
            driver_file,
            confirm_delete: false,
        }
    }

    pub fn edit(connection: &Connection, password: String, driver_file: String) -> Self {
        let mut dialog = Dialog::from(connection.clone(), password, driver_file);
        dialog.editing = Some(connection.id);
        dialog
    }

    /// What a URL says goes into the form: where to connect, who as, and the
    /// encryption it asks for. With `keep_params`, its other parameters
    /// become connection properties (otherwise they are read at save time).
    fn apply_url(&mut self, url: &str, keep_params: bool) {
        let Some(parsed) = protocol::parse_url(url) else {
            return;
        };
        let d = &mut self.draft;
        d.host = parsed.host;
        d.port = parsed.port;
        self.port = parsed.port.to_string();
        d.database = parsed.database;
        if let Some(user) = parsed.user {
            d.user = user;
        }
        if let Some(password) = parsed.password {
            self.password = password;
        }
        for (key, value) in &parsed.params {
            if let Some(mode) = protocol::ssl_mode_of(key, value) {
                d.ssl.mode = mode;
            }
        }
        if keep_params {
            for (key, value) in parsed.params {
                if protocol::ssl_mode_of(&key, &value).is_none()
                    && !d.props.iter().any(|(k, _)| *k == key)
                {
                    d.props.push((key, value));
                }
            }
        }
    }

    /// What a `.env` file names goes into the form. Whether it named one.
    pub fn apply_env(&mut self, text: &str) -> bool {
        let Some(found) = env::from_env(text) else {
            return false;
        };
        self.choose(Choice::Dialect(found.dialect));
        let d = &mut self.draft;
        if matches!(
            found.dialect,
            protocol::Dialect::Sqlite | protocol::Dialect::Duckdb
        ) {
            d.database = found.database;
        } else {
            d.host = found.host;
            d.port = found.port;
            self.port = found.port.to_string();
            d.database = found.database;
            d.user = found.user;
            self.password = found.password;
        }
        self.test = TestState::Idle;
        true
    }

    /// Sets what a line of text holds.
    pub fn set(&mut self, field: Field, value: String) {
        // A URL fills the form, wherever it was typed.
        match field {
            Field::Host if value.contains("://") && protocol::parse_url(&value).is_some() => {
                self.apply_url(&value, true);
                self.test = TestState::Idle;
                return;
            }
            Field::Url => {
                self.apply_url(&value, false);
                self.draft.url = value;
                self.test = TestState::Idle;
                return;
            }
            _ => {}
        }
        let d = &mut self.draft;
        match field {
            Field::Name => d.name = value,
            Field::Comment => d.comment = value,
            Field::Group => d.group = value.trim().to_string(),
            Field::Host => d.host = value,
            Field::Port => {
                if let Some(port) = value.trim().parse::<u16>().ok().filter(|p| *p > 0) {
                    d.port = port;
                }
                self.port = value;
            }
            Field::Database => d.database = value,
            Field::Url => {
                self.apply_url(&value, false);
                self.draft.url = value;
            }
            Field::User => d.user = value,
            Field::Password => self.password = value,
            Field::TimeZone => d.time_zone = value,
            Field::QueryTimeout => {
                if value.trim().is_empty() {
                    d.query_timeout = 0;
                } else if let Ok(seconds) = value.trim().parse::<u64>() {
                    d.query_timeout = seconds;
                }
            }
            Field::SshHost => d.ssh.host = value,
            Field::SshPort => {
                if let Some(port) = value.trim().parse::<u16>().ok().filter(|p| *p > 0) {
                    d.ssh.port = port;
                }
                self.ssh_port = value;
            }
            Field::SshUser => d.ssh.user = value,
            Field::SshKey => d.ssh.key_file = value,
            Field::SshSecret => d.ssh_secret = value,
            Field::SshLocalPort => d.ssh.local_port = value,
            Field::SslCa => d.ssl.ca_file = value,
            Field::SslCert => d.ssl.client_cert = value,
            Field::SslKey => d.ssl.client_key = value,
            Field::SchemaPattern => d.scope.pattern = value,
            Field::ObjectFilter => d.scope.object_filter = value,
            Field::DriverFile => self.driver_file = value,
            Field::EnvFile => {}
        }
        self.test = TestState::Idle;
    }

    pub fn check(&mut self, flag: Flag, on: bool) {
        let d = &mut self.draft;
        match flag {
            Flag::ReadOnly => d.read_only = on,
            Flag::Production => d.production = on,
            Flag::ConfirmRuns => d.confirm_runs = on,
            Flag::SingleDatabase => d.scope.single_database = on,
            Flag::SystemSchemas => d.scope.system_schemas = on,
            Flag::TemplateDatabases => d.scope.template_databases = on,
            Flag::SshEnabled => d.ssh.enabled = on,
        }
        self.test = TestState::Idle;
    }

    pub fn choose(&mut self, choice: Choice) {
        let d = &mut self.draft;
        match choice {
            Choice::UrlOnly(on) => {
                d.url_only = on;
                // The URL starts as what the fields said.
                if on && d.url.trim().is_empty() {
                    d.url = d.jdbc_url();
                }
            }
            Choice::Auth(auth) => d.auth = auth,
            Choice::Remember(remember) => d.remember = remember,
            Choice::Tint(tint) => d.color = tint,
            Choice::SslMode(mode) => d.ssl.mode = mode,
            Choice::SshAuth(auth) => d.ssh.auth = auth,
            Choice::Dialect(dialect) => {
                // The port follows, unless it was typed by hand.
                if self.port.trim() == d.dialect.default_port().to_string()
                    || self.port.trim().is_empty()
                    || self.port.trim() == "0"
                {
                    let port = dialect.default_port();
                    d.port = port;
                    self.port = if port == 0 {
                        String::new()
                    } else {
                        port.to_string()
                    };
                }
                if matches!(
                    dialect,
                    protocol::Dialect::Sqlite | protocol::Dialect::Duckdb
                ) {
                    d.url_only = false;
                    d.ssh.enabled = false;
                }
                d.dialect = dialect;
            }
        }
        self.test = TestState::Idle;
    }

    /// What the script of the Options tab says.
    fn script_text(&self) -> String {
        let text = self.script.text();
        text.strip_suffix('\n').unwrap_or(&text).to_string()
    }

    /// What it takes to connect.
    pub fn valid(&self) -> bool {
        let d = &self.draft;
        if matches!(
            d.dialect,
            protocol::Dialect::Sqlite | protocol::Dialect::Duckdb
        ) {
            // A file is all it takes.
            return !d.database.trim().is_empty();
        }
        let url_ok = !d.url_only || protocol::parse_url(&d.url).is_some();
        !d.host.trim().is_empty()
            && self.port.trim().parse::<u16>().is_ok_and(|p| p > 0)
            && url_ok
            && (!d.ssh.enabled
                || (!d.ssh.host.trim().is_empty()
                    && self.ssh_port.trim().parse::<u16>().is_ok_and(|p| p > 0)))
    }

    /// The connection the form describes, with its script and the
    /// parameters its URL carries.
    pub fn connection(&self, id: u64) -> Connection {
        let mut c = self.draft.clone();
        c.id = id;
        c.name = c.name.trim().to_string();
        c.host = c.host.trim().to_string();
        c.database = c.database.trim().to_string();
        c.user = c.user.trim().to_string();
        c.startup_script = self.script_text();
        if c.url_only {
            // The parameters of the URL are connection parameters too (the
            // encryption it names is already in the SSL settings); the ones
            // of the Advanced tab win.
            if let Some(parsed) = protocol::parse_url(&c.url) {
                for (key, value) in parsed.params {
                    if protocol::ssl_mode_of(&key, &value).is_none()
                        && !c.props.iter().any(|(k, _)| *k == key)
                    {
                        c.props.push((key, value));
                    }
                }
            }
        }
        c.props.retain(|(k, _)| !k.trim().is_empty());
        c.remember_secrets(&self.password);
        c
    }

    /// What the driver gets to test the form as it is.
    pub fn target(&self) -> Target {
        let c = self.connection(0);
        c.target(self.password.clone(), c.ssh_secret.clone())
    }
}

// ------------------------------------------------------------------- state

pub struct State {
    /// What the completion knows, kept until the tree or the columns change:
    /// the connection, the console's database and the result.
    known_cache: std::sync::Mutex<Option<(u64, String, std::sync::Arc<completion::Known>)>>,
    pub connections: Vec<Connection>,
    /// Passwords typed but not kept in the file: `(password, ssh secret)`.
    pub passwords: HashMap<u64, (String, String)>,
    /// Passwords of connections that ask every time: used once.
    pub once: HashMap<u64, (String, String)>,
    pub trees: HashMap<u64, Tree>,
    /// The open nodes of the tree: `<id>`, `<id>/<database>` and
    /// `<id>/<database>/<schema>`.
    pub open: HashSet<String>,
    pub dialog: Option<Dialog>,
    pub driver: Driver,
    /// The state of the drivers of the other systems.
    pub other_drivers: HashMap<protocol::Dialect, Driver>,
    /// A driver file picked by hand.
    pub driver_path: String,
    /// Rows in a page of a table, for the tables that are opened.
    pub page_size: u64,
    /// The console at the bottom of the window.
    pub console: Console,
    /// The columns of the tables of each connection, once read.
    pub columns: HashMap<u64, Vec<protocol::TableColumn>>,
    pub foreign_keys: HashMap<u64, Vec<protocol::ForeignKey>>,
    /// The table being modified, and a drop or deletion waiting for a yes.
    pub designer: Option<designer::Designer>,
    /// The health of a database, on show.
    pub health: Option<HealthView>,
    pub import: Option<Import>,
    pub copy_table: Option<CopyTable>,
    pub backup: Option<Backup>,
    pub confirm: Option<Confirm>,
    /// An SSH server whose key is not known yet, waiting for a yes.
    pub ssh_trust: Option<SshTrust>,
    /// What each table is made of, read when a table of the tree opens.
    pub structures: HashMap<TableKey, protocol::Structure>,
    /// What is typed to find a table in the tree.
    pub tree_filter: String,
    /// The node of the tree last clicked.
    pub tree_picked: Option<Picked>,
    /// The data source last worked in (a table, a node of the tree): the
    /// console opens on it.
    pub last_conn: Option<u64>,
    /// A text shown whole, and the question to make a schema.
    pub text: Option<TextView>,
    pub links: Option<LinksView>,
    pub new_schema: Option<NewSchema>,
    pub compare: Option<Compare>,
    pub search_all: Option<SearchAll>,
    /// The sessions that stay, one per data source the console ran on.
    pub live: HashMap<u64, Live>,
    /// The sessions the tables are read through, one per data source.
    browse: std::sync::Mutex<HashMap<u64, Live>>,
}

impl State {
    /// The passwords of every data source taken out of the system keychain
    /// (the plugin is removed with its data).
    pub fn forget_secrets(&self) {
        for c in &self.connections {
            secrets::forget(c.id);
        }
    }

    /// The session of a data source, made when there is none.
    pub fn live_of(&mut self, id: u64) -> Live {
        self.live.entry(id).or_default().clone()
    }

    /// Closes the session the tables of a data source are read through.
    fn forget_browse(&self, id: u64) {
        self.browse
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// Ends the session of a data source (its transaction is rolled back).
    pub fn end_live(&mut self, id: u64) {
        self.live.remove(&id);
    }

    pub fn load() -> Self {
        let stored = load_stored();
        State {
            known_cache: Default::default(),
            connections: stored.connections,
            passwords: HashMap::new(),
            once: HashMap::new(),
            trees: HashMap::new(),
            open: HashSet::new(),
            dialog: None,
            driver: Driver::Unknown,
            other_drivers: HashMap::new(),
            driver_path: stored.driver_path,
            page_size: if stored.page_size == 0 {
                DEFAULT_PAGE_SIZE
            } else {
                stored.page_size
            },
            console: Console::load(),
            columns: HashMap::new(),
            foreign_keys: HashMap::new(),
            designer: None,
            health: None,
            import: None,
            copy_table: None,
            backup: None,
            confirm: None,
            ssh_trust: None,
            structures: HashMap::new(),
            tree_filter: String::new(),
            tree_picked: None,
            last_conn: None,
            text: None,
            links: None,
            new_schema: None,
            compare: None,
            search_all: None,
            live: HashMap::new(),
            browse: Default::default(),
        }
    }

    /// The database the console of this connection runs in, when it is not
    /// the connection's own.
    fn console_database(&self, id: u64) -> Option<&str> {
        let name = self.console.database.as_str();
        (self.console.connection == Some(id) && !name.is_empty()).then_some(name)
    }

    /// The database the completion looks into: the console's, else the
    /// connection's own.
    fn completion_database<'a>(&self, id: u64, databases: &'a [Database]) -> Option<&'a Database> {
        self.console_database(id)
            .and_then(|name| databases.iter().find(|d| d.name == name))
            .or_else(|| databases.iter().find(|d| d.current))
            .or(databases.first())
    }

    /// What the completion knows of a connection: its tables, and the
    /// columns when they have been read.
    pub fn known(&self, id: u64) -> std::sync::Arc<completion::Known> {
        let name = self.console_database(id).unwrap_or_default().to_string();
        let mut cache = self.known_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached, database, known)) = cache.as_ref() {
            if *cached == id && *database == name {
                return known.clone();
            }
        }
        let known = std::sync::Arc::new(self.build_known(id));
        *cache = Some((id, name, known.clone()));
        known
    }

    /// Forgets what `known` kept: the tree, the columns or the connection
    /// changed.
    pub fn forget_known(&self) {
        *self.known_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn build_known(&self, id: u64) -> completion::Known {
        let mut known = completion::Known {
            dialect: self.connection(id).map(|c| c.dialect).unwrap_or_default(),
            ..completion::Known::default()
        };
        if let Some(Tree::Loaded(databases)) = self.trees.get(&id) {
            let current = self.completion_database(id, databases);
            for schema in current.into_iter().flat_map(|d| &d.schemas) {
                for table in &schema.tables {
                    known
                        .tables
                        .push((schema.name.clone(), table.name.clone(), table.kind));
                }
            }
        }
        known.foreign_keys = self.foreign_keys.get(&id).cloned().unwrap_or_default();
        if let Some(Tree::Loaded(databases)) = self.trees.get(&id) {
            let current = self.completion_database(id, databases);
            for schema in current.into_iter().flat_map(|d| &d.schemas) {
                for routine in &schema.routines {
                    known.routines.push((
                        schema.name.clone(),
                        routine.name.clone(),
                        routine.args.clone(),
                    ));
                }
            }
        }
        // The columns were read in the connection's own database.
        let other = self
            .console_database(id)
            .is_some_and(|name| match self.trees.get(&id) {
                Some(Tree::Loaded(databases)) => {
                    !databases.iter().any(|d| d.current && d.name == name)
                }
                _ => false,
            });
        for column in self
            .columns
            .get(&id)
            .filter(|_| !other)
            .into_iter()
            .flatten()
        {
            known
                .columns
                .entry((column.schema.clone(), column.table.clone()))
                .or_default()
                .push((column.name.clone(), column.kind.clone()));
        }
        // A table the tree leaves out (a filter) is known by its columns.
        let listed: std::collections::HashSet<(String, String)> = known
            .tables
            .iter()
            .map(|t| (t.0.clone(), t.1.clone()))
            .collect();
        let unlisted: Vec<(String, String)> = known
            .columns
            .keys()
            .filter(|key| !listed.contains(*key))
            .cloned()
            .collect();
        for (schema, table) in unlisted {
            known.tables.push((schema, table, Kind::Table));
        }
        known
    }

    pub fn connection(&self, id: u64) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// The console runs on this connection (and speaks its SQL).
    pub fn use_console_connection(&mut self, id: Option<u64>) {
        self.console.connection = id;
        self.console.dialect = id
            .and_then(|id| self.connection(id))
            .map(|c| c.dialect)
            .unwrap_or_default();
    }

    /// The password and the ssh secret to connect with, if they are known.
    pub fn secrets(&self, connection: &Connection) -> Option<(String, String)> {
        if !connection.needs_password() {
            return Some((String::new(), connection.ssh_secret.clone()));
        }
        match connection.remember {
            Remember::Forever => Some((connection.password.clone(), connection.ssh_secret.clone())),
            Remember::UntilRestart => self.passwords.get(&connection.id).cloned(),
            Remember::Never => self.once.get(&connection.id).cloned(),
        }
    }

    pub fn params(&self, id: u64) -> Option<Params> {
        let c = self.connection(id)?;
        let (password, ssh_secret) = self.secrets(c)?;
        Some(Params {
            target: c.target(password, ssh_secret),
            scope: c.scope.clone(),
            driver: self.driver_path.clone(),
            browse: Some(
                self.browse
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(id)
                    .or_default()
                    .clone(),
            ),
        })
    }

    /// Writes the connections: the keychain is asked for each one, which is
    /// too slow for the thread of the window, so it is done on another, one
    /// write at a time and the latest request last.
    pub fn persist(&self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static ASKED: AtomicU64 = AtomicU64::new(0);
        static DONE: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
        let no = ASKED.fetch_add(1, Ordering::SeqCst) + 1;
        let (connections, driver_path, page_size) = (
            self.connections.clone(),
            self.driver_path.clone(),
            self.page_size,
        );
        std::thread::spawn(move || {
            let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
            // A later request already wrote what this one holds.
            if *done < no {
                save_stored(&connections, &driver_path, page_size);
                *done = no;
            }
        });
    }

    /// How the driver of a system is doing.
    pub fn driver_of(&self, dialect: protocol::Dialect) -> &Driver {
        if dialect == protocol::Dialect::Postgres {
            &self.driver
        } else {
            self.other_drivers.get(&dialect).unwrap_or(&Driver::Unknown)
        }
    }

    pub fn set_driver(&mut self, dialect: protocol::Dialect, driver: Driver) {
        if dialect == protocol::Dialect::Postgres {
            self.driver = driver;
        } else {
            self.other_drivers.insert(dialect, driver);
        }
    }

    /// Adds or replaces the connection the dialog describes; its id.
    pub fn apply(&mut self, dialog: &Dialog) -> Option<u64> {
        if !dialog.valid() {
            return None;
        }
        let id = dialog.editing.unwrap_or_else(|| self.next_id());
        let connection = dialog.connection(id);
        let secrets = (dialog.password.clone(), connection.ssh_secret.clone());
        match connection.remember {
            Remember::Forever => {
                self.passwords.remove(&id);
                self.once.remove(&id);
            }
            Remember::UntilRestart => {
                self.passwords.insert(id, secrets);
                self.once.remove(&id);
            }
            Remember::Never => {
                self.passwords.remove(&id);
                self.once.insert(id, secrets);
            }
        }
        match self.connections.iter_mut().find(|c| c.id == id) {
            Some(existing) => *existing = connection,
            None => self.connections.push(connection),
        }
        self.trees.remove(&id);
        self.forget_known();
        // The settings may have changed: the next run connects afresh.
        self.live.remove(&id);
        self.forget_browse(id);
        self.persist();
        Some(id)
    }

    fn next_id(&self) -> u64 {
        self.connections.iter().map(|c| c.id).max().unwrap_or(0) + 1
    }

    /// A copy of the connection, with its secrets; its id.
    pub fn duplicate(&mut self, id: u64) -> Option<u64> {
        let mut copy = self.connection(id)?.clone();
        copy.id = self.next_id();
        copy.name = format!("{} (2)", copy.label());
        let secrets = self.passwords.get(&id).cloned();
        let new = copy.id;
        if let Some(secrets) = secrets {
            self.passwords.insert(new, secrets);
        }
        self.connections.push(copy);
        self.persist();
        Some(new)
    }

    pub fn remove(&mut self, id: u64) {
        self.connections.retain(|c| c.id != id);
        // The console no longer has a connection: it waits to be given one.
        if self.console.connection == Some(id) {
            self.use_console_connection(None);
            self.console.database.clear();
            self.console.in_transaction = false;
        }
        secrets::forget(id);
        self.passwords.remove(&id);
        self.once.remove(&id);
        self.trees.remove(&id);
        self.forget_known();
        self.live.remove(&id);
        self.forget_browse(id);
        let prefix = format!("{id}/");
        self.open
            .retain(|k| *k != id.to_string() && !k.starts_with(&prefix));
        self.persist();
    }
}

/// A size in bytes, as a person reads it.
pub fn human_size(bytes: i64) -> String {
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    // The units and the decimal mark of the language (Ko and 1,5 in
    // French).
    let units = t!("db.size_units");
    let units: Vec<&str> = units.split_whitespace().collect();
    let name = units.get(unit).copied().unwrap_or("?");
    if unit == 0 {
        format!("{} {name}", bytes.max(0))
    } else {
        let number = format!("{value:.1}").replace('.', &t!("db.decimal_mark"));
        format!("{number} {name}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn emptying_and_dropping_are_written_in_the_dialect_of_the_source() {
        use protocol::Dialect;
        let confirm = |dialect, action, kind, cascade| Confirm {
            conn: 1,
            database: String::new(),
            schema: "shop".into(),
            table: "it`s".into(),
            kind,
            dialect,
            action,
            cascade,
            running: false,
            error: None,
        };
        let c = confirm(Dialect::Mysql, ConfirmAction::Empty, Kind::Table, false);
        assert_eq!(c.statement(), "DELETE FROM `shop`.`it``s`");
        let c = confirm(Dialect::Mysql, ConfirmAction::Drop, Kind::Table, true);
        assert_eq!(c.statement(), "DROP TABLE `shop`.`it``s`");
        let c = confirm(Dialect::Sqlite, ConfirmAction::Drop, Kind::View, false);
        assert!(c.statement().starts_with("DROP VIEW "));
        let c = confirm(Dialect::Postgres, ConfirmAction::Drop, Kind::Table, true);
        assert_eq!(c.statement(), "DROP TABLE \"shop\".\"it`s\" CASCADE");
    }

    #[test]
    fn table_pages_and_edits_never_wait_for_ever() {
        let _one = crate::settings::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for op in ["rows", "count", "apply", "export"] {
            let mut request = protocol::Request {
                op: op.to_string(),
                ..Default::default()
            };
            assert_eq!(wait_limit(&request), Some(browse_timeout()), "{op}");
            request.target.query_timeout = 10;
            assert_eq!(
                wait_limit(&request),
                Some(Duration::from_secs(10) + call_timeout())
            );
        }
        // The console's statements wait as long as the user lets them.
        let query = protocol::Request {
            op: "query".to_string(),
            ..Default::default()
        };
        assert_eq!(wait_limit(&query), None);
    }

    use super::protocol::Column;
    use super::*;

    fn filled() -> Dialog {
        let mut d = Dialog::new();
        d.set(Field::Host, " db.example.com ".into());
        d.set(Field::Database, "shop".into());
        d.set(Field::User, "dev".into());
        d.set(Field::Password, "secret".into());
        d
    }

    fn fresh() -> State {
        let mut state = State::load();
        state.connections.clear();
        state
    }

    #[test]
    fn the_completion_knows_the_tables_of_the_database_of_the_console() {
        let db = |name: &str, current: bool, table: &str| Database {
            name: name.into(),
            current,
            schemas: vec![protocol::Schema {
                name: "public".into(),
                tables: vec![protocol::Table {
                    name: table.into(),
                    kind: Kind::Table,
                }],
                ..Default::default()
            }],
        };
        let mut state = fresh();
        state.trees.insert(
            1,
            Tree::Loaded(vec![
                db("app", true, "orders"),
                db("analytics", false, "events"),
            ]),
        );
        let names =
            |s: &State| -> Vec<String> { s.known(1).tables.iter().map(|t| t.1.clone()).collect() };
        assert_eq!(names(&state), vec!["orders"]);
        state.console.connection = Some(1);
        state.console.database = "analytics".into();
        assert_eq!(names(&state), vec!["events"]);
    }

    #[test]
    fn a_new_dialog_points_to_a_local_postgres() {
        let d = Dialog::new();
        assert_eq!(d.draft.host, "localhost");
        assert_eq!(d.draft.port, 5432);
        assert_eq!(d.draft.scope.pattern, "@:*");
        assert!(d.valid());
    }

    #[test]
    fn a_bad_port_or_an_empty_host_is_not_valid() {
        let mut d = Dialog::new();
        for bad in ["abc", "0", "70000", ""] {
            d.set(Field::Port, bad.into());
            assert!(!d.valid(), "{bad}");
        }
        d.set(Field::Port, "5432".into());
        assert!(d.valid());
        d.set(Field::Host, "  ".into());
        assert!(!d.valid());
    }

    #[test]
    fn a_tunnel_needs_its_own_host_and_port() {
        let mut d = Dialog::new();
        d.check(Flag::SshEnabled, true);
        assert!(!d.valid());
        d.set(Field::SshHost, "bastion".into());
        assert!(d.valid());
        d.set(Field::SshPort, "x".into());
        assert!(!d.valid());
    }

    #[test]
    fn the_url_gives_the_host_port_and_database() {
        let mut d = Dialog::new();
        d.choose(Choice::UrlOnly(true));
        assert_eq!(d.draft.url, "jdbc:postgresql://localhost:5432/");
        d.set(
            Field::Url,
            "jdbc:postgresql://10.0.0.5:6543/shop?application_name=se".into(),
        );
        assert_eq!(d.draft.host, "10.0.0.5");
        assert_eq!(d.port, "6543");
        assert_eq!(d.draft.database, "shop");
        let c = d.connection(1);
        assert_eq!(c.props, vec![("application_name".into(), "se".into())]);
        // A broken URL is not a connection.
        d.set(Field::Url, "nonsense".into());
        assert!(!d.valid());
    }

    const NEON: &str = "postgresql://neondb_owner:s3cr%40t@ep-x-pooler.c-3.eu-central-1.aws.neon.tech/neondb?sslmode=require&channel_binding=require";

    #[test]
    fn a_pasted_url_fills_the_user_the_password_and_the_encryption() {
        let mut d = Dialog::new();
        d.choose(Choice::UrlOnly(true));
        d.set(Field::Url, NEON.into());
        assert_eq!(d.draft.host, "ep-x-pooler.c-3.eu-central-1.aws.neon.tech");
        assert_eq!(d.draft.port, 5432);
        assert_eq!(d.draft.database, "neondb");
        assert_eq!(d.draft.user, "neondb_owner");
        assert_eq!(d.password, "s3cr@t");
        assert_eq!(d.draft.ssl.mode, SslMode::Require);
        assert!(d.valid());
        let c = d.connection(1);
        // The encryption is a setting, the rest stays a parameter.
        assert_eq!(c.props, vec![("channel_binding".into(), "require".into())]);
        assert_eq!(c.ssl.mode, SslMode::Require);
        assert_eq!(c.user, "neondb_owner");
    }

    #[test]
    fn a_url_pasted_in_the_host_field_fills_the_form_too() {
        let mut d = Dialog::new();
        d.set(Field::Host, NEON.into());
        assert_eq!(d.draft.host, "ep-x-pooler.c-3.eu-central-1.aws.neon.tech");
        assert_eq!(d.draft.database, "neondb");
        assert_eq!(d.draft.user, "neondb_owner");
        assert_eq!(d.draft.ssl.mode, SslMode::Require);
        let c = d.connection(1);
        assert_eq!(c.props, vec![("channel_binding".into(), "require".into())]);
        // The URL is for the form: the type stays the one chosen.
        assert!(!c.url_only);
        // Typing a plain host still works.
        d.set(Field::Host, "db.example.com".into());
        assert_eq!(d.draft.host, "db.example.com");
    }

    #[test]
    fn the_advanced_tab_wins_over_the_parameters_of_the_url() {
        let mut d = Dialog::new();
        d.choose(Choice::UrlOnly(true));
        d.set(
            Field::Url,
            "jdbc:postgresql://h/db?application_name=url".into(),
        );
        d.draft
            .props
            .push(("application_name".into(), "advanced".into()));
        d.draft.props.push((" ".into(), "ignored".into()));
        let c = d.connection(1);
        assert_eq!(
            c.props,
            vec![("application_name".into(), "advanced".into())]
        );
    }

    #[test]
    fn the_connection_is_named_after_what_it_points_to() {
        let mut state = fresh();
        let id = state.apply(&filled()).unwrap();
        let c = state.connection(id).unwrap().clone();
        assert_eq!(c.label(), "shop@db.example.com");
        assert_eq!(c.host, "db.example.com");
        let mut named = filled();
        named.editing = Some(id);
        named.set(Field::Name, "Prod".into());
        state.apply(&named);
        assert_eq!(state.connections.len(), 1);
        assert_eq!(state.connection(id).unwrap().label(), "Prod");
        state.connections.clear();
    }

    #[test]
    fn a_password_kept_until_restart_stays_in_memory_only() {
        let mut state = fresh();
        let id = state.apply(&filled()).unwrap();
        let c = state.connection(id).unwrap().clone();
        assert_eq!(c.password, "");
        assert_eq!(state.secrets(&c).unwrap().0, "secret");
        // A fresh run has none.
        state.passwords.clear();
        assert_eq!(state.secrets(&c), None);
        state.connections.clear();
    }

    #[test]
    fn a_password_kept_forever_is_in_the_file_and_used() {
        let mut state = fresh();
        let mut d = filled();
        d.choose(Choice::Remember(Remember::Forever));
        let id = state.apply(&d).unwrap();
        let c = state.connection(id).unwrap().clone();
        assert_eq!(c.password, "secret");
        state.passwords.clear();
        assert_eq!(state.secrets(&c).unwrap().0, "secret");
        state.connections.clear();
    }

    #[test]
    fn a_password_never_kept_is_asked_again() {
        let mut state = fresh();
        let mut d = filled();
        d.choose(Choice::Remember(Remember::Never));
        let id = state.apply(&d).unwrap();
        let c = state.connection(id).unwrap().clone();
        assert_eq!(c.password, "");
        // The one typed serves once.
        assert!(state.secrets(&c).is_some());
        state.once.clear();
        assert_eq!(state.secrets(&c), None);
        state.connections.clear();
    }

    #[test]
    fn without_a_password_to_type_nothing_is_asked() {
        let mut state = fresh();
        let mut d = filled();
        d.choose(Choice::Auth(Auth::NoAuth));
        let id = state.apply(&d).unwrap();
        state.passwords.clear();
        let c = state.connection(id).unwrap().clone();
        assert!(state.secrets(&c).is_some());
        d.choose(Choice::Auth(Auth::Pgpass));
        state.apply(&d);
        let c = state.connection(id).unwrap().clone();
        assert!(state.secrets(&c).is_some());
        state.connections.clear();
    }

    #[test]
    fn the_settings_reach_the_driver() {
        let mut state = fresh();
        let mut d = filled();
        d.check(Flag::ReadOnly, true);
        d.set(Field::TimeZone, "Europe/Paris".into());
        d.set(Field::SchemaPattern, "*:*".into());
        d.set(Field::ObjectFilter, "table:-tmp_.*".into());
        d.choose(Choice::SslMode(SslMode::VerifyFull));
        d.set(Field::SslCa, "/ca.pem".into());
        d.check(Flag::SshEnabled, true);
        d.set(Field::SshHost, "bastion".into());
        d.choose(Choice::SshAuth(SshAuth::KeyPair));
        d.script = text_editor::Content::with_text("SET search_path TO shop;\n");
        let id = state.apply(&d).unwrap();
        let p = state.params(id).unwrap();
        assert!(p.target.read_only);
        assert_eq!(p.target.time_zone, "Europe/Paris");
        assert_eq!(p.target.ssl.mode, SslMode::VerifyFull);
        assert_eq!(p.target.ssl.ca_file, "/ca.pem");
        assert!(p.target.ssh.enabled);
        assert_eq!(p.target.ssh.host, "bastion");
        assert_eq!(p.target.startup_script, "SET search_path TO shop;");
        assert_eq!(p.target.password, "secret");
        assert_eq!(p.scope.pattern, "*:*");
        assert_eq!(p.scope.object_filter, "table:-tmp_.*");
        state.connections.clear();
    }

    #[test]
    fn a_duplicate_keeps_the_settings_under_a_new_name() {
        let mut state = fresh();
        let id = state.apply(&filled()).unwrap();
        let copy = state.duplicate(id).unwrap();
        assert_ne!(copy, id);
        let c = state.connection(copy).unwrap().clone();
        assert_eq!(c.host, "db.example.com");
        assert_eq!(c.name, "shop@db.example.com (2)");
        assert_eq!(state.secrets(&c).unwrap().0, "secret");
        state.connections.clear();
    }

    #[test]
    fn removing_a_connection_forgets_its_tree_and_open_nodes() {
        let mut state = fresh();
        let id = state.apply(&filled()).unwrap();
        state.trees.insert(id, Tree::Loading);
        state.open.insert(id.to_string());
        state.open.insert(format!("{id}/shop/public"));
        state.open.insert("99/shop/public".into());
        state.remove(id);
        assert!(state.connections.is_empty());
        assert!(state.trees.is_empty());
        assert_eq!(state.open.len(), 1);
    }

    #[test]
    fn a_column_of_an_empty_table_is_wide_enough_for_its_name_and_its_type() {
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 500);
        let column = |name: &str, kind: &str| Column {
            name: name.into(),
            kind: kind.into(),
            nullable: true,
        };
        tab.set_page(Page {
            columns: vec![
                column("double_num", "double precision"),
                column("customer_id", "INTEGER"),
            ],
            rows: vec![],
            has_more: false,
            primary_key: vec![],
            ctids: Vec::new(),
            truncated: Vec::new(),
            editable: false,
            source: None,
            offset: 0,
        });
        // More than the name and the type each alone: the two together.
        assert!(tab.widths[0] >= (10.0 + 16.0) * 7.0, "{:?}", tab.widths);
        assert!(tab.widths[1] >= (11.0 + 7.0) * 7.0, "{:?}", tab.widths);
    }

    #[test]
    fn a_source_in_a_file_asks_for_no_password() {
        use protocol::Dialect::*;
        let needs = |dialect| {
            Connection {
                dialect,
                ..Connection::default()
            }
            .needs_password()
        };
        assert!(!needs(Sqlite) && !needs(Duckdb));
        assert!(needs(Postgres) && needs(Mysql));
    }

    #[test]
    fn a_page_sizes_its_columns_from_its_content() {
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 500);
        tab.set_page(Page {
            columns: vec![
                Column {
                    name: "id".into(),
                    kind: "integer".into(),
                    nullable: false,
                },
                Column {
                    name: "bio".into(),
                    kind: "text".into(),
                    nullable: true,
                },
            ],
            rows: vec![vec![Some("1".into()), Some("x".repeat(500))]],
            has_more: false,
            primary_key: vec![],
            ctids: Vec::new(),
            truncated: Vec::new(),
            editable: false,
            source: None,
            offset: 0,
        });
        assert_eq!(tab.widths.len(), 2);
        // The title, "id integer": the name and the type side by side.
        assert!((tab.widths[0] - (2.0 * 7.6 + 6.0 + 7.0 * 7.0 + 40.0)).abs() < 0.01);
        // Long values are capped.
        assert_eq!(tab.widths[1], 420.0);
        assert!(!tab.loading);
    }

    #[test]
    fn the_driver_answers_are_read() {
        let page: Page = serde_json::from_value(serde_json::json!({
            "columns": [{"name": "id", "type": "integer"}],
            "rows": [["1"], [null]],
            "has_more": true,
        }))
        .unwrap();
        assert_eq!(page.rows[1][0], None);
        assert!(page.has_more);
        let databases: Vec<Database> = serde_json::from_value(serde_json::json!([
            {"name": "shop", "current": true,
             "schemas": [{"name": "public", "tables": [{"name": "t", "kind": "matview"}]}]}
        ]))
        .unwrap();
        assert_eq!(databases[0].schemas[0].tables[0].kind, Kind::Matview);
    }

    #[test]
    fn an_old_file_without_the_new_settings_still_loads() {
        let c: Connection = serde_json::from_str(
            r#"{"id":3,"name":"x","host":"h","port":5433,"database":"d","user":"u"}"#,
        )
        .unwrap();
        assert_eq!(c.port, 5433);
        assert_eq!(c.ssl.mode, SslMode::Disable);
        assert_eq!(c.remember, Remember::UntilRestart);
        assert_eq!(c.scope.pattern, "@:*");
    }

    fn tref(schema: &str, table: &str) -> TableRef {
        TableRef {
            database: "shop".into(),
            schema: schema.into(),
            table: table.into(),
        }
    }

    fn at(offset: u64) -> Query {
        Query {
            offset,
            limit: DEFAULT_PAGE_SIZE,
            ..Query::default()
        }
    }

    #[test]
    fn a_click_on_a_header_goes_ascending_then_descending_then_off() {
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 500);
        tab.order = tab.sorted_by("name", false);
        assert_eq!(tab.order, vec![("name".to_string(), false)]);
        tab.order = tab.sorted_by("name", false);
        assert_eq!(tab.order, vec![("name".to_string(), true)]);
        tab.order = tab.sorted_by("name", false);
        assert!(tab.order.is_empty());
        // Another column starts again, replacing the first.
        tab.order = tab.sorted_by("a", false);
        tab.order = tab.sorted_by("b", false);
        assert_eq!(tab.order, vec![("b".to_string(), false)]);
    }

    #[test]
    fn alt_click_stacks_the_sort_on_more_columns() {
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 500);
        tab.order = tab.sorted_by("a", false);
        tab.order = tab.sorted_by("b", true);
        assert_eq!(
            tab.order,
            vec![("a".to_string(), false), ("b".to_string(), false)]
        );
        tab.order = tab.sorted_by("a", true);
        assert_eq!(
            tab.order,
            vec![("a".to_string(), true), ("b".to_string(), false)]
        );
        tab.order = tab.sorted_by("a", true);
        assert_eq!(tab.order, vec![("b".to_string(), false)]);
        // A plain click starts again.
        tab.order = tab.sorted_by("c", false);
        assert_eq!(tab.order, vec![("c".to_string(), false)]);
    }

    #[test]
    fn the_query_carries_the_page_the_filter_and_the_sort() {
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 100);
        tab.filter = "score > 2".into();
        tab.order = vec![("score".into(), true)];
        let q = tab.query(300);
        assert_eq!((q.offset, q.limit), (300, 100));
        assert_eq!(q.filter, "score > 2");
        assert_eq!(q.order, vec![("score".to_string(), true)]);
    }

    #[test]
    fn the_where_typed_the_search_and_the_columns_are_all_applied_together() {
        use protocol::Column;
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 100);
        let column = |n: &str| Column {
            name: n.into(),
            kind: "text".into(),
            nullable: true,
        };
        tab.page = Some(Page {
            columns: vec![column("a"), column("b")],
            rows: Vec::new(),
            has_more: false,
            primary_key: Vec::new(),
            ctids: Vec::new(),
            truncated: Vec::new(),
            editable: false,
            source: None,
            offset: 0,
        });
        // Nothing applied: no condition.
        assert_eq!(tab.where_clause(), "");
        // A typed condition alone goes as it was written.
        tab.filter = "a > 1".into();
        assert_eq!(tab.where_clause(), "a > 1");
        // With more, each is in parentheses (an OR inside stays inside).
        tab.search = "x".into();
        tab.column_filters.insert("b".into(), "> 3".into());
        assert_eq!(
            tab.where_clause(),
            "(a > 1) AND (\"a\"::text ILIKE '%x%' OR \"b\"::text ILIKE '%x%') AND (\"b\" > '3')"
        );
        // A search alone.
        tab.filter.clear();
        tab.column_filters.clear();
        assert_eq!(
            tab.where_clause(),
            "(\"a\"::text ILIKE '%x%' OR \"b\"::text ILIKE '%x%')"
        );
        assert!(!tab.is_filtered() || !tab.search_text.is_empty() || !tab.filter.is_empty());
        tab.column_text.insert("a".into(), "z".into());
        assert!(tab.is_filtered());
    }

    #[test]
    fn a_new_page_throws_away_what_was_pending() {
        use grid::Pending;
        let mut tab = TableTab::new(1, "shop".into(), "public".into(), "t".into(), 500);
        tab.pending = Pending::default();
        tab.pending.deletes.insert(0);
        tab.editing = Some(Editing {
            row: 0,
            col: 0,
            text: "x".into(),
        });
        tab.set_page(Page {
            columns: vec![],
            rows: vec![],
            has_more: false,
            primary_key: vec![],
            ctids: Vec::new(),
            truncated: Vec::new(),
            editable: false,
            source: None,
            offset: 0,
        });
        assert!(tab.pending.is_empty() && tab.editing.is_none());
    }

    /// A backup of a schema, in SQL and in the compressed format, goes back
    /// into the database that still has the schema (the case of a table
    /// lost, and of public in any new database), against a real server
    /// (same variables as `live_postgres_is_read_through_the_driver`).
    #[test]
    #[ignore]
    fn live_a_schema_backup_goes_back_where_the_schema_is() {
        let Ok(spec) = std::env::var("SE_PG_TEST") else {
            return;
        };
        let p: Vec<&str> = spec.split(':').collect();
        let target = Target {
            host: p[0].into(),
            port: p[1].parse().unwrap(),
            database: p[2].into(),
            user: p[3].into(),
            password: p[4].into(),
            ..Target::default()
        };
        let params = Params {
            target,
            scope: Scope::default(),
            driver: String::new(),
            browse: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        runtime.block_on(async {
            let run = |list: &[&str]| {
                let sql = list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
                run_with(None, params.clone(), String::new(), sql, false)
            };
            let ran = run(&[
                "DROP SCHEMA IF EXISTS live_bk CASCADE",
                "CREATE SCHEMA live_bk",
                "CREATE TABLE live_bk.t (id int PRIMARY KEY, name text)",
                "INSERT INTO live_bk.t VALUES (1, 'a'), (2, 'b')",
            ])
            .await
            .result
            .unwrap();
            assert!(ran.failed.is_none(), "{:?}", ran.failed);
            for (format, file) in [("plain", "bk.sql"), ("custom", "bk.dump")] {
                let path = dir.path().join(file).to_string_lossy().into_owned();
                let kept = protocol::ToolSpec {
                    format: format.into(),
                    no_owner: true,
                    no_privileges: true,
                    ..Default::default()
                };
                let done = backup(
                    params.clone(),
                    String::new(),
                    "live_bk".into(),
                    String::new(),
                    path.clone(),
                    kept,
                )
                .await;
                assert!(done.result.is_ok(), "{format}: {:?}", done.result);
                // The table is lost; its schema stays.
                let ran = run(&["DROP TABLE live_bk.t"]).await.result.unwrap();
                assert!(ran.failed.is_none(), "{:?}", ran.failed);
                let back = protocol::ToolSpec {
                    no_owner: true,
                    no_privileges: true,
                    single_transaction: true,
                    ..Default::default()
                };
                let done = restore_backup(params.clone(), String::new(), path.clone(), back).await;
                assert!(done.result.is_ok(), "{format}: {:?}", done.result);
                let query = Query {
                    limit: 10,
                    sql: Some("SELECT count(*) FROM live_bk.t".into()),
                    ..Query::default()
                };
                let page = rows_with(None, params.clone(), tref("", ""), query)
                    .await
                    .result
                    .unwrap();
                assert_eq!(page.rows[0][0].as_deref(), Some("2"), "{format}");
            }
            let _ = run(&["DROP SCHEMA live_bk CASCADE"]).await;
        });
    }

    /// The session that stays, the transaction of a change, a read-only
    /// source and the export, against a real server (same variables as
    /// `live_postgres_is_read_through_the_driver`).
    #[test]
    #[ignore]
    fn live_session_transaction_read_only_and_export() {
        let Ok(spec) = std::env::var("SE_PG_TEST") else {
            return;
        };
        let p: Vec<&str> = spec.split(':').collect();
        let target = Target {
            host: p[0].into(),
            port: p[1].parse().unwrap(),
            database: p[2].into(),
            user: p[3].into(),
            password: p[4].into(),
            ..Target::default()
        };
        let params = Params {
            target,
            scope: Scope::default(),
            driver: String::new(),
            browse: Some(Live::default()),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let sql = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            // One session: a transaction and a temporary table last from one
            // run to the next, and the rows of a query are read inside them.
            let live = Live::default();
            let begun = run_with(
                Some(live.clone()),
                params.clone(),
                String::new(),
                sql(&[
                    "BEGIN",
                    "CREATE TEMP TABLE live_tmp (a int)",
                    "INSERT INTO live_tmp VALUES (1), (2)",
                ]),
                false,
            )
            .await
            .result
            .unwrap();
            assert!(begun.failed.is_none() && begun.in_transaction);
            let query = Query {
                limit: 10,
                sql: Some("SELECT a FROM live_tmp".into()),
                ..Query::default()
            };
            let page = rows_with(Some(live.clone()), params.clone(), tref("", ""), query)
                .await
                .result
                .unwrap();
            assert_eq!(page.rows.len(), 2);
            let ended = run_with(
                Some(live.clone()),
                params.clone(),
                String::new(),
                sql(&["ROLLBACK"]),
                false,
            )
            .await
            .result
            .unwrap();
            assert!(!ended.in_transaction);
            let gone = run_with(
                Some(live.clone()),
                params.clone(),
                String::new(),
                sql(&["SELECT a FROM live_tmp"]),
                false,
            )
            .await
            .result
            .unwrap();
            assert!(gone.failed.is_some());

            // A statement that runs is stopped on the server from the outside.
            let slow = Live::default();
            let running = tokio::spawn(run_with(
                Some(slow.clone()),
                params.clone(),
                String::new(),
                sql(&["DO $$ BEGIN PERFORM pg_sleep(20); END $$"]),
                false,
            ));
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let pid = slow.pid();
            assert!(pid > 0);
            let started = std::time::Instant::now();
            assert!(cancel(params.clone(), pid).await.result.unwrap());
            let stopped = running.await.unwrap().result.unwrap();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(stopped
                .failed
                .is_some_and(|(_, e)| e.contains("canceling statement")));

            // A call whose task was dropped on its way (Stop) leaves no answer
            // behind to be taken for the next one's.
            let dropped = Live::default();
            let running = tokio::spawn(run_with(
                Some(dropped.clone()),
                params.clone(),
                String::new(),
                sql(&["DO $$ BEGIN PERFORM pg_sleep(20); END $$"]),
                false,
            ));
            tokio::time::sleep(Duration::from_millis(1000)).await;
            running.abort();
            let _ = running.await;
            let after = run_with(
                Some(dropped.clone()),
                params.clone(),
                String::new(),
                sql(&["SELECT 7"]),
                false,
            )
            .await
            .result
            .unwrap();
            assert_eq!(after.results[0].sql, "SELECT 7");

            // The SQL of a function and of a view.
            run_statements(
                params.clone(),
                sql(&[
                    "CREATE OR REPLACE FUNCTION live_fn(a int) RETURNS int LANGUAGE sql AS 'SELECT a + 1'",
                ]),
            )
            .await
            .result
            .unwrap();
            let text = function_definition(
                params.clone(),
                String::new(),
                "public".into(),
                "live_fn".into(),
                "a integer".into(),
            )
            .await
            .result
            .unwrap();
            assert!(text.contains("CREATE OR REPLACE FUNCTION public.live_fn"), "{text}");
            run_statements(params.clone(), sql(&["DROP FUNCTION live_fn(int)"]))
                .await
                .result
                .unwrap();

            // A change is all or none.
            let broken = run_transaction(
                params.clone(),
                String::new(),
                sql(&["CREATE TABLE live_atomic (a int)", "SELEKT 1"]),
            )
            .await
            .result
            .unwrap();
            assert_eq!(broken.failed.as_ref().map(|f| f.0), Some(1));
            let absent = run_statements(params.clone(), sql(&["SELECT 1 FROM live_atomic"]))
                .await
                .result
                .unwrap();
            assert!(absent.failed.is_some());

            // A read-only source stays read-only, whatever is typed.
            let mut locked = params.clone();
            locked.target.read_only = true;
            for attempt in [
                "SET default_transaction_read_only = off",
                "BEGIN READ WRITE",
                "CREATE TABLE live_nope (a int)",
                "COMMIT",
            ] {
                let ran = run_statements(locked.clone(), sql(&[attempt]))
                    .await
                    .result
                    .unwrap();
                assert!(ran.failed.is_some(), "{attempt}");
            }
            let semicolon = Query {
                limit: 10,
                filter: "true); CREATE TABLE live_nope (a int); --".into(),
                ..Query::default()
            };
            assert!(
                rows(locked.clone(), tref("public", "live_export"), semicolon)
                    .await
                    .result
                    .is_err()
            );

            // The pages of a table follow its key, and all the rows go to a file.
            run_transaction(
                params.clone(),
                String::new(),
                sql(&[
                    "DROP TABLE IF EXISTS live_export",
                    "CREATE TABLE live_export (id int PRIMARY KEY, label text)",
                    "INSERT INTO live_export SELECT g, 'row \"' || g || E'\\n' FROM generate_series(1, 30) g",
                ]),
            )
            .await
            .result
            .unwrap();
            let first = Query {
                limit: 10,
                ..Query::default()
            };
            let second = Query {
                offset: 10,
                limit: 10,
                ..Query::default()
            };
            let a = rows(params.clone(), tref("public", "live_export"), first)
                .await
                .result
                .unwrap();
            let b = rows(params.clone(), tref("public", "live_export"), second)
                .await
                .result
                .unwrap();
            assert_eq!(a.rows[0][0].as_deref(), Some("1"));
            assert_eq!(b.rows[0][0].as_deref(), Some("11"));
            let dir = tempfile::tempdir().unwrap();
            for (format, ext) in [("csv", "csv"), ("json", "json")] {
                let file = dir.path().join(format!("out.{ext}"));
                export(
                    None,
                    params.clone(),
                    tref("public", "live_export"),
                    Query::default(),
                    file.to_string_lossy().to_string(),
                    format,
                )
                .await
                .result
                .unwrap();
                let text = std::fs::read_to_string(&file).unwrap();
                if format == "csv" {
                    // The header, then one record per row (a label holds a line break).
                    assert!(text.starts_with("id,label\n1,"));
                } else {
                    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(parsed.as_array().unwrap().len(), 30);
                    assert_eq!(parsed[0]["id"], 1);
                }
            }
            run_statements(
                params.clone(),
                sql(&["DROP TABLE live_export"]),
            )
            .await
            .result
            .unwrap();
        });
    }

    /// The statements a table writes in the console (INSERT, UPDATE with
    /// their values, SELECT) and the DROP of its trigger, run on real
    /// sources: the variables of `live_plans` and `SE_PG_TEST`.
    #[test]
    #[ignore]
    fn live_table_statements_and_triggers_run() {
        use protocol::Dialect;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("ardoise-tpl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sqlite = dir.join("tpl.sqlite");
        std::fs::write(&sqlite, b"").unwrap();
        let server = |var: &str| {
            let spec = std::env::var(var).ok()?;
            let p: Vec<String> = spec.split(':').map(String::from).collect();
            Some((
                p[0].clone(),
                p[1].parse::<u16>().ok()?,
                p[2].clone(),
                p[3].clone(),
                p[4].clone(),
            ))
        };
        let mut sources = Vec::new();
        if std::env::var("ARDOISE_DB_DRIVER_SQLITE").is_ok() {
            let file = sqlite.display().to_string();
            sources.push((
                Dialect::Sqlite,
                "main",
                (String::new(), 0, file, String::new(), String::new()),
            ));
        }
        if std::env::var("ARDOISE_DB_DRIVER_DUCKDB").is_ok() {
            // The driver opens a file that is: made by attaching it.
            let file = dir.join("tpl.duckdb").display().to_string();
            let memory = Params {
                target: Target {
                    dialect: Dialect::Duckdb,
                    database: ":memory:".into(),
                    ..Target::default()
                },
                scope: Scope::default(),
                driver: String::new(),
                browse: None,
            };
            let made = runtime.block_on(run_statements(
                memory,
                vec![
                    format!("ATTACH '{file}' AS made"),
                    "DETACH made".to_string(),
                ],
            ));
            assert!(made.result.unwrap().failed.is_none());
            sources.push((
                Dialect::Duckdb,
                "main",
                (String::new(), 0, file, String::new(), String::new()),
            ));
        }
        if std::env::var("ARDOISE_DB_DRIVER").is_ok() {
            if let Some(target) = server("SE_PG_TEST") {
                sources.push((Dialect::Postgres, "public", target));
            }
        }
        if std::env::var("ARDOISE_DB_DRIVER_MYSQL").is_ok() {
            for var in ["SE_MY_TEST", "SE_MARIA_TEST"] {
                if let Some(target) = server(var) {
                    sources.push((Dialect::Mysql, "", target));
                }
            }
        }
        let table = "Tpl Items";
        let mut seen = Vec::new();
        for (dialect, schema, (host, port, database, user, password)) in sources {
            let schema = if schema.is_empty() {
                database.clone()
            } else {
                schema.to_string()
            };
            let params = Params {
                target: Target {
                    dialect,
                    host,
                    port,
                    database: database.clone(),
                    user,
                    password,
                    ..Target::default()
                },
                scope: Scope::default(),
                driver: String::new(),
                browse: None,
            };
            let name = ddl::typed_name(dialect, &schema, table);
            let run = |statements: Vec<String>| {
                let ran = runtime
                    .block_on(run_statements(params.clone(), statements.clone()))
                    .result
                    .unwrap();
                assert!(
                    ran.failed.is_none(),
                    "{dialect:?} {statements:?}: {:?}",
                    ran.failed
                );
                ran
            };
            let trigger = match dialect {
                // DuckDB has no triggers.
                Dialect::Duckdb => Vec::new(),
                Dialect::Sqlite => vec![format!(
                    "CREATE TRIGGER tpl_touch AFTER UPDATE ON {name} BEGIN SELECT 1; END"
                )],
                Dialect::Mysql => vec![format!(
                    "CREATE TRIGGER tpl_touch BEFORE UPDATE ON {name} FOR EACH ROW SET NEW.qty = NEW.qty"
                )],
                _ => vec![
                    "CREATE OR REPLACE FUNCTION tpl_touch_f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$".to_string(),
                    format!("CREATE TRIGGER tpl_touch BEFORE UPDATE ON {name} FOR EACH ROW EXECUTE FUNCTION tpl_touch_f()"),
                ],
            };
            let mut setup = vec![
                format!("DROP TABLE IF EXISTS {name}"),
                format!("CREATE TABLE {name} (id INTEGER PRIMARY KEY, label TEXT, qty INTEGER)"),
            ];
            setup.extend(trigger);
            run(setup);
            let table_ref = TableRef {
                database: database.clone(),
                schema: schema.clone(),
                table: table.into(),
            };
            let structure = runtime
                .block_on(structure(params.clone(), table_ref.clone()))
                .result
                .unwrap();
            let triggered = dialect != Dialect::Duckdb;
            // The trigger is read, its name and when it fires.
            assert_eq!(
                structure.extra.triggers.len(),
                usize::from(triggered),
                "{dialect:?}"
            );
            let trigger = if triggered {
                let (trigger, when) = crate::ui::tree::trigger_parts(&structure.extra.triggers[0])
                    .unwrap_or_else(|| panic!("{dialect:?}: {:?}", structure.extra.triggers));
                assert_eq!(trigger, "tpl_touch");
                assert!(when.ends_with("UPDATE"), "{dialect:?}: {when}");
                trigger
            } else {
                String::new()
            };
            // The statements to fill in, filled in and run.
            let filled = |sql: String, values: &[(&str, &str)]| {
                let statements = vec![sql];
                let names = console::placeholders(&statements, dialect);
                let values: Vec<String> = names
                    .iter()
                    .map(|n| {
                        values
                            .iter()
                            .find(|(k, _)| format!(":{k}") == *n)
                            .map(|(_, v)| v.to_string())
                            .unwrap_or_else(|| panic!("{dialect:?}: {n}"))
                    })
                    .collect();
                console::bind(&statements, dialect, &names, &values)
            };
            let insert = ddl::insert_template(dialect, &schema, table, &structure);
            run(filled(insert, &[("id", "1"), ("label", "a"), ("qty", "2")]));
            let update = ddl::update_template(dialect, &schema, table, &structure);
            let ran = run(filled(update, &[("id", "1"), ("label", "b"), ("qty", "3")]));
            assert_eq!(ran.results[0].affected, 1, "{dialect:?}");
            let page = runtime
                .block_on(rows(params.clone(), table_ref.clone(), at(0)))
                .result
                .unwrap();
            assert_eq!(page.rows[0][1].as_deref(), Some("b"), "{dialect:?}");
            let select = ddl::select_template(dialect, &schema, table);
            run(vec![select]);
            // Its DROP, as the menu writes it.
            if triggered {
                run(vec![ddl::drop_trigger(dialect, &schema, table, &trigger)]);
            }
            let after = runtime
                .block_on(super::structure(params.clone(), table_ref))
                .result
                .unwrap();
            assert!(after.extra.triggers.is_empty(), "{dialect:?}");
            let mut cleanup = vec![format!("DROP TABLE {name}")];
            if dialect == Dialect::Postgres {
                cleanup.push("DROP FUNCTION tpl_touch_f()".into());
            }
            run(cleanup);
            seen.push(format!("{dialect:?}"));
        }
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("statements run on: {seen:?}");
    }

    /// A table copied from each system to each other one (and to itself),
    /// with its rows, its key, its unique and check constraints, an index and
    /// a column that numbers the rows: the sources of
    /// `live_table_statements_and_triggers_run`.
    #[test]
    #[ignore]
    fn live_tables_are_copied_from_one_system_to_another() {
        use protocol::{ConstraintKind, Dialect};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("ardoise-cp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let server = |var: &str| {
            let spec = std::env::var(var).ok()?;
            let p: Vec<String> = spec.split(':').map(String::from).collect();
            Some((
                p[0].clone(),
                p[1].parse::<u16>().ok()?,
                p[2].clone(),
                p[3].clone(),
                p[4].clone(),
            ))
        };
        let file_source = |dialect: Dialect, file: String| Params {
            target: Target {
                dialect,
                database: file,
                ..Target::default()
            },
            scope: Scope::default(),
            driver: String::new(),
            browse: None,
        };
        let mut sources: Vec<(Dialect, String, Params)> = Vec::new();
        if std::env::var("ARDOISE_DB_DRIVER_SQLITE").is_ok() {
            let file = dir.join("cp.sqlite");
            std::fs::write(&file, b"").unwrap();
            let file = file.display().to_string();
            sources.push((
                Dialect::Sqlite,
                "main".into(),
                file_source(Dialect::Sqlite, file),
            ));
        }
        if std::env::var("ARDOISE_DB_DRIVER_DUCKDB").is_ok() {
            let file = dir.join("cp.duckdb").display().to_string();
            let made = runtime.block_on(run_statements(
                file_source(Dialect::Duckdb, ":memory:".into()),
                vec![
                    format!("ATTACH '{file}' AS made"),
                    "DETACH made".to_string(),
                ],
            ));
            assert!(made.result.unwrap().failed.is_none());
            sources.push((
                Dialect::Duckdb,
                "main".into(),
                file_source(Dialect::Duckdb, file),
            ));
        }
        let mut servers = Vec::new();
        if std::env::var("ARDOISE_DB_DRIVER").is_ok() {
            servers.extend(server("SE_PG_TEST").map(|t| (Dialect::Postgres, t)));
        }
        if std::env::var("ARDOISE_DB_DRIVER_MYSQL").is_ok() {
            for var in ["SE_MY_TEST", "SE_MARIA_TEST"] {
                servers.extend(server(var).map(|t| (Dialect::Mysql, t)));
            }
        }
        for (dialect, (host, port, database, user, password)) in servers {
            let schema = if dialect == Dialect::Mysql {
                database.clone()
            } else {
                "public".to_string()
            };
            let params = Params {
                target: Target {
                    dialect,
                    host,
                    port,
                    database,
                    user,
                    password,
                    ..Target::default()
                },
                scope: Scope::default(),
                driver: String::new(),
                browse: None,
            };
            sources.push((dialect, schema, params));
        }
        let run = |params: &Params, statements: Vec<String>| {
            let ran = runtime
                .block_on(run_statements(params.clone(), statements.clone()))
                .result
                .unwrap();
            assert!(
                ran.failed.is_none(),
                "{:?} {statements:?}: {:?}",
                params.target.dialect,
                ran.failed
            );
        };
        let table_ref = |params: &Params, schema: &str, table: &str| TableRef {
            database: params.target.database.clone(),
            schema: schema.to_string(),
            table: table.to_string(),
        };
        let drop = |params: &Params, schema: &str, table: &str| {
            let name = ddl::typed_name(params.target.dialect, schema, table);
            let _ = runtime.block_on(run_statements(
                params.clone(),
                vec![format!("DROP TABLE IF EXISTS {name}")],
            ));
        };
        // The same table in each system, as one writes it there.
        for (dialect, schema, params) in &sources {
            let name = ddl::typed_name(*dialect, schema, "live_src");
            drop(params, schema, "live_src");
            let (id, text, stamp) = match dialect {
                Dialect::Postgres => (
                    "integer GENERATED BY DEFAULT AS IDENTITY",
                    "varchar(40)",
                    "timestamp",
                ),
                Dialect::Mysql => ("INT AUTO_INCREMENT", "VARCHAR(40)", "DATETIME"),
                Dialect::Sqlite => ("INTEGER", "VARCHAR(40)", "DATETIME"),
                Dialect::Duckdb => ("INTEGER", "VARCHAR", "TIMESTAMP"),
            };
            let note = if *dialect == Dialect::Duckdb {
                "VARCHAR"
            } else {
                "TEXT"
            };
            run(
                params,
                vec![
                    format!(
                        "CREATE TABLE {name} (id {id} PRIMARY KEY, name {text} NOT NULL UNIQUE, \
                         price DECIMAL(8,2) DEFAULT 0 CHECK (price >= 0), active BOOLEAN DEFAULT TRUE, \
                         born DATE, seen {stamp}, note {note})"
                    ),
                    format!(
                        "CREATE INDEX live_src_born ON {name} (born)"
                    ),
                    format!(
                        "INSERT INTO {name} (id, name, price, active, born, seen, note) VALUES \
                         (1, 'Ann', 12.50, TRUE, '2024-01-31', '2024-01-31 10:20:30', 'l''été'), \
                         (2, 'Bob', 0, FALSE, NULL, NULL, NULL), \
                         (3, 'Cé', 3.10, TRUE, '1999-12-31', '1999-12-31 23:59:59', 'a,b \"c\"')"
                    ),
                ],
            );
        }
        let mut copied = Vec::new();
        for (from_dialect, from_schema, from) in &sources {
            for (to_dialect, to_schema, to) in &sources {
                let pair = format!("{from_dialect:?} -> {to_dialect:?}");
                drop(to, to_schema, "live_dst");
                let done = runtime.block_on(copy_table(
                    from.clone(),
                    to.clone(),
                    table_ref(from, from_schema, "live_src"),
                    table_ref(to, to_schema, "live_dst"),
                    true,
                ));
                assert_eq!(
                    done.result,
                    Ok(3),
                    "{pair}: {:?}",
                    done.dest_log.iter().map(|e| &e.sql).collect::<Vec<_>>()
                );
                let dest = table_ref(to, to_schema, "live_dst");
                let shape = runtime
                    .block_on(structure(to.clone(), dest.clone()))
                    .result
                    .unwrap();
                let kinds =
                    |k: ConstraintKind| shape.constraints.iter().filter(|c| c.kind == k).count();
                assert_eq!(kinds(ConstraintKind::Primary), 1, "{pair}: {shape:?}");
                // MySQL keeps a unique constraint as a unique index.
                let unique = shape.indexes.iter().filter(|i| i.unique).count();
                assert_eq!(
                    kinds(ConstraintKind::Unique) + unique,
                    1,
                    "{pair}: {shape:?}"
                );
                assert_eq!(kinds(ConstraintKind::Check), 1, "{pair}: {shape:?}");
                assert_eq!(shape.indexes.len() - unique, 1, "{pair}: {shape:?}");
                let page = runtime
                    .block_on(rows(
                        to.clone(),
                        dest.clone(),
                        Query {
                            limit: 10,
                            order: vec![("id".into(), false)],
                            ..Query::default()
                        },
                    ))
                    .result
                    .unwrap();
                let column = |name: &str| {
                    let at = page.columns.iter().position(|c| c.name == name).unwrap();
                    page.rows.iter().map(|r| r[at].clone()).collect::<Vec<_>>()
                };
                let some = |v: &[&str]| v.iter().map(|s| Some(s.to_string())).collect::<Vec<_>>();
                assert_eq!(column("id"), some(&["1", "2", "3"]), "{pair}");
                assert_eq!(column("name"), some(&["Ann", "Bob", "Cé"]), "{pair}");
                assert_eq!(
                    column("note"),
                    vec![
                        Some("l'été".to_string()),
                        None,
                        Some("a,b \"c\"".to_string())
                    ],
                    "{pair}"
                );
                assert_eq!(column("born")[1], None, "{pair}");
                assert!(
                    column("born")[0]
                        .as_deref()
                        .is_some_and(|d| d.starts_with("2024-01-31")),
                    "{pair}: {:?}",
                    column("born")
                );
                assert!(
                    column("seen")[2]
                        .as_deref()
                        .is_some_and(|d| d.contains("23:59:59")),
                    "{pair}: {:?}",
                    column("seen")
                );
                let price = column("price");
                assert!(
                    price[0].as_deref().is_some_and(|p| p.starts_with("12.5")),
                    "{pair}: {price:?}"
                );
                let active = column("active");
                assert!(
                    matches!(active[1].as_deref(), Some("false" | "0" | "f")),
                    "{pair}: {active:?}"
                );
                // The numbers go on after the copied rows, where the systems
                // number rows by themselves (DuckDB only with a sequence).
                let name = ddl::typed_name(*to_dialect, to_schema, "live_dst");
                if *to_dialect != Dialect::Duckdb && *from_dialect != Dialect::Duckdb {
                    run(
                        to,
                        vec![format!("INSERT INTO {name} (name) VALUES ('New')")],
                    );
                }
                drop(to, to_schema, "live_dst");
                copied.push(pair);
            }
        }
        for (_, schema, params) in &sources {
            drop(params, schema, "live_src");
        }
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("copied: {copied:?}");
    }

    /// The plans of SQLite, DuckDB, MySQL and MariaDB read as trees, through
    /// their drivers: `ARDOISE_DB_DRIVER_SQLITE=…/ardoise-db-sqlite
    /// ARDOISE_DB_DRIVER_DUCKDB=…/ardoise-db-duckdb
    /// ARDOISE_DB_DRIVER_MYSQL=…/ardoise-db-mysql
    /// SE_MY_TEST=127.0.0.1:3306:shop:root:secret SE_MARIA_TEST=… cargo test
    /// live_plans -- --ignored`. Each source is tried when its driver (and
    /// server) is given.
    #[test]
    #[ignore]
    fn live_plans_are_read_as_trees() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("ardoise-plans-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sqlite = dir.join("plans.sqlite");
        std::fs::write(&sqlite, b"").unwrap();
        let server = |var: &str| {
            let spec = std::env::var(var).ok()?;
            let p: Vec<String> = spec.split(':').map(String::from).collect();
            Some((
                p[0].clone(),
                p[1].parse::<u16>().ok()?,
                p[2].clone(),
                p[3].clone(),
                p[4].clone(),
            ))
        };
        let mut sources = Vec::new();
        if std::env::var("ARDOISE_DB_DRIVER_SQLITE").is_ok() {
            let file = sqlite.display().to_string();
            sources.push((
                protocol::Dialect::Sqlite,
                (String::new(), 0, file, String::new(), String::new()),
            ));
        }
        if std::env::var("ARDOISE_DB_DRIVER_DUCKDB").is_ok() {
            sources.push((
                protocol::Dialect::Duckdb,
                (
                    String::new(),
                    0,
                    ":memory:".into(),
                    String::new(),
                    String::new(),
                ),
            ));
        }
        if std::env::var("ARDOISE_DB_DRIVER_MYSQL").is_ok() {
            for var in ["SE_MY_TEST", "SE_MARIA_TEST"] {
                if let Some(target) = server(var) {
                    sources.push((protocol::Dialect::Mysql, target));
                }
            }
        }
        let query = "SELECT c.name, sum(o.total) FROM c JOIN o ON o.c_id = c.id WHERE o.total > 1 GROUP BY c.name ORDER BY 2";
        let mut seen = Vec::new();
        for (dialect, (host, port, database, user, password)) in sources {
            let params = Params {
                target: Target {
                    dialect,
                    host,
                    port,
                    database,
                    user,
                    password,
                    ..Target::default()
                },
                scope: Scope::default(),
                driver: String::new(),
                browse: None,
            };
            for analyze in [false, true] {
                if dialect == protocol::Dialect::Sqlite && analyze {
                    continue;
                }
                // In one call: a DuckDB in memory is gone after it.
                let statements: Vec<String> = [
                    "DROP TABLE IF EXISTS o",
                    "DROP TABLE IF EXISTS c",
                    "CREATE TABLE c (id INTEGER PRIMARY KEY, name TEXT)",
                    "CREATE TABLE o (id INTEGER PRIMARY KEY, c_id INTEGER, total INTEGER)",
                    "INSERT INTO c VALUES (1, 'a'), (2, 'b')",
                    "INSERT INTO o VALUES (1, 1, 10), (2, 2, 20), (3, 1, 5)",
                ]
                .iter()
                .map(|s| s.to_string())
                .chain([format!("{}{query}", plan::prefix(dialect, analyze))])
                .collect();
                let ran = runtime
                    .block_on(run_statements(params.clone(), statements))
                    .result
                    .unwrap();
                assert!(
                    ran.failed.is_none(),
                    "{dialect:?} {analyze}: {:?}",
                    ran.failed
                );
                let result = ran.results.last().unwrap();
                let plan = plan::read(dialect, result)
                    .unwrap_or_else(|| panic!("{dialect:?} {analyze}: {:?}", result.rows));
                assert_eq!(plan.sql, query);
                assert_eq!(plan.measured, analyze);
                // A tree, not a list: steps under steps, the tables in it.
                fn labels(nodes: &[plan::PlanNode], out: &mut Vec<String>, depth: usize) -> usize {
                    let mut deepest = depth;
                    for n in nodes {
                        out.push(n.label.to_lowercase());
                        deepest = deepest.max(labels(&n.children, out, depth + 1));
                    }
                    deepest
                }
                let mut all = Vec::new();
                let depth = labels(&plan.nodes, &mut all, 1);
                if dialect != protocol::Dialect::Sqlite {
                    assert!(depth >= 3, "{dialect:?} {analyze}: {all:?}");
                    fn shares(nodes: &[plan::PlanNode]) -> usize {
                        nodes
                            .iter()
                            .map(|n| usize::from(n.share.is_some()) + shares(&n.children))
                            .sum()
                    }
                    // DuckDB says no cost: only its measured plan has shares.
                    let estimated_duckdb = !analyze && dialect == protocol::Dialect::Duckdb;
                    assert!(
                        shares(&plan.nodes) > 0 || estimated_duckdb,
                        "{dialect:?} {analyze}: no share"
                    );
                }
                assert!(
                    all.iter()
                        .any(|l| l.contains(" o") || l.ends_with(".o") || l.contains("scan o")),
                    "{dialect:?} {analyze}: {all:?}"
                );
                if analyze {
                    assert!(!plan.summary.is_empty(), "{dialect:?}: no summary");
                }
                seen.push(format!(
                    "{dialect:?}{}",
                    if analyze { " measured" } else { "" }
                ));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("plans read: {seen:?}");
    }

    /// Against a real server, with the driver built next to the app:
    /// `ARDOISE_DB_DRIVER=target/debug/ardoise-db-postgres
    /// SE_PG_TEST=127.0.0.1:55432:shop:dev:secret cargo test live_postgres
    /// -- --ignored`.
    #[test]
    #[ignore]
    fn live_postgres_is_read_through_the_driver() {
        let Ok(spec) = std::env::var("SE_PG_TEST") else {
            return;
        };
        let p: Vec<&str> = spec.split(':').collect();
        let target = Target {
            host: p[0].into(),
            port: p[1].parse().unwrap(),
            database: p[2].into(),
            user: p[3].into(),
            password: p[4].into(),
            ..Target::default()
        };
        let params = Params {
            target,
            scope: Scope::default(),
            driver: String::new(),
            browse: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(probe_driver_of(protocol::Dialect::Postgres, String::new()).await, Driver::Ready);
            let version = test(params.clone()).await.result.unwrap();
            assert!(version.starts_with("PostgreSQL"), "{version}");
            let databases = tree(params.clone()).await.result.unwrap();
            assert_eq!(databases.len(), 1);
            let schemas = &databases[0].schemas;
            let public = schemas.iter().find(|s| s.name == "public").unwrap();
            assert!(public.tables.iter().any(|t| t.name == "customers"));
            let sales = schemas.iter().find(|s| s.name == "sales").unwrap();
            assert_eq!(sales.tables[0].name, "Order Items");
            // Every database, then a filter on the tables.
            let mut everything = params.clone();
            everything.scope.pattern = "*:*".into();
            assert!(tree(everything).await.result.unwrap().len() >= 2);
            let mut filtered = params.clone();
            filtered.scope.object_filter = "table:-cust.*".into();
            let shown = tree(filtered).await.result.unwrap();
            let public = shown[0]
                .schemas
                .iter()
                .find(|s| s.name == "public")
                .unwrap();
            assert!(public.tables.iter().all(|t| t.name != "customers"));
            let page = rows(params.clone(), tref("public", "customers"), at(0))
            .await
                .result
                .unwrap();
            assert_eq!(page.rows.len() as u64, DEFAULT_PAGE_SIZE);
            assert!(page.has_more);
            assert_eq!(page.columns[0].name, "id");
            let last = rows(params.clone(), tref("public", "customers"), at(1000))
            .await
                .result
                .unwrap();
            assert_eq!(last.rows.len(), 200);
            assert!(!last.has_more);
            assert_eq!(last.rows[0][0].as_deref(), Some("1001"));
            // The rows of a query show as those of a table: the types by
            // their names, a boolean in full.
            let mut asked = at(0);
            asked.sql = Some("SELECT id, vip, country FROM customers WHERE id = 1".into());
            let result = rows(params.clone(), tref("public", ""), asked)
                .await
                .result
                .unwrap();
            let kinds: Vec<&str> = result.columns.iter().map(|c| c.kind.as_str()).collect();
            assert_eq!(kinds, ["integer", "boolean", "character"]);
            assert!(matches!(result.rows[0][1].as_deref(), Some("true" | "false")));
            // Names that need quoting.
            let odd = rows(params.clone(), tref("sales", "Order Items"), at(0))
            .await
                .result
                .unwrap();
            assert_eq!(odd.rows.len(), 2);
            let missing = rows(params.clone(), tref("public", "nope"), at(0))
            .await;
            assert!(missing.result.unwrap_err().contains("no such table"));
            let mut bad = params.clone();
            bad.target.password = "wrong".into();
            assert!(test(bad).await.result.unwrap_err().contains("password"));
            // Read only, a time zone and a script that fails.
            let mut set = params.clone();
            set.target.read_only = true;
            set.target.time_zone = "Europe/Paris".into();
            set.target.startup_script = "SELECT 1".into();
            assert!(test(set.clone()).await.result.is_ok());
            set.target.startup_script = "SELEKT nope".into();
            assert!(test(set).await.result.unwrap_err().contains("startup script"));
            // Filter, sort, and changes in a table of its own (made through
            // the startup script, which can run any SQL).
            let mut setup = params.clone();
            setup.target.startup_script = "DROP TABLE IF EXISTS live_items; \
                CREATE TABLE live_items (id int primary key, label text, due date, score numeric(8,2)); \
                INSERT INTO live_items VALUES (1,'a','2026-01-05',1.5),(2,'b','2026-02-10',2.5),(3,'c',NULL,9.99);"
                .into();
            test(setup).await.result.unwrap();
            let table = tref("public", "live_items");
            let query = Query {
                limit: 10,
                filter: "score > 2".into(),
                order: vec![("score".into(), true)],
                ..Query::default()
            };
            let filtered = rows(params.clone(), table.clone(), query).await
                .result
                .unwrap();
            assert_eq!(filtered.rows.len(), 2);
            assert_eq!(filtered.rows[0][0].as_deref(), Some("3"));
            assert_eq!(filtered.primary_key, vec!["id".to_string()]);
            assert!(filtered.editable);
            assert!(!filtered.columns[0].nullable && filtered.columns[1].nullable);
            // The conditions the search and the column fields make run as they are.
            let mut found = TableTab::new(1, "shop".into(), "public".into(), "live_items".into(), 10);
            found.page = Some(filtered.clone());
            found.search = "B".into();
            found.column_filters.insert("score".into(), "> 2".into());
            found.column_filters.insert("due".into(), "!null".into());
            let one = rows(params.clone(), table.clone(), found.query(0)).await.result.unwrap();
            assert_eq!(one.rows.len(), 1, "{}", found.where_clause());
            assert_eq!(one.rows[0][0].as_deref(), Some("2"));
            found.search = "no such text".into();
            found.column_filters.clear();
            let none = rows(params.clone(), table.clone(), found.query(0)).await.result.unwrap();
            assert!(none.rows.is_empty());
            let bad_filter = Query {
                limit: 10,
                filter: "nope = 1".into(),
                ..Query::default()
            };
            assert!(rows(params.clone(), table.clone(), bad_filter)
                .await
                .result
                .is_err());
            // A pending edit, a NULL and a date, then a deletion.
            let mut pending = grid::Pending::default();
            pending.set(&filtered, 1, 1, Some("B".into()));
            pending.set(&filtered, 1, 2, Some("2026-12-25".into()));
            pending.set(&filtered, 0, 3, None);
            let changes = pending.changes(&filtered);
            assert_eq!(
                apply(None, params.clone(), table.clone(), changes).await.result,
                Ok(2)
            );
            let all = Query {
                limit: 10,
                order: vec![("id".into(), false)],
                ..Query::default()
            };
            let after = rows(params.clone(), table.clone(), all.clone())
                .await
                .result
                .unwrap();
            assert_eq!(after.rows[1][1].as_deref(), Some("B"));
            assert_eq!(after.rows[1][2].as_deref(), Some("2026-12-25"));
            assert_eq!(after.rows[2][3], None);
            let mut gone = grid::Pending::default();
            gone.delete(&after, 0);
            let removed = apply(None, params.clone(), table.clone(), gone.changes(&after))
                .await
                .result;
            assert_eq!(removed, Ok(1));
            // The same row again: nothing to delete, and nothing is done.
            let again = apply(None, params.clone(), table.clone(), gone.changes(&after))
                .await
                .result;
            assert!(again.unwrap_err().contains("0 rows"));
            let left = rows(params.clone(), table.clone(), all.clone()).await
                .result
                .unwrap();
            assert_eq!(left.rows.len(), 2);
            // Rows that are added: what is given, the rest left to the defaults,
            // all or none.
            let before = rows(params.clone(), table.clone(), all.clone())
                .await
                .result
                .unwrap();
            let mut added = grid::Pending::default();
            let first = added.add_row(&before);
            added.set(&before, first, 0, Some("10".into()));
            added.set(&before, first, 1, Some("ten".into()));
            added.set(&before, first, 2, Some("2026-10-10".into()));
            let second = added.add_row(&before);
            added.set(&before, second, 0, Some("11".into()));
            added.set(&before, second, 1, None);
            let done = apply(None, params.clone(), table.clone(), added.changes(&before)).await;
            assert_eq!(done.result, Ok(2));
            let after_add = rows(params.clone(), table.clone(), all.clone())
                .await
                .result
                .unwrap();
            assert_eq!(after_add.rows.len(), before.rows.len() + 2);
            let ten = after_add
                .rows
                .iter()
                .find(|r| r[0].as_deref() == Some("10"))
                .unwrap();
            assert_eq!(ten[1].as_deref(), Some("ten"));
            assert_eq!(ten[2].as_deref(), Some("2026-10-10"));
            // The second row failed to be NULL? It was given NULL: it is there.
            assert!(after_add
                .rows
                .iter()
                .any(|r| r[0].as_deref() == Some("11") && r[1].is_none()));
            // One of the two breaks a rule (the same key): none is added.
            let mut clash = grid::Pending::default();
            let fresh = clash.add_row(&after_add);
            clash.set(&after_add, fresh, 0, Some("12".into()));
            let again = clash.add_row(&after_add);
            clash.set(&after_add, again, 0, Some("10".into()));
            let refused = apply(None, params.clone(), table.clone(), clash.changes(&after_add)).await;
            assert!(refused.result.is_err());
            let still = rows(params.clone(), table.clone(), all.clone())
                .await
                .result
                .unwrap();
            assert_eq!(still.rows.len(), after_add.rows.len());
            // A table with no key: its rows are found by their place, and must
            // still have the values they were read with.
            let mut nokey = params.clone();
            nokey.target.startup_script = "DROP TABLE IF EXISTS live_nokey; \
                CREATE TABLE live_nokey (a int, b text); \
                INSERT INTO live_nokey VALUES (1,'x'),(1,'x'),(2,NULL)"
                .into();
            test(nokey).await.result.unwrap();
            let loose = tref("public", "live_nokey");
            let page = rows(params.clone(), loose.clone(), at(0))
                .await
                .result
                .unwrap();
            assert!(page.editable && page.primary_key.is_empty());
            assert_eq!(page.ctids.len(), 3);
            // One of two identical rows is changed, the other left alone.
            let mut pending = grid::Pending::default();
            pending.set(&page, 0, 1, Some("changed".into()));
            pending.delete(&page, 2);
            let done = apply(None, params.clone(), loose.clone(), pending.changes(&page)).await;
            assert_eq!(done.result, Ok(2));
            assert!(done.executed.iter().any(|e| e.sql.contains("ctid")));
            let after = rows(params.clone(), loose.clone(), at(0))
                .await
                .result
                .unwrap();
            let mut seen: Vec<(Option<String>, Option<String>)> = after
                .rows
                .iter()
                .map(|r| (r[0].clone(), r[1].clone()))
                .collect();
            seen.sort();
            assert_eq!(
                seen,
                vec![
                    (Some("1".into()), Some("changed".into())),
                    (Some("1".into()), Some("x".into()))
                ]
            );
            // The row was changed by someone else since it was read: not touched.
            let mut stale = grid::Pending::default();
            stale.set(&after, 0, 1, Some("mine".into()));
            let mut other = params.clone();
            other.target.startup_script = "UPDATE live_nokey SET b = 'theirs'".into();
            test(other).await.result.unwrap();
            let refused = apply(None, params.clone(), loose.clone(), stale.changes(&after)).await;
            assert!(refused.result.unwrap_err().contains("0 rows"));
            // A row added to a table that has no key.
            let current = rows(params.clone(), loose.clone(), at(0))
                .await
                .result
                .unwrap();
            let mut added = grid::Pending::default();
            let new = added.add_row(&current);
            added.set(&current, new, 0, Some("7".into()));
            assert_eq!(
                apply(None, params.clone(), loose.clone(), added.changes(&current))
                    .await
                    .result,
                Ok(1)
            );
            // The table designer: what is edited becomes statements that, run in
            // one transaction, bring the table there.
            let mut ddl = params.clone();
            ddl.target.startup_script = "DROP TABLE IF EXISTS live_ddl2; DROP TABLE IF EXISTS live_ddl; \
                CREATE TABLE live_ddl (id serial PRIMARY KEY, label text NOT NULL, score numeric(8,2), flag boolean DEFAULT true); \
                INSERT INTO live_ddl (label, score) VALUES ('a', 1.5), ('b', 2)"
                .into();
            test(ddl).await.result.unwrap();
            let before = structure(params.clone(), tref("public", "live_ddl"))
                .await
                .result
                .unwrap();
            assert_eq!(before.columns.len(), 4);
            assert_eq!(before.constraints[0].kind, protocol::ConstraintKind::Primary);
            let mut designer =
                designer::Designer::new(1, "shop".into(), "public".into(), "live_ddl".into());
            designer.load(before);
            designer.columns[2].name = "points".into();
            designer.columns[2].kind = "integer".into();
            designer.columns[1].nullable = true;
            // Retyped with a default: the default goes and comes back.
            designer.columns[3].kind = "text".into();
            designer.columns[3].default = "'yes'".into();
            designer.add_column();
            let note = designer.columns.last_mut().unwrap();
            note.name = "note".into();
            note.kind = "varchar(20)".into();
            note.default = "'none'".into();
            note.comment = "a note".into();
            designer.add_constraint(protocol::ConstraintKind::Unique);
            designer.constraints.last_mut().unwrap().columns = "label".into();
            designer.add_constraint(protocol::ConstraintKind::Check);
            designer.constraints.last_mut().unwrap().expr = "points >= 0".into();
            designer.add_index();
            let index = designer.indexes.last_mut().unwrap();
            index.columns = "points, label".into();
            index.name = "live_ddl_points_idx".into();
            designer.comment = "ddl test".into();
            designer.name = "live_ddl2".into();
            assert_eq!(designer.problem(), None);
            let mut all = vec!["BEGIN".to_string()];
            all.extend(designer.statements());
            all.push("COMMIT".to_string());
            let ran = run_statements_in(params.clone(), String::new(), all).await;
            let ran = ran.result.unwrap();
            assert_eq!(ran.failed, None, "{:?}", designer.statements());
            let after = structure(params.clone(), tref("public", "live_ddl2"))
                .await
                .result
                .unwrap();
            let names: Vec<&str> = after.columns.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, vec!["id", "label", "points", "flag", "note"]);
            assert_eq!(after.columns[2].kind, "integer");
            assert!(after.columns[1].nullable);
            assert_eq!(after.columns[3].kind, "text");
            assert_eq!(after.columns[3].default.as_deref(), Some("'yes'::text"));
            assert_eq!(after.columns[4].comment, "a note");
            assert_eq!(after.comment, "ddl test");
            assert!(after
                .constraints
                .iter()
                .any(|c| c.kind == protocol::ConstraintKind::Unique));
            assert!(after
                .constraints
                .iter()
                .any(|c| c.kind == protocol::ConstraintKind::Check));
            assert_eq!(after.indexes.len(), 1);
            // The data went along, converted.
            let moved = rows(params.clone(), tref("public", "live_ddl2"), at(0))
                .await
                .result
                .unwrap();
            assert_eq!(moved.rows.len(), 2);
            // One statement fails: nothing of the transaction stays.
            let failed = run_statements_in(
                params.clone(),
                String::new(),
                vec![
                    "BEGIN".into(),
                    "ALTER TABLE live_ddl2 ADD COLUMN extra int".into(),
                    "ALTER TABLE live_ddl2 ADD COLUMN label text".into(),
                    "COMMIT".into(),
                ],
            )
            .await
            .result
            .unwrap();
            assert_eq!(failed.failed.as_ref().map(|f| f.0), Some(2));
            let still = structure(params.clone(), tref("public", "live_ddl2"))
                .await
                .result
                .unwrap();
            assert!(still.columns.iter().all(|c| c.name != "extra"));
            // Constraints and indexes are edited in place, a type is converted with
            // an expression, a table moves to another schema.
            let mut setup = params.clone();
            setup.target.startup_script = "DROP SCHEMA IF EXISTS live_arch CASCADE; \
                DROP TABLE IF EXISTS live_child; DROP TABLE IF EXISTS live_parent; \
                DROP FUNCTION IF EXISTS live_fn(int); DROP TYPE IF EXISTS live_mood; \
                DROP SEQUENCE IF EXISTS live_seq; CREATE SCHEMA live_arch; \
                CREATE TABLE live_parent (id int PRIMARY KEY); \
                CREATE TABLE live_child (id serial PRIMARY KEY, parent_id int, qty text, \
                    CONSTRAINT live_child_fk FOREIGN KEY (parent_id) REFERENCES live_parent(id) \
                        ON UPDATE CASCADE DEFERRABLE, \
                    CONSTRAINT live_child_qty CHECK (qty <> '')); \
                CREATE INDEX live_child_idx ON live_child (parent_id); \
                INSERT INTO live_parent VALUES (1); \
                INSERT INTO live_child (parent_id, qty) VALUES (1, '12'); \
                CREATE FUNCTION live_fn(a int) RETURNS int LANGUAGE sql AS 'SELECT a'; \
                CREATE TYPE live_mood AS ENUM ('ok', 'ko'); CREATE SEQUENCE live_seq"
                .into();
            test(setup).await.result.unwrap();
            let child = structure(params.clone(), tref("public", "live_child"))
                .await
                .result
                .unwrap();
            let parent = structure(params.clone(), tref("public", "live_parent"))
                .await
                .result
                .unwrap();
            assert_eq!(parent.referenced_by.len(), 1);
            assert_eq!(parent.referenced_by[0].table, "live_child");
            let mut edit =
                designer::Designer::new(1, "shop".into(), "public".into(), "live_child".into());
            edit.load(child.clone());
            assert!(edit.constraints.iter().all(designer::EditConstraint::editable));
            let fk = edit
                .constraints
                .iter_mut()
                .find(|c| c.kind == protocol::ConstraintKind::Foreign)
                .unwrap();
            // The part of the definition that is not edited stays.
            assert_eq!(fk.extra, "ON UPDATE CASCADE DEFERRABLE");
            fk.on_delete = "CASCADE".into();
            let check = edit
                .constraints
                .iter_mut()
                .find(|c| c.kind == protocol::ConstraintKind::Check)
                .unwrap();
            check.expr = "qty <> 0".into();
            edit.indexes[0].name = "live_child_parent_idx".into();
            edit.columns[2].kind = "integer".into();
            edit.columns[2].using = "qty::integer * 2".into();
            edit.schema_to = "live_arch".into();
            let mut all = vec!["BEGIN".to_string()];
            all.extend(edit.statements());
            all.push("COMMIT".to_string());
            let ran = run_statements_in(params.clone(), String::new(), all)
                .await
                .result
                .unwrap();
            assert_eq!(ran.failed, None, "{:?}", edit.statements());
            let moved = structure(params.clone(), tref("live_arch", "live_child"))
                .await
                .result
                .unwrap();
            let fk = moved
                .constraints
                .iter()
                .find(|c| c.kind == protocol::ConstraintKind::Foreign)
                .unwrap();
            assert!(fk.definition.contains("ON DELETE CASCADE"), "{}", fk.definition);
            assert!(fk.definition.contains("ON UPDATE CASCADE"), "{}", fk.definition);
            assert!(fk.definition.contains("DEFERRABLE"), "{}", fk.definition);
            assert_eq!(moved.indexes[0].name, "live_child_parent_idx");
            assert_eq!(moved.columns[2].kind, "integer");
            let converted = rows(params.clone(), tref("live_arch", "live_child"), at(0))
                .await
                .result
                .unwrap();
            assert_eq!(converted.rows[0][2].as_deref(), Some("24"));
            // What the DDL says makes the table again.
            let ddl_text = ddl::table_ddl("live_arch", "live_child", &moved);
            let recreated = run_statements_in(
                params.clone(),
                String::new(),
                vec!["DROP TABLE live_arch.live_child".into(), ddl_text],
            )
            .await
            .result
            .unwrap();
            assert_eq!(recreated.failed, None);
            let again = structure(params.clone(), tref("live_arch", "live_child"))
                .await
                .result
                .unwrap();
            assert_eq!(again.columns, moved.columns);
            assert_eq!(again.constraints, moved.constraints);
            assert_eq!(again.indexes, moved.indexes);
            // The tree knows the functions, the sequences and the types.
            let databases = tree(params.clone()).await.result.unwrap();
            let public = databases[0]
                .schemas
                .iter()
                .find(|s| s.name == "public")
                .unwrap();
            assert!(public.routines.iter().any(|r| r.name == "live_fn" && r.args == "a integer"));
            assert!(public.types.iter().any(|t| t == "live_mood"));
            assert!(public.sequences.iter().any(|n| n == "live_seq"));
            // The sequence of a serial column belongs to its table.
            assert!(public.sequences.iter().all(|n| !n.ends_with("_id_seq")));
            // A table is made in the new schema from the designer.
            let mut fresh = designer::Designer::for_new_table(1, "shop".into(), "live_arch".into());
            fresh.name = "live_made".into();
            fresh.add_column();
            let c = fresh.columns.last_mut().unwrap();
            c.name = "total".into();
            c.kind = "numeric(10,2)".into();
            c.default = "0".into();
            c.comment = "what is due".into();
            fresh.add_index();
            fresh.indexes.last_mut().unwrap().columns = "total".into();
            assert_eq!(fresh.problem(), None);
            let mut all = vec!["BEGIN".to_string()];
            all.extend(fresh.statements());
            all.push("COMMIT".to_string());
            let ran = run_statements_in(params.clone(), String::new(), all)
                .await
                .result
                .unwrap();
            assert_eq!(ran.failed, None, "{:?}", fresh.statements());
            let made = structure(params.clone(), tref("live_arch", "live_made"))
                .await
                .result
                .unwrap();
            assert_eq!(made.columns[0].name, "id");
            assert_eq!(made.columns[1].comment, "what is due");
            assert_eq!(made.indexes.len(), 1);
            // A statement that runs too long is stopped by the server.
            let mut slow = params.clone();
            slow.target.query_timeout = 1;
            let stopped = run_statements_in(slow, String::new(), vec!["DO $$ BEGIN PERFORM pg_sleep(5); END $$".into()])
                .await
                .result
                .unwrap();
            assert!(
                stopped.failed.as_ref().is_some_and(|f| f.1.contains("timeout")),
                "{:?}",
                stopped.failed
            );
            let mut cleanup = params.clone();
            cleanup.target.startup_script = "DROP SCHEMA IF EXISTS live_arch CASCADE; \
                DROP TABLE IF EXISTS live_parent; DROP FUNCTION IF EXISTS live_fn(int); \
                DROP TYPE IF EXISTS live_mood; DROP SEQUENCE IF EXISTS live_seq"
                .into();
            test(cleanup).await.result.unwrap();
            // All the rows go, the table stays; then the table is dropped.
            let confirm = |action, cascade| Confirm {
                conn: 1,
                database: String::new(),
                schema: "public".into(),
                table: "live_ddl2".into(),
                kind: Kind::Table,
                dialect: protocol::Dialect::Postgres,
                action,
                cascade,
                running: false,
                error: None,
            };
            let emptied = run_statements_in(
                params.clone(),
                String::new(),
                vec![confirm(ConfirmAction::Empty, false).statement()],
            )
            .await
            .result
            .unwrap();
            assert_eq!(emptied.results[0].affected, 2);
            let none = rows(params.clone(), tref("public", "live_ddl2"), at(0))
                .await
                .result
                .unwrap();
            assert!(none.rows.is_empty());
            assert_eq!(
                confirm(ConfirmAction::Drop, true).statement(),
                "DROP TABLE \"public\".\"live_ddl2\" CASCADE"
            );
            let dropped = run_statements_in(
                params.clone(),
                String::new(),
                vec![confirm(ConfirmAction::Drop, false).statement()],
            )
            .await
            .result
            .unwrap();
            assert_eq!(dropped.failed, None);
            assert!(structure(params.clone(), tref("public", "live_ddl2"))
                .await
                .result
                .is_err());
            let mut cleanup = params.clone();
            cleanup.target.startup_script =
                "DROP TABLE live_items; DROP TABLE live_nokey".into();
            test(cleanup).await.result.unwrap();
            // Queries: a select, an update, a failure; one session.
            let ran = run_statements(
                params.clone(),
                vec![
                    "CREATE TEMP TABLE live_tmp (a int, b text)".into(),
                    "INSERT INTO live_tmp VALUES (1,'x'),(2,NULL)".into(),
                    "SELECT a, b FROM live_tmp ORDER BY a".into(),
                    "UPDATE live_tmp SET b = 'y' WHERE a = 2".into(),
                    "SELEKT 1".into(),
                    "SELECT 99".into(),
                ],
            )
            .await;
            // What ran is in the log, the failure too (the SELECT is logged
            // with its first rows; the tab that pages it reads them again).
            assert_eq!(ran.executed.len(), 5);
            assert!(ran.executed[4].error.is_some());
            assert_eq!(ran.executed[1].rows, Some(2));
            let ran = ran.result.unwrap();
            assert_eq!(ran.results.len(), 4);
            assert_eq!(ran.failed.as_ref().map(|f| f.0), Some(4));
            let select = &ran.results[2];
            // A statement after it writes the same table: it is not left to
            // the tab (that would read the rows as the UPDATE left them).
            assert!(select.has_rows && !select.deferred);
            assert_eq!(select.rows.len(), 2);
            assert_eq!(select.columns, vec!["a".to_string(), "b".to_string()]);
            assert!(!ran.results[3].has_rows);
            assert_eq!(ran.results[3].affected, 1);
            // The rows of a table are in the log too, as plain SQL (what the
            // driver runs to know the table is marked).
            let shown = rows(params.clone(), tref("public", "customers"), at(0)).await;
            let user: Vec<&Executed> = shown.executed.iter().filter(|e| !e.internal).collect();
            assert_eq!(user.len(), 1);
            assert!(user[0].sql.starts_with("SELECT * FROM \"public\".\"customers\""));
            assert_eq!(user[0].rows, Some(DEFAULT_PAGE_SIZE));
            assert!(shown.executed.iter().any(|e| e.internal));
            // A query's rows: paged, sorted, filtered, and editable when they
            // come from one table with its key.
            let query = |filter: &str, order: Vec<(String, bool)>, sql: &str| Query {
                limit: 2,
                filter: filter.into(),
                order,
                sql: Some(sql.into()),
                ..Query::default()
            };
            let result = rows(
                params.clone(),
                tref("", ""),
                query(
                    "id > 3",
                    vec![("score".into(), true)],
                    "SELECT id, name, score FROM customers",
                ),
            )
            .await
            .result
            .unwrap();
            assert_eq!(result.rows.len(), 2);
            assert!(result.has_more && result.editable);
            assert_eq!(result.primary_key, vec!["id".to_string()]);
            assert_eq!(result.source.as_ref().map(|s| s.table.as_str()), Some("customers"));
            // A join, an alias or an aggregate give rows that cannot be changed.
            for sql in [
                "SELECT id AS ident, name FROM customers",
                "SELECT count(*) FROM customers",
            ] {
                let page = rows(params.clone(), tref("", ""), query("", vec![], sql))
                    .await
                    .result
                    .unwrap();
                assert!(!page.editable, "{sql}");
            }
            // The columns of the tables, for the completion.
            let columns = table_columns(params.clone(), String::new()).await;
            assert!(columns.executed.iter().all(|e| e.internal));
            let catalog = columns.result.unwrap();
            assert!(catalog
                .columns
                .iter()
                .any(|c| c.table == "customers" && c.name == "email" && c.schema == "public"));
            // The foreign keys come with them, columns in order.
            assert!(catalog.foreign_keys.iter().any(|f| f.table == "items"
                && f.ref_table == "customers"
                && !f.columns.is_empty()
                && f.columns.len() == f.ref_columns.len()));
            // A table copied elsewhere, with its rows, its keys and its indexes.
            let _ = run_statements(
                params.clone(),
                vec!["DROP SCHEMA IF EXISTS live_copy CASCADE".into()],
            )
            .await;
            let copied = copy_table(
                params.clone(),
                params.clone(),
                tref("public", "customers"),
                tref("live_copy", "customers2"),
                true,
            )
            .await;
            assert_eq!(copied.result, Ok(1200));
            assert!(!copied.source_log.is_empty() && !copied.dest_log.is_empty());
            let copy_rows = rows(
                params.clone(),
                tref("live_copy", "customers2"),
                Query {
                    limit: 5,
                    order: vec![("id".into(), true)],
                    ..Query::default()
                },
            )
            .await
            .result
            .unwrap();
            // Same rows, same key, and still a working sequence.
            assert_eq!(copy_rows.primary_key, vec!["id".to_string()]);
            let original = rows(
                params.clone(),
                tref("public", "customers"),
                Query {
                    limit: 5,
                    order: vec![("id".into(), true)],
                    ..Query::default()
                },
            )
            .await
            .result
            .unwrap();
            assert_eq!(copy_rows.rows, original.rows);
            // A name that is taken is an error, and the other table is untouched.
            let again = copy_table(
                params.clone(),
                params.clone(),
                tref("public", "customers"),
                tref("live_copy", "customers2"),
                false,
            )
            .await;
            assert!(again.result.is_err());
            let cleaned = run_statements(
                params.clone(),
                vec!["DROP SCHEMA live_copy CASCADE".into()],
            )
            .await;
            assert!(cleaned.result.unwrap().failed.is_none());
            // A file into a table, all or none.
            let dir = tempfile::tempdir().unwrap();
            let csv = dir.path().join("in.csv");
            std::fs::write(&csv, "n;label\n7;\"a;b\"\n8;\n").unwrap();
            let made = run_statements(
                params.clone(),
                vec![
                    "DROP TABLE IF EXISTS live_import".into(),
                    "CREATE TABLE live_import (id int primary key, label text)".into(),
                ],
            )
            .await;
            assert!(made.result.unwrap().failed.is_none());
            let items = tref("public", "live_import");
            let spec = |kind: &str| protocol::ImportSpec {
                format: "csv".into(),
                delimiter: ";".into(),
                header: true,
                file_columns: 2,
                empty_null: true,
                encoding: "UTF-8".into(),
                mapping: vec![
                    protocol::ImportColumn {
                        index: 0,
                        column: "id".into(),
                        kind: kind.into(),
                        ..Default::default()
                    },
                    protocol::ImportColumn {
                        index: 1,
                        column: "label".into(),
                        kind: "text".into(),
                        ..Default::default()
                    },
                ],
            };
            let done = import_file(
                params.clone(),
                items.clone(),
                csv.to_string_lossy().to_string(),
                spec("integer"),
            )
            .await;
            assert_eq!(done.result.unwrap(), 2);
            // A value that is not of the type: nothing is imported.
            std::fs::write(&csv, "n;label\n9;ok\nten;bad\n").unwrap();
            let failed = import_file(
                params.clone(),
                items.clone(),
                csv.to_string_lossy().to_string(),
                spec("integer"),
            )
            .await;
            assert!(failed.result.is_err());
            let kept = rows(
                params.clone(),
                items.clone(),
                Query {
                    limit: 100,
                    ..Query::default()
                },
            )
            .await
            .result
            .unwrap();
            assert_eq!(kept.rows.len(), 2);
            assert_eq!(kept.rows[0][1].as_deref(), Some("a;b"));
            assert_eq!(kept.rows[1][1], None);
            let dropped =
                run_statements(params.clone(), vec!["DROP TABLE live_import".into()]).await;
            assert!(dropped.result.unwrap().failed.is_none());
            // The health: sizes, dead rows, and an index nobody reads.
            let state = health(params.clone(), "shop".into()).await;
            assert!(state.executed.iter().all(|e| e.internal));
            let state = state.result.unwrap();
            assert!(state.database_size > 0);
            let customers = state.tables.iter().find(|t| t.name == "customers").unwrap();
            assert!(customers.total_size >= customers.table_size && customers.rows > 0);
            assert!(state.indexes.iter().any(|i| i.name == "customers_pkey" && i.primary));
            // The columns that take their values from a list.
            let listed = table_choices(params.clone(), tref("public", "items")).await;
            assert!(listed.executed.iter().all(|e| e.internal));
            let listed = listed.result.unwrap();
            let fk = listed.iter().find(|c| c.kind == "fk").expect("a foreign key");
            assert!(!fk.values.is_empty() && fk.values.len() <= protocol::MAX_CHOICES);
            // TLS asked of a server that has none.
            let mut tls = params;
            tls.target.ssl.mode = SslMode::Require;
            assert!(test(tls).await.result.is_err());
        });
    }
}

#[cfg(test)]
mod other_systems_tests {
    use super::*;

    /// The SQLite driver, built by Cargo next to the test program.
    fn sqlite_driver() -> Option<PathBuf> {
        // Next to the test program, or higher: Cargo may keep the test
        // programs in a folder of their own under `target/debug`.
        let exe = std::env::current_exe().ok()?;
        exe.ancestors()
            .skip(1)
            .map(|dir| dir.join("ardoise-db-sqlite"))
            .find(|built| built.is_file())
    }

    #[test]
    fn a_duckdb_file_is_read_changed_and_searched_through_the_apps_own_calls() {
        let exe = std::env::current_exe().unwrap();
        let Some(driver) = exe
            .ancestors()
            .skip(1)
            .map(|dir| dir.join("ardoise-db-duckdb"))
            .find(|built| built.is_file())
        else {
            eprintln!("the DuckDB driver is not built: skipped");
            return;
        };
        std::env::set_var("ARDOISE_DB_DRIVER_DUCKDB", &driver);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shop.duckdb");
        duckdb::Connection::open(&file)
            .unwrap()
            .execute_batch(
                "CREATE TABLE pets (id INTEGER PRIMARY KEY, name VARCHAR);
                 INSERT INTO pets VALUES (1, 'Rex'), (2, 'Tom');",
            )
            .unwrap();
        let connection = Connection {
            dialect: protocol::Dialect::Duckdb,
            database: file.to_string_lossy().into_owned(),
            ..Connection::default()
        };
        let params = Params {
            target: connection.target(String::new(), String::new()),
            scope: connection.scope.clone(),
            driver: String::new(),
            browse: Some(Live::default()),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(
                probe_driver_of(protocol::Dialect::Duckdb, String::new()).await,
                Driver::Ready,
                "the driver answers the protocol of the app"
            );
            let version = test(params.clone()).await.result.unwrap();
            assert!(version.starts_with("DuckDB"), "{version}");
            let databases = tree(params.clone()).await.result.unwrap();
            assert_eq!(databases[0].schemas[0].tables[0].name, "pets");
            let table = TableRef {
                database: String::new(),
                schema: "main".into(),
                table: "pets".into(),
            };
            let done = apply(
                None,
                params.clone(),
                table.clone(),
                vec![protocol::Change {
                    kind: protocol::ChangeKind::Update,
                    key: vec![("id".into(), "2".into())],
                    set: vec![("name".into(), Some("Tommy".into()))],
                    original: Vec::new(),
                }],
            )
            .await;
            assert_eq!(done.result.unwrap(), 1);
            let page = rows(
                params.clone(),
                table.clone(),
                Query {
                    limit: 10,
                    filter: "name = 'Tommy'".into(),
                    ..Query::default()
                },
            )
            .await
            .result
            .unwrap();
            assert_eq!(page.rows.len(), 1);
            // The console has a session of its own, and what is run once has
            // none: on the same file, they must not lock each other out.
            let ran = run_with(
                Some(Live::default()),
                params.clone(),
                String::new(),
                vec!["INSERT INTO pets VALUES (3, 'Ida')".into()],
                false,
            )
            .await
            .result
            .unwrap();
            assert!(ran.failed.is_none(), "{:?}", ran.failed);
            let once = run_statements(params.clone(), vec!["DELETE FROM pets WHERE id = 3".into()])
                .await
                .result
                .unwrap();
            assert!(once.failed.is_none(), "{:?}", once.failed);
            assert!(test(params.clone()).await.result.is_ok());
            // What was changed is found by the search in every table.
            let found = search_all(params.clone(), String::new(), String::new(), "tommy".into())
                .await
                .unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].table.as_str(), found[0].count), ("pets", 1));
        });
    }

    /// A SQLite table whose column changes is made again by the designer: its
    /// rows, its index, its trigger stay; the rows of another table that
    /// point to it are not deleted; a change that fails leaves it all as it
    /// was.
    #[test]
    fn a_sqlite_table_is_made_again_by_the_designer_and_keeps_what_it_had() {
        let Some(driver) = sqlite_driver() else {
            eprintln!("the SQLite driver is not built: skipped");
            return;
        };
        std::env::set_var("ARDOISE_DB_DRIVER_SQLITE", &driver);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shop.db");
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, city TEXT, note TEXT);
             CREATE INDEX by_city ON customers (city);
             CREATE TABLE log (what TEXT);
             CREATE TRIGGER noted AFTER INSERT ON customers BEGIN INSERT INTO log VALUES ('in'); END;
             CREATE VIEW cities AS SELECT city FROM customers;
             CREATE TABLE orders (id INTEGER PRIMARY KEY,
                 customer_id INTEGER REFERENCES customers (id) ON DELETE CASCADE);
             INSERT INTO customers VALUES (1, 'Lyon', NULL), (2, 'Paris', 'x');
             INSERT INTO orders VALUES (10, 1), (11, 2);
             DELETE FROM log;",
        )
        .unwrap();
        drop(conn);
        let connection = Connection {
            dialect: protocol::Dialect::Sqlite,
            database: file.to_string_lossy().into_owned(),
            ..Connection::default()
        };
        let params = Params {
            target: connection.target(String::new(), String::new()),
            scope: connection.scope.clone(),
            driver: String::new(),
            browse: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let open = |params: Params| async move {
                let table = TableRef {
                    database: String::new(),
                    schema: "main".into(),
                    table: "customers".into(),
                };
                let found = structure(params, table).await;
                let mut d =
                    designer::Designer::new(1, "main".into(), "main".into(), "customers".into())
                        .for_dialect(protocol::Dialect::Sqlite);
                d.load(found.result.unwrap());
                d
            };
            // A change that fails (NOT NULL on a column that has a NULL):
            // nothing moves.
            let mut d = open(params.clone()).await;
            d.columns[2].nullable = false;
            assert!(d.own_transaction());
            let ran = run_with(None, params.clone(), String::new(), d.statements(), false)
                .await
                .result
                .unwrap();
            assert!(ran.failed.is_some(), "{:?}", d.statements());
            // Then the one that works: a new type and a new name.
            let mut d = open(params.clone()).await;
            assert_eq!(d.columns[1].kind, "TEXT", "the table is as it was");
            d.columns[1].kind = "VARCHAR(40)".into();
            d.columns[1].name = "town".into();
            let ran = run_with(None, params.clone(), String::new(), d.statements(), false)
                .await
                .result
                .unwrap();
            assert_eq!(ran.failed, None, "{:#?}", d.statements());
        });
        let conn = rusqlite::Connection::open(&file).unwrap();
        let one = |sql: &str| -> String {
            conn.query_row(sql, [], |r| r.get::<_, rusqlite::types::Value>(0))
                .map(|v| format!("{v:?}"))
                .unwrap()
        };
        assert_eq!(
            one("SELECT group_concat(town) FROM customers"),
            "Text(\"Lyon,Paris\")"
        );
        assert_eq!(
            one("SELECT count(*) FROM orders"),
            "Integer(2)",
            "no cascade"
        );
        assert_eq!(
            one("SELECT type FROM pragma_table_info('customers') WHERE name = 'town'"),
            "Text(\"VARCHAR(40)\")"
        );
        assert_eq!(
            one("SELECT count(*) FROM sqlite_master WHERE name IN ('by_city', 'noted')"),
            "Integer(2)"
        );
        assert_eq!(
            one("SELECT count(*) FROM sqlite_master WHERE name LIKE 'ardoise_%'"),
            "Integer(0)"
        );
        conn.execute("INSERT INTO customers (town) VALUES ('Nice')", [])
            .unwrap();
        assert_eq!(
            one("SELECT count(*) FROM log"),
            "Integer(1)",
            "the trigger runs"
        );
        assert_eq!(
            one("SELECT count(*) FROM pragma_foreign_key_check"),
            "Integer(0)"
        );
    }

    /// The designer changes the type, the NOT NULL and the default of a
    /// DuckDB column, and adds a primary key, through the DuckDB driver.
    #[test]
    fn a_duckdb_column_is_changed_by_the_designer() {
        let exe = std::env::current_exe().unwrap();
        let Some(driver) = exe
            .ancestors()
            .skip(1)
            .map(|dir| dir.join("ardoise-db-duckdb"))
            .find(|built| built.is_file())
        else {
            eprintln!("the DuckDB driver is not built: skipped");
            return;
        };
        std::env::set_var("ARDOISE_DB_DRIVER_DUCKDB", &driver);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shop.duckdb");
        drop(duckdb::Connection::open(&file).unwrap());
        let params = Params {
            target: Target {
                dialect: protocol::Dialect::Duckdb,
                database: file.to_string_lossy().into_owned(),
                ..Target::default()
            },
            scope: Scope::default(),
            driver: String::new(),
            browse: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let made = run_statements_in(
                params.clone(),
                String::new(),
                vec![
                    "CREATE TABLE items (id INTEGER NOT NULL, qty VARCHAR, note VARCHAR DEFAULT 'x')"
                        .into(),
                    "INSERT INTO items VALUES (1, '4', NULL), (2, '7', 'y')".into(),
                ],
            )
            .await
            .result
            .unwrap();
            assert_eq!(made.failed, None);
            let table = TableRef {
                database: String::new(),
                schema: "main".into(),
                table: "items".into(),
            };
            let found = structure(params.clone(), table.clone()).await.result.unwrap();
            let mut d = designer::Designer::new(1, String::new(), "main".into(), "items".into())
                .for_dialect(protocol::Dialect::Duckdb);
            d.load(found);
            d.columns[1].kind = "INTEGER".into();
            d.columns[1].nullable = false;
            d.columns[1].default = "0".into();
            d.columns[2].default = String::new();
            d.columns[2].comment = "a note".into();
            d.comment = "the items".into();
            d.add_constraint(protocol::ConstraintKind::Primary);
            d.constraints.last_mut().unwrap().columns = "id".into();
            assert_eq!(d.problem(), None);
            let ran = run_with(None, params.clone(), String::new(), d.statements(), true)
                .await
                .result
                .unwrap();
            assert_eq!(ran.failed, None, "{:#?}", d.statements());
            let after = structure(params.clone(), table).await.result.unwrap();
            let qty = &after.columns[1];
            assert_eq!(qty.kind, "INTEGER");
            assert!(!qty.nullable);
            assert_eq!(qty.default.as_deref(), Some("0"));
            assert_eq!(after.columns[2].default, None);
            assert_eq!(after.columns[2].comment, "a note");
            assert_eq!(after.comment, "the items");
            assert!(after
                .constraints
                .iter()
                .any(|c| c.kind == protocol::ConstraintKind::Primary));
            // What DuckDB cannot do is said, not tried.
            let mut d = designer::Designer::new(1, String::new(), "main".into(), "items".into())
                .for_dialect(protocol::Dialect::Duckdb);
            d.load(after);
            d.add_constraint(protocol::ConstraintKind::Check);
            d.constraints.last_mut().unwrap().expr = "qty > 0".into();
            assert_eq!(d.problem(), Some(designer::Problem::DuckdbConstraint));
            // A new table, in a schema of its own: its key numbers itself.
            let made = run_statements_in(
                params.clone(),
                String::new(),
                vec!["CREATE SCHEMA essai".into()],
            )
            .await
            .result
            .unwrap();
            assert_eq!(made.failed, None);
            let mut d = designer::Designer::for_new_table(1, String::new(), "essai".into())
                .for_dialect(protocol::Dialect::Duckdb);
            d.name = "notes".into();
            d.add_column();
            d.columns[1].name = "body".into();
            d.columns[1].kind = "VARCHAR".into();
            assert_eq!(d.problem(), None);
            let ran = run_with(None, params.clone(), String::new(), d.statements(), true)
                .await
                .result
                .unwrap();
            assert_eq!(ran.failed, None, "{:#?}", d.statements());
            let added = run_statements_in(
                params.clone(),
                String::new(),
                vec!["INSERT INTO essai.notes (body) VALUES ('a'), ('b')".into()],
            )
            .await
            .result
            .unwrap();
            assert_eq!(added.failed, None, "rows added without their id");
            let notes = TableRef {
                database: String::new(),
                schema: "essai".into(),
                table: "notes".into(),
            };
            let made = structure(params.clone(), notes).await.result.unwrap();
            assert!(made.columns[0]
                .default
                .as_deref()
                .is_some_and(|d| d.contains("nextval")));
        });
    }

    #[test]
    fn a_sqlite_file_is_read_changed_and_exported_through_the_apps_own_calls() {
        let Some(driver) = sqlite_driver() else {
            eprintln!("the SQLite driver is not built: skipped");
            return;
        };
        std::env::set_var("ARDOISE_DB_DRIVER_SQLITE", &driver);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shop.db");
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE pets (id INTEGER PRIMARY KEY, name TEXT, note TEXT);
             INSERT INTO pets VALUES (1, 'Rex', NULL), (2, 'O''Neil', '');",
        )
        .unwrap();
        let connection = Connection {
            dialect: protocol::Dialect::Sqlite,
            database: file.to_string_lossy().into_owned(),
            ..Connection::default()
        };
        let params = Params {
            target: connection.target(String::new(), String::new()),
            scope: connection.scope.clone(),
            driver: String::new(),
            browse: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(
                probe_driver_of(protocol::Dialect::Sqlite, String::new()).await,
                Driver::Ready,
                "the driver answers the protocol of the app"
            );
            let version = test(params.clone()).await;
            assert!(version.result.unwrap().starts_with("SQLite 3."));
            let databases = tree(params.clone()).await.result.unwrap();
            assert_eq!(databases[0].schemas[0].tables[0].name, "pets");
            let at = |offset| Query {
                offset,
                limit: 10,
                filter: String::new(),
                order: Vec::new(),
                sql: None,
            };
            let table = TableRef {
                database: String::new(),
                schema: "main".into(),
                table: "pets".into(),
            };
            let page = rows(params.clone(), table.clone(), at(0))
                .await
                .result
                .unwrap();
            assert_eq!(page.rows[1][1].as_deref(), Some("O'Neil"));
            assert!(page.editable && page.primary_key == vec!["id".to_string()]);
            let done = apply(
                None,
                params.clone(),
                table.clone(),
                vec![protocol::Change {
                    kind: protocol::ChangeKind::Update,
                    key: vec![("id".into(), "1".into())],
                    set: vec![("note".into(), Some("changed".into()))],
                    original: Vec::new(),
                }],
            )
            .await;
            assert_eq!(done.result.unwrap(), 1);
            // A text is looked for in every table: how many rows have it.
            let found = search_all(
                params.clone(),
                String::new(),
                String::new(),
                "o'neil".into(),
            )
            .await
            .unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].table.as_str(), found[0].count), ("pets", 1));
            assert!(
                search_all(params.clone(), String::new(), String::new(), "zzz".into())
                    .await
                    .unwrap()
                    .is_empty()
            );
            // The health of the file, read through the same calls.
            let state = health(params.clone(), String::new()).await.result.unwrap();
            assert!(state.tables.iter().any(|t| t.name == "pets" && t.rows == 2));
            // The conversions of the app work on what any driver exports.
            let out = dir.path().join("pets.sql").to_string_lossy().into_owned();
            let exported = export_converted(
                None,
                params.clone(),
                table.clone(),
                at(0),
                out.clone(),
                "sql",
            )
            .await;
            assert!(exported.result.is_ok(), "{:?}", exported.result);
            let sql = std::fs::read_to_string(&out).unwrap();
            assert!(sql.contains("('1', 'Rex', 'changed')"), "{sql}");
            assert!(sql.contains("('2', 'O''Neil', '')"), "{sql}");
            // So do a sheet and a Markdown table.
            for (format, check) in [
                (
                    "xlsx",
                    Box::new(|bytes: &[u8]| bytes.starts_with(b"PK")) as Box<dyn Fn(&[u8]) -> bool>,
                ),
                (
                    "md",
                    Box::new(|bytes: &[u8]| {
                        let text = String::from_utf8_lossy(bytes);
                        text.contains("| id |") && text.contains("O'Neil")
                    }),
                ),
            ] {
                let out = dir
                    .path()
                    .join(format!("pets.{format}"))
                    .to_string_lossy()
                    .into_owned();
                let exported = export_converted(
                    None,
                    params.clone(),
                    table.clone(),
                    at(0),
                    out.clone(),
                    format,
                )
                .await;
                assert!(exported.result.is_ok(), "{format}: {:?}", exported.result);
                let bytes = std::fs::read(&out).unwrap();
                assert!(
                    check(&bytes),
                    "{format}: {}",
                    String::from_utf8_lossy(&bytes)
                );
            }
            let ddl = definition(params.clone(), table, Kind::Table)
                .await
                .result
                .unwrap();
            assert!(ddl.starts_with("CREATE TABLE pets"), "{ddl}");
        });
    }

    #[test]
    fn the_form_asks_for_a_file_for_sqlite_and_the_port_follows_the_system() {
        let mut d = Dialog::new();
        d.choose(Choice::Dialect(protocol::Dialect::Mysql));
        assert_eq!(d.port, "3306");
        d.choose(Choice::Dialect(protocol::Dialect::Sqlite));
        assert!(!d.valid(), "a file is needed");
        d.set(Field::Database, "/tmp/a.db".into());
        assert!(d.valid(), "a file is all that is needed");
        assert_eq!(d.connection(1).dialect, protocol::Dialect::Sqlite);
        assert_eq!(d.target().dialect, protocol::Dialect::Sqlite);
        // A port typed by hand stays when the system changes.
        let mut d = Dialog::new();
        d.set(Field::Port, "5999".into());
        d.choose(Choice::Dialect(protocol::Dialect::Mysql));
        assert_eq!(d.port, "5999");
        // A connection saved before the systems existed is PostgreSQL.
        let old: Connection =
            serde_json::from_str(r#"{"id": 1, "name": "x", "host": "h"}"#).unwrap();
        assert_eq!(old.dialect, protocol::Dialect::Postgres);
    }

    #[test]
    fn one_of_a_thing_is_said_in_the_singular() {
        assert_eq!(counted("db.import_done", 1), t!("db.import_done_one"));
        assert_eq!(counted("db.import_done", 3), t!("db.import_done", n = 3));
        // Each count said has its text for one, in every language.
        for lang in ["fr", "en"] {
            let file = std::fs::read_to_string(format!(
                "{}/locales/{lang}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            let all: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&file).unwrap();
            for key in [
                "db.copy_done",
                "db.import_done",
                "db.log_rows",
                "db.search_all_rows",
                "db.plan_rows",
                "db.plan_rows_est",
                "db.plan_loops",
                "db.plan_removed",
                "db.text_size",
                "db.log_older",
                "db.restore_done_statements",
                "db.emptied_table",
            ] {
                let one = all[&format!("{key}_one")].as_str().unwrap();
                assert!(one.contains('1'), "{lang} {key}_one: {one}");
                assert!(!one.contains("%{n}"), "{lang} {key}_one");
            }
        }
    }

    #[test]
    fn a_restore_says_the_statements_it_ran_or_the_file_it_read() {
        let said = restore_said(&serde_json::json!({"kind": "sql", "statements": 7}));
        assert_eq!(said, t!("db.restore_done_statements", n = 7));
        assert!(said.contains('7'));
        assert_eq!(
            restore_said(&serde_json::json!({"kind": "custom"})),
            t!("db.restore_done", kind = "custom")
        );
    }

    #[test]
    fn what_a_driver_says_itself_is_said_in_the_language_of_the_app() {
        // Each message of the drivers has its words.
        let read_only = driver_words("this data source is read-only");
        assert_eq!(read_only, t!("db.drv_read_only"));
        assert_ne!(read_only, "this data source is read-only");
        let nested =
            driver_words("change 2: the row cannot be found: it has no place to be found by");
        assert_eq!(
            nested,
            t!("db.drv_change", n = "2", message = t!("db.drv_no_place"))
        );
        assert_eq!(
            driver_words("change 1: 0 rows touched instead of 1 (the row was changed or removed by someone else)"),
            t!("db.drv_change", n = "1", message = t!("db.drv_touched", n = "0"))
        );
        assert_eq!(
            driver_words("/x/a.db: no such file"),
            t!("db.drv_no_such_file", path = "/x/a.db")
        );
        // What a server says stays as it is.
        let server = "relation \"nope\" does not exist";
        assert_eq!(driver_words(server), server);
        assert_eq!(driver_words("statement x: y"), "statement x: y");
        // Every key is in both languages.
        for lang in ["fr", "en"] {
            for key in [
                "db.drv_read_only",
                "db.drv_unknown",
                "db.drv_change",
                "db.drv_no_column",
            ] {
                assert_ne!(t!(key, locale = lang), key, "{lang} {key}");
            }
        }
    }

    #[test]
    fn a_size_is_read_in_the_unit_that_fits() {
        // In the units and with the decimal mark of the language.
        let units = t!("db.size_units");
        let units: Vec<&str> = units.split_whitespace().collect();
        let mark = t!("db.decimal_mark");
        assert_eq!(human_size(0), format!("0 {}", units[0]));
        assert_eq!(human_size(1023), format!("1023 {}", units[0]));
        assert_eq!(human_size(1536), format!("1{mark}5 {}", units[1]));
        assert_eq!(
            human_size(5 * 1024 * 1024),
            format!("5{mark}0 {}", units[2])
        );
        assert_eq!(human_size(-4), format!("0 {}", units[0]));
        // French says Ko and a comma.
        for (lang, kb) in [("fr", "1,5 Ko"), ("en", "1.5 KB")] {
            let units = t!("db.size_units", locale = lang);
            let unit = units.split_whitespace().nth(1).unwrap();
            let mark = t!("db.decimal_mark", locale = lang);
            assert_eq!(format!("1{mark}5 {unit}"), kb);
        }
    }
}
