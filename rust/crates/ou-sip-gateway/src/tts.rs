//! Offline speech (`TtsEngine.ts`), with no call to any cloud service.
//!
//! In order of preference:
//!   1. Piper's ONNX neural voices, a model and its `.onnx.json` in `PIPER_VOICES_DIR`;
//!   2. eSpeak-NG, built into the image (many languages, small).
//!
//! Each reads only words of a language it knows. When neither can, whoever wants to speak is told
//! why. The tests have a tone instead of a voice (`TTS_ENGINE=synthetic`).
//!
//! The binaries are started directly, never through a shell, so an alert's
//! text cannot become a command.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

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

/// What somebody is to hear.
#[derive(Debug, Clone, Copy, Default)]
pub struct Speech<'a> {
    pub text: &'a str,
    /// The language of the text ("de", "de-DE").
    pub language: Option<&'a str>,
    /// The same in English, for a language no engine here reads.
    pub english: Option<&'a str>,
}

/// The same as sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    /// 8 kHz mono.
    pub samples: Vec<i16>,
    /// Whether it is the English of a text in another language.
    pub in_english: bool,
}

/// Languages eSpeak-NG has a voice for, but does not read as people write them: of Japanese it
/// knows no Kanji, and Arabic is written without the vowels it needs.
const ESPEAK_DOES_NOT_READ: [&str; 2] = ["ja", "ar"];

/// How much is told of what an engine said when it failed.
const TOLD_OF_A_FAILURE: usize = 500;

/// What `/voices` and `/healthz` say of the speech backends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsVoicesInfo {
    /// None when there is no engine to speak with.
    pub active_engine: Option<TtsBackendKind>,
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

/// What `engine` has written to `path`. A voice it cannot use may give a file without any sound.
fn read_spoken(engine: &str, path: &Path) -> Result<Vec<i16>, GatewayError> {
    if !path.exists() {
        return Err(GatewayError::Message(format!(
            "{engine} produced no WAV file."
        )));
    }
    let wav = std::fs::read(path)?;
    let samples = parse_wav_to_pcm16_mono8k(&wav)?;
    if samples.is_empty() {
        return Err(GatewayError::Message(format!("{engine} said nothing.")));
    }
    Ok(samples)
}

/// The first part of a language: "de" of "de-DE".
fn primary_language(language: &str) -> String {
    let primary = language.split(['-', '_']).next().unwrap_or_default();
    primary.to_lowercase()
}

/// Words, and the voice that is asked to say them.
struct Way<'a> {
    text: &'a str,
    in_english: bool,
    voice: Voice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Voice {
    /// A model of Piper's, by its path.
    Piper(String),
    /// eSpeak-NG's of a language.
    Espeak(Option<String>),
}

/// Why each engine did not speak when it was last asked to.
#[derive(Debug, Default)]
struct Failures {
    piper: Option<String>,
    espeak: Option<String>,
}

