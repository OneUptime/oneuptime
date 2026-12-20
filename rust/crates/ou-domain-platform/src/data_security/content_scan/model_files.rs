//! Pinned manifest check for Data Security's names-and-addresses NER model (Node's
//! `Model/NameAddressModelFiles.ts` and `Model/NameAddressModel.json`).
//!
//! The Rust backend image intentionally does not bundle the 97 MB ONNX weights or an ONNX
//! runtime (`rust/Dockerfile.app`). Checking the pinned manifest directory reproduces Node's
//! exact warning sentence when the model files are absent or modified, and falls back to
//! `modelCouldNotStartOnServer` if all pinned files are present on disk.

use ou_config::EnvSource;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Environment variable overriding the model directory (`MODEL_DIRECTORY_VARIABLE`).
pub const MODEL_DIRECTORY_VARIABLE: &str = "DATA_SECURITY_MODEL_DIRECTORY";

/// Default model directory from `NameAddressModel.json`.
pub const DEFAULT_MODEL_DIRECTORY: &str = "/usr/src/DataSecurityModel";

/// One pinned file in `NameAddressModel.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedModelFile {
    /// File basename inside the model directory.
    pub name: &'static str,
    /// Expected exact byte size.
    pub bytes: u64,
    /// Expected lowercase hex SHA-256 digest.
    pub sha256: &'static str,
}

/// Pinned files from `packages/Common/Server/Utils/DataSecurity/Model/NameAddressModel.json`.
pub const PINNED_MODEL_FILES: [PinnedModelFile; 4] = [
    PinnedModelFile {
        name: "model_quantized.onnx",
        bytes: 97_541_645,
        sha256: "7470819a0961b246614ceedd940934b8d8ae7c39070cb15508883fe0e6f93012",
    },
    PinnedModelFile {
        name: "vocab.txt",
        bytes: 525_997,
        sha256: "2c6a68543b91336cb07a688b9678a2a61d8ff687ab6885826cd89680785fae40",
    },
    PinnedModelFile {
        name: "config.json",
        bytes: 1_126,
        sha256: "b942516293db81db39bc12b734888dc5e7a7e38c2f5f6f7ecacb337fd716c4c3",
    },
    PinnedModelFile {
        name: "README.md",
        bytes: 8_506,
        sha256: "e39d9b3a38e02a7af00c54568ae44d5c8a3a0a3c7dd3d07e0e53cf5bf000e48a",
    },
];

/// Resolves the configured model directory (`getModelDirectory`).
pub fn model_directory(env: Option<&EnvSource>) -> String {
    env.and_then(|e| {
        e.get(MODEL_DIRECTORY_VARIABLE)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    })
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| DEFAULT_MODEL_DIRECTORY.to_string())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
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
    Ok(hex::encode(hasher.finalize()))
}

/// Checks `directory` for the pinned model files and returns the exact `ScanWarnings.ts` sentence
/// explaining why free-text names-and-addresses NER did not run on this server.
pub fn server_model_unavailable_warning(directory: &str) -> String {
    let dir = Path::new(directory);
    for file in PINNED_MODEL_FILES {
        let path = dir.join(file.name);
        let Ok(meta) = std::fs::metadata(&path) else {
            return format!(
                "Names and street addresses in free text were not looked for: the model's {} is not installed on this server.",
                file.name
            );
        };
        if meta.len() != file.bytes {
            return format!(
                "Names and street addresses in free text were not looked for: the model's {} is not the pinned file on this server.",
                file.name
            );
        }
        match sha256_file(&path) {
            Ok(digest) if digest == file.sha256 => {}
            _ => {
                return format!(
                    "Names and street addresses in free text were not looked for: the model's {} is not the pinned file on this server.",
                    file.name
                );
            }
        }
    }
    "Names and street addresses in free text were not looked for: the model could not start on this server."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_model_directory_emits_exact_node_warning() {
        let missing = "/nonexistent-oneuptime-model-dir-test";
        assert_eq!(
            server_model_unavailable_warning(missing),
            "Names and street addresses in free text were not looked for: the model's model_quantized.onnx is not installed on this server."
        );
    }
}
