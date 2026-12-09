//! The Database plugin of Ardoise: data sources (PostgreSQL, MySQL /
//! MariaDB, SQLite, through SSH and TLS), their tree, the rows of a table in
//! a tab to read, filter, sort and edit, a SQL console with its log and its
//! completion, the designer of a table, the ER diagram of a schema, import,
//! export, copy and backup of tables, the health of a database.

#[macro_use]
extern crate rust_i18n;

i18n!("locales", fallback = "en");

mod app;
mod database;
mod editor;
// Shared with the drivers, which encode what they import.
#[allow(dead_code)]
mod encoding;
mod fsutil;
mod settings;
mod ssh_trust;
mod task;
mod text_editor;
mod ui;

pub const TREE: &str = "database";
pub const CONSOLE: &str = "console";

fn main() {
    ui::run();
}

#[cfg(test)]
mod tests {
    /// A sentence of the French locale left as the English one: it shows in
    /// English to a French user (the confirmation of a write without WHERE
    /// did). Words that are the same in both are listed.
    #[test]
    fn the_french_locale_has_no_english_sentence_left() {
        let read = |name: &str| -> serde_json::Map<String, serde_json::Value> {
            let path = format!("{}/locales/{name}.json", env!("CARGO_MANIFEST_DIR"));
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let (fr, en) = (read("fr"), read("en"));
        let same_in_both = ["db.console_title"];
        let left: Vec<&String> = fr
            .iter()
            .filter(|(key, value)| {
                en.get(*key) == Some(*value)
                    && value.as_str().is_some_and(|v| v.contains(' '))
                    && !same_in_both.contains(&key.as_str())
            })
            .map(|(key, _)| key)
            .collect();
        assert!(left.is_empty(), "not translated: {left:?}");
        let mut keys: Vec<&String> = fr.keys().collect();
        let mut english: Vec<&String> = en.keys().collect();
        keys.sort();
        english.sort();
        assert_eq!(keys, english, "a key is in one locale only");
    }
}
