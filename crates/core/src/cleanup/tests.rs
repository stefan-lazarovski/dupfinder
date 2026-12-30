use std::cell::Cell;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, SystemTime};

use xtask::synth::{Pcm, Rng};
use xtask::testset::{self, Config};

use super::*;
use crate::{Options, Outcome};

thread_local! {
    static CRASH_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Called by the real code between the steps of a change.
pub fn checkpoint(step: &str) {
    if CRASH_AT.get() == Some(step) {
        CRASH_AT.set(None);
        panic!("simulated crash");
    }
}

fn crash_at(step: &'static str, run: impl FnOnce()) {
    CRASH_AT.set(Some(step));
    assert!(catch(run).is_err(), "it should have crashed");
}

fn catch(run: impl FnOnce()) -> std::thread::Result<()> {
    std::panic::catch_unwind(AssertUnwindSafe(run))
}

use std::panic::AssertUnwindSafe;

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dupfinder-clean-{}-{id}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir_all(root.join("music")).unwrap();
        Self {
            root: fs::canonicalize(root).unwrap(),
        }
    }

    fn music(&self) -> PathBuf {
        self.root.join("music")
    }

    /// Later files are newer.
    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        static AGE: AtomicU32 = AtomicU32::new(0);
        let path = name
            .split('/')
            .fold(self.music(), |dir, part| dir.join(part));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        let seconds = 1_000_000_000 + u64::from(AGE.fetch_add(1, Ordering::Relaxed));
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap();
        path
    }

    fn database(&self) -> Database {
        Database::open(&self.root.join("library.db")).unwrap()
    }

    fn scan(&self) -> crate::Report {
        self.scan_kind(Kind::Music)
    }

    fn scan_kind(&self, kind: Kind) -> crate::Report {
        let options = Options {
            kind,
            folders: vec![self.music()],
            rehash: false,
            fast: false,
        };
        let never = AtomicBool::new(false);
        match crate::scan(&mut self.database(), &options, &never, &|_| {}).unwrap() {
            Outcome::Completed(report) => report,
            Outcome::Cancelled => panic!("cancelled"),
        }
    }

    fn plan(&self, remove: &[&PathBuf]) -> Plan {
        let remove: Vec<_> = remove.iter().map(|path| path.to_path_buf()).collect();
        let remove = (!remove.is_empty()).then_some(remove.as_slice());
        plan(&self.database(), remove).unwrap()
    }

    fn apply(&self, plan: &Plan) -> Changes {
        apply(
            &mut self.database(),
            plan,
            &AtomicBool::new(false),
            &|_, _| {},
        )
        .unwrap()
    }

    fn restore_all(&self) -> Changes {
        restore(&mut self.database(), None, &AtomicBool::new(false)).unwrap()
    }

    fn delete_all(&self) -> Changes {
        let mut database = self.database();
        let entries = quarantined(&database).unwrap();
        delete(&mut database, &entries, &AtomicBool::new(false)).unwrap()
    }

    fn in_quarantine(&self) -> usize {
        quarantined(&self.database()).unwrap().len()
    }

    fn files(&self) -> BTreeMap<PathBuf, (SystemTime, Hash)> {
        let mut files = BTreeMap::new();
        let mut folders = vec![self.music()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let time = fs::metadata(&path).unwrap().modified().unwrap();
                    let hash = blake3::hash(&fs::read(&path).unwrap()).into();
                    files.insert(path, (time, hash));
                }
            }
        }
        files
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn mp3(seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed, 0);
    let left: Vec<f32> = (0..4 * 44_100)
        .map(|_| rng.between(-0.5, 0.5) as f32)
        .collect();
    let pcm = Pcm {
        rate: 44_100,
        right: left.clone(),
        left,
    };
    let encoding = xtask::mp3::Encoding::cbr(xtask::mp3::Bitrate::Kbps128);
    xtask::mp3::encode(&pcm, encoding).unwrap()
}

/// Two copies of one song, scanned. The first is the one to keep.
fn two_copies() -> (Fixture, PathBuf, PathBuf) {
    let fixture = Fixture::new();
    let keep = fixture.write("a.mp3", &mp3(1));
    let extra = fixture.write("sub/b.mp3", &mp3(1));
    fixture.scan();
    (fixture, keep, extra)
}

fn reasons(skipped: &[Skipped]) -> Vec<&str> {
    skipped
        .iter()
        .map(|skipped| skipped.reason.as_str())
        .collect()
}

#[test]
fn cleans_and_restores_the_test_set() {
    let fixture = Fixture::new();
    let config = Config {
        seed: 1,
        songs: 2,
        detailed: 2,
        target_secs: 45.0,
    };
    let manifest = testset::generate(&fixture.music(), config).unwrap();
    let report = fixture.scan();
    let before = fixture.files();

    let plan = fixture.plan(&[]);
    assert_eq!(fixture.files(), before, "planning changed something");
    let changes = fixture.apply(&plan);
    assert!(changes.skipped.is_empty(), "{:?}", changes.skipped);
    // Six extra MP3 files with the same audio for each of the two songs, three more files with the
    // samples of a FLAC file, and one with other tags for OGG and for M4A.
    let extra = if cfg!(windows) { 22 } else { 20 };
    assert_eq!((plan.moves.len(), changes.done.len()), (extra, extra));
    assert_eq!(plan.suggestions.len(), 2);

    let moved: HashSet<&PathBuf> = changes.done.iter().collect();
    for path in &moved {
        assert!(!path.exists());
        let inside = path.strip_prefix(fixture.music()).unwrap();
        let name = inside.components().map(|c| c.as_os_str().to_str().unwrap());
        let name = name.collect::<Vec<_>>().join("/");
        let file = manifest
            .files
            .iter()
            .find(|file| file.path == name)
            .unwrap();
        let exact = [
            "reference",
            "copy",
            "retagged",
            "untagged",
            "id3v1",
            "ape",
            "artwork",
            "flac",
            "flac-tags",
            "wav",
            "wav-tags",
            "ogg",
            "ogg-tags",
            "aac",
            "aac-tags",
        ];
        assert!(exact.contains(&file.variant.as_str()), "{name} was moved");
    }
    for group in &report.groups {
        for audio in &group.audio {
            assert!(audio.files().any(|file| file.path.exists()));
        }
    }
    // Nothing is left to do, and scans do not look into the quarantine.
    assert!(fixture.plan(&[]).moves.is_empty());
    assert_eq!(fixture.scan().files, report.files - extra);

    let restored = fixture.restore_all();
    assert!(restored.skipped.is_empty(), "{:?}", restored.skipped);
    assert_eq!(fixture.files(), before);
    assert!(!fixture.music().join(QUARANTINE).exists());
}

