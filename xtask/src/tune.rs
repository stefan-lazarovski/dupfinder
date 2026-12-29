//! Prints fingerprint scores, to choose and check the matching thresholds.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use dupfinder_audio::{Comparison, ITEM_SECS, Notes, compare_notes, fingerprint, notes};
use dupfinder_core::matching::find_matches;
use rayon::prelude::*;

use crate::Result;
use crate::testset::{self, Config, FileEntry, Level};

#[derive(Default)]
struct Scores {
    pairs: usize,
    not_found: usize,
    coverage: Vec<f32>,
    error: Vec<f32>,
    matched_secs: Vec<f32>,
    shorter_share: Vec<f32>,
}

impl Scores {
    fn add(&mut self, found: Option<&Comparison>) {
        self.pairs += 1;
        let Some(found) = found else {
            self.not_found += 1;
            return;
        };
        self.coverage.push(found.coverage);
        self.error.push(found.error);
        self.matched_secs
            .push(found.matched_items as f32 * ITEM_SECS);
        self.shorter_share.push(found.shorter_share);
    }
}

/// Lowest, 2nd percentile, median, 98th percentile, highest.
fn spread(values: &mut [f32], digits: usize) -> String {
    values.sort_by(f32::total_cmp);
    let Some(last) = values.len().checked_sub(1) else {
        return "-".into();
    };
    let at = |share: f32| values[(share * last as f32).round() as usize];
    [0.0, 0.02, 0.5, 0.98, 1.0]
        .map(|share| format!("{:.digits$}", at(share)))
        .join(" ")
}

fn print_header() {
    println!(
        "{:<34}{:>6}{:>6}  {:<26}{:<24}{:<28}shorter share",
        "case (min p2 median p98 max)", "pairs", "none", "coverage", "bit error", "matched secs"
    );
}

fn print_row(name: &str, scores: &mut Scores) {
    println!(
        "{name:<34}{:>6}{:>6}  {:<26}{:<24}{:<28}{}",
        scores.pairs,
        scores.not_found,
        spread(&mut scores.coverage, 2),
        spread(&mut scores.error, 1),
        spread(&mut scores.matched_secs, 0),
        spread(&mut scores.shorter_share, 2),
    );
}

/// Scores the generated test set for each seed.
pub fn generated(folder: &Path, seeds: &[u64]) -> Result<()> {
    let mut rows: BTreeMap<String, Scores> = BTreeMap::new();
    let mut melodies: BTreeMap<String, (Vec<f32>, Vec<f32>)> = BTreeMap::new();
    for &seed in seeds {
        let folder = folder.join(format!("seed-{seed}"));
        let manifest = match fs::read(folder.join("manifest.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(_) => testset::generate(&folder, Config::full(seed))?,
        };
        let files: Vec<_> = manifest.files.iter().filter(|file| !file.bad).collect();
        let prints = files
            .par_iter()
            .map(|file| Ok(fingerprint(&File::open(folder.join(&file.path))?)?))
            .collect::<Result<Vec<_>>>()?;
        let found = matches(&prints);
        for (name, aligned, melody) in compare_melodies(&folder, &files)? {
            let row = melodies.entry(name).or_default();
            row.0.push(aligned);
            row.1.push(melody);
        }

        let position: HashMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (&f.path, i))
            .collect();
        for pair in &manifest.pairs {
            let (Some(&a), Some(&b)) = (position.get(&pair.a), position.get(&pair.b)) else {
                continue;
            };
            if pair.expected == Level::None {
                continue;
            }
            let (first, second) = pair.reason.split_once(" / ").unwrap_or_default();
            let special = ["radio-edit", "extended", "live", "remix"];
            let name = match (special.contains(&first), special.contains(&second)) {
                (true, true) => format!("{:?}: other versions", pair.expected),
                (true, false) => format!("{:?}: {first}", pair.expected),
                (false, true) => format!("{:?}: {second}", pair.expected),
                _ if first == "reference" => format!("{:?}: {second}", pair.expected),
                _ => format!("{:?}: other", pair.expected),
            };
            let score = found.get(&(a.min(b), a.max(b)));
            rows.entry(name).or_default().add(score);
        }
        for (&(a, b), comparison) in &found {
            let songs = [a, b].map(|i| files[i].song.as_deref().unwrap_or_default());
            if songs[0] != songs[1] {
                // Look-alikes are named after the song they imitate.
                let name = if songs[1].starts_with(songs[0]) || songs[0].starts_with(songs[1]) {
                    let lookalike = [a, b].map(|i| files[i].variant.as_str());
                    let kind = lookalike.iter().find(|v| v.starts_with("same-"));
                    format!("None: {}", kind.unwrap_or(&"?"))
                } else {
                    "None: unrelated".into()
                };
                rows.entry(name).or_default().add(Some(comparison));
            }
        }
    }
    println!("Seeds {seeds:?}. \"None\" rows count only pairs that matched somewhere.\n");
    print_header();
    for (name, scores) in &mut rows {
        print_row(name, scores);
    }
    println!(
        "\n{:<34}{:>6}  {:<26}melody",
        "notes against the reference", "pairs", "aligned"
    );
    for (name, (aligned, melody)) in &mut melodies {
        let (aligned_text, melody_text) = (spread(aligned, 2), spread(melody, 2));
        println!(
            "{name:<34}{:>6}  {aligned_text:<26}{melody_text}",
            aligned.len()
        );
    }
    Ok(())
}