/// The offline speech synthesizer (`TtsEngine`).
#[derive(Debug, Clone)]
pub struct TtsEngine {
    engine_preference: TtsPreference,
    piper_binary: String,
    piper_voices_dir: String,
    espeak_binary: String,
    command_timeout: Duration,
    failures: Arc<Mutex<Failures>>,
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
            failures: Arc::default(),
        }
    }

    /// Which backend speaks, the voices there are, and what is wrong (`inspect`).
    pub fn inspect(&self) -> TtsVoicesInfo {
        let (valid_models, orphaned_models) = scan_piper_onnx_models(&self.piper_voices_dir);
        let piper_binary_available = is_binary_available(&self.piper_binary);
        let has_piper = !valid_models.is_empty() && piper_binary_available;
        let has_espeak = is_binary_available(&self.espeak_binary);

        let piper = has_piper.then_some(TtsBackendKind::Piper);
        let espeak = has_espeak.then_some(TtsBackendKind::EspeakNg);
        let active_engine = match self.engine_preference {
            TtsPreference::Only(TtsBackendKind::Synthetic) => Some(TtsBackendKind::Synthetic),
            TtsPreference::Only(TtsBackendKind::EspeakNg) => espeak,
            TtsPreference::Only(TtsBackendKind::Piper) | TtsPreference::Auto => piper.or(espeak),
        };

        let mut warnings = Vec::new();
        let instead = active_engine.map_or_else(
            || "nothing else can speak".to_string(),
            |engine| format!("falling back to {}", engine.as_str()),
        );
        if self.engine_preference == TtsPreference::Only(TtsBackendKind::Piper) && !has_piper {
            if !piper_binary_available {
                warnings.push(format!(
                    "TTS_ENGINE=piper requested, but the \"{}\" binary is unavailable; {instead}.",
                    self.piper_binary
                ));
            } else if valid_models.is_empty() {
                warnings.push(format!(
                    "TTS_ENGINE=piper requested, but no valid .onnx + .onnx.json voice pair was found in {}; {instead}.",
                    self.piper_voices_dir
                ));
            }
        } else if self.engine_preference != TtsPreference::Only(TtsBackendKind::Synthetic)
            && !valid_models.is_empty()
            && !piper_binary_available
        {
            warnings.push(format!(
                "Found {} Piper model(s) in {}, but the \"{}\" binary is not available on PATH; {instead}.",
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
        if active_engine.is_none() {
            warnings.push(self.nothing_speaks());
        }
        let failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        for (engine, why) in [("Piper", &failures.piper), ("eSpeak-NG", &failures.espeak)] {
            warnings.extend((why.as_ref()).map(|why| {
                let why = why.trim_end_matches('.');
                format!("{engine} failed when it was last asked: {why}.")
            }));
        }
        drop(failures);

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

    fn nothing_speaks(&self) -> String {
        format!(
            "The gateway has no voice: there is none of Piper's in {}, and no eSpeak-NG. Every call fails until there is one.",
            self.piper_voices_dir
        )
    }

    /// The Piper model that would speak `language` (`resolvePiperModel`).
    pub fn resolve_piper_model(&self, language: Option<&str>) -> Option<String> {
        let (valid_models, _) = scan_piper_onnx_models(&self.piper_voices_dir);
        self.pick_piper_model(language, &valid_models)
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
    /// asked (`fr_FR`), else with its primary part (`fr_`). A text in no
    /// language that is known is for the first there is, if none is English.
    fn pick_piper_model(&self, language: Option<&str>, models: &[String]) -> Option<String> {
        let language = language.filter(|language| !language.is_empty());
        let lowered = language.unwrap_or("en").to_lowercase();
        // `.replace("-", "_")` replaces the first only.
        let lang_prefix = lowered.replacen('-', "_", 1);
        let primary = primary_language(&lang_prefix);

        let chosen = models
            .iter()
            .find(|model| model.to_lowercase().starts_with(&lang_prefix))
            .or_else(|| {
                models
                    .iter()
                    .find(|model| model.to_lowercase().starts_with(&format!("{primary}_")))
            })
            .or_else(|| models.first().filter(|_| language.is_none()))?;
        let path = Path::new(&self.piper_voices_dir).join(chosen);
        Some(path.to_string_lossy().into_owned())
    }

    /// The ways to say it, the best first: in its own language with Piper, then with eSpeak-NG,
    /// then in English. Whoever sends no English words for a language that nothing reads still has
    /// it said by some voice.
    fn ways<'a>(&self, speech: &Speech<'a>, info: &TtsVoicesInfo) -> Vec<Way<'a>> {
        let has_piper = info.active_engine == Some(TtsBackendKind::Piper);
        let spoken_in = |language: Option<&str>| {
            let model = self.pick_piper_model(language, &info.piper_voices);
            let model = model.filter(|_| has_piper).map(Voice::Piper);
            let is_read = !language.is_some_and(|language| {
                ESPEAK_DOES_NOT_READ.contains(&primary_language(language).as_str())
            });
            let espeak = (info.espeak_available && is_read)
                .then(|| Voice::Espeak(language.map(str::to_string)));
            model.into_iter().chain(espeak)
        };
        let theirs = |voice| Way {
            text: speech.text,
            in_english: false,
            voice,
        };
        let in_english = |voice| Way {
            text: speech.english.unwrap_or(speech.text),
            in_english: speech.english.is_some(),
            voice,
        };

        let mut ways: Vec<_> = spoken_in(speech.language).map(theirs).collect();
        let is_english = speech
            .language
            .is_none_or(|language| primary_language(language) == "en");
        if speech.english.is_some() && !is_english {
            ways.extend(spoken_in(Some("en")).map(in_english));
        }
        if ways.is_empty() {
            let any = if info.espeak_available {
                Some(Voice::Espeak(speech.language.map(str::to_string)))
            } else {
                let model = self.pick_piper_model(None, &info.piper_voices);
                model.filter(|_| has_piper).map(Voice::Piper)
            };
            ways.extend(any.map(in_english));
        }
        ways
    }

    /// Speaks (`synthesizeToPcm16Mono8k`), or says why nothing here can.
    pub async fn speak(&self, speech: &Speech<'_>) -> Result<Spoken, GatewayError> {
        let cleaned = |text: &str| {
            let text = if text.is_empty() {
                "OneUptime alert notification."
            } else {
                text
            };
            let spaced = text.split('\0').collect::<Vec<_>>().join(" ");
            ou_config::js::substring(ou_config::js::trim(&spaced), 4096)
        };
        if self.engine_preference == TtsPreference::Only(TtsBackendKind::Synthetic) {
            let length = ou_config::js::utf16_len(&cleaned(speech.text)) as f64;
            let duration_ms = (length * 10.0).clamp(200.0, 1200.0);
            return Ok(Spoken {
                samples: generate_sine_tone_pcm16(duration_ms, 440.0, 8000.0, 9000.0),
                in_english: false,
            });
        }

        let info = self.inspect();
        let mut failed = Vec::new();
        for Way {
            text,
            in_english,
            voice,
        } in self.ways(speech, &info)
        {
            let text = cleaned(text);
            let spoken = match &voice {
                Voice::Piper(model) => self.run_piper(&text, model).await,
                Voice::Espeak(language) => self.run_espeak(&text, language.as_deref()).await,
            };
            let why = spoken.as_ref().err().map(ToString::to_string);
            self.remember(&voice, why.as_ref());
            let Some(why) = why else {
                return spoken.map(|samples| Spoken {
                    samples,
                    in_english,
                });
            };
            tracing::error!("A text could not be spoken with {voice:?}: {why}");
            if !failed.contains(&why) {
                failed.push(why);
            }
        }
        let why = if failed.is_empty() {
            self.nothing_speaks()
        } else {
            format!("The gateway could not speak: {}", failed.join("; "))
        };
        Err(GatewayError::Message(why))
    }

    /// Keeps why an engine did not speak until it does.
    fn remember(&self, voice: &Voice, why_not: Option<&String>) {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        let of_the_engine = match voice {
            Voice::Piper(_) => &mut failures.piper,
            Voice::Espeak(_) => &mut failures.espeak,
        };
        *of_the_engine = why_not.cloned();
    }

    async fn run_piper(&self, text: &str, model_path: &str) -> Result<Vec<i16>, GatewayError> {
        let tmp_file = temporary_wav("piper");
        let result = self.piper_to(model_path, &tmp_file, text).await;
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
            .spawn()
            .map_err(|error| not_started("Piper", &error))?;
        let input = child.stdin.take();
        let give = async {
            if let Some(mut stdin) = input {
                // Piper may exit before reading it all; its exit code says how it went.
                let _ = stdin.write_all(format!("{text}\n").as_bytes()).await;
            }
        };
        let (done, ()) = tokio::join!(self.done("Piper", child), give);
        done?;
        read_spoken("Piper", tmp_file)
    }

    /// Waits until `engine` is done, and says what it said when it failed.
    async fn done(&self, engine: &str, mut child: Child) -> Result<(), GatewayError> {
        const STDERR_MAX_BYTES: u64 = 64 * 1024;
        let mut pipe = child.stderr.take();
        let mut said = Vec::new();
        let ended = tokio::time::timeout(self.command_timeout, async {
            if let Some(pipe) = pipe.as_mut() {
                let _ = pipe.take(STDERR_MAX_BYTES).read_to_end(&mut said).await;
            }
            drop(pipe);
            child.wait().await
        });
        let Ok(status) = ended.await else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(GatewayError::Message(format!(
                "{engine} timed out after {}ms.",
                self.command_timeout.as_millis()
            )));
        };
        let status = status?;
        if status.success() {
            return Ok(());
        }
        let code = status
            .code()
            .map_or_else(|| "null".to_string(), |code| code.to_string());
        let said = String::from_utf8_lossy(&said);
        let said = ou_config::js::substring(ou_config::js::trim(&said), TOLD_OF_A_FAILURE);
        let said = if said.is_empty() { "nothing" } else { &said };
        Err(GatewayError::Message(format!(
            "{engine} exited with code {code} and said: {said}"
        )))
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
        let child = Command::new(&self.espeak_binary)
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
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| not_started("eSpeak-NG", &error))?;
        self.done("eSpeak-NG", child).await?;
        read_spoken("eSpeak-NG", tmp_file)
    }
}

