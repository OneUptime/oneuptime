//! The startup migration `SeedGlobalLlmProviderFromEnv`
//! (`Workers/StartupMigrations/SeedGlobalLlmProviderFromEnv.ts`): the
//! global LLM provider of `GLOBAL_LLM_PROVIDER_*`, kept as the
//! configuration says at every start, and removed when it says none.

use crate::{decrypt_stored, encrypt_column, error_text};
use ou_config::js;
use ou_config::setup::{EncryptionSettings, GlobalLlmProviderSettings};
use ou_db_pg::Slug;
use serde::Serialize;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The id of the provider this seeds (`seededGlobalLlmProviderId`).
pub const SEEDED_GLOBAL_LLM_PROVIDER_ID: Uuid = Uuid::from_u128(1);

/// The LLM types a provider can be (`LlmType`), in their order.
pub const LLM_TYPES: [&str; 7] = [
    "OpenAI",
    "AzureOpenAI",
    "Anthropic",
    "Groq",
    "Mistral",
    "Ollama",
    "OpenAICompatible",
];

/// The longest base URL (`ColumnLength.ShortURL`).
const MAX_BASE_URL_LENGTH: usize = 100;

/// The longest API key, before it is encrypted (`ColumnLength.LongText`).
const MAX_API_KEY_LENGTH: usize = 500;

/// The longest slug (`ColumnLength.Slug`).
const MAX_SLUG_LENGTH: usize = 100;

/// What the seed does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LlmProviderAction {
    /// None is configured, and none is seeded.
    None,
    /// None is configured: the seeded one is removed.
    Remove,
    /// The configuration cannot be used: nothing is changed.
    Skip,
    /// The seeded one is as configured.
    Unchanged,
    /// The seeded one is changed to the configuration.
    Update,
    /// One is created.
    Create,
}

/// The provider as stored, read with the key. Not `Debug`: it holds the
/// API key.
#[derive(Clone, PartialEq, Eq)]
struct StoredProvider {
    name: String,
    description: String,
    llm_type: String,
    model_name: String,
    fast_model_name: String,
    base_url: String,
    api_key: String,
}

/// The seeded provider, if any.
async fn find_seeded(
    pool: &PgPool,
    encryption: &EncryptionSettings,
) -> Result<Option<StoredProvider>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT \"name\", \"description\", \"llmType\", \"modelName\", \"fastModelName\", \"baseUrl\", \"apiKey\" \
           FROM \"LlmProvider\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(SEEDED_GLOBAL_LLM_PROVIDER_ID)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let text = |column: &str| -> Result<String, sqlx::Error> {
        Ok(row
            .try_get::<Option<String>, _>(column)?
            .unwrap_or_default())
    };
    Ok(Some(StoredProvider {
        name: text("name")?,
        description: text("description")?,
        llm_type: text("llmType")?,
        model_name: text("modelName")?,
        fast_model_name: text("fastModelName")?,
        base_url: text("baseUrl")?,
        api_key: decrypt_stored(
            row.try_get::<Option<String>, _>("apiKey")?.as_deref(),
            encryption,
        ),
    }))
}

/// What the configuration asks for, and what the log says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decision {
    action: LlmProviderAction,
    /// Errors the Node release logs, in its words.
    errors: Vec<String>,
}

/// Decides what the seed does, from the configuration and what is stored.
fn decide(settings: &GlobalLlmProviderSettings, existing: Option<&StoredProvider>) -> Decision {
    let mut errors = Vec::new();
    let llm_type = settings.llm_type.as_str();
    if llm_type.is_empty() {
        let action = if existing.is_some() {
            LlmProviderAction::Remove
        } else {
            LlmProviderAction::None
        };
        return Decision { action, errors };
    }
    if !LLM_TYPES.contains(&llm_type) {
        errors.push(format!(
            "GLOBAL_LLM_PROVIDER_TYPE \"{llm_type}\" is not a valid LLM type. Valid values: {}. Skipping the global LLM provider seed.",
            LLM_TYPES.join(", ")
        ));
        return Decision {
            action: LlmProviderAction::Skip,
            errors,
        };
    }
    let base_url_length = js::utf16_len(&settings.base_url);
    if base_url_length > MAX_BASE_URL_LENGTH {
        errors.push(format!(
            "GLOBAL_LLM_PROVIDER_BASE_URL is {base_url_length} characters; the maximum is {MAX_BASE_URL_LENGTH}. Skipping the global LLM provider seed - use a shorter Helm release/namespace name or set an explicit shorter base URL."
        ));
        return Decision {
            action: LlmProviderAction::Skip,
            errors,
        };
    }
    let mut missing = Vec::new();
    if !matches!(llm_type, "Ollama" | "OpenAICompatible") && settings.api_key.is_empty() {
        missing.push("GLOBAL_LLM_PROVIDER_API_KEY");
    }
    if matches!(llm_type, "AzureOpenAI" | "Ollama" | "OpenAICompatible")
        && settings.base_url.is_empty()
    {
        missing.push("GLOBAL_LLM_PROVIDER_BASE_URL");
    }
    if !missing.is_empty() {
        errors.push(format!(
            "Global LLM provider type \"{llm_type}\" requires {} to be set - AI requests will fail until it is. For a keyless OpenAI-compatible server (e.g. vLLM without an API key), set GLOBAL_LLM_PROVIDER_TYPE to \"OpenAICompatible\" with GLOBAL_LLM_PROVIDER_BASE_URL; no API key is needed, and without GLOBAL_LLM_PROVIDER_MODEL_NAME it uses the first model the server lists.",
            missing.join(" and ")
        ));
    }
    let wanted = StoredProvider {
        name: settings.name.clone(),
        description: settings.description.clone(),
        llm_type: llm_type.to_string(),
        model_name: settings.model_name.clone(),
        fast_model_name: settings.fast_model_name.clone(),
        base_url: settings.base_url.clone(),
        api_key: settings.api_key.clone(),
    };
    let action = match existing {
        Some(existing) if *existing == wanted => LlmProviderAction::Unchanged,
        Some(_) => LlmProviderAction::Update,
        None => LlmProviderAction::Create,
    };
    Decision { action, errors }
}

