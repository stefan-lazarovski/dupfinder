//! Features of music files: a hash of the audio data, fingerprints, and their comparison.

mod compare;
mod fingerprint;
mod format;
mod notes;
mod remains;

use format::Container;
use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};

use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatReader;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::default::formats::MpaReader;

pub use compare::{Comparison, MAX_WINDOW_ERROR, compare};
pub use fingerprint::{FINGERPRINT_VERSION, ITEM_SECS, fingerprint, fingerprint_and_notes};
pub use format::{Format, format, part_to_wav, to_wav};
pub use notes::{NOTES_VERSION, NoteComparison, Notes, compare_notes, notes};
pub use remains::{Remains, remains};

#[derive(Debug)]
pub enum AudioError {
    Io(io::Error),
    /// The file holds no usable audio.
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

/// Hashes the audio data without the tags.
///
/// Equal hashes mean that every complete audio frame is the same, in the same order. For formats
/// that keep every sample, they mean that the samples are the same, also in different formats.
/// Files that cannot be decoded here get a hash of the whole file.
pub fn audio_hash(file: &File) -> Result<[u8; 32], AudioError> {
    match format::container(file)? {
        Container::Mpeg => mp3_hash(file),
        container => format::hash(file, container),
    }
}

/// Hashes the MP3 frames, leaving out tags and the Xing/Info/VBRI header frame.
fn mp3_hash(file: &File) -> Result<[u8; 32], AudioError> {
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
        return Err(AudioError::Invalid("most of the file is not audio"));
    }
    if frame_bytes == 0 {
        return Err(AudioError::Invalid("no audio found"));
    }
    Ok(hasher.finalize().into())
}

/// Opens the audio of a file, without its tags.
fn open(file: &File) -> Result<Box<dyn FormatReader + '_>, AudioError> {
    match format::container(file)? {
        Container::Mpeg => {
            let (start, end) = audio_range(file)?;
            Ok(Box::new(frames_between(file, start, end)?))
        }
        container => format::open(file, container)?.ok_or(format::UNSUPPORTED),
    }
}

fn frames_between(file: &File, start: u64, end: u64) -> Result<MpaReader<'_>, AudioError> {
    MpaReader::try_new(stream(file, start, end), Default::default()).map_err(convert)
}

fn stream(file: &File, start: u64, end: u64) -> MediaSourceStream<'_> {
    let window = Window {
        file,
        start,
        len: end - start,
        pos: 0,
    };
    MediaSourceStream::new(Box::new(window), Default::default())
}

