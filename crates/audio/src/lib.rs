//! MP3 features: a hash of the audio data, fingerprints, and their comparison.

mod compare;
mod fingerprint;
mod notes;

use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};

use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatReader;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::default::formats::MpaReader;

pub use compare::{Comparison, MAX_WINDOW_ERROR, compare};
pub use fingerprint::{FINGERPRINT_VERSION, ITEM_SECS, fingerprint, fingerprint_and_notes};
pub use notes::{NOTES_VERSION, NoteComparison, Notes, compare_notes, notes};

#[derive(Debug)]
pub enum AudioError {
    Io(io::Error),
    /// The file holds no usable MP3 audio.
    Invalid(&'static str),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for AudioError {}

impl From<io::Error> for AudioError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Hashes the MP3 frames, leaving out tags and the Xing/Info/VBRI header frame.
///
/// Equal hashes mean that every complete audio frame is the same, in the same order.
pub fn audio_hash(file: &File) -> Result<[u8; 32], AudioError> {
    let (start, end) = audio_range(file)?;
    let mut reader = frames_between(file, start, end)?;

    let mut hasher = blake3::Hasher::new();
    let mut frame_bytes = 0;
    while let Some(packet) = reader.next_packet().map_err(convert)? {
        hasher.update(&packet.data);
        frame_bytes += packet.data.len() as u64;
    }
    // Random data contains a few byte sequences that look like frames.
    if frame_bytes < (end - start) / 2 {
        return Err(AudioError::Invalid("most of the file is not MP3 audio"));
    }
    if frame_bytes == 0 {
        return Err(AudioError::Invalid("no MP3 audio found"));
    }
    Ok(hasher.finalize().into())
}

/// Reads the MP3 frames of a file, without its tags.
fn open_frames(file: &File) -> Result<MpaReader<'_>, AudioError> {
    let (start, end) = audio_range(file)?;
    frames_between(file, start, end)
}

fn frames_between(file: &File, start: u64, end: u64) -> Result<MpaReader<'_>, AudioError> {
    let window = Window {
        file,
        start,
        len: end - start,
        pos: 0,
    };
    let stream = MediaSourceStream::new(Box::new(window), Default::default());
    MpaReader::try_new(stream, Default::default()).map_err(convert)
}

fn convert(error: SymphoniaError) -> AudioError {
    match error {
        SymphoniaError::IoError(e) if e.kind() != ErrorKind::UnexpectedEof => AudioError::Io(e),
        _ => AudioError::Invalid("no MP3 audio found"),
    }
}

/// Finds where the audio starts and ends by skipping tags.
///
/// The demuxer searches for frames byte by byte, so without this it could mistake
/// part of a cover image for audio.
fn audio_range(file: &File) -> io::Result<(u64, u64)> {
    let mut start = 0;
    let mut end = file.metadata()?.len();
    while let Some(size) = leading_tag(file, start, end)? {
        start += size;
    }
    while let Some(size) = trailing_tag(file, start, end)? {
        end -= size;
    }
    Ok((start, end))
}

/// Size of the ID3v2 tag at `start`, if there is one.
fn leading_tag(file: &File, start: u64, end: u64) -> io::Result<Option<u64>> {
    let Some(header) = read_at::<10>(file, start, end)? else {
        return Ok(None);
    };
    if &header[..3] != b"ID3" || header[6..].iter().any(|b| b & 0x80 != 0) {
        return Ok(None);
    }
    let size = header[6..]
        .iter()
        .fold(0, |size, &b| size << 7 | u64::from(b));
    let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
    Ok(fits(10 + size + footer, start, end))
}

/// Size of the ID3v1, APE or Lyrics3v2 tag that ends at `end`, if there is one.
fn trailing_tag(file: &File, start: u64, end: u64) -> io::Result<Option<u64>> {
    if let Some(tag) = read_before::<3>(file, start, end, 128)?
        && &tag == b"TAG"
    {
        return Ok(Some(128));
    }
    if let Some(footer) = read_before::<32>(file, start, end, 32)?
        && &footer[..8] == b"APETAGEX"
    {
        let field = |at: usize| {
            footer[at..at + 4]
                .iter()
                .rev()
                .fold(0, |n, &b| n << 8 | u64::from(b))
        };
        // The stored size includes the footer but not the optional header.
        let header = if field(20) & 0x8000_0000 != 0 { 32 } else { 0 };
        return Ok(fits(field(12).max(32) + header, start, end));
    }
    if let Some(footer) = read_before::<15>(file, start, end, 15)?
        && &footer[6..] == b"LYRICS200"
        && footer[..6].iter().all(u8::is_ascii_digit)
    {
        let size = footer[..6]
            .iter()
            .fold(0, |n, b| n * 10 + u64::from(b - b'0'));
        return Ok(fits(size + 15, start, end));
    }
    Ok(None)
}

/// Ignores a tag that claims to be larger than the space it is in.
fn fits(size: u64, start: u64, end: u64) -> Option<u64> {
    (size <= end - start).then_some(size)
}

