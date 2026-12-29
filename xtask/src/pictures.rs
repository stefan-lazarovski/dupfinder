//! Generates small labelled pictures: copies, copies with other details, and look-alikes.

use crate::synth::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Copies with other details can be recognised.
    Full,
    /// Only exact copies can be found.
    ExactOnly,
    /// Not usable as a picture.
    Bad,
}

pub struct File {
    /// With `/` between folders.
    pub path: String,
    pub bytes: Vec<u8>,
    pub kind: Kind,
    /// Files with the same number look the same. Those with the same bytes are Identical.
    pub picture: usize,
}

const WIDTH: usize = 64;
const HEIGHT: usize = 48;

pub fn generate(seed: u64) -> Vec<File> {
    let mut set = Set::default();
    for n in 1..=3 {
        photo(&mut set, &format!("photo{n}"), &blocks(seed, n));
        drawing(&mut set, &format!("drawing{n}"), &blocks(seed, n + 100));
    }
    for (name, bytes) in [
        ("a.gif", &b"GIF89a"[..]),
        ("b.bmp", b"BM"),
        ("c.tif", b"II*\0"),
    ] {
        let bytes = [bytes, name.as_bytes(), &[7; 40]].concat();
        set.next(Kind::ExactOnly);
        set.add(&format!("other/{name}"), bytes.clone());
        set.add(&format!("other/copy/{name}"), bytes.clone());
        set.next(Kind::ExactOnly);
        set.add(
            &format!("other/changed/{name}"),
            [&bytes[..], b"x"].concat(),
        );
    }
    let whole = jpeg(&blocks(seed, 50), &[]);
    let png = png(&blocks(seed, 51), &[]);
    for (name, bytes) in [
        ("empty.jpg", vec![]),
        ("text.jpg", b"This is not a picture.".to_vec()),
        ("cut off.jpg", whole[..whole.len() - 30].to_vec()),
        ("cut off.png", png[..png.len() - 30].to_vec()),
        (
            "only details.jpg",
            [
                &[0xFF, 0xD8],
                &exif_segment(&Exif::default())[..],
                &[0xFF, 0xD9],
            ]
            .concat(),
        ),
    ] {
        set.next(Kind::Bad);
        set.add(&format!("broken/{name}"), bytes);
    }
    set.files
}

/// A small photo. Every number gives another one.
pub fn numbered(n: u64) -> Vec<u8> {
    jpeg(&blocks(0, 1000 + n), &[])
}

#[derive(Default)]
struct Set {
    files: Vec<File>,
    picture: usize,
    kind: Option<Kind>,
}

impl Set {
    /// The following files show another picture.
    fn next(&mut self, kind: Kind) {
        self.picture += 1;
        self.kind = Some(kind);
    }

    fn add(&mut self, path: &str, bytes: Vec<u8>) {
        self.files.push(File {
            path: path.to_owned(),
            bytes,
            kind: self.kind.unwrap_or(Kind::Full),
            picture: self.picture,
        });
    }
}

type Blocks = Vec<[u8; 3]>;

/// A random colour for every 8 x 8 pixels.
fn blocks(seed: u64, n: u64) -> Blocks {
    let mut rng = Rng::new(seed, 5000 + n);
    let count = WIDTH / 8 * (HEIGHT / 8);
    (0..count)
        .map(|_| [0; 3].map(|_| rng.below(256) as u8))
        .collect()
}

