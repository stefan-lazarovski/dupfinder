//! Picture features: a hash of what a picture looks like, and its camera details.
//!
//! For the hash, nothing is decoded. A file is split into its parts, and only parts that are known not to
//! change how the picture looks are left out of the hash. So an unknown part can hide a
//! duplicate, but never make two different pictures match.

mod exif;
mod jpeg;
mod look;
mod png;

use std::io::{self, Read, Seek, SeekFrom};

use image::ImageReader;

use exif::Exif;
pub use look::{Comparison, LOOK_VERSION, Look, LookError, look};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    /// Equal hashes mean that the pictures look the same. `None` for formats where only the
    /// whole file can be compared.
    pub hash: Option<[u8; 32]>,
    /// 0 if unknown.
    pub width: u32,
    pub height: u32,
    /// When it was taken, as in "2024-05-31 18:20:00". Some cameras add parts of a second, as in
    /// "2024-05-31 18:20:00.25".
    pub taken: Option<String>,
    /// How many camera details, captions and comments the file holds.
    pub details: u32,
}

/// Reads the contents of a picture file. The error says why it is not usable.
pub fn read(bytes: &[u8]) -> Result<Picture, &'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg::read(bytes)
    } else if bytes.starts_with(png::SIGNATURE) {
        png::read(bytes)
    } else if is_other_picture(bytes) {
        Ok(Picture::default())
    } else {
        Err("this is not a picture, or it is damaged")
    }
}

/// Reads size, date and details, but no hash. Skips the picture data, so this is quick even for
/// large files. Files that cannot be read have no details.
pub fn read_details(source: &mut (impl Read + Seek)) -> io::Result<Picture> {
    let mut start = Vec::new();
    source.seek(SeekFrom::Start(0))?;
    source.take(8).read_to_end(&mut start)?;
    let short = if start == png::SIGNATURE {
        png::without_data(source)?
    } else if start.starts_with(&[0xFF, 0xD8, 0xFF]) {
        source.seek(SeekFrom::Start(2))?;
        jpeg::without_data(source)?
    } else {
        source.seek(SeekFrom::Start(0))?;
        let reader = ImageReader::new(io::BufReader::new(source)).with_guessed_format()?;
        let (width, height) = reader.into_dimensions().unwrap_or_default();
        return Ok(Picture {
            width,
            height,
            ..Picture::default()
        });
    };
    let picture = read(&short).unwrap_or_default();
    Ok(Picture {
        hash: None,
        ..picture
    })
}

fn is_other_picture(bytes: &[u8]) -> bool {
    let at =
        |start: usize, wanted: &[u8]| bytes.get(start..).is_some_and(|b| b.starts_with(wanted));
    // GIF, BMP, TIFF, WebP and HEIC.
    [&b"GIF8"[..], b"BM", b"II*\0", b"MM\0*"]
        .iter()
        .any(|start| at(0, start))
        || (at(0, b"RIFF") && at(8, b"WEBP"))
        || at(4, b"ftyp")
}

/// Collects the parts of one picture.
struct Parts {
    hasher: blake3::Hasher,
    picture: Picture,
    maker_notes: Vec<Vec<u8>>,
}

impl Parts {
    fn new(format: &[u8]) -> Self {
        let mut parts = Self {
            hasher: blake3::Hasher::new(),
            picture: Picture::default(),
            maker_notes: Vec::new(),
        };
        parts.keep(b"format", format);
        parts
    }

    /// Adds a part that can change how the picture looks.
    fn keep(&mut self, name: &[u8], bytes: &[u8]) {
        for part in [name, bytes] {
            self.hasher.update(&(part.len() as u64).to_le_bytes());
            self.hasher.update(part);
        }
    }

    /// Counts a part that is left out of the hash.
    fn skip(&mut self) {
        self.picture.details += 1;
    }

    fn exif(&mut self, bytes: &[u8]) {
        let Some(exif) = Exif::read(bytes) else {
            // Unreadable, so it could hold anything.
            return self.keep(b"exif", bytes);
        };
        if !exif.look.is_empty() {
            self.keep(b"exif", &exif.look);
        }
        self.maker_notes.extend(exif.maker_note);
        self.picture.details += exif.details;
        self.picture.taken = self.picture.taken.take().or(exif.taken);
    }

    /// XMP mostly holds captions and keywords.
    fn xmp(&mut self, bytes: &[u8]) {
        if xmp_can_change_the_look(bytes) {
            self.keep(b"xmp", bytes);
        } else {
            self.skip();
        }
    }

    /// `rest` is what follows the picture in the file.
    fn finish(mut self, rest: &[u8]) -> Picture {
        if !rest.is_empty() {
            self.keep(b"rest", rest);
            // Phones store a second picture for HDR here, and how to use it in the maker notes.
            for note in std::mem::take(&mut self.maker_notes) {
                self.keep(b"maker note", &note);
            }
        }
        self.picture.hash = Some(self.hasher.finalize().into());
        self.picture
    }
}

fn xmp_can_change_the_look(xmp: &[u8]) -> bool {
    // HDR data, depth, attached videos, panoramas, and edits that Adobe apps apply later.
    const LOOK: [&str; 7] = [
        "hdrgm",
        "HDRGainMap",
        "GDepth",
        "GCamera",
        "GContainer",
        "GPano",
        "crs:",
    ];
    let Ok(text) = std::str::from_utf8(xmp) else {
        return true;
    };
    let other_orientation = text
        .split("tiff:Orientation")
        .skip(1)
        .filter_map(|after| after.chars().find(char::is_ascii_digit))
        .any(|orientation| orientation != '1');
    other_orientation || LOOK.iter().any(|word| text.contains(word))
}

/// Reads a big-endian number.
fn number(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |n, &b| n << 8 | usize::from(b))
}

#[cfg(test)]
mod tests;
