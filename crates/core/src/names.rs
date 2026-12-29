//! Finds songs with similar names. This only selects what to compare. Names alone never make a
//! match.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::clues;

/// A title that more songs than this share says little. It is often the artist's name.
const MAX_SONGS: usize = 40;
/// Part of "Artist - Title" names is an artist if it comes with more different parts than this.
const MAX_PARTNERS: usize = 3;

/// Words that say nothing about which song it is.
const NOISE: [&str; 21] = [
    "album",
    "audio",
    "com",
    "copy",
    "download",
    "downloads",
    "free",
    "full",
    "hd",
    "hq",
    "lyric",
    "lyrics",
    "mp3",
    "music",
    "official",
    "original",
    "track",
    "unknown",
    "version",
    "video",
    "www",
];

/// Ends of website names, which download sites add to file names.
const SITES: [&str; 9] = [
    ".cc", ".com", ".fm", ".info", ".me", ".net", ".org", ".ru", ".vip",
];

/// What a song is called.
#[derive(Default)]
pub struct Names {
    pub files: Vec<String>,
    /// From tags. These are never the artist.
    pub titles: Vec<String>,
}

impl Names {
    fn all(&self) -> impl Iterator<Item = &String> {
        self.files.iter().chain(&self.titles)
    }
}

/// Pairs of songs whose names share a full title, with that title.
pub fn similar(songs: &[Names]) -> BTreeMap<(usize, usize), String> {
    let words: Vec<BTreeSet<String>> = songs
        .iter()
        .map(|names| names.all().flat_map(|name| useful_words(name)).collect())
        .collect();
    let mut songs_with: HashMap<&str, Vec<usize>> = HashMap::new();
    for (song, words) in words.iter().enumerate() {
        for word in words {
            songs_with.entry(word).or_default().push(song);
        }
    }
    let artists = artists(songs);
    let mut pairs = BTreeMap::new();
    for (song, names) in songs.iter().enumerate() {
        let from_files = names.files.iter().flat_map(|name| titles(name));
        let from_tags = names.titles.iter().flat_map(|name| titles(name));
        let titles: BTreeSet<Vec<String>> = from_files
            .filter(|title| !artists.contains(title))
            .chain(from_tags)
            .collect();
        for title in titles {
            let lists = title.iter().filter_map(|word| songs_with.get(&**word));
            let Some(rarest) = lists.min_by_key(|songs| songs.len()) else {
                continue;
            };
            let same: Vec<usize> = rarest
                .iter()
                .copied()
                .filter(|&other| title.iter().all(|word| words[other].contains(word)))
                .take(MAX_SONGS + 1)
                .collect();
            if same.len() > MAX_SONGS {
                continue;
            }
            for other in same.into_iter().filter(|&other| other != song) {
                let pair = (song.min(other), song.max(other));
                // The longest shared text is rarely the artist.
                let shared = title.join(" ");
                let known: &mut String = pairs.entry(pair).or_default();
                if shared.len() > known.len() {
                    *known = shared;
                }
            }
        }
    }
    pairs
}

/// Parts of file names that come with many different other parts.
fn artists(songs: &[Names]) -> HashSet<Vec<String>> {
    let mut partners: HashMap<Vec<String>, BTreeSet<Vec<String>>> = HashMap::new();
    for name in songs.iter().flat_map(|song| &song.files) {
        let parts = titles(name);
        for (i, part) in parts.iter().enumerate() {
            let others = parts.iter().enumerate().filter(|(other, _)| *other != i);
            let partners = partners.entry(part.clone()).or_default();
            partners.extend(others.map(|(_, other)| other.clone()));
        }
    }
    partners.retain(|_, partners| partners.len() > MAX_PARTNERS);
    partners.into_keys().collect()
}

fn words(text: &str) -> impl Iterator<Item = String> {
    // "Don't" and "Dont" are the same word.
    let text = text.to_lowercase().replace(['\'', '’', '`'], "");
    let is_site = |word: &&str| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        SITES.iter().any(|end| word.ends_with(end))
    };
    let kept: Vec<&str> = text.split_whitespace().filter(|w| !is_site(w)).collect();
    let text = kept.join(" ");
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    words.into_iter()
}

fn useful_words(text: &str) -> impl Iterator<Item = String> {
    words(text).filter(|word| !NOISE.contains(&&**word) && !clues::WORDS.contains(&&**word))
}

