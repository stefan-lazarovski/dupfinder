//! The commands that move files.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_core::cleanup::{self, BrokenFile, Changes, Damage, Plan, Skipped};
use dupfinder_core::{Database, Kind, Level, display_path};

use crate::{Args, Result, print};

pub fn clean(database: &mut Database, mut args: Args, cancel: &AtomicBool) -> Result<ExitCode> {
    let apply = args.flag("--apply");
    let empty = args.flag("--empty");
    let broken = args.flag("--broken");
    let remove = args.values("--remove")?;
    let mut parts: Vec<BrokenFile> = Vec::new();
    args.none()?;
    if [empty, broken, !remove.is_empty()]
        .into_iter()
        .filter(|&f| f)
        .count()
        > 1
    {
        return Err("use only one of --empty, --broken and --remove".into());
    }
    let plan = if broken {
        let mut plan = cleanup::plan_broken(database, None)?;
        // Whether part of a song is worth keeping is up to the user, who decides in the window.
        let whole = |file: &BrokenFile| file.damage != Damage::PartOfSong;
        let (gone, partly) = plan.broken.into_iter().partition(whole);
        plan.broken = gone;
        parts = partly;
        plan
    } else if empty {
        cleanup::plan_empty(database)?
    } else {
        cleanup::plan(database, (!remove.is_empty()).then_some(remove.as_slice()))?
    };
    if !apply {
        print(&describe(&plan, &parts))?;
        return Ok(ExitCode::SUCCESS);
    }
    let changes = cleanup::apply(database, &plan, cancel, &|_, _| {})?;
    let mut text = describe_skipped(plan.skipped.iter().chain(&changes.skipped));
    text += &format!("Moved {} files to quarantine.", changes.done.len());
    if !changes.done.is_empty() {
        text += " Undo with: dupfinder quarantine restore --all";
    }
    print(&text)?;
    Ok(exit_code(&changes, cancel))
}

pub fn quarantine(
    database: &mut Database,
    mut args: Args,
    cancel: &AtomicBool,
) -> Result<ExitCode> {
    match args.word().as_deref() {
        Some("list") => {
            args.none()?;
            print(&list(database)?)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("restore") => {
            let all = args.flag("--all");
            let paths = args.paths()?;
            if all != paths.is_empty() {
                return Err("name the files to restore, or use --all".into());
            }
            let wanted = (!all).then_some(paths.as_slice());
            let changes = cleanup::restore(database, wanted, cancel)?;
            report(&changes, "Restored")?;
            Ok(exit_code(&changes, cancel))
        }
        Some("empty") => {
            args.none()?;
            empty(database, cancel)
        }
        _ => Err("use quarantine list, restore or empty".into()),
    }
}

fn empty(database: &mut Database, cancel: &AtomicBool) -> Result<ExitCode> {
    let entries = cleanup::quarantined(database)?;
    if entries.is_empty() {
        print("The quarantine is empty.")?;
        return Ok(ExitCode::SUCCESS);
    }
    print(&list(database)?)?;
    print("\nThis deletes these files for good. Type \"delete\" to continue:")?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim() != "delete" || cancel.load(Ordering::Relaxed) {
        print("Nothing was deleted.")?;
        return Ok(ExitCode::FAILURE);
    }
    // Only what was shown above, even if another window added files since.
    let changes = cleanup::delete(database, &entries, cancel)?;
    report(&changes, "Deleted")?;
    Ok(exit_code(&changes, cancel))
}

fn exit_code(changes: &Changes, cancel: &AtomicBool) -> ExitCode {
    if cancel.load(Ordering::Relaxed) {
        ExitCode::from(130)
    } else if changes.skipped.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn report(changes: &Changes, verb: &str) -> Result<()> {
    let skipped = describe_skipped(&changes.skipped);
    print(&format!("{skipped}{verb} {} files.", changes.done.len()))
}

fn list(database: &Database) -> Result<String> {
    let entries = cleanup::quarantined(database)?;
    let mut text = String::new();
    for entry in &entries {
        text += &format!("{}\n", display_path(&entry.original));
        text += &match &entry.kept {
            Some(kept) => format!("    kept: {}\n", display_path(kept)),
            None => match entry.damage {
                Some(Damage::Empty) => "    empty file\n",
                Some(Damage::NoSound) => "    no sound in it\n",
                Some(Damage::PartOfSong) => "    only part of a song\n",
                None => "    no copy was kept\n",
            }
            .to_owned(),
        };
    }
    let bytes = entries.iter().map(|entry| entry.size).sum();
    text += &format!(
        "{} files in quarantine, {}",
        entries.len(),
        megabytes(bytes)
    );
    Ok(text)
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

fn describe_skipped<'a>(skipped: impl IntoIterator<Item = &'a Skipped>) -> String {
    let lines: String = skipped
        .into_iter()
        .map(|skipped| {
            format!(
                "  {}\n      {}\n",
                display_path(&skipped.path),
                skipped.reason
            )
        })
        .collect();
    if lines.is_empty() {
        lines
    } else {
        format!("Skipped:\n{lines}\n")
    }
}

/// `parts` are files that are listed but not moved.
fn describe(plan: &Plan, parts: &[BrokenFile]) -> String {
    let (what, check) = match plan.kind {
        Kind::Music => ("song", "Listen"),
        Kind::Pictures => ("picture", "Look"),
    };
    let mut text = String::new();
    for planned in &plan.moves {
        let level = match planned.level {
            Level::Likely => format!("likely the same {what}"),
            Level::Possible => format!("possibly the same {what}"),
            level => level.name(plan.kind).to_lowercase(),
        };
        text += &format!("move  {}\n", display_path(&planned.path));
        text += &format!("keep  {}\n", display_path(&planned.keep));
        text += &format!("      {level}; kept because {}\n\n", planned.reason);
    }
    for file in &plan.broken {
        let path = display_path(&file.path);
        text += &format!("move  {path}\n      {}\n\n", file.describe());
    }
    if !parts.is_empty() {
        text += "Listen to these first. They can only be moved in the window:\n";
        for file in parts {
            let path = display_path(&file.path);
            text += &format!("  {path}\n      {}\n", file.describe());
        }
        text.push('\n');
    }
    if !plan.suggestions.is_empty() {
        text += &format!(
            "Likely the same {what}. {check} first, then use --remove FILE to move one:\n"
        );
        for suggestion in &plan.suggestions {
            text += &format!("  better  {}\n", display_path(&suggestion.keep));
            for (other, reason) in &suggestion.others {
                text += &format!("  other   {}\n", display_path(other));
                text += &format!("          the better one was chosen because {reason}\n");
            }
        }
        text.push('\n');
    }
    text += &describe_skipped(&plan.skipped);
    let bytes = plan.moves.iter().map(|planned| planned.size);
    let bytes = bytes.chain(plan.broken.iter().map(|file| file.size)).sum();
    text += &format!(
        "{} files would be moved to quarantine, {}. Nothing was changed.",
        plan.moves.len() + plan.broken.len(),
        megabytes(bytes)
    );
    if !plan.moves.is_empty() || !plan.broken.is_empty() {
        text += "\nTo move them, run the same command with --apply";
    }
    text
}
