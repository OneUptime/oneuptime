//! Who says what, in which language, and what is told of a gateway that cannot speak. Piper and
//! eSpeak-NG are scripts that write down what they are asked to say.
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::common::calls::a_tenth_of_a_second;
use crate::common::telephone_system::{Phone, TelephoneSystem, Way};
use crate::common::{get_json, post_json, HttpRecorder, TestError, TestResult};
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::tts::{Speech, TtsEngine, TtsEngineConfig, TtsPreference};

const DUTCH: &str = "De database is niet bereikbaar.";
const JAPANESE: &str = "データベースに接続できません。";
const ENGLISH: &str = "The database is unreachable.";

/// The engines of a gateway with a voice of Piper's for each of `languages`.
pub(super) struct Engines {
    files: TempDir,
}

impl Engines {
    pub(super) fn with_voices(languages: &[&str]) -> Result<Self, TestError> {
        let engines = Self {
            files: tempfile::tempdir()?,
        };
        for language in languages {
            std::fs::write(engines.path(&format!("{language}-test.onnx")), "a model")?;
            std::fs::write(engines.path(&format!("{language}-test.onnx.json")), "{}")?;
        }
        std::fs::write(engines.path("words.wav"), a_tenth_of_a_second())?;
        // --model MODEL --output_file FILE, and the words after it.
        engines.script("piper", "$(basename $2)", "$(cat)", "$4")?;
        // -v LANGUAGE -s 150 -w FILE -- WORDS
        engines.script("espeak-ng", "$2", "$8", "$6")?;
        Ok(engines)
    }

    fn script(&self, engine: &str, voice: &str, words: &str, file: &str) -> TestResult {
        let folder = self.files.path().display();
        let path = self.path(engine);
        let script = format!(
            "#!/bin/sh\ncd '{folder}'\nif [ -f {engine}.broken ]; then cat {engine}.broken >&2; exit 1; fi\necho \"{engine} {voice}: {words}\" >> said\ncp words.wav \"{file}\"\n"
        );
        std::fs::write(&path, script)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.files.path().join(name)
    }

    fn text(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }

    fn tts(&self) -> TtsEngine {
        TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Auto,
            piper_binary: Some(self.text("piper")),
            piper_voices_dir: Some(self.files.path().to_string_lossy().into_owned()),
            espeak_binary: Some(self.text("espeak-ng")),
        })
    }

    /// A gateway that speaks with them and calls through `system`: it, and where it is asked.
    pub(super) async fn gateway(
        &self,
        system: &TelephoneSystem,
        secret: Option<&str>,
    ) -> Result<(SipVoiceGatewayServer, String), TestError> {
        let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
            port: 0,
            host: Some("127.0.0.1".to_string()),
            gateway_secret: secret.map(str::to_string),
            tts_engine: TtsPreference::Auto,
            piper_binary: Some(self.text("piper")),
            piper_voices_dir: Some(self.files.path().to_string_lossy().into_owned()),
            espeak_binary: Some(self.text("espeak-ng")),
            default_sip: Some(system.endpoint()),
            ..GatewayServerConfig::default()
        });
        let url = format!("http://127.0.0.1:{}", gateway.start().await?);
        Ok((gateway, url))
    }

    /// What was said since this was last asked, after the engine and its voice.
    pub(super) fn said(&self) -> Vec<String> {
        let said = std::fs::read_to_string(self.path("said")).unwrap_or_default();
        let _ = std::fs::remove_file(self.path("said"));
        said.lines().map(str::to_string).collect()
    }

    fn breaks(&self, engine: &str, why: &str) -> TestResult {
        Ok(std::fs::write(self.path(&format!("{engine}.broken")), why)?)
    }

    fn works_again(&self, engine: &str) -> TestResult {
        let broken = self.path(&format!("{engine}.broken"));
        Ok(std::fs::remove_file(broken)?)
    }
}

