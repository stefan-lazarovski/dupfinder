//! Remembers hashes between scans, and the result of the last scan.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use dupfinder_platform::{path_from_bytes, path_to_bytes};
use rusqlite::{Connection, params};

use crate::group::Hash;
use crate::{Error, Problem, Report};

/// Raise this when the tables change, or when hashes are calculated differently.
const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE files (
    path        BLOB PRIMARY KEY,
    size        INTEGER NOT NULL,
    modified_ns INTEGER NOT NULL,
    file_hash   BLOB NOT NULL,
    audio_hash  BLOB,             -- NULL if the file holds no usable audio
    invalid     TEXT              -- the reason, if audio_hash is NULL
) WITHOUT ROWID;

-- The result of the last completed scan.
CREATE TABLE groups (
    id         INTEGER PRIMARY KEY,
    level      TEXT NOT NULL,
    reason     TEXT NOT NULL,
    audio_hash BLOB NOT NULL
);
CREATE TABLE group_files (
    path         BLOB PRIMARY KEY,
    group_id     INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    file_hash    BLOB NOT NULL,
    hard_link_of BLOB
) WITHOUT ROWID;
CREATE TABLE problems (
    path   BLOB NOT NULL,
    kind   TEXT NOT NULL,
    detail TEXT NOT NULL
);
";

/// If size and modified time still match, the stored hashes do too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified_ns: i64,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub stamp: Stamp,
    pub file_hash: Hash,
    /// The audio hash, or the reason there is none.
    pub audio: Result<Hash, String>,
}

pub struct Database(Connection);

impl Database {
    pub fn open(path: &Path) -> Result<Self, Error> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| Error::Folder(folder.into(), e))?;
        }
        let mut connection = Connection::open(path)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > VERSION {
            return Err(Error::NewerDatabase);
        }
        if version < VERSION {
            let transaction = connection.transaction()?;
            transaction.execute_batch(SCHEMA)?;
            transaction.pragma_update(None, "user_version", VERSION)?;
            transaction.commit()?;
        }
        Ok(Self(connection))
    }

    pub(crate) fn entries(&self) -> Result<HashMap<PathBuf, Entry>, Error> {
        let mut query = self
            .0
            .prepare("SELECT path, size, modified_ns, file_hash, audio_hash, invalid FROM files")?;
        let rows = query.query_map([], |row| {
            let audio = match row.get::<_, Option<Hash>>(4)? {
                Some(hash) => Ok(hash),
                None => Err(row.get(5)?),
            };
            let entry = Entry {
                stamp: Stamp {
                    size: row.get::<_, i64>(1)? as u64,
                    modified_ns: row.get(2)?,
                },
                file_hash: row.get(3)?,
                audio,
            };
            Ok((path_from_bytes(&row.get::<_, Vec<u8>>(0)?), entry))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn save_entries(&mut self, entries: &[(PathBuf, Entry)]) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        {
            let mut insert = transaction
                .prepare_cached("INSERT OR REPLACE INTO files VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for (path, entry) in entries {
                insert.execute(params![
                    path_to_bytes(path),
                    entry.stamp.size as i64,
                    entry.stamp.modified_ns,
                    entry.file_hash,
                    entry.audio.as_ref().ok(),
                    entry.audio.as_ref().err(),
                ])?;
            }
        }
        Ok(transaction.commit()?)
    }

    /// Replaces the result of the previous scan.
    pub(crate) fn save_report(&mut self, report: &Report) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        transaction.execute_batch("DELETE FROM groups; DELETE FROM problems;")?;
        for group in &report.groups {
            let level = group.level();
            transaction.execute(
                "INSERT INTO groups (level, reason, audio_hash) VALUES (?1, ?2, ?3)",
                params![level.as_str(), level.reason(), group.audio_hash],
            )?;
            let id = transaction.last_insert_rowid();
            let mut insert =
                transaction.prepare_cached("INSERT INTO group_files VALUES (?1, ?2, ?3, ?4)")?;
            for set in &group.sets {
                for file in &set.files {
                    let path = path_to_bytes(&file.path);
                    insert.execute(params![path, id, set.file_hash, None::<Vec<u8>>])?;
                    for name in &file.other_names {
                        insert.execute(params![path_to_bytes(name), id, set.file_hash, path])?;
                    }
                }
            }
        }
        for Problem { path, kind, detail } in &report.problems {
            transaction.execute(
                "INSERT INTO problems VALUES (?1, ?2, ?3)",
                params![path_to_bytes(path), kind.as_str(), detail],
            )?;
        }
        Ok(transaction.commit()?)
    }
}
