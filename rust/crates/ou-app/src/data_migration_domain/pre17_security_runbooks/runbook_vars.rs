//! `MoveRunbookSecretsAndCredentialsToVariables` (#173) and
//! `RemoveRunbookCredentials` (#174) migrations.

use super::{base64_encode, decrypt_maybe_encrypted, is_transient_sqlx_error};
use ou_config::{js, placeholders::placeholders};
use ou_crypto::{encrypt, unwrap_hashed_string_envelope};
use ou_model_hooks::runner::is_kubernetes_agent_runner_row;
use ou_runbook::LEGACY_RUNBOOK_SECRET_PREFIX;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const RUNBOOK_VAR_MAX_LEN: usize = 100;

struct VariableNameAllocator {
    existing: HashSet<String>,
    allocated: HashSet<String>,
}

impl VariableNameAllocator {
    fn new(existing_names: impl IntoIterator<Item = String>) -> Self {
        let mut existing = HashSet::new();
        let mut allocated = HashSet::new();
        for name in existing_names {
            let low = name.to_ascii_lowercase();
            existing.insert(low.clone());
            allocated.insert(low);
        }
        Self {
            existing,
            allocated,
        }
    }

    fn existed_before(&self, name: &str) -> bool {
        self.existing.contains(&name.to_ascii_lowercase())
    }

    fn take(&mut self, name: &str) {
        self.allocated.insert(name.to_ascii_lowercase());
    }

    fn allocate(&mut self, base: &str) -> String {
        let candidate = truncate_chars(base, RUNBOOK_VAR_MAX_LEN);
        if self.allocated.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        let mut suffix = 2usize;
        loop {
            let tail = format!("-{suffix}");
            let head = truncate_chars(base, RUNBOOK_VAR_MAX_LEN.saturating_sub(tail.len()));
            let next = format!("{head}{tail}");
            if self.allocated.insert(next.to_ascii_lowercase()) {
                return next;
            }
            suffix += 1;
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub(crate) fn to_runbook_variable_name(
    raw: Option<&str>,
    fallback: &str,
    max_len: usize,
) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(max_len)
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '_') {
        truncate_chars(fallback, max_len)
    } else {
        cleaned
    }
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) fn build_service_account_kubeconfig(
    name: &str,
    api_server_url: &str,
    token: &str,
    ca_certificate: Option<&str>,
) -> String {
    let q_name = serde_json::to_string(name).unwrap_or_else(|_| "\"cluster\"".to_string());
    let q_server = serde_json::to_string(api_server_url).unwrap_or_else(|_| "\"\"".to_string());
    let q_token = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    let ca_line = ca_certificate
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|ca| {
            let encoded = base64_encode(ca.as_bytes());
            format!("\n      certificate-authority-data: {encoded}")
        })
        .unwrap_or_default();
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n  - name: {q_name}\n    cluster:\n      server: {q_server}{ca_line}\ncontexts:\n  - name: {q_name}\n    context:\n      cluster: {q_name}\n      user: {q_name}\ncurrent-context: {q_name}\nusers:\n  - name: {q_name}\n    user:\n      token: {q_token}\n"
    )
}

