//! Developer tasks. Run with `cargo xtask <task>`.

mod mp3;
mod synth;
mod tags;
mod testset;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

const USAGE: &str = "Usage: cargo xtask testset [--out DIR] [--seed N]

Generates a labelled MP3 collection. Default folder: target/testset, default seed: 1.";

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
    if args.next().is_none_or(|task| task != "testset") {
        return Err(USAGE.into());
    }
    let mut out: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/testset");
    let mut seed = 1;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        if flag == "--out" {
            out = value.into();
        } else if flag == "--seed" {
            seed = value
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or("--seed needs a whole number")?;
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
