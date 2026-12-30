//! Calls the commands behind the window directly, also in ways the window never would.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

use dupfinder_core::Database;
use dupfinder_desktop::{FileRow, GroupRow, Results, Session, media};
use xtask::testset::{self, Config};

/// Generated once and copied for each test, because encoding is slow.
fn test_set() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("app-test-set");
        let _ = fs::remove_dir_all(&folder);
        let config = Config {
            seed: 1,
            songs: 2,
            detailed: 2,
            target_secs: 45.0,
        };
        testset::generate(&folder, config).unwrap();
        folder
    })
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

struct Fixture {
    root: PathBuf,
    session: Session,
    /// Comes last, because the folder can only be removed once the database is closed.
    _cleanup: Cleanup,
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    /// A small test set that is already scanned.
    fn new() -> (Self, Results) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dupfinder-app-{}-{id}", std::process::id());
        let root = std::env::temp_dir().join(name);
        copy(test_set(), &root.join("music"));
        let session = Session::new(root.join("library.db"));
        let fixture = Self {
            _cleanup: Cleanup(root.clone()),
            root,
            session,
        };
        assert!(fixture.session.start().unwrap().folders.is_empty());
        fixture
            .session
            .add_folders(vec![fixture.root.join("music")]);
        let results = fixture.session.scan(&|_| {}).unwrap().unwrap();
        (fixture, results)
    }

    fn files(&self) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
        let mut files = BTreeMap::new();
        let mut folders = vec![self.root.join("music")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let time = fs::metadata(&path).unwrap().modified().unwrap();
                    files.insert(path.clone(), (time, fs::read(&path).unwrap()));
                }
            }
        }
        files
    }

    fn quarantine_ids(&self) -> Vec<i64> {
        let rows = self.session.quarantine().unwrap();
        rows.iter().map(|row| row.id).collect()
    }
}

fn files(results: &Results) -> impl Iterator<Item = &FileRow> {
    results.groups.iter().flat_map(|group| &group.files)
}

fn suggested(results: &Results) -> Vec<usize> {
    let suggested = files(results).filter(|file| file.suggested);
    suggested.map(|file| file.id).collect()
}

fn ids(group: &GroupRow) -> Vec<usize> {
    group.files.iter().map(|file| file.id).collect()
}

#[test]
fn an_unticked_file_never_moves() {
    let (fixture, results) = Fixture::new();
    let before = fixture.files();
    let mut chosen = suggested(&results);
    assert_eq!(chosen.len(), if cfg!(windows) { 22 } else { 20 });
    let unticked = fixture.session.file(chosen.remove(0)).unwrap();
    let count = chosen.len();

    let checked = fixture.session.check(&chosen).unwrap();
    assert_eq!(
        (checked.files, checked.likely, checked.skipped.len()),
        (count, 0, 0)
    );
    assert_eq!(fixture.files(), before, "checking changed something");
    let done = fixture.session.clean(&|_| {}).unwrap();
    assert_eq!((done.files, done.skipped.len()), (count, 0));
    assert!(unticked.exists());
    // A confirmation counts once.
    assert!(fixture.session.clean(&|_| {}).is_err());

    let after = fixture.session.results().unwrap().unwrap();
    assert!(files(&after).all(|file| fixture.session.file(file.id).unwrap().exists()));
    assert_eq!(suggested(&after).len(), 1);

    let done = fixture.session.restore(&fixture.quarantine_ids()).unwrap();
    assert_eq!((done.files, done.skipped.len()), (count, 0));
    assert_eq!(fixture.files(), before);
    let restored = fixture.session.results().unwrap().unwrap();
    assert_eq!(files(&restored).count(), files(&results).count());
}

