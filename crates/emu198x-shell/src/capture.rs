//! Shared headless capture helpers for screenshots and audio export.

use std::io::Cursor;

use thiserror::Error;

use crate::display::PictureArea;
use crate::error::MachineError;
use crate::host::{AudioPacket, AudioSink, FieldParity, FramePacket, FrameSink, PixelFormat};
use crate::time::MachineTime;

/// Capture-time encoding or extraction failure.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// No frame has been captured yet.
    #[error("no frame has been captured")]
    MissingFrame,

    /// No audio has been captured yet.
    #[error("no audio has been captured")]
    MissingAudio,

    /// Indexed capture requires a palette.
    #[error("indexed frame is missing a palette")]
    MissingPalette,

    /// The frame payload length does not match the declared geometry.
    #[error(
        "frame data length {actual} does not match expected {expected} for {format:?} {width}x{height}"
    )]
    InvalidFrameData {
        /// Declared pixel format.
        format: PixelFormat,
        /// Declared width in pixels.
        width: u32,
        /// Declared height in pixels.
        height: u32,
        /// Expected raw byte count.
        expected: usize,
        /// Actual raw byte count.
        actual: usize,
    },

    /// One indexed pixel references a palette entry that does not exist.
    #[error("palette index {index} is out of range for palette length {palette_len}")]
    InvalidPaletteIndex {
        /// Offending palette index.
        index: u8,
        /// Available palette entries.
        palette_len: usize,
    },

    /// The PNG encoder rejected the generated RGBA frame.
    #[error("png encoding failed: {0}")]
    PngEncoding(#[from] png::EncodingError),

    /// A streaming WAV write or header fix-up hit an I/O error.
    #[error("wav stream io failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Owned electrical source preserved through the latest-frame handoff.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CapturedSignal {
    /// Completed field identity copied from the machine.
    pub field: Option<crate::VideoField>,
    /// Source representation.
    pub encoding: crate::host::SignalEncoding,
    /// Raster timing and phase.
    pub timing: crate::host::SignalTiming,
    /// Pre-RGB colour codes.
    pub codes: Vec<u16>,
    /// Electrical palette or periodic waveform table.
    pub levels: Vec<[f32; 4]>,
}

/// The samples of `area` from rows `width` pixels long, `per_pixel` samples to
/// a pixel. The area must lie within them.
fn crop_rows<T: Copy>(samples: &[T], width: u32, per_pixel: usize, area: PictureArea) -> Vec<T> {
    let row = width as usize * per_pixel;
    let start = area.x as usize * per_pixel;
    let kept = area.width as usize * per_pixel;
    let mut cropped = Vec::with_capacity(kept * area.height as usize);
    for row in samples
        .chunks_exact(row)
        .skip(area.y as usize)
        .take(area.height as usize)
    {
        cropped.extend_from_slice(&row[start..start + kept]);
    }
    cropped
}

/// Owned copy of one emitted frame.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CapturedFrame {
    /// Machine timestamp associated with the frame.
    pub timestamp: MachineTime,
    /// Optional electrical source; raw capture continues to use `pixels`.
    pub signal: Option<CapturedSignal>,
    /// Pixel layout.
    pub format: PixelFormat,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Palette entries for indexed formats.
    pub palette: Option<Vec<u32>>,
    /// Raw frame bytes in the declared pixel format.
    pub pixels: Vec<u8>,
}

impl CapturedFrame {
    /// Creates an owned frame copy from one emitted packet.
    #[must_use]
    pub fn from_packet(packet: FramePacket<'_>) -> Self {
        Self {
            timestamp: packet.timestamp,
            signal: packet.signal.map(|signal| CapturedSignal {
                field: signal.field,
                encoding: signal.encoding,
                timing: signal.timing,
                codes: signal.codes.to_vec(),
                levels: signal.levels.to_vec(),
            }),
            format: packet.format,
            width: packet.width,
            height: packet.height,
            palette: packet.palette.map(ToOwned::to_owned),
            pixels: packet.pixels.to_vec(),
        }
    }

    /// The part of the frame `area` covers, with its electrical source.
    ///
    /// An area that doesn't fit the frame, or a frame whose data doesn't match
    /// its own size, gives back the frame as it is.
    #[must_use]
    pub fn cropped(&self, area: PictureArea) -> std::borrow::Cow<'_, Self> {
        use std::borrow::Cow;

