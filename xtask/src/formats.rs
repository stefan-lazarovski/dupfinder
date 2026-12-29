//! Encoders for FLAC, WAV, OGG Vorbis and M4A.

use std::io::Cursor;
use std::num::{NonZeroU8, NonZeroU32};

use flacenc::component::BitRepr;
use flacenc::error::Verify;
use lofty::config::WriteOptions;
use lofty::id3::v2::Id3v2Tag;
use lofty::mp4::Ilst;
use lofty::ogg::tag::VorbisComments;
use lofty::tag::TagExt;
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoderBuilder};

use crate::Result;
use crate::synth::Pcm;
use crate::tags::{self, Fields};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// With this many bits per sample.
    Flac(u16),
    Wav(u16),
    Ogg,
    /// M4A files can only be made on Windows, with its own encoder.
    Aac,
    Alac,
}

pub fn encode(pcm: &Pcm, format: Format) -> Result<Vec<u8>> {
    match format {
        Format::Flac(bits) => flac(pcm, bits),
        Format::Wav(bits) => Ok(wav(pcm, bits)),
        Format::Ogg => ogg(pcm),
        Format::Aac => m4a(pcm, false),
        Format::Alac => m4a(pcm, true),
    }
}

/// Adds tags to a file without any.
pub fn tag(bytes: Vec<u8>, format: Format, fields: &Fields) -> Result<Vec<u8>> {
    let mut file = Cursor::new(bytes);
    let options = WriteOptions::default();
    match format {
        Format::Flac(_) | Format::Ogg => {
            tags::filled::<VorbisComments>(fields).save_to(&mut file, options)?;
        }
        Format::Wav(_) => tags::filled::<Id3v2Tag>(fields).save_to(&mut file, options)?,
        Format::Aac | Format::Alac => tags::filled::<Ilst>(fields).save_to(&mut file, options)?,
    }
    Ok(file.into_inner())
}

/// Left and right in turn, as whole numbers.
fn interleaved(pcm: &Pcm, bits: u16) -> Vec<i32> {
    let largest = ((1i64 << (bits - 1)) - 1) as f64;
    let whole = |s: &f32| (f64::from(*s).clamp(-1.0, 1.0) * largest).round() as i32;
    let pairs = pcm.left.iter().zip(&pcm.right);
    pairs.flat_map(|(l, r)| [whole(l), whole(r)]).collect()
}

fn little_endian(samples: &[i32], bits: u16) -> Vec<u8> {
    let bytes = usize::from(bits / 8);
    let sample = |s: &i32| s.to_le_bytes().into_iter().take(bytes);
    samples.iter().flat_map(sample).collect()
}

fn flac(pcm: &Pcm, bits: u16) -> Result<Vec<u8>> {
    let mut config = flacenc::config::Encoder::default();
    if bits > 16 {
        // The encoder's predictions overflow with larger samples, so these stay uncompressed.
        config.subframe_coding.use_fixed = false;
        config.subframe_coding.use_lpc = false;
    }
    let config = config
        .into_verified()
        .map_err(|(_, e)| format!("FLAC setup: {e}"))?;
    let samples = interleaved(pcm, bits);
    let source =
        flacenc::source::MemSource::from_samples(&samples, 2, bits.into(), pcm.rate as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| format!("FLAC encoding: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| format!("FLAC writing: {e:?}"))?;
    let mut bytes = sink.as_slice().to_vec();
    // The encoder counts the shorter last block as the smallest one, which the format forbids.
    // Decoders then expect blocks of changing sizes.
    bytes.copy_within(10..12, 8);
    Ok(bytes)
}

fn wav(pcm: &Pcm, bits: u16) -> Vec<u8> {
    let data = little_endian(&interleaved(pcm, bits), bits);
    let frame = bits / 8 * 2;
    let mut out = Vec::with_capacity(data.len() + 44);
    out.extend(b"RIFF");
    out.extend((data.len() as u32 + 36).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u16, 2].map(u16::to_le_bytes).concat());
    out.extend(pcm.rate.to_le_bytes());
    out.extend((pcm.rate * u32::from(frame)).to_le_bytes());
    out.extend([frame, bits].map(u16::to_le_bytes).concat());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

fn ogg(pcm: &Pcm) -> Result<Vec<u8>> {
    let rate = NonZeroU32::new(pcm.rate).ok_or("no sample rate")?;
    let channels = NonZeroU8::new(2).ok_or("no channels")?;
    let mut encoder = VorbisEncoderBuilder::new_with_serial(rate, channels, Vec::new(), 1);
    encoder.bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr {
        target_quality: 0.5,
    });
    let mut encoder = encoder.build()?;
    for (left, right) in pcm.left.chunks(4096).zip(pcm.right.chunks(4096)) {
        encoder.encode_audio_block([left, right])?;
    }
    Ok(encoder.finish()?)
}

#[cfg(not(windows))]
fn m4a(_: &Pcm, _: bool) -> Result<Vec<u8>> {
    Err("M4A files can only be made on Windows".into())
}

#[cfg(windows)]
fn m4a(pcm: &Pcm, lossless: bool) -> Result<Vec<u8>> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("dupfinder-{}-{number}.m4a", std::process::id());
    let path = std::env::temp_dir().join(name);
    let written = media_foundation(pcm, lossless, &path);
    let bytes = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    written?;
    let mut bytes = bytes?;
    clear_times(&mut bytes);
    Ok(bytes)
}

