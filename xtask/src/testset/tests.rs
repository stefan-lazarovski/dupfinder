use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use super::*;

/// Two short songs that still cover every variant.
fn small(seed: u64) -> Config {
    Config {
        seed,
        songs: 2,
        detailed: 2,
        target_secs: 0.0,
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dupfinder-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Set {
    manifest: Manifest,
    files: BTreeMap<String, Vec<u8>>,
}

fn build(name: &str, config: Config) -> Set {
    let dir = TempDir::new(name);
    generate(&dir.0, config).unwrap();
    // Read everything back from disk, as a scanner would.
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(dir.0.join(MANIFEST)).unwrap()).unwrap();
    let files = manifest
        .files
        .iter()
        .map(|f| (f.path.clone(), fs::read(dir.0.join(&f.path)).unwrap()))
        .collect();
    Set { manifest, files }
}

fn shared() -> &'static Set {
    static SET: OnceLock<Set> = OnceLock::new();
    SET.get_or_init(|| build("shared", small(1)))
}

fn variants(manifest: &Manifest) -> HashSet<&str> {
    manifest.files.iter().map(|f| f.variant.as_str()).collect()
}

#[test]
fn full_plan_covers_every_case() {
    let manifest = plan(&Config::full(1)).manifest;
    let found = variants(&manifest);
    for variant in [
        "reference",
        "copy",
        "retagged",
        "untagged",
        "id3v1",
        "ape",
        "artwork",
        "320",
        "192",
        "128",
        "64",
        "vbr",
        "48khz",
        "mono",
        "quiet",
        "silence",
        "reencode",
        "faster",
        "slower",
        "radio-edit",
        "extended",
        "live",
        "remix",
        "same-tags",
        "same-title",
        "same-chords",
        "same-drums",
        "empty",
        "truncated",
        "random-bytes",
        "wrong-extension",
        "damaged-frame",
        "flac",
        "flac-24-bit",
        "wav",
        "ogg",
        "cut-off-flac",
        "text",
        "web-page",
        "zeros",
        "only-a-tag",
    ] {
        assert!(found.contains(variant), "missing {variant}");
    }
    for level in [
        Level::Identical,
        Level::SameAudio,
        Level::Likely,
        Level::Possible,
        Level::None,
    ] {
        assert!(
            manifest
                .pairs
                .iter()
                .any(|p| p.expected == level && p.required)
        );
    }
    assert!(manifest.files.iter().any(|f| !f.path.is_ascii()));
    assert!(manifest.files.iter().any(|f| f.path.chars().count() > 260));
    let paths: HashSet<_> = manifest
        .files
        .iter()
        .map(|f| f.path.to_lowercase())
        .collect();
    assert_eq!(paths.len(), manifest.files.len(), "paths must be unique");
}

#[test]
fn full_songs_last_60_to_90_seconds() {
    for seed in 0..500 {
        let seconds = Song::new(Rng::new(seed, 0), Config::full(seed).target_secs).seconds();
        assert!((60.0..=90.0).contains(&seconds), "{seconds}");
    }
}

#[test]
fn same_seed_repeats_and_other_seed_differs() {
    let (again, other) = rayon::join(|| build("again", small(1)), || build("other", small(2)));
    for (path, bytes) in &shared().files {
        let repeated = &again.files[path];
        let first = bytes.iter().zip(repeated).position(|(a, b)| a != b);
        let lengths = (bytes.len(), repeated.len());
        assert!(
            bytes == repeated,
            "{path} differs at {first:?}, {lengths:?}"
        );
    }
    for file in shared()
        .manifest
        .files
        .iter()
        .filter(|f| f.song.is_some() || f.variant == "random-bytes")
    {
        assert_ne!(shared().files[&file.path], other.files[&file.path]);
    }
}

#[test]
fn hashes_and_audio_data_match_the_labels() {
    check_labels(shared());
}

#[test]
#[ignore = "slow: generates and decodes the full set"]
fn full_set_matches_the_labels() {
    check_labels(&build("full", Config::full(1)));
}

fn check_labels(set: &Set) {
    let bad: HashSet<_> = set
        .manifest
        .files
        .iter()
        .filter(|f| f.bad)
        .map(|f| &f.path)
        .collect();
    let good: Vec<_> = set
        .files
        .iter()
        .filter(|(path, _)| !bad.contains(path))
        .collect();
    // Decoding every good file also proves that they are all valid.
    let frames: HashMap<&String, blake3::Hash> = good
        .par_iter()
        .map(|(path, bytes)| {
            let decoded = mp3::decode(bytes.to_vec()).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(
                decoded.pcm.left.len() > 10 * decoded.pcm.rate as usize,
                "{path}"
            );
            // Files that keep every sample are the same if the samples are.
            let lossless = [".flac", ".wav"].iter().any(|end| path.ends_with(end));
            let hash = if lossless {
                let pcm = decoded.pcm;
                let samples = pcm.left.iter().chain(&pcm.right);
                let bytes: Vec<u8> = samples.flat_map(|s| s.to_le_bytes()).collect();
                blake3::hash(&bytes)
            } else {
                blake3::hash(&decoded.frames)
            };
            (*path, hash)
        })
        .collect();
    for pair in &set.manifest.pairs {
        if bad.contains(&pair.a) || bad.contains(&pair.b) {
            continue;
        }
        let same_file = blake3::hash(&set.files[&pair.a]) == blake3::hash(&set.files[&pair.b]);
        let same_audio = frames[&pair.a] == frames[&pair.b];
        let expected = (
            pair.expected == Level::Identical,
            pair.expected <= Level::SameAudio,
        );
        assert_eq!((same_file, same_audio), expected, "{}", pair.reason);
    }
}

#[test]
fn encoding_keeps_length_and_volume() {
    let pcm = Song::new(Rng::new(7, 0), 0.0).render();
    let decoded = mp3::decode(mp3::encode(&pcm, REFERENCE).unwrap())
        .unwrap()
        .pcm;
    let energy = |s: &[f32]| s.iter().map(|x| f64::from(x * x)).sum::<f64>();
    let ratio = energy(&decoded.left) / energy(&pcm.left);
    assert!((0.95..1.05).contains(&ratio), "{ratio}");
    assert!(decoded.left.len().abs_diff(pcm.left.len()) < 4 * 1152);
}

#[test]
fn refuses_a_folder_it_did_not_make() {
    for (name, content) in [
        ("notes.txt", "keep me"),
        (MANIFEST, "{\"name\": \"other app\"}"),
    ] {
        let dir = TempDir::new("foreign");
        fs::write(dir.0.join(name), content).unwrap();
        assert!(generate(&dir.0, small(1)).is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(dir.0.join(name)).unwrap(), content);
    }
}

#[test]
fn rerun_removes_only_listed_files() {
    let dir = TempDir::new("rerun");
    let mut old = plan(&small(1)).manifest;
    old.files.truncate(1);
    let listed = dir.0.join(&old.files[0].path);
    fs::create_dir_all(listed.parent().unwrap()).unwrap();
    fs::write(&listed, "old").unwrap();
    fs::write(dir.0.join("mine.mp3"), "mine").unwrap();
    fs::write(dir.0.join(MANIFEST), serde_json::to_vec(&old).unwrap()).unwrap();
    prepare_folder(&dir.0).unwrap();
    assert!(!listed.exists());
    assert_eq!(fs::read(dir.0.join("mine.mp3")).unwrap(), b"mine");

    old.files[0].path = "../mine.mp3".into();
    fs::write(dir.0.join(MANIFEST), serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(prepare_folder(&dir.0).is_err());
}
