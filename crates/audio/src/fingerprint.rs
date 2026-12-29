//! Fingerprints that stay similar when a recording is encoded again.

use std::fs::File;

use rusty_chromaprint::{Configuration, Fingerprinter};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatReader, TrackType};

use crate::{AudioError, convert, open_frames};

/// Raise this when fingerprints are calculated differently.
pub const FINGERPRINT_VERSION: u32 = 1;

/// Seconds of audio per fingerprint item: a third of a 4096-sample frame at 11025 Hz.
pub const ITEM_SECS: f32 = 1365.0 / 11025.0;

/// Quieter samples at the start and end of a song count as silence (about -50 dB).
const SILENCE: f32 = 0.003;

/// Decodes the whole song and returns its fingerprint, without silence at the ends.
pub fn fingerprint(file: &File) -> Result<Vec<u32>, AudioError> {
    let mut reader = open_frames(file)?;
    let mut decoder = reader
        .default_track(TrackType::Audio)
        .and_then(|track| track.codec_params.as_ref()?.audio())
        .and_then(|params| {
            symphonia::default::get_codecs()
                .make_audio_decoder(params, &Default::default())
                .ok()
        })
        .ok_or(AudioError::Invalid("the audio format is not supported"))?;

    let mut song: Option<Song> = None;
    let mut samples: Vec<f32> = Vec::new();
    let (mut good, mut bad) = (0u32, 0u32);
    while let Some(packet) = reader.next_packet().map_err(convert)? {
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            // Players skip damaged frames too.
            Err(SymphoniaError::DecodeError(_)) => {
                bad += 1;
                continue;
            }
            Err(e) => return Err(convert(e)),
        };
        let rate = audio.spec().rate();
        let channels = audio.spec().channels().count().max(1);
        let song = match &mut song {
            Some(song) => song,
            None => song.insert(Song::new(rate)?),
        };
        if rate != song.rate {
            bad += 1;
            continue;
        }
        good += 1;
        samples.resize(audio.samples_interleaved(), 0.0);
        audio.copy_to_slice_interleaved(&mut samples);
        song.add(&samples, channels);
    }
    if bad > good {
        return Err(AudioError::Invalid("most of the audio is damaged"));
    }
    match song.map(Song::finish) {
        Some(items) if !items.is_empty() => Ok(items),
        _ => Err(AudioError::Invalid("too short or silent")),
    }
}

/// Feeds a song to the fingerprinter as mono, leaving out silence at the ends.
struct Song {
    rate: u32,
    printer: Fingerprinter,
    started: bool,
    /// Silence that only counts if something louder follows.
    held_back: Vec<i16>,
}

impl Song {
    fn new(rate: u32) -> Result<Self, AudioError> {
        let mut printer = Fingerprinter::new(&Configuration::preset_test2());
        printer
            .start(rate, 1)
            .map_err(|_| AudioError::Invalid("the sample rate is not supported"))?;
        Ok(Self {
            rate,
            printer,
            started: false,
            held_back: Vec::new(),
        })
    }

    fn add(&mut self, samples: &[f32], channels: usize) {
        let mut mono = Vec::with_capacity(samples.len() / channels);
        let mut loud_end = 0;
        for frame in samples.chunks_exact(channels) {
            let sample = frame.iter().sum::<f32>() / channels as f32;
            let loud = sample.abs() > SILENCE;
            self.started |= loud;
            if self.started {
                mono.push((sample * f32::from(i16::MAX)) as i16);
            }
            if loud {
                loud_end = mono.len();
            }
        }
        if loud_end > 0 {
            self.printer.consume(&self.held_back);
            self.held_back.clear();
            self.printer.consume(&mono[..loud_end]);
        }
        self.held_back.extend_from_slice(&mono[loud_end..]);
    }

    fn finish(mut self) -> Vec<u32> {
        self.printer.finish();
        self.printer.fingerprint().to_vec()
    }
}
