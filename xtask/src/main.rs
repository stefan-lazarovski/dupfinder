//! Developer tasks. Run with `cargo xtask <task>`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use xtask::{Result, looks, pictures, testset, tune};

const USAGE: &str = "Usage:
  cargo xtask testset [--out DIR] [--seed N]
      Generates a labelled music collection. Default folder: target/testset, default seed: 1.
  cargo xtask pictures DIR
      Writes the labelled test pictures to a new folder.
  cargo xtask looks DIR [SEED]
      Writes detailed pictures with copies and look-alikes to a new folder.
  cargo xtask tune-looks [SEED...]
      Prints how different copies and look-alikes are. Default seeds: 1 2 3.
  cargo xtask tune [SEED...]
      Prints fingerprint scores for generated songs. Default seeds: 1 2 3.
  cargo xtask tune --real DIR
      Prints matches between real songs. A subfolder holds versions of one song. Only reads.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(|task| task.to_str()) {
        Some("testset") => run_testset(args),
        Some("pictures") => {
            let folder = args.next().ok_or(USAGE)?;
            let files = pictures::generate(1).into_iter();
            write_files(folder.as_ref(), files.map(|file| (file.path, file.bytes)))
        }
        Some("looks") => {
            let folder = args.next().ok_or(USAGE)?;
            let seed = args.next().map_or(Ok(1), |seed| number(&seed))?;
            let files = looks::generate(seed, 20)?;
            let files = files.into_iter().map(|file| (file.path, file.bytes));
            write_files(folder.as_ref(), files)
        }
        Some("tune-looks") => {
            let seeds = args.map(|seed| number(&seed)).collect::<Result<Vec<_>>>()?;
            tune::looks(if seeds.is_empty() { &[1, 2, 3] } else { &seeds })
        }
        Some("tune") => run_tune(args),
        _ => Err(USAGE.into()),
    }
}

fn target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../target")
}

fn number(value: &OsString) -> Result<u64> {
    let number = value.to_str().and_then(|v| v.parse().ok());
    Ok(number.ok_or("a seed must be a whole number")?)
}

fn run_testset(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut out = target().join("testset");
    let mut seed = 1;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        if flag == "--out" {
            out = value.into();
        } else if flag == "--seed" {
            seed = number(&value)?;
        } else {
            return Err(USAGE.into());
        }
    }
    let started = std::time::Instant::now();
    let manifest = testset::generate(&out, testset::Config::full(seed))?;
    println!(
        "Wrote {} files and {} labelled pairs to {} in {:.0} s",
        manifest.files.len(),
        manifest.pairs.len(),
        std::path::absolute(&out)?.display(),
        started.elapsed().as_secs_f32()
    );
    Ok(())
}

fn write_files(folder: &Path, files: impl Iterator<Item = (String, Vec<u8>)>) -> Result<()> {
    std::fs::create_dir(folder)?;
    for (path, bytes) in files {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap_or(folder))?;
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

fn run_tune(args: impl Iterator<Item = OsString>) -> Result<()> {
    let args: Vec<_> = args.collect();
    match args.as_slice() {
        [flag, folder] if flag == "--real" => tune::real(Path::new(folder)),
        [] => tune::generated(&target().join("tune"), &[1, 2, 3]),
        seeds => {
            let seeds = seeds.iter().map(number).collect::<Result<Vec<_>>>()?;
            tune::generated(&target().join("tune"), &seeds)
        }
    }
}