#[test]
fn choosing_nothing_moves_nothing() {
    let (fixture, _, _) = two_copies();
    assert!(
        plan(&fixture.database(), Some(&[]))
            .unwrap()
            .moves
            .is_empty()
    );
    assert_eq!(fixture.plan(&[]).moves.len(), 1);
}

#[test]
fn only_one_program_can_open_the_database() {
    let fixture = Fixture::new();
    let first = fixture.database();
    let path = fixture.root.join("library.db");
    assert!(matches!(Database::open(&path), Err(Error::InUse)));
    drop(first);
    assert!(Database::open(&path).is_ok());
}

#[test]
fn likely_files_only_move_when_named() {
    let fixture = Fixture::new();
    let song = xtask::synth::Song::new(Rng::new(5, 0), 40.0).render();
    let encode = |bitrate| {
        let encoding = xtask::mp3::Encoding::cbr(bitrate);
        xtask::mp3::encode(&song, encoding).unwrap()
    };
    let low = fixture.write("low.mp3", &encode(xtask::mp3::Bitrate::Kbps128));
    let high = fixture.write("high.mp3", &encode(xtask::mp3::Bitrate::Kbps320));
    let report = fixture.scan();
    assert_eq!(report.groups[0].level(), Level::Likely);

    let plan = fixture.plan(&[]);
    assert!(plan.moves.is_empty());
    assert_eq!(plan.suggestions[0].keep, high);
    assert_eq!(
        plan.suggestions[0].others,
        [(low.clone(), "it has a higher bitrate")]
    );

    // Never both.
    let plan = fixture.plan(&[&low, &high]);
    assert!(plan.moves.is_empty());
    assert_eq!(reasons(&plan.skipped), ["no other copy would be left"; 2]);

    let plan = fixture.plan(&[&high]);
    assert_eq!(plan.moves[0].reason, "you chose to remove the other one");
    assert_eq!(fixture.apply(&plan).done, [high]);
    assert!(low.exists());
}

#[test]
fn files_changed_after_the_scan_are_skipped() {
    type Change = fn(&Path, &Path);
    let cases: [(Change, &str); 5] = [
        (|_, extra| fs::write(extra, mp3(2)).unwrap(), "it changed"),
        (
            |keep, _| fs::write(keep, mp3(2)).unwrap(),
            "the copy to keep changed",
        ),
        (
            |keep, _| fs::remove_file(keep).unwrap(),
            "the copy to keep cannot be opened",
        ),
        (|_, extra| fs::remove_file(extra).unwrap(), ""),
        (
            |keep, extra| {
                fs::remove_file(extra).unwrap();
                fs::hard_link(keep, extra).unwrap();
            },
            "it has several names",
        ),
    ];
    for (change, expected) in cases {
        let (fixture, keep, extra) = two_copies();
        let plan = fixture.plan(&[]);
        assert_eq!((&plan.moves[0].path, &plan.moves[0].keep), (&extra, &keep));
        // After the plan was made, so only the last check can notice.
        change(&keep, &extra);
        let before = fixture.files();
        let changes = fixture.apply(&plan);
        assert!(changes.done.is_empty());
        assert!(
            changes.skipped[0].reason.starts_with(expected),
            "{changes:?}"
        );
        assert_eq!(fixture.files(), before);
        // A new plan also leaves changed files alone.
        assert!(fixture.plan(&[]).moves.is_empty());
    }
}

#[test]
fn protected_folders_are_never_touched() {
    let (fixture, keep, extra) = two_copies();
    // Protecting it after planning must be enough.
    let old_plan = fixture.plan(&[]);
    let folder = extra.parent().unwrap();
    fixture.database().protect(folder).unwrap();
    assert!(fixture.apply(&old_plan).done.is_empty());

    let named = fixture.plan(&[&extra]);
    assert!(named.moves.is_empty());
    assert_eq!(reasons(&named.skipped), ["it is in a protected folder"]);
    // The protected copy is now the one to keep.
    let plan = fixture.plan(&[]);
    assert_eq!((&plan.moves[0].path, &plan.moves[0].keep), (&keep, &extra));

    assert!(fixture.database().unprotect(folder).unwrap());
    assert_eq!(fixture.plan(&[]).moves[0].path, extra);
}