pub(crate) fn kubectl_script_for_legacy_k8s_step(config: &Map<String, Value>) -> String {
    let kind_raw = config
        .get("workloadKind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let resource = match kind_raw {
        "Deployment" => Some("deployment"),
        "StatefulSet" => Some("statefulset"),
        "DaemonSet" => Some("daemonset"),
        _ => None,
    };
    let namespace = config
        .get("namespace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let workload_name = config
        .get("workloadName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let fail = |msg: &str| format!("# {msg}\necho {} >&2\nexit 1\n", shell_single_quote(msg));

    let Some(resource) = resource else {
        return fail("Unsupported legacy Kubernetes workload kind.");
    };
    let (Some(ns), Some(name)) = (namespace, workload_name) else {
        return fail("Legacy Kubernetes step was missing namespace or workload name.");
    };

    let action = config
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("RestartWorkload");
    match action {
        "ScaleWorkload" => {
            if kind_raw == "DaemonSet" {
                return fail("DaemonSet workloads cannot be scaled.");
            }
            let replicas = config.get("replicas").and_then(Value::as_i64);
            let Some(replicas) = replicas.filter(|&r| r >= 0) else {
                return fail("Legacy Kubernetes scale step had an invalid replica count.");
            };
            format!(
                "# Scale {resource}/{name} in namespace {ns} to {replicas} replica(s).\nkubectl patch {resource} {} --namespace {} --subresource scale --patch '{{\"spec\":{{\"replicas\":{replicas}}}}}'\n",
                shell_single_quote(name),
                shell_single_quote(ns),
            )
        }
        "RestartWorkload" => {
            format!(
                "# Restart {resource}/{name} in namespace {ns}: a new pod template annotation makes the controller replace its pods, as kubectl rollout restart does.\npatch=$(printf '{{\"spec\":{{\"template\":{{\"metadata\":{{\"annotations\":{{\"kubectl.kubernetes.io/restartedAt\":\"%s\"}}}}}}}}}}' \"$(date -u +%Y-%m-%dT%H:%M:%SZ)\")\nkubectl patch {resource} {} --namespace {} --patch \"$patch\"\n",
                shell_single_quote(name),
                shell_single_quote(ns),
            )
        }
        _ => fail("Unknown legacy Kubernetes action."),
    }
}

fn has_non_empty_str(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

/// `rewriteLegacyRunbookSecretReferences`: `script` with each `{{runbookSecrets.NAME}}` of a secret
/// in `secret_names`, with blanks in its braces or without, written as the variable of that secret.
fn rewrite_legacy_secret_placeholders(
    script: &str,
    secret_names: &HashMap<String, String>,
) -> String {
    let mut out = String::with_capacity(script.len());
    let mut copied = 0;
    for placeholder in placeholders(script) {
        let old_name = js::trim(placeholder.inner).strip_prefix(LEGACY_RUNBOOK_SECRET_PREFIX);
        let Some(new_name) = old_name.and_then(|name| secret_names.get(js::trim(name))) else {
            continue;
        };
        out.push_str(&script[copied..placeholder.start]);
        out.push_str(&format!("{{{{global.variables.{new_name}}}}}"));
        copied = placeholder.end;
    }
    out.push_str(&script[copied..]);
    out
}

async fn filter_non_k8s_agent_runners(
    pool: &PgPool,
    runner_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if runner_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "hostInfo"
           FROM "Runner"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(runner_ids)
    .fetch_all(pool)
    .await?;

    let mut allowed = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: Option<String> = row.try_get("name").ok().flatten();
        let host_info: Option<Value> = row.try_get("hostInfo").ok().flatten();
        if !is_kubernetes_agent_runner_row(name.as_deref(), host_info.as_ref()) {
            allowed.push(id);
        }
    }
    Ok(allowed)
}

struct NewRunbookVariable<'a> {
    project_id: Uuid,
    name: &'a str,
    description: Option<&'a str>,
    secret_plaintext: &'a str,
    is_available_to_global_runners: bool,
    created_by_user_id: Option<Uuid>,
    runner_ids: &'a [Uuid],
}

async fn insert_runbook_variable(
    pool: &PgPool,
    var: &NewRunbookVariable<'_>,
    encryption_secret: &str,
) -> Result<(), sqlx::Error> {
    let filtered_runners = filter_non_k8s_agent_runners(pool, var.runner_ids).await?;
    // Saved with its Runners or not at all: a variable that is there is taken as moved.
    let mut tx = pool.begin().await?;
    let var_id = Uuid::new_v4();
    let encrypted = encrypt(var.secret_plaintext, encryption_secret);
    let desc = var.description.map(|d| truncate_chars(d, 500));
    sqlx::query(
        r#"INSERT INTO "RunbookVariable" (
               "_id", "version", "projectId", "runbookId", "name", "description",
               "isSecret", "secretValue", "isAvailableToGlobalRunners",
               "createdByUserId", "createdByActorType"
           ) VALUES ($1, 1, $2, NULL, $3, $4, true, $5, $6, $7, 'System')"#,
    )
    .bind(var_id)
    .bind(var.project_id)
    .bind(var.name)
    .bind(&desc)
    .bind(&encrypted)
    .bind(var.is_available_to_global_runners)
    .bind(var.created_by_user_id)
    .execute(&mut *tx)
    .await?;

    for runner_id in filtered_runners {
        sqlx::query(
            r#"INSERT INTO "RunbookVariableRunner" ("runbookVariableId", "runnerId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(var_id)
        .bind(runner_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

struct LegacySecret {
    id: Uuid,
    project_id: Uuid,
    name: Option<String>,
    description: Option<String>,
    secret_value: Option<String>,
    is_global: bool,
    created_by: Option<Uuid>,
}

#[derive(Debug, Clone)]
struct MovedSshCredential {
    host: String,
    username: String,
    port: Option<i64>,
    sign_in_var: String,
    passphrase_var: Option<String>,
}

#[derive(Debug, Clone)]
struct MovedK8sCredential {
    kubeconfig_var: String,
}

/// Why a credential did not become variables.
enum NotMoved {
    /// Another try would end the same way: it is kept, and the others are moved.
    Kept(String),
    /// The database went away: the upgrade stops, and goes on from here when it is started again.
    Interrupted(String),
}

impl NotMoved {
    fn by(err: &sqlx::Error, what: &str) -> Self {
        let why = format!("{what}: {err}");
        if is_transient_sqlx_error(err) {
            Self::Interrupted(why)
        } else {
            Self::Kept(why)
        }
    }
}

/// A credential that a runbook step still signs in with, so that the upgrade did not delete it.
#[derive(Debug)]
pub(super) struct KeptCredential {
    id: Uuid,
    project_id: Uuid,
    pub(super) name: String,
    /// The runbooks with such a step.
    pub(super) runbook_ids: Vec<Uuid>,
    pub(super) why: String,
}

async fn move_project_secrets(
    pool: &PgPool,
    proj_secrets: &[LegacySecret],
    secret_runners: &HashMap<Uuid, Vec<Uuid>>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    names: &mut VariableNameAllocator,
) -> Result<HashMap<String, String>, String> {
    let mut secret_name_map: HashMap<String, String> = HashMap::new();
    for sec in proj_secrets {
        let fallback = format!("secret-{}", &sec.id.to_string()[..8]);
        let var_name =
            to_runbook_variable_name(sec.name.as_deref(), &fallback, RUNBOOK_VAR_MAX_LEN);
        if names.existed_before(&var_name) {
            if let Some(orig) = sec.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                secret_name_map.insert(orig.to_string(), var_name.clone());
            }
            names.take(&var_name);
            continue;
        }
        let Some(plain) = sec.secret_value.as_deref().and_then(|raw| {
            decrypt_maybe_encrypted(raw, encryption_secret, previous_encryption_secret)
        }) else {
            continue;
        };
        let allocated = names.allocate(&var_name);
        let runners = secret_runners
            .get(&sec.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        insert_runbook_variable(
            pool,
            &NewRunbookVariable {
                project_id: sec.project_id,
                name: &allocated,
                description: sec.description.as_deref(),
                secret_plaintext: &plain,
                is_available_to_global_runners: sec.is_global,
                created_by_user_id: sec.created_by,
                runner_ids: runners,
            },
            encryption_secret,
        )
        .await
        .map_err(|err| {
            format!(
                "failed moving a runbook secret of {} to a variable: {err}",
                sec.project_id
            )
        })?;
        if let Some(orig) = sec.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            secret_name_map.insert(orig.to_string(), allocated);
        }
    }
    Ok(secret_name_map)
}

fn collect_needed_credential_ids(rbs: &[(Uuid, Value)]) -> HashSet<Uuid> {
    let mut cred_ids_needed: HashSet<Uuid> = HashSet::new();
    for (_, steps) in rbs {
        if let Some(arr) = steps.as_array() {
            for step in arr {
                let Some(obj) = step.as_object() else {
                    continue;
                };
                let stype = obj.get("type").and_then(Value::as_str).unwrap_or("");
                if !matches!(stype, "SSH" | "Kubernetes") {
                    continue;
                }
                if let Some(cfg) = obj.get("config").and_then(Value::as_object) {
                    if has_non_empty_str(cfg, "credentialId") && !has_non_empty_str(cfg, "script") {
                        if let Some(cid) = cfg
                            .get("credentialId")
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s.trim()).ok())
                        {
                            cred_ids_needed.insert(cid);
                        }
                    }
                }
            }
        }
    }
    cred_ids_needed
}

struct ProjectCredentialContext<'a> {
    pool: &'a PgPool,
    project_id: Uuid,
    encryption_secret: &'a str,
    previous_encryption_secret: Option<&'a str>,
}

