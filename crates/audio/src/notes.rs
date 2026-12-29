//! How strong each of the 12 notes is over time. Unlike a fingerprint, this stays similar when a
//! song is played faster, in another key or with other instruments.

use std::f32::consts::TAU;
use std::fs::File;

use crate::AudioError;
use crate::fingerprint::decode;

/// Raise this when notes are calculated differently.
pub const NOTES_VERSION: u32 = 1;

/// Samples per spectrum, at about 11 kHz.
const WINDOW: usize = 4096;
/// Seconds between spectra.
const STEP_SECS: f32 = 2048.0 / 11025.0;
/// Spectra per harmony item. Melody items hold just one.
const HARMONY_STEPS: usize = 2;
/// Seconds per harmony item.
const HARMONY_SECS: f32 = STEP_SECS * HARMONY_STEPS as f32;
/// Comparing takes memory for every pair of moments, so mixes and audio books are left out.
const MAX_SECS: usize = 16 * 60;

/// Ranges of MIDI notes. The melody starts above most chords.
const HARMONY: std::ops::Range<i32> = 45..96;
const MELODY: std::ops::Range<i32> = 76..96;

/// Harmony items that are compared together, about 3 seconds.
const CONTEXT: usize = 9;
/// Two moments match if each is among this share of the other's most similar moments.
const NEAREST: f32 = 0.1;
/// Cost of a gap in the alignment: for its first moment, and for each one after it.
const GAP_START: f32 = 5.0;
const GAP_MORE: f32 = 0.5;

/// The strength of the notes C to B, scaled so that a perfect match has a product of 1.
type Item = [f32; 12];

#[derive(Clone, Debug, PartialEq)]
pub struct Notes {
    /// How far the song is from standard tuning, in semitones from -0.5 to 0.5.
    tuning: f32,
    harmony: Vec<[i8; 12]>,
    melody: Vec<[i8; 12]>,
}

/// How well the notes of two songs agree.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoteComparison {
    /// Share of the shorter song that can be aligned, from 0 to 1.
    pub aligned: f32,
    /// Similarity of the melody in the aligned part, up to 1.
    pub melody: f32,
    pub aligned_secs: f32,
    /// How much faster `a` plays than `b`, if pitch and tempo changed together. 0.02 is 2%.
    pub speed: Option<f32>,
}

/// Decodes the whole song and returns its notes.
pub fn notes(file: &File) -> Result<Notes, AudioError> {
    let mut song = LowSong::default();
    decode(file, |mono, rate| {
        song.add(mono, rate);
        Ok(())
    })?;
    song.finish()
}

/// Collects a song at about 11 kHz.
#[derive(Default)]
pub struct LowSong {
    samples: Vec<f32>,
    rate: f32,
    sum: f32,
    count: usize,
    too_long: bool,
}

impl LowSong {
    pub fn add(&mut self, mono: &[f32], rate: u32) {
        // Averaging is a good enough filter, because only notes far below the limit are used.
        let factor = (rate as f32 / 11_025.0).round().max(1.0) as usize;
        self.rate = rate as f32 / factor as f32;
        self.too_long |= self.samples.len() > MAX_SECS * self.rate as usize;
        if self.too_long {
            return;
        }
        for sample in mono {
            self.sum += sample;
            self.count += 1;
            if self.count == factor {
                self.samples.push(self.sum / factor as f32);
                (self.sum, self.count) = (0.0, 0);
            }
        }
    }

    pub fn finish(self) -> Result<Notes, AudioError> {
        if self.too_long {
            return Err(AudioError::Invalid("too long to compare the melody"));
        }
        if self.samples.len() < WINDOW {
            return Err(AudioError::Invalid("too short or silent"));
        }
        Ok(Notes::new(&self.samples, self.rate))
    }
}