#[test]
fn a_crash_at_any_step_loses_nothing() {
    for step in ["logged", "changed"] {
        // While moving to quarantine.
        let (fixture, _, extra) = two_copies();
        let before = fixture.files();
        let plan = fixture.plan(&[]);
        crash_at(step, || drop(fixture.apply(&plan)));
        assert_eq!(fixture.files().len(), 2);
        assert!(recover(&mut fixture.database()).unwrap().is_empty());
        assert_eq!(fixture.in_quarantine(), usize::from(step == "changed"));
        fixture.restore_all();
        assert_eq!(fixture.files(), before);

        // While restoring.
        fixture.apply(&fixture.plan(&[]));
        crash_at(step, || drop(fixture.restore_all()));
        assert!(recover(&mut fixture.database()).unwrap().is_empty());
        assert_eq!(fixture.in_quarantine(), usize::from(step == "logged"));
        fixture.restore_all();
        assert_eq!(fixture.files(), before);

        // While deleting.
        fixture.apply(&fixture.plan(&[]));
        crash_at(step, || drop(fixture.delete_all()));
        assert!(recover(&mut fixture.database()).unwrap().is_empty());
        assert_eq!(fixture.in_quarantine(), usize::from(step == "logged"));
        fixture.delete_all();
        assert!(!extra.exists());
        assert_eq!(fixture.files().len(), 1);
    }
}

#[test]
fn an_upgrade_keeps_the_undo_log() {
    let to_8 = "DROP TABLE kept_pairs;";
    let to_7 = "DROP TABLE kept_pairs; ALTER TABLE moves DROP COLUMN damage;";
    let to_6 = "DROP TABLE kept_pairs; ALTER TABLE moves DROP COLUMN damage; ALTER TABLE moves DROP COLUMN level;";
    let to_5 = format!("{to_6} DROP TABLE looks;");
    let to_4 = "DROP TABLE kept_pairs; ALTER TABLE moves DROP COLUMN damage; ALTER TABLE moves DROP COLUMN level;
        DROP TABLE looks; DROP TABLE last_scan;
        ALTER TABLE scanned_folders RENAME TO new_folders;
        CREATE TABLE scanned_folders (path BLOB PRIMARY KEY) WITHOUT ROWID;
        INSERT INTO scanned_folders SELECT path FROM new_folders;
        DROP TABLE new_folders;";
    let to_3 = format!("{to_4} DROP TABLE notes;");
    for (version, undo) in [
        (3, to_3.as_str()),
        (4, to_4),
        (5, &to_5),
        (6, to_6),
        (7, to_7),
        (8, to_8),
    ] {
        let (fixture, _, extra) = two_copies();
        fixture.apply(&fixture.plan(&[]));
        // Take the database back to an older version.
        let old = rusqlite::Connection::open(fixture.root.join("library.db")).unwrap();
        old.execute_batch(&format!("{undo} PRAGMA user_version = {version};"))
            .unwrap();
        drop(old);
        assert_eq!(fixture.in_quarantine(), 1);
        let entry = quarantined(&fixture.database()).unwrap().remove(0);
        assert_eq!(entry.level.is_some(), version >= 7);
        assert_eq!(entry.damage, None);
        assert_eq!(fixture.restore_all().done, [extra]);
        // What an older version moved can also still be deleted.
        fixture.apply(&fixture.plan(&[]));
        let old = rusqlite::Connection::open(fixture.root.join("library.db")).unwrap();
        old.execute("UPDATE moves SET level = NULL", []).unwrap();
        drop(old);
        assert_eq!(fixture.delete_all().done.len(), 1);
        let folders = fixture.database().scanned_folders(Kind::Music).unwrap();
        assert_eq!(folders, [fixture.music()]);
        assert_eq!(fixture.database().last_kind().unwrap(), Kind::Music);
        assert_eq!(fixture.scan().files_read, 0, "version {version}");
    }
}

#[test]
fn empty_files_that_version_7_moved_can_be_deleted() {
    let (fixture, empty) = one_empty();
    fixture.apply(&empty_plan(&fixture));
    let old = rusqlite::Connection::open(fixture.root.join("library.db")).unwrap();
    old.execute_batch(
        "DROP TABLE kept_pairs; ALTER TABLE moves DROP COLUMN damage; PRAGMA user_version = 7;",
    )
    .unwrap();
    drop(old);
    let entry = quarantined(&fixture.database()).unwrap().remove(0);
    assert_eq!(entry.damage, Some(Damage::Empty));
    assert_eq!(fixture.delete_all().done, [empty]);
}

/// The bytes of a generated picture.
fn picture(path: &str) -> Vec<u8> {
    let set = xtask::pictures::generate(1);
    let file = set.into_iter().find(|file| file.path == path);
    file.unwrap().bytes
}

#[test]
fn pictures_are_moved_and_restored() {
    let fixture = Fixture::new();
    let plain = fixture.write("a.jpg", &picture("photo1/no details.jpg"));
    let best = fixture.write("copy/b (1).jpg", &picture("photo1/captioned.jpg"));
    let camera = fixture.write("c.jpg", &picture("photo1/IMG_0001.jpg"));
    let kept = fixture.write("safe/d.png", &picture("drawing1/drawing.png"));
    let extra = fixture.write("e.png", &picture("drawing1/titled.png"));
    fixture.write("f.jpg", &picture("photo1/look-alikes/rotated.jpg"));
    fixture
        .database()
        .protect(&fixture.music().join("safe"))
        .unwrap();
    let before = fixture.files();
    fixture.scan_kind(Kind::Pictures);

    let plan = fixture.plan(&[]);
    let mut moves: Vec<_> = plan.moves.iter().map(|m| (&m.path, &m.keep)).collect();
    moves.sort();
    // The copy with the most details stays, and so does the protected one.
    let mut expected = [(&plain, &best), (&camera, &best), (&extra, &kept)];
    expected.sort();
    assert_eq!(moves, expected);
    let reason = plan.moves.iter().find(|m| m.path == plain).unwrap().reason;
    assert_eq!(reason, "it has more camera details");
    assert_eq!(fixture.apply(&plan).done.len(), 3);
    assert_eq!(fixture.files().len(), before.len());
    assert_eq!(fixture.restore_all().done.len(), 3);
    assert_eq!(fixture.files(), before);
}

