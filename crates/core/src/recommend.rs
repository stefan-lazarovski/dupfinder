//! Suggests which copy of a song to keep.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fs::File;
use std::io::BufReader;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;

/// What the choice depends on.
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub path: PathBuf,
    pub protected: bool,
    pub modified_ns: i64,
    /// In kbps. 0 if unknown.
    pub bitrate: u32,
    /// How many of title, artist, album and cover image the tags hold.
    pub tags: u8,
    /// 0 if unknown.
    pub seconds: u32,
    pub title: Option<String>,
    pub artist: Option<String>,
}

impl Details {
    /// Reads what the tags say about a file. Unreadable tags count as no tags.
    pub fn of_file(path: &Path) -> Self {
        Self::read(path, false, 0)
    }

    pub(crate) fn read(path: &Path, protected: bool, modified_ns: i64) -> Self {
        // Odd tags count as no tags.
        let read = catch_unwind(AssertUnwindSafe(|| read_tags(path)));
        Self {
            path: path.to_owned(),
            protected,
            modified_ns,
            ..read.ok().flatten().unwrap_or_default()
        }
    }
}

fn read_tags(path: &Path) -> Option<Details> {
    let reader = BufReader::new(File::open(path).ok()?);
    let file = Probe::with_file_type(reader, FileType::Mpeg)
        .options(ParseOptions::new())
        .read()
        .ok()?;
    let has = |test: &dyn Fn(&lofty::tag::Tag) -> bool| u8::from(file.tags().iter().any(test));
    let filled = |text: Option<Cow<str>>| {
        let text = text?.trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    let title = file.tags().iter().find_map(|tag| filled(tag.title()));
    let artist = file.tags().iter().find_map(|tag| filled(tag.artist()));
    let tags = u8::from(title.is_some())
        + u8::from(artist.is_some())
        + has(&|tag| filled(tag.album()).is_some())
        + has(&|tag| !tag.pictures().is_empty());
    Some(Details {
        bitrate: file.properties().audio_bitrate().unwrap_or(0),
        tags,
        seconds: file.properties().duration().as_secs_f64().round() as u32,
        title,
        artist,
        ..Details::default()
    })
}

/// Names like "Copy of x", "x - Copy" and "x (1)".
fn has_copy_mark(path: &Path) -> bool {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = name.trim().to_lowercase();
    let numbered = name
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
        .is_some_and(|(_, number)| {
            (1..=2).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())
        });
    numbered || name.starts_with("copy of ") || name.contains(" - copy")
}

/// Says which file is better to keep (`Less` is better) and why.
fn compare(a: &Details, b: &Details, same_audio: bool) -> (Ordering, &'static str) {
    let length = |details: &Details| details.path.as_os_str().len();
    let bitrate = if same_audio {
        Ordering::Equal
    } else {
        b.bitrate.cmp(&a.bitrate)
    };
    [
        (b.protected.cmp(&a.protected), "it is in a protected folder"),
        (bitrate, "it has a higher bitrate"),
        (b.tags.cmp(&a.tags), "its tags are more complete"),
        (
            has_copy_mark(&a.path).cmp(&has_copy_mark(&b.path)),
            "its name has no copy mark",
        ),
        (a.modified_ns.cmp(&b.modified_ns), "it is older"),
        (length(a).cmp(&length(b)), "its path is shorter"),
        (a.path.cmp(&b.path), "it comes first by name"),
    ]
    .into_iter()
    .find(|(order, _)| order.is_ne())
    .unwrap_or((Ordering::Equal, "it is the same file"))
}

/// Returns the best file to keep. `same_audio` leaves the bitrate out.
pub fn best<'a>(files: &[&'a Details], same_audio: bool) -> Option<&'a Details> {
    let order = |a: &&&Details, b: &&&Details| compare(a, b, same_audio).0;
    files.iter().min_by(order).copied()
}

/// Why `keep` is a better choice than `other`.
pub fn reason(keep: &Details, other: &Details, same_audio: bool) -> &'static str {
    match compare(keep, other, same_audio) {
        (Ordering::Greater, _) => "you chose to remove the other one",
        (_, reason) => reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Details {
        Details {
            path: path.into(),
            modified_ns: 100,
            bitrate: 128,
            ..Details::default()
        }
    }

    #[test]
    fn finds_copy_marks() {
        for name in [
            "Copy of x.mp3",
            "x - Copy.mp3",
            "x - Copy (2).mp3",
            "x (1).mp3",
        ] {
            assert!(has_copy_mark(Path::new(name)), "{name}");
        }
        for name in [
            "Copycat.mp3",
            "x (1999).mp3",
            "x (Live).mp3",
            "x ().mp3",
            "(1) x.mp3",
        ] {
            assert!(!has_copy_mark(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn rules_apply_in_order() {
        // Each file wins against all files after it.
        let ranked = [
            Details {
                protected: true,
                ..file("Copy of long name.mp3")
            },
            Details {
                bitrate: 320,
                ..file("Copy of long name.mp3")
            },
            Details {
                tags: 3,
                ..file("Copy of long name.mp3")
            },
            Details {
                modified_ns: 1,
                ..file("long name.mp3")
            },
            file("a.mp3"),
            file("b.mp3"),
            file("bb.mp3"),
            file("Copy of a.mp3"),
        ];
        for (i, better) in ranked.iter().enumerate() {
            for worse in &ranked[i + 1..] {
                assert_eq!(best(&[worse, better], false).unwrap().path, better.path);
            }
        }
        // With the same audio, a different bitrate can only be a misreading.
        assert_eq!(best(&[&ranked[1], &ranked[2]], true).unwrap().tags, 3);
    }
}