#[test]
fn unsafe_requests_are_refused() {
    let (fixture, results) = Fixture::new();
    let before = fixture.files();
    let session = &fixture.session;
    let clean = |ids: &[usize]| {
        let checked = session.check(ids).unwrap();
        assert_eq!((checked.files, checked.skipped.len()), (0, ids.len()));
        assert_eq!(session.clean(&|_| {}).unwrap().files, 0);
    };

    // Every copy of a song.
    let group = &results.groups[0];
    assert_eq!(group.level, "likely");
    clean(&ids(group));

    // Everything.
    let mut all: Vec<usize> = files(&results).map(|file| file.id).collect();
    all.sort_unstable();
    all.dedup();
    clean(&all);

    // Protected files, also if they were confirmed before being protected.
    let chosen = suggested(&results);
    session.check(&chosen).unwrap();
    session.protect(&[fixture.root.join("music")]).unwrap();
    assert_eq!(session.clean(&|_| {}).unwrap().files, 0);
    clean(&chosen);
    let results = session.results().unwrap().unwrap();
    assert!(files(&results).all(|file| !file.removable && !file.suggested));
    assert!(session.unprotect(0).unwrap().is_empty());

    // Files of an earlier scan, and files that never were in the results.
    session.scan(&|_| {}).unwrap().unwrap();
    assert!(session.check(&chosen).is_err());
    assert!(session.clean(&|_| {}).is_err());
    assert!(session.check(&[usize::MAX]).is_err());
    assert!(session.file(chosen[0]).is_none());
    session.check(&[]).unwrap();
    assert_eq!(session.clean(&|_| {}).unwrap().files, 0);
    assert_eq!(fixture.files(), before);
}

#[test]
fn possible_files_move_when_ticked() {
    let (fixture, results) = Fixture::new();
    let before = fixture.files();
    let session = &fixture.session;
    let grouped: Vec<usize> = results
        .groups
        .iter()
        .filter(|group| group.level != "possible")
        .flat_map(ids)
        .collect();
    let mut possible = files(&results).map(|file| file.id).collect::<Vec<_>>();
    possible.retain(|id| !grouped.contains(id));
    possible.sort_unstable();
    possible.dedup();
    assert!(
        !possible.is_empty(),
        "the test set should have Possible matches"
    );
    let mut rows = files(&results).filter(|file| possible.contains(&file.id));
    assert!(rows.all(|file| file.removable && !file.suggested));

    let checked = session.check(&possible[..1]).unwrap();
    assert_eq!((checked.files, checked.possible, checked.likely), (1, 1, 0));
    assert_eq!(session.clean(&|_| {}).unwrap().files, 1);
    let after = session.results().unwrap().unwrap();
    assert!(files(&after).all(|file| file.id != possible[0]));
    session.restore(&fixture.quarantine_ids()).unwrap();
    assert_eq!(fixture.files(), before);
    let restored = session.results().unwrap().unwrap();
    assert_eq!(files(&restored).count(), files(&results).count());
}