impl Notes {
    fn new(samples: &[f32], rate: f32) -> Self {
        let fft = Fft::new();
        let step = (rate * STEP_SECS).round() as usize;
        let starts: Vec<usize> = (0..=samples.len() - WINDOW).step_by(step).collect();
        let spectra: Vec<Vec<f32>> = starts
            .chunks(2)
            .flat_map(|pair| {
                let window = |start: usize| &samples[start..start + WINDOW];
                let second = pair.get(1).map(|&start| window(start));
                let [a, b] = fft.strengths(window(pair[0]), second);
                [Some(a), second.map(|_| b)].into_iter().flatten()
            })
            .collect();
        let tuning = tuning(&spectra, rate);
        Self {
            tuning,
            harmony: items(&spectra, rate, tuning, HARMONY, HARMONY_STEPS),
            melody: items(&spectra, rate, tuning, MELODY, 1),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.tuning.to_le_bytes().to_vec();
        bytes.extend((self.harmony.len() as u32).to_le_bytes());
        let items = self.harmony.iter().chain(&self.melody).flatten();
        bytes.extend(items.map(|&n| n as u8));
        bytes
    }

    /// `None` if the bytes were not made by `to_bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (tuning, rest) = bytes.split_first_chunk()?;
        let (length, rest) = rest.split_first_chunk()?;
        let (items, left_over) = rest.as_chunks::<12>();
        let length = u32::from_le_bytes(*length) as usize;
        if length > items.len() || !left_over.is_empty() {
            return None;
        }
        let read = |items: &[[u8; 12]]| items.iter().map(|item| item.map(|n| n as i8)).collect();
        Some(Self {
            tuning: f32::from_le_bytes(*tuning),
            harmony: read(&items[..length]),
            melody: read(&items[length..]),
        })
    }
}

/// Finds how far the strongest tones are from the notes of a piano on average.
fn tuning(spectra: &[Vec<f32>], rate: f32) -> f32 {
    let bin = |hz: f32| (hz * WINDOW as f32 / rate) as usize;
    let (mut x, mut y) = (0.0, 0.0);
    for strengths in spectra.iter().step_by(4) {
        for at in bin(200.0)..bin(2000.0) {
            let (before, here, after) = (strengths[at - 1], strengths[at], strengths[at + 1]);
            if here > before && here >= after {
                // The top of a curve through the three points is more exact than the bin.
                let bend = (before - 2.0 * here + after).min(-1e-9);
                let top = at as f32 + 0.5 * (before - after) / bend;
                let (sin, cos) = (TAU * midi_note(top, rate)).sin_cos();
                x += cos * here;
                y += sin * here;
            }
        }
    }
    y.atan2(x) / TAU
}

/// The MIDI note number of a position in the spectrum. 69 is the A at 440 Hz.
fn midi_note(bin: f32, rate: f32) -> f32 {
    69.0 + 12.0 * (bin * rate / WINDOW as f32 / 440.0).log2()
}

fn items(
    spectra: &[Vec<f32>],
    rate: f32,
    tuning: f32,
    range: std::ops::Range<i32>,
    steps: usize,
) -> Vec<[i8; 12]> {
    let bins: Vec<(usize, usize)> = (1..WINDOW / 2)
        .filter_map(|bin| {
            let note = (midi_note(bin as f32, rate) - tuning).round() as i32;
            range
                .contains(&note)
                .then(|| (bin, (note - range.start) as usize))
        })
        .collect();
    let keys = range.len();
    let mut levels: Vec<Vec<f32>> = spectra
        .chunks(steps)
        .map(|spectra| {
            let mut level = vec![0.0; keys];
            for strengths in spectra {
                let mut peaks = vec![0.0f32; keys];
                for &(bin, key) in &bins {
                    peaks[key] = peaks[key].max(strengths[bin]);
                }
                for (level, peak) in level.iter_mut().zip(peaks) {
                    *level += (1.0 + 2.0 * peak).ln() / spectra.len() as f32;
                }
            }
            level
        })
        .collect();
    // Taking away each key's average leaves what changes: the notes, not the instruments.
    for key in 0..keys {
        let average = levels.iter().map(|level| level[key]).sum::<f32>() / levels.len() as f32;
        for level in &mut levels {
            level[key] = (level[key] - average).max(0.0);
        }
    }
    let fold = |level: &Vec<f32>| {
        let mut item: Item = [0.0; 12];
        for (key, value) in level.iter().enumerate() {
            item[(key + range.start as usize) % 12] += value;
        }
        let average = item.iter().sum::<f32>() / 12.0;
        let item = item.map(|n| n - average);
        let length = item.iter().map(|n| n * n).sum::<f32>().sqrt().max(1e-6);
        item.map(|n| (n / length * 127.0).round() as i8)
    };
    levels.iter().map(fold).collect()
}

