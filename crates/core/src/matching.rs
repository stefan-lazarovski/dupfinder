//! Finds songs with similar fingerprints without comparing every pair.

use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_audio::{Comparison, ITEM_SECS, NoteComparison, compare};
use rayon::prelude::*;

use crate::Level;

/// The lowest bits of an item change most easily when a song is encoded again.
const IGNORED_BITS: u32 = 4;
/// Values that occur more often than this say nothing about a song.
const MAX_OCCURRENCES: usize = 400;
/// Shared values needed at one alignment before two songs are compared.
const MIN_VOTES: usize = 4;
/// Alignments tried for each pair. An edited song needs more than one.
const MAX_OFFSETS: usize = 4;
/// Alignments closer than this are treated as the same one.
const OFFSET_SPREAD: i32 = 2;

// Chosen with `cargo xtask tune` on seeds 1-5 and 98 real songs. 359 more real songs, mostly
// remixes, gave no wrong match. The Likely limits are provisional: those songs had no such copies.
/// Copies differed in up to 1.8 bits (real) and 0.7 bits (generated).
const LIKELY_ERROR: f32 = 3.0;
/// Generated edits differed in up to 4.5 bits. A real remix differed in 5.3, and generated
/// songs with the same chords in 5.5 or more.
const POSSIBLE_ERROR: f32 = 4.9;
/// Unrelated real songs shared up to 13 seconds, because one track ran into the next.
pub const MIN_SECS: f32 = 15.0;
/// Copies matched at least 99% of the longer song. A real copy with a different ending had 92%.
const LIKELY_COVERAGE: f32 = 0.95;
/// Unrelated songs shared up to 8% of the shorter one, radio edits at least 77%.
const POSSIBLE_SHARE: f32 = 0.3;

// For songs with similar names that were compared by their notes. Checked on 69,000 pairs of real
// songs: different songs never reached both limits. The closest had 0.51 and 0.43. Generated songs
// with the same title were aligned for up to 46%.
// Provisional: few of the different songs had similar names.
const NOTES_ALIGNED: f32 = 0.54;
/// Generated songs with the same chords reach 0.69, so only their names tell them apart. A higher
/// limit missed most real remixes.
const NOTES_MELODY: f32 = 0.5;

/// Whether the notes of two songs support a Possible match.
pub fn notes_match(found: &NoteComparison) -> bool {
    found.aligned >= NOTES_ALIGNED && found.melody >= NOTES_MELODY && found.aligned_secs >= MIN_SECS
}

/// Two songs, as positions in the list of fingerprints, with `a` before `b`.
#[derive(Clone, Copy, Debug)]
pub struct Match {
    pub a: usize,
    pub b: usize,
    pub comparison: Comparison,
}

impl Match {
    /// The level that the audio alone supports.
    pub fn level(&self) -> Option<Level> {
        let found = &self.comparison;
        if found.error > POSSIBLE_ERROR || (found.matched_items as f32) * ITEM_SECS < MIN_SECS {
            None
        } else if found.coverage >= LIKELY_COVERAGE && found.error <= LIKELY_ERROR {
            Some(Level::Likely)
        } else if found.shorter_share >= POSSIBLE_SHARE {
            Some(Level::Possible)
        } else {
            None
        }
    }
}

struct Occurrence {
    value: u32,
    song: u32,
    position: i32,
}

/// Compares all songs that share enough fingerprint values. Stops early when cancelled.
pub fn find_matches(
    fingerprints: &[&[u32]],
    cancel: &AtomicBool,
    song_done: &(dyn Fn() + Sync),
) -> Vec<Match> {
    let mut index: Vec<Occurrence> = fingerprints
        .par_iter()
        .enumerate()
        .flat_map_iter(|(song, items)| {
            distinct(items).map(move |(position, value)| Occurrence {
                value,
                song: song as u32,
                position,
            })
        })
        .collect();
    index.par_sort_unstable_by_key(|o| (o.value, o.song, o.position));

    (0..fingerprints.len())
        .into_par_iter()
        .flat_map_iter(|a| {
            if cancel.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let matches = candidates(&index, a, fingerprints[a])
                .into_iter()
                .map(|(b, offsets)| Match {
                    a,
                    b,
                    comparison: compare(fingerprints[a], fingerprints[b], &offsets),
                })
                .filter(|found| found.comparison.matched_items > 0)
                .collect();
            song_done();
            matches
        })
        .collect()
}

/// Positions and values to index, leaving out repeats of the previous value.
fn distinct(items: &[u32]) -> impl Iterator<Item = (i32, u32)> + '_ {
    let value = |i: usize| items[i] >> IGNORED_BITS;
    (0..items.len())
        .filter(move |&i| i == 0 || value(i) != value(i - 1))
        .map(move |i| (i as i32, value(i)))
}

/// Later songs that share values with song `a`, with the best alignments for each.
fn candidates(index: &[Occurrence], a: usize, items: &[u32]) -> Vec<(usize, Vec<i32>)> {
    let mut hits: Vec<(u32, i32)> = Vec::new();
    for (position, value) in distinct(items) {
        let start = index.partition_point(|o| o.value < value);
        let same = index[start..].iter().take_while(|o| o.value == value);
        if index
            .get(start + MAX_OCCURRENCES)
            .is_some_and(|o| o.value == value)
        {
            continue;
        }
        hits.extend(
            same.filter(|o| o.song as usize > a)
                .map(|o| (o.song, position - o.position)),
        );
    }
    hits.sort_unstable();
    hits.chunk_by(|x, y| x.0 == y.0)
        .filter_map(|hits| {
            let offsets = best_offsets(hits);
            (!offsets.is_empty()).then(|| (hits[0].0 as usize, offsets))
        })
        .collect()
}

/// Picks the alignments with the most hits. `hits` is sorted by offset.
fn best_offsets(hits: &[(u32, i32)]) -> Vec<i32> {
    let mut votes: Vec<(usize, i32)> = Vec::new();
    for exact in hits.chunk_by(|x, y| x.1 == y.1) {
        let offset = exact[0].1;
        let up_to = |limit: i32| hits.partition_point(|hit| hit.1 <= limit);
        let nearby = up_to(offset + 1) - up_to(offset - 2);
        if nearby >= MIN_VOTES {
            // Exact hits count twice. Otherwise a stray hit next to the true alignment could win.
            votes.push((nearby + exact.len(), offset));
        }
    }
    votes.sort_unstable_by(|x, y| y.cmp(x));
    let mut best: Vec<i32> = Vec::new();
    for (_, offset) in votes {
        if best
            .iter()
            .all(|kept| (kept - offset).abs() > OFFSET_SPREAD)
        {
            best.push(offset);
            if best.len() == MAX_OFFSETS {
                break;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stray_hits_do_not_hide_the_true_alignment() {
        let mut hits = vec![(1, 0); 50];
        hits.extend([(1, 1), (1, 2), (1, 40), (1, 40), (1, 40), (1, 41)]);
        assert_eq!(best_offsets(&hits), [0, 40]);
    }

    #[test]
    fn few_hits_are_ignored() {
        assert!(best_offsets(&[(1, 0), (1, 0), (1, 1), (1, 9), (1, 20)]).is_empty());
    }
}
