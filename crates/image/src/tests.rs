use xtask::pictures::{self, Kind};

use super::*;

#[test]
fn hashes_follow_the_labels() {
    for seed in 1..=3 {
        let set = pictures::generate(seed);
        for (i, a) in set.iter().enumerate() {
            let read_a = read(&a.bytes);
            assert_eq!(read_a.is_err(), a.kind == Kind::Bad, "{}", a.path);
            for b in &set[i + 1..] {
                let (Ok(Picture { hash: Some(x), .. }), Ok(Picture { hash: Some(y), .. })) =
                    (&read_a, read(&b.bytes))
                else {
                    continue;
                };
                assert_eq!(*x == y, a.picture == b.picture, "{} / {}", a.path, b.path);
            }
        }
    }
}

#[test]
fn reads_the_details() {
    let set = pictures::generate(1);
    let find = |name: &str| {
        let file = set.iter().find(|file| file.path.ends_with(name)).unwrap();
        read(&file.bytes).unwrap()
    };
    let camera = find("photo1/IMG_0001.jpg");
    assert_eq!((camera.width, camera.height), (64, 48));
    assert_eq!(camera.taken.as_deref(), Some("2021-07-01 12:30:45"));
    let stripped = find("photo1/no details.jpg");
    assert_eq!((stripped.width, stripped.height), (64, 48));
    assert_eq!((stripped.taken, stripped.details), (None, 0));
    assert!(camera.details > 3);
    assert!(find("photo1/captioned.jpg").details > camera.details);
    assert_eq!(find("drawing1/drawing.png").width, 64);
}

#[test]
fn details_are_the_same_without_the_picture_data() {
    for file in pictures::generate(1) {
        // For other formats, only the quick way knows the size.
        if file.kind == Kind::ExactOnly {
            continue;
        }
        let expected = read(&file.bytes).map(|picture| Picture {
            hash: None,
            ..picture
        });
        let quick = read_details(&mut std::io::Cursor::new(&file.bytes));
        if let Ok(expected) = expected {
            assert_eq!(quick.unwrap(), expected, "{}", file.path);
        }
    }
}

/// Damaged files must give an error or a hash, but never a crash or an endless loop.
#[test]
fn survives_damage() {
    let set = pictures::generate(1);
    for file in set.iter().filter(|file| file.kind != Kind::Bad) {
        for length in 0..file.bytes.len().min(1500) {
            let _ = read(&file.bytes[..length]);
            let _ = read_details(&mut std::io::Cursor::new(&file.bytes[..length]));
        }
        for at in 0..file.bytes.len().min(1500) {
            for value in [0x00, 0x7F, 0xD9, 0xFF] {
                let mut bytes = file.bytes.clone();
                bytes[at] = value;
                let _ = read(&bytes);
                let _ = read_details(&mut std::io::Cursor::new(&bytes));
            }
        }
    }
}

fn look_at(bytes: &[u8]) -> Result<Option<Look>, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("dupfinder-look-{}-{id}", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let result = look(&std::fs::File::open(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    result.map_err(|e| match e {
        LookError::Io(e) => e.to_string(),
        LookError::Invalid(reason) => reason,
    })
}

#[test]
fn damaged_pictures_do_not_crash() {
    let set = pictures::generate(1);
    for name in ["photo1/IMG_0001.jpg", "drawing1/with details.png"] {
        let file = set.iter().find(|file| file.path == name).unwrap();
        assert!(look_at(&file.bytes).unwrap().is_some());
        for at in (0..file.bytes.len()).step_by(file.bytes.len() / 150) {
            let _ = look_at(&file.bytes[..at]);
            let mut bytes = file.bytes.clone();
            bytes[at] ^= 0xFF;
            let _ = look_at(&bytes);
        }
    }
}

#[test]
fn animations_and_icons_are_noticed() {
    use image::codecs::gif::GifEncoder;
    let frame = |shift: u32| {
        let paint = |x: u32, y: u32| image::Rgba([(x * 2) as u8, (y * 2) as u8, shift as u8, 255]);
        image::Frame::new(image::RgbaImage::from_fn(100, 80, paint))
    };
    for frames in 1..=2 {
        let mut bytes = Vec::new();
        let mut encoder = GifEncoder::new(&mut bytes);
        encoder
            .encode_frames((0..frames).map(|n| frame(n * 200)))
            .unwrap();
        drop(encoder);
        let found = look_at(&bytes).unwrap().unwrap();
        assert_eq!(
            (found.width, found.height, found.has_more),
            (100, 80, frames == 2)
        );
        assert_eq!(Look::from_bytes(&found.to_bytes()), Some(found));
    }
    let mut icon = std::io::Cursor::new(Vec::new());
    let picture = image::imageops::resize(frame(0).buffer(), 32, 32, image::imageops::Nearest);
    picture
        .write_to(&mut icon, image::ImageFormat::Png)
        .unwrap();
    assert_eq!(look_at(icon.get_ref()), Ok(None));
    assert_eq!(look_at(b"\0\0\0\x18ftypheic"), Ok(None));
}

/// Whatever changes in the picture data also changes the hash.
#[test]
fn every_byte_of_the_picture_counts() {
    let set = pictures::generate(1);
    for name in ["photo1/no details.jpg", "drawing1/drawing.png"] {
        let file = set.iter().find(|file| file.path.ends_with(name)).unwrap();
        let expected = read(&file.bytes).unwrap().hash;
        for at in (file.bytes.len() / 2)..file.bytes.len() - 20 {
            let mut bytes = file.bytes.clone();
            bytes[at] ^= 0x10;
            let changed = read(&bytes).map(|picture| picture.hash);
            assert_ne!(changed, Ok(expected), "{name} at {at}");
        }
    }
}
