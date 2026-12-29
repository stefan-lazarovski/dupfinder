//! Finds pictures that look the same, and says how sure that is.
//!
//! The limits come from generated pictures: `cargo xtask tune-looks`.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_image::{Comparison, Look};
use rayon::prelude::*;

use crate::Level;
use crate::group::Link;

/// Similar pictures have hashes that differ in at most this many bits. With four parts, one part
/// then differs in at most one bit, which is how the index finds them.
const MAX_BITS: u32 = 7;
/// Copies differ less than this in every place. Changed pictures and bursts start at 10.
const LIKELY_WORST: f32 = 8.0;
const LIKELY_AVERAGE: f32 = 2.5;
/// Different scenes stay below 0.87.
const POSSIBLE_PATTERN: f32 = 0.92;
/// Colours may differ more than this only if light and dark follow each other this closely.
const POSSIBLE_AVERAGE: f32 = 10.0;
const FILTER_PATTERN: f32 = 0.97;
/// Hundreds of pictures from one camera on a stand would all match each other.
const MAX_POSSIBLE: usize = 10;
/// Keeps thousands of almost equal pictures from taking forever. The nearest hashes come first.
const MAX_NEAR: usize = 300;

/// A picture to compare.
pub struct Shown<'a> {
    /// Its position in the list of sets.
    pub set: usize,
    pub look: &'a Look,
    /// When it was taken, for each copy that knows.
    pub taken: BTreeSet<&'a str>,
    /// The file names, without extension.
    pub names: BTreeSet<String>,
}