fn read_before<const N: usize>(
    file: &File,
    start: u64,
    end: u64,
    distance: u64,
) -> io::Result<Option<[u8; N]>> {
    match end.checked_sub(distance) {
        Some(at) if at >= start => read_at(file, at, end),
        _ => Ok(None),
    }
}

fn read_at<const N: usize>(mut file: &File, at: u64, end: u64) -> io::Result<Option<[u8; N]>> {
    if at + N as u64 > end {
        return Ok(None);
    }
    let mut bytes = [0; N];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

/// Part of a file, presented as if it were a whole one.
struct Window<'a> {
    file: &'a File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Read for Window<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.len.saturating_sub(self.pos).min(buf.len() as u64) as usize;
        self.file.seek(SeekFrom::Start(self.start + self.pos))?;
        let read = self.file.read(&mut buf[..left])?;
        self.pos += read as u64;
        Ok(read)
    }
}

impl Seek for Window<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        };
        self.pos = target.ok_or(ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

impl MediaSource for Window<'_> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};

    use xtask::synth::{Pcm, Rng};

    use super::*;

    fn hash(bytes: &[u8]) -> Result<[u8; 32], AudioError> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "dupfinder-audio-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        File::create_new(&path).unwrap().write_all(bytes).unwrap();
        let result = audio_hash(&File::open(&path).unwrap());
        std::fs::remove_file(path).unwrap();
        result
    }

    /// Two seconds of noise as an MP3 with an info frame.
    fn mp3(seed: u64) -> Vec<u8> {
        let mut rng = Rng::new(seed, 0);
        let left: Vec<f32> = (0..88_200).map(|_| rng.between(-0.5, 0.5) as f32).collect();
        let pcm = Pcm {
            rate: 44_100,
            right: left.clone(),
            left,
        };
        let encoding = xtask::mp3::Encoding::cbr(xtask::mp3::Bitrate::Kbps128);
        xtask::mp3::encode(&pcm, encoding).unwrap()
    }

    fn id3v2(body: &[u8]) -> Vec<u8> {
        let size = [21, 14, 7, 0].map(|shift| (body.len() >> shift & 0x7F) as u8);
        [b"ID3\x04\0\0", &size[..], body].concat()
    }

    fn ape(body: &[u8]) -> Vec<u8> {
        let block = |flags: u32| {
            let mut block = b"APETAGEX\xD0\x07\0\0".to_vec();
            block.extend((body.len() as u32 + 32).to_le_bytes());
            block.extend(1u32.to_le_bytes());
            block.extend(flags.to_le_bytes());
            block.extend([0; 8]);
            block
        };
        [&block(0xA000_0000)[..], body, &block(0x8000_0000)].concat()
    }

    #[test]
    fn ignores_tags_even_if_they_contain_mp3_frames() {
        let audio = mp3(1);
        let expected = hash(&audio).unwrap();
        // The worst possible cover image: real MP3 frames.
        let decoy = mp3(2);
        let id3v1 = [&b"TAG"[..], &[b'x'; 125]].concat();
        let lyrics = b"LYRICSBEGININD0000200000021LYRICS200";
        for (before, after) in [
            (id3v2(&decoy), vec![]),
            ([id3v2(&decoy), id3v2(b"second")].concat(), vec![]),
            (vec![], ape(&decoy)),
            (vec![], id3v1.clone()),
            (id3v2(b"x"), [ape(&decoy), id3v1.clone()].concat()),
            (vec![], [&lyrics[..], &id3v1].concat()),
        ] {
            let tagged = [&before[..], &audio, &after].concat();
            assert_eq!(hash(&tagged).unwrap(), expected);
        }
    }

    #[test]
    fn ignores_the_info_frame() {
        let audio = mp3(1);
        // 128 kbps at 44.1 kHz: the info frame is 417 bytes long.
        assert_eq!(audio[417], 0xFF);
        assert_eq!(hash(&audio).unwrap(), hash(&audio[417..]).unwrap());
    }

    #[test]
    fn any_audio_change_changes_the_hash() {
        let audio = mp3(1);
        let expected = hash(&audio).unwrap();
        let mut flipped = audio.clone();
        flipped[audio.len() / 2] ^= 1;
        assert_ne!(hash(&flipped).ok(), Some(expected));
        assert_ne!(hash(&audio[..audio.len() - 1000]).unwrap(), expected);
        assert_ne!(hash(&mp3(2)).unwrap(), expected);
    }

    #[test]
    fn rejects_files_without_audio() {
        let mut rng = Rng::new(3, 0);
        let random: Vec<u8> = (0..50_000).flat_map(|_| rng.bits().to_le_bytes()).collect();
        let huge_tag = b"ID3\x04\0\0\x7F\x7F\x7F\x7F";
        for bytes in [
            &[][..],
            b"x",
            &[0; 5000],
            &random,
            &id3v2(b"only a tag"),
            huge_tag,
        ] {
            assert!(matches!(hash(bytes), Err(AudioError::Invalid(_))));
        }
    }
}