#[tokio::test]
async fn words_are_read_by_a_voice_of_their_language_or_said_in_english() -> TestResult {
    let say = |text, language, english| Speech {
        text,
        language: Some(language),
        english,
    };
    for (voices, speech, said) in [
        (
            vec!["de_DE"],
            say("Hallo.", "de", Some("Hello.")),
            "piper de_DE-test.onnx: Hallo.".to_string(),
        ),
        (
            vec!["de_DE"],
            say(DUTCH, "nl-NL", Some(ENGLISH)),
            format!("espeak-ng nl: {DUTCH}"),
        ),
        (
            vec!["de_DE"],
            say(JAPANESE, "ja", Some(ENGLISH)),
            format!("espeak-ng en: {ENGLISH}"),
        ),
        (
            vec!["de_DE", "en_US"],
            say(JAPANESE, "ja", Some(ENGLISH)),
            format!("piper en_US-test.onnx: {ENGLISH}"),
        ),
        // An older OneUptime sends no English words: they are said as well as they can be.
        (
            vec!["de_DE"],
            say(JAPANESE, "ja", None),
            format!("espeak-ng ja: {JAPANESE}"),
        ),
    ] {
        let engines = Engines::with_voices(&voices)?;
        let spoken = engines.tts().speak(&speech).await?;
        assert!(!spoken.samples.is_empty());
        assert_eq!(spoken.in_english, said.ends_with(ENGLISH));
        assert_eq!(engines.said(), [said]);
    }

    // One engine does what the other cannot.
    let engines = Engines::with_voices(&["de_DE"])?;
    engines.breaks("piper", "the model is damaged")?;
    let german = say("Hallo.", "de", None);
    engines.tts().speak(&german).await?;
    assert_eq!(engines.said(), ["espeak-ng de: Hallo."]);
    Ok(())
}

/// Nobody is called to hear nothing. OneUptime hears why, and so does who looks at the gateway.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gateway_that_cannot_speak_says_why_and_calls_nobody() -> TestResult {
    let engines = Engines::with_voices(&["de_DE"])?;
    engines.breaks("piper", "the model is damaged")?;
    engines.breaks("espeak-ng", "no space left on device")?;
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let oneuptime = HttpRecorder::start().await?;
    let secret = Some("test-secret");
    let (gateway, url) = engines.gateway(&system, secret).await?;
    let page = json!({
        "to": "+14155550100",
        "message": "Die Datenbank ist nicht erreichbar.",
        "language": "de",
        "english": { "message": ENGLISH },
        "dtmfTimeoutMs": 50,
        "statusCallbackUrl": format!("{}/status", oneuptime.base_url),
    });
    let is_told = async || -> Result<Value, TestError> {
        let (status, _) = post_json(&format!("{url}/call"), &page, secret).await?;
        assert_eq!(status, 202);
        let told = oneuptime.wait_for("/status", Duration::from_secs(10)).await;
        Ok(told.ok_or("OneUptime was not told")?.json)
    };

    let told = is_told().await?;
    assert_eq!(told["status"], "failed");
    assert_eq!(told["statusMessage"], "The gateway could not speak: Piper exited with code 1 and said: the model is damaged; eSpeak-NG exited with code 1 and said: no space left on device");
    assert!(system.seen(Way::FromGateway, "INVITE").is_empty());
    for (path, field) in [("healthz", "ttsWarning"), ("voices", "warning")] {
        let (_, said) = get_json(&format!("{url}/{path}")).await?;
        let warning = said[field].as_str().unwrap_or_default();
        assert_eq!(warning, "Piper failed when it was last asked: Piper exited with code 1 and said: the model is damaged. eSpeak-NG failed when it was last asked: eSpeak-NG exited with code 1 and said: no space left on device.");
    }

    // Piper works again, so nothing is said of it any more.
    engines.works_again("piper")?;
    engines.works_again("espeak-ng")?;
    engines.said();
    let second = oneuptime.recorded().len();
    let (status, _) = post_json(&format!("{url}/call"), &page, secret).await?;
    assert_eq!(status, 202);
    let is_answered = || oneuptime.recorded().len() > second;
    assert!(crate::common::eventually(Duration::from_secs(10), is_answered).await);
    let told = oneuptime.recorded().pop().ok_or("nothing was told")?.json;
    assert_eq!(told["status"], "answered", "{told}");
    assert_eq!(
        engines.said(),
        ["piper de_DE-test.onnx: Die Datenbank ist nicht erreichbar."]
    );
    let (_, health) = get_json(&format!("{url}/healthz")).await?;
    let warning = health["ttsWarning"].as_str().unwrap_or_default();
    assert!(!warning.contains("Piper"), "{warning}");
    gateway.stop().await;
    Ok(())
}
