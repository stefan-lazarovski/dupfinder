//! Builds MP3 tags as bytes, so the audio between them stays untouched.

use lofty::ape::ApeTag;
use lofty::config::WriteOptions;
use lofty::id3::v1::Id3v1Tag;
use lofty::id3::v2::Id3v2Tag;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{Accessor, TagExt};

use crate::Result;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fields {
    pub title: String,
    pub artist: String,
    pub album: String,
}

#[derive(Clone, Copy, Default)]
pub struct Tagging {
    pub id3v2: bool,
    pub id3v1: bool,
    pub ape: bool,
    pub cover: bool,
}

/// Puts the chosen tags around untagged MP3 data.
pub fn wrap(audio: &[u8], fields: &Fields, tagging: Tagging) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if tagging.id3v2 {
        let mut tag = filled::<Id3v2Tag>(fields);
        if tagging.cover {
            tag.insert_picture(
                Picture::unchecked(cover_image())
                    .pic_type(PictureType::CoverFront)
                    .mime_type(MimeType::Bmp)
                    .build(),
            );
        }
        tag.dump_to(&mut out, WriteOptions::default())?;
    }
    out.extend_from_slice(audio);
    if tagging.ape {
        filled::<ApeTag>(fields).dump_to(&mut out, WriteOptions::default())?;
    }
    if tagging.id3v1 {
        filled::<Id3v1Tag>(fields).dump_to(&mut out, WriteOptions::default())?;
    }
    Ok(out)
}

/// Uses the concrete tag types: lofty's generic `Tag` writes fields in random order.
pub(crate) fn filled<T: Accessor + Default>(fields: &Fields) -> T {
    let mut tag = T::default();
    tag.set_title(fields.title.clone());
    tag.set_artist(fields.artist.clone());
    tag.set_album(fields.album.clone());
    tag
}

/// An uncompressed 800x800 image of about 1.9 MB.
fn cover_image() -> Vec<u8> {
    const SIDE: u32 = 800;
    let pixels = SIDE * SIDE * 3;
    let mut bmp = Vec::with_capacity(54 + pixels as usize);
    bmp.extend_from_slice(b"BM");
    for value in [54 + pixels, 0, 54, 40, SIDE, SIDE, 1 | (24 << 16), 0] {
        bmp.extend_from_slice(&value.to_le_bytes());
    }
    for value in [pixels, 2835, 2835, 0, 0] {
        bmp.extend_from_slice(&value.to_le_bytes());
    }
    for y in 0..SIDE {
        for x in 0..SIDE {
            bmp.extend_from_slice(&[(x / 4) as u8, (y / 4) as u8, ((x ^ y) & 0xFF) as u8]);
        }
    }
    bmp
}
