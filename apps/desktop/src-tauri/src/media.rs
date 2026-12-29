//! Serves pictures to the previews, and music files to the player, a part at a time. No file stays open between parts, so
//! playing a file never blocks moving it.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const PART: u64 = 1024 * 1024;
/// Larger pictures get no preview.
const MAX_PICTURE: u64 = 100 * 1024 * 1024;

pub struct Part {
    pub bytes: Vec<u8>,
    pub start: u64,
    /// Size of the whole file.
    pub total: u64,
}

/// Reads the part that an HTTP `Range` header asks for. `None` if it starts after the end.
pub fn read_part(path: &Path, range: Option<&str>) -> io::Result<Option<Part>> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let Some((start, end)) = parse(range.unwrap_or("bytes=0-"), total) else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take((end - start).min(PART)).read_to_end(&mut bytes)?;
    Ok(Some(Part {
        bytes,
        start,
        total,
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