/// Compares the notes of each reference file with other versions and other songs. Returns the
/// kind of pair, the aligned share and the melody.
fn compare_melodies(folder: &Path, files: &[&FileEntry]) -> Result<Vec<(String, f32, f32)>> {
    let kinds = ["reference", "faster", "slower", "live", "remix"];
    let wanted: Vec<(&FileEntry, Notes)> = files
        .par_iter()
        .filter(|file| kinds.contains(&file.variant.as_str()) || file.variant.starts_with("same-"))
        .map(|file| Ok((*file, notes(&File::open(folder.join(&file.path))?)?)))
        .collect::<Result<_>>()?;
    let references: Vec<_> = wanted
        .iter()
        .filter(|(file, _)| file.variant == "reference")
        .collect();
    let compare = |(a, notes_a): &&(&FileEntry, Notes)| {
        let mut rows = Vec::new();
        for (b, notes_b) in &wanted {
            if a.path == b.path {
                continue;
            }
            let song = |file: &FileEntry| file.song.clone().unwrap_or_default();
            let kind = if song(a) == song(b) {
                format!("Same: {}", b.variant)
            } else if b.variant.starts_with("same-") && song(b).starts_with(&song(a)) {
                format!("Other: {}", b.variant)
            } else {
                "Other: unrelated".into()
            };
            let found = compare_notes(notes_a, notes_b);
            rows.push((kind, found.aligned, found.melody));
        }
        rows
    };
    Ok(references.par_iter().flat_map_iter(compare).collect())
}

/// Pairs of real songs with a smaller aligned share are not listed.
const LISTED_SHARE: f32 = 0.25;