        let area = area.within(self.width, self.height);
        if area == PictureArea::whole(self.width, self.height) {
            return Cow::Borrowed(self);
        }
        let total = self.width as usize * self.height as usize;
        if total == 0 || !self.pixels.len().is_multiple_of(total) {
            return Cow::Borrowed(self);
        }
        let signal = match &self.signal {
            Some(signal) if !signal.codes.is_empty() && signal.codes.len() != total => {
                return Cow::Borrowed(self);
            }
            signal => signal.as_ref().map(|signal| {
                let mut timing = signal.timing;
                timing.first_pixel += area.x;
                timing.first_line += area.y;
                let mut field = signal.field;
                if let Some(field) = &mut field
                    && area.y % 2 == 1
                {
                    field.parity = match field.parity {
                        FieldParity::Even => FieldParity::Odd,
                        FieldParity::Odd => FieldParity::Even,
                    };
                }
                CapturedSignal {
                    field,
                    encoding: signal.encoding,
                    timing,
                    codes: if signal.codes.is_empty() {
                        Vec::new()
                    } else {
                        crop_rows(&signal.codes, self.width, 1, area)
                    },
                    levels: signal.levels.clone(),
                }
            }),
        };
        Cow::Owned(Self {
            timestamp: self.timestamp,
            signal,
            format: self.format,
            width: area.width,
            height: area.height,
            palette: self.palette.clone(),
            pixels: crop_rows(&self.pixels, self.width, self.pixels.len() / total, area),
        })
    }

    /// Converts the frame into raw RGBA8888 pixels.
    ///
    /// # Errors
    ///
    /// Returns an error if the raw frame payload is malformed or if an indexed
    /// frame references palette data that is missing or out of range.
    pub fn rgba_pixels(&self) -> Result<Vec<u8>, CaptureError> {
        self.validate_length()?;
        match self.format {
            PixelFormat::Indexed8 => {
                let palette = self.palette.as_ref().ok_or(CaptureError::MissingPalette)?;
                let mut rgba = Vec::with_capacity(self.pixels.len() * 4);
                for &index in &self.pixels {
                    let entry =
                        palette
                            .get(index as usize)
                            .ok_or(CaptureError::InvalidPaletteIndex {
                                index,
                                palette_len: palette.len(),
                            })?;
                    rgba.extend_from_slice(&rgba_u32_to_bytes(*entry));
                }
                Ok(rgba)
            }
            PixelFormat::Rgba8888 => Ok(self.pixels.clone()),
        }
    }

    fn validate_length(&self) -> Result<(), CaptureError> {
        let stride = match self.format {
            PixelFormat::Indexed8 => 1,
            PixelFormat::Rgba8888 => 4,
        };
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(stride));
        if expected != Some(self.pixels.len()) {
            return Err(CaptureError::InvalidFrameData {
                format: self.format,
                width: self.width,
                height: self.height,
                expected: expected.unwrap_or(usize::MAX),
                actual: self.pixels.len(),
            });
        }
        Ok(())
    }

    /// The colour every pixel holds, when the whole frame holds one colour.
    ///
    /// A uniform frame is what a machine emits when it ran but never
    /// painted — a cartridge mapped to the wrong layout, a program that
    /// jumped into padding, a boot that never completed. It is also what
    /// a legitimate blank screen looks like, so this reports rather than
    /// judges.
    ///
    /// Returns `None` for a frame with two or more colours, and for a
    /// zero-pixel frame, which says nothing either way.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame's pixel data does not match its
    /// declared format and dimensions.
    pub fn uniform_colour(&self) -> Result<Option<u32>, CaptureError> {
        self.validate_length()?;
        let colour = match self.format {
            PixelFormat::Rgba8888 => {
                let pixels = self.pixels.as_chunks::<4>().0;
                let Some((first, rest)) = pixels.split_first() else {
                    return Ok(None);
                };
                // Every adjacent pair must match. Slice equality allows a bulk comparison.
                (pixels[..rest.len()] == *rest).then(|| u32::from_be_bytes(*first))
            }
            PixelFormat::Indexed8 => {
                let palette = self
                    .palette
                    .as_deref()
                    .ok_or(CaptureError::MissingPalette)?;
                // A later invalid index takes precedence over a colour difference.
                if palette.len() < 256
                    && let Some(&index) = self
                        .pixels
                        .iter()
                        .find(|&&i| usize::from(i) >= palette.len())
                {
                    return Err(CaptureError::InvalidPaletteIndex {
                        index,
                        palette_len: palette.len(),
                    });
                }
                let Some((&index, rest)) = self.pixels.split_first() else {
                    return Ok(None);
                };
                let first = palette[usize::from(index)];
                rest.iter()
                    .all(|&i| palette[usize::from(i)] == first)
                    .then_some(first)
            }
        };
        // Both sources store RRGGBBAA. The reporting API returns AARRGGBB.
        Ok(colour.map(|rgba| rgba.rotate_right(8)))
    }

    /// Whether this frame shows anything at all — at least one pixel
    /// differing from the rest.
    ///
    /// Undecodable and zero-pixel frames count as not painted: neither
    /// is evidence that the machine drew something.
    #[must_use]
    pub fn painted(&self) -> bool {
        !self.pixels.is_empty() && matches!(self.uniform_colour(), Ok(None))
    }

    /// Encodes the frame as PNG.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame cannot be converted into RGBA pixels or
    /// if the PNG encoder rejects the output.
    pub fn png_bytes(&self) -> Result<Vec<u8>, CaptureError> {
        let rgba = self.rgba_pixels()?;
        let mut cursor = Cursor::new(Vec::new());
        let mut encoder = png::Encoder::new(&mut cursor, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgba)?;
        drop(writer);
        Ok(cursor.into_inner())
    }
}

