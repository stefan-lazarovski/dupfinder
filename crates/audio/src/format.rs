//! Tells formats apart by their content, and hashes the audio of formats other than MP3.

use std::fs::File;
use std::io::{self, Cursor};

use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S24LE, CODEC_ID_PCM_S32LE,
    CODEC_ID_PCM_U8,
};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatReader, Track, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::default::formats::{FlacReader, IsoMp4Reader, MpaReader, OggReader, WavReader};

use crate::{AudioError, convert, leading_tag, read_at, remains, stream};

pub(crate) const UNSUPPORTED: AudioError =
    AudioError::Invalid("this format cannot be decoded, or the file is copy-protected or damaged");
const DAMAGED: AudioError = AudioError::Invalid("the file is damaged or incomplete");

/// Almost two hours in CD quality.
const MAX_WAV: usize = 1 << 30;

/// What the audio of a file is stored as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Mp3,
    Mp2,
    Flac,
    Wav,
    AppleLossless,
    Aac,
    Ogg,
    Opus,
    Wma,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::Mp2 => "MP2",
            Self::Flac => "FLAC",
            Self::Wav => "WAV",
            Self::AppleLossless => "Apple Lossless",
            Self::Aac => "M4A",
            Self::Ogg => "OGG",
            Self::Opus => "Opus",
            Self::Wma => "WMA",
        }
    }

    /// Whether the format keeps the sound exactly as it was recorded.
    pub fn is_lossless(self) -> bool {
        matches!(self, Self::Flac | Self::Wav | Self::AppleLossless)
    }
}

