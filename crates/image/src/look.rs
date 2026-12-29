//! What a picture looks like, in a form that survives resizing and saving again: the picture
//! shrunk to a few hundred colours, and a short hash to find similar ones quickly.

use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek};
use std::sync::{Condvar, Mutex, PoisonError};

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader};
use image_hasher::{HashAlg, HasherConfig};

/// Raise this when looks are calculated differently.
pub const LOOK_VERSION: i64 = 1;

/// The shrunk picture has this many colours in each direction.
const SIDE: usize = 32;
const CELLS: usize = SIDE * SIDE;
/// Smaller pictures are icons, with too little to compare.
const MIN_SIDE: u32 = 48;
/// Brightness must vary at least this much (standard deviation), or the picture is nearly plain.
const MIN_CONTRAST: f32 = 4.0;
const MAX_PIXELS: u64 = 200_000_000;
/// For all pictures that are open at the same time.
const MAX_MEMORY: u64 = 1_500_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The size when the picture is held upright.
    pub width: u32,
    pub height: u32,
    /// The file holds more pictures: an animation, or further pages.
    pub has_more: bool,
    /// Similar pictures differ in only a few bits.
    pub hash: u64,
    /// A hash of all pixels, for formats that never lose any.
    pixels: Option<u64>,
    /// Red, green and blue for each cell, row by row.
    colours: Vec<u8>,
}

/// How different two looks are.
#[derive(Clone, Copy, Debug)]
pub struct Comparison {
    /// Whether width and height have the same proportions.
    pub same_shape: bool,
    /// The average difference in colour, from 0 to 255.
    pub average: f32,
    /// The difference in the place where it is largest.
    pub worst: f32,
    /// The same, but only for light and dark.
    pub worst_brightness: f32,
    /// How closely light and dark follow each other, up to 1. Ignores colours, brightness and
    /// contrast.
    pub pattern: f32,
    /// How differently strong the colours are. Large between a colour and a grey picture.
    pub colourfulness: f32,
}

pub enum LookError {
    Io(io::Error),
    /// Why the picture cannot be compared, for the user.
    Invalid(String),
}

impl From<io::Error> for LookError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Opens a picture and shrinks it. `None` if there is too little in it to compare, or if the
/// format is not supported.
pub fn look(file: &File) -> Result<Option<Look>, LookError> {
    let invalid = |e: image::ImageError| LookError::Invalid(format!("cannot be opened ({e})"));
    let mut source = BufReader::new(file);
    source.rewind()?;
    let reader = ImageReader::new(&mut source).with_guessed_format()?;
    let Some(format) = reader.format().filter(|format| is_supported(*format)) else {
        return Ok(None);
    };
    let (pixels, decoded) = {
        let decoder = reader.into_decoder().map_err(invalid)?;
        let (width, height) = decoder.dimensions();
        let pixels = u64::from(width) * u64::from(height);
        (pixels, decoder.total_bytes())
    };
    if pixels > MAX_PIXELS {
        return Err(LookError::Invalid("it has too many pixels".to_owned()));
    }
    let size = file.metadata()?.len();
    let _memory = Memory::reserve(size + decoded + pixels * 4);

    let mut bytes = Vec::with_capacity(size as usize);
    source.rewind()?;
    source.take(size).read_to_end(&mut bytes)?;
    let has_more = has_more(&bytes, format).map_err(invalid)?;
    let mut reader = ImageReader::with_format(Cursor::new(&bytes[..]), format);
    // Without its own limit, because the size was checked above.
    reader.no_limits();
    let mut decoder = reader.into_decoder().map_err(invalid)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let image = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    use ImageFormat::{Bmp, Png, Tiff};
    let keeps_pixels = matches!(format, Bmp | Png | Tiff);
    Ok(shrink(image, orientation, has_more, keeps_pixels))
}