fn convert(error: SymphoniaError) -> AudioError {
    match error {
        SymphoniaError::IoError(e) if e.kind() != ErrorKind::UnexpectedEof => AudioError::Io(e),
        _ => AudioError::Invalid("no audio found"),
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

    use xtask::formats::Format as Made;
    use xtask::synth::{Pcm, Rng};

    use super::*;

    fn hash(bytes: &[u8]) -> Result<[u8; 32], AudioError> {
        with_file(bytes, audio_hash)
    }

    fn with_file<T>(bytes: &[u8], read: impl Fn(&File) -> T) -> T {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "dupfinder-audio-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        File::create_new(&path).unwrap().write_all(bytes).unwrap();
        let result = read(&File::open(&path).unwrap());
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

    /// Some programs write "0 frames" into the info frame, although a whole song follows.
    #[test]
    fn songs_that_claim_to_have_no_frames_are_decoded() {
        // Long enough for a fingerprint.
        let mut song = noise(44_100);
        song.left = song.left.repeat(3);
        song.right = song.right.repeat(3);
        for mono in [false, true] {
            let mut encoding = xtask::mp3::Encoding::cbr(xtask::mp3::Bitrate::Kbps128);
            encoding.mono = mono;
            let right = xtask::mp3::encode(&song, encoding).unwrap();
            let wrong = xtask::mp3::claim_no_frames(right.clone()).unwrap();
            assert!(wrong != right);
            assert_eq!(hash(&wrong).unwrap(), hash(&right).unwrap());
            let lengths = [right, wrong].map(|bytes| with_file(&bytes, fingerprint).unwrap().len());
            // Nothing is cut off at the ends now.
            assert!(lengths[1].abs_diff(lengths[0]) <= 1, "{lengths:?}");
        }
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

    /// Two seconds of noise. The length suits Apple Lossless, which works in blocks of 4096.
    fn noise(rate: u32) -> Pcm {
        let mut rng = Rng::new(4, 0);
        let mut channel = || (0..81_920).map(|_| rng.between(-0.5, 0.5) as f32).collect();
        Pcm {
            rate,
            left: channel(),
            right: channel(),
        }
    }

    fn encoded(pcm: &Pcm, format: Made) -> Vec<u8> {
        xtask::formats::encode(pcm, format).unwrap()
    }

    #[test]
    fn exact_formats_with_the_same_sound_have_the_same_hash() {
        let pcm = noise(44_100);
        let sound = |pcm: &Pcm, format| hash(&encoded(pcm, format)).unwrap();
        let expected = sound(&pcm, Made::Flac(16));
        assert_eq!(sound(&pcm, Made::Wav(16)), expected);
        assert_eq!(
            sound(&pcm, Made::Wav(24)),
            sound(&pcm, Made::Flac(24)),
            "24 bits"
        );
        if cfg!(windows) {
            assert_eq!(sound(&pcm, Made::Alac), expected);
        }

        assert_ne!(sound(&pcm, Made::Flac(24)), expected, "other depth");
        assert_ne!(
            sound(&noise(48_000), Made::Flac(16)),
            expected,
            "other rate"
        );
        let mut changed = pcm.clone();
        changed.right[50_000] += 1.0 / 32_767.0;
        assert_ne!(sound(&changed, Made::Flac(16)), expected, "one sample");
        assert_ne!(sound(&changed, Made::Wav(16)), expected, "one sample");
        let mut longer = pcm.clone();
        longer.left.push(0.0);
        longer.right.push(0.0);
        assert_ne!(sound(&longer, Made::Flac(16)), expected, "longer");
    }

    #[test]
    fn converts_to_wav_for_players() {
        let pcm = noise(44_100);
        let wav = encoded(&pcm, Made::Wav(16));
        assert!(with_file(&encoded(&pcm, Made::Flac(16)), to_wav).unwrap() == wav);
        if cfg!(windows) {
            assert!(with_file(&encoded(&pcm, Made::Alac), to_wav).unwrap() == wav);
        }
        assert!(with_file(b"not music", to_wav).is_err());
    }

    #[test]
    fn plays_only_the_music_of_a_broken_song() {
        let song = mp3(1);
        let whole = with_file(&song, part_to_wav).unwrap();
        // Two seconds in 16 bits stereo.
        assert!(whole.len().abs_diff(44 + 2 * 44_100 * 4) < 20_000);
        let zeros = [0; 100_000];
        let (first, second) = song.split_at(417 * 30);
        let broken = [&zeros[..], first, &zeros, second, &zeros].concat();
        let part = with_file(&broken, part_to_wav).unwrap();
        // LAME says how much silence to cut off, which only works if nothing is missing.
        assert!(
            part.len().abs_diff(whole.len()) < 30_000,
            "{} {}",
            part.len(),
            whole.len()
        );
        let loud = |wav: &[u8]| wav[44..20_000].iter().any(|&byte| byte != 0);
        assert!(loud(&part));
        let unknown = xtask::mp3::claim_no_frames(song).unwrap();
        assert!(with_file(&unknown, part_to_wav).unwrap().len() >= whole.len());
        for nothing in [&b"not music"[..], &zeros, &[]] {
            assert!(with_file(nothing, part_to_wav).is_err());
        }
    }

    #[test]
    fn mp2_is_told_apart_from_mp3() {
        // Silent frames: 256 kbit/s, 44100 Hz, stereo.
        let mut frame = vec![0xFF, 0xFD, 0xC0, 0x04];
        frame.resize(835, 0);
        let song = [id3v2(b"x"), frame.repeat(100)].concat();
        assert_eq!(with_file(&song, format).unwrap(), Format::Mp2);
        let wav = with_file(&song, to_wav).unwrap();
        assert_eq!(wav.len(), 44 + 100 * 1152 * 4);
        let mp3 = mp3(1);
        assert_eq!(with_file(&mp3, format).unwrap(), Format::Mp3);
        assert!(with_file(&mp3, to_wav).is_ok());
    }

    fn formats() -> Vec<(Made, Format)> {
        let mut formats = vec![
            (Made::Flac(16), Format::Flac),
            (Made::Wav(16), Format::Wav),
            (Made::Ogg, Format::Ogg),
        ];
        if cfg!(windows) {
            formats.push((Made::Aac, Format::Aac));
            formats.push((Made::Alac, Format::AppleLossless));
        }
        formats
    }

    #[test]
    fn tags_do_not_change_the_hash_of_any_format() {
        let pcm = noise(44_100);
        let mut other = pcm.clone();
        other.left[40_000..50_000].fill(0.0);
        let fields = |title: &str| xtask::tags::Fields {
            title: title.into(),
            artist: "Someone".into(),
            album: "Else".into(),
        };
        for (made, expected) in formats() {
            let plain = encoded(&pcm, made);
            let hashed = hash(&plain).unwrap();
            for title in ["A", "A much longer title, so that everything moves"] {
                let tagged = xtask::formats::tag(plain.clone(), made, &fields(title)).unwrap();
                assert!(tagged != plain);
                assert_eq!(hash(&tagged).unwrap(), hashed, "{made:?}");
                assert_eq!(with_file(&tagged, format).unwrap(), expected);
            }
            assert_ne!(hash(&encoded(&other, made)).unwrap(), hashed, "{made:?}");
        }
        let flac = encoded(&pcm, Made::Flac(16));
        let tagged = [id3v2(&mp3(1)), flac.clone()].concat();
        assert_eq!(hash(&tagged).unwrap(), hash(&flac).unwrap());
        assert_eq!(with_file(&mp3(1), format).unwrap(), Format::Mp3);
    }

    #[test]
    fn damaged_exact_files_have_no_hash() {
        let pcm = noise(44_100);
        for made in [Made::Flac(16), Made::Wav(16)] {
            let bytes = encoded(&pcm, made);
            for end in [30, 60, bytes.len() / 2, bytes.len() - 3] {
                let result = hash(&bytes[..end]);
                assert!(
                    matches!(result, Err(AudioError::Invalid(_))),
                    "{made:?} {end}"
                );
            }
        }
        let mut flac = encoded(&pcm, Made::Flac(16));
        let middle = flac.len() / 2;
        flac[middle] ^= 1;
        assert!(matches!(hash(&flac), Err(AudioError::Invalid(_))));
    }

    /// They are only compared as whole files, and have no fingerprint.
    #[test]
    fn unsupported_files_only_have_exact_copies() {
        let mut opus = [b"OggS\0\x02".to_vec(), vec![0; 22], b"OpusHead".to_vec()].concat();
        opus.extend([7; 3000]);
        let mut wma = vec![0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11];
        wma.extend([7; 3000]);
        let mut files = vec![opus, wma];
        if cfg!(windows) {
            let mut protected = encoded(&noise(44_100), Made::Aac);
            let at = protected.windows(4).position(|w| w == b"mp4a").unwrap();
            protected[at..at + 4].copy_from_slice(b"drms");
            files.push(protected);
        }
        for mut file in files {
            let hashed = hash(&file).unwrap();
            assert_eq!(hash(&file).unwrap(), hashed);
            let print = with_file(&file, fingerprint);
            assert!(matches!(print, Err(AudioError::Invalid(_))));
            *file.last_mut().unwrap() ^= 1;
            assert_ne!(hash(&file).unwrap(), hashed);
        }
    }

    #[test]
    fn cut_or_garbled_files_never_crash() {
        let pcm = noise(44_100);
        let mut rng = Rng::new(5, 0);
        for (made, _) in formats() {
            let bytes = encoded(&pcm, made);
            for round in 0..40 {
                let mut bad = bytes.clone();
                if round % 2 == 0 {
                    bad.truncate(rng.bits() as usize % bytes.len());
                } else {
                    for _ in 0..20 {
                        let near = if round % 4 == 1 { 400 } else { bytes.len() };
                        let at = rng.bits() as usize % near;
                        bad[at] = rng.bits() as u8;
                    }
                }
                let _ = hash(&bad);
                let _ = with_file(&bad, fingerprint);
                let _ = with_file(&bad, format);
            }
        }
    }
}
