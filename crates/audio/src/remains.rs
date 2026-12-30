//! Looks for any music that is left in a file that could not be read as a song.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::ops::Range;

/// Larger files are never judged, because they are read into memory.
const MAX_SIZE: u64 = 500_000_000;

/// This many MPEG frames in a row are music, about a quarter of a second.
/// Data that is not music has no two in a row in the test set. Anything in between is unsure.
const MUSIC_FRAMES: usize = 10;

/// What is left of the music in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remains {
    Nothing,
    /// Seconds of music, rounded up.
    Part(u32),
    /// There may be music in it, so it should not be called broken.
    Unsure,
}

/// Searches every byte, also those in tags. Only for files that are not usable as a song.
pub fn remains(file: &File) -> io::Result<Remains> {
    Ok(read(file)?.map_or(Remains::Unsure, |bytes| search(&bytes).0))
}

/// The MPEG frames of a file with part of a song, without anything else.
pub(crate) fn music(file: &File) -> io::Result<Vec<u8>> {
    let Some(bytes) = read(file)? else {
        return Ok(Vec::new());
    };
    let parts = search(&bytes).1.into_iter();
    Ok(parts.flat_map(|part| &bytes[part]).copied().collect())
}

/// `None` if the file is too large, or changes meanwhile.
fn read(mut file: &File) -> io::Result<Option<Vec<u8>>> {
    let size = file.metadata()?.len();
    if size > MAX_SIZE {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.rewind()?;
    file.take(MAX_SIZE).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 == size).then_some(bytes))
}

/// Also returns where the music is.
fn search(bytes: &[u8]) -> (Remains, Vec<Range<usize>>) {
    let mut music = Vec::new();
    if (0..bytes.len()).any(|at| other_format(bytes, at)) {
        return (Remains::Unsure, music);
    }
    let mut seconds = 0.0;
    let mut doubtful = false;
    let mut at = 0;
    while at < bytes.len() {
        let (frames, end, length) = run(bytes, at);
        if frames >= MUSIC_FRAMES {
            seconds += length;
            music.push(at..end);
        } else if frames > 1 || free_format(bytes, at) || aac(bytes, at) {
            doubtful = true;
        }
        at = if frames > 1 { end } else { at + 1 };
    }
    let remains = match seconds {
        _ if doubtful && seconds == 0.0 => Remains::Unsure,
        0.0 => Remains::Nothing,
        _ => Remains::Part(f64::ceil(seconds) as u32),
    };
    (remains, music)
}

/// The start of a format other than MP3, or of one that can contain others.
fn other_format(bytes: &[u8], at: usize) -> bool {
    let rest = &bytes[at..];
    let has = |offset: usize, id: &[u8]| rest.get(offset..).is_some_and(|r| r.starts_with(id));
    let anywhere = match rest[0] {
        b'f' => has(0, b"fLaC") || has(0, b"ftyp"),
        b'O' => has(0, b"OggS"),
        b'R' if has(0, b"RIFF") || has(0, b"RF64") => has(8, b"WAVE"),
        b'R' => has(0, b"Rar!\x1A\x07"),
        b'F' => has(0, b"FORM") && has(8, b"AIF"),
        b'w' => has(0, b"wvPK"),
        b'P' => has(0, b"PK\x03\x04"),
        b'c' => has(0, b"caff\0\x01"),
        b'D' => has(0, b"DSD ") && has(28, b"fmt "),
        0x30 => has(0, &[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11]),
        0x1A => has(0, &[0x1A, 0x45, 0xDF, 0xA3]),
        _ => false,
    };
    // These names are too short to look for them everywhere.
    const AT_THE_START: [&[u8]; 14] = [
        b"MAC ",
        b"TTA1",
        b"MPCK",
        b"MP+",
        b"MThd",
        b"#!AMR",
        b".RMF",
        b"ADIF",
        b"FLV\x01",
        b"7z\xBC\xAF\x27\x1C",
        &[0x0B, 0x77],
        &[0, 0, 1, 0xBA],
        &[0x7F, 0xFE, 0x80, 0x01],
        &[0x1F, 0x8B],
    ];
    anywhere || at == 0 && AT_THE_START.iter().any(|id| has(0, id))
}