/// A fast Fourier transform of `WINDOW` samples.
struct Fft {
    /// Fades the samples in and out.
    fade: Vec<f32>,
    /// Points on the unit circle.
    circle: Vec<(f32, f32)>,
}

impl Fft {
    fn new() -> Self {
        let turn = |i: usize| (TAU * i as f32 / WINDOW as f32).sin_cos();
        Self {
            fade: (0..WINDOW).map(|i| 0.5 - 0.5 * turn(i).1).collect(),
            circle: (0..WINDOW / 2).map(turn).collect(),
        }
    }

    /// The strength of each frequency in two windows. One transform can hold both.
    fn strengths(&self, first: &[f32], second: Option<&[f32]>) -> [Vec<f32>; 2] {
        let bits = WINDOW.trailing_zeros();
        let (mut re, mut im) = (vec![0.0; WINDOW], vec![0.0; WINDOW]);
        for i in 0..WINDOW {
            let to = i.reverse_bits() >> (usize::BITS - bits);
            re[to] = first[i] * self.fade[i];
            im[to] = second.map_or(0.0, |second| second[i] * self.fade[i]);
        }
        let mut half = 1;
        while half < WINDOW {
            for start in (0..WINDOW).step_by(half * 2) {
                for i in 0..half {
                    let (sin, cos) = self.circle[i * (WINDOW / 2 / half)];
                    let (a, b) = (start + i, start + i + half);
                    let x = re[b] * cos + im[b] * sin;
                    let y = im[b] * cos - re[b] * sin;
                    (re[b], im[b]) = (re[a] - x, im[a] - y);
                    (re[a], im[a]) = (re[a] + x, im[a] + y);
                }
            }
            half *= 2;
        }
        let mirrored = |i: usize| (WINDOW - i) % WINDOW;
        let length = |x: f32, y: f32| (x * x + y * y).sqrt() / 2.0;
        let one = |i: usize| length(re[i] + re[mirrored(i)], im[i] - im[mirrored(i)]);
        let two = |i: usize| length(im[i] + im[mirrored(i)], re[mirrored(i)] - re[i]);
        [
            (0..=WINDOW / 2).map(one).collect(),
            (0..=WINDOW / 2).map(two).collect(),
        ]
    }
}

/// Compares two songs in the two most likely keys, and returns the better result.
pub fn compare_notes(a: &Notes, b: &Notes) -> NoteComparison {
    let total = |notes: &Notes| {
        let mut total = [0.0; 12];
        for item in &notes.harmony {
            for (total, n) in total.iter_mut().zip(item) {
                *total += f32::from(*n);
            }
        }
        total
    };
    let (total_a, total_b) = (total(a), total(b));
    let mut shifts: Vec<(f32, usize)> = (0..12)
        .map(|shift| (product(&total_a, &total_b, shift), shift))
        .collect();
    shifts.sort_by(|x, y| y.0.total_cmp(&x.0));
    let results = shifts[..2].iter().map(|&(_, shift)| align(a, b, shift));
    results
        .max_by(|x, y| x.aligned.total_cmp(&y.aligned))
        .unwrap_or_default()
}

/// The similarity of two items, with `b` moved down by `shift` semitones.
fn product(a: &Item, b: &Item, shift: usize) -> f32 {
    (0..12).map(|i| a[i] * b[(i + shift) % 12]).sum()
}

