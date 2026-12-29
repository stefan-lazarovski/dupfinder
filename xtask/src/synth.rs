//! Seeded synthesis of simple songs: chords, melody, bass and drums.

use std::f64::consts::TAU;

pub const RATE: u32 = 44_100;
/// Every section is 8 bars of 4 beats: a 4-bar phrase played twice.
const BEATS_PER_SECTION: f64 = 32.0;
const PHRASE_BEATS: f64 = 16.0;
const TAIL_SECS: f64 = 1.0;

#[derive(Clone)]
pub struct Pcm {
    pub rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

/// SplitMix64. Small, and stable across versions, unlike a library generator.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64, stream: u64) -> Self {
        let mut rng = Self(seed ^ stream.wrapping_mul(0xD6E8_FEB8_6659_FD93));
        rng.bits();
        rng
    }

    pub fn bits(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0.0..1.0`.
    pub fn unit(&mut self) -> f64 {
        (self.bits() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }

    pub fn chance(&mut self, probability: f64) -> bool {
        self.unit() < probability
    }

    /// Uniform in `0..n`.
    pub fn below(&mut self, n: i32) -> i32 {
        (self.unit() * f64::from(n)) as i32
    }
}

#[derive(Clone)]
struct Section {
    /// One scale degree per bar.
    chords: [i32; 4],
    /// One optional scale degree per eighth note.
    melody: Vec<Option<i32>>,
}

/// Sixteen steps per bar.
#[derive(Clone)]
struct Drums {
    kick: [bool; 16],
    snare: [bool; 16],
    hat: [bool; 16],
}

#[derive(Clone)]
pub struct Song {
    bpm: f64,
    root: f64,
    minor: bool,
    sections: Vec<Section>,
    order: Vec<usize>,
    /// Sections of bass and drums played before the song starts.
    intro: usize,
    drums: Drums,
    lead: Vec<f64>,
    pad: Vec<f64>,
    live: bool,
    noise: Rng,
}

fn new_melody(rng: &mut Rng, chords: &[i32; 4]) -> Vec<Option<i32>> {
    let density = rng.between(0.55, 0.85);
    let mut degree = 7 + rng.below(5);
    (0..32)
        .map(|step| {
            if step % 4 == 0 {
                // Land on a chord tone on strong beats.
                degree = 7 + chords[step / 8] % 7 + 2 * rng.below(3);
            } else {
                degree = (degree + rng.below(5) - 2).clamp(4, 16);
            }
            (step % 8 == 0 || rng.chance(density)).then_some(degree)
        })
        .collect()
}

fn new_drums(rng: &mut Rng) -> Drums {
    let hat_every = if rng.chance(0.5) { 2 } else { 4 };
    let mut drums = Drums {
        kick: [false; 16],
        snare: [false; 16],
        hat: [false; 16],
    };
    for step in 0..16 {
        drums.kick[step] = step == 0 || step == 8 || rng.chance(0.15);
        drums.snare[step] = step == 4 || step == 12 || rng.chance(0.06);
        drums.hat[step] = step % hat_every == 0 || rng.chance(0.2);
    }
    drums
}

fn new_timbre(rng: &mut Rng, harmonics: usize) -> Vec<f64> {
    (1..=harmonics)
        .map(|n| rng.between(0.2, 1.0) / n as f64)
        .collect()
}

impl Song {
    /// A new song lasting roughly `target_secs`, but at least two sections.
    pub fn new(mut rng: Rng, target_secs: f64) -> Self {
        let bpm = rng.between(84.0, 150.0);
        let sections = (0..3)
            .map(|_| {
                let chords = [(); 4].map(|()| rng.below(7));
                let melody = new_melody(&mut rng, &chords);
                Section { chords, melody }
            })
            .collect();
        let count = (target_secs * bpm / 60.0 / BEATS_PER_SECTION).round() as usize;
        Self {
            bpm,
            root: 45.0 + f64::from(rng.below(12)),
            minor: rng.chance(0.5),
            sections,
            order: (0..count.max(2)).map(|i| [0, 1, 0, 2][i % 4]).collect(),
            intro: 0,
            drums: new_drums(&mut rng),
            lead: new_timbre(&mut rng, 6),
            pad: new_timbre(&mut rng, 4),
            live: false,
            noise: rng,
        }
    }

    pub fn seconds(&self) -> f64 {
        let sections = (self.order.len() + self.intro) as f64;
        sections * BEATS_PER_SECTION * 60.0 / self.bpm + TAIL_SECS
    }

    /// The same recording with its second section cut out.
    pub fn radio_edit(&self) -> Self {
        let mut song = self.clone();
        song.order.remove(1);
        song
    }

    /// The same recording with a section of bass and drums in front.
    pub fn extended(&self) -> Self {
        let mut song = self.clone();
        song.intro = 1;
        song
    }

    /// Another performance: slightly faster, loose timing, reverb and crowd noise.
    pub fn live(&self) -> Self {
        let mut song = self.clone();
        song.bpm *= 1.02;
        song.live = true;
        song
    }

    /// Same melody and chords with new drums, sounds and tempo.
    pub fn remix(&self, mut rng: Rng) -> Self {
        let mut song = self.clone();
        song.bpm *= 1.12;
        song.drums = new_drums(&mut rng);
        song.lead = new_timbre(&mut rng, 6);
        song.pad = new_timbre(&mut rng, 4);
        song
    }

    /// A different song that lasts exactly as long as this one.
    pub fn other_with_same_length(&self, rng: Rng) -> Self {
        let mut song = Self::new(rng, 0.0);
        song.bpm = self.bpm;
        song.order.clone_from(&self.order);
        song
    }

    /// A different song built on this one's key, tempo and chords.
    pub fn other_with_same_chords(&self, mut rng: Rng) -> Self {
        let mut song = self.remix(rng.clone());
        song.bpm = self.bpm;
        for section in &mut song.sections {
            section.melody = new_melody(&mut rng, &section.chords);
        }
        song
    }

    /// A different song that only shares this one's tempo and drum pattern.
    pub fn other_with_same_drums(&self, rng: Rng) -> Self {
        let mut song = self.other_with_same_length(rng);
        song.drums = self.drums.clone();
        song
    }

    fn frequency(&self, degree: i32, octave: i32) -> f64 {
        const MAJOR: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
        const MINOR: [i32; 7] = [0, 2, 3, 5, 7, 8, 10];
        let scale = if self.minor { MINOR } else { MAJOR };
        let semitone = scale[degree.rem_euclid(7) as usize] + 12 * (degree.div_euclid(7) + octave);
        440.0 * ((self.root + f64::from(semitone) - 69.0) / 12.0).exp2()
    }

    pub fn render(&self) -> Pcm {
        let beat = 60.0 / self.bpm;
        let mut mix = Mixer::new(self.seconds());
        let mut noise = self.noise.clone();
        let jitter = if self.live { 0.012 } else { 0.0 };

        for index in 0..self.intro + self.order.len() {
            let in_intro = index < self.intro;
            let section = if in_intro {
                &self.sections[self.order[0]]
            } else {
                &self.sections[self.order[index - self.intro]]
            };
            for repeat in 0..2 {
                let start =
                    (index as f64 * BEATS_PER_SECTION + f64::from(repeat) * PHRASE_BEATS) * beat;
                for (bar, &chord) in section.chords.iter().enumerate() {
                    let bar_start = start + bar as f64 * 4.0 * beat;
                    for half in 0..4 {
                        let at = bar_start + f64::from(half) * beat;
                        let bass = self.frequency(chord, -1);
                        mix.tone(at, beat * 0.9, bass, &[1.0, 0.4, 0.15], 0.30, 0.0, 1.5);
                    }
                    if !in_intro {
                        for (voice, pan) in [(0, -0.5), (2, 0.0), (4, 0.5)] {
                            let pitch = self.frequency(chord + voice, 0);
                            mix.tone(bar_start, beat * 4.0, pitch, &self.pad, 0.12, pan, 0.2);
                        }
                    }
                    for step in 0..16 {
                        let late = jitter * noise.unit();
                        let at = bar_start + step as f64 * beat / 4.0 + late;
                        if self.drums.kick[step] {
                            mix.kick(at);
                        }
                        if self.drums.snare[step] {
                            mix.noise_hit(at, 0.12, 0.22, false, &mut noise);
                        }
                        if self.drums.hat[step] {
                            mix.noise_hit(at, 0.03, 0.12, true, &mut noise);
                        }
                    }
                }
                if !in_intro {
                    for (step, note) in section.melody.iter().enumerate() {
                        if let Some(degree) = note {
                            let at = start + step as f64 * beat / 2.0 + jitter * noise.unit();
                            let pitch = self.frequency(*degree, 0);
                            mix.tone(at, beat * 0.48, pitch, &self.lead, 0.30, 0.1, 3.0);
                        }
                    }
                }
            }
        }
        if self.live {
            mix.reverb();
            mix.crowd(&mut noise);
        }
        mix.finish()
    }
}

struct Mixer {
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Mixer {
    fn new(seconds: f64) -> Self {
        let len = (seconds * f64::from(RATE)) as usize;
        Self {
            left: vec![0.0; len],
            right: vec![0.0; len],
        }
    }

    fn add(&mut self, index: usize, value: f64, pan: f64) {
        if let (Some(l), Some(r)) = (self.left.get_mut(index), self.right.get_mut(index)) {
            *l += (value * (1.0 - pan.max(0.0))) as f32;
            *r += (value * (1.0 + pan.min(0.0))) as f32;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tone(
        &mut self,
        at: f64,
        secs: f64,
        freq: f64,
        harmonics: &[f64],
        amp: f64,
        pan: f64,
        decay: f64,
    ) {
        let rate = f64::from(RATE);
        let first = (at * rate) as usize;
        let len = (secs * rate) as usize;
        for (n, level) in harmonics.iter().enumerate() {
            let hz = freq * (n + 1) as f64;
            if hz > 15_000.0 {
                break;
            }
            // A rotating vector is much cheaper than calling sin() per sample.
            let (step_sin, step_cos) = (TAU * hz / rate).sin_cos();
            let (mut sin, mut cos) = (0.0, 1.0);
            let fade = (-decay / rate).exp();
            let mut level = level * amp;
            for i in 0..len {
                let attack = (i as f64 / (0.008 * rate)).min(1.0);
                let release = ((len - i) as f64 / (0.02 * rate)).min(1.0);
                self.add(first + i, sin * level * attack * release, pan);
                (sin, cos) = (
                    sin * step_cos + cos * step_sin,
                    cos * step_cos - sin * step_sin,
                );
                level *= fade;
            }
        }
    }

    fn kick(&mut self, at: f64) {
        let rate = f64::from(RATE);
        let mut phase = 0.0;
        for i in 0..(0.25 * rate) as usize {
            let t = i as f64 / rate;
            phase += TAU * (45.0 + 110.0 * (-t * 30.0).exp()) / rate;
            self.add(
                (at * rate) as usize + i,
                0.55 * phase.sin() * (-t * 14.0).exp(),
                0.0,
            );
        }
    }

    fn noise_hit(&mut self, at: f64, decay: f64, amp: f64, bright: bool, rng: &mut Rng) {
        let rate = f64::from(RATE);
        let mut previous = 0.0;
        for i in 0..(decay * 5.0 * rate) as usize {
            let white = rng.between(-1.0, 1.0);
            // Subtracting the previous sample is a crude high-pass filter.
            let value = if bright {
                (white - previous) * 0.5
            } else {
                white
            };
            previous = white;
            let envelope = (-(i as f64) / rate / decay).exp();
            self.add((at * rate) as usize + i, value * amp * envelope, 0.0);
        }
    }

    fn reverb(&mut self) {
        for (channel, delays) in [
            (&mut self.left, [1557, 2137, 3251]),
            (&mut self.right, [1617, 2251, 3109]),
        ] {
            let dry = channel.clone();
            for delay in delays {
                let mut wet = dry.clone();
                for i in delay..wet.len() {
                    wet[i] += wet[i - delay] * 0.7;
                }
                for (out, (wet, dry)) in channel.iter_mut().zip(wet.iter().zip(&dry)) {
                    *out += (wet - dry) * 0.2;
                }
            }
        }
    }

    fn crowd(&mut self, rng: &mut Rng) {
        let mut smooth = 0.0;
        for i in 0..self.left.len() {
            smooth += (rng.between(-1.0, 1.0) - smooth) * 0.15;
            self.add(i, smooth * 0.08, 0.0);
        }
    }

    fn finish(mut self) -> Pcm {
        let samples = || self.left.iter().chain(&self.right);
        let peak = samples().fold(0.0f32, |peak, s| peak.max(s.abs()));
        if peak > 0.0 {
            for sample in self.left.iter_mut().chain(&mut self.right) {
                *sample *= 0.89 / peak;
            }
        }
        Pcm {
            rate: RATE,
            left: self.left,
            right: self.right,
        }
    }
}