fn is_supported(format: ImageFormat) -> bool {
    use ImageFormat::{Bmp, Gif, Jpeg, Png, Tiff, WebP};
    matches!(format, Bmp | Gif | Jpeg | Png | Tiff | WebP)
}

fn has_more(bytes: &[u8], format: ImageFormat) -> image::ImageResult<bool> {
    let source = Cursor::new(bytes);
    Ok(match format {
        ImageFormat::Gif => GifDecoder::new(source)?.into_frames().nth(1).is_some(),
        ImageFormat::Png => PngDecoder::new(source)?.is_apng()?,
        ImageFormat::WebP => WebPDecoder::new(source)?.has_animation(),
        ImageFormat::Tiff => has_second_page(bytes),
        _ => false,
    })
}

/// A TIFF starts with the position of its first page, which ends with that of the next one.
fn has_second_page(bytes: &[u8]) -> bool {
    let is_little_endian = bytes.starts_with(b"II");
    let number = |at: usize, length: usize| -> Option<usize> {
        let bytes = bytes.get(at..at.checked_add(length)?)?;
        let add = |n: usize, b: &u8| n << 8 | usize::from(*b);
        Some(if is_little_endian {
            bytes.iter().rev().fold(0, add)
        } else {
            bytes.iter().fold(0, add)
        })
    };
    let next = || {
        let first = number(4, 4)?;
        let entries = number(first, 2)?;
        number(first + 2 + entries * 12, 4)
    };
    next().is_some_and(|next| next != 0)
}

fn shrink(
    image: DynamicImage,
    orientation: Orientation,
    has_more: bool,
    keeps_pixels: bool,
) -> Option<Look> {
    let (mut width, mut height) = (image.width(), image.height());
    if width.min(height) < MIN_SIDE {
        return None;
    }
    let size = (width as usize, height as usize);
    let mut hasher = keeps_pixels.then(blake3::Hasher::new);
    let hasher_ref = hasher.as_mut();
    let colours = match &image {
        DynamicImage::ImageRgb8(image) => {
            average_cells(image.as_raw(), size, hasher_ref, |&[r, g, b]| [r, g, b])
        }
        DynamicImage::ImageLuma8(image) => {
            average_cells(image.as_raw(), size, hasher_ref, |&[l]| [l; 3])
        }
        // Transparent parts are shown on white.
        image => average_cells(
            image.to_rgba8().as_raw(),
            size,
            hasher_ref,
            |&[r, g, b, a]| {
                let a = u32::from(a);
                [r, g, b].map(|c| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8)
            },
        ),
    };
    let pixels = hasher.map(|hasher| {
        let hash = *hasher.finalize().as_bytes();
        u64::from_le_bytes(*hash.first_chunk().unwrap_or(&[0; 8]))
    });
    drop(image);
    let small = image::RgbImage::from_raw(SIDE as u32, SIDE as u32, colours)?;
    let mut small = DynamicImage::ImageRgb8(small);
    // Turning the small picture gives the same result as turning the large one.
    small.apply_orientation(orientation);
    use Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
    if matches!(
        orientation,
        Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH
    ) {
        std::mem::swap(&mut width, &mut height);
    }
    let colours = small.into_rgb8().into_raw();
    let brightness = brightness(&colours);
    if deviation(&brightness) < MIN_CONTRAST {
        return None;
    }
    let grey = brightness.iter().map(|b| b.round() as u8).collect();
    let grey = GrayImage::from_raw(SIDE as u32, SIDE as u32, grey)?;
    let hasher = HasherConfig::with_bytes_type::<[u8; 8]>()
        .hash_alg(HashAlg::Blockhash)
        .hash_size(8, 8)
        .to_hasher();
    let hash = u64::from_le_bytes(hasher.hash_image(&grey).into_inner());
    Some(Look {
        width,
        height,
        has_more,
        hash,
        pixels,
        colours,
    })
}

