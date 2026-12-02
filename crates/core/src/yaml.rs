//! YAML for a plugin's own files: read a typed value from text or from a
//! file, and write one back.
//!
//! ```
//! use laterite_core::yaml;
//! use serde::Deserialize;
//!
//! #[derive(Deserialize)]
//! struct Plan {
//!     name: String,
//!     seats: u32,
//! }
//!
//! let plan: Plan = yaml::from_str("name: Team\nseats: 5\n").unwrap();
//! assert_eq!((plan.name.as_str(), plan.seats), ("Team", 5));
//! ```

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

/// Why YAML could not be read or written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum YamlError {
    /// The text is not the YAML the type expects. The message names the line.
    #[error("{0}")]
    Parse(String),
    /// The file could not be read.
    #[error("{path}: {message}")]
    File {
        /// The file asked for.
        path: PathBuf,
        /// What went wrong, with the line for a parse error.
        message: String,
    },
    /// The value could not be written as YAML.
    #[error("{0}")]
    Write(String),
}

/// Reads a value from YAML text.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, YamlError> {
    serde_saphyr::from_str(text).map_err(|e| YamlError::Parse(e.to_string()))
}

/// Reads a value from a YAML file. An error names the file.
pub fn from_file<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T, YamlError> {
    let path = path.as_ref();
    let file = |message: String| YamlError::File {
        path: path.to_path_buf(),
        message,
    };
    let text = std::fs::read_to_string(path).map_err(|e| file(e.to_string()))?;
    serde_saphyr::from_str(&text).map_err(|e| file(e.to_string()))
}

/// Reads YAML text as a loose value, for a file whose shape is not known
/// ahead.
pub fn value(text: &str) -> Result<serde_json::Value, YamlError> {
    from_str(text)
}

/// Writes a value as YAML text.
pub fn to_string<T: Serialize>(value: &T) -> Result<String, YamlError> {
    serde_saphyr::to_string(value).map_err(|e| YamlError::Write(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Plan {
        name: String,
        seats: u32,
    }

    #[test]
    fn text_reads_and_writes_back() {
        let plan: Plan = from_str("name: Team\nseats: 5\n").unwrap();
        assert_eq!(plan.seats, 5);
        let written = to_string(&plan).unwrap();
        assert_eq!(from_str::<Plan>(&written).unwrap(), plan);
        assert_eq!(value("a: [1, 2]").unwrap()["a"][1], 2);
    }

    #[test]
    fn a_bad_file_names_itself() {
        assert!(matches!(
            from_str::<Plan>("name: Team\nseats: many\n"),
            Err(YamlError::Parse(_))
        ));
        let dir = std::env::temp_dir().join(format!("lat-yaml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plan.yaml");
        std::fs::write(&path, "name: Team\nseats: many\n").unwrap();
        let error = from_file::<Plan>(&path).unwrap_err().to_string();
        assert!(error.contains("plan.yaml"), "{error}");
        assert!(from_file::<Plan>(dir.join("missing.yaml")).is_err());
        std::fs::write(&path, "name: Team\nseats: 3\n").unwrap();
        assert_eq!(from_file::<Plan>(&path).unwrap().seats, 3);
        std::fs::remove_dir_all(dir).ok();
    }
}
