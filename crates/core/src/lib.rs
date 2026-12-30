//! Finds duplicate music files and pictures. Nothing in here changes a scanned file.

pub mod cleanup;
mod clues;
mod database;
mod discover;
mod group;
mod looks;
pub mod matching;
mod names;
mod recommend;
mod scan;

use std::fmt;
use std::io;
use std::path::PathBuf;

pub use database::{Database, LoggedMove};
pub use dupfinder_audio::{Format, format as music_format, part_to_wav, to_wav};
pub use group::{AudioSet, Group, IdenticalSet, Level, PhysicalFile, SoundMatch};
pub use recommend::Details;
pub use scan::{Options, Outcome, Progress, Report, scan};

/// What a scan looks for. Each scan covers one kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    Music,
    Pictures,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Music => "music",
            Self::Pictures => "pictures",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Music, Self::Pictures]
            .into_iter()
            .find(|kind| kind.as_str() == name)
    }
}

#[derive(Debug)]
pub enum Error {
    /// A chosen folder or the database folder cannot be used.
    Folder(PathBuf, io::Error),
    Database(rusqlite::Error),
    /// The database was made by a newer version of the app.
    NewerDatabase,
    /// Another program has the database open.
    InUse,
    Threads(rayon::ThreadPoolBuildError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder(path, e) => write!(f, "{}: {e}", display_path(path)),
            Self::Database(e) => write!(f, "database: {e}"),
            Self::NewerDatabase => {
                f.write_str("the database was made by a newer version of this app")
            }
            Self::InUse => f.write_str("dupfinder is already running, so close it first"),
            Self::Threads(e) => write!(f, "could not start the scan: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e)
    }
}

/// Why a file was left out of the matching, or out of part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProblemKind {
    Empty,
    /// Not music or a picture, or too damaged to be read as one.
    Invalid,
    Unreadable,
    /// Changed while it was being read.
    Changed,
    /// The audio cannot be decoded, so only exact copies can be found.
    Undecodable,
    /// Only stored in the cloud. Reading it would download it.
    OnlineOnly,
}

impl ProblemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Invalid => "invalid",
            Self::Unreadable => "unreadable",
            Self::Changed => "changed",
            Self::Undecodable => "undecodable",
            Self::OnlineOnly => "online_only",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    pub kind: ProblemKind,
    pub detail: String,
}

impl Problem {
    fn new(path: impl Into<PathBuf>, kind: ProblemKind, detail: impl fmt::Display) -> Self {
        Self {
            path: path.into(),
            kind,
            detail: detail.to_string(),
        }
    }
}

/// A path for people to read, without the `\\?\` prefix Windows uses for long paths.
pub fn display_path(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    }
}