/// Averages the colours in each cell. Pixels on the border between two cells count for both, so
/// that every size of a picture gives the same result.
fn average_cells<const N: usize>(
    raw: &[u8],
    (width, height): (usize, usize),
    mut hasher: Option<&mut blake3::Hasher>,
    colour: impl Fn(&[u8; N]) -> [u8; 3],
) -> Vec<u8> {
    let columns = shares(width);
    let rows = shares(height);
    let mut sums = vec![[0f32; 3]; CELLS];
    let mut row_sums = vec![[0f32; 3]; SIDE];
    for (row, &(cell, first, second)) in raw.as_chunks::<N>().0.chunks_exact(width).zip(&rows) {
        if let Some(hasher) = &mut hasher {
            let row: Vec<u8> = row.iter().flat_map(&colour).collect();
            hasher.update(&row);
        }
        row_sums.fill([0.0; 3]);
        for (pixel, &(cell, first, second)) in row.iter().zip(&columns) {
            let colour = colour(pixel).map(f32::from);
            for (i, c) in colour.into_iter().enumerate() {
                row_sums[cell][i] += c * first;
                if second > 0.0 {
                    row_sums[cell + 1][i] += c * second;
                }
            }
        }
        for (x, sum) in row_sums.iter().enumerate() {
            for (i, c) in sum.iter().enumerate() {
                sums[cell * SIDE + x][i] += c * first;
                if second > 0.0 {
                    sums[(cell + 1) * SIDE + x][i] += c * second;
                }
            }
        }
    }
    let area = (width * height) as f32 / CELLS as f32;
    let average = |sum: f32| (sum / area).round().clamp(0.0, 255.0) as u8;
    sums.iter().flat_map(|sum| sum.map(average)).collect()
}

/// For each pixel along one side: its cell, its share in that cell, and its share in the next.
fn shares(length: usize) -> Vec<(usize, f32, f32)> {
    let cell_size = length as f64 / SIDE as f64;
    (0..length)
        .map(|pixel| {
            let cell = (pixel * SIDE / length).min(SIDE - 1);
            let border = (cell + 1) as f64 * cell_size;
            let over = ((pixel + 1) as f64 - border).max(0.0);
            let over = if cell + 1 < SIDE { over } else { 0.0 };
            (cell, (1.0 - over) as f32, over as f32)
        })
        .collect()
}

fn brightness(colours: &[u8]) -> Vec<f32> {
    let weigh = |c: &[u8; 3]| {
        let [r, g, b] = c.map(f32::from);
        0.299 * r + 0.587 * g + 0.114 * b
    };
    colours.as_chunks().0.iter().map(weigh).collect()
}

fn mean(values: &[f32]) -> f32 {
    values.iter().sum::<f32>() / values.len().max(1) as f32
}

fn deviation(values: &[f32]) -> f32 {
    let mean = mean(values);
    let squares: Vec<f32> = values.iter().map(|v| (v - mean).powi(2)).collect();
    self::mean(&squares).sqrt()
}

