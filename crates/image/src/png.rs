//! Splits a PNG into its chunks.

use std::io::{self, Read, Seek, SeekFrom};

use crate::{Parts, Picture, number};

pub const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1A\n";
const DAMAGED: &str = "the picture is damaged or cut off";

pub fn read(bytes: &[u8]) -> Result<Picture, &'static str> {
    let mut parts = Parts::new(b"png");
    let mut at = SIGNATURE.len();
    let mut has_data = false;
    loop {
        let length = number(bytes.get(at..at + 4).ok_or(DAMAGED)?);
        let name = bytes.get(at + 4..at + 8).ok_or(DAMAGED)?;
        let chunk = bytes.get(at + 8..at + 8 + length).ok_or(DAMAGED)?;
        // A checksum follows.
        at += length + 12;
        match name {
            b"IHDR" => {
                parts.picture.width = number(chunk.get(..4).ok_or(DAMAGED)?) as u32;
                parts.picture.height = number(chunk.get(4..8).ok_or(DAMAGED)?) as u32;
            }
            b"IDAT" => has_data = true,
            b"IEND" => break,
            _ => {}
        }
        add_chunk(&mut parts, name, chunk);
    }
    if !has_data || parts.picture.width == 0 {
        return Err(DAMAGED);
    }
    Ok(parts.finish(bytes.get(at..).ok_or(DAMAGED)?))
}

/// Larger chunks are not worth reading for the details.
const MAX_DETAILS: usize = 16 * 1024 * 1024;

/// Copies a PNG with empty picture data. `source` is after the signature.
pub fn without_data(source: &mut (impl Read + Seek)) -> io::Result<Vec<u8>> {
    let mut short = SIGNATURE.to_vec();
    loop {
        let mut head = [0; 8];
        source.read_exact(&mut head)?;
        let length = number(&head[..4]);
        if &head[4..] == b"IDAT" || length > MAX_DETAILS {
            short.extend([&[0; 4], &head[4..], &[0; 4]].concat());
            source.seek(SeekFrom::Current(length as i64 + 4))?;
            continue;
        }
        short.extend(head);
        source.take(length as u64 + 4).read_to_end(&mut short)?;
        if &head[4..] == b"IEND" {
            return Ok(short);
        }
    }
}

fn add_chunk(parts: &mut Parts, name: &[u8], chunk: &[u8]) {
    match name {
        b"eXIf" => parts.exif(chunk),
        b"tIME" => parts.skip(),
        // The two zeros mean that the text is not compressed.
        b"iTXt" if chunk.starts_with(b"XML:com.adobe.xmp\0\0\0") => parts.xmp(chunk),
        // Some old programs hide colour profiles and XMP in texts.
        b"tEXt" | b"zTXt" | b"iTXt"
            if !chunk.starts_with(b"Raw profile type") && !chunk.starts_with(b"XML:") =>
        {
            parts.skip();
        }
        _ => parts.keep(name, chunk),
    }
}