struct Frame {
    /// Version, layer and sample rate, which stay the same in a song.
    kind: (u8, u8, u8),
    size: usize,
    seconds: f64,
}

/// Reads an MPEG audio frame header (MP1, MP2 or MP3).
fn frame(bytes: &[u8], at: usize) -> Option<Frame> {
    const RATES: [u32; 3] = [44_100, 48_000, 32_000];
    const LAYER_1: [u32; 14] = [
        32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
    ];
    const LAYER_2: [u32; 14] = [
        32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
    ];
    const LAYER_3: [u32; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const LOW_LAYER_1: [u32; 14] = [
        32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
    ];
    const LOW: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

    let &[0xFF, second, third, _] = bytes.get(at..)?.first_chunk()? else {
        return None;
    };
    let (version, layer) = (second >> 3 & 3, second >> 1 & 3);
    if second & 0xE0 != 0xE0 || version == 1 || layer == 0 {
        return None;
    }
    let full = version == 3;
    let bitrates = match (layer, full) {
        (3, true) => LAYER_1,
        (2, true) => LAYER_2,
        (1, true) => LAYER_3,
        (3, false) => LOW_LAYER_1,
        _ => LOW,
    };
    let bitrate = bitrates.get(usize::from(third >> 4).checked_sub(1)?)? * 1000;
    let rate_index = third >> 2 & 3;
    let rate = RATES.get(usize::from(rate_index))? >> [2, 0, 1, 0][usize::from(version)];
    let samples = match (layer, full) {
        (3, _) => 384,
        (1, false) => 576,
        _ => 1152,
    };
    let padding = u32::from(third >> 1 & 1);
    let size = if layer == 3 {
        (12 * bitrate / rate + padding) * 4
    } else {
        samples / 8 * bitrate / rate + padding
    };
    Some(Frame {
        kind: (version, layer, rate_index),
        size: size as usize,
        seconds: f64::from(samples) / f64::from(rate),
    })
}

/// Counts the frames that follow each other from here. Also returns where they end, and how long
/// they play. A frame that is cut off at the end counts too.
fn run(bytes: &[u8], start: usize) -> (usize, usize, f64) {
    let (mut frames, mut at, mut seconds) = (0, start, 0.0);
    let mut kind = None;
    while let Some(frame) = frame(bytes, at)
        && *kind.get_or_insert(frame.kind) == frame.kind
    {
        frames += 1;
        seconds += frame.seconds;
        at += frame.size;
    }
    (frames, at.min(bytes.len()), seconds)
}

/// Rare MP3 files do not state their bitrate. Their frames are all equally far apart.
fn free_format(bytes: &[u8], at: usize) -> bool {
    const LONGEST: usize = 6000;
    let header = |at: usize| -> Option<[u8; 3]> {
        let &[0xFF, second, third] = bytes.get(at..)?.first_chunk()? else {
            return None;
        };
        let valid = second & 0xE0 == 0xE0
            && second >> 3 & 3 != 1
            && second >> 1 & 3 != 0
            && third >> 4 == 0
            && third >> 2 & 3 != 3;
        // Without the padding bit, which can change.
        valid.then_some([0xFF, second, third & 0xFD])
    };
    let Some(first) = header(at) else {
        return false;
    };
    (24..LONGEST).any(|gap| {
        let follows = |at: usize| (at - 4..=at + 4).any(|at| header(at) == Some(first));
        header(at + gap) == Some(first) && follows(at + 2 * gap) && follows(at + 3 * gap)
    })
}

/// Three AAC frames in a row, as in `.aac` files and radio recordings.
fn aac(bytes: &[u8], start: usize) -> bool {
    let mut at = start;
    let mut kind = None;
    (0..3).all(|_| {
        let Some(&[0xFF, second, third, fourth, fifth, sixth]) =
            bytes.get(at..).and_then(|rest| rest.first_chunk())
        else {
            return false;
        };
        let size =
            usize::from(fourth & 3) << 11 | usize::from(fifth) << 3 | usize::from(sixth >> 5);
        at += size;
        second & 0xF6 == 0xF0
            && size > 7
            && *kind.get_or_insert((second, third & 0xFC)) == (second, third & 0xFC)
    })
}

#[cfg(test)]
mod tests {
    use xtask::formats::Format as Made;
    use xtask::synth::{Pcm, Rng};

    use super::*;

    fn search(bytes: &[u8]) -> Remains {
        super::search(bytes).0
    }

    fn pcm(seconds: usize) -> Pcm {
        let mut rng = Rng::new(8, 0);
        let mut channel = || {
            let samples = 0..seconds * 44_100;
            samples.map(|_| rng.between(-0.5, 0.5) as f32).collect()
        };
        Pcm {
            rate: 44_100,
            left: channel(),
            right: channel(),
        }
    }

    fn mp3() -> Vec<u8> {
        let encoding = xtask::mp3::Encoding::cbr(xtask::mp3::Bitrate::Kbps128);
        xtask::mp3::encode(&pcm(3), encoding).unwrap()
    }

    fn random(seed: u64, size: usize) -> Vec<u8> {
        let mut rng = Rng::new(seed, 0);
        (0..size).map(|_| rng.bits() as u8).collect()
    }

    /// The tag claims to be 50 kB long, as if the download stopped early.
    fn cut_tag() -> Vec<u8> {
        [&b"ID3\x03\0\0\0\x03\x07\x03"[..], &random(1, 22_000)].concat()
    }

    #[test]
    fn data_without_music_is_nothing() {
        let page = b"<!DOCTYPE html>\r\n<html><body>File not found: \xD0\xB0\xFF\xFE</body>";
        for bytes in [
            &[][..],
            b"x",
            &page.repeat(500),
            &b"\n".repeat(126_000),
            &[0; 300_000],
            &[0xFF; 300_000],
            &cut_tag(),
        ] {
            assert_eq!(search(bytes), Remains::Nothing);
        }
        // A few random files may be unsure, but none has music.
        let found = (0..20).map(|seed| search(&random(seed, 500_000)));
        let found: Vec<_> = found.collect();
        let nothing = found.iter().filter(|&&f| f == Remains::Nothing).count();
        assert!(nothing >= 18, "{found:?}");
        assert!(!found.iter().any(|f| matches!(f, Remains::Part(_))));
    }

    #[test]
    fn music_is_found_anywhere() {
        let song = mp3();
        let part = |bytes: &[u8]| match search(bytes) {
            Remains::Part(seconds) => seconds,
            other => panic!("{other:?}"),
        };
        assert!((3..=4).contains(&part(&song)));
        assert_eq!(part(&song[..song.len() / 3]), 2);
        let junk = random(3, 100_000);
        assert!((3..=4).contains(&part(&[&junk[..], &song, &[0; 900_000]].concat())));
        // Even if the size of the tag is wrong, and includes the whole song.
        assert!((3..=4).contains(&part(&[&cut_tag()[..10], &song].concat())));
        // A few frames are not enough to be sure.
        assert_eq!(search(&song[..417 * 4]), Remains::Unsure);
    }

    #[test]
    fn other_formats_are_never_nothing() {
        let mut formats = vec![Made::Flac(16), Made::Wav(16), Made::Ogg];
        if cfg!(windows) {
            formats.extend([Made::Aac, Made::Alac]);
        }
        for format in formats {
            let song = xtask::formats::encode(&pcm(2), format).unwrap();
            assert_eq!(search(&song), Remains::Unsure, "{format:?}");
            assert_eq!(search(&song[..song.len() / 2]), Remains::Unsure);
            let hidden = [&[0; 5000], &song[..]].concat();
            assert_eq!(search(&hidden), Remains::Unsure);
        }
        // MP2 without anything around it.
        let mut frame = vec![0xFF, 0xFD, 0x80, 0x04];
        frame.resize(417, 0x55);
        assert_eq!(search(&frame.repeat(100)), Remains::Part(3));
        // MP3 that does not state its bitrate.
        let mut free = vec![0xFF, 0xFB, 0x00, 0x04];
        free.resize(500, 0x55);
        assert_eq!(search(&free.repeat(10)), Remains::Unsure);
        // AAC as in radio recordings: frames of 256 bytes.
        let mut aac = vec![0xFF, 0xF1, 0x50, 0x80, 0x20, 0x1F, 0xFC];
        aac.resize(256, 0x55);
        assert_eq!(search(&aac.repeat(10)), Remains::Unsure);
    }
}