/// The encoder stores the current time, but the test set must not change.
#[cfg(windows)]
fn clear_times(bytes: &mut [u8]) {
    for kind in [b"mvhd", b"tkhd", b"mdhd"] {
        let places: Vec<_> = (0..bytes.len().saturating_sub(24))
            .filter(|&at| &bytes[at..at + 4] == kind)
            .collect();
        for at in places {
            let length = if bytes[at + 4] == 1 { 16 } else { 8 };
            bytes[at + 8..at + 8 + length].fill(0);
        }
    }
}

#[cfg(windows)]
fn media_foundation(pcm: &Pcm, lossless: bool, path: &std::path::Path) -> Result<()> {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::HSTRING;

    let data = little_endian(&interleaved(pcm, 16), 16);
    // SAFETY: plain calls with valid arguments. The copy fits into the buffer made for it.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let kind = |subtype, bytes_per_second| -> windows::core::Result<IMFMediaType> {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, pcm.rate)?;
            kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
            Ok(kind)
        };
        let input = kind(&MFAudioFormat_PCM, pcm.rate * 4)?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        let output = if lossless {
            kind(&MFAudioFormat_ALAC, pcm.rate * 4)?
        } else {
            kind(&MFAudioFormat_AAC, 24_000)?
        };
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, None)?;
        let stream = writer.AddStream(&output)?;
        writer.SetInputMediaType(stream, &input, None)?;
        writer.BeginWriting()?;
        let time = |frames: usize| (frames as i64) * 10_000_000 / i64::from(pcm.rate);
        const FRAMES: usize = 16_384;
        for (index, part) in data.chunks(FRAMES * 4).enumerate() {
            let buffer = MFCreateMemoryBuffer(part.len() as u32)?;
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            std::ptr::copy_nonoverlapping(part.as_ptr(), target, part.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(part.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time(index * FRAMES))?;
            sample.SetSampleDuration(time(part.len() / 4))?;
            writer.WriteSample(stream, &sample)?;
        }
        writer.Finalize()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp3;
    use crate::synth::{Rng, Song};

    #[test]
    fn every_format_can_be_read_back() {
        let pcm = Song::new(Rng::new(7, 0), 0.0).render();
        let fields = Fields {
            title: "Любов".into(),
            artist: "Someone".into(),
            album: "Else".into(),
        };
        let exact = interleaved(&pcm, 16);
        let mut formats = vec![Format::Flac(16), Format::Flac(24), Format::Wav(16)];
        formats.extend([Format::Wav(24), Format::Ogg]);
        if cfg!(windows) {
            formats.extend([Format::Aac, Format::Alac]);
        }
        for format in formats {
            let plain = encode(&pcm, format).unwrap();
            assert!(plain == encode(&pcm, format).unwrap(), "{format:?} repeats");
            let tagged = tag(plain.clone(), format, &fields).unwrap();
            assert!(plain != tagged, "{format:?}");
            let a = mp3::decode(plain).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            let b = mp3::decode(tagged).unwrap_or_else(|e| panic!("{format:?} with tags: {e}"));
            assert!(a.frames == b.frames, "{format:?}: tags change nothing");
            let extra = a.pcm.left.len() as i64 - pcm.left.len() as i64;
            println!("{format:?}: {extra} samples more");
            assert!(extra.abs() < 5000, "{format:?}: {extra}");
            if matches!(format, Format::Flac(16) | Format::Wav(16) | Format::Alac) {
                let decoded: Vec<i32> = a
                    .pcm
                    .left
                    .iter()
                    .zip(&a.pcm.right)
                    .flat_map(|(l, r)| [l, r].map(|s| (s * 32768.0).round() as i32))
                    .collect();
                let (kept, added) = decoded.split_at(exact.len());
                assert!(kept == exact, "{format:?} keeps every sample");
                // Windows fills up the last block of Apple Lossless files.
                assert!(added.iter().all(|s| *s == 0), "{format:?}");
            }
        }
    }
}
