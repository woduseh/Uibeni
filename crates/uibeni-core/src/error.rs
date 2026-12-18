use thiserror::Error;

pub type Result<T> = std::result::Result<T, UibeniError>;

#[derive(Debug, Error)]
pub enum UibeniError {
    #[error("manifest error: {0}")]
    Manifest(String),

    #[error("invalid identifier '{0}'")]
    InvalidIdentifier(String),

    #[error("duplicate slot id '{0}'")]
    DuplicateSlot(String),

    #[error("missing axis '{0}'")]
    MissingAxis(String),

    #[error("missing item '{item}' in axis '{axis}'")]
    MissingAxisItem { axis: String, item: String },

    #[error("slot '{slot}' depends on unknown slot '{target}'")]
    UnknownDependency { slot: String, target: String },

    #[error("dependency cycle detected involving: {0}")]
    DependencyCycle(String),

    #[error("profile error: {0}")]
    Profile(String),

    #[error("workflow error: {0}")]
    Workflow(String),

    #[error("binding error: {0}")]
    Binding(String),

    #[error("database error: {0}")]
    Database(String),

    #[error("slot '{0}' is locked (unlock or supply a replacement pick/lock to modify)")]
    SlotLocked(String),

    #[error(
        "budget exceeded: estimated {estimated_anlas} Anlas > max_anlas {max_anlas} ({reason})"
    )]
    BudgetExceeded {
        estimated_anlas: u32,
        max_anlas: u32,
        reason: String,
    },

    #[error("batch limit exceeded: requested {requested} images > max_images {max_images}")]
    BatchLimitExceeded { requested: usize, max_images: usize },

    #[error("{backend} backend error [{code}]: {message}")]
    Backend {
        backend: &'static str,
        code: String,
        message: String,
        uncertain: bool,
    },

    #[error("codec error: {0}")]
    Codec(String),

    #[error("secret error: {0}")]
    Secret(String),

    #[error("export error: {0}")]
    Export(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("yaml parse error: {0}")]
    Yaml(String),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<serde_saphyr::Error> for UibeniError {
    fn from(err: serde_saphyr::Error) -> Self {
        Self::Yaml(err.to_string())
    }
}

impl From<serde_saphyr::SerializeError> for UibeniError {
    fn from(err: serde_saphyr::SerializeError) -> Self {
        Self::Yaml(err.to_string())
    }
}

impl From<rusqlite::Error> for UibeniError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Database(err.to_string())
    }
}
