//! Prints fingerprint scores, to choose and check the matching thresholds.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use dupfinder_audio::{Comparison, ITEM_SECS, fingerprint};
use dupfinder_core::matching::find_matches;
use rayon::prelude::*;

use crate::Result;
use crate::testset::{self, Config, Level};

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
    Ok(())
}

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
    Ok(())
}

fn matches(prints: &[Vec<u32>]) -> HashMap<(usize, usize), Comparison> {
    let slices: Vec<&[u32]> = prints.iter().map(Vec::as_slice).collect();
    find_matches(&slices, &AtomicBool::new(false), &|| {})
        .into_iter()
        .map(|found| ((found.a, found.b), found.comparison))
        .collect()
}
