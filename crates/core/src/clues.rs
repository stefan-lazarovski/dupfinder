//! Words in names and titles that point to another version of a song.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use lofty::tag::Accessor;

use crate::recommend::file_type;

pub const WORDS: [&str; 20] = [
    "acapella",
    "acoustic",
    "cover",
    "demo",
    "edit",
    "extended",
    "instrumental",
    "karaoke",
    "live",
    "mashup",
    "megamix",
    "mix",
    "nightcore",
    "reprise",
    "remix",
    "remixed",
    "slowed",
    "sped",
    "unplugged",
    "vip",
];

pub fn find(text: &str) -> impl Iterator<Item = &'static str> {
    let text = text.to_lowercase();
    WORDS.into_iter().filter(move |word| {
        text.split(|c: char| !c.is_alphanumeric())
            .any(|part| part == *word)
    })
}

/// Clues that only one of the two songs has.
pub fn differing<'a>(
    a: &'a BTreeSet<&'static str>,
    b: &'a BTreeSet<&'static str>,
) -> Vec<&'static str> {
    a.symmetric_difference(b).copied().collect()
}

/// The titles in the file's tags. Empty if there are none or they cannot be read.
pub fn read_title(mut file: &File) -> String {
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    let read = || {
        let kind = file_type(dupfinder_audio::format(file).ok()?)?;
        file.rewind().ok()?;
        let tagged = Probe::with_file_type(BufReader::new(file), kind)
            .options(options)
            .read()
            .ok()?;
        let titles = tagged.tags().iter().filter_map(|tag| tag.title());
        Some(titles.collect::<Vec<_>>().join("\n"))
    };
    // Odd tags must not end the scan.
    catch_unwind(AssertUnwindSafe(read))
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_whole_words_only() {
        let found = |text| find(text).collect::<Vec<_>>();
        assert_eq!(found("Stronger(REMIX)"), ["remix"]);
        assert_eq!(found("song_live-edit"), ["edit", "live"]);
        assert!(found("Alive, Olive Mixer, Discovery, Credits").is_empty());
    }
}
