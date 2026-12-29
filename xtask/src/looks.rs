//! Generates pictures with some detail in them, each with resized, saved again and converted
//! copies, and with look-alikes.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rayon::prelude::*;

use crate::Result;
use crate::pictures::{Exif, exif_segment};
use crate::synth::Rng;

pub struct File {
    /// With `/` between folders.
    pub path: String,
    pub bytes: Vec<u8>,
    /// Files with another scene show something else, and must not match.
    pub scene: usize,
    /// Files with the same scene and look are copies. Those with another look are look-alikes,
    /// which can be Possible at most.
    pub look: usize,
}

const WIDTH: u32 = 1000;
const HEIGHT: u32 = 750;

pub fn generate(seed: u64, scenes: usize) -> Result<Vec<File>> {
    let files: Result<Vec<Vec<File>>> = (0..scenes)
        .into_par_iter()
        .map(|scene| {
            if scene % 5 == 4 {
                document(seed, scene)
            } else {
                photo(seed, scene)
            }
        })
        .collect();
    let mut files: Vec<File> = files?.into_iter().flatten().collect();
    // Pictures with little in them. None of them may match.
    for n in 0..6u32 {
        let grey = 250 - n as u8;
        let mut plain = RgbImage::from_pixel(400 + n, 300, Rgb([grey; 3]));
        if n % 2 == 1 {
            plain.put_pixel(n * 30, 40, Rgb([0; 3]));
        }
        files.push(File {
            path: format!("plain/{n}.png"),
            bytes: save(&plain, ImageFormat::Png)?,
            scene: scenes + n as usize,
            look: 0,
        });
    }
    Ok(files)
}

fn photo(seed: u64, scene: usize) -> Result<Vec<File>> {
    let painter = Scene::new(seed, scene);
    let original = painter.paint(&View::default());
    let mut set = Set::new(scene);
    let taken = format!("2023:06:{:02} 10:20:30", scene % 28 + 1);
    let camera = Exif {
        taken: Some(&taken),
        taken_part: Some("125"),
        camera: Some("Test Camera"),
        orientation: 1,
        ..Exif::default()
    };
    let details = exif_segment(&camera);
    let as_photo = |picture: &RgbImage, quality| -> Result<Vec<u8>> {
        Ok(with(&jpeg(picture, quality)?, &details))
    };
    set.add("IMG_0100.jpg", as_photo(&original, 92)?);
    copies(&mut set, &original, &details)?;
    // Turned pixels, and a note that says how to turn them back.
    let turned = image::imageops::rotate270(&original);
    let note = exif_segment(&Exif {
        orientation: 6,
        ..camera
    });
    set.add("copies/turned.jpg", with(&jpeg(&turned, 88)?, &note));

    // Taken right after the first one.
    let next = |n: i32| View {
        shift: (f64::from(n) * 0.006, f64::from(n) * 0.003),
        moved: f64::from(n) * 0.02,
        noise: n as u64,
        without_object: false,
    };
    set.look += 1;
    let later = Exif {
        taken_part: Some("375"),
        ..camera
    };
    let burst = painter.paint(&next(1));
    set.add(
        "burst/a.jpg",
        with(&jpeg(&burst, 92)?, &exif_segment(&later)),
    );
    set.look += 1;
    let taken = taken.replace(":30", ":31");
    let later = Exif {
        taken: Some(&taken),
        ..camera
    };
    // Hardly anything moved, so only the time tells.
    let still = painter.paint(&View {
        noise: 9,
        ..View::default()
    });
    set.add(
        "burst/b.jpg",
        with(&jpeg(&still, 92)?, &exif_segment(&later)),
    );
    // Also without a time.
    set.look += 1;
    set.add("burst/no time.jpg", jpeg(&painter.paint(&next(2)), 85)?);

    set.look += 1;
    let without = painter.paint(&View {
        without_object: true,
        ..View::default()
    });
    set.add("changed/retouched.jpg", as_photo(&without, 90)?);
    set.look += 1;
    let mut captioned = original.clone();
    write_words(
        &mut captioned,
        &mut Rng::new(seed, 77),
        (80, 660),
        420,
        [255; 3],
    );
    set.add("changed/captioned.jpg", as_photo(&captioned, 90)?);
    set.look += 1;
    let mut filtered = original.clone();
    for pixel in filtered.pixels_mut() {
        let [r, g, b] = pixel.0.map(f32::from);
        pixel.0 = [r * 1.15 + 8.0, g * 1.05, b * 0.85].map(|c| c.min(255.0) as u8);
    }
    set.add("changed/filter.jpg", as_photo(&filtered, 90)?);
    set.look += 1;
    let grey = DynamicImage::ImageRgb8(original).to_luma8();
    let grey = DynamicImage::ImageLuma8(grey).to_rgb8();
    set.add("changed/grey.jpg", as_photo(&grey, 90)?);
    Ok(set.files)
}

