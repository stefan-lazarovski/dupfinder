//! Scans generated files. Never the user's own.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use dupfinder_core::matching::find_matches;
use dupfinder_core::{
    Database, Error, Kind, Level, Options, Outcome, ProblemKind, Progress, Report,
};
use xtask::synth::{Pcm, Rng, Song};
use xtask::testset::{self, Config, Manifest};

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
        let options = Options {
            kind: Kind::Music,
            folders,
            rehash,
            fast: false,
        };
        let never = AtomicBool::new(false);
        match dupfinder_core::scan(&mut self.database(), &options, &never, &|_| {}).unwrap() {
            Outcome::Completed(report) => report,
            Outcome::Cancelled => panic!("cancelled"),
        }
    }

    fn scan_pictures(&self) -> Report {
        let options = Options {
            kind: Kind::Pictures,
            folders: vec![self.music()],
            rehash: false,
            fast: false,
        };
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

/// Four seconds of noise, enough for a fingerprint. Every seed gives different audio.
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

fn with_id3v1(mp3: &[u8]) -> Vec<u8> {
    [mp3, b"TAG", &[b'x'; 125]].concat()
}

/// Every reported pair of files with its level.
fn pairs(report: &Report) -> HashMap<(PathBuf, PathBuf), Level> {
    let mut pairs = HashMap::new();
    let mut add = |a: &PathBuf, b: &PathBuf, level| {
        let key = if a < b { (a, b) } else { (b, a) };
        pairs.insert((key.0.clone(), key.1.clone()), level);
    };
    // The first file of each audio set stands for all of them in a match.
    let mut same_audio: HashMap<&PathBuf, Vec<&PathBuf>> = HashMap::new();
    for group in &report.groups {
        let mut files = Vec::new();
        for (audio_index, audio) in group.audio.iter().enumerate() {
            let paths: Vec<_> = audio.files().map(|file| &file.path).collect();
            same_audio.insert(paths[0], paths);
            for (set_index, set) in audio.sets.iter().enumerate() {
                files.extend(set.files.iter().map(|f| (audio_index, set_index, &f.path)));
            }
        }
        for (i, a) in files.iter().enumerate() {
            for b in &files[i + 1..] {
                let level = match (a.0 == b.0, a.1 == b.1) {
                    (true, true) => Level::Identical,
                    (true, false) => Level::SameAudio,
                    _ => Level::Likely,
                };
                add(a.2, b.2, level);
            }
        }
    }
    for found in &report.possible {
        for a in same_audio.get(&found.a).unwrap_or(&vec![&found.a]) {
            for b in same_audio.get(&found.b).unwrap_or(&vec![&found.b]) {
                add(a, b, found.level);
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

/// No pair may be stronger than its label, and enough of the required ones must be found.
fn check_labels(
    manifest: &Manifest,
    found: &HashMap<(PathBuf, PathBuf), Level>,
    full: impl Fn(&str) -> PathBuf,
) {
    let mut labels = HashMap::new();
    // Required pairs, and how many of them were found at the right level.
    let mut recall: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for pair in &manifest.pairs {
        // `song.txt` is an MP3 with the wrong extension, which a scan does not look at.
        if pair.a.ends_with(".txt") || pair.b.ends_with(".txt") {
            continue;
        }
        let label = match pair.expected {
            testset::Level::Identical => Level::Identical,
            testset::Level::SameAudio => Level::SameAudio,
            testset::Level::Likely => Level::Likely,
            testset::Level::Possible => Level::Possible,
            testset::Level::None => continue,
        };
        let (a, b) = (full(&pair.a), full(&pair.b));
        let key = if a < b { (a, b) } else { (b, a) };
        let is_about = |variants: &[&str]| {
            let mut parts = pair.reason.split(" / ");
            parts.any(|part| variants.contains(&part))
        };
        // Not required one by one, but most of them must be found.
        let performance = ["live", "remix"].into_iter().find(|v| is_about(&[*v]));
        let others = ["radio-edit", "extended", "faster", "slower", "truncated"];
        let both = is_about(&["live"]) && is_about(&["remix"]);
        let counts_too = performance.is_some() && !both && !is_about(&others);
        if pair.required || counts_too {
            let name = match label {
                _ if counts_too => performance.unwrap_or_default(),
                Level::Possible if is_about(&["radio-edit"]) => "radio edit",
                Level::Possible if is_about(&["faster", "slower"]) => "speed",
                Level::Possible => "extended",
                level => level.as_str(),
            };
            let counts = recall.entry(name.to_owned()).or_default();
            counts.0 += 1;
            counts.1 += usize::from(found.get(&key) == Some(&label));
        }
        labels.insert(key, label);
    }
    let songs: HashMap<PathBuf, &str> = manifest
        .files
        .iter()
        .filter_map(|file| Some((full(&file.path), file.song.as_deref()?)))
        .collect();
    // Another song with the same title, chords and tempo. Its melody is no further away than that
    // of a real remix, so it may be Possible, but never more.
    let is_namesake = |a: &PathBuf, b: &PathBuf| {
        let (Some(a), Some(b)) = (songs.get(a), songs.get(b)) else {
            return false;
        };
        b.strip_prefix(a) == Some("-same-chords")
    };
    for (pair, level) in found {
        let label = labels.get(pair);
        let (a, b) = pair;
        if *level == Level::Possible && (is_namesake(a, b) || is_namesake(b, a)) {
            continue;
        }
        assert!(
            label.is_some_and(|label| level >= label),
            "{pair:?} is {level:?}, but its label is {label:?}"
        );
    }
    println!("required and found: {recall:?}");
    assert_eq!(recall.len(), 8);
    for (name, (required, found)) in recall {
        let minimum = match name.as_str() {
            "likely" => 0.98,
            "radio edit" | "extended" | "speed" => 0.9,
            "live" => 0.8,
            "remix" => 0.6,
            _ => 1.0,
        };
        let share = found as f32 / required as f32;
        assert!(share >= minimum, "{name}: only {found} of {required}");
    }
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

    check_labels(&manifest, &pairs(&report), full);

    let problems: Vec<_> = report
        .problems
        .iter()
        .map(|p| (p.path.clone(), p.kind))
        .collect();
    let broken = |name: &str, kind| (full(&format!("Broken/{name}")), kind);
    let mut wanted = vec![
        broken("empty.mp3", ProblemKind::Empty),
        broken("page.mp3", ProblemKind::Invalid),
        broken("random.mp3", ProblemKind::Invalid),
        broken("tag.mp3", ProblemKind::Invalid),
        broken("text.flac", ProblemKind::Invalid),
        broken("track01_cut-off-flac.flac", ProblemKind::Invalid),
        broken("track01_cut-off-ogg.ogg", ProblemKind::Invalid),
        broken("track01_cut-off-wav.wav", ProblemKind::Invalid),
        broken("zeros.mp3", ProblemKind::Invalid),
    ];
    if cfg!(windows) {
        wanted.push(broken("track01_cut-off-aac.m4a", ProblemKind::Undecodable));
    }
    assert_eq!(problems, wanted);

    let again = dir.scan();
    assert_eq!((again.files_read, again.songs_decoded), (0, 0));
    assert_eq!(again.possible, report.possible);
    assert_eq!(again.groups, report.groups);
    assert_eq!(again.problems, report.problems);
}

#[test]
fn matches_follow_the_labels() {
    check_test_set(Config {
        seed: 1,
        songs: 2,
        detailed: 2,
        target_secs: 45.0,
    });
}

#[test]
#[ignore = "slow: generates and scans a full test set"]
fn matches_are_right_on_unseen_seed_6() {
    check_test_set(Config::full(6));
}

#[test]
#[ignore = "slow: generates and scans a full test set"]
fn matches_are_right_on_unseen_seed_7() {
    check_test_set(Config::full(7));
}

#[test]
#[ignore = "slow: generates and scans a full test set"]
fn matches_are_right_on_unseen_seed_8() {
    check_test_set(Config::full(8));
}

#[test]
#[ignore = "slow: generates and scans a full test set"]
fn matches_are_right_on_unseen_seed_9() {
    check_test_set(Config::full(9));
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
    let files = &report.groups[0].audio[0].sets[0].files;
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
        kind: Kind::Music,
        folders: vec![dir.music()],
        rehash: false,
        fast: false,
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
        kind: Kind::Music,
        folders: vec![dir.music(), dir.music().join("missing")],
        rehash: false,
        fast: false,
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
            let files = &report.groups[0].audio[0].sets[0].files;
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

#[test]
fn fast_scans_decode_nothing_and_full_scans_catch_up() {
    let dir = TempDir::new();
    dir.write("a.mp3", &mp3(1));
    dir.write("b.mp3", &with_id3v1(&mp3(1)));
    let options = Options {
        kind: Kind::Music,
        folders: vec![dir.music()],
        rehash: false,
        fast: true,
    };
    let never = AtomicBool::new(false);
    let outcome = dupfinder_core::scan(&mut dir.database(), &options, &never, &|_| {});
    let Ok(Outcome::Completed(report)) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!((report.files_read, report.songs_decoded), (2, 0));
    assert_eq!(report.groups[0].level(), Level::SameAudio);
    // Files with the same audio are only decoded once.
    let report = dir.scan();
    assert_eq!((report.files_read, report.songs_decoded), (0, 1));
}

#[test]
fn cancelling_keeps_finished_fingerprints() {
    let dir = TempDir::new();
    for n in 0..40 {
        dir.write(&format!("{n}.mp3"), &mp3(n));
    }
    let options = Options {
        kind: Kind::Music,
        folders: vec![dir.music()],
        rehash: false,
        fast: false,
    };
    let run = |stop_at: fn(Progress) -> bool| {
        let cancel = AtomicBool::new(false);
        let progress = |progress| {
            if stop_at(progress) {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        dupfinder_core::scan(&mut dir.database(), &options, &cancel, &progress).unwrap()
    };
    let outcome = run(|p| matches!(p, Progress::Fingerprinting { done: 5.., .. }));
    assert!(matches!(outcome, Outcome::Cancelled));
    let outcome = run(|p| matches!(p, Progress::Comparing { .. }));
    assert!(matches!(outcome, Outcome::Cancelled));
    let report = dir.scan();
    assert_eq!((report.files_read, report.songs_decoded), (0, 0));
}

#[test]
fn the_most_similar_pairs_come_first() {
    let dir = TempDir::new();
    let encode =
        |pcm: &Pcm, bitrate| xtask::mp3::encode(pcm, xtask::mp3::Encoding::cbr(bitrate)).unwrap();
    let (low, high) = (xtask::mp3::Bitrate::Kbps128, xtask::mp3::Bitrate::Kbps192);
    let song = Song::new(Rng::new(1, 0), 60.0);
    let original = song.render();
    // The names sort the other way round.
    dir.write("z - some song.mp3", &encode(&original, high));
    dir.write("y - some song (live).mp3", &encode(&original, low));
    dir.write("x short.mp3", &encode(&song.radio_edit().render(), high));
    let remix = song.remix(Rng::new(1, 1)).render();
    dir.write("w - some song (remix).mp3", &encode(&remix, high));
    let mut mix = original;
    for seed in 2..8 {
        let next = Song::new(Rng::new(seed, 0), 60.0).render();
        mix.left.extend(next.left);
        mix.right.extend(next.right);
    }
    dir.write("a party.mp3", &encode(&mix, low));

    let report = dir.scan();
    let name = |path: &PathBuf| path.file_name().unwrap().to_string_lossy()[..1].to_owned();
    let of_original = report.possible.iter().filter(|found| name(&found.b) == "z");
    let order: Vec<_> = of_original.map(|found| name(&found.a)).collect();
    assert_eq!(order, ["y", "x", "w", "a"], "{:?}", report.possible);
    assert_eq!(dir.scan().possible, report.possible);

    // A decision leaves the others in order, and taking it back restores all of it.
    let second = &report.possible[1];
    dir.database().keep_both(&second.a, &second.b).unwrap();
    let mut left = report.possible.clone();
    left.remove(1);
    assert_eq!(dir.scan().possible, left);
    dir.database().compare_again(&second.a, &second.b).unwrap();
    assert_eq!(dir.scan().possible, report.possible);
}

#[test]
fn songs_with_the_same_name_need_the_same_melody() {
    let dir = TempDir::new();
    let encode = |song: &Song| {
        let encoding = xtask::mp3::Encoding::cbr(xtask::mp3::Bitrate::Kbps128);
        xtask::mp3::encode(&song.render(), encoding).unwrap()
    };
    let song = Song::new(Rng::new(1, 0), 40.0);
    let original = dir.write("Band - Some Song.mp3", &encode(&song));
    let remix = encode(&song.remix(Rng::new(1, 1)));
    let named = dir.write("some song (Remix).mp3", &remix);
    dir.write("Unknown 7.mp3", &encode(&song.live()));
    // The name is all that keeps this one apart.
    let same_chords = song.other_with_same_chords(Rng::new(3, 0));
    dir.write("Unknown 8.mp3", &encode(&same_chords));
    let other = Song::new(Rng::new(2, 0), 40.0);
    dir.write("Some Song (Live).mp3", &encode(&other));

    let report = dir.scan();
    let possible = &report.possible;
    let by_melody: Vec<_> = possible.iter().filter(|p| p.error.is_none()).collect();
    assert_eq!(by_melody.len(), 1, "{possible:?}");
    let found = by_melody[0];
    assert_eq!((&found.a, &found.b), (&original, &named));
    assert_eq!(found.level, Level::Possible);
    assert!(
        found.reason.contains("both names contain \"some song\""),
        "{}",
        found.reason
    );
    assert!(report.groups.is_empty());
}

#[test]
fn pictures_follow_the_labels() {
    let dir = TempDir::new();
    let files = xtask::pictures::generate(1);
    let mut labels = BTreeMap::new();
    for file in &files {
        let path = dir.write(&file.path, &file.bytes);
        labels.insert(fs::canonicalize(path).unwrap(), file);
    }
    let before = snapshot(&dir.music());
    let report = dir.scan_pictures();
    assert_eq!(snapshot(&dir.music()), before, "scanning changed a file");
    assert_eq!(report.files, files.len());

    let found = pairs(&report);
    let labelled: Vec<_> = labels.iter().collect();
    for (i, (a, x)) in labelled.iter().enumerate() {
        for (b, y) in &labelled[i + 1..] {
            let level = found.get(&((*a).clone(), (*b).clone())).copied();
            let folder = |path: &str| path.split('/').next().map(str::to_owned);
            let expected = match (x.picture == y.picture, x.bytes == y.bytes) {
                // The same picture with another colour profile, for example.
                (false, _) if folder(&x.path) == folder(&y.path) => {
                    let weak = matches!(level, None | Some(Level::Likely | Level::Possible));
                    assert!(weak, "{} / {} is {level:?}", x.path, y.path);
                    continue;
                }
                (false, _) => None,
                (true, true) => Some(Level::Identical),
                (true, false) => Some(Level::SameAudio),
            };
            assert_eq!(level, expected, "{} / {}", x.path, y.path);
        }
    }
    let bad: BTreeSet<_> = labels
        .iter()
        .filter(|(_, file)| file.kind == xtask::pictures::Kind::Bad)
        .map(|(path, _)| path.clone())
        .collect();
    // The small GIF, BMP and TIFF files only have the right start. Exact copies are still found.
    let problems = report.problems.iter();
    let unusable = problems.filter(|p| p.kind != ProblemKind::Undecodable);
    let reported: BTreeSet<_> = unusable.map(|p| p.path.clone()).collect();
    assert_eq!(reported, bad);
    assert_eq!(dir.scan_pictures().files_read, 0);
}

/// Earlier versions only knew MP3, so they rejected other formats with the wrong name.
#[test]
fn files_rejected_by_earlier_versions_are_read_again() {
    let dir = TempDir::new();
    let pcm = Song::new(Rng::new(3, 0), 0.0).render();
    let flac = xtask::formats::encode(&pcm, xtask::formats::Format::Flac(16)).unwrap();
    dir.write("wrong name.mp3", &flac);
    dir.write("a.flac", &flac);
    dir.write("text.mp3", b"This is not music.");
    dir.scan();
    let old = rusqlite::Connection::open(dir.0.join("data/library.db")).unwrap();
    old.execute_batch("UPDATE files SET audio_hash = NULL, invalid = 'no MP3 audio found';")
        .unwrap();
    drop(old);
    let report = dir.scan();
    assert_eq!((report.files_read, report.groups.len()), (3, 1));
    assert_eq!(dir.scan().files_read, 0);
}

#[test]
fn screenshots_with_another_time_are_only_possible() {
    let dir = TempDir::new();
    let [a, b] = xtask::looks::screenshots(1).unwrap();
    dir.write("a.png", &a);
    dir.write("b.png", &b);
    let report = dir.scan_pictures();
    assert!(report.groups.is_empty());
    assert_eq!(report.possible.len(), 1);
    assert!(report.possible[0].reason.contains("a small detail differs"));
}

/// Scans generated pictures with resized and converted copies, and with look-alikes.
fn check_similar_pictures(seed: u64, scenes: usize) {
    let dir = TempDir::new();
    let files = xtask::looks::generate(seed, scenes).unwrap();
    let labels: Vec<(PathBuf, _)> = files
        .iter()
        .map(|file| {
            let path = dir.write(&file.path, &file.bytes);
            (fs::canonicalize(path).unwrap(), file)
        })
        .collect();
    let before = snapshot(&dir.music());
    let report = dir.scan_pictures();
    assert_eq!(snapshot(&dir.music()), before, "scanning changed a file");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let closest_first = report
        .possible
        .is_sorted_by(|x, y| x.coverage >= y.coverage);
    assert!(closest_first, "{:?}", report.possible);

    let found = pairs(&report);
    let (mut copies, mut likely, mut changed, mut shown) = (0, 0, 0, 0);
    for (i, (a, x)) in labels.iter().enumerate() {
        for (b, y) in &labels[i + 1..] {
            let key = if a < b { (a, b) } else { (b, a) };
            let level = found.get(&(key.0.clone(), key.1.clone())).copied();
            let is_original = i == 0 || labels[i - 1].1.scene != x.scene;
            if x.scene != y.scene {
                assert_eq!(level, None, "{} / {}", x.path, y.path);
            } else if x.look != y.look {
                let weak = matches!(level, None | Some(Level::Possible));
                assert!(weak, "{} / {} is {level:?}", x.path, y.path);
                changed += usize::from(is_original);
                shown += usize::from(is_original && level.is_some());
            } else if is_original && y.path.ends_with(".gif") {
                // With 256 colours, parts of a photo can look quite different.
                assert!(level.is_some(), "{} was not found", y.path);
            } else if is_original {
                copies += 1;
                // Saving a page as PNG again gives the same file.
                let is_found = level.is_some_and(|level| level <= Level::Likely);
                likely += usize::from(is_found);
                if !is_found {
                    println!("{} is {level:?}", y.path);
                }
            }
        }
    }
    println!(
        "seed {seed}: {likely} of {copies} copies were found, {shown} of {changed} look-alikes \
         are Possible"
    );
    assert!(likely * 100 >= copies * 95, "only {likely} of {copies}");

    let again = dir.scan_pictures();
    assert_eq!((again.files_read, again.songs_decoded), (0, 0));
    assert_eq!(
        (again.groups, again.possible),
        (report.groups, report.possible)
    );
}

#[test]
fn similar_pictures_follow_the_labels() {
    check_similar_pictures(1, 5);
}

#[test]
#[ignore = "slow: generates and scans many pictures"]
fn similar_pictures_are_right_on_unseen_seed_6() {
    check_similar_pictures(6, 20);
}

#[test]
#[ignore = "slow: generates and scans many pictures"]
fn similar_pictures_are_right_on_unseen_seed_7() {
    check_similar_pictures(7, 20);
}

#[test]
#[ignore = "slow: generates and scans many pictures"]
fn similar_pictures_are_right_on_unseen_seed_8() {
    check_similar_pictures(8, 20);
}

#[test]
#[ignore = "slow: generates and scans many pictures"]
fn similar_pictures_are_right_on_unseen_seed_9() {
    check_similar_pictures(9, 20);
}

#[test]
fn music_and_pictures_never_mix() {
    let dir = TempDir::new();
    dir.write("a.mp3", &mp3(1));
    dir.write("b.mp3", &mp3(1));
    let picture = &xtask::pictures::generate(1)[0].bytes;
    dir.write("a.jpg", picture);
    dir.write("b.jpg", picture);
    // The same contents under the name of the other kind.
    dir.write("c.mp3", picture);
    let of = |report: &Report| -> Vec<String> {
        let files = report.groups.iter().flat_map(|group| group.files());
        let names = files.map(|file| file.path.file_name().unwrap().to_string_lossy().into());
        names.collect()
    };
    let music = dir.scan();
    assert_eq!(of(&music), ["a.mp3", "b.mp3"]);
    let pictures = dir.scan_pictures();
    assert_eq!(of(&pictures), ["a.jpg", "b.jpg"]);
    assert_eq!(dir.database().last_kind().unwrap(), Kind::Pictures);
    // The pictures did not push out what was stored about the music.
    let again = dir.scan();
    assert_eq!((again.files_read, again.songs_decoded), (0, 0));
    assert_eq!(of(&again), of(&music));
    for kind in [Kind::Music, Kind::Pictures] {
        assert_eq!(dir.database().scanned_folders(kind).unwrap().len(), 1);
    }
}

#[test]
#[ignore = "slow: writes 10,000 files"]
fn rescanning_10_000_pictures_takes_under_10_seconds() {
    let dir = TempDir::new();
    for n in 0..10_000u32 {
        // Every tenth is a copy of the one before.
        let shown = if n % 10 == 9 { n - 1 } else { n };
        let bytes = xtask::pictures::numbered(shown.into());
        dir.write(&format!("{}/{n}.jpg", n / 500), &bytes);
    }
    let first = dir.scan_pictures();
    assert_eq!((first.files_read, first.groups.len()), (10_000, 1_000));
    let start = Instant::now();
    let again = dir.scan_pictures();
    let took = start.elapsed();
    println!("rescan: {took:?}");
    assert_eq!((again.files_read, again.groups.len()), (0, 1_000));
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// Two encodings of one song. The info frame of one says that it has no frames.
fn song_that_claims_no_frames(dir: &TempDir, mono: bool) -> [PathBuf; 2] {
    let pcm = Song::new(Rng::new(5, 0), 45.0).render();
    let encode = |bitrate, mono| {
        let mut encoding = xtask::mp3::Encoding::cbr(bitrate);
        encoding.mono = mono;
        xtask::mp3::encode(&pcm, encoding).unwrap()
    };
    let good = encode(xtask::mp3::Bitrate::Kbps192, false);
    let bad = encode(xtask::mp3::Bitrate::Kbps128, mono);
    let bad = xtask::mp3::claim_no_frames(bad).unwrap();
    [dir.write("good.mp3", &good), dir.write("zero.mp3", &bad)]
}

#[test]
fn songs_that_claim_to_have_no_frames_are_matched() {
    for mono in [false, true] {
        let dir = TempDir::new();
        let [good, bad] = song_that_claims_no_frames(&dir, mono);
        let report = dir.scan();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(pairs(&report).get(&(good, bad)), Some(&Level::Likely));
    }
}

#[test]
fn wrong_results_of_version_7_are_corrected_once() {
    let dir = TempDir::new();
    let [good, bad] = song_that_claims_no_frames(&dir, false);
    dir.scan();
    let old = rusqlite::Connection::open(dir.0.join("data/library.db")).unwrap();
    // As it was before: no fingerprint for one song, and no column for the damage.
    let changed = old
        .execute(
            "UPDATE fingerprints SET items = NULL, invalid = 'too short or silent'
             WHERE audio_hash = (SELECT audio_hash FROM files WHERE size = ?1)",
            [fs::metadata(&bad).unwrap().len() as i64],
        )
        .unwrap();
    assert_eq!(changed, 1);
    old.execute_batch(
        "DROP TABLE kept_pairs; ALTER TABLE moves DROP COLUMN damage; PRAGMA user_version = 7;",
    )
    .unwrap();
    drop(old);
    let report = dir.scan();
    assert_eq!((report.files_read, report.songs_decoded), (0, 1));
    assert_eq!(pairs(&report).get(&(good, bad)), Some(&Level::Likely));
    assert_eq!(dir.scan().songs_decoded, 0);
}

#[test]
fn an_old_database_keeps_its_hashes() {
    let dir = TempDir::new();
    let a = dir.write("a.mp3", &mp3(1));
    dir.write("b.mp3", &mp3(1));
    dir.scan();
    // Take the database back to version 1.
    let path = dir.0.join("data/library.db");
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP TABLE kept_pairs; DROP TABLE looks; DROP TABLE last_scan; DROP TABLE notes; DROP TABLE moves; DROP TABLE scanned_folders; DROP TABLE protected_folders;
         DROP TABLE fingerprints; DROP TABLE matches; ALTER TABLE files DROP COLUMN title;
         ALTER TABLE groups ADD COLUMN audio_hash BLOB; PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(old);
    let report = dir.scan();
    assert_eq!((report.files_read, report.songs_decoded), (0, 1));
    assert_eq!(report.groups[0].audio[0].sets[0].files[0].path, a);
}

#[test]
#[ignore = "slow: 20,000 simulated songs"]
fn comparing_20_000_songs_takes_under_a_minute() {
    let mut rng = Rng::new(1, 0);
    let mut songs: Vec<Vec<u32>> = Vec::new();
    for n in 0..20_000 {
        let mut song = Vec::new();
        if n % 10 == 9 {
            // A worse copy of the song before it: one bit differs in most items.
            song.extend(songs[n - 1].iter().map(|item| item ^ (1 << rng.below(32))));
        } else {
            // Neighbouring items are similar, as in real fingerprints. Any two songs share about
            // 7 values by chance, as measured on 98 real songs.
            let mut item = rng.bits() as u32;
            for _ in 0..1900 {
                item ^= (rng.bits() & rng.bits() & rng.bits()) as u32;
                let common = rng.chance(0.195);
                let shared = (rng.below(20_000) as u32 + 1).wrapping_mul(0x9E37_79B0);
                song.push(if common { shared } else { item });
            }
        }
        songs.push(song);
    }
    let slices: Vec<&[u32]> = songs.iter().map(Vec::as_slice).collect();
    let started = std::time::Instant::now();
    let never = AtomicBool::new(false);
    // Its own threads, or it would wait for the encoders of other tests.
    let pool = rayon::ThreadPoolBuilder::new().build().unwrap();
    let matches = pool.install(|| find_matches(&slices, &never, &|| {}));
    let seconds = started.elapsed().as_secs_f32();
    println!("{seconds:.1} s, {} matches", matches.len());
    assert_eq!(matches.len(), 2000);
    for found in &matches {
        assert_eq!(found.level(), Some(Level::Likely), "{found:?}");
    }
    assert!(seconds < 60.0);
}
