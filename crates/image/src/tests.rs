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
