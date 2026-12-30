//! Remembers hashes between scans, and the result of the last scan.

use std::collections::{HashMap, HashSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use dupfinder_audio::{FINGERPRINT_VERSION, NOTES_VERSION, Notes};
use dupfinder_image::{LOOK_VERSION, Look};
use dupfinder_platform::{path_from_bytes, path_to_bytes};
use rusqlite::{Connection, OptionalExtension, params};

use crate::group::Hash;
use crate::{Error, Kind, Level, Problem, ProblemKind, Report, SoundMatch};

/// Raise this when the tables change, or when hashes are calculated differently.
const VERSION: i64 = 9;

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

const UPGRADE_TO_9: &str = "
-- Possible pairs of which the user wants both. The smaller audio or picture hash comes first.
CREATE TABLE kept_pairs (
    hash_a BLOB NOT NULL,
    hash_b BLOB NOT NULL,
    PRIMARY KEY (hash_a, hash_b)
) WITHOUT ROWID;
";

const UPGRADE_TO_8: &str = "
-- What was wrong with a file that was moved without a copy that stays.
ALTER TABLE moves ADD COLUMN damage TEXT;
UPDATE moves SET damage = 'empty' WHERE length(kept) = 0;

-- Songs with a wrong length in their header, and MP2, can be decoded now.
DELETE FROM fingerprints WHERE items IS NULL;
DELETE FROM notes WHERE notes IS NULL;
";

const UPGRADE_TO_7: &str = "
-- How the file matched the kept copy. NULL for older entries, which were never Possible,
-- and for empty files.
ALTER TABLE moves ADD COLUMN level TEXT;
";

const UPGRADE_TO_6: &str = "
CREATE TABLE looks (
    picture_hash BLOB PRIMARY KEY,
    version      INTEGER NOT NULL, -- how it was calculated
    look         BLOB,             -- NULL if there is nothing to compare
    invalid      TEXT              -- the reason, if the picture cannot be opened
);
";

const UPGRADE_TO_5: &str = "
-- The kind of the last completed scan: music or pictures.
CREATE TABLE last_scan (kind TEXT NOT NULL);
INSERT INTO last_scan VALUES ('music');

-- The folders of the last scan of each kind.
ALTER TABLE scanned_folders RENAME TO old_folders;
CREATE TABLE scanned_folders (
    kind TEXT NOT NULL,
    path BLOB NOT NULL,
    PRIMARY KEY (kind, path)
) WITHOUT ROWID;
INSERT INTO scanned_folders SELECT 'music', path FROM old_folders;
DROP TABLE old_folders;
";

const UPGRADE_TO_4: &str = "
CREATE TABLE notes (
    audio_hash BLOB PRIMARY KEY,
    version    INTEGER NOT NULL, -- how they were calculated
    notes      BLOB,             -- NULL if the audio cannot be used
    invalid    TEXT              -- the reason, if notes is NULL
);

-- Results of the last scan. The next scan fills these again.
DROP TABLE matches;
CREATE TABLE matches (
    path_a   BLOB NOT NULL,
    path_b   BLOB NOT NULL,
    group_id INTEGER REFERENCES groups(id) ON DELETE CASCADE, -- NULL for Possible
    level    TEXT NOT NULL,
    coverage REAL NOT NULL,
    error    REAL, -- NULL for a match by melody
    reason   TEXT NOT NULL
);
";

const UPGRADE_TO_3: &str = "
CREATE TABLE scanned_folders (path BLOB PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE protected_folders (path BLOB PRIMARY KEY) WITHOUT ROWID;

-- The undo log. Entries are never removed.
CREATE TABLE moves (
    id          INTEGER PRIMARY KEY,
    batch       INTEGER NOT NULL,
    original    BLOB NOT NULL,
    quarantined BLOB NOT NULL,
    kept        BLOB NOT NULL, -- the copy that stayed
    size        INTEGER NOT NULL,
    file_hash   BLOB NOT NULL,
    state       TEXT NOT NULL
);
";

/// Where a file in the undo log is. The states ending in -ing are written just before the change,
/// so finding one later means that the app was interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveState {
    Quarantining,
    Quarantined,
    Restoring,
    /// Back in its place, or never moved.
    InPlace,
    Deleting,
    Deleted,
}

impl MoveState {
    const ALL: [Self; 6] = [
        Self::Quarantining,
        Self::Quarantined,
        Self::Restoring,
        Self::InPlace,
        Self::Deleting,
        Self::Deleted,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Quarantining => "quarantining",
            Self::Quarantined => "quarantined",
            Self::Restoring => "restoring",
            Self::InPlace => "in_place",
            Self::Deleting => "deleting",
            Self::Deleted => "deleted",
        }
    }
}