impl Look {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.width.to_le_bytes().to_vec();
        bytes.extend(self.height.to_le_bytes());
        bytes.push(u8::from(self.has_more));
        bytes.extend(self.hash.to_le_bytes());
        bytes.push(u8::from(self.pixels.is_some()));
        bytes.extend(self.pixels.unwrap_or_default().to_le_bytes());
        bytes.extend(&self.colours);
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (width, rest) = bytes.split_first_chunk()?;
        let (height, rest) = rest.split_first_chunk()?;
        let ([has_more], rest) = rest.split_first_chunk()?;
        let (hash, rest) = rest.split_first_chunk()?;
        let ([has_pixels], rest) = rest.split_first_chunk()?;
        let (pixels, colours) = rest.split_first_chunk()?;
        (colours.len() == CELLS * 3).then(|| Self {
            width: u32::from_le_bytes(*width),
            height: u32::from_le_bytes(*height),
            has_more: *has_more != 0,
            hash: u64::from_le_bytes(*hash),
            pixels: (*has_pixels != 0).then(|| u64::from_le_bytes(*pixels)),
            colours: colours.to_vec(),
        })
    }

    /// Whether some pixels differ although neither file can have lost any. Then neither is a copy
    /// of the other, even if the difference is as small as a clock in a screenshot.
    pub fn has_other_pixels(&self, other: &Self) -> bool {
        let same_size = (self.width, self.height) == (other.width, other.height);
        let pixels = self.pixels.zip(other.pixels);
        same_size && pixels.is_some_and(|(a, b)| a != b)
    }

    pub fn compare(&self, other: &Self) -> Comparison {
        // Each cell shows a mix of the picture around it, so the borders between cells matter
        // less when four cells are taken together.
        let difference = |cell: usize, colour: usize| {
            let at = cell * 3 + colour;
            f32::from(self.colours[at]) - f32::from(other.colours[at])
        };
        let (a, b) = (brightness(&self.colours), brightness(&other.colours));
        let (mut worst, mut worst_brightness) = (0f32, 0f32);
        for y in 0..SIDE - 1 {
            for x in 0..SIDE - 1 {
                let cell = y * SIDE + x;
                let cells = [cell, cell + 1, cell + SIDE, cell + SIDE + 1];
                let sum: f32 = cells.iter().map(|&cell| a[cell] - b[cell]).sum();
                worst_brightness = worst_brightness.max(sum.abs() / 4.0);
                for colour in 0..3 {
                    let sum: f32 = cells.iter().map(|&cell| difference(cell, colour)).sum();
                    worst = worst.max(sum.abs() / 4.0);
                }
            }
        }
        let all = (0..CELLS).flat_map(|cell| (0..3).map(move |colour| (cell, colour)));
        let sum: f32 = all
            .map(|(cell, colour)| difference(cell, colour).abs())
            .sum();
        let (mean_a, mean_b) = (mean(&a), mean(&b));
        let together = a.iter().zip(&b).map(|(a, b)| (a - mean_a) * (b - mean_b));
        let together = together.sum::<f32>() / CELLS as f32;
        Comparison {
            same_shape: self.has_shape_of(other),
            average: sum / (CELLS * 3) as f32,
            worst,
            worst_brightness,
            pattern: together / (deviation(&a) * deviation(&b)).max(1.0),
            colourfulness: (self.colourfulness() - other.colourfulness()).abs(),
        }
    }

    /// Resizing rounds width and height to whole pixels.
    fn has_shape_of(&self, other: &Self) -> bool {
        let shape = |look: &Self| look.width as f32 / look.height as f32;
        let shortest = [self.width, self.height, other.width, other.height]
            .into_iter()
            .min()
            .unwrap_or(1);
        let rounding = 1.5 / shortest as f32;
        (shape(self) / shape(other) - 1.0).abs() <= rounding + 0.002
    }

    fn colourfulness(&self) -> f32 {
        let strength =
            |c: &[u8; 3]| f32::from(c.iter().max().unwrap_or(&0) - c.iter().min().unwrap_or(&0));
        mean(
            &self
                .colours
                .as_chunks()
                .0
                .iter()
                .map(strength)
                .collect::<Vec<_>>(),
        )
    }
}

/// Memory promised to pictures that are being opened. Others wait until there is enough.
struct Memory(u64);

static USED: Mutex<u64> = Mutex::new(0);
static FREED: Condvar = Condvar::new();

impl Memory {
    fn reserve(bytes: u64) -> Self {
        // One picture alone may always go ahead.
        let bytes = bytes.min(MAX_MEMORY);
        let mut used = USED.lock().unwrap_or_else(PoisonError::into_inner);
        while *used + bytes > MAX_MEMORY {
            used = FREED.wait(used).unwrap_or_else(PoisonError::into_inner);
        }
        *used += bytes;
        Self(bytes)
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        *USED.lock().unwrap_or_else(PoisonError::into_inner) -= self.0;
        FREED.notify_all();
    }
}
