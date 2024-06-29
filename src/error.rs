pub type Result<T> = std::result::Result<T, BackupError>;

#[allow(clippy::module_name_repetitions)]
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("Could not open File: {0:#}")]
    FileRead(#[from] std::io::Error),

    #[error("Error zip operation: {0}")]
    ZipRead(#[from] zip::result::ZipError),

    #[error("Error deserializing data: ")]
    Deserialization(#[from] serde_json::Error),

    #[error("Unknown error: {0:#}")]
    Other(#[from] Box<dyn std::error::Error>),
}