/// Finds out the format of a file. Files that are nothing else count as MP3.
pub fn format(file: &File) -> Result<Format, AudioError> {
    Ok(match container(file)? {
        Container::Mpeg => {
            let end = file.metadata()?.len();
            match read_at::<2>(file, audio_start(file, end)?, end)? {
                // The two bits after the version say which layer it is.
                Some([0xFF, second]) if second & 0xE6 == 0xE4 => Format::Mp2,
                _ => Format::Mp3,
            }
        }
        Container::Flac => Format::Flac,
        Container::Wav => Format::Wav,
        Container::Ogg => Format::Ogg,
        Container::Opus => Format::Opus,
        Container::Asf => Format::Wma,
        Container::Mp4 => {
            let reader = open(file, Container::Mp4)?;
            let lossless = reader
                .as_ref()
                .and_then(|reader| reader.default_track(TrackType::Audio))
                .and_then(parameters)
                .is_some_and(|parameters| parameters.codec == CODEC_ID_ALAC);
            if lossless {
                Format::AppleLossless
            } else {
                Format::Aac
            }
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Container {
    /// MP3, or anything unknown.
    Mpeg,
    Flac,
    Wav,
    Ogg,
    Opus,
    Mp4,
    Asf,
}

pub(crate) fn container(file: &File) -> io::Result<Container> {
    let end = file.metadata()?.len();
    let start = audio_start(file, end)?;
    let Some(head) = read_at::<12>(file, start, end)? else {
        return Ok(Container::Mpeg);
    };
    Ok(match &head {
        [b'f', b'L', b'a', b'C', ..] => Container::Flac,
        [b'O', b'g', b'g', b'S', ..] => match read_at::<8>(file, start + 28, end)? {
            Some(name) if &name == b"OpusHead" => Container::Opus,
            _ => Container::Ogg,
        },
        // MP3 frames can be wrapped in a WAV file. They are found like in any MP3 file.
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E'] => {
            match read_at::<10>(file, start + 12, end)? {
                Some([b'f', b'm', b't', b' ', _, _, _, _, 0x55, 0]) => Container::Mpeg,
                _ => Container::Wav,
            }
        }
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Container::Mp4,
        [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, ..] => Container::Asf,
        _ => Container::Mpeg,
    })
}

/// Some programs put MP3 tags in front of other formats.
fn audio_start(file: &File, end: u64) -> io::Result<u64> {
    let mut start = 0;
    while let Some(size) = leading_tag(file, start, end)? {
        start += size;
    }
    Ok(start)
}

/// Returns nothing if the format is not supported.
pub(crate) fn open(
    file: &File,
    container: Container,
) -> Result<Option<Box<dyn FormatReader + '_>>, AudioError> {
    let end = file.metadata()?.len();
    let stream = stream(file, audio_start(file, end)?, end);
    let options = Default::default();
    let reader = match container {
        Container::Flac => FlacReader::try_new(stream, options).map(|r| Box::new(r) as _),
        Container::Wav => WavReader::try_new(stream, options).map(|r| Box::new(r) as _),
        Container::Ogg => OggReader::try_new(stream, options).map(|r| Box::new(r) as _),
        Container::Mp4 => IsoMp4Reader::try_new(stream, options).map(|r| Box::new(r) as _),
        Container::Mpeg | Container::Opus | Container::Asf => return Ok(None),
    };
    match reader {
        Ok(reader) => Ok(Some(reader)),
        Err(SymphoniaError::Unsupported(_)) => Ok(None),
        Err(e) => Err(damaged(e)),
    }
}

fn damaged(error: SymphoniaError) -> AudioError {
    match error {
        SymphoniaError::IoError(e) if e.kind() != io::ErrorKind::UnexpectedEof => AudioError::Io(e),
        _ => DAMAGED,
    }
}

fn parameters(track: &Track) -> Option<&AudioCodecParameters> {
    track.codec_params.as_ref()?.audio()
}

pub(crate) fn hash(file: &File, container: Container) -> Result<[u8; 32], AudioError> {
    let Some(reader) = open(file, container)? else {
        return whole_file(file);
    };
    let track = reader.default_track(TrackType::Audio);
    let known = track.and_then(|track| Some((track.clone(), parameters(track)?.clone())));
    let Some((track, parameters)) = known else {
        return whole_file(file);
    };
    match exact_bits(&parameters) {
        Some(bits) => hash_samples(reader, &track, &parameters, bits),
        None => hash_packets(reader, &track, &parameters),
    }
}

/// Only finds exact copies.
fn whole_file(mut file: &File) -> Result<[u8; 32], AudioError> {
    use std::io::Seek;
    file.rewind()?;
    let mut hasher = blake3::Hasher::new();
    // Begins differently from the hash of the audio data, so they are never mixed up.
    hasher.update(b"whole file");
    hasher.update_reader(file)?;
    Ok(hasher.finalize().into())
}

/// Bits per sample, if the format keeps every sample as a whole number.
fn exact_bits(parameters: &AudioCodecParameters) -> Option<u32> {
    match parameters.codec {
        CODEC_ID_FLAC | CODEC_ID_PCM_U8 | CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S24LE
        | CODEC_ID_PCM_S32LE => parameters.bits_per_sample,
        // The settings for the decoder hold the bits after the version and the block length.
        CODEC_ID_ALAC => parameters
            .extra_data
            .as_ref()
            .and_then(|data| data.get(5))
            .map(|&bits| bits.into()),
        _ => None,
    }
}

/// Hashes the decoded samples. Any damage is an error, as the samples would not be the real ones.
fn hash_samples(
    mut reader: Box<dyn FormatReader + '_>,
    track: &Track,
    parameters: &AudioCodecParameters,
    bits: u32,
) -> Result<[u8; 32], AudioError> {
    let options = AudioDecoderOptions::default().verify(true);
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(parameters, &options)
        .map_err(|_| UNSUPPORTED)?;
    let mut hasher = blake3::Hasher::new();
    let mut spec = None;
    let mut frames = 0;
    let mut samples: Vec<i32> = Vec::new();
    let mut bytes = Vec::new();
    while let Some(packet) = reader.next_packet().map_err(damaged)? {
        if packet.track_id != track.id {
            continue;
        }
        let audio = decoder.decode(&packet).map_err(damaged)?;
        let now = (audio.spec().rate(), audio.spec().channels().count() as u32);
        if now != *spec.get_or_insert(now) {
            return Err(DAMAGED);
        }
        if frames == 0 {
            hasher.update(b"samples");
            for value in [now.0, now.1, bits] {
                hasher.update(&value.to_le_bytes());
            }
        }
        frames += audio.frames() as u64;
        samples.resize(audio.samples_interleaved(), 0);
        audio.copy_to_slice_interleaved(&mut samples);
        bytes.clear();
        bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        hasher.update(&bytes);
    }
    let cut_off = track.num_frames.is_some_and(|expected| frames < expected);
    if cut_off || decoder.finalize().verify_ok == Some(false) {
        return Err(DAMAGED);
    }
    if frames == 0 {
        return Err(AudioError::Invalid("no audio found"));
    }
    Ok(hasher.finalize().into())
}

/// Hashes the compressed audio, with the settings that are needed to decode it.
fn hash_packets(
    mut reader: Box<dyn FormatReader + '_>,
    track: &Track,
    parameters: &AudioCodecParameters,
) -> Result<[u8; 32], AudioError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"packets");
    let settings = parameters.extra_data.as_deref().unwrap_or_default();
    hasher.update(format!("{:?} {:?}", parameters.codec, parameters.sample_rate).as_bytes());
    let channels = parameters.channels.as_ref().map_or(0, |c| c.count());
    for length in [channels, settings.len()] {
        hasher.update(&(length as u64).to_le_bytes());
    }
    hasher.update(settings);
    let mut found = false;
    while let Some(packet) = reader.next_packet().map_err(damaged)? {
        if packet.track_id == track.id {
            found |= !packet.data.is_empty();
            hasher.update(&(packet.data.len() as u64).to_le_bytes());
            hasher.update(&packet.data);
        }
    }
    if !found {
        return Err(AudioError::Invalid("no audio found"));
    }
    Ok(hasher.finalize().into())
}

