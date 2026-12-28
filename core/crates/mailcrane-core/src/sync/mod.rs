//! Syncing folders with the server.

mod attachment_names;
mod convert;
pub mod follow;
mod incremental;
mod initial;

pub(crate) use initial::{is_encrypted, is_pgp_encrypted};
mod jmap;
mod live;
mod local;
pub mod prefetch;
pub mod push;
mod search;
pub mod text_index;
mod write_lock;
pub use search::{drop_other_copies, server_match_keeps, server_search_would_ask, ServerSearch};

pub use incremental::{Strategy, SyncReport};
pub use initial::{log_failure, repair_snippets, FailureLog, FolderSyncer, SyncConfig, SyncError};
pub use jmap::{jmap_path_names, JmapSyncer, TEXT_DOWNLOAD_MAX_BYTES};
pub use local::push_local_changes;
pub use write_lock::WriteLock;

pub use live::{
    live_stop, run_live_updates, ImapLogin, LiveAccount, LiveConfig, LiveStop, LiveStopSignal,
};

// For the debug-only fixture import (#289), which stores messages the way
// sync does.
#[cfg(feature = "fixtures")]
pub(crate) use convert::{json_string, json_strings};
#[cfg(feature = "fixtures")]
pub(crate) use initial::save_body;