struct CredentialMigrationMeta<'a> {
    cname: &'a str,
    base: &'a str,
    desc: &'a str,
    created_by: Option<Uuid>,
    runners: &'a [Uuid],
}

async fn move_project_credentials(
    ctx: &ProjectCredentialContext<'_>,
    cid_vec: &[Uuid],
    has_cred_runner_table: bool,
    names: &mut VariableNameAllocator,
    why_kept: &mut HashMap<Uuid, String>,
) -> Result<
    (
        HashMap<Uuid, MovedSshCredential>,
        HashMap<Uuid, MovedK8sCredential>,
    ),
    String,
> {
    let ProjectCredentialContext {
        pool, project_id, ..
    } = *ctx;
    let mut ssh_creds: HashMap<Uuid, MovedSshCredential> = HashMap::new();
    let mut k8s_creds: HashMap<Uuid, MovedK8sCredential> = HashMap::new();

    let cred_rows = sqlx::query(
        r#"SELECT "_id", "name", "credentialType", "sshHostname", "sshPort",
                  "sshUsername", "sshPrivateKey", "sshPassword", "sshPassphrase",
                  "kubernetesApiServerUrl", "kubernetesServiceAccountToken",
                  "kubernetesCaCertificate", "createdByUserId"
           FROM "RunbookCredential"
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cid_vec)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("failed loading RunbookCredential rows for {project_id}: {err}"))?;

    let mut cred_runners: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if has_cred_runner_table {
        let links: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "runbookCredentialId", "runnerId"
               FROM "RunbookCredentialRunner"
               WHERE "runbookCredentialId" = ANY($1::uuid[])"#,
        )
        .bind(cid_vec)
        .fetch_all(pool)
        .await
        .map_err(|err| {
            format!("failed loading RunbookCredentialRunner rows for {project_id}: {err}")
        })?;
        for (cid, rid) in links {
            cred_runners.entry(cid).or_default().push(rid);
        }
    }

    for cred in cred_rows {
        let Ok(cid) = cred.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let cname: String = cred
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let ctype: String = cred
            .try_get::<Option<String>, _>("credentialType")
            .ok()
            .flatten()
            .unwrap_or_default();
        let created_by: Option<Uuid> = cred.try_get("createdByUserId").ok().flatten();
        let runners = cred_runners.get(&cid).map(Vec::as_slice).unwrap_or(&[]);
        let fallback = format!("credential-{}", &cid.to_string()[..8]);
        let base = to_runbook_variable_name(Some(&cname), &fallback, 70);
        let desc = format!(
            "Moved from the runbook credential \"{}\" when runbook steps started taking variables.",
            truncate_chars(&cname, 200)
        );

        let meta = CredentialMigrationMeta {
            cname: &cname,
            base: &base,
            desc: &desc,
            created_by,
            runners,
        };
        let moved = match ctype.as_str() {
            "SSH" => move_ssh_credential(ctx, &cred, &meta, names)
                .await
                .map(|moved| {
                    ssh_creds.insert(cid, moved);
                }),
            "Kubernetes" => move_k8s_credential(ctx, &cred, &meta, names)
                .await
                .map(|moved| {
                    k8s_creds.insert(cid, moved);
                }),
            _ => Err(NotMoved::Kept(format!(
                "no step signs in with a credential of its type, \"{ctype}\""
            ))),
        };
        match moved {
            Ok(()) => {}
            Err(NotMoved::Kept(why)) => {
                why_kept.insert(cid, why);
            }
            Err(NotMoved::Interrupted(why)) => {
                return Err(format!(
                    "failed moving runbook credential {cid} to variables: {why}"
                ));
            }
        }
    }

    Ok((ssh_creds, k8s_creds))
}