#[test]
fn the_largest_similar_picture_is_suggested() {
    let fixture = Fixture::new();
    let files = xtask::looks::generate(1, 1).unwrap();
    let write = |name: &str, path: &str| {
        let file = files.iter().find(|file| file.path == path).unwrap();
        fixture.write(name, &file.bytes)
    };
    let half = write("half.jpg", "scene0/copies/half.jpg");
    let whole = write("whole.webp", "scene0/copies/whole.webp");
    let worse = write("worse.jpg", "scene0/copies/worse.jpg");
    fixture.scan_kind(Kind::Pictures);
    let plan = fixture.plan(&[]);
    assert!(plan.moves.is_empty(), "nothing similar may be selected");
    let suggestion = &plan.suggestions[0];
    assert_eq!(suggestion.keep, whole);
    let mut others = suggestion.others.clone();
    others.sort();
    assert_eq!(
        others,
        [
            (half.clone(), "it has more pixels"),
            (worse, "it is a larger file")
        ]
    );
    // The user can choose it.
    let chosen = fixture.plan(&[&half]);
    assert_eq!(
        (chosen.moves[0].level, &chosen.moves[0].keep),
        (Level::Likely, &whole)
    );
    assert_eq!(fixture.apply(&chosen).done, [half]);
}

#[test]
fn a_picture_with_companions_is_not_selected() {
    let fixture = Fixture::new();
    let bytes = picture("photo1/IMG_0001.jpg");
    let live = fixture.write("a/IMG_1.jpg", &bytes);
    let video = fixture.write("a/IMG_1.MOV", b"video");
    let edited = fixture.write("b/IMG_1.jpg", &bytes);
    fixture.write("b/IMG_1.jpg.xmp", b"edits");
    let plain = fixture.write("c/IMG_1.jpg", &bytes);
    fixture.scan_kind(Kind::Pictures);

    let plan = fixture.plan(&[]);
    let moves: Vec<_> = plan.moves.iter().map(|m| &m.path).collect();
    assert_eq!(moves, [&plain]);
    assert_eq!(plan.skipped.len(), 1);
    assert!(plan.skipped[0].reason.starts_with("another file belongs"));
    // The user can still choose it, but the video stays.
    let chosen = fixture.plan(&[&live]);
    assert_eq!(chosen.moves[0].keep, edited);
    assert_eq!(fixture.apply(&chosen).done, [live]);
    assert!(video.exists());
}

#[test]
fn a_missing_drive_does_not_settle_anything() {
    let (fixture, _, extra) = two_copies();
    let plan = fixture.plan(&[]);
    crash_at("changed", || drop(fixture.apply(&plan)));
    let away = fixture.root.join("unplugged");
    fs::rename(fixture.music(), &away).unwrap();
    let unknown = recover(&mut fixture.database()).unwrap();
    assert_eq!(unknown[0].path, extra);
    fs::rename(&away, fixture.music()).unwrap();
    assert!(recover(&mut fixture.database()).unwrap().is_empty());
    assert_eq!(fixture.restore_all().done, [extra]);
}

#[test]
fn nothing_is_ever_overwritten() {
    let (fixture, keep, extra) = two_copies();
    let target = fixture.root.join("target.mp3");
    fs::write(&target, "mine").unwrap();
    assert!(move_new(&keep, &target).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"mine");
    assert!(keep.exists());

    fixture.apply(&fixture.plan(&[]));
    fs::write(&extra, "a new file in the old place").unwrap();
    let changes = fixture.restore_all();
    assert_eq!(
        reasons(&changes.skipped),
        ["there already is a file in that place"]
    );
    assert_eq!(fs::read(&extra).unwrap(), b"a new file in the old place");
    assert_eq!(fixture.in_quarantine(), 1);
}

#[test]
fn restores_single_files_by_name() {
    let (fixture, _, extra) = two_copies();
    fixture.apply(&fixture.plan(&[]));
    let mut database = fixture.database();
    let never = AtomicBool::new(false);
    let other = fixture.music().join("other.mp3");
    let changes = restore(&mut database, Some(&[other, extra.clone()]), &never).unwrap();
    assert_eq!(changes.done, [extra]);
    assert_eq!(reasons(&changes.skipped), ["it is not in quarantine"]);
}

#[test]
fn deleting_checks_every_file() {
    // The kept copy is gone, so this is the last one.
    let (fixture, keep, _) = two_copies();
    fixture.apply(&fixture.plan(&[]));
    fs::remove_file(&keep).unwrap();
    let changes = fixture.delete_all();
    assert!(changes.done.is_empty());
    assert!(
        changes.skipped[0]
            .reason
            .starts_with("this may be the last copy")
    );

    // The file in quarantine is not the one that was put there.
    let (fixture, _, _) = two_copies();
    fixture.apply(&fixture.plan(&[]));
    let entry = quarantined(&fixture.database()).unwrap().remove(0);
    fs::write(&entry.quarantined, "changed").unwrap();
    let extra = entry.quarantined.with_file_name("not in the log.mp3");
    fs::write(&extra, "x").unwrap();
    let changes = fixture.delete_all();
    assert_eq!(
        reasons(&changes.skipped),
        ["it changed while it was in quarantine"]
    );

    // Files that are not in the log stay, and so does their folder.
    fs::write(&entry.quarantined, mp3(1)).unwrap();
    assert_eq!(fixture.delete_all().done.len(), 1);
    assert!(extra.exists());
    assert_eq!(fixture.in_quarantine(), 0);
}

