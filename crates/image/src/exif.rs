//! Reads camera details, which are stored like a small TIFF file.

const ORIENTATION: u16 = 0x0112;
const EXIF_PART: u16 = 0x8769;
const GPS_PART: u16 = 0x8825;
const INTEROP_PART: u16 = 0xA005;
const TAKEN: u16 = 0x9003;
const TAKEN_PART: u16 = 0x9291;
const MAKER_NOTE: u16 = 0x927C;
const COLOUR_SPACE: u16 = 0xA001;
/// Transfer function, white point, primaries, reference black and white, gamma.
const COLOURS: [u16; 5] = [0x012D, 0x013E, 0x013F, 0x0214, 0xA500];

#[derive(Default)]
pub struct Exif {
    /// The details that change how the picture looks. Empty if they all have their usual value,
    /// so that it does not matter whether they are there.
    pub look: Vec<u8>,
    pub maker_note: Option<Vec<u8>>,
    pub taken: Option<String>,
    pub details: u32,
}

struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

struct Entry<'a> {
    tag: u16,
    value: &'a [u8],
}

impl<'a> Tiff<'a> {
    fn number(&self, at: usize, length: usize) -> Option<usize> {
        let bytes = self.bytes.get(at..at.checked_add(length)?)?;
        let add = |n: usize, b: &u8| n << 8 | usize::from(*b);
        Some(if self.little {
            bytes.iter().rev().fold(0, add)
        } else {
            bytes.iter().fold(0, add)
        })
    }

    /// `None` if any entry is damaged.
    fn entries(&self, at: usize) -> Option<Vec<Entry<'a>>> {
        let count = self.number(at, 2)?;
        (0..count)
            .map(|i| {
                let at = at.checked_add(2 + i * 12)?;
                let size = match self.number(at + 2, 2)? {
                    1 | 2 | 6 | 7 => 1,
                    3 | 8 => 2,
                    4 | 9 | 11 | 13 => 4,
                    5 | 10 | 12 => 8,
                    _ => return None,
                };
                let length = self.number(at + 4, 4)?.checked_mul(size)?;
                let start = if length <= 4 {
                    at + 8
                } else {
                    self.number(at + 8, 4)?
                };
                Some(Entry {
                    tag: self.number(at, 2)? as u16,
                    value: self.bytes.get(start..start.checked_add(length)?)?,
                })
            })
            .collect()
    }

    fn value(&self, entry: &Entry) -> Option<usize> {
        let tiff = Tiff {
            bytes: entry.value,
            little: self.little,
        };
        tiff.number(0, entry.value.len().min(4))
    }
}

impl Exif {
    /// `None` if it cannot be read completely.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let little = match bytes.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        let tiff = Tiff { bytes, little };
        let mut exif = Self::default();
        let main = tiff.entries(tiff.number(4, 4)?)?;
        exif.add(&tiff, &main)?;
        for entry in &main {
            if matches!(entry.tag, EXIF_PART | GPS_PART) {
                let part = tiff.entries(tiff.value(entry)?)?;
                // The numbers in the GPS part have other meanings.
                if entry.tag == GPS_PART {
                    exif.details += part.len() as u32;
                    continue;
                }
                exif.add(&tiff, &part)?;
                for entry in part.iter().filter(|entry| entry.tag == INTEROP_PART) {
                    for entry in tiff.entries(tiff.value(entry)?)? {
                        // "R98" stands for sRGB, the usual colours.
                        if entry.tag == 1 && !entry.value.starts_with(b"R98") {
                            exif.keep(&tiff, &entry);
                        }
                    }
                }
            }
        }
        Some(exif)
    }

    fn add(&mut self, tiff: &Tiff, entries: &[Entry]) -> Option<()> {
        self.details += entries.len() as u32;
        let mut part = None;
        for entry in entries {
            match entry.tag {
                // 1 means upright, and sRGB. That is the same as leaving it out.
                ORIENTATION | COLOUR_SPACE if tiff.value(entry)? != 1 => self.keep(tiff, entry),
                MAKER_NOTE => self.maker_note = Some(entry.value.to_vec()),
                TAKEN => self.taken = date(entry.value),
                TAKEN_PART => part = digits(entry.value),
                tag if COLOURS.contains(&tag) => self.keep(tiff, entry),
                _ => {}
            }
        }
        if let (Some(taken), Some(part)) = (&mut self.taken, part) {
            *taken += &format!(".{part}");
        }
        Some(())
    }

    fn keep(&mut self, tiff: &Tiff, entry: &Entry) {
        self.look.push(u8::from(tiff.little));
        self.look.extend(entry.tag.to_le_bytes());
        self.look.extend((entry.value.len() as u32).to_le_bytes());
        self.look.extend(entry.value);
    }
}

/// The part of a second at which a picture was taken. This tells pictures in a burst apart.
fn digits(value: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(value).ok()?;
    let text = text.trim_end_matches(['\0', ' ']);
    let is_number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    is_number.then_some(text)
}

/// Turns "2024:05:31 18:20:00" into "2024-05-31 18:20:00". Cameras without a clock store zeros
/// or spaces.
fn date(value: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(value.get(..19)?).ok()?;
    let (day, time) = text.split_once(' ')?;
    let is_date = day.len() == 10 && day.starts_with(['1', '2']);
    is_date.then(|| format!("{} {time}", day.replace(':', "-")))
}