#[test]
fn both_files_of_a_pair_can_be_kept() {
    let (fixture, results) = Fixture::new();
    let session = &fixture.session;
    let before = fixture.files();
    let pairs = |rows: &[GroupRow]| rows.iter().filter(|g| g.level == "possible").count();
    let total = pairs(&results.groups);
    // A file that only has Possible matches, and all its pairs.
    let sure = results.groups.iter().filter(|g| g.level != "possible");
    let grouped: Vec<usize> = sure.flat_map(ids).collect();
    let only_possible = files(&results).find(|file| !grouped.contains(&file.id));
    let single = only_possible.unwrap().id;
    let of_single = results.groups.iter().map(ids);
    let of_single: Vec<_> = of_single.filter(|ids| ids.contains(&single)).collect();
    let (a, b) = (of_single[0][0], of_single[0][1]);

    // A cleanup that waits for the confirmation is forgotten.
    assert_eq!(session.check(&[single]).unwrap().files, 1);
    session.keep_both(a, b).unwrap();
    assert!(session.clean(&|_| {}).is_err());
    let after = session.results().unwrap().unwrap();
    assert_eq!((pairs(&after.groups), after.kept.len()), (total - 1, 1));
    assert_eq!(ids(&after.kept[0]), [a, b]);
    assert!(session.file(a).is_some(), "it can still be played");
    // Without any pair left, the file cannot be moved.
    for pair in &of_single[1..] {
        session.keep_both(pair[0], pair[1]).unwrap();
    }
    let checked = session.check(&[single]).unwrap();
    assert_eq!((checked.files, checked.skipped.len()), (0, 1));
    let after = session.results().unwrap().unwrap();
    let rows = after.kept.iter().flat_map(|group| &group.files);
    assert!(rows.filter(|f| f.id == single).all(|f| !f.removable));
    for pair in &of_single[1..] {
        session.compare_again(pair[0], pair[1]).unwrap();
    }

    // Only pairs can be kept, and only ones in the results.
    let sure = results
        .groups
        .iter()
        .find(|g| g.level != "possible")
        .unwrap();
    assert!(session.keep_both(ids(sure)[0], ids(sure)[1]).is_err());
    assert!(session.keep_both(a, usize::MAX).is_err());

    let again = session.scan(&|_| {}).unwrap().unwrap();
    assert_eq!((pairs(&again.groups), again.kept.len()), (total - 1, 1));
    let [a, b] = ids(&again.kept[0])[..] else {
        panic!("a pair has two files")
    };
    session.compare_again(a, b).unwrap();
    let back = session.results().unwrap().unwrap();
    assert_eq!((pairs(&back.groups), back.kept.len()), (total, 0));
    assert_eq!(fixture.files(), before);
}

#[test]
fn pictures_and_music_have_their_own_folders_and_results() {
    let (fixture, _) = Fixture::new();
    let session = &fixture.session;
    assert!(session.set_kind("films").is_err());
    assert!(session.set_kind("pictures").unwrap().is_empty());
    assert!(session.results().unwrap().is_none());
    let folder = fixture.root.join("pictures");
    for file in xtask::pictures::generate(1) {
        let path = folder.join(file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file.bytes).unwrap();
    }
    session.add_folders(vec![folder]);
    let results = session.scan(&|_| {}).unwrap().unwrap();
    let photo = files(&results).find(|file| file.name == "captioned.jpg");
    let photo = photo.unwrap();
    assert_eq!(
        (photo.width, photo.height, photo.suggested),
        (64, 48, false)
    );
    assert_eq!(photo.taken.as_deref(), Some("2021-07-01 12:30:45"));
    let bytes = media::read_picture(&session.file(photo.id).unwrap());
    let bytes = bytes.unwrap().unwrap();
    assert_eq!(media::picture_type(&bytes), Some("image/jpeg"));
    assert_eq!(media::picture_type(b"\0\0\0\x18ftypheic"), None);

    let chosen = suggested(&results);
    session.check(&chosen).unwrap();
    assert_eq!(session.clean(&|_| {}).unwrap().files, chosen.len());
    assert!(suggested(&session.results().unwrap().unwrap()).is_empty());
    assert_eq!(session.set_kind("music").unwrap().len(), 1);
    assert_eq!(session.set_kind("pictures").unwrap().len(), 1);
}