#[test]
fn kept_copies_can_be_replaced_later() {
    let fixture = Fixture::new();
    let a = fixture.write("a.mp3", &mp3(1));
    let b = fixture.write("b.mp3", &mp3(1));
    let c = fixture.write("c.mp3", &mp3(1));
    fixture.scan();
    // c is moved in favour of a, then a in favour of b.
    let only_c = fixture.plan(&[&c]);
    assert_eq!(only_c.moves[0].keep, a);
    fixture.apply(&only_c);
    fixture.apply(&fixture.plan(&[&a]));
    assert_eq!(fixture.delete_all().done.len(), 2);
    assert!(b.exists());
}

/// One song at three bitrates. The names say that these are different versions, so each pair is
/// a Possible match.
fn three_versions() -> (Fixture, [PathBuf; 3]) {
    use xtask::mp3::Bitrate::{Kbps128, Kbps192, Kbps320};
    let fixture = Fixture::new();
    let versions = [
        ("song.mp3", Kbps128),
        ("song (live).mp3", Kbps192),
        ("song (remix).mp3", Kbps320),
    ];
    let paths = versions.map(|(name, bitrate)| fixture.write(name, &song_at(bitrate)));
    let report = fixture.scan();
    assert!(report.groups.is_empty());
    assert_eq!(report.possible.len(), 3);
    (fixture, paths)
}

fn song_at(bitrate: xtask::mp3::Bitrate) -> Vec<u8> {
    let song = xtask::synth::Song::new(Rng::new(5, 0), 40.0).render();
    xtask::mp3::encode(&song, xtask::mp3::Encoding::cbr(bitrate)).unwrap()
}

#[test]
fn possible_files_only_move_when_named() {
    let (fixture, [a, b, _]) = three_versions();
    let before = fixture.files();
    let plan = fixture.plan(&[]);
    assert!(plan.moves.is_empty() && plan.suggestions.is_empty());

    let plan = fixture.plan(&[&a, &b]);
    let levels: Vec<Level> = plan.moves.iter().map(|planned| planned.level).collect();
    assert_eq!(levels, [Level::Possible; 2]);
    assert_eq!(fixture.apply(&plan).done.len(), 2);
    fixture.restore_all();
    assert_eq!(fixture.files(), before);

    // Deleting works while the other file is there.
    fixture.apply(&fixture.plan(&[&a]));
    assert_eq!(fixture.delete_all().done, [a]);
}

#[test]
fn a_direct_partner_of_a_possible_file_stays() {
    let (fixture, [a, b, c]) = three_versions();
    let plan = fixture.plan(&[&a, &b, &c]);
    assert!(plan.moves.is_empty());
    assert_eq!(reasons(&plan.skipped), ["no other copy would be left"; 3]);

    // Now a only resembles b, and b resembles c.
    let bytes = dupfinder_platform::path_to_bytes;
    let edited = rusqlite::Connection::open(fixture.root.join("library.db")).unwrap();
    let query = "DELETE FROM matches WHERE path_a IN (?1, ?2) AND path_b IN (?1, ?2)";
    let removed = edited.execute(query, rusqlite::params![bytes(&a), bytes(&c)]);
    assert_eq!(removed.unwrap(), 1);
    drop(edited);
    let plan = fixture.plan(&[&a, &b]);
    assert_eq!(plan.moves.len(), 1);
    assert_eq!((&plan.moves[0].path, &plan.moves[0].keep), (&b, &c));
    assert_eq!(reasons(&plan.skipped), ["no other copy would be left"]);
    assert_eq!(plan.skipped[0].path, a);

    // b leaves first, then a has no partner any more.
    fixture.apply(&fixture.plan(&[&b]));
    assert!(fixture.plan(&[&a]).moves.is_empty());
}

#[test]
fn possible_files_are_checked_like_others() {
    let (fixture, [a, b, c]) = three_versions();
    fs::hard_link(&b, b.with_file_name("name.txt")).unwrap();
    let plan = fixture.plan(&[&b]);
    assert_eq!(reasons(&plan.skipped), [HARD_LINKED]);
    assert!(plan.moves.is_empty());

    let early = fixture.plan(&[&a]);
    fs::write(&a, mp3(3)).unwrap();
    assert!(fixture.plan(&[&a]).moves.is_empty());
    assert!(fixture.apply(&early).done.is_empty());

    let early = fixture.plan(&[&c]);
    assert_eq!(early.moves.len(), 1);
    fixture.database().protect(&fixture.music()).unwrap();
    assert!(fixture.plan(&[&c]).moves.is_empty());
    assert!(fixture.apply(&early).done.is_empty());
    assert!(a.exists() && b.exists() && c.exists());
}