/// The parts of a name that could be the title. In "Artist - Title (Live)", these are "artist"
/// and "title", because their order is not known.
fn titles(name: &str) -> Vec<Vec<String>> {
    let name = without_brackets(&name.replace('_', " "));
    let mut parts = vec![String::new()];
    let characters: Vec<char> = name.chars().collect();
    for (i, &c) in characters.iter().enumerate() {
        let space = |i: Option<usize>| {
            i.and_then(|i| characters.get(i))
                .is_none_or(|c| c.is_whitespace())
        };
        let dash = matches!(c, '-' | '–' | '—');
        if dash && (space(i.checked_sub(1)) || space(Some(i + 1))) {
            parts.push(String::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(c);
        }
    }
    let title = |part: &String| {
        let guest = |word: &String| ["feat", "ft", "featuring"].contains(&&**word);
        let mut title: Vec<String> = useful_words(part).take_while(|word| !guest(word)).collect();
        // Track numbers, unless the title is a number.
        let is_number = |word: &String| word.bytes().all(|b| b.is_ascii_digit());
        if !title.iter().all(is_number) {
            title.retain(|word| !is_number(word));
        }
        // A single letter, or a track number on its own, is no title.
        let long_enough = title.iter().map(String::len).sum::<usize>() > 2;
        long_enough.then_some(title)
    };
    parts.iter().filter_map(title).collect()
}

/// Leaves out text in brackets, unless there is nothing else.
fn without_brackets(name: &str) -> String {
    let mut depth = 0;
    let mut result = String::new();
    for c in name.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => result.push(c),
            _ => {}
        }
    }
    if result.trim().is_empty() {
        name.to_owned()
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Names {
        Names {
            files: vec![name.to_owned()],
            titles: Vec::new(),
        }
    }

    fn found(names: &[&str]) -> Vec<(usize, usize)> {
        let songs: Vec<Names> = names.iter().map(|name| file(name)).collect();
        similar(&songs).into_keys().collect()
    }

    #[test]
    fn finds_versions_by_name() {
        for (a, b) in [
            ("Kanye West - Stronger", "stronger(remix)"),
            (
                "I Don't Wanna Die - Hollywood Undead",
                "Copy of I dont wanna die",
            ),
            ("03 - Hero", "Naruto vs Pain- Hero [Skillet] HD"),
            ("Artist_-_Some_Song_(Live)", "some song"),
            ("Song Title feat. Guest", "Song Title (Club Remix) - Other"),
            ("夜の電車", "青い灯台 - 夜の電車 (Live)"),
            ("1080", "1080 (remix)"),
            ("Some Song", "Artist - Some Song (Remix) my-free-mp3s.com "),
            ("ARTIST - SOME SONG MYFREEMP3.VIP", "Some Song [VK.COM]"),
        ] {
            assert_eq!(found(&[a, b]), [(0, 1)], "{a} / {b}");
        }
    }

    #[test]
    fn names_the_title_and_not_the_artist() {
        let names = ["Duo - Some Song (Remix)", "Duo - Some Song"];
        let pairs = similar(&names.map(file));
        assert_eq!(pairs[&(0, 1)], "some song");
    }

    #[test]
    fn leaves_other_names_apart() {
        for (a, b) in [
            ("Pain - Hollywood", "Monster - Skillet"),
            ("Track 01", "Track 02"),
            ("Unknown 7", "Unknown 8"),
            ("01", "01 (live)"),
            ("Hello World", "Hello"),
            ("Official Video", "Official Music Video"),
        ] {
            let expected: &[_] = if b == "Hello" { &[(0, 1)] } else { &[] };
            assert_eq!(found(&[a, b]), expected, "{a} / {b}");
        }
    }

    #[test]
    fn names_shared_by_many_songs_are_ignored() {
        let songs: Vec<Names> = (0..60)
            .map(|i| file(&format!("Famous Band - Song{}", i / 2)))
            .collect();
        let pairs = similar(&songs);
        assert_eq!(pairs.len(), 30);
        assert!(pairs.iter().all(|(&(a, b), _)| a / 2 == b / 2));
    }

    #[test]
    fn many_songs_are_quick() {
        let mut state = 1u32;
        let mut word = |choices: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            format!("w{}", (state >> 8) % choices)
        };
        // Each artist has 20 songs, and titles use a small vocabulary.
        let songs: Vec<Names> = (0..20_000)
            .map(|i| {
                let title = [word(3000), word(3000), word(100)].join(" ");
                file(&format!("Artist{} - {title}", i / 20))
            })
            .collect();
        let started = std::time::Instant::now();
        let pairs = similar(&songs);
        assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
        assert!(pairs.len() < 1000, "{} pairs", pairs.len());
    }

    #[test]
    fn artists_are_not_titles() {
        let names = [
            "Hero - Band",
            "Pain - Band",
            "Band - Monster",
            "Band - Rise",
        ];
        assert!(found(&names).is_empty());
        // The band's name can still be a title, if the tags say so.
        let mut songs: Vec<Names> = names.iter().map(|name| file(name)).collect();
        songs[0].titles.push("Band".into());
        assert_eq!(similar(&songs).len(), 3);
    }
}
