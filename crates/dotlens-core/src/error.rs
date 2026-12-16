use std::path::PathBuf;

/// Every failure the engine reports. Frontends decide how to show them.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HOME is not set; dotlens needs it to find the files it tracks")]
    HomeNotSet,

    #[error("HOME must be an absolute path, got `{0}`")]
    HomeNotAbsolute(PathBuf),
}

pub type Result<T> = std::result::Result<T, Error>;