#[test]
fn deleting_a_possible_file_needs_the_very_file_it_matched() {
    use xtask::mp3::Bitrate::{Kbps128, Kbps192, Kbps320};
    // The kept file is later removed in favour of an identical copy.
    let fixture = Fixture::new();
    let plain = fixture.write("song.mp3", &song_at(Kbps128));
    let live = fixture.write("song (live).mp3", &song_at(Kbps192));
    fixture.write("song (live) 2.mp3", &song_at(Kbps192));
    let report = fixture.scan();
    let kept = &report.possible[0];
    let kept = [&kept.a, &kept.b].into_iter().find(|p| **p != plain);
    let kept = kept.unwrap().clone();
    fixture.apply(&fixture.plan(&[&plain]));
    fixture.apply(&fixture.plan(&[&kept]));
    let changes = fixture.delete_all();
    assert_eq!(changes.done, [kept]);
    assert!(changes.skipped[0].reason.contains("last copy"));
    assert_eq!(fixture.in_quarantine(), 1);
    drop((fixture, live));

    // A Likely match whose kept file later leaves for a file that is only Possible.
    let fixture = Fixture::new();
    let low = fixture.write("song.mp3", &song_at(Kbps128));
    let high = fixture.write("song b.mp3", &song_at(Kbps320));
    fixture.write("song (live).mp3", &song_at(Kbps192));
    fixture.scan();
    // The group keeps a file, although both also resemble the live version.
    let both = fixture.plan(&[&low, &high]);
    assert!(both.moves.is_empty());
    assert_eq!(reasons(&both.skipped), ["no other copy would be left"; 2]);
    let plan = fixture.plan(&[&low]);
    assert_eq!(plan.moves[0].level, Level::Likely);
    fixture.apply(&plan);
    let plan = fixture.plan(&[&high]);
    assert_eq!(plan.moves[0].level, Level::Possible);
    fixture.apply(&plan);
    let changes = fixture.delete_all();
    assert_eq!(changes.done, [high]);
    assert_eq!(changes.skipped[0].path, low);
}

#[test]
fn keeping_both_lasts_and_can_be_taken_back() {
    let (fixture, [a, b, c]) = three_versions();
    let before = fixture.files();
    let counts = |report: &crate::Report| (report.possible.len(), report.kept.len());
    assert!(fixture.database().keep_both(&b, &a).unwrap());
    assert!(
        fixture.database().keep_both(&a, &b).unwrap(),
        "twice is fine"
    );
    // It is gone at once and after another scan. The other pairs can still be used.
    let left = fixture.database().possible_pairs().unwrap();
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|(x, y)| *x == c || *y == c));
    assert_eq!(counts(&fixture.scan()), (2, 1));
    let plan = fixture.plan(&[&a]);
    assert_eq!((plan.moves.len(), &plan.moves[0].keep), (1, &c));
    // With c ticked too, a and b have nothing left that they match.
    assert!(fixture.plan(&[&a, &c]).moves.iter().all(|m| m.path == c));

    // With both pairs of a marked, nothing justifies moving it.
    assert!(fixture.database().keep_both(&a, &c).unwrap());
    let plan = fixture.plan(&[&a]);
    assert!(plan.moves.is_empty());
    let reason = "the last scan did not find a duplicate of it";
    assert_eq!(reasons(&plan.skipped), [reason]);
    assert_eq!(fixture.files(), before);

    fixture.database().compare_again(&c, &a).unwrap();
    assert_eq!(fixture.plan(&[&a]).moves.len(), 1);
    assert_eq!(counts(&fixture.scan()), (2, 1));
    fixture.database().compare_again(&a, &b).unwrap();
    assert_eq!(counts(&fixture.scan()), (3, 0));
    assert_eq!(fixture.files(), before);
}

#[test]
fn keeping_both_is_about_the_music_not_the_file() {
    let (fixture, [a, b, _]) = three_versions();
    assert!(fixture.database().keep_both(&a, &b).unwrap());
    // Another folder, and other tags.
    fs::create_dir(fixture.music().join("sub")).unwrap();
    let moved = fixture.music().join("sub").join("song.mp3");
    fs::rename(&a, &moved).unwrap();
    let mut tagged = fs::read(&b).unwrap();
    let mut tag = [0; 128];
    tag[..8].copy_from_slice(b"TAGtitle");
    tagged.extend(tag);
    fs::write(&b, tagged).unwrap();
    // The file changed after the scan, so nobody knows what it holds now.
    assert!(!fixture.database().keep_both(&b, &moved).unwrap());
    let report = fixture.scan();
    assert_eq!((report.possible.len(), report.kept.len()), (2, 1));

    // Other music under the same name: it shows up again.
    fs::write(&b, song_at(xtask::mp3::Bitrate::Kbps256)).unwrap();
    let report = fixture.scan();
    assert_eq!((report.possible.len(), report.kept.len()), (3, 0));

    fs::remove_file(&b).unwrap();
    assert!(!fixture.database().keep_both(&b, &moved).unwrap());
}

/// An empty song in a subfolder next to other files, scanned.
fn one_empty() -> (Fixture, PathBuf) {
    let fixture = Fixture::new();
    fixture.write("a.mp3", &mp3(1));
    fixture.write("b.mp3", &mp3(1));
    fixture.write("broken.mp3", b"not music");
    let empty = fixture.write("sub/empty.mp3", b"");
    fixture.scan();
    (fixture, empty)
}

fn paths(plan: &Plan) -> Vec<PathBuf> {
    plan.broken.iter().map(|file| file.path.clone()).collect()
}

fn empty_plan(fixture: &Fixture) -> Plan {
    plan_empty(&fixture.database()).unwrap()
}

#[test]
fn only_empty_files_are_moved_and_restored() {
    let (fixture, empty) = one_empty();
    let before = fixture.files();
    let normal = fixture.plan(&[]);
    assert!(normal.broken.is_empty());
    assert_eq!(normal.moves.len(), 1);
    assert!(fixture.plan(&[&empty]).moves.is_empty());

    let plan = empty_plan(&fixture);
    assert!(plan.moves.is_empty() && plan.skipped.is_empty());
    assert_eq!(paths(&plan), std::slice::from_ref(&empty));
    assert_eq!(fixture.apply(&plan).done, std::slice::from_ref(&empty));
    assert_eq!(fixture.in_quarantine(), 1);
    assert!(empty_plan(&fixture).broken.is_empty());

    assert_eq!(fixture.restore_all().done, [empty]);
    assert_eq!(fixture.files(), before);
}

