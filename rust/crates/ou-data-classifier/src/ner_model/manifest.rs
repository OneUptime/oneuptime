//! Pinned manifest check for Data Security's names-and-addresses NER model (Node's
//! `Model/NameAddressModelFiles.ts` and `Model/NameAddressModel.json`).
//!
//! Nothing is downloaded at run time: before loading the model, every pinned file's byte size and
//! SHA-256 digest are verified against [`PINNED_MODEL_FILES`].

use ou_config::EnvSource;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Environment variable overriding the model directory (`MODEL_DIRECTORY_VARIABLE`).
pub const MODEL_DIRECTORY_VARIABLE: &str = "DATA_SECURITY_MODEL_DIRECTORY";

/// Default model directory from `name_address_model.json`.
pub const DEFAULT_MODEL_DIRECTORY: &str = "/usr/src/DataSecurityModel";

/// Pinned ONNX weights filename.
pub const MODEL_FILE_NAME: &str = "model_quantized.onnx";

/// Pinned WordPiece vocabulary filename.
pub const VOCABULARY_FILE_NAME: &str = "vocab.txt";

/// Pinned model config filename.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// Model identifier as logged on load.
pub const MODEL_NAME: &str = "openmasq/ner-multilingual";

/// Model license as logged on load.
pub const MODEL_LICENCE: &str = "Apache-2.0";

/// One pinned file in `name_address_model.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedModelFile {
    /// File basename inside the model directory.
    pub name: &'static str,
    /// Expected exact byte size.
    pub bytes: u64,
    /// Expected lowercase hex SHA-256 digest.
    pub sha256: &'static str,
}

/// Pinned files from `name_address_model.json`.
pub const PINNED_MODEL_FILES: [PinnedModelFile; 4] = [
    PinnedModelFile {
        name: MODEL_FILE_NAME,
        bytes: 97_541_645,
        sha256: "7470819a0961b246614ceedd940934b8d8ae7c39070cb15508883fe0e6f93012",
    },
    PinnedModelFile {
        name: VOCABULARY_FILE_NAME,
        bytes: 525_997,
        sha256: "2c6a68543b91336cb07a688b9678a2a61d8ff687ab6885826cd89680785fae40",
    },
    PinnedModelFile {
        name: CONFIG_FILE_NAME,
        bytes: 1_126,
        sha256: "b942516293db81db39bc12b734888dc5e7a7e38c2f5f6f7ecacb337fd716c4c3",
    },
    PinnedModelFile {
        name: "README.md",
        bytes: 8_506,
        sha256: "e39d9b3a38e02a7af00c54568ae44d5c8a3a0a3c7dd3d07e0e53cf5bf000e48a",
    },
];

/// Outcome of checking the pinned model files on disk (`ModelFilesCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelFilesCheck {
    /// Every pinned file is present with its exact byte length and SHA-256 digest.
    Ready { directory: String },
    /// A file is missing or its contents do not match the pinned manifest.
    NotReady { reason: String },
}

/// Resolves the configured model directory (`getModelDirectory`).
pub fn model_directory(env: Option<&EnvSource>) -> String {
    env.and_then(|e| {
        e.get(MODEL_DIRECTORY_VARIABLE)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    })
    .or_else(|| {
        if env.is_none() {
            std::env::var(MODEL_DIRECTORY_VARIABLE)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        }
    })
    .unwrap_or_else(|| DEFAULT_MODEL_DIRECTORY.to_string())
}

/// Lowercase hex SHA-256 digest of a file on disk.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

/// Verifies every file of the pinned manifest in `directory` (`checkModelFiles`).
pub fn check_model_files(directory: &str) -> ModelFilesCheck {
    let dir = Path::new(directory);
    for file in PINNED_MODEL_FILES {
        let path = dir.join(file.name);
        let Ok(meta) = std::fs::metadata(&path) else {
            return ModelFilesCheck::NotReady {
                reason: format!("the model's {} is not installed", file.name),
            };
        };
        if meta.len() != file.bytes {
            return ModelFilesCheck::NotReady {
                reason: format!("the model's {} is not the pinned file", file.name),
            };
        }
        match sha256_file(&path) {
            Ok(digest) if digest == file.sha256 => {}
            _ => {
                return ModelFilesCheck::NotReady {
                    reason: format!("the model's {} is not the pinned file", file.name),
                };
            }
        }
    }
    ModelFilesCheck::Ready {
        directory: directory.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_json_agrees_with_compiled_constants() -> Result<(), serde_json::Error> {
        let raw = include_str!("name_address_model.json");
        let parsed: serde_json::Value = serde_json::from_str(raw)?;
        assert_eq!(parsed["name"].as_str(), Some(MODEL_NAME));
        assert_eq!(parsed["licence"].as_str(), Some(MODEL_LICENCE));
        assert_eq!(parsed["directory"].as_str(), Some(DEFAULT_MODEL_DIRECTORY));
        let files = parsed["files"].as_array();
        assert_eq!(files.map(Vec::len), Some(PINNED_MODEL_FILES.len()));
        if let Some(files) = files {
            for (json_file, pinned) in files.iter().zip(PINNED_MODEL_FILES.iter()) {
                assert_eq!(json_file["name"].as_str(), Some(pinned.name));
                assert_eq!(json_file["bytes"].as_u64(), Some(pinned.bytes));
                assert_eq!(json_file["sha256"].as_str(), Some(pinned.sha256));
            }
        }
        Ok(())
    }

    #[test]
    fn missing_and_tampered_model_files_report_exact_reasons() {
        let missing = "/nonexistent-oneuptime-ner-manifest-check";
        assert_eq!(
            check_model_files(missing),
            ModelFilesCheck::NotReady {
                reason: "the model's model_quantized.onnx is not installed".to_string()
            }
        );

        let dir = std::env::temp_dir().join(format!("ou-ner-manifest-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join(MODEL_FILE_NAME), b"wrong");
            assert_eq!(
                check_model_files(&dir.to_string_lossy()),
                ModelFilesCheck::NotReady {
                    reason: "the model's model_quantized.onnx is not the pinned file".to_string()
                }
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn sha256_file_hashes_empty_and_multichunk_files() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "ou-ner-sha256-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir)?;

        let empty = dir.join("empty.bin");
        std::fs::write(&empty, b"")?;
        assert_eq!(
            sha256_file(&empty)?,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let large = dir.join("large.bin");
        let payload = vec![b'a'; 70 * 1024];
        std::fs::write(&large, &payload)?;
        let expected_hash = {
            let digest = Sha256::digest(&payload);
            let mut hex = String::with_capacity(64);
            for byte in digest {
                let _ = write!(&mut hex, "{byte:02x}");
            }
            hex
        };
        assert_eq!(sha256_file(&large)?, expected_hash);
        assert!(sha256_file(&dir.join("missing.bin")).is_err());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
