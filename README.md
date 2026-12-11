# Database — an Ardoise Editor plugin

Databases in [Ardoise Editor](https://github.com/ardoise-editor/ardoise): PostgreSQL, MySQL / MariaDB, SQLite and DuckDB, directly or through an SSH tunnel, with TLS.

- **The tree** of each data source (sidebar): databases, schemas, tables and what they are made of (each column with its type beside it, its indexes, constraints and triggers), functions, sequences, types. A right click on a data source, a database, a schema, a table, a view, a function, a sequence, a type or a trigger opens its menu, its actions in groups (open, modify, DDL, a new query, an INSERT or an UPDATE to fill in, its name, import, test data, copy, backup and restore, empty, drop, new table or schema, ER diagram, compare, search, health; a sequence restarted, an object dropped: the statement written in the console, to be read before it runs). A data source with a color is drawn on it, faintly: its rows of the tree, the tabs of its tables and its console.
- **A table in a tab**, open again in its tab when the editor starts again: its rows by pages, a WHERE condition that completes its columns, a search, filters by column, sorts, hidden columns, the row as a form; cells edited, rows added and deleted (all the rows picked from the menu of a cell), all waiting for Commit (the SQL shown first); a date picker; links to the rows a row points to and those that point to it; export to CSV, JSON, SQL, XLSX and Markdown.
- **A SQL console** (in a tab among the files): Queries, Saved and Log in tabs; queries in tabs of their own, completion of tables and columns, the statement under the cursor or the selection run (Cmd/Ctrl+Enter, with Shift all of it), the plan of a query (estimated or measured) as a tree in a tab of its own, what each step costs or takes and its share of the whole (PostgreSQL, MySQL, MariaDB, DuckDB; SQLite its steps), transactions, values asked for `:name` and `?`, a guard before writes without WHERE, and the log of what was run, each query on one line (the plugin's own reads of the catalog hidden unless asked).
- **Popins**: the connection form (a tile for the kind of source, six tabs, test as a picto), the designer, the health, import, copy, backup and restore open over the editor in the frame every popin shares; the diagram stays a tab. The tools of the panel and of the rows are pictos with a tooltip.
- **The table designer**: columns, keys and constraints, indexes, name and comment, and the SQL that comes of it.
- **The ER diagram** of a schema (copied as Mermaid), **the health** of a database (sizes, dead rows, unused indexes), **import** of CSV and JSON, **copy** of a table to another source, **backup and restore**.

- **Also**: queries saved under a name, a confirmation window that shows each query before it runs (an option of the data source), the monitor of sessions and locks, roles and privileges, the comparison of two schemas (the SQL that makes one like the other), a search for a text in every table, test data for a table, a `.env` file that fills the form of a data source, a colour and a group for each data source, and a hex dump (with the picture, when it is one) of binary values.

A DuckDB file is opened by one process at a time (a rule of DuckDB): while the plugin has it open, another program cannot write to it.

Ardoise 2.20 or later draws the menus of the tree in groups, with their pictos and what deletes in red. Ardoise 2.23 or later draws the menu of a cell the same way (an older one shows its lines between groups as empty items), runs the console with Cmd/Ctrl+Enter from its editor, keeps the result of a connection test in sight above the buttons of the form, keeps the windows with tabs (designer, health) at one size from one tab to the other, and numbers the rows of a table on from a page to the next (501, 502…). Ardoise 2.24 or later draws the WHERE of a table as a field of one line that completes its columns, and a data source with a color on that color.

A PostgreSQL to try it on, and to run the tests that need one (`cargo test live_ -- --ignored`), is in `dev/postgres` (Docker).

Passwords are kept in the system keychain when asked to. The drivers are programs of their own, shipped in the plugin.

## Build

```sh
cargo test
cargo build --release && mkdir -p bin && cp target/release/{database,ardoise-db-postgres,ardoise-db-sqlite,ardoise-db-mysql,ardoise-db-duckdb} bin/
```

## License

MIT