#[test]
fn files_that_are_no_longer_empty_stay() {
    // Changed before planning, and after it.
    for plan_first in [false, true] {
        let (fixture, empty) = one_empty();
        let early = empty_plan(&fixture);
        fs::write(&empty, mp3(2)).unwrap();
        let plan = if plan_first {
            early
        } else {
            empty_plan(&fixture)
        };
        let changes = fixture.apply(&plan);
        assert!(changes.done.is_empty());
        let skipped = if plan_first {
            changes.skipped
        } else {
            plan.skipped
        };
        assert_eq!(reasons(&skipped), [NOT_EMPTY]);
        assert_eq!(fs::read(&empty).unwrap(), mp3(2));
    }

    // Another name of the same file.
    let (fixture, empty) = one_empty();
    fs::hard_link(&empty, empty.with_file_name("other.txt")).unwrap();
    let changes = fixture.apply(&empty_plan(&fixture));
    assert_eq!(reasons(&changes.skipped), [HARD_LINKED]);
    assert!(empty.exists());
}

#[test]
fn protected_empty_files_stay() {
    let (fixture, empty) = one_empty();
    let old_plan = empty_plan(&fixture);
    fixture.database().protect(empty.parent().unwrap()).unwrap();
    let plan = empty_plan(&fixture);
    assert!(plan.broken.is_empty());
    assert_eq!(reasons(&plan.skipped), ["it is in a protected folder"]);
    assert!(fixture.apply(&old_plan).done.is_empty());
    assert!(empty.exists());
}

#[test]
fn empty_files_are_deleted_only_while_empty() {
    let (fixture, empty) = one_empty();
    fixture.apply(&empty_plan(&fixture));
    let entry = quarantined(&fixture.database()).unwrap().remove(0);
    assert_eq!(entry.kept, None);
    fs::write(&entry.quarantined, "content").unwrap();
    let changes = fixture.delete_all();
    assert_eq!(
        reasons(&changes.skipped),
        ["it changed while it was in quarantine"]
    );
    fs::write(&entry.quarantined, "").unwrap();
    assert_eq!(fixture.delete_all().done, [empty]);
    assert!(!entry.quarantined.exists());
    assert_eq!(fixture.in_quarantine(), 0);
}

#[test]
fn a_crash_while_moving_empty_files_is_settled() {
    for step in ["logged", "changed"] {
        let (fixture, _) = one_empty();
        let before = fixture.files();
        let plan = empty_plan(&fixture);
        crash_at(step, || drop(fixture.apply(&plan)));
        assert!(recover(&mut fixture.database()).unwrap().is_empty());
        assert_eq!(fixture.in_quarantine(), usize::from(step == "changed"));
        fixture.restore_all();
        assert_eq!(fixture.files(), before);
    }
}

const PAGE: &[u8] = b"<!DOCTYPE html><p>File not found</p>";

/// A web page, a song that is mostly zeros, and files that are not known to be broken, scanned.
fn broken_songs() -> (Fixture, PathBuf, PathBuf) {
    let fixture = Fixture::new();
    fixture.write("a.mp3", &mp3(1));
    let page = fixture.write("sub/page.mp3", PAGE);
    let part = fixture.write("part.mp3", &[&mp3(2)[..], &[0; 900_000]].concat());
    // Damaged, but in a format that cannot be judged.
    fixture.write("cut.flac", &[&b"fLaC"[..], &[7; 5000]].concat());
    fixture.scan();
    (fixture, page, part)
}

fn broken_plan(fixture: &Fixture, only: &[&PathBuf]) -> Plan {
    let only: Vec<_> = only.iter().map(|path| path.to_path_buf()).collect();
    let only = (!only.is_empty()).then_some(only.as_slice());
    plan_broken(&fixture.database(), only).unwrap()
}

#[test]
fn broken_files_are_moved_restored_and_deleted() {
    let (fixture, page, part) = broken_songs();
    let before = fixture.files();
    let all = broken_plan(&fixture, &[]);
    assert_eq!(paths(&all), [part.clone(), page.clone()]);
    assert_eq!(all.broken[0].damage, Damage::PartOfSong);
    assert_eq!(all.broken[1].damage, Damage::NoSound);
    assert!(all.broken[0].seconds > 0 && all.skipped.is_empty());
    // The other ways to clean up leave them alone.
    assert!(fixture.plan(&[]).broken.is_empty());
    assert!(fixture.plan(&[&page]).moves.is_empty());
    assert!(empty_plan(&fixture).broken.is_empty());

    // Only the chosen file moves.
    let chosen = broken_plan(&fixture, &[&page]);
    assert_eq!(fixture.apply(&chosen).done, std::slice::from_ref(&page));
    assert!(part.exists());
    assert_eq!(
        paths(&broken_plan(&fixture, &[])),
        std::slice::from_ref(&part)
    );
    fixture.restore_all();
    assert_eq!(fixture.files(), before);

    fixture.apply(&broken_plan(&fixture, &[]));
    assert_eq!(fixture.in_quarantine(), 2);
    assert_eq!(fixture.delete_all().done.len(), 2);
    assert_eq!(fixture.files().len(), before.len() - 2);
}

#[test]
fn usable_and_unknown_files_are_not_called_broken() {
    let (fixture, ..) = broken_songs();
    let others = ["a.mp3", "cut.flac", "missing.mp3"].map(|name| fixture.music().join(name));
    let plan = broken_plan(&fixture, &others.each_ref());
    assert!(plan.broken.is_empty());
    assert_eq!(reasons(&plan.skipped), [NOT_BROKEN; 3]);
}

