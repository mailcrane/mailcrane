//! Search (M4-03): instant and offline over the local FTS5 index, plus the
//! server (IMAP `SEARCH`, JMAP `Email/query`) for messages never downloaded.
//!
//! Queries are parsed here, never handed to SQLite: every user term goes
//! into the FTS5 expression as a quoted string, so FTS syntax in a query
//! (`OR`, `NEAR(`, `*`, `-`, quotes, column names) is just text.

mod local;
mod query;

pub use local::{
    dropped_count, fts_expression, local_search, local_search_all, local_search_all_from,
    local_search_from, search_drafts, unsearched_count, unsearched_count_in_folder,
    MAX_DRAFT_RESULTS,
};
pub use query::{
    format_day, label_key, label_named, parse_query, role_for_keyword, with_filter, Filter,
    SearchQuery, MAX_UNREADABLE_DATES, MAX_UNREADABLE_DATE_CHARS,
};
