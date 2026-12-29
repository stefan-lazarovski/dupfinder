//! What the window can ask for. Kept apart from Tauri, so that tests can call it directly.

pub mod media;
mod results;
mod session;

pub use results::{FileRow, GroupRow, Results};
pub use session::{Checked, Done, ProgressText, QuarantineRow, Session, SkippedRow, Start};