fn photo(set: &mut Set, folder: &str, blocks: &Blocks) {
    let camera = Exif {
        taken: Some("2021:07:01 12:30:45"),
        camera: Some("Test Camera"),
        orientation: 1,
        colour_space: 1,
        ..Exif::default()
    };
    let details = exif_segment(&camera);
    let xmp = |text: &str| {
        let body = format!("http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>{text}</x:xmpmeta>");
        segment(0xE1, body.as_bytes())
    };
    let original = jpeg(blocks, std::slice::from_ref(&details));

    set.next(Kind::Full);
    let mut same = |name: &str, bytes: Vec<u8>| set.add(&format!("{folder}/{name}"), bytes);
    same("IMG_0001.jpg", original.clone());
    same("backup/IMG_0001.JPG", original.clone());
    same("IMG_0001 (1).jpeg", original.clone());
    same("no details.jpg", jpeg(blocks, &[]));
    let big_endian = Exif {
        big_endian: true,
        ..camera
    };
    same(
        "other program.jpg",
        jpeg(blocks, &[exif_segment(&big_endian)]),
    );
    let other_date = Exif {
        taken: Some("2022:01:01 00:00:00"),
        ..camera
    };
    same("other date.jpg", jpeg(blocks, &[exif_segment(&other_date)]));
    let caption = xmp("<dc:description>On the beach</dc:description>");
    let iptc = segment(0xED, b"Photoshop 3.0\x008BIM\x04\x04\0\0\0\0\0\x04beach");
    let comment = segment(0xFE, b"a comment");
    same(
        "captioned.jpg",
        jpeg(blocks, &[details.clone(), caption, iptc, comment]),
    );
    let upright = xmp("<rdf:Description tiff:Orientation=\"1\"/>");
    same("upright.jpg", jpeg(blocks, &[details.clone(), upright]));
    let preview = segment(0xE0, b"JFXX\0\x13small");
    same("preview.jpg", jpeg(blocks, &[preview]));

    // Look-alikes: the same picture data, but shown in another way, or with something attached.
    let rotated = exif_segment(&Exif {
        orientation: 6,
        ..camera
    });
    let adobe_rgb = exif_segment(&Exif {
        colour_space: 0xFFFF,
        ..camera
    });
    let mut unreadable = exif_segment(&camera);
    unreadable.truncate(40);
    unreadable[3] = 38;
    let profile = segment(0xE2, b"ICC_PROFILE\0\x01\x01some colours");
    let with_rest = |rest: &[u8]| [&jpeg(blocks, std::slice::from_ref(&details)), rest].concat();
    for (name, bytes) in [
        ("rotated.jpg", jpeg(blocks, &[rotated])),
        (
            "rotated in xmp.jpg",
            jpeg(blocks, &[xmp("<tiff:Orientation>8</tiff:Orientation>")]),
        ),
        ("adobe rgb.jpg", jpeg(blocks, &[adobe_rgb])),
        ("unreadable details.jpg", jpeg(blocks, &[unreadable])),
        ("profile.jpg", jpeg(blocks, &[profile])),
        (
            "hdr.jpg",
            jpeg(blocks, &[xmp("<hdrgm:Version>1.0</hdrgm:Version>")]),
        ),
        (
            "unknown part.jpg",
            jpeg(blocks, &[segment(0xEB, b"new in 2030")]),
        ),
        ("with video.jpg", with_rest(b"\0\0\0\x18ftypmp42")),
        ("with other video.jpg", with_rest(b"\0\0\0\x18ftypqt  ")),
    ] {
        set.next(Kind::Full);
        set.add(&format!("{folder}/look-alikes/{name}"), bytes);
    }
    let mut changed = blocks.clone();
    changed[20][0] ^= 0x40;
    set.next(Kind::Full);
    set.add(
        &format!("{folder}/look-alikes/one spot.jpg"),
        jpeg(&changed, &[details]),
    );
}

