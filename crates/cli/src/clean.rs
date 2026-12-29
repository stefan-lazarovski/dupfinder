//! The commands that move files.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_core::cleanup::{self, Changes, Plan, Skipped};
use dupfinder_core::{Database, Kind, Level, display_path};

use crate::{Args, Result, print};

pub fn clean(database: &mut Database, mut args: Args, cancel: &AtomicBool) -> Result<ExitCode> {
    let apply = args.flag("--apply");
    let empty = args.flag("--empty");
    let remove = args.values("--remove")?;
    args.none()?;
    if empty && !remove.is_empty() {
        return Err("use either --empty or --remove".into());
    }
    let plan = if empty {
        cleanup::plan_empty(database)?
    } else {
        cleanup::plan(database, (!remove.is_empty()).then_some(remove.as_slice()))?
    };
    if !apply {
        print(&describe(&plan))?;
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
            None => "    empty file\n".to_owned(),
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

fn describe(plan: &Plan) -> String {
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
    for path in &plan.empty {
        text += &format!("move  {}\n      the file is empty\n\n", display_path(path));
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
    let bytes = plan.moves.iter().map(|planned| planned.size).sum();
    text += &format!(
        "{} files would be moved to quarantine, {}. Nothing was changed.",
        plan.moves.len() + plan.empty.len(),
        megabytes(bytes)
    );
    if !plan.moves.is_empty() || !plan.empty.is_empty() {
        text += "\nTo move them, run the same command with --apply";
    }
    text
}
