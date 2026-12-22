//! AWS S3 bucket discovery, ACL/policy inspection, and posture collection.

use super::*;
use crate::data_security::access::{level, AccessEntry};
use crate::data_security::cloud::aws_policy::is_account_id;
use crate::data_security::cloud::{
    fact_all_of, fact_any_of, fact_not, principal_type, set_fact, set_string_list, unique_sorted,
};
use crate::data_security::discovery::CloudStoreRead;
use crate::data_security::kinds::kind;
use crate::data_security::response::aws::is_aws_region;
use futures::stream::{self, StreamExt};
use ou_domain_core::cloud_savings::aws::{error_code, AwsRefusalCause};
use ou_domain_core::cloud_savings::xml::read_tags;
use reqwest::Method;
use serde_json::{Map, Value};
use std::collections::HashMap;

// ---------------------------------------------------------------------
// S3
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct BucketTarget {
    pub(super) name: String,
    pub(super) region: String,
}

pub(super) enum BucketPart {
    Set(String),
    Unset,
    Unknown(Unread, Option<CallErr>),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PublicAccessBlock {
    pub(super) block_public_acls: Option<bool>,
    pub(super) ignore_public_acls: Option<bool>,
    pub(super) block_public_policy: Option<bool>,
    pub(super) restrict_public_buckets: Option<bool>,
}

pub(super) const UNKNOWN_BLOCK: PublicAccessBlock = PublicAccessBlock {
    block_public_acls: None,
    ignore_public_acls: None,
    block_public_policy: None,
    restrict_public_buckets: None,
};

pub(super) const NO_BLOCK: PublicAccessBlock = PublicAccessBlock {
    block_public_acls: Some(false),
    ignore_public_acls: Some(false),
    block_public_policy: Some(false),
    restrict_public_buckets: Some(false),
};

pub(super) fn read_public_access_block(xml: &str) -> PublicAccessBlock {
    let setting = |tag: &str| Some(read_flag(&xml_first(xml, tag)) == Some(true));
    PublicAccessBlock {
        block_public_acls: setting("BlockPublicAcls"),
        ignore_public_acls: setting("IgnorePublicAcls"),
        block_public_policy: setting("BlockPublicPolicy"),
        restrict_public_buckets: setting("RestrictPublicBuckets"),
    }
}

pub(super) fn is_fully_blocked(block: PublicAccessBlock) -> Option<bool> {
    fact_all_of(&[
        block.block_public_acls,
        block.ignore_public_acls,
        block.block_public_policy,
        block.restrict_public_buckets,
    ])
}

pub(super) fn region_of_redirect(err: &CallErr) -> String {
    let CallErr::Cloud(cloud_err) = err else {
        return String::new();
    };
    let code = error_code(&cloud_err.body);
    if !S3_REDIRECT_CODES.contains(&code.as_str()) {
        return String::new();
    }
    let named = xml_first(&cloud_err.body, "Region").to_lowercase();
    if is_aws_region(&named) {
        return named;
    }
    let endpoint = xml_first(&cloud_err.body, "Endpoint").to_lowercase();
    let labels: Vec<&str> = endpoint.split('.').collect();
    for (idx, &label) in labels.iter().enumerate() {
        if label == "s3" {
            let next = labels.get(idx + 1).copied().unwrap_or("");
            if is_aws_region(next) {
                return next.to_string();
            }
            if next == "amazonaws" {
                return "us-east-1".to_string();
            }
        }
        if let Some(rest) = label.strip_prefix("s3-") {
            if is_aws_region(rest) {
                return rest.to_string();
            }
        }
    }
    String::new()
}

pub(super) async fn read_bucket_part(
    ctx: &AccountContext<'_>,
    bucket: &mut BucketTarget,
    subresource: &str,
    action: &str,
) -> Result<BucketPart, CallErr> {
    for redirects in 0..2 {
        let region_snapshot = bucket.region.clone();
        let path = format!("/{}", bucket.name);
        let step = format!("bucket {subresource} request");
        let res = ctx
            .notes
            .ask(action, || async {
                ctx.rest_call(
                    &region_snapshot,
                    "s3",
                    None,
                    Method::GET,
                    &path,
                    &[(subresource, "")],
                    &[],
                    &[],
                    &step,
                    true,
                )
                .await
            })
            .await;

        match res {
            Ok(ans) => return Ok(BucketPart::Set(ans.text())),
            Err(err) => {
                if let CallErr::Cloud(ref ce) = err {
                    let code = error_code(&ce.body);
                    if S3_NOT_SET_CODES.contains(&code.as_str()) {
                        return Ok(BucketPart::Unset);
                    }
                }
                if redirects == 0 {
                    let moved = region_of_redirect(&err);
                    if !moved.is_empty() && moved != bucket.region {
                        bucket.region = moved;
                        continue;
                    }
                }
                let tolerate_auth = bucket.region != ctx.home_region;
                let unread = ctx.notes.unread(action, &err, tolerate_auth).await?;
                return Ok(BucketPart::Unknown(unread, Some(err)));
            }
        }
    }
    Ok(BucketPart::Unset)
}

pub(super) async fn list_buckets(
    ctx: &AccountContext<'_>,
) -> Result<Answer<(Vec<BucketTarget>, bool)>, CallErr> {
    ctx.attempt("s3:ListAllMyBuckets", || async {
        let mut buckets = Vec::new();
        let mut token = String::new();
        for _ in 0..MAX_BUCKET_PAGES {
            let mut query: Vec<(&str, &str)> = vec![("max-buckets", "1000")];
            if !token.is_empty() {
                query.push(("continuation-token", token.as_str()));
            }
            let ans = ctx
                .rest_call(
                    &ctx.home_region,
                    "s3",
                    None,
                    Method::GET,
                    "/",
                    &query,
                    &[],
                    &[],
                    "bucket list request",
                    true,
                )
                .await?;
            let body = ans.text();
            for item in read_tags(&body, "Bucket") {
                let name = xml_field(&item, "Name");
                let region = xml_field(&item, "BucketRegion").to_lowercase();
                if !name.is_empty() {
                    buckets.push(BucketTarget {
                        name,
                        region: if is_aws_region(&region) {
                            region
                        } else {
                            String::new()
                        },
                    });
                }
            }
            let next = xml_first(&body, "ContinuationToken");
            if next.is_empty() || next == token {
                return Ok((buckets, true));
            }
            token = next;
        }
        Ok((buckets, false))
    })
    .await
}

pub(super) async fn locate_bucket(ctx: &AccountContext<'_>, name: &str) -> Result<String, CallErr> {
    let mut target = BucketTarget {
        name: name.to_string(),
        region: ctx.home_region.clone(),
    };
    let part = read_bucket_part(ctx, &mut target, "location", "s3:GetBucketLocation").await?;
    let BucketPart::Set(text) = part else {
        return Ok(ctx.home_region.clone());
    };
    let constraint = xml_first(&text, "LocationConstraint");
    if constraint.is_empty() {
        return Ok("us-east-1".to_string());
    }
    if constraint == "EU" {
        return Ok("eu-west-1".to_string());
    }
    let lowered = constraint.to_lowercase();
    if is_aws_region(&lowered) {
        Ok(lowered)
    } else {
        Ok(ctx.home_region.clone())
    }
}

pub(super) async fn read_account_public_access_block(
    ctx: &AccountContext<'_>,
) -> Result<PublicAccessBlock, CallErr> {
    if !is_account_id(&ctx.account_id) {
        return Ok(UNKNOWN_BLOCK);
    }
    let url = ctx
        .clouds
        .endpoints
        .aws_s3_control(&ctx.account_id, &ctx.home_region);
    let res = ctx
        .notes
        .ask("s3:GetAccountPublicAccessBlock", || async {
            ctx.rest_call(
                &ctx.home_region,
                "s3",
                Some(&url),
                Method::GET,
                "/v20180820/configuration/publicAccessBlock",
                &[],
                &[("x-amz-account-id", &ctx.account_id)],
                &[],
                "account public access block request",
                true,
            )
            .await
        })
        .await;
    match res {
        Ok(ans) => Ok(read_public_access_block(&ans.text())),
        Err(err) => {
            if let CallErr::Cloud(ref ce) = err {
                if error_code(&ce.body) == "NoSuchPublicAccessBlockConfiguration" {
                    return Ok(NO_BLOCK);
                }
            }
            let _ = ctx
                .notes
                .unread("s3:GetAccountPublicAccessBlock", &err, false)
                .await?;
            Ok(UNKNOWN_BLOCK)
        }
    }
}

pub(super) struct AclAnalysis {
    pub(super) owner_id: String,
    pub(super) public_read: bool,
    pub(super) public_write: bool,
    pub(super) public_reason: String,
    pub(super) entries: Vec<AccessEntry>,
    pub(super) external: Vec<String>,
}

pub(super) fn analyze_acl(xml: &str) -> AclAnalysis {
    let owner_id = xml_first(&xml_first(xml, "Owner"), "ID");
    let mut analysis = AclAnalysis {
        owner_id: owner_id.clone(),
        public_read: false,
        public_write: false,
        public_reason: String::new(),
        entries: Vec::new(),
        external: Vec::new(),
    };
    for grant in read_tags(xml, "Grant") {
        let grantee = xml_first(&grant, "Grantee");
        let permission = xml_first(&grant, "Permission").to_uppercase();
        let uri = xml_first(&grantee, "URI");
        let reads = permission == "READ" || permission == "FULL_CONTROL";
        let writes =
            permission == "WRITE" || permission == "WRITE_ACP" || permission == "FULL_CONTROL";
        let access_level = if permission == "FULL_CONTROL" || permission == "WRITE_ACP" {
            level::ADMIN
        } else if permission == "WRITE" {
            level::WRITE
        } else {
            level::READ
        };

        if uri.ends_with(ALL_USERS_SUFFIX) || uri.ends_with(AUTHENTICATED_USERS_SUFFIX) {
            if !reads && !writes {
                continue;
            }
            let everyone = uri.ends_with(ALL_USERS_SUFFIX);
            if reads {
                analysis.public_read = true;
            }
            if writes {
                analysis.public_write = true;
            }
            if analysis.public_reason.is_empty() {
                analysis.public_reason = format!(
                    "The ACL grants {permission} to {}",
                    if everyone {
                        "everyone (AllUsers)"
                    } else {
                        "any AWS account (AuthenticatedUsers)"
                    }
                );
            }
            analysis.entries.push(public_entry(
                "ACL".to_string(),
                access_level,
                if everyone {
                    "AllUsers"
                } else {
                    "AuthenticatedUsers"
                },
            ));
            continue;
        }
        if uri.ends_with(LOG_DELIVERY_SUFFIX) {
            analysis.entries.push(AccessEntry {
                principal: "LogDelivery".to_string(),
                principal_name: Some("S3 log delivery".to_string()),
                principal_type: principal_type::SERVICE.to_string(),
                access_level: access_level.to_string(),
                granted_via: "ACL".to_string(),
                is_external: false,
                is_public: false,
                last_used_at: None,
                is_unused: false,
            });
            continue;
        }
        let canonical = {
            let id = xml_first(&grantee, "ID");
            if !id.is_empty() {
                id
            } else {
                xml_first(&grantee, "EmailAddress")
            }
        };
        if canonical.is_empty() || canonical == owner_id {
            continue;
        }
        analysis.external.push(canonical.clone());
        let display_name = xml_first(&grantee, "DisplayName");
        analysis.entries.push(AccessEntry {
            principal: canonical,
            principal_name: (!display_name.is_empty()).then_some(display_name),
            principal_type: principal_type::ACCOUNT.to_string(),
            access_level: access_level.to_string(),
            granted_via: "ACL".to_string(),
            is_external: true,
            is_public: false,
            last_used_at: None,
            is_unused: false,
        });
    }
    analysis
}

pub(super) fn is_aws_s3_managed_key(key: &str) -> bool {
    key == "alias/aws/s3" || key.ends_with(":alias/aws/s3")
}

pub(super) async fn read_bucket(
    ctx: &AccountContext<'_>,
    target: &BucketTarget,
    account_block: PublicAccessBlock,
    regions_by_bucket: &HashMap<String, String>,
) -> Result<CloudStoreRead, CallErr> {
    let mut bucket = target.clone();
    let mut parts: HashMap<&'static str, BucketPart> = HashMap::new();
    let mut refused_by_bucket: Option<CallErr> = None;

    for &(subresource, action) in BUCKET_PARTS {
        if let Some(ref err) = refused_by_bucket {
            let unread = ctx.notes.unread(action, err, false).await?;
            parts.insert(subresource, BucketPart::Unknown(unread, None));
            continue;
        }
        let read = read_bucket_part(ctx, &mut bucket, subresource, action).await?;
        if let BucketPart::Unknown(_, Some(ref err)) = read {
            if err.refusal_cause() == AwsRefusalCause::ResourcePolicy {
                refused_by_bucket = Some(err.clone());
            }
        }
        parts.insert(subresource, read);
    }

    let mut store = new_store(
        ctx,
        kind::AWS_S3_BUCKET,
        bucket.name.clone(),
        format!("arn:{}:s3:::{}", ctx.partition, bucket.name),
        Some(bucket.region.clone()),
    );

    for &(subresource, action) in BUCKET_PARTS {
        if let Some(BucketPart::Unknown(unread, _)) = parts.get(subresource) {
            add_store_warning(&mut store, ctx.notes.describe(unread, action));
        }
    }

    let bucket_block = match parts.get("publicAccessBlock") {
        Some(BucketPart::Set(text)) => read_public_access_block(text),
        Some(BucketPart::Unset) => NO_BLOCK,
        _ => UNKNOWN_BLOCK,
    };
    let ignore_public_acls = fact_any_of(&[
        bucket_block.ignore_public_acls,
        account_block.ignore_public_acls,
    ]);
    let restrict_public_buckets = fact_any_of(&[
        bucket_block.restrict_public_buckets,
        account_block.restrict_public_buckets,
    ]);
    set_fact(
        &mut store.posture,
        "blockPublicAccess",
        fact_any_of(&[
            is_fully_blocked(bucket_block),
            is_fully_blocked(account_block),
        ]),
    );

    let owner_enforced = match parts.get("ownershipControls") {
        Some(BucketPart::Set(text)) => {
            Some(xml_first(text, "ObjectOwnership") == "BucketOwnerEnforced")
        }
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };
    set_fact(&mut store.posture, "uniformAccess", owner_enforced);

    let acl = match parts.get("acl") {
        Some(BucketPart::Set(text)) => Some(analyze_acl(text)),
        _ => None,
    };
    let acl_counts = fact_all_of(&[fact_not(owner_enforced), fact_not(ignore_public_acls)]);
    let acl_public_read = fact_all_of(&[acl.as_ref().map(|a| a.public_read), acl_counts]);
    let acl_public_write = fact_all_of(&[acl.as_ref().map(|a| a.public_write), acl_counts]);

    let policy = match parts.get("policy") {
        Some(BucketPart::Set(text)) => {
            let parsed = analyze_policy(
                text,
                &S3_POLICY_ACTIONS,
                "The bucket policy",
                |acc| !ctx.internal.contains(acc),
                acl.as_ref().map(|a| a.owner_id.as_str()),
            );
            if parsed.is_none() {
                add_store_warning(
                    &mut store,
                    "The bucket policy is not JSON OneUptime can read.".to_string(),
                );
            }
            parsed
        }
        Some(BucketPart::Unset) => Some(PolicyAnalysis::default()),
        _ => None,
    };

    let aws_says_public = match parts.get("policyStatus") {
        Some(BucketPart::Set(text)) => read_flag(&xml_first(text, "IsPublic")),
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };

    let mut policy_read = policy.as_ref().map(|p| p.public_read);
    let mut policy_write = policy.as_ref().map(|p| p.public_write);
    let mut public_by_verdict = false;
    if aws_says_public == Some(false) {
        policy_read = Some(false);
        policy_write = Some(false);
    } else if aws_says_public == Some(true)
        && policy_read != Some(true)
        && policy_write != Some(true)
    {
        policy_read = Some(true);
        public_by_verdict = true;
    }

    let policy_counts = fact_not(restrict_public_buckets);
    let policy_public_read = fact_all_of(&[policy_read, policy_counts]);
    let policy_public_write = fact_all_of(&[policy_write, policy_counts]);

    set_fact(
        &mut store.posture,
        "publicRead",
        fact_any_of(&[policy_public_read, acl_public_read]),
    );
    set_fact(
        &mut store.posture,
        "publicWrite",
        fact_any_of(&[policy_public_write, acl_public_write]),
    );

    let mut reasons = Vec::new();
    if policy_public_read == Some(true) || policy_public_write == Some(true) {
        let policy_reason = policy
            .as_ref()
            .map(|p| p.public_reason.as_str())
            .filter(|r| !r.is_empty());
        if public_by_verdict || policy_reason.is_none() {
            reasons.push("AWS reports the bucket policy as public".to_string());
        } else if let Some(r) = policy_reason {
            reasons.push(r.to_string());
        }
    }
    if acl_public_read == Some(true) || acl_public_write == Some(true) {
        if let Some(ref a) = acl {
            reasons.push(a.public_reason.clone());
        }
    }
    if !reasons.is_empty() {
        store.posture.insert(
            "publicReason".to_string(),
            Value::String(format!("{}.", reasons.join("; "))),
        );
    }

    let mut external = Vec::new();
    if let Some(ref p) = policy {
        external.extend(external_principals(&p.grants));
    }
    if owner_enforced != Some(true) {
        if let Some(ref a) = acl {
            external.extend(a.external.clone());
        }
    }
    if policy.is_some() || !external.is_empty() {
        set_string_list(
            &mut store.posture,
            "sharedWithExternal",
            Some(unique_sorted(external)),
        );
    }

    if let Some(ref p) = policy {
        for grant in &p.grants {
            if grant.is_public
                && policy_public_read == Some(false)
                && policy_public_write == Some(false)
            {
                continue;
            }
            add_access(&mut store, grant_entry(grant, "Bucket policy"));
        }
    }
    if public_by_verdict && policy_public_read != Some(false) {
        add_access(
            &mut store,
            public_entry("Bucket policy".to_string(), level::READ, "*"),
        );
    }
    if owner_enforced != Some(true) {
        if let Some(ref a) = acl {
            for entry in &a.entries {
                if entry.is_public && acl_counts == Some(false) {
                    continue;
                }
                add_access(&mut store, entry.clone());
            }
        }
    }

    set_fact(
        &mut store.posture,
        "encryptionInTransitEnforced",
        policy.as_ref().map(|p| p.secure_transport_denied),
    );
    if let Some(ref p) = policy {
        if !p.minimum_tls_version.is_empty() {
            store.posture.insert(
                "minimumTlsVersion".to_string(),
                Value::String(p.minimum_tls_version.clone()),
            );
        }
    }

    apply_bucket_storage_settings(&mut store, &bucket, &parts, regions_by_bucket);

    store.region = Some(bucket.region);
    Ok(store)
}

fn apply_bucket_storage_settings(
    store: &mut CloudStoreRead,
    bucket: &BucketTarget,
    parts: &HashMap<&'static str, BucketPart>,
    regions_by_bucket: &HashMap<String, String>,
) {
    match parts.get("encryption") {
        Some(BucketPart::Set(text)) => {
            let algorithm = xml_first(text, "SSEAlgorithm");
            let key = xml_first(text, "KMSMasterKeyID");
            set_fact(
                &mut store.posture,
                "encryptedAtRest",
                Some(!algorithm.is_empty()),
            );
            set_fact(
                &mut store.posture,
                "customerManagedKey",
                Some(
                    (algorithm == "aws:kms" || algorithm == "aws:kms:dsse")
                        && !key.is_empty()
                        && !is_aws_s3_managed_key(&key),
                ),
            );
        }
        Some(BucketPart::Unset) => {
            set_fact(&mut store.posture, "encryptedAtRest", Some(false));
            set_fact(&mut store.posture, "customerManagedKey", Some(false));
        }
        _ => {
            set_fact(&mut store.posture, "encryptedAtRest", None);
            set_fact(&mut store.posture, "customerManagedKey", None);
        }
    }

    let versioning = match parts.get("versioning") {
        Some(BucketPart::Set(text)) => Some(xml_first(text, "Status") == "Enabled"),
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };
    set_fact(&mut store.posture, "versioning", versioning);

    let logging = match parts.get("logging") {
        Some(BucketPart::Set(text)) => Some(!read_tags(text, "LoggingEnabled").is_empty()),
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };
    set_fact(&mut store.posture, "accessLogging", logging);

    match parts.get("replication") {
        Some(BucketPart::Set(text)) => {
            let mut regions = Vec::new();
            for rule in read_tags(text, "Rule") {
                if xml_field(&rule, "Status") != "Enabled" {
                    continue;
                }
                let dest = xml_field(&xml_field(&rule, "Destination"), "Bucket");
                let name = if dest.starts_with("arn:") {
                    dest.split(":::").nth(1).unwrap_or("")
                } else {
                    dest.as_str()
                };
                if let Some(r) = regions_by_bucket.get(name) {
                    if !r.is_empty() && r != &bucket.region {
                        regions.push(r.clone());
                    }
                }
            }
            set_string_list(
                &mut store.posture,
                "replicationRegions",
                Some(unique_sorted(regions)),
            );
        }
        Some(BucketPart::Unset) => {
            set_string_list(&mut store.posture, "replicationRegions", Some(Vec::new()));
        }
        _ => {}
    }

    match parts.get("tagging") {
        Some(BucketPart::Set(text)) => {
            store.tags = read_xml_tag_set(text);
        }
        Some(BucketPart::Unset) => {
            store.tags = Map::new();
        }
        _ => {}
    }
}

pub(super) async fn read_s3(ctx: &AccountContext<'_>) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listing = list_buckets(ctx).await?;
    let (raw_buckets, complete) = match listing {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    if !complete {
        ctx.notes.mark_incomplete().await;
    }

    let mut buckets = Vec::with_capacity(raw_buckets.len());
    for bucket in raw_buckets {
        if !bucket.region.is_empty() {
            buckets.push(bucket);
        } else {
            let region = locate_bucket(ctx, &bucket.name).await?;
            buckets.push(BucketTarget {
                name: bucket.name,
                region,
            });
        }
    }

    let regions_by_bucket: HashMap<String, String> = buckets
        .iter()
        .map(|b| (b.name.clone(), b.region.clone()))
        .collect();
    let named: Vec<BucketTarget> = if ctx.regions_named {
        buckets
            .into_iter()
            .filter(|b| ctx.regions.contains(&b.region))
            .collect()
    } else {
        buckets
    };
    if named.len() > AWS_DATA_SECURITY_MAX_BUCKETS {
        ctx.notes.mark_incomplete().await;
        ctx.notes
            .note(format!(
                "The account has {} buckets: the first {AWS_DATA_SECURITY_MAX_BUCKETS} were read.",
                named.len()
            ))
            .await;
    }
    let chosen: Vec<BucketTarget> = named
        .into_iter()
        .take(AWS_DATA_SECURITY_MAX_BUCKETS)
        .collect();
    if chosen.is_empty() {
        return Ok(Vec::new());
    }

    let account_block = read_account_public_access_block(ctx).await?;
    let rbb = &regions_by_bucket;
    let outcomes: Vec<(String, Result<CloudStoreRead, CallErr>)> = stream::iter(chosen)
        .map(|bucket| async move {
            let name = bucket.name.clone();
            let res = read_bucket(ctx, &bucket, account_block, rbb).await;
            (name, res)
        })
        .buffer_unordered(BUCKET_CONCURRENCY)
        .collect()
        .await;

    let mut stores = Vec::new();
    for (name, outcome) in outcomes {
        match outcome {
            Ok(store) => stores.push(store),
            Err(err) => {
                if err.is_authentication() {
                    return Err(err);
                }
                ctx.notes.mark_incomplete().await;
                ctx.notes
                    .note(format!(
                        "Could not read the bucket {name}: {}",
                        err.message()
                    ))
                    .await;
            }
        }
    }
    Ok(stores)
}
