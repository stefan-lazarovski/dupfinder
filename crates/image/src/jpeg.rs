//! Splits a JPEG into its segments.

use std::io::{self, Read};

use crate::{Parts, Picture, number};

const DAMAGED: &str = "the picture is damaged or cut off";

pub fn read(bytes: &[u8]) -> Result<Picture, &'static str> {
    let mut parts = Parts::new(b"jpeg");
    let mut at = 2;
    let mut has_scan = false;
    loop {
        // Any number of FF bytes can come before a marker.
        if bytes.get(at) != Some(&0xFF) {
            return Err(DAMAGED);
        }
        while bytes.get(at) == Some(&0xFF) {
            at += 1;
        }
        let marker = *bytes.get(at).ok_or(DAMAGED)?;
        at += 1;
        match marker {
            0xD9 => break,
            // These have no contents.
            0x01 | 0xD0..=0xD7 => {
                parts.keep(&[marker], &[]);
                continue;
            }
            0x00 | 0xD8 => return Err(DAMAGED),
            _ => {}
        }
        let length = number(bytes.get(at..at + 2).ok_or(DAMAGED)?);
        let segment = bytes.get(at + 2..at + length).ok_or(DAMAGED)?;
        at += length;
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let size = segment.get(1..5).ok_or(DAMAGED)?;
            parts.picture.height = number(&size[..2]) as u32;
            parts.picture.width = number(&size[2..]) as u32;
        }
        add_segment(&mut parts, marker, segment);
        if marker == 0xDA {
            let end = scan_end(bytes, at).ok_or(DAMAGED)?;
            parts.keep(b"scan", &bytes[at..end]);
            at = end;
            has_scan = true;
        }
    }
    if !has_scan || parts.picture.width == 0 {
        return Err(DAMAGED);
    }
    Ok(parts.finish(&bytes[at..]))
}

/// Copies a JPEG up to its picture data, and ends it there. `source` is after the first marker.
pub fn without_data(source: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut short = vec![0xFF, 0xD8];
    loop {
        let mut head = [0; 4];
        source.read_exact(&mut head)?;
        short.extend(head);
        let length = number(&head[2..]).saturating_sub(2) as u64;
        source.take(length).read_to_end(&mut short)?;
        if head[0] != 0xFF || head[1] == 0xDA {
            short.extend([0xFF, 0xD9]);
            return Ok(short);
        }
    }
}

fn add_segment(parts: &mut Parts, marker: u8, segment: &[u8]) {
    match marker {
        0xE1 => {
            if let Some(exif) = segment.strip_prefix(b"Exif\0\0") {
                return parts.exif(exif);
            }
            if let Some(xmp) = segment.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0") {
                return parts.xmp(xmp);
            }
        }
        // Captions and keywords, as Photoshop stores them.
        0xED if segment.starts_with(b"Photoshop 3.0\0") => return parts.skip(),
        // A small preview.
        0xE0 if segment.starts_with(b"JFXX\0") => return,
        // A comment.
        0xFE => return parts.skip(),
        _ => {}
    }
    parts.keep(&[marker], segment);
}

/// Finds the marker after the picture data. Inside the data, FF is followed by 0 or by a
/// restart marker.
fn scan_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut at = start;
    loop {
        at += bytes.get(at..)?.iter().position(|&b| b == 0xFF)?;
        match bytes.get(at + 1)? {
            0x00 | 0xD0..=0xD7 => at += 2,
            0xFF => at += 1,
            _ => return Some(at),
        }
    }
}
