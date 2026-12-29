//! Developer tasks, and the generated test set used by other crates' tests.

pub mod formats;
pub mod looks;
pub mod mp3;
pub mod pictures;
pub mod synth;
pub mod tags;
pub mod testset;
pub mod tune;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;
