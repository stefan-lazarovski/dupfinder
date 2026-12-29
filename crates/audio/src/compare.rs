//! Compares two fingerprints item by item.

/// Items are judged together with their neighbours, about 4 seconds in total.
const WINDOW: usize = 32;
/// Average number of differing bits, out of 32, up to which a window matches.
/// Unrelated music differs in about 16.
pub const MAX_WINDOW_ERROR: f32 = 5.5;

/// How much of two songs is the same recording.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Comparison {
    /// Share of the longer song that matches at the best single alignment, from 0 to 1.
    pub coverage: f32,
    /// Average number of differing bits, out of 32, in the part counted by `coverage`.
    pub error: f32,
    /// Items of the longer song that match at any of the alignments.
    pub matched_items: usize,
    /// The same as a share of the shorter song.
    pub shorter_share: f32,
}

/// Compares `a` and `b` at each offset. An offset is a position in `a` minus the matching
/// position in `b`.
pub fn compare(a: &[u32], b: &[u32], offsets: &[i32]) -> Comparison {
    let longer = a.len().max(b.len());
    let shorter = a.len().min(b.len());
    let mut result = Comparison::default();
    if shorter == 0 {
        return result;
    }
    let mut matched = vec![false; a.len()];
    for &offset in offsets {
        let start_a = offset.max(0) as usize;
        let start_b = offset.min(0).unsigned_abs() as usize;
        let (Some(part_a), Some(part_b)) = (a.get(start_a..), b.get(start_b..)) else {
            continue;
        };
        let errors: Vec<u32> = part_a
            .iter()
            .zip(part_b)
            .map(|(x, y)| (x ^ y).count_ones())
            .collect();
        let (mut count, mut total) = (0usize, 0u32);
        for (i, is_match) in matching_windows(&errors).into_iter().enumerate() {
            if is_match {
                matched[start_a + i] = true;
                count += 1;
                total += errors[i];
            }
        }
        let coverage = count as f32 / longer as f32;
        if coverage > result.coverage {
            result.coverage = coverage;
            result.error = total as f32 / count as f32;
        }
    }
    result.matched_items = matched.iter().filter(|m| **m).count().min(shorter);
    result.shorter_share = result.matched_items as f32 / shorter as f32;
    result
}

/// Marks every item that lies in a window with few differences.
fn matching_windows(errors: &[u32]) -> Vec<bool> {
    let mut matches = vec![false; errors.len()];
    let window = WINDOW.min(errors.len());
    if window == 0 {
        return matches;
    }
    let limit = (MAX_WINDOW_ERROR * window as f32) as u32;
    let mut sum: u32 = errors[..window].iter().sum();
    let mut marked = 0;
    for start in 0..=errors.len() - window {
        if start > 0 {
            sum = sum + errors[start + window - 1] - errors[start - 1];
        }
        if sum <= limit {
            matches[marked.max(start)..start + window].fill(true);
            marked = start + window;
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(seed: u32, len: usize) -> Vec<u32> {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state ^ state >> 15
        };
        (0..len).map(|_| next()).collect()
    }

    #[test]
    fn same_song_matches_fully() {
        let a = song(1, 500);
        let result = compare(&a, &a, &[0]);
        assert_eq!((result.coverage, result.error), (1.0, 0.0));
        assert_eq!((result.matched_items, result.shorter_share), (500, 1.0));
    }

    #[test]
    fn different_songs_do_not_match() {
        let result = compare(&song(1, 500), &song(2, 400), &[0, 50, -50]);
        assert_eq!(result, Comparison::default());
    }

    #[test]
    fn a_cut_needs_two_alignments() {
        let full = song(1, 600);
        let cut = [&full[..200], &full[400..]].concat();
        for (a, b, offsets) in [(&full, &cut, [0, 200]), (&cut, &full, [0, -200])] {
            let result = compare(a, b, &offsets);
            // Windows may reach a few items past the cut.
            assert!((0.33..0.4).contains(&result.coverage), "{result:?}");
            assert_eq!(result.shorter_share, 1.0);
        }
    }

    #[test]
    fn odd_offsets_and_lengths_are_safe() {
        let a = song(1, 10);
        assert_eq!(
            compare(&a, &a, &[10, -10, i32::MAX, -99]),
            Comparison::default()
        );
        assert_eq!(compare(&a, &[], &[0]), Comparison::default());
        assert_eq!(compare(&a, &a, &[0]).coverage, 1.0);
    }
}
