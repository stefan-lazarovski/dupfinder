//! Command-line app.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dupfinder_core::{
    Database, Group, Level, Options, Outcome, PhysicalFile, Progress, Report, display_path, scan,
};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "Usage: dupfinder scan <folder>... [options]

Finds MP3 files with the same contents or the same audio. Never changes your files.

Options:
  --json       Print the result as JSON
  --rehash     Read every file again instead of reusing stored results
  --db FILE    Use another database file";

struct Args {
    options: Options,
    json: bool,
    database: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|command| command != "scan") {
        return Err(USAGE.into());
    }
    let mut parsed = Args {
        options: Options {
            folders: Vec::new(),
            rehash: false,
        },
        json: false,
        database: None,
    };
    while let Some(arg) = args.next() {
        if arg == "--json" {
            parsed.json = true;
        } else if arg == "--rehash" {
            parsed.options.rehash = true;
        } else if arg == "--db" {
            parsed.database = Some(args.next().ok_or(USAGE)?.into());
        } else if arg.as_encoded_bytes().starts_with(b"--") {
            return Err(USAGE.into());
        } else {
            parsed.options.folders.push(arg.into());
        }
    }
    if parsed.options.folders.is_empty() {
        return Err(USAGE.into());
    }
    Ok(parsed)
}

fn run() -> Result<ExitCode> {
    let args = parse_args()?;
    let path = match args.database {
        Some(path) => path,
        None => dupfinder_platform::data_dir()
            .ok_or("no data folder found, so choose a database with --db")?
            .join("library.db"),
    };
    let mut database = Database::open(&path)?;

    let cancel = Arc::new(AtomicBool::new(false));
    let on_ctrl_c = Arc::clone(&cancel);
    ctrlc::set_handler(move || on_ctrl_c.store(true, Ordering::Relaxed))?;

    let show_progress = std::io::stderr().is_terminal();
    let last_shown = Mutex::new(Instant::now());
    let progress = |progress: Progress| {
        // Another thread is already printing if the lock is taken.
        let Ok(mut last) = last_shown.try_lock() else {
            return;
        };
        if show_progress && last.elapsed() > Duration::from_millis(100) {
            *last = Instant::now();
            match progress {
                Progress::Finding { files } => eprint!("\rFound {files} files"),
                Progress::Hashing { done, total } => eprint!("\rChecked {done} of {total} files"),
            }
        }
    };
    let outcome = scan(&mut database, &args.options, &cancel, &progress);
    if show_progress {
        eprint!("\r{:50}\r", "");
    }

    match outcome? {
        Outcome::Cancelled => {
            eprintln!("Cancelled. Files checked so far will not be read again.");
            Ok(ExitCode::from(130))
        }
        Outcome::Completed(report) => {
            let text = if args.json {
                format!("{:#}\n", to_json(&report))
            } else {
                to_text(&report)
            };
            // Not println!, which panics when the output is closed early, as `| head` does.
            match std::io::stdout().write_all(text.as_bytes()) {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
                _ => Ok(ExitCode::SUCCESS),
            }
        }
    }
}

fn to_text(report: &Report) -> String {
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    for (number, group) in report.groups.iter().enumerate() {
        let level = group.level();
        let name = match level {
            Level::Identical => "Identical",
            Level::SameAudio => "Same audio",
        };
        line(format!("Group {}: {name} ({})", number + 1, level.reason()));
        for (index, set) in group.sets.iter().enumerate() {
            for file in &set.files {
                // Files that share a letter have the same contents.
                line(format!("  [{}] {}", set_label(index), describe(file)));
                for name in &file.other_names {
                    line(format!("      also named {}", display_path(name)));
                }
            }
        }
        line(String::new());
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
        line("Not compared:".into());
        for problem in &report.problems {
            line(format!(
                "  {}: {}",
                display_path(&problem.path),
                problem.detail
            ));
        }
        line(String::new());
    }
    line(format!(
        "{} files found, {} of them new or changed",
        report.files, report.files_read,
    ));
    line(format!(
        "{} groups with {} extra copies, {} files not compared",
        report.groups.len(),
        report
            .groups
            .iter()
            .map(|g| file_count(g) - 1)
            .sum::<usize>(),
        report.problems.len()
    ));
    out
}

/// A, B, ... Z, then numbers.
fn set_label(index: usize) -> String {
    match u8::try_from(index) {
        Ok(n) if n < 26 => char::from(b'A' + n).to_string(),
        _ => (index + 1).to_string(),
    }
}

fn describe(file: &PhysicalFile) -> String {
    let megabytes = file.size as f64 / 1_000_000.0;
    format!("{} ({megabytes:.1} MB)", display_path(&file.path))
}

fn file_count(group: &Group) -> usize {
    group.sets.iter().map(|set| set.files.len()).sum()
}

fn to_json(report: &Report) -> Value {
    let hex = |hash: &[u8]| hash.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let file = |file: &PhysicalFile| {
        let names: Vec<_> = file.other_names.iter().map(|p| display_path(p)).collect();
        json!({ "path": display_path(&file.path), "size": file.size, "other_names": names })
    };
    let groups: Vec<_> = report
        .groups
        .iter()
        .map(|group| {
            let sets: Vec<_> = group
                .sets
                .iter()
                .map(|set| {
                    let files: Vec<_> = set.files.iter().map(file).collect();
                    json!({ "file_hash": hex(&set.file_hash), "files": files })
                })
                .collect();
            json!({
                "level": group.level().as_str(),
                "reason": group.level().reason(),
                "audio_hash": hex(&group.audio_hash),
                "identical_sets": sets,
            })
        })
        .collect();
    let problems: Vec<_> = report
        .problems
        .iter()
        .map(|problem| {
            json!({
                "path": display_path(&problem.path),
                "kind": problem.kind.as_str(),
                "detail": problem.detail,
            })
        })
        .collect();
    json!({
        "files": report.files,
        "files_read": report.files_read,
        "groups": groups,
        "hard_links": report.hard_links.iter().map(file).collect::<Vec<_>>(),
        "problems": problems,
    })
}
