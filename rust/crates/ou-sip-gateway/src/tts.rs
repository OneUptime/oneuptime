//! Offline speech (`TtsEngine.ts`), with no call to any cloud service.
//!
//! In order of preference:
//!   1. Piper's ONNX neural voices, a model and its `.onnx.json` in `PIPER_VOICES_DIR`;
//!   2. eSpeak-NG, built into the image (many languages, small);
//!   3. a synthetic tone (tests, or an image with neither).
//!
//! The binaries are started directly, never through a shell, so an alert's
//! text cannot become a command.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::g711::{generate_sine_tone_pcm16, parse_wav_to_pcm16_mono8k};
use crate::GatewayError;

/// A speech backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TtsBackendKind {
    #[serde(rename = "piper")]
    Piper,
    #[serde(rename = "espeak-ng")]
    EspeakNg,
    #[serde(rename = "synthetic")]
    Synthetic,
}

impl TtsBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Piper => "piper",
            Self::EspeakNg => "espeak-ng",
            Self::Synthetic => "synthetic",
        }
    }
}

/// `TTS_ENGINE`: a backend, or `auto` for the best one there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TtsPreference {
    #[default]
    Auto,
    Only(TtsBackendKind),
}

impl TtsPreference {
    /// `piper`, `espeak-ng` or `synthetic` in any case; anything else is `auto`.
    pub fn parse_lenient(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "piper" => Self::Only(TtsBackendKind::Piper),
            "espeak-ng" => Self::Only(TtsBackendKind::EspeakNg),
            "synthetic" => Self::Only(TtsBackendKind::Synthetic),
            _ => Self::Auto,
        }
    }
}

/// How an engine is made: unset fields take the image's binaries and `/voices`.
#[derive(Debug, Clone, Default)]
pub struct TtsEngineConfig {
    pub engine_preference: TtsPreference,
    pub piper_binary: Option<String>,
    pub piper_voices_dir: Option<String>,
    pub espeak_binary: Option<String>,
}

/// What `/voices` and `/healthz` say of the speech backends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsVoicesInfo {
    pub active_engine: TtsBackendKind,
    pub piper_binary_available: bool,
    pub piper_voices: Vec<String>,
    pub orphaned_piper_voices: Vec<String>,
    pub espeak_available: bool,
    pub warning: Option<String>,
}

/// Whether the safe-language pattern `/^[a-zA-Z]{2,3}(?:[-_][a-zA-Z0-9]{2,4})?$/` matches.
fn is_safe_language(value: &str) -> bool {
    let bytes = value.as_bytes();
    let letters = bytes.iter().take_while(|b| b.is_ascii_alphabetic()).count();
    if !(2..=3).contains(&letters) {
        // Four letters or more is no language (the pattern allows at most three).
        return false;
    }
    let rest = &bytes[letters..];
    match rest.split_first() {
        None => true,
        Some((separator, region)) => {
            (*separator == b'-' || *separator == b'_')
                && (2..=4).contains(&region.len())
                && region.iter().all(u8::is_ascii_alphanumeric)
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether `bin` can be run (`isBinaryAvailable`): `which` finds it (an
/// executable file at that path when it names a path, else in a `PATH`
/// directory), or something exists at `bin`.
fn is_binary_available(bin: &str) -> bool {
    let found = if bin.contains('/') {
        is_executable_file(Path::new(bin))
    } else {
        std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| {
                let dir = if dir.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    dir
                };
                is_executable_file(&dir.join(bin))
            })
        })
    };
    found || (!bin.is_empty() && Path::new(bin).exists())
}

