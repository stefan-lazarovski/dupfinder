//! Developer tasks. Run with `cargo xtask <task>`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use xtask::{Result, pictures, testset, tune};

const USAGE: &str = "Usage:
  cargo xtask testset [--out DIR] [--seed N]
      Generates a labelled MP3 collection. Default folder: target/testset, default seed: 1.
  cargo xtask pictures DIR
      Writes the labelled test pictures to a new folder.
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
        Some("pictures") => write_pictures(args.next().ok_or(USAGE)?.as_ref()),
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

fn write_pictures(folder: &Path) -> Result<()> {
    std::fs::create_dir(folder)?;
    for file in pictures::generate(1) {
        let path = folder.join(file.path);
        std::fs::create_dir_all(path.parent().unwrap_or(folder))?;
        std::fs::write(path, file.bytes)?;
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