/// Finds the longest stretch in which both songs play the same notes, allowing for another
/// tempo. This is "Qmax" by Serrà, Serra and Andrzejak (2009).
fn align(a: &Notes, b: &Notes, shift: usize) -> NoteComparison {
    let real = |items: &[[i8; 12]]| -> Vec<Item> {
        items
            .iter()
            .map(|item| item.map(|n| f32::from(n) / 127.0))
            .collect()
    };
    let (harmony_a, harmony_b) = (real(&a.harmony), real(&b.harmony));
    if harmony_a.len() < CONTEXT + 2 || harmony_b.len() < CONTEXT + 2 {
        return NoteComparison::default();
    }
    let similar = similarities(&harmony_a, &harmony_b, shift);
    let width = harmony_b.len() - CONTEXT + 1;
    let height = harmony_a.len() - CONTEXT + 1;
    let row_limits: Vec<f32> = similar
        .chunks_exact(width)
        .map(|row| nearest_limit(row.to_vec()))
        .collect();
    let column = |j: usize| similar[j..].iter().step_by(width).copied().collect();
    let column_limits: Vec<f32> = (0..width).map(|j| nearest_limit(column(j))).collect();
    let is_match = |i: usize, j: usize| {
        let value = similar[i * width + j];
        value >= row_limits[i] && value >= column_limits[j]
    };

    // Steps back along the alignment. The uneven ones allow up to twice the tempo.
    let steps = |i: usize, j: usize| [(i - 1, j - 1), (i - 2, j - 1), (i - 1, j - 2)];
    let mut scores = vec![0.0f32; height * width];
    let mut best = (0.0, 0, 0);
    for i in 2..height {
        for j in 2..width {
            let before = steps(i, j).map(|(x, y)| {
                let score = scores[x * width + y];
                if is_match(i, j) {
                    score + 1.0
                } else if is_match(x, y) {
                    score - GAP_START
                } else {
                    score - GAP_MORE
                }
            });
            let score = before.into_iter().fold(0.0, f32::max);
            scores[i * width + j] = score;
            if score > best.0 {
                best = (score, i, j);
            }
        }
    }

    // Walk back along the best alignment, and compare the melodies on the way.
    let (melody_a, melody_b) = (real(&a.melody), real(&b.melody));
    let melody_at = |x: usize, y: usize| match (melody_a.get(x), melody_b.get(y)) {
        (Some(a), Some(b)) => product(a, b, shift),
        _ => 0.0,
    };
    let (score, end_i, end_j) = best;
    let (mut i, mut j) = (end_i, end_j);
    let (mut melody, mut count) = (0.0, 0);
    while i >= 2 && j >= 2 && scores[i * width + j] > 0.0 {
        for step in 0..HARMONY_STEPS {
            let (x, y) = (i * HARMONY_STEPS + step, j * HARMONY_STEPS + step);
            let nearby = [y.saturating_sub(1), y, y + 1].map(|y| melody_at(x, y));
            melody += nearby.into_iter().fold(-1.0, f32::max);
            count += 1;
        }
        let score_at = |&(x, y): &(usize, usize)| scores[x * width + y];
        let previous = steps(i, j)
            .into_iter()
            .max_by(|p, q| score_at(p).total_cmp(&score_at(q)));
        (i, j) = previous.unwrap_or_default();
    }
    let length = (end_i - i).max(1) as f32;
    let tempo = (end_j - j) as f32 / length;
    NoteComparison {
        aligned: score / height.min(width) as f32,
        melody: melody / count.max(1) as f32,
        aligned_secs: score * HARMONY_SECS,
        // The ends of the alignment are only exact to about one item.
        speed: speed(
            a.tuning - b.tuning - shift as f32,
            tempo,
            0.005 + 2.0 / length,
        ),
    }
}

/// A turntable changes pitch and tempo together. Returns the difference if both agree on it.
fn speed(semitones: f32, tempo: f32, tolerance: f32) -> Option<f32> {
    let nearest = semitones - 12.0 * (semitones / 12.0).round();
    let speed = (nearest / 12.0).exp2() - 1.0;
    ((0.005..0.06).contains(&speed.abs()) && (tempo - 1.0 - speed).abs() < tolerance)
        .then_some(speed)
}

