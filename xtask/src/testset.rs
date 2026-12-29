//! Plans the test set, then writes the manifest and the files.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use mp3lame_encoder::Bitrate;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::formats::{self, Format};
use crate::mp3::{self, Encoding};
use crate::synth::{Pcm, Rng, Song};
use crate::tags::{self, Fields, Tagging};

const GENERATOR: &str = "dupfinder-testset";
const MANIFEST: &str = "manifest.json";

/// Ordered from strongest to weakest match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Identical,
    SameAudio,
    Likely,
    Possible,
    None,
}

/// Files from different songs that are not listed as a pair must not match.
#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub generator: String,
    pub seed: u64,
    pub files: Vec<FileEntry>,
    pub pairs: Vec<Pair>,
}

#[derive(Serialize, Deserialize)]
pub struct FileEntry {
    /// Relative to the manifest, with `/` separators.
    pub path: String,
    pub song: Option<String>,
    pub variant: String,
    /// The file is damaged or misnamed on purpose.
    pub bad: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Pair {
    pub a: String,
    pub b: String,
    /// The strongest level that may be reported.
    pub expected: Level,
    /// If false, finding no match, or a weaker one, is also fine.
    pub required: bool,
    pub reason: String,
}

pub struct Config {
    pub seed: u64,
    pub songs: usize,
    /// How many songs also get copies, tag variants and look-alike songs.
    pub detailed: usize,
    pub target_secs: f64,
}

impl Config {
    pub fn full(seed: u64) -> Self {
        Self {
            seed,
            songs: TITLES.len(),
            detailed: 4,
            target_secs: 74.0,
        }
    }
}

const TITLES: [(&str, &str); 12] = [
    ("Paper Lanterns", "The Quiet Harbour"),
    ("Ночной поезд", "Северный Ветер"),
    ("夜の電車", "青い灯台"),
    ("Corazón de Añil", "Los Niños del Río"),
    ("Glass Elevator", "Marlow & Finch"),
    ("Überall Regen", "Straßenlärm"),
    ("Second Sunrise", "Velvet Antenna"),
    ("Dust on the Dial", "Cassette Orchard"),
    ("Последно лято", "Морски Бряг"),
    ("Hollow Moon", "Ada Winterbourne"),
    ("Neon Fields", "Parallel Kites"),
    ("Slow Train Home", "The Copper Wires"),
];

enum Damage {
    Truncate,
    BreakFrame,
}

enum Audio {
    /// The song's reference MP3, byte for byte.
    Reference,
    Encode(Encoding),
    Quiet,
    AddedSilence,
    /// Played faster or slower, as from a turntable. This also changes the pitch.
    Speed(f64),
    /// Decoded from a 128 kbps MP3 and encoded again.
    Reencode,
    /// Another version of the song.
    Version(Box<Song>),
    Format(Format),
}

struct PlannedFile {
    path: String,
    variant: &'static str,
    /// Match level against the reference file.
    level: Level,
    /// Files of a song with the same name here hold exactly the same audio.
    same_audio: Option<&'static str>,
    audio: Audio,
    fields: Fields,
    tagging: Tagging,
    damage: Option<Damage>,
    bad: bool,
}

struct PlannedSong {
    id: String,
    song: Song,
    files: Vec<PlannedFile>,
}

const REFERENCE: Encoding = Encoding::cbr(Bitrate::Kbps256);
const ID3V2: Tagging = Tagging {
    id3v2: true,
    id3v1: false,
    ape: false,
    cover: false,
};

pub struct Plan {
    songs: Vec<PlannedSong>,
    /// Files that hold no audio at all.
    junk: Vec<(&'static str, &'static str, Vec<u8>)>,
    pub manifest: Manifest,
}

pub fn plan(config: &Config) -> Plan {
    let mut songs = Vec::new();
    let mut lookalikes = Vec::new();
    for (index, (title, artist)) in TITLES.iter().take(config.songs).enumerate() {
        let stream = |n: u64| Rng::new(config.seed, index as u64 * 100 + n);
        let song = Song::new(stream(0), config.target_secs);
        let id = format!("song-{:02}", index + 1);
        let fields = Fields {
            title: (*title).into(),
            artist: (*artist).into(),
            album: "First Pressing".into(),
        };
        if index < config.detailed {
            for (variant, reason, other, same_tags) in [
                (
                    "same-tags",
                    "different songs with the same tags and duration",
                    song.other_with_same_length(stream(2)),
                    true,
                ),
                (
                    "same-chords",
                    "same chords and tempo, another melody",
                    song.other_with_same_chords(stream(3)),
                    false,
                ),
                (
                    "same-drums",
                    "only the drums and tempo are the same",
                    song.other_with_same_drums(stream(4)),
                    false,
                ),
            ] {
                let mut fields = fields.clone();
                if !same_tags {
                    fields.title = format!("Untitled {}", index + 1);
                    fields.artist = format!("Unknown {variant}");
                }
                let file = PlannedFile {
                    path: format!("Unsorted/{variant}/{title}.mp3"),
                    variant,
                    level: Level::Identical,
                    same_audio: None,
                    audio: Audio::Reference,
                    fields,
                    tagging: ID3V2,
                    damage: None,
                    bad: false,
                };
                lookalikes.push((songs.len(), reason, lookalike(&id, other, file)));
            }
        }
        let other = Song::new(stream(5), config.target_secs);
        let label = ["Remix", "Live", "Radio Edit"][index % 3];
        let file = PlannedFile {
            path: format!("Unsorted/same-title/{title} ({label}).mp3"),
            variant: "same-title",
            level: Level::Identical,
            same_audio: None,
            audio: Audio::Reference,
            fields: Fields {
                title: format!("{title} ({label})"),
                artist: format!("Namesake {}", index + 1),
                ..fields.clone()
            },
            tagging: ID3V2,
            damage: None,
            bad: false,
        };
        let reason = "different songs with the same title";
        lookalikes.push((songs.len(), reason, lookalike(&id, other, file)));
        let files = song_files(config, index, &song, &fields, [stream(1), stream(6)]);
        songs.push(PlannedSong { id, song, files });
    }

    let mut pairs = Vec::new();
    for song in &songs {
        for (i, a) in song.files.iter().enumerate() {
            pairs.extend(song.files[i + 1..].iter().map(|b| same_song_pair(a, b)));
        }
    }
    for (original, reason, other) in lookalikes {
        pairs.push(Pair {
            a: songs[original].files[0].path.clone(),
            b: other.files[0].path.clone(),
            expected: Level::None,
            required: true,
            reason: reason.into(),
        });
        songs.push(other);
    }

    let mut rng = Rng::new(config.seed, u64::MAX);
    let random = (0..8192).flat_map(|_| rng.bits().to_le_bytes()).collect();
    let junk = vec![
        ("Broken/empty.mp3", "empty", Vec::new()),
        ("Broken/random.mp3", "random-bytes", random),
        (
            "Broken/text.flac",
            "text",
            b"This is not music.\n".repeat(99),
        ),
        (
            "Broken/page.mp3",
            "web-page",
            b"<!DOCTYPE html>\r\n<p>File not found</p>\r\n".repeat(900),
        ),
        ("Broken/zeros.mp3", "zeros", vec![0; 200_000]),
        // The tag claims to be larger than the file.
        (
            "Broken/tag.mp3",
            "only-a-tag",
            [&b"ID3\x03\0\0\0\x03\x07\x03"[..], &[b'x'; 22_000]].concat(),
        ),
    ];

    let audio_files = songs.iter().flat_map(|song| {
        song.files.iter().map(|file| FileEntry {
            path: file.path.clone(),
            song: Some(song.id.clone()),
            variant: file.variant.into(),
            bad: file.bad,
        })
    });
    let junk_files = junk.iter().map(|(path, variant, _)| FileEntry {
        path: (*path).into(),
        song: None,
        variant: (*variant).into(),
        bad: true,
    });
    let manifest = Manifest {
        generator: GENERATOR.into(),
        seed: config.seed,
        files: audio_files.chain(junk_files).collect(),
        pairs,
    };
    Plan {
        songs,
        junk,
        manifest,
    }
}

fn lookalike(original: &str, song: Song, file: PlannedFile) -> PlannedSong {
    PlannedSong {
        id: format!("{original}-{}", file.variant),
        song,
        files: vec![file],
    }
}

fn same_song_pair(a: &PlannedFile, b: &PlannedFile) -> Pair {
    // Levels are relative to the reference file, so the weaker of the two applies.
    let mut expected = a.level.max(b.level);
    if a.same_audio.is_some() && a.same_audio == b.same_audio {
        expected = Level::SameAudio;
    }
    let both_other_versions = a.level == Level::Possible && b.level == Level::Possible;
    // A new performance or arrangement may differ too much to be found.
    let optional = |file: &PlannedFile| file.bad || ["live", "remix"].contains(&file.variant);
    Pair {
        a: a.path.clone(),
        b: b.path.clone(),
        expected,
        required: !(both_other_versions || optional(a) || optional(b)),
        reason: format!("{} / {}", a.variant, b.variant),
    }
}

fn song_files(
    config: &Config,
    index: usize,
    song: &Song,
    fields: &Fields,
    [remix_rng, mut speed_rng]: [Rng; 2],
) -> Vec<PlannedFile> {
    let Fields { title, artist, .. } = fields;
    let number = index + 1;
    let file = |variant, level, audio, path: String| PlannedFile {
        path,
        variant,
        level,
        same_audio: None,
        audio,
        fields: fields.clone(),
        tagging: ID3V2,
        damage: None,
        bad: false,
    };
    // Named without the title, the way old downloads often are.
    let rip = |variant, audio| {
        let path = format!("Downloads/track{number:02}_{variant}.mp3");
        file(variant, Level::Likely, audio, path)
    };
    let mut speed = |variant, direction: f64| {
        let ratio = 1.0 + direction * speed_rng.between(0.01, 0.03);
        let path = format!("Downloads/track{number:02}_{variant}.mp3");
        file(variant, Level::Possible, Audio::Speed(ratio), path)
    };
    let (faster, slower) = (speed("faster", 1.0), speed("slower", -1.0));
    let version = |variant, label: &str, song: Song| {
        let path = format!("Downloads/{artist} - {title} ({label}).mp3");
        let mut file = file(
            variant,
            Level::Possible,
            Audio::Version(Box::new(song)),
            path,
        );
        file.fields.title = format!("{title} ({label})");
        file
    };

    let mut files = vec![
        file(
            "reference",
            Level::Identical,
            Audio::Reference,
            format!("Music/{artist}/{title}.mp3"),
        ),
        rip("320", Audio::Encode(Encoding::cbr(Bitrate::Kbps320))),
        rip("192", Audio::Encode(Encoding::cbr(Bitrate::Kbps192))),
        rip("128", Audio::Encode(Encoding::cbr(Bitrate::Kbps128))),
        rip("64", Audio::Encode(Encoding::cbr(Bitrate::Kbps64))),
        rip(
            "vbr",
            Audio::Encode(Encoding {
                vbr: true,
                ..REFERENCE
            }),
        ),
        rip(
            "48khz",
            Audio::Encode(Encoding {
                rate: Some(48_000),
                ..REFERENCE
            }),
        ),
        rip(
            "mono",
            Audio::Encode(Encoding {
                mono: true,
                ..Encoding::cbr(Bitrate::Kbps128)
            }),
        ),
        rip("quiet", Audio::Quiet),
        rip("silence", Audio::AddedSilence),
        rip("reencode", Audio::Reencode),
        faster,
        slower,
        version("radio-edit", "Radio Edit", song.radio_edit()),
        version("extended", "Extended Mix", song.extended()),
        version("live", "Live", song.live()),
        version("remix", "Club Remix", song.remix(remix_rng)),
    ];

    files.extend(other_formats(config, index, fields));

    if index < config.detailed {
        // Long enough to pass 260 characters below any output folder.
        let folder = if index == 0 {
            format!(
                "Backup/{}",
                ["a rather long folder name kept from an old drive"; 6].join("/")
            )
        } else {
            "Backup".into()
        };
        files.push(file(
            "copy",
            Level::Identical,
            Audio::Reference,
            format!("{folder}/{title} - Copy.mp3"),
        ));
        for (variant, tagging) in [
            ("retagged", ID3V2),
            ("untagged", Tagging::default()),
            (
                "id3v1",
                Tagging {
                    id3v1: true,
                    ..Tagging::default()
                },
            ),
            (
                "ape",
                Tagging {
                    ape: true,
                    ..Tagging::default()
                },
            ),
            (
                "artwork",
                Tagging {
                    id3v1: true,
                    cover: true,
                    ..ID3V2
                },
            ),
        ] {
            let path = format!("Old collection/{number:02} {variant}.mp3");
            let mut file = file(variant, Level::SameAudio, Audio::Reference, path);
            file.tagging = tagging;
            if variant == "retagged" {
                file.fields.title = format!("{number:02} - {title} [www.example.com]");
                file.fields.album = "Greatest Hits".into();
            }
            files.push(file);
        }
    }

    if index == 0 {
        for (variant, name, level, damage) in [
            (
                "truncated",
                "truncated.mp3",
                Level::Possible,
                Some(Damage::Truncate),
            ),
            (
                "damaged-frame",
                "damaged.mp3",
                Level::Likely,
                Some(Damage::BreakFrame),
            ),
            ("wrong-extension", "song.txt", Level::Identical, None),
        ] {
            let mut file = file(variant, level, Audio::Reference, format!("Broken/{name}"));
            file.damage = damage;
            file.bad = true;
            files.push(file);
        }
    }
    files
}

/// The song in formats other than MP3, made from the studio recording.
fn other_formats(config: &Config, index: usize, fields: &Fields) -> Vec<PlannedFile> {
    let detailed = index < config.detailed;
    let mut files = Vec::new();
    let mut add = |variant, same_audio, format, folder: &str, extension: &str| {
        files.push(PlannedFile {
            path: format!("{folder}/track{:02}_{variant}.{extension}", index + 1),
            variant,
            level: Level::Likely,
            same_audio,
            audio: Audio::Format(format),
            fields: fields.clone(),
            tagging: ID3V2,
            damage: None,
            bad: false,
        });
    };
    let lossless = Some("lossless");
    add("flac", lossless, Format::Flac(16), "Lossless", "flac");
    add("ogg", Some("ogg"), Format::Ogg, "Downloads", "ogg");
    if cfg!(windows) {
        add("aac", Some("aac"), Format::Aac, "Phone", "m4a");
    }
    if detailed {
        add("wav", lossless, Format::Wav(16), "Lossless", "wav");
        add("flac-24-bit", None, Format::Flac(24), "Lossless", "flac");
        add("flac-tags", lossless, Format::Flac(16), "Old", "flac");
        add("wav-tags", lossless, Format::Wav(16), "Old", "wav");
        add("ogg-tags", Some("ogg"), Format::Ogg, "Old", "ogg");
        if cfg!(windows) {
            // Not the same audio as the FLAC file, as the encoder adds silence to the end.
            add("alac", None, Format::Alac, "Phone", "m4a");
            add("aac-tags", Some("aac"), Format::Aac, "Old", "m4a");
        }
    }
    if index == 0 {
        add("cut-off-flac", None, Format::Flac(16), "Broken", "flac");
        add("cut-off-wav", None, Format::Wav(16), "Broken", "wav");
        add("cut-off-ogg", None, Format::Ogg, "Broken", "ogg");
        if cfg!(windows) {
            add("cut-off-aac", None, Format::Aac, "Broken", "m4a");
        }
    }
    for file in &mut files {
        if file.variant.starts_with("cut-off") {
            file.level = Level::Possible;
            file.damage = Some(Damage::Truncate);
            file.bad = true;
        }
        if file.variant.ends_with("-tags") {
            file.fields.album = "Greatest Hits, Volume 2".into();
        }
    }
    files
}

/// Writes the test set to `out`, replacing one made by an earlier run.
pub fn generate(out: &Path, config: Config) -> Result<Manifest> {
    // Only absolute paths may exceed 260 characters on Windows.
    let out = std::path::absolute(out)?;
    let plan = plan(&config);
    prepare_folder(&out)?;
    // The manifest comes first, so an interrupted run can be cleaned up by the next one.
    fs::write(
        out.join(MANIFEST),
        serde_json::to_vec_pretty(&plan.manifest)?,
    )?;
    for (path, _, bytes) in &plan.junk {
        write_new(&out, path, bytes)?;
    }
    plan.songs
        .par_iter()
        .try_for_each(|song| write_song(&out, song))?;
    Ok(plan.manifest)
}

fn write_song(out: &Path, planned: &PlannedSong) -> Result<()> {
    let studio = planned.song.render();
    let reference = mp3::encode(&studio, REFERENCE)?;
    planned.files.par_iter().try_for_each(|file| {
        let audio = match &file.audio {
            Audio::Reference => reference.clone(),
            Audio::Encode(encoding) => mp3::encode(&studio, *encoding)?,
            Audio::Quiet => mp3::encode(&map(&studio, |s| s * 0.5), REFERENCE)?,
            Audio::AddedSilence => mp3::encode(&with_silence(&studio), REFERENCE)?,
            Audio::Speed(ratio) => mp3::encode(&at_speed(&studio, *ratio), REFERENCE)?,
            Audio::Reencode => {
                let first = mp3::encode(&studio, Encoding::cbr(Bitrate::Kbps128))?;
                let decoded = mp3::decode(first)?;
                mp3::encode(&decoded.pcm, Encoding::cbr(Bitrate::Kbps192))?
            }
            Audio::Version(song) => mp3::encode(&song.render(), REFERENCE)?,
            Audio::Format(format) => formats::encode(&studio, *format)?,
        };
        let mut bytes = match file.audio {
            Audio::Format(format) => formats::tag(audio, format, &file.fields)?,
            _ => tags::wrap(&audio, &file.fields, file.tagging)?,
        };
        let middle = bytes.len() / 2;
        match file.damage {
            Some(Damage::Truncate) => bytes.truncate(middle),
            Some(Damage::BreakFrame) => bytes[middle..].iter_mut().take(900).for_each(|b| *b = 0),
            None => {}
        }
        write_new(out, &file.path, &bytes)
    })
}

fn map(pcm: &Pcm, change: impl Fn(f32) -> f32) -> Pcm {
    let apply = |channel: &[f32]| channel.iter().map(|&s| change(s)).collect();
    Pcm {
        rate: pcm.rate,
        left: apply(&pcm.left),
        right: apply(&pcm.right),
    }
}

/// Adds 1.5 s of silence before the song and 1 s after it.
fn with_silence(pcm: &Pcm) -> Pcm {
    let rate = pcm.rate as usize;
    let pad = |channel: &[f32]| [&vec![0.0; rate * 3 / 2], channel, &vec![0.0; rate]].concat();
    Pcm {
        rate: pcm.rate,
        left: pad(&pcm.left),
        right: pad(&pcm.right),
    }
}

/// Reads the samples faster or slower. A cubic curve gives the values between them.
fn at_speed(pcm: &Pcm, ratio: f64) -> Pcm {
    let resample = |channel: &[f32]| {
        let sample = |i: isize| usize::try_from(i).ok().and_then(|i| channel.get(i));
        let sample = |i: isize| sample(i).copied().unwrap_or(0.0);
        let length = (channel.len() as f64 / ratio) as usize;
        let at = |i: usize| {
            let place = i as f64 * ratio;
            let (whole, x) = (place as isize, place.fract() as f32);
            let [a, b, c, d] = [-1, 0, 1, 2].map(|step| sample(whole + step));
            let bend = 2.0 * a - 5.0 * b + 4.0 * c - d;
            b + 0.5 * x * (c - a + x * (bend + x * (3.0 * (b - c) + d - a)))
        };
        (0..length).map(at).collect()
    };
    Pcm {
        rate: pcm.rate,
        left: resample(&pcm.left),
        right: resample(&pcm.right),
    }
}

/// Never overwrites: every path must be new.
fn write_new(out: &Path, relative: &str, bytes: &[u8]) -> Result<()> {
    let path = out.join(relative_path(relative)?);
    let failed = |e| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut file = File::create_new(&path).map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    Ok(())
}

/// Rejects manifest paths that could lead outside the output folder.
fn relative_path(path: &str) -> Result<PathBuf> {
    let path: PathBuf = path.split('/').collect();
    let inside = path.components().all(|c| matches!(c, Component::Normal(_)));
    if inside && path.components().next().is_some() {
        Ok(path)
    } else {
        Err(format!("unsafe path in manifest: {}", path.display()).into())
    }
}

/// Creates the folder, or removes the files listed by an earlier run's manifest.
fn prepare_folder(out: &Path) -> Result<()> {
    fs::create_dir_all(out)?;
    if fs::read_dir(out)?.next().is_none() {
        return Ok(());
    }
    let previous = fs::read(out.join(MANIFEST))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
        .filter(|manifest| manifest.generator == GENERATOR)
        .ok_or_else(|| {
            format!(
                "{} is not empty and was not made by this command",
                out.display()
            )
        })?;
    let paths = previous
        .files
        .iter()
        .map(|file| relative_path(&file.path))
        .collect::<Result<BTreeSet<_>>>()?;
    for path in paths {
        match fs::remove_file(out.join(path)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