/// What a credential holds in `column`, in clear: `None` when it holds nothing there.
fn secret_of(
    ctx: &ProjectCredentialContext<'_>,
    cred: &sqlx::postgres::PgRow,
    column: &str,
    what: &str,
) -> Result<Option<String>, NotMoved> {
    let stored = cred
        .try_get::<Option<String>, _>(column)
        .map_err(|err| NotMoved::by(&err, &format!("{what} could not be read")))?
        .filter(|stored| {
            let trimmed = stored.trim();
            let unwrapped = unwrap_hashed_string_envelope(trimmed);
            !unwrapped.as_deref().unwrap_or(trimmed).trim().is_empty()
        });
    let Some(stored) = stored else {
        return Ok(None);
    };
    decrypt_maybe_encrypted(
        &stored,
        ctx.encryption_secret,
        ctx.previous_encryption_secret,
    )
    .map(Some)
    .ok_or_else(|| {
        NotMoved::Kept(format!(
            "{what} could not be decrypted with the server's encryption secret"
        ))
    })
}

/// The name of the variable that holds `secret`: the one that `name` names when it is there
/// already, from a move before, else a new one.
async fn variable_of_credential(
    ctx: &ProjectCredentialContext<'_>,
    meta: &CredentialMigrationMeta<'_>,
    names: &mut VariableNameAllocator,
    name: String,
    secret: &str,
) -> Result<String, NotMoved> {
    if names.existed_before(&name) {
        names.take(&name);
        return Ok(name);
    }
    let allocated = names.allocate(&name);
    insert_runbook_variable(
        ctx.pool,
        &NewRunbookVariable {
            project_id: ctx.project_id,
            name: &allocated,
            description: Some(meta.desc),
            secret_plaintext: secret,
            is_available_to_global_runners: false,
            created_by_user_id: meta.created_by,
            runner_ids: meta.runners,
        },
        ctx.encryption_secret,
    )
    .await
    .map_err(|err| NotMoved::by(&err, "the variable for it could not be saved"))?;
    Ok(allocated)
}