/// Copies that must be found.
fn copies(set: &mut Set, original: &RgbImage, details: &[u8]) -> Result<()> {
    let resized = |share: f64, filter| {
        let size = |length: u32| (f64::from(length) * share).round() as u32;
        image::imageops::resize(original, size(WIDTH), size(HEIGHT), filter)
    };
    let half = resized(0.5, FilterType::Lanczos3);
    set.add("copies/half.jpg", with(&jpeg(&half, 82)?, details));
    let quarter = resized(0.25, FilterType::Triangle);
    set.add("copies/quarter.jpg", jpeg(&quarter, 80)?);
    set.add(
        "copies/chat.jpg",
        jpeg(&resized(0.64, FilterType::CatmullRom), 60)?,
    );
    set.add(
        "copies/larger.jpg",
        jpeg(&resized(1.5, FilterType::CatmullRom), 85)?,
    );
    set.add(
        "copies/fast.png",
        save(&resized(0.37, FilterType::Nearest), ImageFormat::Png)?,
    );
    set.add("copies/worse.jpg", with(&jpeg(original, 50)?, details));
    set.add("copies/bad.jpg", jpeg(original, 25)?);
    for (name, format) in [
        ("whole.png", ImageFormat::Png),
        ("whole.webp", ImageFormat::WebP),
        ("whole.bmp", ImageFormat::Bmp),
        ("whole.tif", ImageFormat::Tiff),
    ] {
        set.add(&format!("copies/{name}"), save(original, format)?);
    }
    set.add("copies/half.gif", save(&half, ImageFormat::Gif)?);
    Ok(())
}

/// A page of text. Another page of the same document is a look-alike.
fn document(seed: u64, scene: usize) -> Result<Vec<File>> {
    let mut set = Set::new(scene);
    let page = |page: u64| {
        let mut rng = Rng::new(seed, 9000 + scene as u64 * 10 + page);
        let mut look = Rng::new(seed, 8000 + scene as u64);
        let mut picture = RgbImage::from_pixel(WIDTH, HEIGHT, Rgb([252, 252, 250]));
        let margin = 60 + look.below(80) as u32;
        let line = 26 + look.below(12) as u32;
        let mut y = 60 + look.below(60) as u32;
        while y + 60 < HEIGHT {
            // Paragraphs end early.
            let width = if rng.chance(0.2) {
                300
            } else {
                WIDTH - 2 * margin
            };
            write_words(&mut picture, &mut rng, (margin, y), width, [40; 3]);
            y += line;
        }
        picture
    };
    let first = page(0);
    set.add("page.png", save(&first, ImageFormat::Png)?);
    copies(&mut set, &first, &[])?;
    for n in 1..4 {
        set.look += 1;
        set.add(&format!("pages/{n}.png"), save(&page(n), ImageFormat::Png)?);
    }
    Ok(set.files)
}

/// Two screenshots that only differ in a clock.
pub fn screenshots(seed: u64) -> Result<[Vec<u8>; 2]> {
    let mut picture = Scene::new(seed, 0).paint(&View::default());
    let first = save(&picture, ImageFormat::Png)?;
    let mut rng = Rng::new(seed, 88);
    write_words(&mut picture, &mut rng, (950, 730), 14, [90; 3]);
    Ok([first, save(&picture, ImageFormat::Png)?])
}

struct Set {
    files: Vec<File>,
    scene: usize,
    look: usize,
}

impl Set {
    fn new(scene: usize) -> Self {
        Self {
            files: Vec::new(),
            scene,
            look: 0,
        }
    }

    fn add(&mut self, name: &str, bytes: Vec<u8>) {
        self.files.push(File {
            path: format!("scene{}/{name}", self.scene),
            bytes,
            scene: self.scene,
            look: self.look,
        });
    }
}

fn save(picture: &RgbImage, format: ImageFormat) -> Result<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    if format == ImageFormat::Gif {
        DynamicImage::ImageRgb8(picture.clone()).write_to(&mut bytes, format)?;
    } else {
        picture.write_to(&mut bytes, format)?;
    }
    Ok(bytes.into_inner())
}

fn jpeg(picture: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, quality).encode_image(picture)?;
    Ok(bytes)
}

/// Puts camera details into a JPEG.
fn with(jpeg: &[u8], details: &[u8]) -> Vec<u8> {
    [&jpeg[..2], details, &jpeg[2..]].concat()
}