/// Decodes a song to a WAV file with 16 bits, for players that do not know its format.
pub fn to_wav(file: &File) -> Result<Vec<u8>, AudioError> {
    decode_to_wav(crate::open(file)?)
}

/// The same for what is left of a broken MP3 file, leaving out everything that is not music.
pub fn part_to_wav(file: &File) -> Result<Vec<u8>, AudioError> {
    let music = Cursor::new(remains::music(file)?);
    let stream = MediaSourceStream::new(Box::new(music), Default::default());
    let reader = MpaReader::try_new(stream, Default::default()).map_err(convert)?;
    decode_to_wav(Box::new(reader))
}

fn decode_to_wav(mut reader: Box<dyn FormatReader + '_>) -> Result<Vec<u8>, AudioError> {
    const HEADER: usize = 44;
    let track = reader.default_track(TrackType::Audio).ok_or(UNSUPPORTED)?;
    let id = track.id;
    let options = AudioDecoderOptions::default().gapless(track.num_frames != Some(0));
    let parameters = parameters(track).ok_or(UNSUPPORTED)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(parameters, &options)
        .map_err(|_| UNSUPPORTED)?;
    let mut spec = None;
    let mut samples: Vec<i16> = Vec::new();
    let mut wav = vec![0; HEADER];
    while let Some(packet) = reader.next_packet().map_err(damaged)? {
        if packet.track_id != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(damaged(e)),
        };
        let now = (audio.spec().rate(), audio.spec().channels().count() as u16);
        if now != *spec.get_or_insert(now) {
            continue;
        }
        samples.resize(audio.samples_interleaved(), 0);
        audio.copy_to_slice_interleaved(&mut samples);
        wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        if wav.len() > MAX_WAV {
            return Err(AudioError::Invalid("the song is too long"));
        }
    }
    let (rate, channels) = spec.ok_or(AudioError::Invalid("no audio found"))?;
    let frame = channels * 2;
    let size = (wav.len() - HEADER) as u32;
    let header = [
        &b"RIFF"[..],
        &(size + 36).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &channels.to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * u32::from(frame)).to_le_bytes(),
        &frame.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &size.to_le_bytes(),
    ]
    .concat();
    wav[..HEADER].copy_from_slice(&header);
    Ok(wav)
}
