//! Remembers hashes between scans, and the result of the last scan.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use dupfinder_audio::FINGERPRINT_VERSION;
use dupfinder_platform::{path_from_bytes, path_to_bytes};
use rusqlite::{Connection, params};

use crate::group::Hash;
use crate::{Error, Problem, Report, SoundMatch};

/// Raise this when the tables change, or when hashes are calculated differently.
const VERSION: i64 = 2;

/// Version 1. Newer versions are reached step by step, which keeps stored hashes.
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

const UPGRADE_TO_2: &str = "
ALTER TABLE files ADD COLUMN title TEXT; -- NULL if it was not read yet

CREATE TABLE fingerprints (
    audio_hash BLOB PRIMARY KEY,
    version    INTEGER NOT NULL, -- how it was calculated
    items      BLOB,             -- NULL if the audio cannot be decoded
    invalid    TEXT              -- the reason, if items is NULL
);

-- Results of the last scan. The next scan fills these again.
DROP TABLE group_files;
DROP TABLE groups;
CREATE TABLE groups (
    id     INTEGER PRIMARY KEY,
    level  TEXT NOT NULL,
    reason TEXT NOT NULL
);
CREATE TABLE group_files (
    path         BLOB PRIMARY KEY,
    group_id     INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    audio_hash   BLOB NOT NULL,
    file_hash    BLOB NOT NULL,
    hard_link_of BLOB
) WITHOUT ROWID;
CREATE TABLE matches (
    path_a   BLOB NOT NULL,
    path_b   BLOB NOT NULL,
    group_id INTEGER REFERENCES groups(id) ON DELETE CASCADE, -- NULL for Possible
    level    TEXT NOT NULL,
    coverage REAL NOT NULL,
    error    REAL NOT NULL,
    reason   TEXT NOT NULL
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
    /// The title in the tags, if it was read already.
    pub title: Option<String>,
}

/// A fingerprint, or the reason there is none.
pub type Fingerprint = Result<Vec<u32>, String>;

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
            if version < 1 {
                transaction.execute_batch(SCHEMA)?;
            }
            transaction.execute_batch(UPGRADE_TO_2)?;
            transaction.pragma_update(None, "user_version", VERSION)?;
            transaction.commit()?;
        }
        Ok(Self(connection))
    }

    pub(crate) fn entries(&self) -> Result<HashMap<PathBuf, Entry>, Error> {
        let mut query = self.0.prepare(
            "SELECT path, size, modified_ns, file_hash, audio_hash, invalid, title FROM files",
        )?;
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
                title: row.get(6)?,
            };
            Ok((path_from_bytes(&row.get::<_, Vec<u8>>(0)?), entry))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn save_entries(&mut self, entries: &[(PathBuf, Entry)]) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        {
            let mut insert = transaction.prepare_cached(
                "INSERT OR REPLACE INTO files VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (path, entry) in entries {
                insert.execute(params![
                    path_to_bytes(path),
                    entry.stamp.size as i64,
                    entry.stamp.modified_ns,
                    entry.file_hash,
                    entry.audio.as_ref().ok(),
                    entry.audio.as_ref().err(),
                    entry.title,
                ])?;
            }
        }
        Ok(transaction.commit()?)
    }

    pub(crate) fn save_titles(&mut self, titles: &[(PathBuf, String)]) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        {
            let mut update =
                transaction.prepare_cached("UPDATE files SET title = ?2 WHERE path = ?1")?;
            for (path, title) in titles {
                update.execute(params![path_to_bytes(path), title])?;
            }
        }
        Ok(transaction.commit()?)
    }

    /// Loads the stored fingerprints of the given songs.
    pub(crate) fn fingerprints(
        &self,
        wanted: &HashSet<Hash>,
    ) -> Result<HashMap<Hash, Fingerprint>, Error> {
        let mut query = self
            .0
            .prepare("SELECT audio_hash, items, invalid FROM fingerprints WHERE version = ?1")?;
        let mut rows = query.query([FINGERPRINT_VERSION])?;
        let mut found = HashMap::new();
        while let Some(row) = rows.next()? {
            let hash: Hash = row.get(0)?;
            if wanted.contains(&hash) {
                let fingerprint = match row.get_ref(1)?.as_blob_or_null().unwrap_or_default() {
                    Some(bytes) => {
                        let items = bytes.as_chunks().0.iter();
                        Ok(items.map(|&item| u32::from_le_bytes(item)).collect())
                    }
                    None => Err(row.get(2)?),
                };
                found.insert(hash, fingerprint);
            }
        }
        Ok(found)
    }

    pub(crate) fn save_fingerprints(
        &mut self,
        fingerprints: &[(Hash, Fingerprint)],
    ) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        {
            let mut insert = transaction
                .prepare_cached("INSERT OR REPLACE INTO fingerprints VALUES (?1, ?2, ?3, ?4)")?;
            for (hash, fingerprint) in fingerprints {
                let bytes = fingerprint.as_ref().ok().map(|items| {
                    let bytes = items.iter().flat_map(|item| item.to_le_bytes());
                    bytes.collect::<Vec<u8>>()
                });
                let invalid = fingerprint.as_ref().err();
                insert.execute(params![hash, FINGERPRINT_VERSION, bytes, invalid])?;
            }
        }
        Ok(transaction.commit()?)
    }

    /// Replaces the result of the previous scan.
    pub(crate) fn save_report(&mut self, report: &Report) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        transaction
            .execute_batch("DELETE FROM matches; DELETE FROM groups; DELETE FROM problems;")?;
        for group in &report.groups {
            let level = group.level();
            transaction.execute(
                "INSERT INTO groups (level, reason) VALUES (?1, ?2)",
                params![level.as_str(), level.reason()],
            )?;
            let id = transaction.last_insert_rowid();
            let mut insert = transaction
                .prepare_cached("INSERT INTO group_files VALUES (?1, ?2, ?3, ?4, ?5)")?;
            for audio in &group.audio {
                for set in &audio.sets {
                    let mut add = |path: &Path, link_of: Option<&Path>| {
                        insert.execute(params![
                            path_to_bytes(path),
                            id,
                            audio.audio_hash,
                            set.file_hash,
                            link_of.map(path_to_bytes)
                        ])
                    };
                    for file in &set.files {
                        add(&file.path, None)?;
                        for name in &file.other_names {
                            add(name, Some(&file.path))?;
                        }
                    }
                }
            }
            save_matches(&transaction, Some(id), &group.matches)?;
        }
        save_matches(&transaction, None, &report.possible)?;
        for Problem { path, kind, detail } in &report.problems {
            transaction.execute(
                "INSERT INTO problems VALUES (?1, ?2, ?3)",
                params![path_to_bytes(path), kind.as_str(), detail],
            )?;
        }
        Ok(transaction.commit()?)
    }
}

fn save_matches(
    connection: &Connection,
    group: Option<i64>,
    matches: &[SoundMatch],
) -> Result<(), Error> {
    let mut insert =
        connection.prepare_cached("INSERT INTO matches VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;
    for found in matches {
        insert.execute(params![
            path_to_bytes(&found.a),
            path_to_bytes(&found.b),
            group,
            found.level.as_str(),
            found.coverage,
            found.error,
            found.reason,
        ])?;
    }
    Ok(())
}
