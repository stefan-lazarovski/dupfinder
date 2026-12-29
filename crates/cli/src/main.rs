//! Command-line app.

mod clean;
mod output;

use std::ffi::OsString;
use std::io::{ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dupfinder_core::{Database, Kind, Options, Outcome, Progress, cleanup, display_path, scan};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str =
    "Finds duplicate music files, also in other formats and bitrates, and duplicate pictures.

Usage: dupfinder <command> [--db FILE]

  scan FOLDER...            Find duplicates. Never changes your files.
      --pictures            Look for pictures instead of music
      --fast                Skip Likely and Possible matches, which need decoding
      --json                Print the result as JSON
      --rehash              Read every file again instead of reusing stored results
  clean                     Show which duplicates of the last scan would be moved
      --remove FILE         Move just this file, also if it is a Likely or Possible match.
                            Can be used more than once
      --empty               Move the empty files of the last scan instead
      --broken              Move its empty music files and those without any sound instead
      --apply               Move them to quarantine
  quarantine list           Show the files in quarantine
  quarantine restore FILE...
  quarantine restore --all  Move files back to where they were
  quarantine empty          Delete the files in quarantine for good. Asks first
  protect [FOLDER]          Never move files in this folder. Without FOLDER, list them
  unprotect FOLDER

  --db FILE                 Use another database file";

/// Arguments left to parse.
pub struct Args(Vec<OsString>);

impl Args {
    /// Removes a flag, and returns whether it was there.
    fn flag(&mut self, name: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|arg| arg != name);
        self.0.len() < before
    }

    /// Removes each `name VALUE` and returns the values.
    fn values(&mut self, name: &str) -> Result<Vec<PathBuf>> {
        let mut values = Vec::new();
        while let Some(at) = self.0.iter().position(|arg| arg == name) {
            if at + 1 >= self.0.len() {
                return Err(format!("{name} needs a value").into());
            }
            values.push(PathBuf::from(self.0.remove(at + 1)));
            self.0.remove(at);
        }
        Ok(values)
    }

    /// Removes and returns the first word.
    fn word(&mut self) -> Option<String> {
        let word = self.0.first()?.to_str()?.to_owned();
        self.0.remove(0);
        Some(word)
    }

    /// Everything that is left, which must not be an unknown option.
    fn paths(self) -> Result<Vec<PathBuf>> {
        for arg in &self.0 {
            if arg.as_encoded_bytes().starts_with(b"--") {
                return Err(format!("unknown option {}", arg.to_string_lossy()).into());
            }
        }
        Ok(self.0.into_iter().map(PathBuf::from).collect())
    }

    fn none(self) -> Result<()> {
        match self.paths()?.first() {
            Some(extra) => Err(format!("unexpected argument {}", extra.display()).into()),
            None => Ok(()),
        }
    }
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

fn run() -> Result<ExitCode> {
    let mut args = Args(std::env::args_os().skip(1).collect());
    let database = args.values("--db")?.pop();
    let command = args.word().ok_or(USAGE)?;
    if !["scan", "clean", "quarantine", "protect", "unprotect"].contains(&command.as_str()) {
        return Err(USAGE.into());
    }

    let mut database = open_database(database)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let on_ctrl_c = Arc::clone(&cancel);
    ctrlc::set_handler(move || on_ctrl_c.store(true, Ordering::Relaxed))?;
    match command.as_str() {
        "scan" => run_scan(&mut database, args, &cancel),
        "clean" => clean::clean(&mut database, args, &cancel),
        "quarantine" => clean::quarantine(&mut database, args, &cancel),
        "protect" => protect(&mut database, args),
        _ => unprotect(&mut database, args),
    }
}

/// Opens the database and settles moves that were interrupted earlier.
fn open_database(path: Option<PathBuf>) -> Result<Database> {
    let path = match path {
        Some(path) => path,
        None => dupfinder_platform::data_dir()
            .ok_or("no data folder found, so choose a database with --db")?
            .join("library.db"),
    };
    let mut database = Database::open(&path)?;
    for unknown in cleanup::recover(&mut database)? {
        let path = display_path(&unknown.path);
        eprintln!("warning: {path}: {}", unknown.reason);
    }
    Ok(database)
}

/// Not `println!`, which panics when the output is closed early, as `| head` does.
pub fn print(text: &str) -> Result<()> {
    match writeln!(std::io::stdout(), "{}", text.trim_end()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

fn run_scan(database: &mut Database, mut args: Args, cancel: &AtomicBool) -> Result<ExitCode> {
    let json = args.flag("--json");
    let kind = if args.flag("--pictures") {
        Kind::Pictures
    } else {
        Kind::Music
    };
    let options = Options {
        kind,
        rehash: args.flag("--rehash"),
        fast: args.flag("--fast"),
        folders: args.paths()?,
    };
    if options.folders.is_empty() {
        return Err("scan needs at least one folder".into());
    }

    let show_progress = std::io::stderr().is_terminal();
    let last_shown = Mutex::new(Instant::now());
    let progress = |progress: Progress| {
        // Another thread is already printing if the lock is taken.
        let Ok(mut last) = last_shown.try_lock() else {
            return;
        };
        if show_progress && last.elapsed() > Duration::from_millis(100) {
            *last = Instant::now();
            let text = match progress {
                Progress::Finding { files } => format!("Found {files} files"),
                Progress::Hashing { done, total } => format!("Checked {done} of {total} files"),
                Progress::Fingerprinting { done, total } => match kind {
                    Kind::Music => format!("Listened to {done} of {total} songs"),
                    Kind::Pictures => format!("Looked at {done} of {total} pictures"),
                },
                Progress::Comparing { done, total } => match kind {
                    Kind::Music => format!("Compared {done} of {total} songs"),
                    Kind::Pictures => format!("Compared {done} of {total} pictures"),
                },
            };
            eprint!("\r{text:50}");
        }
    };
    let outcome = scan(database, &options, cancel, &progress);
    if show_progress {
        eprint!("\r{:50}\r", "");
    }
    match outcome? {
        Outcome::Cancelled => {
            eprintln!("Cancelled. Files checked so far will not be read again.");
            Ok(ExitCode::from(130))
        }
        Outcome::Completed(report) => {
            if json {
                print(&format!("{:#}", output::to_json(&report)))?;
            } else {
                print(&output::to_text(&report))?;
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn protect(database: &mut Database, args: Args) -> Result<ExitCode> {
    let folders = args.paths()?;
    for folder in &folders {
        let path = database.protect(folder)?;
        print(&format!("Protected {}", display_path(&path)))?;
    }
    if folders.is_empty() {
        let folders = database.protected_folders()?;
        let lines: Vec<_> = folders.iter().map(|path| display_path(path)).collect();
        print(
            if lines.is_empty() {
                "No protected folders".into()
            } else {
                lines.join("\n")
            }
            .as_str(),
        )?;
    }
    Ok(ExitCode::SUCCESS)
}

fn unprotect(database: &mut Database, args: Args) -> Result<ExitCode> {
    let folders = args.paths()?;
    let [folder] = folders.as_slice() else {
        return Err("unprotect needs one folder".into());
    };
    if !database.unprotect(folder)? {
        return Err(format!("{} is not protected", display_path(Path::new(folder))).into());
    }
    print(&format!("No longer protected: {}", display_path(folder)))?;
    Ok(ExitCode::SUCCESS)
}