/// Captures the most recent emitted frame.
#[derive(Debug, Default)]
pub struct LatestFrameCapture {
    frame: Option<CapturedFrame>,
    frames_seen: u64,
    last_painted_frame: Option<u64>,
}

impl LatestFrameCapture {
    /// Returns the most recently captured frame.
    #[must_use]
    pub fn frame(&self) -> Option<&CapturedFrame> {
        self.frame.as_ref()
    }

    /// How many frames this run has emitted.
    #[must_use]
    pub const fn frames_seen(&self) -> u64 {
        self.frames_seen
    }

    /// The index of the most recent frame that showed more than one
    /// colour, or `None` if no frame ever did.
    ///
    /// The last frame alone cannot answer "is this machine alive": a
    /// title screen that animates can be mid-blank when the run ends, and
    /// reporting that as dead is how a diagnostic earns a reputation for
    /// crying wolf. Nor does "did it ever paint" answer it, because on
    /// any machine with a boot screen the firmware paints before the
    /// program gets a turn — every Atari 5200 cartridge inherits the BIOS
    /// logo whether it runs or not.
    ///
    /// Reporting *when* it last painted separates the cases without
    /// baking in a threshold: last painted at frame 258 of 3,000 is a
    /// machine that died at the handoff, and at 2,900 of 3,000 is one
    /// that is still going.
    #[must_use]
    pub const fn last_painted_frame(&self) -> Option<u64> {
        self.last_painted_frame
    }

    /// Encodes the most recently captured frame as PNG.
    ///
    /// # Errors
    ///
    /// Returns an error if no frame was captured or if PNG encoding fails.
    pub fn png_bytes(&self) -> Result<Vec<u8>, CaptureError> {
        self.frame
            .as_ref()
            .ok_or(CaptureError::MissingFrame)?
            .png_bytes()
    }
}

impl FrameSink for LatestFrameCapture {
    fn push_frame(&mut self, frame: FramePacket<'_>) -> Result<(), MachineError> {
        let captured = CapturedFrame::from_packet(frame);
        if captured.painted() {
            self.last_painted_frame = Some(self.frames_seen);
        }
        self.frames_seen += 1;
        self.frame = Some(captured);
        Ok(())
    }
}

/// Owned copy of one captured audio stream.
#[derive(Clone, Debug, PartialEq)]
pub struct CapturedAudio {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Number of interleaved channels.
    pub channels: u8,
    /// Interleaved audio samples.
    pub samples: Vec<f32>,
}

impl CapturedAudio {
    /// Encodes the stream as 16-bit PCM WAV.
    #[must_use]
    pub fn wav_bytes(&self) -> Vec<u8> {
        let bytes_per_sample = 2u16;
        let block_align = u16::from(self.channels) * bytes_per_sample;
        let byte_rate = self.sample_rate * u32::from(block_align);
        let data_len =
            u32::try_from(self.samples.len() * usize::from(bytes_per_sample)).unwrap_or(u32::MAX);
        let riff_len = 36u32.saturating_add(data_len);

        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_len.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&u16::from(self.channels).to_le_bytes());
        wav.extend_from_slice(&self.sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());