async fn move_ssh_credential(
    ctx: &ProjectCredentialContext<'_>,
    cred: &sqlx::postgres::PgRow,
    meta: &CredentialMigrationMeta<'_>,
    names: &mut VariableNameAllocator,
) -> Result<MovedSshCredential, NotMoved> {
    let host = cred
        .try_get::<Option<String>, _>("sshHostname")
        .ok()
        .flatten()
        .unwrap_or_default();
    let username = cred
        .try_get::<Option<String>, _>("sshUsername")
        .ok()
        .flatten()
        .unwrap_or_default();
    if host.is_empty() || username.is_empty() {
        return Err(NotMoved::Kept(
            "it has no host or no username to sign in with".to_string(),
        ));
    }
    let port: Option<i64> = cred
        .try_get::<Option<i32>, _>("sshPort")
        .ok()
        .flatten()
        .map(i64::from);
    let base = meta.base;
    let (name, sign_in, passphrase) =
        if let Some(key) = secret_of(ctx, cred, "sshPrivateKey", "its private key")? {
            let passphrase = secret_of(ctx, cred, "sshPassphrase", "the passphrase of its key")?;
            (format!("{base}-ssh-key"), key, passphrase)
        } else if let Some(password) = secret_of(ctx, cred, "sshPassword", "its password")? {
            (format!("{base}-ssh-password"), password, None)
        } else {
            return Err(NotMoved::Kept(
                "it has neither a private key nor a password".to_string(),
            ));
        };
    let sign_in_var = variable_of_credential(ctx, meta, names, name, &sign_in).await?;
    let passphrase_var = match passphrase {
        Some(passphrase) => {
            let name = format!("{base}-ssh-key-passphrase");
            Some(variable_of_credential(ctx, meta, names, name, &passphrase).await?)
        }
        None => None,
    };
    Ok(MovedSshCredential {
        host,
        username,
        port,
        sign_in_var,
        passphrase_var,
    })
}

async fn move_k8s_credential(
    ctx: &ProjectCredentialContext<'_>,
    cred: &sqlx::postgres::PgRow,
    meta: &CredentialMigrationMeta<'_>,
    names: &mut VariableNameAllocator,
) -> Result<MovedK8sCredential, NotMoved> {
    let api_url = cred
        .try_get::<Option<String>, _>("kubernetesApiServerUrl")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let token = secret_of(ctx, cred, "kubernetesServiceAccountToken", "its token")?;
    let (Some(api_url), Some(token)) = (api_url, token) else {
        return Err(NotMoved::Kept(
            "it has no address of an API server or no token".to_string(),
        ));
    };
    let ca: Option<String> = cred.try_get("kubernetesCaCertificate").ok().flatten();
    let kubeconfig = build_service_account_kubeconfig(
        if meta.cname.is_empty() {
            "cluster"
        } else {
            meta.cname
        },
        &api_url,
        &token,
        ca.as_deref(),
    );
    let name = format!("{}-kubeconfig", meta.base);
    Ok(MovedK8sCredential {
        kubeconfig_var: variable_of_credential(ctx, meta, names, name, &kubeconfig).await?,
    })
}