/// How similar the notes around each moment of `a` and each moment of `b` are, row by row.
fn similarities(a: &[Item], b: &[Item], shift: usize) -> Vec<f32> {
    let width = b.len();
    let single: Vec<f32> = a
        .iter()
        .flat_map(|x| b.iter().map(move |y| product(x, y, shift)))
        .collect();
    let (rows, columns) = (a.len() - CONTEXT + 1, width - CONTEXT + 1);
    let mut sums = vec![0.0; rows * columns];
    for i in 0..rows {
        for j in 0..columns {
            sums[i * columns + j] = if i == 0 || j == 0 {
                (0..CONTEXT).map(|k| single[(i + k) * width + j + k]).sum()
            } else {
                // The previous sum on this diagonal, moved on by one.
                let last = (i + CONTEXT - 1) * width + j + CONTEXT - 1;
                let first = (i - 1) * width + j - 1;
                sums[(i - 1) * columns + j - 1] + single[last] - single[first]
            };
        }
    }
    sums
}

/// The value that only the share `NEAREST` of the values reaches.
fn nearest_limit(mut values: Vec<f32>) -> f32 {
    let count = ((values.len() as f32 * NEAREST) as usize).max(1);
    let at = values.len() - count;
    *values.select_nth_unstable_by(at, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use xtask::synth::{Rng, Song};

    use super::*;

    fn listen(song: &Song, speed: f32) -> Notes {
        let pcm = song.render();
        let low: Vec<f32> = pcm
            .left
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| c.iter().sum::<f32>() / 4.0)
            .collect();
        // Claiming a higher sample rate plays the song faster.
        Notes::new(&low, 11_025.0 * speed)
    }

    #[test]
    fn finds_other_versions_but_not_other_songs() {
        let song = Song::new(Rng::new(1, 0), 45.0);
        let original = listen(&song, 1.0);
        for version in [song.live(), song.remix(Rng::new(1, 1))] {
            let found = compare_notes(&original, &listen(&version, 1.0));
            assert!(found.aligned > 0.9 && found.melody > 0.7, "{found:?}");
            assert_eq!(found.speed, None);
        }
        let other = Song::new(Rng::new(2, 0), 45.0);
        let found = compare_notes(&original, &listen(&other, 1.0));
        assert!(found.aligned < 0.6, "{found:?}");
        let same_chords = song.other_with_same_chords(Rng::new(1, 3));
        let found = compare_notes(&original, &listen(&same_chords, 1.0));
        assert!(found.melody < 0.7, "{found:?}");
    }

    #[test]
    fn measures_the_speed() {
        let song = Song::new(Rng::new(1, 0), 45.0);
        let original = listen(&song, 1.0);
        for speed in [0.97, 0.99, 1.015, 1.03] {
            let found = compare_notes(&listen(&song, speed), &original);
            assert!(found.aligned > 0.9, "{speed}: {found:?}");
            let measured = found.speed.expect("a speed difference");
            assert!((measured + 1.0 - speed).abs() < 0.003, "{speed}: {found:?}");
        }
    }

    #[test]
    fn bytes_can_be_read_back() {
        let notes = listen(&Song::new(Rng::new(1, 0), 0.0), 1.0);
        let bytes = notes.to_bytes();
        assert_eq!(Notes::from_bytes(&bytes), Some(notes));
        assert_eq!(Notes::from_bytes(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Notes::from_bytes(&bytes[..20]), None);
        assert_eq!(Notes::from_bytes(&[]), None);
    }

    #[test]
    fn short_songs_do_not_match() {
        let empty = Notes {
            tuning: 0.0,
            harmony: vec![[0; 12]; 5],
            melody: vec![[0; 12]; 10],
        };
        assert_eq!(compare_notes(&empty, &empty), NoteComparison::default());
    }
}