        for &sample in &self.samples {
            wav.extend_from_slice(&f32_to_pcm16(sample).to_le_bytes());
        }

        wav
    }
}

/// Captures all emitted audio packets into one stream.
#[derive(Debug, Default)]
pub struct AudioCapture {
    audio: Option<CapturedAudio>,
}

impl AudioCapture {
    /// Returns the captured stream when any packets have been seen.
    #[must_use]
    pub fn audio(&self) -> Option<&CapturedAudio> {
        self.audio.as_ref()
    }

    /// Encodes the captured stream as 16-bit PCM WAV.
    ///
    /// # Errors
    ///
    /// Returns an error if no audio has been captured yet.
    pub fn wav_bytes(&self) -> Result<Vec<u8>, CaptureError> {
        Ok(self
            .audio
            .as_ref()
            .ok_or(CaptureError::MissingAudio)?
            .wav_bytes())
    }

    /// Drops the first `n` interleaved samples from the front of the
    /// buffer. Used by the session to bound RAM during a streaming audio
    /// recording: once a prefix has been flushed to disk (and no other
    /// consumer still needs it), it is drained here. Caller is responsible
    /// for shifting any retained sample offsets by `n`.
    pub fn drain_prefix(&mut self, n: usize) {
        if let Some(audio) = &mut self.audio {
            let n = n.min(audio.samples.len());
            audio.samples.drain(0..n);
        }
    }
}

impl AudioSink for AudioCapture {
    fn push_audio(&mut self, packet: AudioPacket<'_>) -> Result<(), MachineError> {
        match &mut self.audio {
            Some(audio) => {
                if audio.sample_rate != packet.sample_rate || audio.channels != packet.channels {
                    return Err(MachineError::Host {
                        reason: format!(
                            "audio capture stream changed format from {} Hz/{} ch to {} Hz/{} ch",
                            audio.sample_rate, audio.channels, packet.sample_rate, packet.channels
                        ),
                    });
                }

                audio.samples.extend_from_slice(packet.samples);
            }
            None => {
                self.audio = Some(CapturedAudio {
                    sample_rate: packet.sample_rate,
                    channels: packet.channels,
                    samples: packet.samples.to_vec(),
                });
            }
        }

        Ok(())
    }
}

/// Streams a 16-bit PCM WAV to disk incrementally, so a long audio
/// recording doesn't have to hold every sample in RAM until the end.
///
/// Writes a 44-byte header with placeholder (zero) lengths up front,
/// appends PCM frames as they arrive via [`Self::append`], and patches
/// the RIFF / `data` chunk sizes in the header on [`Self::finish`] (which
/// seeks back to the two length fields). The on-disk result is a normal
/// canonical WAV — identical bytes to [`CapturedAudio::wav_bytes`] for the
/// same samples — produced without buffering the whole stream.
pub struct WavStreamWriter {
    file: std::io::BufWriter<std::fs::File>,
    sample_rate: u32,
    channels: u8,
    /// Interleaved samples appended so far.
    samples_written: u64,
}

impl WavStreamWriter {
    /// Creates `path` and writes the placeholder header (lengths zeroed;
    /// patched by [`Self::finish`]).
    ///
    /// # Errors
    /// Returns [`CaptureError::Io`] if the file can't be created or the
    /// header can't be written.
    pub fn create(
        path: &std::path::Path,
        sample_rate: u32,
        channels: u8,
    ) -> Result<Self, CaptureError> {
        let file = std::fs::File::create(path)?;
        let mut writer = Self {
            file: std::io::BufWriter::new(file),
            sample_rate,
            channels,
            samples_written: 0,
        };
        writer.write_header(0)?;
        Ok(writer)
    }

    fn write_header(&mut self, data_len: u32) -> Result<(), CaptureError> {
        use std::io::Write;
        let block_align = u16::from(self.channels) * 2;
        let byte_rate = self.sample_rate * u32::from(block_align);
        let riff_len = 36u32.saturating_add(data_len);
        let f = &mut self.file;
        f.write_all(b"RIFF")?;
        f.write_all(&riff_len.to_le_bytes())?;
        f.write_all(b"WAVE")?;
        f.write_all(b"fmt ")?;
        f.write_all(&16u32.to_le_bytes())?;
        f.write_all(&1u16.to_le_bytes())?;
        f.write_all(&u16::from(self.channels).to_le_bytes())?;
        f.write_all(&self.sample_rate.to_le_bytes())?;
        f.write_all(&byte_rate.to_le_bytes())?;
        f.write_all(&block_align.to_le_bytes())?;
        f.write_all(&16u16.to_le_bytes())?;
        f.write_all(b"data")?;
        f.write_all(&data_len.to_le_bytes())?;
        Ok(())
    }