/// Why a file may be removed although it is not a duplicate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    Empty,
    /// There is no music in it.
    NoSound,
    /// Only part of a song is left. The user decides about each of these.
    PartOfSong,
}

impl Damage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::NoSound => "no_sound",
            Self::PartOfSong => "part_of_song",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        let mut all = [Self::Empty, Self::NoSound, Self::PartOfSong].into_iter();
        all.find(|damage| damage.as_str() == name)
    }
}

/// An entry in the undo log.
#[derive(Clone, Debug)]
pub struct LoggedMove {
    pub id: i64,
    pub batch: i64,
    pub original: PathBuf,
    pub quarantined: PathBuf,
    /// The copy that stayed. `None` for a broken file, which needs no copy.
    pub kept: Option<PathBuf>,
    /// What was wrong with it, if there is no such copy.
    pub damage: Option<Damage>,
    /// How it matched that copy. Unknown for moves of older versions, but never Possible then.
    pub level: Option<Level>,
    pub size: u64,
    pub file_hash: Hash,
    pub state: MoveState,
}

/// A file with a match in the last scan.
#[derive(Clone, Debug)]
pub struct GroupedFile {
    pub path: PathBuf,
    /// `None` if it only has Possible matches.
    pub group: Option<i64>,
    pub audio_hash: Hash,
    pub file_hash: Hash,
    /// Has other names (hard links), or is one.
    pub linked: bool,
}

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
    /// The hash of the audio or picture, or the reason there is none.
    pub audio: Result<Hash, String>,
    /// The title in the tags, if it was read already. For pictures, when it was taken.
    pub title: Option<String>,
}

/// A fingerprint, or the reason there is none.
pub type Fingerprint = Result<Vec<u32>, String>;

/// Notes, or the reason there are none.
pub type StoredNotes = Result<Notes, String>;

/// What a picture looks like, or the reason why it cannot be opened. `None` if there is nothing
/// to compare.
pub type StoredLook = Result<Option<Look>, String>;

/// Only one program at a time can have it open. Otherwise `cleanup::recover` in a second program
/// could settle a move that the first one is still making.
pub struct Database(
    Connection,
    #[expect(dead_code, reason = "holds the lock")] File,
);