fn rewrite_step_config(
    stype: &str,
    cfg: &mut Map<String, Value>,
    secret_name_map: &HashMap<String, String>,
    ssh_creds: &HashMap<Uuid, MovedSshCredential>,
    k8s_creds: &HashMap<Uuid, MovedK8sCredential>,
) -> bool {
    match stype {
        "Bash" | "JavaScript" => {
            if !secret_name_map.is_empty() {
                if let Some(script) = cfg.get("script").and_then(Value::as_str) {
                    let next = rewrite_legacy_secret_placeholders(script, secret_name_map);
                    if next != script {
                        cfg.insert("script".to_string(), Value::String(next));
                        return true;
                    }
                }
            }
            false
        }
        "SSH" => {
            if !has_non_empty_str(cfg, "credentialId") || has_non_empty_str(cfg, "script") {
                return false;
            }
            let Some(cid) = cfg
                .get("credentialId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
            else {
                return false;
            };
            let Some(moved) = ssh_creds.get(&cid) else {
                return false;
            };
            let mut next_cfg = Map::new();
            next_cfg.insert("host".to_string(), Value::String(moved.host.clone()));
            next_cfg.insert(
                "username".to_string(),
                Value::String(moved.username.clone()),
            );
            if let Some(port) = moved.port.filter(|&p| p != 22) {
                next_cfg.insert("port".to_string(), json!(port));
            }
            next_cfg.insert(
                "signIn".to_string(),
                Value::String(format!("{{{{global.variables.{}}}}}", moved.sign_in_var)),
            );
            if let Some(pvar) = &moved.passphrase_var {
                next_cfg.insert(
                    "passphrase".to_string(),
                    Value::String(format!("{{{{global.variables.{pvar}}}}}")),
                );
            }
            let script = cfg
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            next_cfg.insert("script".to_string(), Value::String(script));
            let agent_id = cfg
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            next_cfg.insert("agentId".to_string(), Value::String(agent_id));
            if let Some(t) = cfg.get("timeoutInMs") {
                next_cfg.insert("timeoutInMs".to_string(), t.clone());
            }
            if let Some(ct) = cfg.get("claimTimeoutInMs") {
                next_cfg.insert("claimTimeoutInMs".to_string(), ct.clone());
            }
            *cfg = next_cfg;
            true
        }
        "Kubernetes" => {
            let legacy_keys = [
                "credentialId",
                "action",
                "workloadKind",
                "namespace",
                "workloadName",
                "replicas",
            ];
            if has_non_empty_str(cfg, "script") {
                let mut changed = false;
                for k in legacy_keys {
                    if cfg.remove(k).is_some() {
                        changed = true;
                    }
                }
                return changed;
            }
            if !has_non_empty_str(cfg, "credentialId") {
                return false;
            }
            let Some(cid) = cfg
                .get("credentialId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
            else {
                return false;
            };
            let Some(moved) = k8s_creds.get(&cid) else {
                return false;
            };
            let script = kubectl_script_for_legacy_k8s_step(cfg);
            let mut next_cfg = Map::new();
            next_cfg.insert(
                "kubeconfig".to_string(),
                Value::String(format!("{{{{global.variables.{}}}}}", moved.kubeconfig_var)),
            );
            next_cfg.insert("script".to_string(), Value::String(script));
            let agent_id = cfg
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            next_cfg.insert("agentId".to_string(), Value::String(agent_id));
            if let Some(t) = cfg.get("timeoutInMs") {
                next_cfg.insert("timeoutInMs".to_string(), t.clone());
            }
            if let Some(ct) = cfg.get("claimTimeoutInMs") {
                next_cfg.insert("claimTimeoutInMs".to_string(), ct.clone());
            }
            *cfg = next_cfg;
            true
        }
        _ => false,
    }
}

async fn rewrite_project_runbook_steps(
    pool: &PgPool,
    project_id: Uuid,
    rbs: &[(Uuid, Value)],
    secret_name_map: &HashMap<String, String>,
    ssh_creds: &HashMap<Uuid, MovedSshCredential>,
    k8s_creds: &HashMap<Uuid, MovedK8sCredential>,
    why_kept: &mut HashMap<Uuid, String>,
) -> Result<usize, String> {
    let mut moved_runbooks = 0usize;
    for runbook in rbs {
        let (runbook_id, steps) = runbook;
        let mut cloned = steps.clone();
        let mut changed = false;
        if let Some(arr) = cloned.as_array_mut() {
            for step in arr {
                let Some(obj) = step.as_object_mut() else {
                    continue;
                };
                let stype = obj
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let Some(cfg) = obj.get_mut("config").and_then(Value::as_object_mut) else {
                    continue;
                };
                if rewrite_step_config(&stype, cfg, secret_name_map, ssh_creds, k8s_creds) {
                    changed = true;
                }
            }
        }

        if changed {
            if let Err(err) = sqlx::query(
                r#"UPDATE "Runbook"
                   SET "steps" = $1::jsonb,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(&cloned)
            .bind(runbook_id)
            .bind(project_id)
            .execute(pool)
            .await
            {
                let why = format!("the steps of runbook {runbook_id} could not be saved: {err}");
                if is_transient_sqlx_error(&err) {
                    return Err(why);
                }
                tracing::error!(%runbook_id, error = %err, "MoveRunbookSecretsAndCredentials: failed updating Runbook");
                for credential_id in collect_needed_credential_ids(std::slice::from_ref(runbook)) {
                    why_kept.entry(credential_id).or_insert_with(|| why.clone());
                }
            } else {
                moved_runbooks += 1;
            }
        }
    }
    Ok(moved_runbooks)
}

/// The runbooks, by project, whose steps still name a runbook credential or a runbook secret.
async fn runbooks_to_move(pool: &PgPool) -> Result<HashMap<Uuid, Vec<(Uuid, Value)>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "steps"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "steps" IS NOT NULL
             AND ("steps"::text LIKE '%credentialId%' OR "steps"::text LIKE '%runbookSecrets.%')
           ORDER BY "projectId", "_id""#,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut runbooks_by_project: HashMap<Uuid, Vec<(Uuid, Value)>> = HashMap::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let Some(steps) = row.try_get::<Option<Value>, _>("steps").ok().flatten() else {
            continue;
        };
        runbooks_by_project
            .entry(project_id)
            .or_default()
            .push((id, steps));
    }
    Ok(runbooks_by_project)
}