    /// Appends interleaved samples, each encoded little-endian PCM16.
    ///
    /// # Errors
    /// Returns [`CaptureError::Io`] on a write failure.
    pub fn append(&mut self, samples: &[f32]) -> Result<(), CaptureError> {
        use std::io::Write;
        for &sample in samples {
            self.file.write_all(&f32_to_pcm16(sample).to_le_bytes())?;
        }
        self.samples_written = self.samples_written.saturating_add(samples.len() as u64);
        Ok(())
    }

    /// Interleaved samples appended so far.
    #[must_use]
    pub fn samples_written(&self) -> u64 {
        self.samples_written
    }

    /// Sample rate the stream was opened with, in Hz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channel count the stream was opened with.
    #[must_use]
    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Flushes, seeks back to patch the RIFF / `data` length fields, and
    /// returns the interleaved sample count written.
    ///
    /// # Errors
    /// Returns [`CaptureError::Io`] on a flush, seek, or write failure.
    pub fn finish(mut self) -> Result<u64, CaptureError> {
        use std::io::{Seek, SeekFrom, Write};
        let data_len = u32::try_from(self.samples_written.saturating_mul(2)).unwrap_or(u32::MAX);
        let riff_len = 36u32.saturating_add(data_len);
        self.file.flush()?;
        // RIFF chunk size lives at byte offset 4.
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&riff_len.to_le_bytes())?;
        // `data` chunk size lives at byte offset 40.
        self.file.seek(SeekFrom::Start(40))?;
        self.file.write_all(&data_len.to_le_bytes())?;
        self.file.flush()?;
        Ok(self.samples_written)
    }
}

fn rgba_u32_to_bytes(value: u32) -> [u8; 4] {
    [
        (value >> 24) as u8,
        (value >> 16) as u8,
        (value >> 8) as u8,
        value as u8,
    ]
}

