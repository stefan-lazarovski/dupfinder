//! Serves pictures to the previews, and music files to the player, a part at a time. No file stays open between parts, so
//! playing a file never blocks moving it.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use dupfinder_core::{Format, music_format, part_to_wav, to_wav};

const PART: u64 = 1024 * 1024;
/// Larger pictures get no preview.
const MAX_PICTURE: u64 = 100 * 1024 * 1024;

pub struct Part {
    pub bytes: Vec<u8>,
    pub start: u64,
    /// Size of the whole file.
    pub total: u64,
    pub kind: &'static str,
}

/// A song in a format that the window cannot play, converted to one that it can.
struct Converted {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    wav: Arc<Vec<u8>>,
}

/// Only the last song, because each takes about 10 MB per minute.
static CONVERTED: Mutex<Option<Converted>> = Mutex::new(None);

fn convert(path: &Path, file: &File, broken: bool) -> io::Result<Arc<Vec<u8>>> {
    let metadata = file.metadata()?;
    let (size, modified) = (metadata.len(), metadata.modified().ok());
    // Parts of the same song that are asked for meanwhile wait here for the result.
    let mut last = CONVERTED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(last) = &*last
        && (last.path.as_path(), last.size, last.modified) == (path, size, modified)
    {
        return Ok(last.wav.clone());
    }
    *last = None;
    let wav = if broken { part_to_wav } else { to_wav }(file);
    let wav = Arc::new(wav.map_err(io::Error::other)?);
    *last = Some(Converted {
        path: path.to_owned(),
        size,
        modified,
        wav: wav.clone(),
    });
    Ok(wav)
}

/// Reads the part that an HTTP `Range` header asks for. `None` if it starts after the end.
/// Of a `broken` file, only the music is returned.
pub fn read_part(path: &Path, range: Option<&str>, broken: bool) -> io::Result<Option<Part>> {
    let mut file = File::open(path)?;
    let range = range.unwrap_or("bytes=0-");
    let format = music_format(&file).map_err(io::Error::other)?;
    let kind = match format {
        _ if broken => return read_converted(path, &file, range, broken),
        Format::Mp3 => "audio/mpeg",
        Format::Flac => "audio/flac",
        Format::Wav => "audio/wav",
        Format::Aac => "audio/mp4",
        Format::Ogg | Format::Opus => "audio/ogg",
        Format::Wma => "audio/x-ms-wma",
        Format::AppleLossless | Format::Mp2 => return read_converted(path, &file, range, broken),
    };
    let total = file.metadata()?.len();
    let Some((start, end)) = parse(range, total) else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take((end - start).min(PART)).read_to_end(&mut bytes)?;
    Ok(Some(Part {
        bytes,
        start,
        total,
        kind,
    }))
}

fn read_converted(path: &Path, file: &File, range: &str, broken: bool) -> io::Result<Option<Part>> {
    let wav = convert(path, file, broken)?;
    let total = wav.len() as u64;
    Ok(parse(range, total).map(|(start, end)| Part {
        bytes: wav[start as usize..end.min(start + PART) as usize].to_vec(),
        start,
        total,
        kind: "audio/wav",
    }))
}

/// The type of a picture that the window can draw. `None` for others, such as HEIC and TIFF.
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    let types: [(&[u8], &str); 4] = [
        (&[0xFF, 0xD8, 0xFF], "image/jpeg"),
        (b"\x89PNG", "image/png"),
        (b"GIF8", "image/gif"),
        (b"BM", "image/bmp"),
    ];
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    let found = types.iter().find(|(start, _)| bytes.starts_with(start));
    found.map(|(_, name)| *name)
}

/// Reads a whole picture. `None` if it is too large.
pub fn read_picture(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_PICTURE {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_PICTURE).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Returns the start and the end, which is not included.
fn parse(range: &str, total: u64) -> Option<(u64, u64)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = if start.is_empty() {
        let length: u64 = end.parse().ok()?;
        (total.saturating_sub(length), total)
    } else {
        let end = match end {
            "" => total,
            end => end.parse::<u64>().ok()?.saturating_add(1).min(total),
        };
        (start.parse().ok()?, end)
    };
    (start < end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn converts_apple_lossless_in_parts() {
        let pcm = xtask::synth::Song::new(xtask::synth::Rng::new(7, 0), 0.0).render();
        let song = xtask::formats::encode(&pcm, xtask::formats::Format::Alac).unwrap();
        let path = std::env::temp_dir().join(format!("dupfinder-{}.m4a", std::process::id()));
        std::fs::write(&path, song).unwrap();
        let mut joined = Vec::new();
        loop {
            let range = format!("bytes={}-", joined.len());
            let Some(part) = read_part(&path, Some(&range), false).unwrap() else {
                break;
            };
            assert_eq!((part.start, part.kind), (joined.len() as u64, "audio/wav"));
            assert!(part.bytes.len() as u64 <= PART);
            joined.extend(part.bytes);
        }
        std::fs::remove_file(path).unwrap();
        // The converted song has the same sound, up to the silence that the encoder adds.
        let wav = xtask::formats::encode(&pcm, xtask::formats::Format::Wav(16)).unwrap();
        assert!(joined.len() >= wav.len() && joined[44..wav.len()] == wav[44..]);
    }

    #[test]
    fn parses_ranges() {
        assert_eq!(parse("bytes=0-", 10), Some((0, 10)));
        assert_eq!(parse("bytes=2-4", 10), Some((2, 5)));
        assert_eq!(parse("bytes=8-99", 10), Some((8, 10)));
        assert_eq!(parse("bytes=-3", 10), Some((7, 10)));
        for bad in [
            "bytes=10-",
            "bytes=5-4",
            "bytes=x-",
            "lines=0-",
            "bytes=",
            "",
        ] {
            assert_eq!(parse(bad, 10), None, "{bad}");
        }
        assert_eq!(parse("bytes=0-", 0), None);
    }
}