/// The models of a voices folder: `.onnx` files with their `.onnx.json` beside
/// them, and those without, each sorted as JavaScript sorts strings.
fn scan_piper_onnx_models(voices_dir: &str) -> (Vec<String>, Vec<String>) {
    if voices_dir.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Ok(entries) = std::fs::read_dir(voices_dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut valid = Vec::new();
    let mut orphaned = Vec::new();
    for name in &names {
        if !name.ends_with(".onnx") {
            continue;
        }
        let sidecar = format!("{name}.json");
        if names.contains(&sidecar) {
            valid.push(name.clone());
        } else {
            orphaned.push(name.clone());
        }
    }
    (valid, orphaned)
}

/// A fresh file in the system's temporary folder, named as Node's gateway named them.
fn temporary_wav(prefix: &str) -> PathBuf {
    let millis = chrono::Utc::now().timestamp_millis();
    let random = format!("{:x}", rand::random::<u64>());
    std::env::temp_dir().join(format!("oneuptime-{prefix}-{millis}-{random}.wav"))
}

/// Removes a file if it is there, as `fs.rmSync(path, { force: true })` does.
fn remove_quietly(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn read_wav(path: &Path) -> Result<Vec<i16>, GatewayError> {
    let wav = std::fs::read(path)?;
    parse_wav_to_pcm16_mono8k(&wav)
}

/// The offline speech synthesizer (`TtsEngine`).
#[derive(Debug, Clone)]
pub struct TtsEngine {
    engine_preference: TtsPreference,
    piper_binary: String,
    piper_voices_dir: String,
    espeak_binary: String,
    command_timeout: Duration,
}

impl Default for TtsEngine {
    fn default() -> Self {
        Self::new(TtsEngineConfig::default())
    }
}

impl TtsEngine {
    pub fn new(config: TtsEngineConfig) -> Self {
        let or = |value: Option<String>, default: &str| {
            value
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| default.to_string())
        };
        Self {
            engine_preference: config.engine_preference,
            piper_binary: or(config.piper_binary, "piper"),
            piper_voices_dir: or(config.piper_voices_dir, "/voices"),
            espeak_binary: or(config.espeak_binary, "espeak-ng"),
            command_timeout: Duration::from_secs(15),
        }
    }

    pub fn preference(&self) -> TtsPreference {
        self.engine_preference
    }

    /// Which backend speaks, the voices there are, and what is wrong (`inspect`).
    pub fn inspect(&self) -> TtsVoicesInfo {
        let (valid_models, orphaned_models) = scan_piper_onnx_models(&self.piper_voices_dir);
        let piper_binary_available = is_binary_available(&self.piper_binary);
        let has_piper = !valid_models.is_empty() && piper_binary_available;
        let has_espeak = is_binary_available(&self.espeak_binary);

        let active_engine = match self.engine_preference {
            TtsPreference::Only(TtsBackendKind::Synthetic) => TtsBackendKind::Synthetic,
            TtsPreference::Only(TtsBackendKind::Piper) => {
                if has_piper {
                    TtsBackendKind::Piper
                } else if has_espeak {
                    TtsBackendKind::EspeakNg
                } else {
                    TtsBackendKind::Synthetic
                }
            }
            TtsPreference::Only(TtsBackendKind::EspeakNg) => {
                if has_espeak {
                    TtsBackendKind::EspeakNg
                } else {
                    TtsBackendKind::Synthetic
                }
            }
            TtsPreference::Auto => {
                if has_piper {
                    TtsBackendKind::Piper
                } else if has_espeak {
                    TtsBackendKind::EspeakNg
                } else {
                    TtsBackendKind::Synthetic
                }
            }
        };

        let mut warnings = Vec::new();
        let active = active_engine.as_str();
        if self.engine_preference == TtsPreference::Only(TtsBackendKind::Piper) && !has_piper {
            if !piper_binary_available {
                warnings.push(format!(
                    "TTS_ENGINE=piper requested, but the \"{}\" binary is unavailable; falling back to {active}.",
                    self.piper_binary
                ));
            } else if valid_models.is_empty() {
                warnings.push(format!(
                    "TTS_ENGINE=piper requested, but no valid .onnx + .onnx.json voice pair was found in {}; falling back to {active}.",
                    self.piper_voices_dir
                ));
            }
        } else if self.engine_preference != TtsPreference::Only(TtsBackendKind::Synthetic)
            && !valid_models.is_empty()
            && !piper_binary_available
        {
            warnings.push(format!(
                "Found {} Piper model(s) in {}, but the \"{}\" binary is not available on PATH; falling back to {active}.",
                valid_models.len(),
                self.piper_voices_dir,
                self.piper_binary
            ));
        }
        if !orphaned_models.is_empty() {
            warnings.push(format!(
                "Ignored Piper model(s) missing paired .onnx.json metadata in {}: {}.",
                self.piper_voices_dir,
                orphaned_models.join(", ")
            ));
        }

        TtsVoicesInfo {
            active_engine,
            piper_binary_available,
            piper_voices: valid_models,
            orphaned_piper_voices: orphaned_models,
            espeak_available: has_espeak,
            warning: if warnings.is_empty() {
                None
            } else {
                Some(warnings.join(" "))
            },
        }
    }

    /// The Piper model that would speak `language` (`resolvePiperModel`).
    pub fn resolve_piper_model(&self, language: Option<&str>) -> Option<String> {
        let (valid_models, _) = scan_piper_onnx_models(&self.piper_voices_dir);
        if valid_models.is_empty() {
            return None;
        }
        Some(self.pick_piper_model(language, &valid_models))
    }

    /// The language of the Piper voice that speaks when none is asked for
    /// (`de_DE`), which its model's name begins with.
    pub fn voice_language(&self) -> Option<String> {
        let model = self.resolve_piper_model(None)?;
        let name = Path::new(&model).file_name()?.to_str()?;
        let (language, _) = name.split_once('-')?;
        Some(language.to_string())
    }

    /// The model for `language`: one whose name starts with the language as
    /// asked (`fr_FR`), else with its primary part (`fr_`), else the first.
    fn pick_piper_model(&self, language: Option<&str>, models: &[String]) -> String {
        let lowered = language
            .filter(|language| !language.is_empty())
            .unwrap_or("en")
            .to_lowercase();
        // `.replace("-", "_")` replaces the first only.
        let lang_prefix = lowered.replacen('-', "_", 1);
        let primary = lang_prefix
            .split('_')
            .next()
            .filter(|primary| !primary.is_empty())
            .unwrap_or("en")
            .to_string();

        let chosen = models
            .iter()
            .find(|model| model.to_lowercase().starts_with(&lang_prefix))
            .or_else(|| {
                models
                    .iter()
                    .find(|model| model.to_lowercase().starts_with(&format!("{primary}_")))
            })
            .or_else(|| models.first())
            .cloned()
            .unwrap_or_default();
        Path::new(&self.piper_voices_dir)
            .join(chosen)
            .to_string_lossy()
            .into_owned()
    }

    /// Speaks `text` as 8 kHz mono samples (`synthesizeToPcm16Mono8k`): with
    /// Piper when it is the backend, else eSpeak-NG when it is there, else a
    /// tone of up to 1.2 s.
    pub async fn synthesize_to_pcm16_mono8k(&self, text: &str, language: Option<&str>) -> Vec<i16> {
        let source = if text.is_empty() {
            "OneUptime alert notification."
        } else {
            text
        };
        let clean_text =
            ou_config::js::substring(ou_config::js::trim(&source.replace('\0', " ")), 4096);
        let info = self.inspect();

        if info.active_engine == TtsBackendKind::Piper {
            if let Ok(pcm) = self
                .run_piper(&clean_text, language, &info.piper_voices)
                .await
            {
                return pcm;
            }
        }

        if (info.active_engine == TtsBackendKind::EspeakNg || info.espeak_available)
            && self.engine_preference != TtsPreference::Only(TtsBackendKind::Synthetic)
        {
            if let Ok(pcm) = self.run_espeak(&clean_text, language).await {
                return pcm;
            }
        }

        let length = ou_config::js::utf16_len(&clean_text) as f64;
        let duration_ms = (length * 10.0).clamp(200.0, 1200.0);
        generate_sine_tone_pcm16(duration_ms, 440.0, 8000.0, 9000.0)
    }

    async fn run_piper(
        &self,
        text: &str,
        language: Option<&str>,
        models: &[String],
    ) -> Result<Vec<i16>, GatewayError> {
        let model_path = self.pick_piper_model(language, models);
        let tmp_file = temporary_wav("piper");
        let result = self.piper_to(&model_path, &tmp_file, text).await;
        remove_quietly(&tmp_file);
        result
    }

    async fn piper_to(
        &self,
        model_path: &str,
        tmp_file: &Path,
        text: &str,
    ) -> Result<Vec<i16>, GatewayError> {
        let mut child = Command::new(&self.piper_binary)
            .arg("--model")
            .arg(model_path)
            .arg("--output_file")
            .arg(tmp_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;

        const PIPER_STDERR_MAX_BYTES: u64 = 64 * 1024;
        let timeout = self.command_timeout;

        let mut stderr_pipe = child.stderr.take();
        let stderr_reader = tokio::spawn(async move {
            let mut stderr = Vec::new();
            if let Some(pipe) = stderr_pipe.take() {
                let _ = pipe
                    .take(PIPER_STDERR_MAX_BYTES)
                    .read_to_end(&mut stderr)
                    .await;
            }
            String::from_utf8_lossy(&stderr).into_owned()
        });

        if let Some(mut stdin) = child.stdin.take() {
            // Piper may exit before reading it all; its exit code says how it went.
            let _ = stdin.write_all(format!("{text}\n").as_bytes()).await;
            drop(stdin);
        }

        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                stderr_reader.abort();
                return Err(GatewayError::Message(format!(
                    "Piper timed out after {}ms.",
                    timeout.as_millis()
                )));
            }
        };
        let stderr = stderr_reader.await.unwrap_or_default();
        if !status.success() || !tmp_file.exists() {
            let code = status
                .code()
                .map_or_else(|| "null".to_string(), |code| code.to_string());
            return Err(GatewayError::Message(format!(
                "Piper exited with code {code}: {stderr}"
            )));
        }
        read_wav(tmp_file)
    }

    async fn run_espeak(
        &self,
        text: &str,
        language: Option<&str>,
    ) -> Result<Vec<i16>, GatewayError> {
        let clean_lang = language
            .map(ou_config::js::trim)
            .filter(|language| is_safe_language(language))
            .map(|language| {
                language
                    .to_lowercase()
                    .split(['-', '_'])
                    .next()
                    .unwrap_or_default()
                    .to_string()
            })
            .unwrap_or_else(|| "en".to_string());
        let tmp_file = temporary_wav("espeak");
        let result = self.espeak_to(&clean_lang, &tmp_file, text).await;
        remove_quietly(&tmp_file);
        result
    }

    async fn espeak_to(
        &self,
        lang: &str,
        tmp_file: &Path,
        text: &str,
    ) -> Result<Vec<i16>, GatewayError> {
        let mut child = Command::new(&self.espeak_binary)
            .arg("-v")
            .arg(lang)
            .arg("-s")
            .arg("150")
            .arg("-w")
            .arg(tmp_file)
            .arg("--")
            .arg(text)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let timeout = self.command_timeout;
        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(GatewayError::Message(format!(
                    "eSpeak-NG timed out after {}ms.",
                    timeout.as_millis()
                )));
            }
        };
        if !status.success() {
            return Err(GatewayError::Message(format!(
                "Command failed: {} exited with {status}",
                self.espeak_binary
            )));
        }
        if !tmp_file.exists() {
            return Err(GatewayError::Message(
                "eSpeak-NG produced no WAV file.".to_string(),
            ));
        }
        read_wav(tmp_file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn languages_espeak_is_asked_for_are_safe() {
        assert!(is_safe_language("en"));
        assert!(is_safe_language("de-DE"));
        assert!(is_safe_language("zh_Hant"));
        assert!(is_safe_language("yue"));
        assert!(!is_safe_language("e"));
        assert!(!is_safe_language("engl"));
        assert!(!is_safe_language("en-"));
        assert!(!is_safe_language("en-US-x"));
        assert!(!is_safe_language("en;rm -rf"));
    }

    #[test]
    fn preferences_and_backend_kinds_cover_all_variants() {
        assert_eq!(TtsBackendKind::Piper.as_str(), "piper");
        assert_eq!(TtsBackendKind::EspeakNg.as_str(), "espeak-ng");
        assert_eq!(TtsBackendKind::Synthetic.as_str(), "synthetic");
        assert_eq!(
            TtsPreference::parse_lenient("PIPER"),
            TtsPreference::Only(TtsBackendKind::Piper)
        );
        assert_eq!(
            TtsPreference::parse_lenient("ESPEAK-NG"),
            TtsPreference::Only(TtsBackendKind::EspeakNg)
        );
        assert_eq!(
            TtsPreference::parse_lenient("synthetic"),
            TtsPreference::Only(TtsBackendKind::Synthetic)
        );
        assert_eq!(TtsPreference::parse_lenient("google"), TtsPreference::Auto);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn espeak_and_piper_inspect_fallback_timeout_and_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let empty_dir = tempfile::tempdir()?;

        // Build a minimal valid 8kHz mono PCM16 WAV fixture (100 samples of constant 1234).
        let mut wav_bytes = Vec::new();
        let data_len: u32 = 200;
        wav_bytes.extend_from_slice(b"RIFF");
        wav_bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav_bytes.extend_from_slice(b"WAVEfmt ");
        wav_bytes.extend_from_slice(&16_u32.to_le_bytes());
        wav_bytes.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        wav_bytes.extend_from_slice(&1_u16.to_le_bytes()); // mono
        wav_bytes.extend_from_slice(&8000_u32.to_le_bytes());
        wav_bytes.extend_from_slice(&16000_u32.to_le_bytes());
        wav_bytes.extend_from_slice(&2_u16.to_le_bytes());
        wav_bytes.extend_from_slice(&16_u16.to_le_bytes());
        wav_bytes.extend_from_slice(b"data");
        wav_bytes.extend_from_slice(&data_len.to_le_bytes());
        for _ in 0..100 {
            wav_bytes.extend_from_slice(&1234_i16.to_le_bytes());
        }
        let fixture_wav = dir.path().join("fixture.wav");
        std::fs::write(&fixture_wav, &wav_bytes)?;

        // Fake eSpeak binary that copies fixture_wav to the -w path.
        let ok_espeak = dir.path().join("ok-espeak.sh");
        std::fs::write(
            &ok_espeak,
            format!(
                "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-w\" ]; then out=\"$2\"; shift 2; continue; fi\n  shift\ndone\ncp {} \"$out\"\n",
                fixture_wav.display()
            ),
        )?;
        std::fs::set_permissions(&ok_espeak, std::fs::Permissions::from_mode(0o755))?;

        // Fake eSpeak that exits 0 without creating a WAV file.
        let empty_espeak = dir.path().join("empty-espeak.sh");
        std::fs::write(&empty_espeak, "#!/bin/sh\nexit 0\n")?;
        std::fs::set_permissions(&empty_espeak, std::fs::Permissions::from_mode(0o755))?;

        // Fake eSpeak that fails with exit code 2.
        let fail_espeak = dir.path().join("fail-espeak.sh");
        std::fs::write(&fail_espeak, "#!/bin/sh\nexit 2\n")?;
        std::fs::set_permissions(&fail_espeak, std::fs::Permissions::from_mode(0o755))?;

        // Fake eSpeak that hangs to test command_timeout.
        let hang_espeak = dir.path().join("hang-espeak.sh");
        std::fs::write(&hang_espeak, "#!/bin/sh\nexec sleep 30\n")?;
        std::fs::set_permissions(&hang_espeak, std::fs::Permissions::from_mode(0o755))?;

        // Inspect with Only(Piper) + piper binary available but NO models -> falls back to eSpeak.
        let piper_stub = dir.path().join("piper-stub.sh");
        std::fs::write(&piper_stub, "#!/bin/sh\nexit 1\n")?;
        std::fs::set_permissions(&piper_stub, std::fs::Permissions::from_mode(0o755))?;

        let engine_no_models = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::Piper),
            piper_binary: Some(piper_stub.to_string_lossy().into_owned()),
            piper_voices_dir: Some(empty_dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some(ok_espeak.to_string_lossy().into_owned()),
        });
        assert_eq!(
            engine_no_models.preference(),
            TtsPreference::Only(TtsBackendKind::Piper)
        );
        assert_eq!(engine_no_models.resolve_piper_model(Some("en")), None);
        let info = engine_no_models.inspect();
        assert_eq!(info.active_engine, TtsBackendKind::EspeakNg);
        assert!(
            info.warning
                .as_deref()
                .is_some_and(|w| w.contains("no valid .onnx + .onnx.json")),
            "{info:?}"
        );

        // Inspect with Only(EspeakNg) when binary is missing -> Synthetic.
        let missing_espeak = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::EspeakNg),
            piper_binary: Some("/nonexistent/piper-xyz".to_string()),
            piper_voices_dir: Some(empty_dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some("/nonexistent/espeak-xyz".to_string()),
        });
        assert_eq!(
            missing_espeak.inspect().active_engine,
            TtsBackendKind::Synthetic
        );

        // Inspect with Auto + valid eSpeak and empty piper voices -> EspeakNg.
        let auto_espeak = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Auto,
            piper_binary: Some("/nonexistent/piper-xyz".to_string()),
            piper_voices_dir: Some(empty_dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some(ok_espeak.to_string_lossy().into_owned()),
        });
        assert_eq!(
            auto_espeak.inspect().active_engine,
            TtsBackendKind::EspeakNg
        );

        // Successful eSpeak synthesis with safe language tag ("de-DE") and empty text fallback.
        let samples = auto_espeak
            .synthesize_to_pcm16_mono8k("", Some("de-DE"))
            .await;
        assert_eq!(samples.len(), 100);
        assert_eq!(samples[0], 1234);

        // Failing eSpeak -> falls back cleanly to synthetic tone.
        let mut failing_espeak = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::EspeakNg),
            piper_binary: Some("/nonexistent/piper-xyz".to_string()),
            piper_voices_dir: Some(empty_dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some(fail_espeak.to_string_lossy().into_owned()),
        });
        let err = failing_espeak
            .run_espeak("hello", Some("bad;lang"))
            .await
            .err()
            .ok_or("expected fail_espeak error")?;
        assert!(err.to_string().contains("Command failed"), "{err}");
        let fallback_pcm = failing_espeak
            .synthesize_to_pcm16_mono8k("hello", None)
            .await;
        assert!(!fallback_pcm.is_empty());

        // eSpeak exiting 0 without writing WAV.
        failing_espeak.espeak_binary = empty_espeak.to_string_lossy().into_owned();
        let err = failing_espeak
            .run_espeak("hello", None)
            .await
            .err()
            .ok_or("expected missing WAV error")?;
        assert!(err.to_string().contains("produced no WAV file"), "{err}");

        // eSpeak timeout.
        failing_espeak.espeak_binary = hang_espeak.to_string_lossy().into_owned();
        failing_espeak.command_timeout = Duration::from_millis(80);
        let err = failing_espeak
            .run_espeak("hello", None)
            .await
            .err()
            .ok_or("expected eSpeak timeout")?;
        assert!(
            err.to_string().contains("eSpeak-NG timed out after 80ms."),
            "{err}"
        );

        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn piper_times_out_and_caps_stderr_read() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let hang_script = dir.path().join("hang-piper.sh");
        std::fs::write(&hang_script, "#!/bin/sh\nexec sleep 30\n")?;
        std::fs::set_permissions(&hang_script, std::fs::Permissions::from_mode(0o755))?;

        let mut engine = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::Piper),
            piper_binary: Some(hang_script.to_string_lossy().into_owned()),
            piper_voices_dir: Some(dir.path().to_string_lossy().into_owned()),
            espeak_binary: None,
        });
        engine.command_timeout = Duration::from_millis(150);

        let wav = dir.path().join("out.wav");
        let err = engine.piper_to("model.onnx", &wav, "hello").await;
        assert!(
            matches!(err, Err(GatewayError::Message(ref m)) if m.contains("Piper timed out after 150ms.")),
            "expected Piper timeout error, got {err:?}"
        );

        let noisy_script = dir.path().join("noisy-piper.sh");
        std::fs::write(
            &noisy_script,
            "#!/bin/sh\nhead -c 131072 /dev/zero | tr '\\0' 'E' >&2\nexit 1\n",
        )?;
        std::fs::set_permissions(&noisy_script, std::fs::Permissions::from_mode(0o755))?;
        engine.piper_binary = noisy_script.to_string_lossy().into_owned();
        engine.command_timeout = Duration::from_secs(5);
        let noisy_err = engine.piper_to("model.onnx", &wav, "hello").await;
        match noisy_err {
            Err(GatewayError::Message(msg)) => {
                assert!(
                    msg.len() <= 64 * 1024 + 64,
                    "stderr message should be capped at 64 KiB, got {} bytes",
                    msg.len()
                );
            }
            other => return Err(format!("expected Piper error, got {other:?}").into()),
        }
        Ok(())
    }
}