#[test]
fn broken_files_that_changed_or_are_protected_stay() {
    let (fixture, page, part) = broken_songs();
    let early = broken_plan(&fixture, &[]);
    fs::write(&page, mp3(3)).unwrap();
    assert_eq!(reasons(&broken_plan(&fixture, &[&page]).skipped), [CHANGED]);
    // Same size and time as before, so only its contents tell.
    let time = fs::metadata(&part).unwrap().modified().unwrap();
    let mut bytes = fs::read(&part).unwrap();
    *bytes.last_mut().unwrap() = 1;
    fs::write(&part, bytes).unwrap();
    let file = File::options().write(true).open(&part).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let changes = fixture.apply(&early);
    assert!(changes.done.is_empty());
    assert_eq!(reasons(&changes.skipped), [CHANGED; 2]);

    let (fixture, page, _) = broken_songs();
    let early = broken_plan(&fixture, &[&page]);
    fixture.database().protect(page.parent().unwrap()).unwrap();
    let protected = ["it is in a protected folder"];
    assert_eq!(reasons(&broken_plan(&fixture, &[&page]).skipped), protected);
    assert_eq!(reasons(&fixture.apply(&early).skipped), protected);

    let (fixture, page, _) = broken_songs();
    fs::hard_link(&page, page.with_file_name("other.txt")).unwrap();
    let changes = fixture.apply(&broken_plan(&fixture, &[&page]));
    assert_eq!(reasons(&changes.skipped), [HARD_LINKED]);
}

#[test]
fn deleting_checks_again_that_a_file_is_broken() {
    let (fixture, page, _) = broken_songs();
    fixture.apply(&broken_plan(&fixture, &[&page]));
    let entry = quarantined(&fixture.database()).unwrap().remove(0);
    assert_eq!((&entry.kept, entry.damage), (&None, Some(Damage::NoSound)));
    fs::write(&entry.quarantined, mp3(3)).unwrap();
    let changed = ["it changed while it was in quarantine"];
    assert_eq!(reasons(&fixture.delete_all().skipped), changed);
    fs::write(&entry.quarantined, PAGE).unwrap();

    // A log entry that claims to be about a broken file, or says nothing, is not enough.
    let song = mp3(4);
    let last = "this may be the last copy";
    for damage in [Some(Damage::NoSound), Some(Damage::Empty), None] {
        let mut wrong = entry.clone();
        wrong.damage = damage;
        wrong.size = song.len() as u64;
        wrong.file_hash = blake3::hash(&song).into();
        fs::write(&entry.quarantined, &song).unwrap();
        assert_eq!(check_deletion(&wrong, &HashMap::new()), Err(last.into()));
    }
    fs::write(&entry.quarantined, PAGE).unwrap();
    assert_eq!(fixture.delete_all().done, [page]);
}

#[test]
fn a_crash_while_moving_broken_files_is_settled() {
    for step in ["logged", "changed"] {
        let (fixture, page, _) = broken_songs();
        let before = fixture.files();
        let plan = broken_plan(&fixture, &[&page]);
        crash_at(step, || drop(fixture.apply(&plan)));
        assert!(recover(&mut fixture.database()).unwrap().is_empty());
        assert_eq!(fixture.in_quarantine(), usize::from(step == "changed"));
        fixture.restore_all();
        assert_eq!(fixture.files(), before);
    }
}

/// Every file of the test set that is a song must stay out of the plan.
#[test]
fn no_song_of_the_test_set_is_broken() {
    let fixture = Fixture::new();
    let config = Config {
        seed: 3,
        songs: 1,
        detailed: 1,
        target_secs: 45.0,
    };
    let manifest = testset::generate(&fixture.music(), config).unwrap();
    fixture.scan();
    let plan = broken_plan(&fixture, &[]);
    let names: Vec<_> = plan
        .broken
        .iter()
        .map(|file| {
            (
                file.path.file_name().unwrap().to_str().unwrap(),
                file.damage,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("empty.mp3", Damage::Empty),
            ("page.mp3", Damage::NoSound),
            ("random.mp3", Damage::NoSound),
            ("tag.mp3", Damage::NoSound),
            ("text.flac", Damage::NoSound),
            ("zeros.mp3", Damage::NoSound),
        ]
    );
    // The second check agrees, also when the file is damaged further.
    let songs = manifest.files.iter().filter(|file| file.song.is_some());
    for file in songs {
        let path = file
            .path
            .split('/')
            .fold(fixture.music(), |dir, part| dir.join(part));
        let bytes = fs::read(&path).unwrap();
        let huge_tag = b"ID3\x04\0\0\x7F\x7F\x7F\x7F";
        let other = fixture.root.join("damaged");
        let damaged = [&huge_tag[..], &[b'x'; 5000], &bytes].concat();
        for bytes in [bytes, damaged] {
            fs::write(&other, bytes).unwrap();
            let left = remains(&File::open(&other).unwrap()).unwrap();
            assert_ne!(left, Remains::Nothing, "{}", file.path);
        }
    }
}

#[cfg(windows)]
#[test]
fn files_cannot_change_between_check_and_move() {
    let (_fixture, keep, extra) = two_copies();
    let locked = open_locked(&keep).unwrap();
    let movable = open_for_move(&extra).unwrap();
    for path in [&keep, &extra] {
        assert!(File::options().write(true).open(path).is_err());
    }
    assert!(fs::remove_file(&keep).is_err());
    move_new(&extra, &extra.with_file_name("moved.mp3")).unwrap();
    drop((locked, movable));
}