#[test]
fn broken_files_move_from_the_problems() {
    let (fixture, results) = Fixture::new();
    let session = &fixture.session;
    let ticked = |results: &Results| -> Vec<usize> {
        let rows = results.problems.iter().filter(|row| row.suggested);
        rows.map(|row| row.id.unwrap()).collect()
    };
    assert_eq!(ticked(&results).len(), 6);
    // Half a song is offered, but not ticked.
    let song = files(&results).find(|file| file.name.ends_with(".mp3"));
    let mut bytes = fs::read(session.file(song.unwrap().id).unwrap()).unwrap();
    bytes.truncate(bytes.len() / 2);
    bytes.extend(vec![0; 2 * bytes.len()]);
    fs::write(fixture.root.join("music/part.mp3"), bytes).unwrap();
    let before = fixture.files();
    let results = session.scan(&|_| {}).unwrap().unwrap();
    let suggestions = ticked(&results);
    assert_eq!(suggestions.len(), 6);
    let part = |results: &Results| {
        let mut rows = results.problems.iter();
        let row = rows.find(|row| row.path.ends_with("part.mp3")).unwrap();
        assert!(!row.suggested && row.detail.contains("of music left"));
        row.id
            .filter(|_| row.removable && row.playable && row.seconds > 0)
    };
    let id = part(&results).unwrap();

    let checked = session.check_broken(&suggestions).unwrap();
    assert_eq!((checked.files, checked.parts), (6, 0));
    assert!(checked.skipped.is_empty() && checked.bytes > 0);
    assert_eq!(session.clean(&|_| {}).unwrap().files, 6);
    let after = session.results().unwrap().unwrap();
    assert_eq!(after.problems.len(), results.problems.len() - 6);
    assert_eq!(suggested(&after), suggested(&results));
    assert!(part(&after).is_some());
    let rows = session.quarantine().unwrap();
    assert!(
        rows.iter()
            .all(|row| row.kept.is_none() && row.damage.is_some())
    );
    session.restore(&fixture.quarantine_ids()).unwrap();
    assert_eq!(fixture.files(), before);

    let checked = session.check_broken(&[id]).unwrap();
    assert_eq!((checked.files, checked.parts), (1, 1));
    // Songs are not broken, and broken files are no duplicates.
    let song = files(&results).next().unwrap().id;
    assert_eq!(session.check_broken(&[song]).unwrap().files, 0);
    assert_eq!(session.check(&[id]).unwrap().files, 0);

    // Protected files are still listed, but cannot be moved.
    session.protect(&[fixture.root.join("music")]).unwrap();
    let guarded = session.results().unwrap().unwrap();
    assert_eq!(guarded.problems.len(), results.problems.len());
    assert!(
        guarded
            .problems
            .iter()
            .all(|row| row.id.is_some() && !row.removable)
    );
    assert_eq!(session.check_broken(&suggestions).unwrap().files, 0);
    assert_eq!(fixture.files(), before);

    // Without results on the screen there is nothing to confirm.
    session.set_kind("pictures").unwrap();
    assert!(session.check_broken(&suggestions).is_err());
}

#[test]
fn problems_can_be_played_if_there_is_something_to_hear() {
    let (fixture, results) = Fixture::new();
    let session = &fixture.session;
    let music = fixture.root.join("music");
    let song = files(&results).find(|file| file.name.ends_with(".mp3"));
    let song = fs::read(session.file(song.unwrap().id).unwrap()).unwrap();
    let part = [&vec![0; 2 * song.len()][..], &song].concat();
    fs::write(music.join("part.mp3"), part).unwrap();
    let mut wma = vec![0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11];
    wma.extend([7; 3000]);
    fs::write(music.join("song.wma"), wma).unwrap();
    let before = fixture.files();

    let results = session.scan(&|_| {}).unwrap().unwrap();
    let row = |name: &str| {
        let mut rows = results.problems.iter();
        rows.find(|row| row.path.ends_with(name)).unwrap()
    };
    assert!(results.problems.iter().all(|row| row.id.is_some()));
    for silent in ["empty.mp3", "page.mp3", "zeros.mp3", "tag.mp3"] {
        assert!(row(silent).removable && !row(silent).playable, "{silent}");
    }
    assert!(!row("song.wma").playable && !row("song.wma").removable);
    assert!(row("cut-off-flac.flac").playable && !row("cut-off-flac.flac").removable);
    assert!(row("part.mp3").playable);

    // The player gets a song that starts at once and is as long as the music.
    let path = session.file(row("part.mp3").id.unwrap()).unwrap();
    assert!(session.has_part_of_song(&path));
    let wav = media::read_part(&path, None, true).unwrap().unwrap();
    assert_eq!((wav.kind, &wav.bytes[..4]), ("audio/wav", &b"RIFF"[..]));
    let seconds = wav.total / (4 * 44_100);
    assert!(seconds.abs_diff(row("part.mp3").seconds.into()) <= 1);
    let whole = session.file(files(&results).next().unwrap().id).unwrap();
    assert!(!session.has_part_of_song(&whole));

    // An id is not a permission to move the file.
    let others = results.problems.iter().filter(|row| !row.removable);
    let others: Vec<usize> = others.map(|row| row.id.unwrap()).collect();
    assert_eq!(session.check_broken(&others).unwrap().files, 0);
    session.clean(&|_| {}).unwrap();
    assert_eq!(fixture.files(), before);

    // A file that is gone has no buttons.
    fs::remove_file(music.join("song.wma")).unwrap();
    let after = session.results().unwrap().unwrap();
    let gone = after
        .problems
        .iter()
        .find(|row| row.path.ends_with("song.wma"));
    assert!(gone.is_none_or(|row| row.id.is_none() && !row.playable));
}