/// Compares all pictures that have similar hashes. Calls `done` for each picture.
pub fn find_similar(
    pictures: &[Shown],
    cancel: &AtomicBool,
    done: &(dyn Fn() + Sync),
) -> Vec<Link> {
    let mut index: HashMap<(usize, u16), Vec<usize>> = HashMap::new();
    for (position, picture) in pictures.iter().enumerate() {
        for (part, bits) in parts(picture.look.hash).into_iter().enumerate() {
            index.entry((part, bits)).or_default().push(position);
        }
    }
    let of_picture =
        |a: usize| {
            if cancel.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let hash = pictures[a].look.hash;
            let mut near = Vec::new();
            for (part, bits) in parts(hash).into_iter().enumerate() {
                let flipped = (0..16).map(|bit| bits ^ 1 << bit);
                for bits in std::iter::once(bits).chain(flipped) {
                    let found = index.get(&(part, bits)).into_iter().flatten();
                    near.extend(found.copied().filter(|&b| {
                        b > a && (hash ^ pictures[b].look.hash).count_ones() <= MAX_BITS
                    }));
                }
            }
            near.sort_unstable_by_key(|&b| ((hash ^ pictures[b].look.hash).count_ones(), b));
            near.dedup();
            near.truncate(MAX_NEAR);
            let links = near.into_iter();
            let mut links: Vec<Link> = links
                .filter_map(|b| link(&pictures[a], &pictures[b]))
                .collect();
            links.sort_by(|x, y| {
                (x.level, x.difference)
                    .partial_cmp(&(y.level, y.difference))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let likely = links.iter().filter(|link| link.level == Level::Likely);
            let likely = likely.count();
            links.truncate(likely + MAX_POSSIBLE);
            done();
            links
        };
    (0..pictures.len())
        .into_par_iter()
        .flat_map_iter(of_picture)
        .collect()
}

fn parts(hash: u64) -> [u16; 4] {
    [0, 16, 32, 48].map(|shift| (hash >> shift) as u16)
}

fn link(a: &Shown, b: &Shown) -> Option<Link> {
    let found = a.look.compare(b.look);
    let looks_equal =
        found.same_shape && found.worst <= LIKELY_WORST && found.average <= LIKELY_AVERAGE;
    let (level, reason) = if looks_equal {
        let size = |look: &Look| format!("{} × {}", look.width, look.height);
        let (size_a, size_b) = (size(a.look), size(b.look));
        let sizes = if size_a == size_b {
            format!("both are {size_a}")
        } else {
            format!("one is {size_a}, the other {size_b}")
        };
        let detail = a.look.has_other_pixels(b.look);
        let detail = detail.then_some("a small detail differs, such as a clock");
        match clue(a, b).or(detail) {
            None => (
                Level::Likely,
                format!("they look the same everywhere, {sizes}"),
            ),
            Some(clue) => (Level::Possible, format!("they look the same, but {clue}")),
        }
    } else if is_close(&found) {
        let difference = if !found.same_shape {
            "they have different proportions"
        } else if found.colourfulness > 25.0 {
            "the colours of one are weaker, or it is black and white"
        } else if found.average > POSSIBLE_AVERAGE {
            "the colours or the brightness differ"
        } else {
            "some part of the picture differs"
        };
        let clue = clue(a, b).map(|clue| format!(", and {clue}"));
        let clue = clue.unwrap_or_default();
        (
            Level::Possible,
            format!("they look similar, but {difference}{clue}"),
        )
    } else {
        return None;
    };
    Some(Link {
        a: a.set,
        b: b.set,
        level,
        difference: found.average,
        coverage: found.pattern.clamp(0.0, 1.0),
        error: None,
        reason,
    })
}

fn is_close(found: &Comparison) -> bool {
    found.pattern >= FILTER_PATTERN
        || (found.pattern >= POSSIBLE_PATTERN && found.average <= POSSIBLE_AVERAGE)
}

/// Something that speaks against two pictures being copies, although they look the same.
fn clue(a: &Shown, b: &Shown) -> Option<&'static str> {
    if a.look.has_more || b.look.has_more {
        return Some("a file holds more than one picture, such as an animation");
    }
    let same_time = |x: &str, y: &str| x.starts_with(y) || y.starts_with(x);
    let any_same = a
        .taken
        .iter()
        .any(|x| b.taken.iter().any(|y| same_time(x, y)));
    if !a.taken.is_empty() && !b.taken.is_empty() && !any_same {
        return Some("they were taken at different times");
    }
    let numbered = |x: &String| b.names.iter().any(|y| is_next_in_series(x, y));
    if a.names.is_disjoint(&b.names) && a.names.iter().any(numbered) {
        return Some("their names have different numbers, as in a series");
    }
    None
}

/// Whether two names only differ in their last number, as in "IMG_0001" and "IMG_0002". Short
/// numbers often just mark a copy.
fn is_next_in_series(a: &str, b: &str) -> bool {
    let split = |name: &str| {
        let start = name.trim_end_matches(|c: char| c.is_ascii_digit());
        (start.to_lowercase(), name[start.len()..].to_owned())
    };
    let ((start_a, number_a), (start_b, number_b)) = (split(a), split(b));
    start_a == start_b && number_a != number_b && number_a.len().min(number_b.len()) >= 3
}

pub fn name_of(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Such as a logo that was saved again and again.
    #[test]
    #[ignore = "slow: 10,000 simulated pictures"]
    fn thousands_of_equal_pictures_do_not_take_forever() {
        let mut bytes = [1200u32.to_le_bytes(), 900u32.to_le_bytes()].concat();
        bytes.extend([0; 18]);
        bytes.extend((0..32 * 32 * 3).map(|n| n as u8));
        let look = Look::from_bytes(&bytes).unwrap();
        let shown = |set| Shown {
            set,
            look: &look,
            taken: BTreeSet::new(),
            names: BTreeSet::new(),
        };
        let pictures: Vec<Shown> = (0..10_000).map(shown).collect();
        let start = std::time::Instant::now();
        let links = find_similar(&pictures, &AtomicBool::new(false), &|| {});
        let file = |n: u32| crate::group::HashedFile {
            path: n.to_string().into(),
            size: 1,
            file_hash: *blake3::hash(&n.to_le_bytes()).as_bytes(),
            audio_hash: *blake3::hash(&n.to_le_bytes()).as_bytes(),
        };
        let sets = crate::group::audio_sets((0..10_000).map(file).collect(), &mut Vec::new());
        let grouped = crate::group::group(sets, links);
        let took = start.elapsed();
        println!("{} groups in {took:?}", grouped.groups.len());
        assert!(took.as_secs() < 60, "{took:?}");
    }

    #[test]
    #[ignore = "slow: 50,000 simulated pictures"]
    fn comparing_50_000_pictures_takes_under_a_minute() {
        let mut rng = xtask::synth::Rng::new(1, 0);
        // As measured, about 1 in 450 pairs of different pictures have similar hashes.
        let common: Vec<u64> = (0..450).map(|_| rng.bits()).collect();
        let looks: Vec<Look> = (0..50_000)
            .map(|_| {
                let hash = (0..3).fold(common[rng.below(450) as usize], |hash, _| {
                    hash ^ 1 << rng.below(64)
                });
                let mut bytes = [1200u32.to_le_bytes(), 900u32.to_le_bytes()].concat();
                bytes.push(0);
                bytes.extend(hash.to_le_bytes());
                bytes.extend([0; 9]);
                bytes.extend((0..32 * 32 * 3).map(|_| rng.bits() as u8));
                Look::from_bytes(&bytes).unwrap()
            })
            .collect();
        let shown = |(set, look)| Shown {
            set,
            look,
            taken: BTreeSet::new(),
            names: BTreeSet::new(),
        };
        let pictures: Vec<Shown> = looks.iter().enumerate().map(shown).collect();
        let start = std::time::Instant::now();
        let found = find_similar(&pictures, &AtomicBool::new(false), &|| {});
        let took = start.elapsed();
        println!("compared 50,000 pictures in {took:?}");
        assert!(found.is_empty());
        assert!(took.as_secs() < 60, "{took:?}");
    }

    #[test]
    fn finds_numbers_in_a_series() {
        assert!(is_next_in_series("IMG_0001", "img_0002"));
        assert!(is_next_in_series("20230601_102030", "20230601_102031"));
        for (a, b) in [
            ("IMG_0001", "IMG_0001"),
            ("IMG_0001", "DSC_0002"),
            ("beach", "beach2"),
            ("IMG_0001", "IMG_0001 (1)"),
            ("IMG_0001", "IMG_0002-small"),
        ] {
            assert!(!is_next_in_series(a, b), "{a} / {b}");
        }
    }
}