/// Moves both, and answers why each credential that a runbook step still names was not moved, or
/// its runbook not saved.
pub(super) async fn move_runbook_secrets_and_credentials_to_variables(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    move_secrets: bool,
) -> Result<HashMap<Uuid, String>, String> {
    let mut secrets_by_project: HashMap<Uuid, Vec<LegacySecret>> = HashMap::new();
    let mut secret_runners: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut project_ids: HashSet<Uuid> = HashSet::new();

    if move_secrets {
        let (has_secret_table, has_secret_runner_table): (bool, bool) = sqlx::query_as(
            r#"SELECT to_regclass('"RunbookSecret"') IS NOT NULL,
                      to_regclass('"RunbookSecretRunner"') IS NOT NULL"#,
        )
        .fetch_one(pool)
        .await
        .map_err(|err| err.to_string())?;

        if has_secret_table {
            let rows = sqlx::query(
                r#"SELECT "_id", "projectId", "name", "description", "secretValue",
                          "isAvailableToGlobalRunners", "createdByUserId"
                   FROM "RunbookSecret"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "projectId", "createdAt", "_id""#,
            )
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?;

            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                    continue;
                };
                project_ids.insert(project_id);
                secrets_by_project
                    .entry(project_id)
                    .or_default()
                    .push(LegacySecret {
                        id,
                        project_id,
                        name: row.try_get("name").ok().flatten(),
                        description: row.try_get("description").ok().flatten(),
                        secret_value: row.try_get("secretValue").ok().flatten(),
                        is_global: row
                            .try_get::<Option<bool>, _>("isAvailableToGlobalRunners")
                            .ok()
                            .flatten()
                            .unwrap_or(false),
                        created_by: row.try_get("createdByUserId").ok().flatten(),
                    });
            }
        }
        if has_secret_runner_table {
            let links: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"SELECT "runbookSecretId", "runnerId" FROM "RunbookSecretRunner""#,
            )
            .fetch_all(pool)
            .await
            .map_err(|err| format!("failed reading RunbookSecretRunner rows: {err}"))?;
            for (sid, rid) in links {
                secret_runners.entry(sid).or_default().push(rid);
            }
        }
    }

    let (has_cred_table, has_cred_runner_table): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"RunbookCredential"') IS NOT NULL,
                  to_regclass('"RunbookCredentialRunner"') IS NOT NULL"#,
    )
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;

    let runbooks_by_project = runbooks_to_move(pool).await?;
    project_ids.extend(runbooks_by_project.keys());

    let mut why_kept: HashMap<Uuid, String> = HashMap::new();
    let mut moved_runbooks: usize = 0;

    for project_id in project_ids {
        let existing_var_names: Vec<String> = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "RunbookVariable"
               WHERE "projectId" = $1 AND "runbookId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|err| {
            format!("failed reading existing RunbookVariable names for {project_id}: {err}")
        })?
        .into_iter()
        .flatten()
        .collect();
        let mut names = VariableNameAllocator::new(existing_var_names);

        let secret_name_map = if let Some(proj_secrets) = secrets_by_project.get(&project_id) {
            move_project_secrets(
                pool,
                proj_secrets,
                &secret_runners,
                encryption_secret,
                previous_encryption_secret,
                &mut names,
            )
            .await?
        } else {
            HashMap::new()
        };

        let cred_ids_needed = runbooks_by_project
            .get(&project_id)
            .map(|rbs| collect_needed_credential_ids(rbs))
            .unwrap_or_default();

        let (ssh_creds, k8s_creds) = if has_cred_table && !cred_ids_needed.is_empty() {
            let cid_vec: Vec<Uuid> = cred_ids_needed.into_iter().collect();
            let ctx = ProjectCredentialContext {
                pool,
                project_id,
                encryption_secret,
                previous_encryption_secret,
            };
            move_project_credentials(
                &ctx,
                &cid_vec,
                has_cred_runner_table,
                &mut names,
                &mut why_kept,
            )
            .await?
        } else {
            (HashMap::new(), HashMap::new())
        };

        if let Some(rbs) = runbooks_by_project.get(&project_id) {
            moved_runbooks += rewrite_project_runbook_steps(
                pool,
                project_id,
                rbs,
                &secret_name_map,
                &ssh_creds,
                &k8s_creds,
                &mut why_kept,
            )
            .await?;
        }
    }

    tracing::info!(
        move_secrets,
        moved_runbooks,
        "MoveRunbookSecretsAndCredentialsToVariables pass completed."
    );
    Ok(why_kept)
}