fn not_started(engine: &str, error: &std::io::Error) -> GatewayError {
    GatewayError::Message(format!("{engine} could not be started: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    impl TtsEngine {
        fn preference(&self) -> TtsPreference {
            self.engine_preference
        }
    }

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
        assert_eq!(info.active_engine, Some(TtsBackendKind::EspeakNg));
        assert!(
            info.warning
                .as_deref()
                .is_some_and(|w| w.contains("no valid .onnx + .onnx.json")),
            "{info:?}"
        );

        // Inspect with Only(EspeakNg) when binary is missing -> nothing speaks.
        let missing_espeak = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::EspeakNg),
            piper_binary: Some("/nonexistent/piper-xyz".to_string()),
            piper_voices_dir: Some(empty_dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some("/nonexistent/espeak-xyz".to_string()),
        });
        let info = missing_espeak.inspect();
        assert_eq!(info.active_engine, None);
        assert_eq!(info.warning, Some(missing_espeak.nothing_speaks()));
        let hello = Speech {
            text: "hello",
            ..Speech::default()
        };
        let silent = missing_espeak.speak(&hello).await;
        let why = silent.err().ok_or("nothing can speak")?;
        assert_eq!(why.to_string(), missing_espeak.nothing_speaks());

        // Inspect with Auto + valid eSpeak and empty piper voices -> EspeakNg.
        let auto_espeak = TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Auto,
            piper_binary: Some("/nonexistent/piper-xyz".to_string()),
            piper_voices_dir: Some(empty_dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some(ok_espeak.to_string_lossy().into_owned()),
        });
        assert_eq!(
            auto_espeak.inspect().active_engine,
            Some(TtsBackendKind::EspeakNg)
        );

        // Successful eSpeak synthesis with safe language tag ("de-DE") and empty text fallback.
        let german = Speech {
            language: Some("de-DE"),
            ..Speech::default()
        };
        let samples = auto_espeak.speak(&german).await?.samples;
        assert_eq!(samples.len(), 100);
        assert_eq!(samples[0], 1234);

        // Failing eSpeak: no speech, and why.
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
        assert_eq!(
            err.to_string(),
            "eSpeak-NG exited with code 2 and said: nothing"
        );
        assert!(failing_espeak.speak(&hello).await.is_err());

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