/// Draws a line of small strokes that look like words from a distance.
fn write_words(
    picture: &mut RgbImage,
    rng: &mut Rng,
    (left, top): (u32, u32),
    width: u32,
    colour: [u8; 3],
) {
    let mut x = left;
    while x < left + width {
        for _ in 0..2 + rng.below(8) {
            for y in 0..14 {
                for dx in 0..7 {
                    if rng.chance(0.45) && x + dx < left + width && x + dx < picture.width() {
                        picture.put_pixel(x + dx, top + y, Rgb(colour));
                    }
                }
            }
            x += 9;
        }
        x += 10;
    }
}

/// How a scene is seen in one picture.
#[derive(Default)]
struct View {
    /// How far the camera moved, as a share of the width.
    shift: (f64, f64),
    /// How far one object moved.
    moved: f64,
    noise: u64,
    without_object: bool,
}

struct Object {
    x: f64,
    y: f64,
    size: f64,
    is_round: bool,
    colour: [f64; 3],
}

struct Scene {
    seed: u64,
    sky: [[f64; 3]; 2],
    ground: [f64; 3],
    horizon: f64,
    hills: f64,
    objects: Vec<Object>,
}

impl Scene {
    fn new(seed: u64, number: usize) -> Self {
        let mut rng = Rng::new(seed, 100 + number as u64);
        let mut colour = |low: f64, high: f64| [0; 3].map(|_| rng.between(low, high));
        let sky = [colour(90.0, 250.0), colour(60.0, 230.0)];
        let ground = colour(20.0, 150.0);
        let objects = (0..7)
            .map(|_| Object {
                x: rng.between(0.08, 0.92),
                y: rng.between(0.08, 0.68),
                size: rng.between(0.03, 0.1),
                is_round: rng.chance(0.5),
                colour: [0; 3].map(|_| rng.between(0.0, 255.0)),
            })
            .collect();
        Self {
            seed: rng.bits(),
            sky,
            ground,
            horizon: rng.between(0.25, 0.55),
            hills: rng.between(0.05, 0.25),
            objects,
        }
    }

    fn paint(&self, view: &View) -> RgbImage {
        let mut rng = Rng::new(self.seed, view.noise);
        RgbImage::from_fn(WIDTH, HEIGHT, |x, y| {
            let at = |pixel: u32, shift: f64| f64::from(pixel) / f64::from(WIDTH) + shift;
            let colour = self.colour(at(x, view.shift.0), at(y, view.shift.1), view);
            let noise = rng.between(-6.0, 6.0);
            Rgb(colour.map(|c| (c + noise).clamp(0.0, 255.0) as u8))
        })
    }

    fn colour(&self, x: f64, y: f64, view: &View) -> [f64; 3] {
        for (n, object) in self.objects.iter().enumerate() {
            let moved = if n == 0 { view.moved } else { 0.0 };
            if n == 1 && view.without_object {
                continue;
            }
            let (dx, dy) = (x - object.x - moved, y - object.y);
            let inside = if object.is_round {
                dx.hypot(dy) < object.size
            } else {
                dx.abs().max(dy.abs()) < object.size
            };
            if inside {
                let light = 1.0 - (dx + dy) / object.size * 0.2;
                return object.colour.map(|c| c * light);
            }
        }
        let hills = self.horizon + self.hills * (self.texture(x * 3.0, 7.0) - 0.5);
        if y < hills {
            let cloud = self.texture(x * 5.0, y * 9.0) * 50.0 - 25.0;
            let down = y / hills;
            return [0, 1, 2]
                .map(|i| self.sky[0][i] * (1.0 - down) + self.sky[1][i] * down + cloud);
        }
        let grass = 0.5 + self.texture(x * 40.0, y * 40.0) * 0.5 + self.texture(x * 6.0, y * 8.0);
        self.ground.map(|c| c * grass)
    }

    /// Smooth random values between 0 and 1.
    fn texture(&self, x: f64, y: f64) -> f64 {
        let (left, top) = (x.floor(), y.floor());
        let smooth = |t: f64| t * t * (3.0 - 2.0 * t);
        let (dx, dy) = (smooth(x - left), smooth(y - top));
        let corner = |right: f64, down: f64| {
            let (x, y) = ((left + right) as i64 as u64, (top + down) as i64 as u64);
            let mixed = (self.seed ^ x.wrapping_mul(0x9E37_79B9_7F4A_7C15))
                .wrapping_add(y.wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
            let mixed = (mixed ^ mixed >> 31).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            (mixed >> 40) as f64 / f64::from(1 << 24)
        };
        let upper = corner(0.0, 0.0) * (1.0 - dx) + corner(1.0, 0.0) * dx;
        let lower = corner(0.0, 1.0) * (1.0 - dx) + corner(1.0, 1.0) * dx;
        upper * (1.0 - dy) + lower * dy
    }
}