/// What the seed would do, changing nothing: in the database of `pool`,
/// or in a new one (none), which holds no provider yet.
pub async fn plan_global_llm_provider(
    pool: Option<&PgPool>,
    settings: &GlobalLlmProviderSettings,
    encryption: &EncryptionSettings,
) -> Result<LlmProviderAction, String> {
    let existing = match pool {
        Some(pool) => find_seeded(pool, encryption).await.map_err(error_text)?,
        None => None,
    };
    Ok(decide(settings, existing.as_ref()).action)
}

/// Seeds the global LLM provider as the configuration says
/// (`SeedGlobalLlmProviderFromEnv.migrate`).
pub async fn seed_global_llm_provider(
    pool: &PgPool,
    settings: &GlobalLlmProviderSettings,
    encryption: &EncryptionSettings,
) -> Result<LlmProviderAction, String> {
    let existing = find_seeded(pool, encryption).await.map_err(error_text)?;
    let decision = decide(settings, existing.as_ref());
    for error in &decision.errors {
        tracing::error!("{error}");
    }
    let name = &settings.name;
    let llm_type = &settings.llm_type;
    match decision.action {
        LlmProviderAction::None | LlmProviderAction::Skip | LlmProviderAction::Unchanged => {}
        LlmProviderAction::Remove => {
            sqlx::query("DELETE FROM \"LlmProvider\" WHERE \"_id\" = $1")
                .bind(SEEDED_GLOBAL_LLM_PROVIDER_ID)
                .execute(pool)
                .await
                .map_err(error_text)?;
            tracing::info!(
                "GLOBAL_LLM_PROVIDER_TYPE is unset: removed the env-seeded global LLM provider."
            );
        }
        LlmProviderAction::Update => {
            let api_key = encrypt_column(
                "apiKey",
                &settings.api_key,
                MAX_API_KEY_LENGTH,
                &encryption.secret,
            )?;
            sqlx::query(
                "UPDATE \"LlmProvider\" SET \"name\" = $2, \"description\" = $3, \"llmType\" = $4, \"modelName\" = $5, \
                        \"fastModelName\" = $6, \"baseUrl\" = $7, \"apiKey\" = $8, \"isGlobalLlm\" = true, \"isDefault\" = false, \
                        \"version\" = \"version\" + 1, \"updatedAt\" = now() \
                  WHERE \"_id\" = $1",
            )
            .bind(SEEDED_GLOBAL_LLM_PROVIDER_ID)
            .bind(name)
            .bind(&settings.description)
            .bind(llm_type)
            .bind(&settings.model_name)
            .bind(&settings.fast_model_name)
            .bind(&settings.base_url)
            .bind(api_key)
            .execute(pool)
            .await
            .map_err(error_text)?;
            tracing::info!("Updated the env-seeded global LLM provider \"{name}\" ({llm_type}).");
        }
        LlmProviderAction::Create => {
            let set = |value: &str| (!value.is_empty()).then(|| value.to_string());
            let api_key = encrypt_column(
                "apiKey",
                &settings.api_key,
                MAX_API_KEY_LENGTH,
                &encryption.secret,
            )?;
            sqlx::query(
                "INSERT INTO \"LlmProvider\" \
                   (\"_id\", \"name\", \"slug\", \"llmType\", \"isGlobalLlm\", \"isDefault\", \"description\", \"modelName\", \
                    \"fastModelName\", \"baseUrl\", \"apiKey\", \"version\", \"createdByActorType\", \"createdAt\", \"updatedAt\") \
                 VALUES ($1, $2, $3, $4, true, false, $5, $6, $7, $8, $9, 1, 'System', now(), now())",
            )
            .bind(SEEDED_GLOBAL_LLM_PROVIDER_ID)
            .bind(name)
            .bind(Slug::get_slug(name, Some(MAX_SLUG_LENGTH)))
            .bind(llm_type)
            .bind(set(&settings.description))
            .bind(set(&settings.model_name))
            .bind(set(&settings.fast_model_name))
            .bind(set(&settings.base_url))
            .bind(set(&api_key))
            .execute(pool)
            .await
            .map_err(error_text)?;
            tracing::info!("Created the env-seeded global LLM provider \"{name}\" ({llm_type}).");
        }
    }
    Ok(decision.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{encryption, migrated, TestResult};

    #[tokio::test]
    async fn a_configuration_that_cannot_be_used_changes_nothing() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let key = encryption("key-one", None);
        assert_eq!(
            seed_global_llm_provider(&pool, &settings("NotAType"), &key).await?,
            LlmProviderAction::Skip
        );
        // A provider without what its type needs is seeded, and said to fail.
        let keyless = GlobalLlmProviderSettings {
            api_key: String::new(),
            ..settings("OpenAI")
        };
        assert_eq!(
            seed_global_llm_provider(&pool, &keyless, &key).await?,
            LlmProviderAction::Create
        );
        assert_eq!(
            plan_global_llm_provider(Some(&pool), &keyless, &key).await?,
            LlmProviderAction::Unchanged
        );
        // An API key too long to store.
        let long = GlobalLlmProviderSettings {
            api_key: "k".repeat(501),
            ..settings("OpenAI")
        };
        assert_eq!(
            seed_global_llm_provider(&pool, &long, &key).await,
            Err(
                "The value of apiKey can be at most 500 characters long. Shorten it and try again."
                    .to_string()
            )
        );
        pool.close().await;
        assert!(seed_global_llm_provider(&pool, &keyless, &key)
            .await
            .is_err());
        assert!(plan_global_llm_provider(Some(&pool), &keyless, &key)
            .await
            .is_err());
        Ok(())
    }

    fn settings(llm_type: &str) -> GlobalLlmProviderSettings {
        GlobalLlmProviderSettings {
            llm_type: llm_type.into(),
            name: "Global LLM Provider".into(),
            description: String::new(),
            base_url: String::new(),
            model_name: String::new(),
            fast_model_name: String::new(),
            api_key: "fixture-llm-api-value".into(),
        }
    }

    fn stored(settings: &GlobalLlmProviderSettings) -> StoredProvider {
        StoredProvider {
            name: settings.name.clone(),
            description: settings.description.clone(),
            llm_type: settings.llm_type.clone(),
            model_name: settings.model_name.clone(),
            fast_model_name: settings.fast_model_name.clone(),
            base_url: settings.base_url.clone(),
            api_key: settings.api_key.clone(),
        }
    }

    #[test]
    fn the_seed_does_what_the_configuration_asks() {
        let unset = settings("");
        assert_eq!(decide(&unset, None).action, LlmProviderAction::None);
        assert_eq!(
            decide(&unset, Some(&stored(&settings("OpenAI")))).action,
            LlmProviderAction::Remove
        );

        let wrong = decide(&settings("Claude"), None);
        assert_eq!(wrong.action, LlmProviderAction::Skip);
        assert_eq!(wrong.errors, ["GLOBAL_LLM_PROVIDER_TYPE \"Claude\" is not a valid LLM type. Valid values: OpenAI, AzureOpenAI, Anthropic, Groq, Mistral, Ollama, OpenAICompatible. Skipping the global LLM provider seed."]);

        let long = GlobalLlmProviderSettings {
            base_url: format!("https://{}", "a".repeat(100)),
            ..settings("Ollama")
        };
        let skipped = decide(&long, None);
        assert_eq!(skipped.action, LlmProviderAction::Skip);
        assert!(skipped.errors[0]
            .starts_with("GLOBAL_LLM_PROVIDER_BASE_URL is 108 characters; the maximum is 100."));

        let anthropic = settings("Anthropic");
        assert_eq!(decide(&anthropic, None).action, LlmProviderAction::Create);
        assert!(decide(&anthropic, None).errors.is_empty());
        assert_eq!(
            decide(&anthropic, Some(&stored(&anthropic))).action,
            LlmProviderAction::Unchanged
        );
        let renamed = GlobalLlmProviderSettings {
            name: "Renamed".into(),
            ..anthropic.clone()
        };
        assert_eq!(
            decide(&renamed, Some(&stored(&anthropic))).action,
            LlmProviderAction::Update
        );

        // Still seeded, with what is missing said.
        let keyless = GlobalLlmProviderSettings {
            api_key: String::new(),
            ..settings("AzureOpenAI")
        };
        let missing = decide(&keyless, None);
        assert_eq!(missing.action, LlmProviderAction::Create);
        assert!(missing.errors[0].starts_with("Global LLM provider type \"AzureOpenAI\" requires GLOBAL_LLM_PROVIDER_API_KEY and GLOBAL_LLM_PROVIDER_BASE_URL to be set"));
        let ollama = GlobalLlmProviderSettings {
            api_key: String::new(),
            base_url: "http://ollama:11434".into(),
            ..settings("Ollama")
        };
        assert!(decide(&ollama, None).errors.is_empty());
    }
}