#[test]
fn deleting_needs_the_typed_word() {
    let (fixture, results) = Fixture::new();
    let chosen = suggested(&results);
    fixture.session.check(&chosen).unwrap();
    fixture.session.clean(&|_| {}).unwrap();
    let quarantined = fixture.quarantine_ids();
    for typed in ["", "yes", "Delete it"] {
        assert!(fixture.session.delete(&quarantined, typed).is_err());
    }
    assert_eq!(fixture.quarantine_ids(), quarantined);
    let done = fixture.session.delete(&quarantined[..5], "delete").unwrap();
    assert_eq!(done.files, 5);
    assert_eq!(fixture.quarantine_ids(), quarantined[5..]);
}

#[test]
fn scans_can_be_cancelled_and_keep_the_old_results() {
    let (fixture, results) = Fixture::new();
    let first = fixture.session.file(results.groups[0].files[0].id);
    let busy = AtomicU32::new(0);
    let outcome = fixture.session.scan(&|_| {
        // While it runs, nothing else can use the database.
        busy.fetch_add(
            u32::from(fixture.session.results().is_err()),
            Ordering::Relaxed,
        );
    });
    assert!(outcome.unwrap().is_some());
    assert!(busy.load(Ordering::Relaxed) > 0);
    assert!(
        fixture
            .session
            .file(results.groups[0].files[0].id)
            .is_none()
    );
    assert!(first.is_some());

    // Remove the stored hashes, so that the scan has enough to do.
    let session = Session::new(fixture.root.join("other.db"));
    session.start().unwrap();
    session.add_folders(vec![fixture.root.join("music")]);
    let outcome = session.scan(&|_| session.cancel()).unwrap();
    assert!(outcome.is_none());
    assert!(
        session.scan(&|_| {}).unwrap().is_some(),
        "it can scan again"
    );
}

#[test]
fn a_second_program_is_refused() {
    let (fixture, _) = Fixture::new();
    let path = fixture.root.join("library.db");
    let second = Session::new(path.clone());
    assert!(second.start().unwrap_err().contains("already running"));
    assert!(second.results().is_err());
    assert!(Database::open(&path).is_err());
}

#[test]
fn serves_whole_files_in_parts() {
    let (fixture, results) = Fixture::new();
    let path = fixture.session.file(results.groups[0].files[0].id).unwrap();
    let whole = fs::read(&path).unwrap();
    let mut read = Vec::new();
    while read.len() < whole.len() {
        let range = format!("bytes={}-", read.len());
        let part = media::read_part(&path, Some(&range), false)
            .unwrap()
            .unwrap();
        assert_eq!(
            (part.start, part.total),
            (read.len() as u64, whole.len() as u64)
        );
        read.extend(part.bytes);
    }
    assert!(read == whole);
    let after = format!("bytes={}-", whole.len());
    assert!(
        media::read_part(&path, Some(&after), false)
            .unwrap()
            .is_none()
    );
}