fn drawing(set: &mut Set, folder: &str, blocks: &Blocks) {
    let original = png(blocks, &[]);
    set.next(Kind::Full);
    let mut same = |name: &str, bytes: Vec<u8>| set.add(&format!("{folder}/{name}"), bytes);
    same("drawing.png", original.clone());
    same("backup/drawing.png", original.clone());
    same("wrong name.jpg", original.clone());
    same(
        "titled.png",
        png(blocks, &[(b"tEXt", b"Title\0My drawing")]),
    );
    same(
        "saved later.png",
        png(blocks, &[(b"tIME", &[7, 230, 1, 1, 0, 0, 0])]),
    );
    let details = exif(&Exif {
        taken: Some("2021:07:01 12:30:45"),
        ..Exif::default()
    });
    same("with details.png", png(blocks, &[(b"eXIf", &details)]));
    let xmp = b"XML:com.adobe.xmp\0\0\0\0\0<dc:title>My drawing</dc:title>";
    same("captioned.png", png(blocks, &[(b"iTXt", xmp)]));

    let rotated = exif(&Exif {
        orientation: 3,
        ..Exif::default()
    });
    for (name, bytes) in [
        ("rotated.png", png(blocks, &[(b"eXIf", &rotated)])),
        (
            "transparent.png",
            png(blocks, &[(b"tRNS", &[0, 1, 0, 2, 0, 3])]),
        ),
        ("profile.png", png(blocks, &[(b"iCCP", b"name\0\0colours")])),
        ("gamma.png", png(blocks, &[(b"gAMA", &[0, 0, 0xB1, 0x8F])])),
        (
            "unknown part.png",
            png(blocks, &[(b"neWp", b"new in 2030")]),
        ),
        ("with rest.png", [&original[..], b"rest"].concat()),
        ("as photo.jpg", jpeg(blocks, &[])),
    ] {
        set.next(Kind::Full);
        set.add(&format!("{folder}/look-alikes/{name}"), bytes);
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Exif<'a> {
    pub big_endian: bool,
    pub taken: Option<&'a str>,
    /// Parts of a second, with three digits.
    pub taken_part: Option<&'a str>,
    pub camera: Option<&'a str>,
    /// 0 leaves it out.
    pub orientation: u16,
    pub colour_space: u16,
}

/// Camera details in TIFF form.
fn exif(details: &Exif) -> Vec<u8> {
    let u16s = |n: u16| {
        if details.big_endian {
            n.to_be_bytes()
        } else {
            n.to_le_bytes()
        }
    };
    let u32s = |n: u32| {
        if details.big_endian {
            n.to_be_bytes()
        } else {
            n.to_le_bytes()
        }
    };
    let short = |tag: u16, value: u16| {
        let value = [u16s(value), [0; 2]].concat();
        (tag, 3u16, 1u32, value)
    };
    let text = |tag: u16, text: &str| {
        let value = [text.as_bytes(), b"\0"].concat();
        (tag, 2u16, value.len() as u32, value)
    };
    // Lists the entries at `at`, with long values after them.
    let list = |entries: Vec<(u16, u16, u32, Vec<u8>)>, at: usize| {
        let mut bytes = u16s(entries.len() as u16).to_vec();
        let mut values = Vec::new();
        let values_at = at + 2 + entries.len() * 12 + 4;
        for (tag, kind, count, value) in entries {
            bytes.extend([u16s(tag), u16s(kind)].concat());
            bytes.extend(u32s(count));
            if value.len() == 4 {
                bytes.extend(value);
            } else {
                bytes.extend(u32s((values_at + values.len()) as u32));
                values.extend(value);
            }
        }
        [bytes, vec![0; 4], values].concat()
    };
    let mut inner = Vec::new();
    inner.extend(details.taken.map(|taken| text(0x9003, taken)));
    inner.extend(details.taken_part.map(|part| text(0x9291, part)));
    if details.colour_space != 0 {
        inner.push(short(0xA001, details.colour_space));
    }
    let main = |inner_at: usize| {
        let mut entries = Vec::new();
        entries.extend(details.camera.map(|camera| text(0x0110, camera)));
        if details.orientation != 0 {
            entries.push(short(0x0112, details.orientation));
        }
        entries.push((0x8769, 4, 1, u32s(inner_at as u32).to_vec()));
        list(entries, 8)
    };
    let inner_at = 8 + main(0).len();
    let start = if details.big_endian {
        b"MM\0*"
    } else {
        b"II*\0"
    };
    [
        &start[..],
        &u32s(8),
        &main(inner_at),
        &list(inner, inner_at),
    ]
    .concat()
}

pub(crate) fn exif_segment(details: &Exif) -> Vec<u8> {
    segment(0xE1, &[b"Exif\0\0", &exif(details)[..]].concat())
}

fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let length = (body.len() as u16 + 2).to_be_bytes();
    [&[0xFF, marker], &length[..], body].concat()
}

