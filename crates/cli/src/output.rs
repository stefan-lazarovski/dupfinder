//! Turns scan results into text and JSON.

use dupfinder_core::{
    AudioSet, Group, Kind, PhysicalFile, Problem, Report, SoundMatch, display_path,
};
use serde_json::{Value, json};

pub fn to_text(report: &Report) -> String {
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    if !report.groups.is_empty() {
        let what = match report.kind {
            Kind::Music => "audio",
            Kind::Pictures => "picture",
        };
        line(format!(
            "In brackets: same number = same {what}, same letter too = same contents.\n"
        ));
    }
    for (number, group) in report.groups.iter().enumerate() {
        let level = group.level();
        let (name, reason) = (level.name(report.kind), level.reason(report.kind));
        line(format!("Group {}: {name} ({reason})", number + 1));
        for (audio_number, audio) in group.audio.iter().enumerate() {
            for (set_number, set) in audio.sets.iter().enumerate() {
                let label = format!("{}{}", audio_number + 1, letter(set_number));
                for file in &set.files {
                    line(format!("  [{label}] {}", describe(file)));
                    for name in &file.other_names {
                        line(format!("      also named {}", display_path(name)));
                    }
                }
            }
        }
        line(String::new());
    }
    if !report.possible.is_empty() {
        line(match report.kind {
            Kind::Music => {
                "Possible matches. Listen before deciding, they may be different versions:".into()
            }
            Kind::Pictures => {
                "Possible matches. Look before deciding, they may be different pictures:".into()
            }
        });
        for found in &report.possible {
            line(format!("  {}", display_path(&found.a)));
            line(format!("  {}", display_path(&found.b)));
            line(format!("      {}", found.reason));
        }
        line(String::new());
    }
    if !report.kept.is_empty() {
        let count = report.kept.len();
        line(format!(
            "Possible matches left out, because you chose to keep both: {count}\n"
        ));
    }
    if !report.hard_links.is_empty() {
        line("Same file under several names (hard links, not duplicates):".into());
        for file in &report.hard_links {
            line(format!("  {}", describe(file)));
            for name in &file.other_names {
                line(format!("      also named {}", display_path(name)));
            }
        }
        line(String::new());
    }
    if !report.problems.is_empty() {
        line("Problems:".into());
        for problem in &report.problems {
            let path = display_path(&problem.path);
            line(format!("  {path}: {}", problem.detail));
        }
        line(String::new());
    }
    line(format!(
        "{} files found, {} of them new or changed",
        report.files, report.files_read,
    ));
    line(format!(
        "{} groups with {} extra files, {} possible matches, {} problems",
        report.groups.len(),
        report
            .groups
            .iter()
            .map(|group| group.files().count() - 1)
            .sum::<usize>(),
        report.possible.len(),
        report.problems.len()
    ));
    out
}

/// A, B, ... Z, then numbers.
fn letter(index: usize) -> String {
    match u8::try_from(index) {
        Ok(n) if n < 26 => char::from(b'A' + n).to_string(),
        _ => format!("-{}", index + 1),
    }
}

fn describe(file: &PhysicalFile) -> String {
    let megabytes = file.size as f64 / 1_000_000.0;
    format!("{} ({megabytes:.1} MB)", display_path(&file.path))
}

fn list<T>(items: &[T], convert: impl Fn(&T) -> Value) -> Value {
    items.iter().map(convert).collect()
}

pub fn to_json(report: &Report) -> Value {
    let hex = |hash: &[u8]| hash.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let file = |file: &PhysicalFile| {
        json!({
            "path": display_path(&file.path),
            "size": file.size,
            "other_names": list(&file.other_names, |path| display_path(path).into()),
        })
    };
    let sound_match = |found: &SoundMatch| {
        json!({
            "a": display_path(&found.a),
            "b": display_path(&found.b),
            "level": found.level.as_str(),
            "coverage": found.coverage,
            "error": found.error,
            "reason": found.reason,
        })
    };
    let audio = |audio: &AudioSet| {
        let sets = list(
            &audio.sets,
            |set| json!({ "file_hash": hex(&set.file_hash), "files": list(&set.files, file) }),
        );
        json!({ "audio_hash": hex(&audio.audio_hash), "identical_sets": sets })
    };
    let group = |group: &Group| {
        json!({
            "level": group.level().name(report.kind).to_lowercase().replace(' ', "_"),
            "reason": group.level().reason(report.kind),
            "audio": list(&group.audio, audio),
            "matches": list(&group.matches, sound_match),
        })
    };
    let problem = |problem: &Problem| {
        json!({
            "path": display_path(&problem.path),
            "kind": problem.kind.as_str(),
            "detail": problem.detail,
        })
    };
    json!({
        "kind": report.kind.as_str(),
        "files": report.files,
        "files_read": report.files_read,
        "songs_decoded": report.songs_decoded,
        "groups": list(&report.groups, group),
        "possible": list(&report.possible, sound_match),
        "kept_both": list(&report.kept, sound_match),
        "hard_links": list(&report.hard_links, file),
        "problems": list(&report.problems, problem),
    })
}