/// The system releases the lock when the program ends, even if it crashes.
fn lock(database: &Path) -> Result<File, Error> {
    let mut path = database.as_os_str().to_owned();
    path.push(".lock");
    let failed = |e| Error::Folder(path.clone().into(), e);
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::InUse),
        Err(TryLockError::Error(e)) => Err(failed(e)),
    }
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, Error> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| Error::Folder(folder.into(), e))?;
        }
        let lock = lock(path)?;
        let mut connection = Connection::open(path)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        // The undo log must be on disk before a file is moved.
        connection.pragma_update(None, "synchronous", "FULL")?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > VERSION {
            return Err(Error::NewerDatabase);
        }
        if version < VERSION {
            let transaction = connection.transaction()?;
            if version < 1 {
                transaction.execute_batch(SCHEMA)?;
            }
            if version < 2 {
                transaction.execute_batch(UPGRADE_TO_2)?;
            }
            if version < 3 {
                transaction.execute_batch(UPGRADE_TO_3)?;
            }
            if version < 4 {
                transaction.execute_batch(UPGRADE_TO_4)?;
            }
            if version < 5 {
                transaction.execute_batch(UPGRADE_TO_5)?;
            }
            if version < 6 {
                transaction.execute_batch(UPGRADE_TO_6)?;
            }
            if version < 7 {
                transaction.execute_batch(UPGRADE_TO_7)?;
            }
            if version < 8 {
                transaction.execute_batch(UPGRADE_TO_8)?;
            }
            transaction.execute_batch(UPGRADE_TO_9)?;
            transaction.pragma_update(None, "user_version", VERSION)?;
            transaction.commit()?;
        }
        Ok(Self(connection, lock))
    }

    pub(crate) fn entries(&self) -> Result<HashMap<PathBuf, Entry>, Error> {
        // Earlier versions only knew MP3, so a file they rejected may be fine in another format.
        let mut query = self.0.prepare(
            "SELECT path, size, modified_ns, file_hash, audio_hash, invalid, title FROM files
             WHERE invalid IS NULL OR invalid NOT LIKE '%MP3 audio%'",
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

    /// Loads the stored notes of the given songs.
    pub(crate) fn notes(
        &self,
        wanted: &HashSet<Hash>,
    ) -> Result<HashMap<Hash, StoredNotes>, Error> {
        let mut query = self
            .0
            .prepare("SELECT notes, invalid FROM notes WHERE audio_hash = ?1 AND version = ?2")?;
        let mut found = HashMap::new();
        for &hash in wanted {
            let mut rows = query.query(params![hash, NOTES_VERSION])?;
            let Some(row) = rows.next()? else {
                continue;
            };
            match row.get::<_, Option<Vec<u8>>>(0)? {
                // Unreadable notes are calculated again.
                Some(bytes) => found.extend(Notes::from_bytes(&bytes).map(|n| (hash, Ok(n)))),
                None => {
                    found.insert(hash, Err(row.get(1)?));
                }
            }
        }
        Ok(found)
    }

    pub(crate) fn save_notes(&mut self, notes: &[(Hash, StoredNotes)]) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        for (hash, notes) in notes {
            let bytes = notes.as_ref().ok().map(Notes::to_bytes);
            transaction.execute(
                "INSERT OR REPLACE INTO notes VALUES (?1, ?2, ?3, ?4)",
                params![hash, NOTES_VERSION, bytes, notes.as_ref().err()],
            )?;
        }
        Ok(transaction.commit()?)
    }

    /// Loads the stored looks of the given pictures.
    pub(crate) fn looks(&self, wanted: &HashSet<Hash>) -> Result<HashMap<Hash, StoredLook>, Error> {
        let mut query = self
            .0
            .prepare("SELECT picture_hash, look, invalid FROM looks WHERE version = ?1")?;
        let mut rows = query.query([LOOK_VERSION])?;
        let mut found = HashMap::new();
        while let Some(row) = rows.next()? {
            let hash: Hash = row.get(0)?;
            if !wanted.contains(&hash) {
                continue;
            }
            let look = row.get_ref(1)?.as_blob_or_null().unwrap_or_default();
            let look = match (look, row.get::<_, Option<String>>(2)?) {
                (_, Some(reason)) => Err(reason),
                (None, None) => Ok(None),
                (Some(bytes), None) => match Look::from_bytes(bytes) {
                    Some(look) => Ok(Some(look)),
                    // An unreadable one is calculated again.
                    None => continue,
                },
            };
            found.insert(hash, look);
        }
        Ok(found)
    }

    pub(crate) fn save_looks(&mut self, looks: &[(Hash, StoredLook)]) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        for (hash, look) in looks {
            let bytes = look.as_ref().ok().and_then(Option::as_ref);
            transaction.execute(
                "INSERT OR REPLACE INTO looks VALUES (?1, ?2, ?3, ?4)",
                params![
                    hash,
                    LOOK_VERSION,
                    bytes.map(Look::to_bytes),
                    look.as_ref().err()
                ],
            )?;
        }
        Ok(transaction.commit()?)
    }

    /// Replaces the result of the previous scan.
    pub(crate) fn save_report(&mut self, report: &Report) -> Result<(), Error> {
        let transaction = self.0.transaction()?;
        transaction
            .execute_batch("DELETE FROM matches; DELETE FROM groups; DELETE FROM problems;")?;
        let kind = report.kind.as_str();
        transaction.execute("UPDATE last_scan SET kind = ?1", [kind])?;
        transaction.execute("DELETE FROM scanned_folders WHERE kind = ?1", [kind])?;
        for folder in &report.folders {
            let path = path_to_bytes(folder);
            let insert = "INSERT INTO scanned_folders VALUES (?1, ?2)";
            transaction.execute(insert, params![kind, path])?;
        }
        for group in &report.groups {
            let level = group.level();
            transaction.execute(
                "INSERT INTO groups (level, reason) VALUES (?1, ?2)",
                params![level.as_str(), level.reason(report.kind)],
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
        save_matches(&transaction, None, &report.kept)?;
        for Problem { path, kind, detail } in &report.problems {
            transaction.execute(
                "INSERT INTO problems VALUES (?1, ?2, ?3)",
                params![path_to_bytes(path), kind.as_str(), detail],
            )?;
        }
        Ok(transaction.commit()?)
    }
}

impl Database {
    /// All files in groups, ordered by group and path.
    pub(crate) fn grouped_files(&self) -> Result<Vec<GroupedFile>, Error> {
        let mut query = self.0.prepare(
            "SELECT path, group_id, audio_hash, file_hash,
                hard_link_of IS NOT NULL
                OR path IN (SELECT hard_link_of FROM group_files WHERE hard_link_of IS NOT NULL)
             FROM group_files ORDER BY group_id, path",
        )?;
        let rows = query.query_map([], |row| {
            Ok(GroupedFile {
                path: path_from_bytes(&row.get::<_, Vec<u8>>(0)?),
                group: row.get(1)?,
                audio_hash: row.get(2)?,
                file_hash: row.get(3)?,
                linked: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The files with this problem in the last scan, ordered by path.
    pub(crate) fn problem_files(&self, kind: ProblemKind) -> Result<Vec<PathBuf>, Error> {
        let mut query = self
            .0
            .prepare("SELECT path FROM problems WHERE kind = ?1 ORDER BY path")?;
        let rows = query.query_map([kind.as_str()], |row| {
            Ok(path_from_bytes(&row.get::<_, Vec<u8>>(0)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The two files of each Possible match in the last scan, without those the user keeps both of.
    pub(crate) fn possible_pairs(&self) -> Result<Vec<(PathBuf, PathBuf)>, Error> {
        let mut query = self.0.prepare(
            "SELECT path_a, path_b FROM matches
             LEFT JOIN files AS a ON a.path = path_a
             LEFT JOIN files AS b ON b.path = path_b
             LEFT JOIN kept_pairs ON hash_a = min(a.audio_hash, b.audio_hash)
                AND hash_b = max(a.audio_hash, b.audio_hash)
             WHERE group_id IS NULL AND hash_a IS NULL
             ORDER BY path_a, path_b",
        )?;
        let rows = query.query_map([], |row| {
            let path = |bytes: Vec<u8>| path_from_bytes(&bytes);
            Ok((path(row.get(0)?), path(row.get(1)?)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Remembers that the user wants both files of a Possible match. It then no longer counts as
    /// a match, also not in later scans, until the audio or picture changes.
    /// Returns false if a file is gone or changed after the last scan. Nothing is stored then.
    pub fn keep_both(&mut self, a: &Path, b: &Path) -> Result<bool, Error> {
        let mut hashes = Vec::new();
        for path in [a, b] {
            let Some((stamp, Some(hash))) = self.stored_hash(path)? else {
                return Ok(false);
            };
            let now = std::fs::metadata(path).and_then(|metadata| crate::scan::stamp(&metadata));
            if now.ok() != Some(stamp) {
                return Ok(false);
            }
            hashes.push(hash);
        }
        hashes.sort_unstable();
        let insert = "INSERT OR IGNORE INTO kept_pairs VALUES (?1, ?2)";
        self.0.execute(insert, params![hashes[0], hashes[1]])?;
        Ok(true)
    }

    /// Makes two files a Possible match again after `keep_both`.
    pub fn compare_again(&mut self, a: &Path, b: &Path) -> Result<(), Error> {
        let hash = |path| Ok::<_, Error>(self.stored_hash(path)?.and_then(|(_, hash)| hash));
        if let (Some(a), Some(b)) = (hash(a)?, hash(b)?) {
            let delete = "DELETE FROM kept_pairs WHERE hash_a = ?1 AND hash_b = ?2";
            self.0.execute(delete, params![a.min(b), a.max(b)])?;
        }
        Ok(())
    }

    /// What the last scan stored about one file. There is no hash without usable audio.
    fn stored_hash(&self, path: &Path) -> Result<Option<(Stamp, Option<Hash>)>, Error> {
        let query = "SELECT size, modified_ns, audio_hash FROM files WHERE path = ?1";
        let row = self.0.query_row(query, [path_to_bytes(path)], |row| {
            let stamp = Stamp {
                size: row.get::<_, i64>(0)? as u64,
                modified_ns: row.get(1)?,
            };
            Ok((stamp, row.get(2)?))
        });
        Ok(row.optional()?)
    }

    /// What the last scan looked for.
    pub fn last_kind(&self) -> Result<Kind, Error> {
        let query = "SELECT kind FROM last_scan";
        let name: String = self.0.query_row(query, [], |row| row.get(0))?;
        Ok(Kind::from_name(&name).unwrap_or_default())
    }

    /// The folders of the last scan of this kind.
    pub fn scanned_folders(&self, kind: Kind) -> Result<Vec<PathBuf>, Error> {
        let mut query = self
            .0
            .prepare("SELECT path FROM scanned_folders WHERE kind = ?1 ORDER BY path")?;
        let rows = query.query_map([kind.as_str()], |row| {
            Ok(path_from_bytes(&row.get::<_, Vec<u8>>(0)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Files in these folders are never moved or changed.
    pub fn protected_folders(&self) -> Result<Vec<PathBuf>, Error> {
        self.paths("SELECT path FROM protected_folders ORDER BY path")
    }

    fn paths(&self, query: &str) -> Result<Vec<PathBuf>, Error> {
        let mut query = self.0.prepare(query)?;
        let rows = query.query_map([], |row| Ok(path_from_bytes(&row.get::<_, Vec<u8>>(0)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Returns the folder's full path, as it is stored.
    pub fn protect(&mut self, folder: &Path) -> Result<PathBuf, Error> {
        let failed = |e| Error::Folder(folder.into(), e);
        let path = std::fs::canonicalize(folder).map_err(failed)?;
        if !path.is_dir() {
            return Err(failed(std::io::ErrorKind::NotADirectory.into()));
        }
        let insert = "INSERT OR IGNORE INTO protected_folders VALUES (?1)";
        self.0.execute(insert, [path_to_bytes(&path)])?;
        Ok(path)
    }

    /// Returns false if the folder was not protected.
    pub fn unprotect(&mut self, folder: &Path) -> Result<bool, Error> {
        let path = crate::cleanup::resolve(folder);
        let delete = "DELETE FROM protected_folders WHERE path = ?1";
        Ok(self.0.execute(delete, [path_to_bytes(&path)])? > 0)
    }

    /// Returns the undo log entries in any of the given states, oldest first.
    pub(crate) fn moves(&self, states: &[MoveState]) -> Result<Vec<LoggedMove>, Error> {
        let mut query = self.0.prepare(
            "SELECT id, batch, original, quarantined, kept, size, file_hash, state, level, damage
             FROM moves ORDER BY id",
        )?;
        let path = |bytes: Vec<u8>| path_from_bytes(&bytes);
        let rows = query.query_map([], |row| {
            let name: String = row.get(7)?;
            let state = MoveState::ALL.into_iter().find(|s| s.as_str() == name);
            let unknown = || rusqlite::Error::InvalidColumnName(name.clone());
            Ok(LoggedMove {
                id: row.get(0)?,
                batch: row.get(1)?,
                original: path(row.get(2)?),
                quarantined: path(row.get(3)?),
                kept: Some(path(row.get(4)?)).filter(|kept| !kept.as_os_str().is_empty()),
                // An unknown name counts as the weakest match.
                level: row
                    .get::<_, Option<String>>(8)?
                    .map(|name| Level::from_name(&name).unwrap_or(Level::Possible)),
                damage: row
                    .get::<_, Option<String>>(9)?
                    .and_then(|name| Damage::from_name(&name)),
                size: row.get::<_, i64>(5)? as u64,
                file_hash: row.get(6)?,
                state: state.ok_or_else(unknown)?,
            })
        })?;
        let mut moves = rows.collect::<Result<Vec<_>, _>>()?;
        moves.retain(|entry| states.contains(&entry.state));
        Ok(moves)
    }

    /// Adds an undo log entry and returns its id. It is on disk when this returns.
    pub(crate) fn log_move(&mut self, entry: &LoggedMove) -> Result<i64, Error> {
        self.0.execute(
            "INSERT INTO moves
                (batch, original, quarantined, kept, size, file_hash, state, level, damage)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                entry.batch,
                path_to_bytes(&entry.original),
                path_to_bytes(&entry.quarantined),
                path_to_bytes(entry.kept.as_deref().unwrap_or(Path::new(""))),
                entry.size as i64,
                entry.file_hash,
                entry.state.as_str(),
                entry.level.map(Level::as_str),
                entry.damage.map(Damage::as_str),
            ],
        )?;
        Ok(self.0.last_insert_rowid())
    }

    /// The change is on disk when this returns.
    pub(crate) fn set_move_state(&mut self, id: i64, state: MoveState) -> Result<(), Error> {
        let update = "UPDATE moves SET state = ?2 WHERE id = ?1";
        self.0.execute(update, params![id, state.as_str()])?;
        Ok(())
    }

    /// A number for a new batch: the time, unless that was used already.
    pub(crate) fn next_batch(&self) -> Result<i64, Error> {
        let query = "SELECT MAX(unixepoch(), 1 + COALESCE(MAX(batch), 0)) FROM moves";
        Ok(self.0.query_row(query, [], |row| row.get(0))?)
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
