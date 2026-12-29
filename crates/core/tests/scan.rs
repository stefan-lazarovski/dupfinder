//! Scans generated files. Never the user's own.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::SystemTime;

use dupfinder_core::{Database, Error, Level, Options, Outcome, ProblemKind, Progress, Report};
use xtask::synth::{Pcm, Rng};
use xtask::testset::{self, Config};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dupfinder-core-{}-{id}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join("music")).unwrap();
        // The same spelling as in scan results.
        Self(fs::canonicalize(dir).unwrap())
    }

    fn music(&self) -> PathBuf {
        self.0.join("music")
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.music().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn database(&self) -> Database {
        Database::open(&self.0.join("data/library.db")).unwrap()
    }

    fn scan_with(&self, folders: Vec<PathBuf>, rehash: bool) -> Report {
        let options = Options { folders, rehash };
        let never = AtomicBool::new(false);
        match dupfinder_core::scan(&mut self.database(), &options, &never, &|_| {}).unwrap() {
            Outcome::Completed(report) => report,
            Outcome::Cancelled => panic!("cancelled"),
        }
    }

    fn scan(&self) -> Report {
        self.scan_with(vec![self.music()], false)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One second of noise. Every seed gives different audio.
fn mp3(seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed, 0);
    let left: Vec<f32> = (0..44_100).map(|_| rng.between(-0.5, 0.5) as f32).collect();
    let pcm = Pcm {
        rate: 44_100,
        right: left.clone(),
        left,
    };
    let encoding = xtask::mp3::Encoding::cbr(xtask::mp3::Bitrate::Kbps128);
    xtask::mp3::encode(&pcm, encoding).unwrap()
}

fn with_id3v1(mp3: &[u8]) -> Vec<u8> {
    [mp3, b"TAG", &[b'x'; 125]].concat()
}

/// Every pair in the report, hard links included, with its level.
fn pairs(report: &Report) -> HashMap<(PathBuf, PathBuf), Level> {
    let mut pairs = HashMap::new();
    for group in &report.groups {
        let mut files = Vec::new();
        for (set_index, set) in group.sets.iter().enumerate() {
            for file in &set.files {
                files.push((set_index, file.path.clone()));
            }
        }
        for (i, (set_a, a)) in files.iter().enumerate() {
            for (set_b, b) in &files[i + 1..] {
                let level = if set_a == set_b {
                    Level::Identical
                } else {
                    Level::SameAudio
                };
                let key = if a < b { (a, b) } else { (b, a) };
                pairs.insert((key.0.clone(), key.1.clone()), level);
            }
        }
    }
    pairs
}

type Snapshot = BTreeMap<PathBuf, (SystemTime, blake3::Hash)>;

fn snapshot(folder: &Path) -> Snapshot {
    let mut files = Snapshot::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(snapshot(&path));
        } else {
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            files.insert(
                path.clone(),
                (modified, blake3::hash(&fs::read(&path).unwrap())),
            );
        }
    }
    files
}

fn check_test_set(config: Config) {
    let dir = TempDir::new();
    let manifest = testset::generate(&dir.music(), config).unwrap();
    let full = |path: &str| {
        path.split('/')
            .fold(dir.music(), |dir, part| dir.join(part))
    };
    let before = snapshot(&dir.music());
    let report = dir.scan();
    assert!(
        snapshot(&dir.music()) == before,
        "the scan changed something"
    );

    // `song.txt` is an MP3 with the wrong extension, which a scan does not look at.
    let mut expected = HashMap::new();
    for pair in &manifest.pairs {
        let level = match pair.expected {
            testset::Level::Identical => Level::Identical,
            testset::Level::SameAudio => Level::SameAudio,
            _ => continue,
        };
        if pair.a.ends_with(".txt") || pair.b.ends_with(".txt") {
            continue;
        }
        let (a, b) = (full(&pair.a), full(&pair.b));
        expected.insert(if a < b { (a, b) } else { (b, a) }, level);
    }
    assert!(!expected.is_empty());
    assert!(pairs(&report) == expected);

    let problems: Vec<_> = report
        .problems
        .iter()
        .map(|p| (p.path.clone(), p.kind))
        .collect();
    let wanted = [
        (full("Broken/empty.mp3"), ProblemKind::Empty),
        (full("Broken/random.mp3"), ProblemKind::Invalid),
    ];
    assert_eq!(problems, wanted);

    let again = dir.scan();
    assert_eq!(again.files_read, 0);
    assert_eq!(again.groups, report.groups);
    assert_eq!(again.problems, report.problems);
}

#[test]
fn finds_exactly_the_labelled_pairs() {
    check_test_set(Config {
        seed: 1,
        songs: 2,
        detailed: 2,
        target_secs: 0.0,
    });
}

#[test]
#[ignore = "slow: generates and scans the full test set"]
fn finds_exactly_the_labelled_pairs_in_the_full_set() {
    check_test_set(Config::full(1));
}

#[test]
fn unchanged_files_are_not_read_again() {
    let dir = TempDir::new();
    let a = dir.write("a.mp3", &mp3(1));
    dir.write("b.mp3", &mp3(1));
    assert_eq!(dir.scan().files_read, 2);

    // Different audio behind the same size and time: only reading it would tell.
    let modified = fs::metadata(&a).unwrap().modified().unwrap();
    fs::write(&a, mp3(2)).unwrap();
    let file = fs::File::options().write(true).open(&a).unwrap();
    file.set_modified(modified).unwrap();
    let report = dir.scan();
    assert_eq!((report.files_read, report.groups.len()), (0, 1));

    let report = dir.scan_with(vec![dir.music()], true);
    assert_eq!((report.files_read, report.groups.len()), (2, 0));
}