/// Lists every match between real songs. Files in the same subfolder are the same song.
pub fn real(folder: &Path) -> Result<()> {
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            for file in fs::read_dir(&path)? {
                files.push((path.clone(), file?.path()));
            }
        } else {
            files.push((path.clone(), path));
        }
    }
    files.sort();
    let prints: Vec<_> = files
        .par_iter()
        .map(|(_, path)| fingerprint(&File::open(path)?).map_err(crate::Error::from))
        .collect();
    let (mut songs, mut good) = (Vec::new(), Vec::new());
    for ((song, path), print) in files.iter().zip(prints) {
        match print {
            Ok(print) => {
                songs.push((song, path));
                good.push(print);
            }
            Err(e) => println!("skipped {}: {e}", path.display()),
        }
    }
    let mut found: Vec<_> = matches(&good).into_iter().collect();
    found.sort_by(|x, y| y.1.coverage.total_cmp(&x.1.coverage));
    println!("song   coverage  error  matched  shorter share");
    for ((a, b), score) in found {
        let same = if songs[a].0 == songs[b].0 {
            "same"
        } else {
            "other"
        };
        let name = |i: usize| songs[i].1.file_stem().unwrap_or_default().to_string_lossy();
        println!(
            "{same:<6}{:>8.2}{:>8.1}{:>8.0}s{:>8.2}   {}  <>  {}",
            score.coverage,
            score.error,
            score.matched_items as f32 * ITEM_SECS,
            score.shorter_share,
            name(a),
            name(b)
        );
    }

    let melodies: Vec<Option<Notes>> = songs
        .par_iter()
        .map(|(_, path)| notes(&File::open(path).ok()?).ok())
        .collect();
    let pairs: Vec<(usize, usize)> = (0..songs.len())
        .flat_map(|a| (a + 1..songs.len()).map(move |b| (a, b)))
        .collect();
    let mut rows: Vec<_> = pairs
        .par_iter()
        .filter_map(|&(a, b)| {
            let found = compare_notes(melodies[a].as_ref()?, melodies[b].as_ref()?);
            Some((a, b, found))
        })
        .collect();
    rows.sort_by(|x, y| y.2.aligned.total_cmp(&x.2.aligned));
    println!(
        "\nnotes of all {} pairs\naligned  melody  matched  speed",
        rows.len()
    );
    for (a, b, found) in rows.iter().filter(|row| row.2.aligned >= LISTED_SHARE) {
        let name = |i: usize| songs[i].1.file_stem().unwrap_or_default().to_string_lossy();
        println!(
            "{:>7.2}{:>8.2}{:>8.0}s{:>+6.1}%   {}  <>  {}",
            found.aligned,
            found.melody,
            found.aligned_secs,
            found.speed.unwrap_or_default() * 100.0,
            name(*a),
            name(*b)
        );
    }
    Ok(())
}

fn matches(prints: &[Vec<u32>]) -> HashMap<(usize, usize), Comparison> {
    let slices: Vec<&[u32]> = prints.iter().map(Vec::as_slice).collect();
    find_matches(&slices, &AtomicBool::new(false), &|| {})
        .into_iter()
        .map(|found| ((found.a, found.b), found.comparison))
        .collect()
}

/// Prints how different copies and look-alikes of generated pictures are.
pub fn looks(seeds: &[u64]) -> Result<()> {
    use std::collections::BTreeMap;

    let mut kinds: BTreeMap<String, Vec<(u32, dupfinder_image::Comparison)>> = BTreeMap::new();
    let path = std::env::temp_dir().join(format!("dupfinder-tune-{}", std::process::id()));
    for &seed in seeds {
        let mut pictures = Vec::new();
        for file in crate::looks::generate(seed, 20)? {
            std::fs::write(&path, &file.bytes)?;
            match dupfinder_image::look(&std::fs::File::open(&path)?) {
                Ok(Some(look)) => pictures.push((file, look)),
                Ok(None) => println!("nothing to compare: {}", file.path),
                Err(_) => println!("cannot be opened: {}", file.path),
            }
        }
        for (i, (a, x)) in pictures.iter().enumerate() {
            for (b, y) in &pictures[i + 1..] {
                let name = |path: &str| path.split_once('/').map(|(_, name)| name.to_owned());
                let kind = if a.scene != b.scene {
                    "other scene".to_owned()
                } else if a.look == b.look {
                    format!("copy {}", name(&b.path).unwrap_or_default())
                } else {
                    format!("look-alike {}", name(&b.path).unwrap_or_default())
                };
                let bits = (x.hash ^ y.hash).count_ones();
                kinds.entry(kind).or_default().push((bits, x.compare(y)));
            }
        }
    }
    std::fs::remove_file(path)?;
    println!(
        "smallest, middle and largest value of: bits, average, worst, worst brightness, pattern, \
         colourfulness"
    );
    for (kind, found) in kinds {
        print!("{kind:34} {:6}", found.len());
        type Value = fn(&(u32, dupfinder_image::Comparison)) -> f32;
        let values: [Value; 6] = [
            |found| found.0 as f32,
            |found| found.1.average,
            |found| found.1.worst,
            |found| found.1.worst_brightness,
            |found| found.1.pattern,
            |found| found.1.colourfulness,
        ];
        for value in values {
            let mut all: Vec<f32> = found.iter().map(value).collect();
            all.sort_by(f32::total_cmp);
            let (first, last) = (all[0], all[all.len() - 1]);
            print!(" | {first:5.2} {:5.2} {last:5.2}", all[all.len() / 2]);
        }
        println!();
    }
    Ok(())
}