fn f32_to_pcm16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    if clamped <= -1.0 {
        i16::MIN
    } else {
        (clamped * f32::from(i16::MAX)).round() as i16
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn frame(
        format: PixelFormat,
        width: u32,
        height: u32,
        palette: Option<&[u32]>,
        pixels: &[u8],
    ) -> CapturedFrame {
        CapturedFrame::from_packet(FramePacket {
            signal: None,
            timestamp: MachineTime::new(1),
            format,
            width,
            height,
            palette,
            pixels,
        })
    }

    #[test]
    fn direct_scan_matches_decoded_pixels() {
        let palette = [0x1234_5678, 0x1234_5678, 0x1234_5679];
        for bits in 0..256 {
            let pixels = [0, 2, 4, 6].map(|shift| ((bits >> shift) & 3) as u8);
            let f = frame(PixelFormat::Indexed8, 4, 1, Some(&palette), &pixels);
            match f.rgba_pixels() {
                Ok(bytes) => {
                    let first = u32::from_be_bytes(bytes[..4].try_into().expect("four bytes"));
                    let expected = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| *p == first.to_be_bytes())
                        .then_some(first.rotate_right(8));
                    assert_eq!(f.uniform_colour().expect("valid pixels"), expected);
                    assert_eq!(
                        frame(PixelFormat::Rgba8888, 4, 1, None, &bytes)
                            .uniform_colour()
                            .expect("valid pixels"),
                        expected
                    );
                }
                Err(_) => {
                    assert!(matches!(
                        f.uniform_colour(),
                        Err(CaptureError::InvalidPaletteIndex {
                            index: 3,
                            palette_len: 3
                        })
                    ));
                    assert!(!f.painted());
                }
            }
        }
    }

    #[test]
    fn scan_validates_even_empty_or_truncated_payloads() {
        let empty = frame(PixelFormat::Indexed8, 0, 1, None, &[]);
        assert!(matches!(
            empty.uniform_colour(),
            Err(CaptureError::MissingPalette)
        ));
        for f in [
            frame(PixelFormat::Rgba8888, 1, 1, None, &[0; 3]),
            frame(PixelFormat::Indexed8, 1, 1, None, &[]),
            frame(PixelFormat::Rgba8888, u32::MAX, u32::MAX, None, &[]),
        ] {
            assert!(matches!(
                f.uniform_colour(),
                Err(CaptureError::InvalidFrameData { .. })
            ));
            assert!(!f.painted());
        }
    }

    #[test]
    fn uniform_indexed_frame_reports_its_colour() {
        let f = frame(
            PixelFormat::Indexed8,
            2,
            2,
            Some(&[0x1A2B_3CFF]),
            &[0, 0, 0, 0],
        );
        assert_eq!(
            f.uniform_colour().expect("decodes"),
            Some(0xFF1A_2B3C),
            "0xAARRGGBB"
        );
    }

    #[test]
    fn frame_with_a_second_colour_reports_nothing() {
        let f = frame(
            PixelFormat::Indexed8,
            2,
            2,
            Some(&[0x0000_00FF, 0xFFFF_FFFF]),
            &[0, 0, 0, 1],
        );
        assert_eq!(f.uniform_colour().expect("decodes"), None);
    }

    /// One stray pixel is the whole point: a machine that painted almost
    /// nothing still painted something.
    #[test]
    fn a_single_differing_pixel_is_enough() {
        let mut pixels = vec![0u8; 64];
        pixels[63] = 1;
        let f = frame(
            PixelFormat::Indexed8,
            8,
            8,
            Some(&[0x0000_00FF, 0x0000_01FF]),
            &pixels,
        );
        assert_eq!(f.uniform_colour().expect("decodes"), None);
    }

    #[test]
    fn uniform_rgba_frame_reports_its_colour() {
        let pixels: Vec<u8> = [0x12u8, 0x34, 0x56, 0xFF].repeat(4);
        let f = frame(PixelFormat::Rgba8888, 2, 2, None, &pixels);
        assert_eq!(f.uniform_colour().expect("decodes"), Some(0xFF12_3456));
    }

    /// A frame with no pixels says nothing either way, so it must not be
    /// reported as blank.
    #[test]
    fn empty_frame_reports_nothing() {
        let f = frame(PixelFormat::Rgba8888, 0, 0, None, &[]);
        assert_eq!(f.uniform_colour().expect("decodes"), None);
    }

    /// The Stargate case: an attract screen that animates and happens to
    /// be blank on the last frame is not a machine that never painted.
    #[test]
    fn a_run_that_painted_earlier_is_not_a_dead_run() {
        let mut capture = LatestFrameCapture::default();
        assert_eq!(capture.last_painted_frame(), None, "nothing pushed yet");

        capture
            .push_frame(FramePacket {
                signal: None,
                timestamp: MachineTime::new(1),
                format: PixelFormat::Indexed8,
                width: 2,
                height: 1,
                palette: Some(&[0x0000_00FF, 0xFFFF_FFFF]),
                pixels: &[0, 1],
            })
            .expect("two-colour frame");
        assert_eq!(capture.last_painted_frame(), Some(0));

        capture
            .push_frame(FramePacket {
                signal: None,
                timestamp: MachineTime::new(2),
                format: PixelFormat::Indexed8,
                width: 2,
                height: 1,
                palette: Some(&[0x0000_00FF, 0xFFFF_FFFF]),
                pixels: &[0, 0],
            })
            .expect("blank frame");
        assert_eq!(
            capture.last_painted_frame(),
            Some(0),
            "ending blank does not retract having painted, but does date it"
        );
        assert_eq!(capture.frames_seen(), 2);
    }

    #[test]
    fn a_run_that_never_painted_says_so() {
        let mut capture = LatestFrameCapture::default();
        for timestamp in 1..4 {
            capture
                .push_frame(FramePacket {
                    signal: None,
                    timestamp: MachineTime::new(timestamp),
                    format: PixelFormat::Indexed8,
                    width: 2,
                    height: 1,
                    palette: Some(&[0x0000_00FF]),
                    pixels: &[0, 0],
                })
                .expect("blank frame");
        }
        assert_eq!(capture.last_painted_frame(), None);
        assert_eq!(capture.frames_seen(), 3);
    }

    /// A frame with no pixels is not evidence of painting.
    #[test]
    fn empty_frames_never_count_as_painted() {
        let mut capture = LatestFrameCapture::default();
        capture
            .push_frame(FramePacket {
                signal: None,
                timestamp: MachineTime::new(1),
                format: PixelFormat::Rgba8888,
                width: 0,
                height: 0,
                palette: None,
                pixels: &[],
            })
            .expect("empty frame");
        assert_eq!(capture.last_painted_frame(), None);
    }

    #[test]
    fn owned_capture_preserves_completed_field_identity() {
        let field = crate::VideoField {
            sequence: 12,
            parity: crate::FieldParity::Odd,
        };
        let pixels = [0_u8; 16];
        let frame = CapturedFrame::from_packet(FramePacket {
            timestamp: MachineTime::new(100),
            format: PixelFormat::Rgba8888,
            width: 2,
            height: 2,
            palette: None,
            pixels: &pixels,
            signal: Some(crate::SignalFrame {
                field: Some(field),
                encoding: crate::SignalEncoding::Rgb,
                timing: crate::SignalTiming {
                    pixel_hz: 14_187_580.0,
                    carrier_hz: 0.0,
                    line_pixels: 2,
                    first_pixel: 0,
                    first_line: 0,
                    phase_cycles: 0.0,
                },
                codes: &[],
                levels: &[],
            }),
        });
        assert_eq!(frame.signal.expect("signal").field, Some(field));
    }

    const MIDDLE: PictureArea = PictureArea {
        x: 1,
        y: 1,
        width: 2,
        height: 2,
    };

    #[test]
    fn a_crop_keeps_only_the_area_in_every_pixel_format() {
        let indices: Vec<u8> = (0..12).collect();
        let cropped = frame(PixelFormat::Indexed8, 4, 3, Some(&[0]), &indices)
            .cropped(MIDDLE)
            .into_owned();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(cropped.pixels, [5, 6, 9, 10]);

        let rgba: Vec<u8> = (0..12).flat_map(|pixel| [pixel; 4]).collect();
        let cropped = frame(PixelFormat::Rgba8888, 4, 3, None, &rgba)
            .cropped(MIDDLE)
            .into_owned();
        assert_eq!(
            cropped.pixels,
            [[5; 4], [6; 4], [9; 4], [10; 4]].concat(),
            "four bytes stay together"
        );
    }

    #[test]
    fn a_crop_takes_the_electrical_source_with_it() {
        let mut whole = frame(PixelFormat::Indexed8, 4, 3, Some(&[0]), &[0; 12]);
        whole.signal = Some(CapturedSignal {
            field: Some(crate::VideoField {
                sequence: 7,
                parity: FieldParity::Even,
            }),
            encoding: crate::SignalEncoding::Rgb,
            timing: crate::SignalTiming {
                pixel_hz: 1.0,
                carrier_hz: 0.0,
                line_pixels: 10,
                first_pixel: 3,
                first_line: 20,
                phase_cycles: 0.0,
            },
            codes: (0..12).collect(),
            levels: Vec::new(),
        });
        let signal = whole.cropped(MIDDLE).into_owned().signal.expect("signal");
        assert_eq!(signal.codes, [5, 6, 9, 10]);
        assert_eq!(
            (signal.timing.first_pixel, signal.timing.first_line),
            (4, 21)
        );
        assert_eq!(
            signal.field.expect("field").parity,
            FieldParity::Odd,
            "the field's rows are the odd ones once row 0 has gone"
        );
    }

    #[test]
    fn an_area_that_does_not_fit_leaves_the_frame_whole() {
        let whole = frame(PixelFormat::Indexed8, 4, 3, Some(&[0]), &[0; 12]);
        for area in [
            PictureArea { x: 3, ..MIDDLE },
            PictureArea { y: 2, ..MIDDLE },
            PictureArea { width: 0, ..MIDDLE },
            PictureArea {
                x: u32::MAX,
                ..MIDDLE
            },
        ] {
            assert_eq!(*whole.cropped(area), whole, "{area:?}");
        }
    }

    #[test]
    fn latest_frame_capture_encodes_indexed_png() {
        let mut capture = LatestFrameCapture::default();
        capture
            .push_frame(FramePacket {
                signal: None,
                timestamp: MachineTime::new(1),
                format: PixelFormat::Indexed8,
                width: 2,
                height: 1,
                palette: Some(&[0xFF0000FF, 0x00FF00FF]),
                pixels: &[0, 1],
            })
            .expect("frame capture should accept indexed frame");

        let png = capture.png_bytes().expect("png should encode");
        let decoder = png::Decoder::new(Cursor::new(png));
        let mut reader = decoder.read_info().expect("png should decode");
        // png 0.18 changed `output_buffer_size()` to return Option<usize>
        // (None when the frame size would overflow a usize). Our test
        // image is 2×1, so unwrapping is safe — the .expect surfaces a
        // clear panic if a future bump changes the semantics again.
        let mut buf = vec![
            0;
            reader
                .output_buffer_size()
                .expect("buffer size fits in usize")
        ];
        let info = reader
            .next_frame(&mut buf)
            .expect("png frame should decode");

        assert_eq!(info.width, 2);
        assert_eq!(info.height, 1);
        assert_eq!(&buf[..8], &[0xFF, 0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF]);
    }

    #[test]
    fn latest_frame_capture_rejects_missing_palette() {
        let mut capture = LatestFrameCapture::default();
        capture
            .push_frame(FramePacket {
                signal: None,
                timestamp: MachineTime::new(1),
                format: PixelFormat::Indexed8,
                width: 1,
                height: 1,
                palette: None,
                pixels: &[0],
            })
            .expect("frame capture should store the packet");

        let result = capture.png_bytes();
        assert!(matches!(result, Err(CaptureError::MissingPalette)));
    }

    #[test]
    fn audio_capture_encodes_wav() {
        let mut capture = AudioCapture::default();
        capture
            .push_audio(AudioPacket {
                timestamp: MachineTime::new(1),
                sample_rate: 44_100,
                channels: 1,
                samples: &[0.0, 1.0, -1.0],
            })
            .expect("audio capture should accept first packet");

        let wav = capture.wav_bytes().expect("wav should encode");
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
    }

    #[test]
    fn audio_capture_rejects_format_changes() {
        let mut capture = AudioCapture::default();
        capture
            .push_audio(AudioPacket {
                timestamp: MachineTime::new(1),
                sample_rate: 44_100,
                channels: 1,
                samples: &[0.0],
            })
            .expect("audio capture should accept first packet");

        let result = capture.push_audio(AudioPacket {
            timestamp: MachineTime::new(2),
            sample_rate: 48_000,
            channels: 1,
            samples: &[0.0],
        });

        assert!(matches!(result, Err(MachineError::Host { .. })));
    }

    /// The incrementally-streamed WAV is byte-for-byte identical to the
    /// one the in-memory encoder produces for the same samples — so the
    /// bounded-RAM path is a drop-in for the buffered one.
    #[test]
    fn wav_stream_writer_matches_buffered_encoder() {
        let samples: Vec<f32> = (0..1000).map(|i| (i as f32) / 500.0 - 1.0).collect();
        let sample_rate = 44_100;
        let channels = 2u8;

        let path = std::env::temp_dir().join(format!(
            "emu198x_wavstream_{}_{}.wav",
            std::process::id(),
            samples.len()
        ));

        let mut writer =
            WavStreamWriter::create(&path, sample_rate, channels).expect("create stream writer");
        // Append in several chunks — the streaming path must not depend on
        // seeing the whole stream at once.
        for chunk in samples.chunks(64) {
            writer.append(chunk).expect("append chunk");
        }
        let written = writer.finish().expect("finish patches the header");
        assert_eq!(written, samples.len() as u64);

        let streamed = std::fs::read(&path).expect("read streamed wav");
        let _ = std::fs::remove_file(&path);

        let buffered = CapturedAudio {
            sample_rate,
            channels,
            samples,
        }
        .wav_bytes();

        assert_eq!(
            streamed, buffered,
            "streamed WAV must equal the buffered encoder output"
        );
    }

    /// An empty recording still produces a valid (zero-data) WAV header.
    #[test]
    fn wav_stream_writer_finishes_empty() {
        let path = std::env::temp_dir().join(format!(
            "emu198x_wavstream_empty_{}.wav",
            std::process::id()
        ));
        let writer = WavStreamWriter::create(&path, 48_000, 1).expect("create");
        let written = writer.finish().expect("finish");
        let bytes = std::fs::read(&path).expect("read");
        let _ = std::fs::remove_file(&path);
        assert_eq!(written, 0);
        assert_eq!(bytes.len(), 44, "header-only WAV is 44 bytes");
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(&bytes[40..44], &0u32.to_le_bytes(), "zero data length");
    }
}