#[test]
fn changed_files_are_read_again() {
    let dir = TempDir::new();
    dir.write("a.mp3", &mp3(1));
    let b = dir.write("b.mp3", &mp3(1));
    assert_eq!(dir.scan().groups[0].level(), Level::Identical);
    fs::write(&b, with_id3v1(&mp3(1))).unwrap();
    let report = dir.scan();
    assert_eq!(report.files_read, 1);
    assert_eq!(report.groups[0].level(), Level::SameAudio);
    fs::remove_file(b).unwrap();
    assert!(dir.scan().groups.is_empty());
}

#[test]
fn overlapping_folders_are_scanned_once() {
    let dir = TempDir::new();
    dir.write("a.mp3", &mp3(1));
    dir.write("sub/b.MP3", &mp3(2));
    let music = dir.music();
    let folders = vec![
        music.join("sub"),
        music.clone(),
        music.join("sub/.."),
        music,
    ];
    let report = dir.scan_with(folders, false);
    assert_eq!(report.files, 2);
    assert!(report.groups.is_empty());
}

#[test]
fn hard_links_are_not_duplicates() {
    let dir = TempDir::new();
    let a = dir.write("a.mp3", &mp3(1));
    let b = dir.music().join("b.mp3");
    fs::hard_link(&a, &b).unwrap();
    let report = dir.scan();
    assert!(report.groups.is_empty());
    assert_eq!(report.hard_links[0].path, a);
    assert_eq!(report.hard_links[0].other_names, std::slice::from_ref(&b));

    // With a real copy, the two names still count as one file.
    let c = dir.write("c.mp3", &mp3(1));
    let report = dir.scan();
    assert!(report.hard_links.is_empty());
    let files = &report.groups[0].sets[0].files;
    assert_eq!((files.len(), &files[0].path, &files[1].path), (2, &a, &c));
    assert_eq!(files[0].other_names, [b]);
}

#[test]
fn cancelling_keeps_finished_work() {
    let dir = TempDir::new();
    for n in 0..40 {
        dir.write(&format!("{n}.mp3"), &mp3(n));
    }
    let cancel = AtomicBool::new(false);
    let stop_early = |progress: Progress| {
        if matches!(progress, Progress::Hashing { done: 5.., .. }) {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let options = Options {
        folders: vec![dir.music()],
        rehash: false,
    };
    let outcome = dupfinder_core::scan(&mut dir.database(), &options, &cancel, &stop_early);
    assert!(matches!(outcome, Ok(Outcome::Cancelled)));
    let report = dir.scan();
    assert_eq!(report.files, 40);
    assert!(
        (1..=35).contains(&report.files_read),
        "{}",
        report.files_read
    );
}

#[test]
fn bad_folders_and_newer_databases_are_errors() {
    let dir = TempDir::new();
    let options = Options {
        folders: vec![dir.music(), dir.music().join("missing")],
        rehash: false,
    };
    let never = AtomicBool::new(false);
    let result = dupfinder_core::scan(&mut dir.database(), &options, &never, &|_| {});
    assert!(matches!(result, Err(Error::Folder(..))));

    let path = dir.0.join("data/library.db");
    let mut bytes = fs::read(&path).unwrap();
    // SQLite keeps `user_version` at offset 60, big endian.
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    fs::write(&path, bytes).unwrap();
    assert!(matches!(Database::open(&path), Err(Error::NewerDatabase)));
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::process::Command;

    use super::*;

    #[test]
    fn names_that_are_not_unicode_work() {
        let dir = TempDir::new();
        // Two names that look the same once converted to Unicode.
        let paths = [0xD800, 0xD801].map(|unit| {
            let name = OsString::from_wide(&[unit, 0x2E, 0x6D, 0x70, 0x33]);
            let path = dir.music().join(name);
            fs::write(&path, mp3(1)).unwrap();
            path
        });
        for files_read in [2, 0] {
            let report = dir.scan();
            assert_eq!(report.files_read, files_read);
            let files = &report.groups[0].sets[0].files;
            let found: HashSet<_> = files.iter().map(|file| file.path.clone()).collect();
            assert_eq!(found, HashSet::from(paths.clone()));
        }
    }

    #[test]
    fn online_only_files_are_skipped() {
        let dir = TempDir::new();
        dir.write("a.mp3", &mp3(1));
        let b = dir.write("b.mp3", &mp3(1));
        let status = Command::new("attrib")
            .args(["+O", &dupfinder_core::display_path(&b)])
            .status();
        assert!(status.unwrap().success());
        let report = dir.scan();
        assert!(report.groups.is_empty());
        assert_eq!(report.problems[0].path, b);
        assert_eq!(report.problems[0].kind, ProblemKind::OnlineOnly);
    }

    #[test]
    fn junctions_are_not_followed() {
        let dir = TempDir::new();
        dir.write("real/a.mp3", &mp3(1));
        let path = |name: &str| dupfinder_core::display_path(&dir.music().join(name));
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J", &path("link"), &path("real")])
            .status();
        assert!(status.unwrap().success());
        assert_eq!(dir.scan().files, 1);
        // Remove the link itself first, so cleaning up cannot follow it.
        fs::remove_dir(dir.music().join("link")).unwrap();
    }

    #[test]
    fn locked_files_are_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new();
        dir.write("a.mp3", &mp3(1));
        let b = dir.write("b.mp3", &mp3(1));
        let _lock = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&b)
            .unwrap();
        let report = dir.scan();
        assert_eq!(report.problems[0].path, b);
        assert_eq!(report.problems[0].kind, ProblemKind::Unreadable);
    }
}