/// Deletes the runbook credentials but for those in `still_named`, and answers with those that are
/// left, each with its name and its project.
async fn delete_runbook_credentials(
    pool: &PgPool,
    still_named: &[Uuid],
) -> Result<Vec<(Uuid, String, Uuid)>, sqlx::Error> {
    let (has_cred, has_cred_runner): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"RunbookCredential"') IS NOT NULL,
                  to_regclass('"RunbookCredentialRunner"') IS NOT NULL"#,
    )
    .fetch_one(pool)
    .await?;
    if has_cred_runner {
        sqlx::query(
            r#"DELETE FROM "RunbookCredentialRunner"
               WHERE NOT ("runbookCredentialId" = ANY($1::uuid[]))"#,
        )
        .bind(still_named)
        .execute(pool)
        .await?;
    }
    if !has_cred {
        return Ok(Vec::new());
    }
    sqlx::query(
        r#"DELETE FROM "RunbookCredential"
           WHERE "deletedAt" IS NOT NULL OR NOT ("_id" = ANY($1::uuid[]))"#,
    )
    .bind(still_named)
    .execute(pool)
    .await?;
    sqlx::query_as(
        r#"SELECT "_id", "name", "projectId" FROM "RunbookCredential"
           ORDER BY "projectId", "name", "_id""#,
    )
    .fetch_all(pool)
    .await
}

/// Moves the credentials that runbook steps still name, deletes the ones that no step needs any
/// more, and answers with those it kept.
pub(super) async fn remove_runbook_credentials(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<Vec<KeptCredential>, String> {
    // Step 1: move any remaining credential-referencing steps without touching RunbookSecret.
    // Propagate any failure before destructive credential table deletion so legacy rows stay intact.
    let mut why_kept = move_runbook_secrets_and_credentials_to_variables(
        pool,
        encryption_secret,
        previous_encryption_secret,
        false,
    )
    .await?;

    // Step 2: clear KubernetesCluster.aiAccessRunnerId for non-k8s-agent runners.
    match sqlx::query(
        r#"SELECT c."_id" AS "clusterId", c."aiAccessRunnerId" AS "runnerId",
                  r."name" AS "runnerName", r."hostInfo" AS "runnerHostInfo"
           FROM "KubernetesCluster" c
           JOIN "Runner" r ON r."_id" = c."aiAccessRunnerId"
           WHERE c."aiAccessRunnerId" IS NOT NULL"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let Ok(cluster_id) = row.try_get::<Uuid, _>("clusterId") else {
                    continue;
                };
                let Ok(runner_id) = row.try_get::<Uuid, _>("runnerId") else {
                    continue;
                };
                let name: Option<String> = row.try_get("runnerName").ok().flatten();
                let host_info: Option<Value> = row.try_get("runnerHostInfo").ok().flatten();
                if is_kubernetes_agent_runner_row(name.as_deref(), host_info.as_ref()) {
                    continue;
                }
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessRunnerId" = NULL, "updatedAt" = now()
                       WHERE "_id" = $1 AND "aiAccessRunnerId" = $2"#,
                )
                .bind(cluster_id)
                .bind(runner_id)
                .execute(pool)
                .await;
            }
        }
        Err(err) => {
            tracing::error!(error = %err, "RemoveRunbookCredentials: cluster_bindings step failed");
        }
    }

    // Step 3: delete the credentials, but for those that a step still names: it could not be moved,
    // or its runbook not be saved, and nothing else holds what it signs in with.
    let mut still_named: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for runbook in runbooks_to_move(pool).await?.values().flatten() {
        for credential_id in collect_needed_credential_ids(std::slice::from_ref(runbook)) {
            still_named
                .entry(credential_id)
                .or_default()
                .push(runbook.0);
        }
    }
    let ids: Vec<Uuid> = still_named.keys().copied().collect();
    let left = match delete_runbook_credentials(pool, &ids).await {
        Ok(left) => left,
        Err(err) if is_transient_sqlx_error(&err) => {
            return Err(format!("failed deleting the runbook credentials: {err}"));
        }
        Err(err) => {
            tracing::error!(error = %err, "RemoveRunbookCredentials: deleting the runbook credentials failed");
            Vec::new()
        }
    };
    let kept: Vec<KeptCredential> = left
        .into_iter()
        .map(|(id, name, project_id)| KeptCredential {
            id,
            project_id,
            name,
            runbook_ids: still_named.remove(&id).unwrap_or_default(),
            why: why_kept
                .remove(&id)
                .unwrap_or_else(|| "a step of another kind than it is for names it".to_string()),
        })
        .collect();
    for credential in &kept {
        tracing::error!(
            project_id = %credential.project_id,
            credential_id = %credential.id,
            credential = %credential.name,
            runbook_ids = ?credential.runbook_ids,
            why = %credential.why,
            "RemoveRunbookCredentials: a runbook credential could not be moved to runbook variables and is kept, as a runbook step still names it: add a runbook variable with what it holds, and turn the step into a script step"
        );
    }
    Ok(kept)
}

#[cfg(test)]
#[path = "runbook_vars_tests.rs"]
mod runbook_vars_tests;