/// A real JPEG that any program can show. Every 8 x 8 pixels have one colour, which keeps the
/// encoder short.
fn jpeg(blocks: &Blocks, extra: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    out.extend(segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
    out.extend(extra.concat());
    let mut table = [1; 65];
    (table[0], table[1]) = (0, 8);
    out.extend(segment(0xDB, &table));
    let [h, w] = [HEIGHT, WIDTH].map(|n| (n as u16).to_be_bytes());
    let size = [&[8][..], &h, &w, &[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]].concat();
    out.extend(segment(0xC0, &size));
    // The colour codes have 4 bits each: the number of bits that follow.
    let mut codes = vec![0x00, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    codes.extend(0..12);
    out.extend(segment(0xC4, &codes));
    // The only code for details inside a block: there are none.
    out.extend(segment(
        0xC4,
        &[0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ));
    out.extend(segment(0xDA, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]));

    let mut bits: Vec<bool> = Vec::new();
    let mut push =
        |value: i32, count: u32| bits.extend((0..count).rev().map(|i| value >> i & 1 == 1));
    let mut last = [0; 3];
    for block in blocks {
        for (colour, last) in block.iter().zip(&mut last) {
            let value = i32::from(*colour) - 128;
            let difference = value - *last;
            *last = value;
            let count = 32 - difference.unsigned_abs().leading_zeros();
            push(count as i32, 4);
            push(
                if difference < 0 {
                    difference + (1 << count) - 1
                } else {
                    difference
                },
                count,
            );
            push(0, 1);
        }
    }
    while !bits.len().is_multiple_of(8) {
        bits.push(true);
    }
    for byte in bits.chunks(8) {
        let byte = byte.iter().fold(0, |byte, &bit| byte << 1 | u8::from(bit));
        out.push(byte);
        if byte == 0xFF {
            out.push(0);
        }
    }
    out.extend([0xFF, 0xD9]);
    out
}

/// A real PNG, not compressed.
fn png(blocks: &Blocks, extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let chunk = |name: &[u8; 4], body: &[u8]| {
        let named = [&name[..], body].concat();
        let length = (body.len() as u32).to_be_bytes();
        [&length[..], &named, &crc32(&named).to_be_bytes()].concat()
    };
    let mut rows = Vec::new();
    for y in 0..HEIGHT {
        rows.push(0);
        for x in 0..WIDTH {
            rows.extend(blocks[y / 8 * (WIDTH / 8) + x / 8]);
        }
    }
    let length = rows.len() as u16;
    let mut data = vec![0x78, 0x01, 1];
    data.extend([length.to_le_bytes(), (!length).to_le_bytes()].concat());
    data.extend(&rows);
    data.extend(adler32(&rows).to_be_bytes());

    let [w, h] = [WIDTH, HEIGHT].map(|n| (n as u32).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1A\n".to_vec();
    out.extend(chunk(b"IHDR", &[&w[..], &h, &[8, 2, 0, 0, 0]].concat()));
    for (name, body) in extra {
        out.extend(chunk(name, body));
    }
    out.extend(chunk(b"IDAT", &data));
    out.extend(chunk(b"IEND", &[]));
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |mut crc, &byte| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ (0xEDB8_8320 * (crc & 1));
        }
        crc
    })
}

fn adler32(bytes: &[u8]) -> u32 {
    let (a, b) = bytes.iter().fold((1, 0), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    b << 16 | a
}
