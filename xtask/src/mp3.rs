//! MP3 encoding with LAME and decoding with symphonia.

use std::io::Cursor;
use std::num::NonZeroU32;

pub use mp3lame_encoder::Bitrate;
use mp3lame_encoder::{Builder, DualPcm, FlushNoGap, Mode, Quality, VbrMode};
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::TrackType;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;

use crate::Result;
use crate::synth::Pcm;

#[derive(Clone, Copy)]
pub struct Encoding {
    pub bitrate: Bitrate,
    pub vbr: bool,
    /// Resample to this rate.
    pub rate: Option<u32>,
    pub mono: bool,
}

impl Encoding {
    pub const fn cbr(bitrate: Bitrate) -> Self {
        Self {
            bitrate,
            vbr: false,
            rate: None,
            mono: false,
        }
    }
}

pub fn encode(pcm: &Pcm, encoding: Encoding) -> Result<Vec<u8>> {
    let lame = |e: mp3lame_encoder::BuildError| format!("LAME setup: {e}");
    let mut builder = Builder::new().ok_or("LAME could not be initialised")?;
    builder.set_num_channels(2).map_err(lame)?;
    builder.set_sample_rate(pcm.rate).map_err(lame)?;
    builder
        .set_output_sample_rate(encoding.rate.and_then(NonZeroU32::new))
        .map_err(lame)?;
    let mode = if encoding.mono {
        Mode::Mono
    } else {
        Mode::JointStereo
    };
    builder.set_mode(mode).map_err(lame)?;
    builder.set_quality(Quality::Good).map_err(lame)?;
    if encoding.vbr {
        builder.set_vbr_mode(VbrMode::Mtrh).map_err(lame)?;
        builder.set_vbr_quality(Quality::NearBest).map_err(lame)?;
    } else {
        builder.set_brate(encoding.bitrate).map_err(lame)?;
    }
    builder.set_to_write_vbr_tag(true).map_err(lame)?;
    let mut encoder = builder.build().map_err(lame)?;

    let failed = |e: mp3lame_encoder::EncodeError| format!("LAME encoding: {e}");
    // Resampling can add samples, so allow for twice the input.
    let mut out = Vec::with_capacity(mp3lame_encoder::max_required_buffer_size(
        pcm.left.len() * 2,
    ));
    let input = DualPcm {
        left: &pcm.left,
        right: &pcm.right,
    };
    encoder.encode_to_vec(input, &mut out).map_err(failed)?;
    out.reserve(7200);
    encoder
        .flush_to_vec::<FlushNoGap>(&mut out)
        .map_err(failed)?;

    // LAME starts the stream with an empty info frame, to be replaced by the real one.
    let mut info = Vec::with_capacity(encoder.lame_tag_size());
    encoder
        .lame_tag_encode_to_vec(&mut info)
        .ok_or("LAME produced no info frame")?;
    out.get_mut(..info.len())
        .ok_or("LAME output is too short")?
        .copy_from_slice(&info);
    Ok(out)
}

/// Makes the info frame say that the song has no frames, as some download sites do.
pub fn claim_no_frames(mut song: Vec<u8>) -> Result<Vec<u8>> {
    let start = song
        .windows(4)
        .position(|id| id == b"Xing" || id == b"Info");
    let start = start.ok_or("there is no info frame")?;
    // The name, the flags, and the number of frames. Without the parts of LAME.
    let frame = song.get_mut(start + 4..start + 140);
    let frame = frame.ok_or("the info frame is too short")?;
    frame.fill(0);
    frame[3] = 1;
    Ok(song)
}

pub struct Decoded {
    pub pcm: Pcm,
    /// MP3 frames without tags or the info frame.
    pub frames: Vec<u8>,
}

/// Decodes a whole file. Any damaged frame is an error.
pub fn decode(bytes: Vec<u8>) -> Result<Decoded> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut format = symphonia::default::get_probe().probe(
        &Hint::new(),
        stream,
        Default::default(),
        Default::default(),
    )?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or("no audio track")?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or("no audio parameters")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;

    let mut decoded = Decoded {
        pcm: Pcm {
            rate: 0,
            left: Vec::new(),
            right: Vec::new(),
        },
        frames: Vec::new(),
    };
    let mut samples: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(DecodeError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id != track_id {
            continue;
        }
        decoded.frames.extend_from_slice(&packet.data);
        let audio = decoder.decode(&packet)?;
        let channels = audio.spec().channels().count().max(1);
        decoded.pcm.rate = audio.spec().rate();
        samples.resize(audio.samples_interleaved(), 0.0);
        audio.copy_to_slice_interleaved(&mut samples);
        for frame in samples.chunks_exact(channels) {
            decoded.pcm.left.push(frame[0]);
            decoded.pcm.right.push(frame[channels - 1]);
        }
    }
    Ok(decoded)
}
