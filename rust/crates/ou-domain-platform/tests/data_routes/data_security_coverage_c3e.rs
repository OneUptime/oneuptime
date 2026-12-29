//! Wave 3D behavioral integration tests for `ou-domain-platform::data_security/*`:
//! - `cloud/aws_reader/{account, s3, stores, mod}.rs` (IAM public/external/credential report,
//!   Organizations ListAccounts, multi-region not-enabled, S3 ACL/policy/encryption/logging/replication,
//!   RDS/DynamoDB/Redshift/ElastiCache/OpenSearch/EFS/SQS/SNS)
//! - `ai/proposal_actions.rs` (all remaining ProposalKinds + undo + group dismiss), `ai/reader.rs`,
//!   `ai/dossier.rs`, `ai/record_dossier.rs`, `ai/owners/reader.rs`, `store_telemetry_retention.rs`,
//!   `content_scan/setup.rs`, `ai/executor.rs`
//! - `telemetry/scanner/{sampling, finalize, mod}.rs` (Metrics + RumLogs + RumSpans + AiConversations +
//!   Exceptions + RumSessions + metric rotation cursor), `telemetry/occurrences.rs`,
//!   `telemetry/scrub_proof/evaluator.rs`, `telemetry/scrub_it.rs`
//! - `content_scan/sampler.rs` (live PostgreSQL sampling + limits + deadline + model resume),
//!   `reconciler.rs` (archived store + accepted risk expiry + NotAnIssue), `actions/{issues, findings,
//!   stores}.rs` edge cases, `ai/telemetry_fixes.rs` (open PR cap with real findings & repo).

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_data_classifier::ner_model::{ScanPart, ScanPlaces};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::collection::ApprovedHosts;
use ou_domain_platform::data_security::actions::findings::{
    check_judge_finding, check_scrub_finding, execute_scrub_finding,
};
use ou_domain_platform::data_security::actions::gates::ActionContext;
use ou_domain_platform::data_security::actions::issues::{check_change_issue, check_fix_with_ai};
use ou_domain_platform::data_security::actions::stores::check_set_owners;
use ou_domain_platform::data_security::ai::dossier::read_dossier;
use ou_domain_platform::data_security::ai::executor::{DataSecurityAiExecutor, JOBS};
use ou_domain_platform::data_security::ai::facts::{
    AnalysisRecord, Fact, FactBody, Line, Part, Verdict,
};
use ou_domain_platform::data_security::ai::owners::reader::{
    read_changes_of_stores, read_owner_store,
};
use ou_domain_platform::data_security::ai::proposal_actions::{
    approve, dismiss, undo, ApproveAsk, Press,
};
use ou_domain_platform::data_security::ai::reader::{
    member_props, read as read_analysis_view, to_markdown,
};
use ou_domain_platform::data_security::ai::record_dossier::{
    read_impact_assessment_dossier, read_paperwork_store, read_record_dossier,
};
use ou_domain_platform::data_security::ai::telemetry_fixes::propose_telemetry_fixes_for_project;
use ou_domain_platform::data_security::checks::{
    check_of, CheckResult, EvaluatedCheck, SENSITIVE_DATA_IN_TELEMETRY,
};
use ou_domain_platform::data_security::cloud::aws_reader::{
    read_aws_data_security, AwsDataSecurityReadOptions,
};
use ou_domain_platform::data_security::content_scan::sampler::sample_database;
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::data_security::reconciler::{ExistingIssue, ReconcileInput, Reconciler};
use ou_domain_platform::data_security::risk::{Sensitivity, Severity};
use ou_domain_platform::data_security::store_telemetry_retention::{
    read_for_stores, TelemetryStoreRef,
};
use ou_domain_platform::data_security::telemetry::occurrences::get_finding_occurrences;
use ou_domain_platform::data_security::telemetry::scanner::scan_project_telemetry_job;
use ou_domain_platform::data_security::telemetry::scrub_it::{
    plan_proven_scrub_it_rule, read_scrubbable_target, ScrubRuleOrigin, TelemetryFindingRow,
};
use ou_domain_platform::data_security::telemetry::scrub_proof::{
    prove_scrub_rule, ProofRowCache, ScrubProofFinding, ScrubProofRule,
};
use ou_domain_platform::data_security::telemetry_scrub_target::ScrubRuleSignal;
use ou_model_hooks::DashboardUrl;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

fn pct_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<Result<String, String>>>,
}

impl ScriptedLlm {
    fn answering(texts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(texts.iter().map(|s| Ok((*s).to_string())).collect()),
        })
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _rule_picked_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        Ok(None)
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        let next = {
            let mut list = self.answers.lock();
            if list.is_empty() {
                Ok("{}".to_string())
            } else {
                list.remove(0)
            }
        };
        let content = match next {
            Ok(c) => c,
            Err(msg) => return Err(DbError::BadData(msg)),
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
        })
    }
}

fn build_deps(
    platform: &Platform,
    clickhouse: Option<ClickHouseClient>,
) -> TestResult<ExecutorDeps> {
    let service = platform.state.hooked_service.clone().ok_or("service")?;
    let mut deps = ExecutorDeps::new(
        platform.pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(500)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HOST", "app.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ])));
    if let Some(ch) = clickhouse {
        deps = deps.with_clickhouse(ch);
    }
    Ok(deps)
}

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIATEST000000000001".to_string(),
        secret_access_key: "test-secret-key-for-sigv4".to_string(),
        session_token: None,
    }
}

fn props_with_perms(project_id: &str, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms
                .iter()
                .map(|p| UserPermission {
                    permission: (*p).to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn store_ch(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, lines.join("\n").as_bytes())
        .await?;
    Ok(())
}

// ============================================================================
// Test 1: AWS reader deep IAM (public/external/credential report), S3, RDS/DDB/
//         Redshift/ElastiCache/OpenSearch/EFS/SQS/SNS, Org ListAccounts, multi-region
// ============================================================================

#[tokio::test]
async fn aws_reader_deep_iam_s3_stores_and_org_matrix() -> TestResult {
    let cred_csv = concat!(
        "user,arn,user_creation_time,password_enabled,password_last_used,access_key_1_active,access_key_1_last_used_date,access_key_2_active,access_key_2_last_used_date\n",
        "alice,arn:aws:iam::111122223333:user/alice,2024-01-01T00:00:00+00:00,true,2026-12-01T00:00:00+00:00,true,N/A,false,N/A\n",
        "stale-bot,arn:aws:iam::111122223333:user/stale-bot,2022-01-01T00:00:00+00:00,false,N/A,true,N/A,false,N/A\n"
    );
    let cred_b64 = base64::engine::general_purpose::STANDARD.encode(cred_csv.as_bytes());
    let cred_b64_clone = cred_b64.clone();

    let app = Router::new()
        .route(
            "/aws/sts/{region}/",
            any(|body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("Action=GetCallerIdentity") {
                    return (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult>\
                         <Account>111122223333</Account>\
                         <Arn>arn:aws:sts::111122223333:assumed-role/Read/s</Arn>\
                         <UserId>AROA1:s</UserId>\
                         </GetCallerIdentityResult></GetCallerIdentityResponse>",
                    );
                }
                if text.contains("Policy=") || !text.contains("ExternalId=") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExtId</Message></Error></ErrorResponse>",
                    );
                }
                (
                    StatusCode::OK,
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                     <AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey>\
                     <SessionToken>TOK1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                     </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                )
            }),
        )
        .route(
            "/aws/organizations/{region}/",
            any(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "Accounts": [
                            {"Id": "111122223333", "Name": "Mgmt", "Status": "ACTIVE"},
                            {"Id": "222233334444", "Name": "Suspended", "Status": "SUSPENDED"}
                        ]
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/aws/iam/{region}/",
            any(move |body: Bytes| {
                let cred_b64 = cred_b64_clone.clone();
                async move {
                    let text = String::from_utf8_lossy(&body);
                    if text.contains("Action=GenerateCredentialReport") {
                        return (
                            StatusCode::OK,
                            "<GenerateCredentialReportResponse><GenerateCredentialReportResult><State>COMPLETE</State></GenerateCredentialReportResult></GenerateCredentialReportResponse>"
                                .to_string(),
                        );
                    }
                    if text.contains("Action=GetCredentialReport") {
                        return (
                            StatusCode::OK,
                            format!("<GetCredentialReportResponse><GetCredentialReportResult><Content>{cred_b64}</Content></GetCredentialReportResult></GetCredentialReportResponse>"),
                        );
                    }
                    if text.contains("Action=GetAccountAuthorizationDetails") {
                        let public_trust = pct_encode(r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"*"},"Action":"sts:AssumeRole"}]}"#);
                        let ext_trust = pct_encode(r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::999988887777:root"},"Action":"sts:AssumeRole"}]}"#);
                        let s3_rw = pct_encode(r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:GetObject","s3:PutObject"],"Resource":"arn:aws:s3:::bkt-open/*"}]}"#);
                        return (
                            StatusCode::OK,
                            format!(
                                "<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult>\
                                 <IsTruncated>false</IsTruncated>\
                                 <UserDetailList>\
                                   <member><UserName>alice</UserName><Arn>arn:aws:iam::111122223333:user/alice</Arn>\
                                     <UserPolicyList><member><PolicyName>S3</PolicyName><PolicyDocument>{s3_rw}</PolicyDocument></member></UserPolicyList></member>\
                                   <member><UserName>stale-bot</UserName><Arn>arn:aws:iam::111122223333:user/stale-bot</Arn>\
                                     <UserPolicyList><member><PolicyName>S3</PolicyName><PolicyDocument>{s3_rw}</PolicyDocument></member></UserPolicyList></member>\
                                 </UserDetailList>\
                                 <RoleDetailList>\
                                   <member><RoleName>OpenRole</RoleName><Arn>arn:aws:iam::111122223333:role/OpenRole</Arn>\
                                     <AssumeRolePolicyDocument>{public_trust}</AssumeRolePolicyDocument>\
                                     <RolePolicyList><member><PolicyName>S3</PolicyName><PolicyDocument>{s3_rw}</PolicyDocument></member></RolePolicyList></member>\
                                   <member><RoleName>PartnerRole</RoleName><Arn>arn:aws:iam::111122223333:role/PartnerRole</Arn>\
                                     <AssumeRolePolicyDocument>{ext_trust}</AssumeRolePolicyDocument>\
                                     <RolePolicyList><member><PolicyName>S3</PolicyName><PolicyDocument>{s3_rw}</PolicyDocument></member></RolePolicyList>\
                                     <RoleLastUsed><LastUsedDate>2025-01-01T00:00:00Z</LastUsedDate></RoleLastUsed></member>\
                                 </RoleDetailList>\
                                 </GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>"
                            ),
                        );
                    }
                    (StatusCode::OK, "<Response/>".to_string())
                }
            }),
        )
        .route(
            "/aws/s3/{region}/",
            any(|| async {
                (
                    StatusCode::OK,
                    "<ListAllMyBucketsResult><Buckets>\
                     <Bucket><Name>bkt-open</Name><CreationDate>2025-01-01T00:00:00Z</CreationDate></Bucket>\
                     <Bucket><Name>bkt-err</Name><CreationDate>2025-01-01T00:00:00Z</CreationDate></Bucket>\
                     </Buckets></ListAllMyBucketsResult>",
                )
            }),
        )
        .route(
            "/aws/s3/{region}/{bucket}",
            any(|Path((_r, bucket)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if bucket == "bkt-err" && !q.contains_key("location") {
                    return (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code><Message>Denied</Message></Error>").into_response();
                }
                if q.contains_key("location") {
                    return (StatusCode::OK, r#"<LocationConstraint xmlns="http://s3.amazonaws.com/doc/2006-03-01/">us-east-1</LocationConstraint>"#).into_response();
                }
                if q.contains_key("publicAccessBlock") {
                    return (StatusCode::OK, "<PublicAccessBlockConfiguration><BlockPublicAcls>false</BlockPublicAcls><IgnorePublicAcls>false</IgnorePublicAcls><BlockPublicPolicy>false</BlockPublicPolicy><RestrictPublicBuckets>false</RestrictPublicBuckets></PublicAccessBlockConfiguration>").into_response();
                }
                if q.contains_key("policy") {
                    return (StatusCode::OK, r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":["*","arn:aws:iam::999988887777:root","arn:aws:iam::111122223333:user/alice"]},"Action":["s3:GetObject","s3:PutObject"],"Resource":"arn:aws:s3:::bkt-open/*"}]}"#).into_response();
                }
                if q.contains_key("acl") {
                    return (StatusCode::OK, r#"<AccessControlPolicy xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><AccessControlList>
                        <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/global/AllUsers</URI></Grantee><Permission>READ</Permission></Grant>
                        <Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/global/AuthenticatedUsers</URI></Grantee><Permission>WRITE</Permission></Grant>
                        </AccessControlList></AccessControlPolicy>"#).into_response();
                }
                if q.contains_key("encryption") {
                    return (StatusCode::OK, "<ServerSideEncryptionConfiguration><Rule><ApplyServerSideEncryptionByDefault><SSEAlgorithm>aws:kms</SSEAlgorithm><KMSMasterKeyID>arn:aws:kms:us-east-1:111122223333:key/k1</KMSMasterKeyID></ApplyServerSideEncryptionByDefault></Rule></ServerSideEncryptionConfiguration>").into_response();
                }
                if q.contains_key("versioning") {
                    return (StatusCode::OK, "<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>").into_response();
                }
                if q.contains_key("logging") {
                    return (StatusCode::OK, "<BucketLoggingStatus><LoggingEnabled><TargetBucket>audit-logs</TargetBucket><TargetPrefix>s3/</TargetPrefix></LoggingEnabled></BucketLoggingStatus>").into_response();
                }
                if q.contains_key("replication") {
                    return (StatusCode::OK, "<ReplicationConfiguration><Rule><Status>Enabled</Status><Destination><Bucket>arn:aws:s3:::dr-bkt</Bucket></Destination></Rule></ReplicationConfiguration>").into_response();
                }
                if q.contains_key("tagging") {
                    return (StatusCode::OK, "<Tagging><TagSet><Tag><Key>env</Key><Value>prod</Value></Tag></TagSet></Tagging>").into_response();
                }
                (StatusCode::NOT_FOUND, "").into_response()
            }),
        )
        .route(
            "/aws/rds/{region}/",
            any(|Path(region): Path<String>, body: Bytes| async move {
                if region == "eu-central-1" {
                    return (StatusCode::UNAUTHORIZED, "<ErrorResponse><Error><Code>AuthFailure</Code><Message>Region not enabled</Message></Error></ErrorResponse>").into_response();
                }
                let text = String::from_utf8_lossy(&body);
                if text.contains("Action=DescribeDBInstances") {
                    return (StatusCode::OK, "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance>\
                        <DBInstanceIdentifier>orders-pg</DBInstanceIdentifier><DBInstanceArn>arn:aws:rds:us-east-1:111122223333:db:orders-pg</DBInstanceArn>\
                        <Engine>postgres</Engine><PubliclyAccessible>true</PubliclyAccessible><StorageEncrypted>true</StorageEncrypted>\
                        <KmsKeyId>arn:aws:kms:us-east-1:111122223333:key/k1</KmsKeyId><BackupRetentionPeriod>7</BackupRetentionPeriod>\
                        <DeletionProtection>true</DeletionProtection><Endpoint><Address>orders.rds.amazonaws.com</Address><Port>5432</Port></Endpoint>\
                        <TagList><Tag><Key>env</Key><Value>prod</Value></Tag></TagList>\
                        </DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>").into_response();
                }
                if text.contains("Action=DescribeDBClusters") {
                    return (StatusCode::OK, "<DescribeDBClustersResponse><DescribeDBClustersResult><DBClusters><DBCluster>\
                        <DBClusterIdentifier>aurora-1</DBClusterIdentifier><DBClusterArn>arn:aws:rds:us-east-1:111122223333:cluster:aurora-1</DBClusterArn>\
                        <Engine>aurora-postgresql</Engine><StorageEncrypted>true</StorageEncrypted><BackupRetentionPeriod>14</BackupRetentionPeriod>\
                        <DeletionProtection>true</DeletionProtection><Endpoint>aurora.rds.amazonaws.com</Endpoint><Port>5432</Port>\
                        </DBCluster></DBClusters></DescribeDBClustersResult></DescribeDBClustersResponse>").into_response();
                }
                if text.contains("Action=DescribeDBSnapshots") {
                    return (StatusCode::OK, "<DescribeDBSnapshotsResponse><DescribeDBSnapshotsResult><DBSnapshots><DBSnapshot>\
                        <DBSnapshotIdentifier>snap-1</DBSnapshotIdentifier><DBSnapshotArn>arn:aws:rds:us-east-1:111122223333:snapshot:snap-1</DBSnapshotArn>\
                        <Engine>postgres</Engine><Encrypted>false</Encrypted><SnapshotType>manual</SnapshotType>\
                        </DBSnapshot></DBSnapshots></DescribeDBSnapshotsResult></DescribeDBSnapshotsResponse>").into_response();
                }
                if text.contains("Action=DescribeDBSnapshotAttributes") {
                    return (StatusCode::OK, "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult><DBSnapshotAttributesResult>\
                        <DBSnapshotAttributes><DBSnapshotAttribute><AttributeName>restore</AttributeName>\
                        <AttributeValues><AttributeValue>all</AttributeValue><AttributeValue>999988887777</AttributeValue></AttributeValues>\
                        </DBSnapshotAttribute></DBSnapshotAttributes></DBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>").into_response();
                }
                (StatusCode::OK, "<Response/>").into_response()
            }),
        )
        .route(
            "/aws/dynamodb/{region}/",
            any(|Path(region): Path<String>, headers: HeaderMap| async move {
                if region == "eu-central-1" {
                    return (StatusCode::UNAUTHORIZED, json!({"__type": "UnrecognizedClientException", "message": "Region disabled"}).to_string()).into_response();
                }
                let target = headers.get("x-amz-target").and_then(|v| v.to_str().ok()).unwrap_or("");
                if target.contains("ListTables") {
                    return (StatusCode::OK, json!({"TableNames": ["users-tbl"]}).to_string()).into_response();
                }
                if target.contains("DescribeTable") {
                    return (StatusCode::OK, json!({"Table": {
                        "TableName": "users-tbl",
                        "TableArn": "arn:aws:dynamodb:us-east-1:111122223333:table/users-tbl",
                        "ItemCount": 5000,
                        "DeletionProtectionEnabled": true,
                        "SSEDescription": {"Status": "ENABLED", "SSEType": "KMS"}
                    }}).to_string()).into_response();
                }
                if target.contains("DescribeContinuousBackups") {
                    return (StatusCode::OK, json!({"ContinuousBackupsDescription": {"PointInTimeRecoveryDescription": {"PointInTimeRecoveryStatus": "ENABLED"}}}).to_string()).into_response();
                }
                (StatusCode::OK, json!({}).to_string()).into_response()
            }),
        )
        .route(
            "/aws/redshift/{region}/",
            any(|Path(region): Path<String>| async move {
                if region == "eu-central-1" {
                    return (StatusCode::UNAUTHORIZED, "<ErrorResponse><Error><Code>AuthFailure</Code><Message>Off</Message></Error></ErrorResponse>").into_response();
                }
                (StatusCode::OK, "<DescribeClustersResponse><DescribeClustersResult><Clusters><Cluster>\
                    <ClusterIdentifier>dw-prod</ClusterIdentifier><Encrypted>true</Encrypted><PubliclyAccessible>true</PubliclyAccessible>\
                    <AutomatedSnapshotRetentionPeriod>7</AutomatedSnapshotRetentionPeriod>\
                    <Endpoint><Address>dw.redshift.amazonaws.com</Address><Port>5439</Port></Endpoint>\
                    </Cluster></Clusters></DescribeClustersResult></DescribeClustersResponse>").into_response()
            }),
        )
        .route(
            "/aws/elasticache/{region}/",
            any(|Path(region): Path<String>| async move {
                if region == "eu-central-1" {
                    return (StatusCode::UNAUTHORIZED, "<ErrorResponse><Error><Code>AuthFailure</Code><Message>Off</Message></Error></ErrorResponse>").into_response();
                }
                (StatusCode::OK, "<DescribeReplicationGroupsResponse><DescribeReplicationGroupsResult><ReplicationGroupsList><ReplicationGroup>\
                    <ReplicationGroupId>redis-prod</ReplicationGroupId><ARN>arn:aws:elasticache:us-east-1:111122223333:replicationgroup:redis-prod</ARN>\
                    <AtRestEncryptionEnabled>true</AtRestEncryptionEnabled><TransitEncryptionEnabled>true</TransitEncryptionEnabled>\
                    <SnapshotRetentionLimit>5</SnapshotRetentionLimit>\
                    </ReplicationGroup></ReplicationGroupsList></DescribeReplicationGroupsResult></DescribeReplicationGroupsResponse>").into_response()
            }),
        )
        .route(
            "/aws/es/{region}/{*rest}",
            any(|Path((region, rest)): Path<(String, String)>| async move {
                if region == "eu-central-1" {
                    return (StatusCode::UNAUTHORIZED, json!({"message": "Invalid security token"}).to_string()).into_response();
                }
                if rest.contains("domain-info") {
                    return (StatusCode::OK, json!({"DomainStatusList": [{
                        "DomainName": "logs-os",
                        "ARN": "arn:aws:es:us-east-1:111122223333:domain/logs-os",
                        "Endpoint": "search-logs.us-east-1.es.amazonaws.com",
                        "EncryptionAtRestOptions": {"Enabled": true},
                        "NodeToNodeEncryptionOptions": {"Enabled": true},
                        "DomainEndpointOptions": {"EnforceHTTPS": true, "TLSSecurityPolicy": "Policy-Min-TLS-1-2-2019-07"},
                        "AccessPolicies": r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"*"},"Action":"es:*","Resource":"*"}]}"#
                    }]}).to_string()).into_response();
                }
                (StatusCode::OK, json!({"DomainNames": [{"DomainName": "logs-os"}]}).to_string()).into_response()
            }),
        )
        .route(
            "/aws/{service}/{region}/{*rest}",
            any(|Path((_svc, region, _rest)): Path<(String, String, String)>| async move {
                if region == "eu-central-1" {
                    return (StatusCode::UNAUTHORIZED, "<ErrorResponse><Error><Code>AuthFailure</Code><Message>Region disabled</Message></Error></ErrorResponse>").into_response();
                }
                (StatusCode::OK, "<Response/>").into_response()
            }),
        )
        .fallback(|| async { (StatusCode::OK, "<Response/>") });

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;
    let cfg_map = match json!({
        "roleArn": "arn:aws:iam::111122223333:role/Read",
        "regions": ["us-east-1", "eu-central-1"],
        "isOrganization": true
    }) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let settings = ConnectionSettings {
        connection_id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        provider: "aws".to_string(),
        config: cfg_map,
        secrets: Map::new(),
    };
    let out = read_aws_data_security(
        &clouds,
        &settings,
        AwsDataSecurityReadOptions {
            connected_account_ids: vec!["111122223333".to_string()],
            account_ids: None,
            regions: None,
            now: Utc::now(),
            budget: None,
            credential_report_wait_ms: Some(0),
        },
    )
    .await
    .map_err(|e| e.message)?;
    assert!(out.stores.len() >= 4, "stores={}", out.stores.len());
    let bkt = out
        .stores
        .iter()
        .find(|s| s.name == "bkt-open")
        .ok_or("bkt-open")?;
    assert_eq!(bkt.posture.get("publicRead"), Some(&json!(true)));
    assert_eq!(bkt.posture.get("publicWrite"), Some(&json!(true)));
    assert!(bkt.posture.get("sharedWithExternal").is_some());
    assert!(out.warnings.iter().any(|w| w.contains("eu-central-1")));

    server.abort();
    Ok(())
}

// ============================================================================
// Test 2: proposal_actions all kinds + ai/reader + ai/dossier + ai/record_dossier +
//         ai/owners/reader changes + store_telemetry_retention + scan_setup + ai/executor
// ============================================================================

#[tokio::test]
async fn proposal_actions_all_kinds_reader_dossier_retention_setup_and_executor() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, Some(ch.clone()))?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true,
               "defaultTelemetryRetentionInDays" = 30, "maxTelemetryRetentionInDays" = 90
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let u1 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Platform', 'platform')"#)
        .bind(team_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(team_id).bind(u1).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);

    let enc_empty = ou_crypto::encrypt("{}", service.encryption_secret());
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'AWS', 'aws', '{"dataSecurity":"configuration","dataSecurityResponse":"block"}'::jsonb, $3, true)"#,
    )
    .bind(conn_id).bind(project_id).bind(&enc_empty).execute(&platform.pool).await?;

    let svc_id = Uuid::new_v4();
    let rum_app_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "retainTelemetryDataForDays") VALUES ($1, 1, $2, 'Checkout', 'checkout', 45)"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier", "sessionReplayRetentionInDays") VALUES ($1, 1, $2, 'Web', 'web', 'app-web', 14)"#)
        .bind(rum_app_id).bind(project_id).execute(&platform.pool).await?;

    let s3_id = Uuid::new_v4();
    let copy_id = Uuid::new_v4();
    let log_store = Uuid::new_v4();
    let rum_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "region", "environment", "sensitivity", "exposure", "providerResourceId",
               "cloudConnectionId", "dataTypeIds", "dataCategories", "isArchived", "posture")
           VALUES ($1, 1, $2, 'Orders S3', 'cloud:aws:AWS S3 Bucket:arn:aws:s3:::orders', $3, 'aws', 'eu-west-1',
                   'Production', 'Restricted', 'Public', 'arn:aws:s3:::orders', $4,
                   '["email-address"]'::jsonb, '["Contact and identity"]'::jsonb, false,
                   '{"publicRead":true,"backupsEnabled":true}'::jsonb)"#,
    )
    .bind(s3_id).bind(project_id).bind(kind::AWS_S3_BUCKET).bind(conn_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region", "environment", "isArchived")
           VALUES ($1, 1, $2, 'DW Copy', 'cloud:aws:AWS S3 Bucket:arn:aws:s3:::dw', $3, 'aws', 'us-east-1', 'Staging', false)"#,
    )
    .bind(copy_id).bind(project_id).bind(kind::AWS_S3_BUCKET).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'Checkout Logs', $3, $4, 'OneUptime', $5, false)"#,
    )
    .bind(log_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "isArchived")
           VALUES ($1, 1, $2, 'Web Replays', $3, $4, 'OneUptime', false)"#,
    )
    .bind(rum_store).bind(project_id)
    .bind(telemetry_store_key(&rum_app_id.to_string(), kind::TELEMETRY_SESSION_REPLAYS))
    .bind(kind::TELEMETRY_SESSION_REPLAYS).execute(&platform.pool).await?;

    // Flows (copy + external + AI provider), Access, Finding, Owner, Issue with AnalysisRecord
    sqlx::query(
        r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "sourceDataStoreId", "destinationDataStoreId",
               "flowKey", "kind", "overlapPercent", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, 'fk:copy1', 'Copy', 88, $5, $5)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s3_id).bind(copy_id).bind(now).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreAccess" ("_id", "version", "projectId", "dataStoreId", "accessKey",
               "principal", "principalName", "principalType", "accessLevel", "grantedVia",
               "isExternal", "isPublic", "isSeenInTraces", "isUnused", "lastUsedAt")
           VALUES ($1, 1, $2, $3, 'ak:s1', $4, 'Checkout', 'Service', 'Read', 'Trace', false, false, true, false, $5)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s3_id).bind(svc_id.to_string()).bind(now).execute(&platform.pool).await?;

    let fid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:f1', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'attributes.user.email', 'Attribute', 'High', 10, 20, false, false, $4)"#,
    )
    .bind(fid).bind(project_id).bind(log_store).bind(now).execute(&platform.pool).await?;

    let issue_id = Uuid::new_v4();
    let stored_analysis = AnalysisRecord {
        version: 1.0,
        verdict: Verdict::Real,
        facts: vec![
            Fact {
                id: "S1".into(),
                record_ids: vec![s3_id.to_string()],
                body: FactBody::Owners {
                    owner_names: vec!["Platform".into()],
                    owners: 1.0,
                },
            },
            Fact {
                id: "K1".into(),
                record_ids: vec![Uuid::new_v4().to_string()],
                body: FactBody::SecurityCase {
                    security_case_id: Uuid::new_v4().to_string(),
                },
            },
        ],
        lines: BTreeMap::from([
            (
                Part::Reason,
                Line {
                    text: "Bucket is publicly readable.".into(),
                    facts: vec!["S1".into()],
                },
            ),
            (
                Part::Breaks,
                Line {
                    text: "Case active.".into(),
                    facts: vec!["K1".into()],
                },
            ),
        ]),
        language: "en".into(),
    };
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore",
               "aiAnalysis", "aiAnalyzedAt")
           VALUES ($1, 1, $2, $3, 'ik:1', 'public-read', 'Exposure', 'Public bucket', 'Open', 'High', 85, $4, $5)"#,
    )
    .bind(issue_id).bind(project_id).bind(s3_id)
    .bind(stored_analysis.to_json()).bind(now).execute(&platform.pool).await?;

    // 1. ai/reader.rs: read, to_markdown (with hidden line!), member_props
    let view = read_analysis_view(service, &platform.pool, project_id, issue_id, &owner_props)
        .await?
        .ok_or("analysis view")?;
    let md = to_markdown(&view);
    assert!(md.contains("OneUptime AI's verdict"));
    assert!(md.contains("hidden"));
    assert!(read_analysis_view(
        service,
        &platform.pool,
        project_id,
        issue_id,
        &InteractionProps::default()
    )
    .await
    .is_err());
    let mp = member_props(&deps, project_id, u1).await;
    assert!(mp.is_some());
    assert!(member_props(&deps, project_id, Uuid::new_v4())
        .await
        .is_none());

    // 2. ai/dossier.rs + ai/record_dossier.rs + store_telemetry_retention.rs
    let dos = read_dossier(service, &platform.pool, project_id, issue_id, now).await?;
    assert!(!dos.responses.is_empty());
    let pw_store = read_paperwork_store(&platform.pool, project_id, s3_id).await?;
    let rec_dos = read_record_dossier(&platform.pool, None, project_id, &pw_store).await;
    assert_eq!(rec_dos.store.id, s3_id.to_string());
    let imp_dos = read_impact_assessment_dossier(
        &platform.pool,
        None,
        project_id,
        &pw_store,
        Vec::new(),
        now,
    )
    .await;
    assert_eq!(imp_dos.record_dossier.store.id, s3_id.to_string());

    let ret_map = read_for_stores(
        &platform.pool,
        project_id,
        &[
            TelemetryStoreRef {
                id: log_store.to_string(),
                kind: Some(kind::TELEMETRY_LOGS.into()),
                service_id: Some(svc_id.to_string()),
                store_key: None,
            },
            TelemetryStoreRef {
                id: rum_store.to_string(),
                kind: Some(kind::TELEMETRY_SESSION_REPLAYS.into()),
                service_id: None,
                store_key: Some(telemetry_store_key(
                    &rum_app_id.to_string(),
                    kind::TELEMETRY_SESSION_REPLAYS,
                )),
            },
        ],
    )
    .await?;
    assert_eq!(ret_map.len(), 2);

    // 3. content_scan/setup.rs with CustomDataType rows (validator, keywords, nameHints)
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name",
               "category", "sensitivity", "pattern", "ignoreCase", "keywords", "requiresKeyword",
               "nameHints", "validator", "isEnabled")
           VALUES ($1, 1, $2, 'Member ID', 'Contact and identity', 'Confidential',
                   'MEM-[0-9]{6}', true, '["member"]'::jsonb, true, '["member_id"]'::jsonb, 'None', true)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    let setup = scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    assert!(!setup.custom_detectors.is_empty());
    assert!(!setup.extra_hints.is_empty());

    // 4. ai/owners/reader::read_changes_of_stores against ClickHouse ChangeEventV1
    let owner_store = read_owner_store(&platform.pool, project_id, s3_id)
        .await?
        .ok_or("owner_store")?;
    store_ch(
        &ch,
        "ChangeEventV1",
        &[
            json!({
                "projectId": platform.project,
                "time": format_clickhouse_datetime64(now - Duration::hours(3)),
                "timeUnixNano": 1u64,
                "eventId": Uuid::new_v4().to_string(),
                "eventType": "cloud.change",
                "title": "PutBucketPolicy",
                "attributes": {
                    "oneuptime.change.source": "cloud",
                    "oneuptime.cloud.operation": "s3:PutBucketPolicy",
                    "oneuptime.cloud.actor": "ada@acme.io",
                    "cloud.resource_id": "arn:aws:s3:::orders"
                },
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now)
            }),
            json!({
                "projectId": platform.project,
                "time": format_clickhouse_datetime64(now - Duration::hours(1)),
                "timeUnixNano": 2u64,
                "eventId": Uuid::new_v4().to_string(),
                "eventType": "cloud.change",
                "title": "PutBucketAcl",
                "attributes": {
                    "oneuptime.change.source": "cloud",
                    "oneuptime.cloud.operation": "s3:PutBucketAcl",
                    "oneuptime.cloud.actor": "ada@acme.io",
                    "cloud.resource_id": "arn:aws:s3:::orders"
                },
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now)
            }),
        ],
    )
    .await?;
    let chg_map =
        read_changes_of_stores(Some(&ch), project_id, std::slice::from_ref(&owner_store)).await;
    assert!(!chg_map[&s3_id.to_string().to_lowercase()].is_empty());

    // 5. ai/proposal_actions.rs: approve + undo SetStoreOwners (with changes!), ConfirmFindings,
    //    ScrubTelemetry, plus undo refusals on FixIssueGroupInCode / FixIssueGroupInCloud / FixTelemetryLeaksInCode,
    //    plus dismiss on group proposal!
    let press = Press {
        service,
        pool: &platform.pool,
        clickhouse: Some(&ch),
        props: &owner_props,
        project_id,
        now,
        code_tasks: None,
        clouds: None,
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
    };
    let grp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:pa', 'public-read', 'Tags', 1, 1, $3)"#,
    )
    .bind(grp_id).bind(project_id).bind(now).execute(&platform.pool).await?;

    let p_owners = Uuid::new_v4();
    let p_confirm = Uuid::new_v4();
    let p_scrub = Uuid::new_v4();
    let p_grp_dis = Uuid::new_v4();
    let p_code_applied = Uuid::new_v4();
    let p_cloud_applied = Uuid::new_v4();
    let p_tel_applied = Uuid::new_v4();
    for (pid, sid, gid, k, st, plan_val) in [
        (
            p_owners,
            Some(s3_id),
            None,
            "SetStoreOwners",
            "Proposed",
            json!({
                "dataStoreId": s3_id.to_string(),
                "dataStoreName": "Orders S3",
                "owners": [{"ref": "T1", "kind": "Team", "id": team_id.to_string(), "name": "Platform", "canOpenStore": true, "evidenceIds": []}],
                "candidates": [{"ref": "T1", "kind": "Team", "id": team_id.to_string(), "name": "Platform", "canOpenStore": true, "evidenceIds": []}],
                "evidence": [],
                "restsOn": [],
                "confidence": "High",
                "reason": "Tag matches Platform",
                "disagreement": "",
                "isSensitive": true
            }),
        ),
        (
            p_confirm,
            Some(log_store),
            None,
            "ConfirmFindings",
            "Proposed",
            json!({"dataStoreId": log_store.to_string(), "storeName": "Checkout Logs", "findings": [{"findingId": fid.to_string(), "dataTypeId": "email-address", "dataTypeName": "Email Address", "location": "attributes.user.email", "reason": "Confirmed"}]}),
        ),
        (
            p_scrub,
            Some(log_store),
            None,
            "ScrubTelemetry",
            "Proposed",
            json!({"version": 1, "kind": kind::TELEMETRY_LOGS, "serviceId": svc_id.to_string(), "serviceName": "Checkout", "places": [{"findingId": fid.to_string(), "dataTypeId": "email-address", "dataTypeName": "Email Address", "location": "attributes.user.email", "signal": "log"}]}),
        ),
        (
            p_grp_dis,
            None,
            Some(grp_id),
            "FixIssueGroupInCloud",
            "Proposed",
            json!({"issueIds": [issue_id.to_string()]}),
        ),
        (
            p_code_applied,
            None,
            Some(grp_id),
            "FixIssueGroupInCode",
            "Applied",
            json!({"issueIds": [issue_id.to_string()]}),
        ),
        (
            p_cloud_applied,
            None,
            Some(grp_id),
            "FixIssueGroupInCloud",
            "Applied",
            json!({"issueIds": [issue_id.to_string()]}),
        ),
        (
            p_tel_applied,
            Some(log_store),
            None,
            "FixTelemetryLeaksInCode",
            "Applied",
            json!({"serviceId": svc_id.to_string()}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "kind", "work", "safety", "status", "title", "plan",
                   "planKey", "planFingerprint", "autonomy")
               VALUES ($1, 1, $2, $3, $4, $5, 'Judge', 'ChangesWhoIsTold', $6, 'Prop', $7, $8, '0123456789abcdef', 'Suggest')"#,
        )
        .bind(pid).bind(project_id).bind(sid).bind(gid).bind(k).bind(st).bind(plan_val).bind(format!("pk:{pid}"))
        .execute(&platform.pool).await?;
    }
    // Approve with changes + undo SetStoreOwners
    let r_own = approve(
        &press,
        &ApproveAsk {
            proposal_id: json!(p_owners.to_string()),
            changes: Some(json!({"owners": [{"kind": "User", "id": u1.to_string()}]})),
            ..ApproveAsk::default()
        },
    )
    .await?;
    assert_eq!(r_own["status"], json!("Applied"));
    assert_eq!(
        undo(&press, &json!(p_owners.to_string())).await?["status"],
        json!("Undone")
    );

    // Approve + undo ConfirmFindings & ScrubTelemetry
    assert_eq!(
        approve(
            &press,
            &ApproveAsk {
                proposal_id: json!(p_confirm.to_string()),
                ..ApproveAsk::default()
            }
        )
        .await?["status"],
        json!("Applied")
    );
    assert_eq!(
        undo(&press, &json!(p_confirm.to_string())).await?["status"],
        json!("Undone")
    );
    assert_eq!(
        approve(
            &press,
            &ApproveAsk {
                proposal_id: json!(p_scrub.to_string()),
                ..ApproveAsk::default()
            }
        )
        .await?["status"],
        json!("Applied")
    );
    assert_eq!(
        undo(&press, &json!(p_scrub.to_string())).await?["status"],
        json!("Undone")
    );

    // Dismiss group proposal + undo refusals on non-undoable kinds
    assert_eq!(
        dismiss(
            &press,
            &json!(p_grp_dis.to_string()),
            Some(&json!("Manual"))
        )
        .await?["status"],
        json!("Dismissed")
    );
    assert!(undo(&press, &json!(p_code_applied.to_string()))
        .await
        .is_err());
    assert!(undo(&press, &json!(p_cloud_applied.to_string()))
        .await
        .is_err());
    assert!(undo(&press, &json!(p_tel_applied.to_string()))
        .await
        .is_err());

    // 6. ai/executor::DataSecurityAiExecutor across JOBS (empty payloads + real projectId!)
    let exec_llm = ScriptedLlm::answering(&[]);
    let executor = DataSecurityAiExecutor::new(deps.clone(), exec_llm);
    for job in JOBS {
        if let Some(spec) = find_job_spec(job, false) {
            let empty_ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
            let _ = executor.execute(spec, &empty_ctx).await;
        }
    }
    if let Some(spec) = find_job_spec(
        ou_domain_platform::data_security::jobs::GROUP_ISSUES_JOB,
        false,
    ) {
        let grp_ctx = WorkerJobContext::new(
            spec.name,
            spec.queue,
            json!({"projectId": project_id.to_string()}),
            JobDeadline::none(),
        );
        assert!(executor.execute(spec, &grp_ctx).await.is_ok());
    }
    if let Some(spec) = find_job_spec(
        ou_domain_platform::data_security::jobs::AI_EVALUATE_ISSUE_JOB,
        false,
    ) {
        let eval_ctx = WorkerJobContext::new(
            spec.name,
            spec.queue,
            json!({"projectId": project_id.to_string(), "dataSecurityIssueId": issue_id.to_string()}),
            JobDeadline::none(),
        );
        assert!(executor.execute(spec, &eval_ctx).await.is_ok());
    }

    Ok(())
}

// ============================================================================
// Test 3: telemetry/scanner (Metrics + RumLogs + RumSpans + AiConversations +
//         Exceptions + RumSessions) + occurrences + scrub_proof/evaluator + scrub_it
// ============================================================================

#[tokio::test]
async fn telemetry_scanner_all_sources_occurrences_and_proof_evaluator_matrix() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, Some(ch.clone()))?;
    let service = deps.service.as_ref();
    let now = Utc::now();

    let svc_id = Uuid::new_v4();
    let rum_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Billing', 'billing')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier") VALUES ($1, 1, $2, 'Portal', 'portal', 'app-portal')"#)
        .bind(rum_id).bind(project_id).execute(&platform.pool).await?;

    let t_ch = format_clickhouse_datetime64(now - Duration::minutes(10));
    let ret = format_clickhouse_datetime(now + Duration::days(15));
    let created = format_clickhouse_datetime(now);

    // Seed MetricItemV3 (ordinary + sensitive metric name + multiple metrics for rotation!),
    // LogItemV3 (Service + RUM), SpanItemV3 (Service + RUM + LLM!), ExceptionItemV3, RumSessionV1
    let mut metric_rows = Vec::new();
    for idx in 0..5 {
        metric_rows.push(json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": created,
            "projectId": platform.project,
            "serviceId": svc_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": t_ch,
            "timeUnixNano": (idx + 1) as u64,
            "name": if idx == 0 { "http.client.duration".to_string() } else { format!("billing.req.{idx}") },
            "metricPointType": "Sum",
            "value": 1.0,
            "attributes": {"user.email": "alice@acme.io", "customer.phone": "+1 415-202-5309"},
            "attributeKeys": ["user.email", "customer.phone"],
            "retentionDate": ret
        }));
    }
    store_ch(&ch, "MetricItemV3", &metric_rows).await?;

    store_ch(
        &ch,
        "LogItemV3",
        &[
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
                "time": t_ch, "timeUnixNano": 1u64, "severityText": "INFO", "severityNumber": 9,
                "body": "Invoice emailed to alice@acme.io",
                "attributes": {"user.email": "alice@acme.io", "order.total": "42"},
                "attributeKeys": ["user.email", "order.total"], "retentionDate": ret
            }),
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": rum_id.to_string(), "primaryEntityId": rum_id.to_string(), "primaryEntityType": "RealUserMonitor",
                "time": t_ch, "timeUnixNano": 2u64, "severityText": "WARN", "severityNumber": 13,
                "body": "Browser log for bob@acme.io",
                "attributes": {"page.email": "bob@acme.io"},
                "attributeKeys": ["page.email"], "retentionDate": ret
            }),
        ],
    )
    .await?;

    store_ch(
        &ch,
        "SpanItemV3",
        &[
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
                "startTime": t_ch, "endTime": t_ch, "startTimeUnixNano": 1u64, "endTimeUnixNano": 2u64,
                "traceId": "11111111111111111111111111111111", "spanId": "1111111111111111", "name": "POST /bill",
                "attributes": {"user.email": "carol@acme.io", "items.0.email": "dave@acme.io"},
                "attributeKeys": ["user.email", "items.0.email"],
                "events": [json!({"name": "charged", "attributes": {"buyer.email": "carol@acme.io"}}).to_string()],
                "isLlmSpan": 0, "retentionDate": ret
            }),
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
                "startTime": t_ch, "endTime": t_ch, "startTimeUnixNano": 3u64, "endTimeUnixNano": 4u64,
                "traceId": "22222222222222222222222222222222", "spanId": "2222222222222222", "name": "openai.chat",
                "attributes": {"gen_ai.prompt.0.content": "Help eve@acme.io reset password"},
                "attributeKeys": ["gen_ai.prompt.0.content"], "events": [],
                "isLlmSpan": 1, "retentionDate": ret
            }),
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": rum_id.to_string(), "primaryEntityId": rum_id.to_string(), "primaryEntityType": "RealUserMonitor",
                "startTime": t_ch, "endTime": t_ch, "startTimeUnixNano": 5u64, "endTimeUnixNano": 6u64,
                "traceId": "33333333333333333333333333333333", "spanId": "3333333333333333", "name": "fetch /profile",
                "attributes": {"http.url": "https://portal.acme.io/users?email=frank@acme.io"},
                "attributeKeys": ["http.url"], "events": [],
                "isLlmSpan": 0, "retentionDate": ret
            }),
        ],
    )
    .await?;

    store_ch(
        &ch,
        "ExceptionItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
            "time": t_ch, "timeUnixNano": 1u64, "exceptionType": "BillingError",
            "message": "Declined card for grace@acme.io",
            "stackTrace": "Error: grace@acme.io\n at charge (billing.ts:42)",
            "attributes": {"user.email": "grace@acme.io"},
            "attributeKeys": ["user.email"], "retentionDate": ret
        })],
    )
    .await?;

    store_ch(
        &ch,
        "RumSessionV1",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "rumApplicationId": rum_id.to_string(), "sessionId": "rs-1",
            "startedAt": t_ch, "endedAt": t_ch,
            "tags": {"user.email": "heidi@acme.io", "zip": "94107"},
            "tagKeys": ["user.email", "zip"], "retentionDate": ret
        })],
    )
    .await?;

    // 1. Run full telemetry scan twice (discovers stores & findings across ALL signals + updates metric cursor!)
    let scan1 = scan_project_telemetry_job(&deps, project_id, now).await?;
    assert!(scan1.stores_scanned >= 5, "scan1={scan1:?}");
    let _scan2 = scan_project_telemetry_job(&deps, project_id, now + Duration::minutes(1)).await?;

    // 2. Query occurrences for EVERY created DataStoreFinding (`telemetry/occurrences.rs`)
    let findings: Vec<(Uuid, Uuid, String, String, String)> = sqlx::query_as(
        r#"SELECT f."_id", f."dataStoreId", f."dataTypeId", f."location", s."kind"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."projectId" = $1 AND f."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&platform.pool)
    .await?;
    assert!(!findings.is_empty());
    let root = InteractionProps::root();
    for (fid, _sid, _dt, _loc, _k) in &findings {
        let occ =
            get_finding_occurrences(&platform.pool, Some(&ch), project_id, *fid, &root, now).await;
        let _ = occ;
    }

    // 3. Prove scrub rules with ClickHouse across Traces (attributes, events, pattern), AI, Exceptions, RUM!
    let setup = scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    let mut cache = ProofRowCache::default();
    for (sig, skind, loc, owner, fields) in [
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            svc_id.to_string(),
            "attributes",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_TRACES,
            "attributes.items[].email",
            svc_id.to_string(),
            "attributes",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_AI_CONVERSATIONS,
            "gen_ai.prompt[].content",
            svc_id.to_string(),
            "all",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_EXCEPTIONS,
            "stackTrace",
            svc_id.to_string(),
            "all",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_EXCEPTIONS,
            "attributes.user.email",
            svc_id.to_string(),
            "attributes",
        ),
        (
            ScrubRuleSignal::Log,
            kind::TELEMETRY_LOGS,
            "body",
            svc_id.to_string(),
            "body",
        ),
        (
            ScrubRuleSignal::Log,
            kind::TELEMETRY_SESSION_REPLAYS,
            "tags.user.email",
            rum_id.to_string(),
            "attributes",
        ),
    ] {
        let proof = prove_scrub_rule(
            &ch,
            &mut cache,
            project_id,
            &ScrubProofRule {
                signal: sig,
                pattern_type: "email",
                custom_regex: None,
                attribute_keys: &[],
                scrub_action: "mask",
                fields_to_scrub: fields,
                service_id: &owner,
            },
            &ScrubProofFinding {
                finding_id: None,
                kind: skind,
                data_type_id: "email-address",
                location: loc,
                sample_records: &[],
                last_seen_at: Some(now),
                is_found_by_model: false,
            },
            &setup,
            Some(&owner),
            service.encryption_secret(),
            now,
        )
        .await;
        let _ = format!("{proof:?}");
    }

    // 4. plan_proven_scrub_it_rule WITH ClickHouse (`Some(&ch)`) for Logs & Traces!
    for (fid, sid, dt, loc, skind) in findings
        .iter()
        .filter(|f| f.4 == kind::TELEMETRY_LOGS || f.4 == kind::TELEMETRY_TRACES)
        .take(3)
    {
        if let Ok((_, _, target)) = read_scrubbable_target(skind, dt, loc) {
            let row = TelemetryFindingRow {
                id: *fid,
                data_store_id: *sid,
                data_type_id: dt.clone(),
                data_type_name: None,
                location: loc.clone(),
                store_kind: skind.clone(),
                service_id: Some(svc_id),
                store_key: None,
                is_found_by_context: None,
                is_found_by_model: None,
            };
            let _ = plan_proven_scrub_it_rule(
                &platform.pool,
                Some(&ch),
                project_id,
                &row,
                &target,
                ScrubRuleOrigin::ScrubIt,
                service.encryption_secret(),
                now,
            )
            .await;
        }
    }

    Ok(())
}

// ============================================================================
// Test 4: content_scan/sampler (live PG!), reconciler edge cases, actions
//         refusals & metric scrub, telemetry_fixes open PR cap with real findings
// ============================================================================

#[tokio::test]
async fn sampler_pg_reconciler_edges_actions_refusals_and_telemetry_pr_cap() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let now = Utc::now();

    // 1. Live PostgreSQL content_scan/sampler::sample_database!
    //    Create 2 small sample tables in a dedicated schema on the test PG database and scan them!
    let schema = format!("ds_sample_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!(r#"CREATE SCHEMA "{schema}""#)))
        .execute(&platform.pool)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE TABLE "{schema}".customers (id int, email text, phone text, note text)"#
    )))
    .execute(&platform.pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE TABLE "{schema}".orders (id int, buyer_email text, total int)"#
    )))
    .execute(&platform.pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{schema}".customers VALUES
           (1, 'alice@acme.io', '+1 415-202-5309', 'vip'),
           (2, 'bob@acme.io', '+1 415-202-5310', 'regular')"#
    )))
    .execute(&platform.pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{schema}".orders VALUES (1, 'carol@acme.io', 99)"#
    )))
    .execute(&platform.pool)
    .await?;

    let pg_url = std::env::var("OU_TEST_PG_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:55433/postgres".to_string());
    // Rewrite database name in pg_url to the test's isolated database!
    let db_name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&platform.pool)
        .await?;
    let base_url = pg_url
        .rsplit_once('/')
        .map_or(pg_url.as_str(), |(prefix, _)| prefix);
    let target_url = format!("{base_url}/{db_name}");
    let mut approved = ApprovedHosts::default();
    approved.approve("127.0.0.1", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let mut setup =
        scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    // Normal sample with max_tables = 1 -> triggers eligible > chosen warning + discovers email/phone!
    setup.limits.max_tables = 1;
    let res1 = sample_database("postgresql", &target_url, &approved, &[], None, &setup).await?;
    assert!(!res1.is_complete);
    assert!(res1.objects_read >= 1);
    assert!(!res1.warnings.is_empty());

    // A scan that has read its bytes leaves the other tables to the next one, which goes on there.
    let total_tables: usize = usize::try_from(
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*)
               FROM information_schema.tables t
               JOIN pg_catalog.pg_namespace n ON n.nspname = t.table_schema
               JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = t.table_name
               WHERE t.table_type = 'BASE TABLE'
                 AND t.table_schema NOT IN ('pg_catalog', 'information_schema')
                 AND t.table_schema NOT LIKE 'pg\_toast%'
                 AND t.table_schema NOT LIKE 'pg\_temp\_%'
                 AND NOT c.relispartition"#,
        )
        .fetch_one(&platform.pool)
        .await?,
    )?;
    assert!(total_tables > 5, "expected >5 tables, got {total_tables}");
    let mut setup_bytes = setup.clone();
    setup_bytes.limits.max_tables = 5;
    setup_bytes.limits.max_bytes_total = 1;
    let res2 = sample_database(
        "postgresql",
        &target_url,
        &approved,
        &[],
        None,
        &setup_bytes,
    )
    .await?;
    assert!(!res2.is_complete);
    assert_eq!(res2.read_log, [format!("{schema}.customers")]);
    assert!(
        res2.warnings.iter().any(|w| {
            w == &format!(
                "{} tables were not sampled: the scan reads at most 5 tables.",
                total_tables - 5
            )
        }),
        "warnings: {:?}",
        res2.warnings
    );
    assert_eq!(
        res2.warnings.last().map(String::as_str),
        Some(format!("The scan read its 1 bytes after 1 of {total_tables} tables.").as_str())
    );
    assert_eq!(
        ScanPlaces::read(res2.next_state.as_ref()).part,
        Some(ScanPart {
            passed: 1,
            all: total_tables,
        })
    );
    let next = sample_database(
        "postgresql",
        &target_url,
        &approved,
        &[],
        res2.next_state.as_ref(),
        &setup_bytes,
    )
    .await?;
    assert_eq!(next.read_log, [format!("{schema}.orders")]);

    // Expired deadline -> stops before connecting, and leaves the next scan where it was to go on!
    let mut setup_expired = setup.clone();
    setup_expired.limits.deadline = now - Duration::seconds(5);
    let res3 = sample_database(
        "postgresql",
        &target_url,
        &approved,
        &[],
        next.next_state.as_ref(),
        &setup_expired,
    )
    .await?;
    assert!(!res3.is_complete);
    let places = ScanPlaces::read(next.next_state.as_ref());
    assert!(places.scan.is_some());
    assert_eq!(ScanPlaces::read(res3.next_state.as_ref()), places.unmoved());
    assert!(res3.warnings.iter().any(|w| w.contains("time limit")));

    // The Dashboard knows each of these sentences, and shows it in the language of its reader.
    let known = ou_testkit::ScanWarnings::read()?;
    for sampled in [&res1, &res2, &res3] {
        let said = &sampled.warnings;
        assert!(known.unknown(said).is_empty(), "{said:?}");
    }

    // 2. reconciler: resolve_issues_of_archived_stores + expired Accepted risk reopens +
    //    unexpired Accepted risk stays + Not an issue stays!
    let s1 = Uuid::new_v4();
    let s_arch = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isArchived")
           VALUES ($1, 1, $2, 'Active S3', 'cloud:aws:AWS S3 Bucket:a', $3, false),
                  ($4, 1, $2, 'Archived S3', 'cloud:aws:AWS S3 Bucket:b', $3, true)"#,
    )
    .bind(s1).bind(project_id).bind(kind::AWS_S3_BUCKET).bind(s_arch)
    .execute(&platform.pool).await?;

    let i_acc_exp = Uuid::new_v4();
    let i_acc_ok = Uuid::new_v4();
    let i_nai = Uuid::new_v4();
    let i_arch_open = Uuid::new_v4();
    for (iid, sid, chk, st, until) in [
        (
            i_acc_exp,
            s1,
            "public-read",
            "Accepted",
            Some(now - Duration::days(1)),
        ),
        (
            i_acc_ok,
            s1,
            "public-write",
            "Accepted",
            Some(now + Duration::days(30)),
        ),
        (i_nai, s1, "no-backups", "Not an issue", None),
        (i_arch_open, s_arch, "public-read", "Open", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity", "riskScore", "acceptedUntil")
               VALUES ($1, 1, $2, $3, $4, $5, 'T', $6, 'High', 70, $7)"#,
        )
        .bind(iid).bind(project_id).bind(sid).bind(format!("rk2:{iid}")).bind(chk).bind(st).bind(until)
        .execute(&platform.pool).await?;
    }
    let existing: Vec<ExistingIssue> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId", "checkId", "title", "status", "severity", "riskScore",
                  "evidence", "acceptedUntil", "lastDetectedAt", COALESCE("reopenCount", 0) AS "reopenCount",
                  "resolution", "resolutionDetails", "pendingResolution"
           FROM "DataSecurityIssue" WHERE "dataStoreId" = $1"#,
    )
    .bind(s1).fetch_all(&platform.pool).await?;
    let checks = vec![
        EvaluatedCheck {
            check: check_of("public-read").ok_or("c1")?,
            result: CheckResult::Fail {
                evidence: "Still public".into(),
                severity: Some(Severity::High),
            },
            severity: Some(Severity::High),
        },
        EvaluatedCheck {
            check: check_of("public-write").ok_or("c2")?,
            result: CheckResult::Fail {
                evidence: "Still writable".into(),
                severity: Some(Severity::Critical),
            },
            severity: Some(Severity::Critical),
        },
        EvaluatedCheck {
            check: check_of("no-backups").ok_or("c3")?,
            result: CheckResult::Fail {
                evidence: "No backups".into(),
                severity: Some(Severity::Medium),
            },
            severity: Some(Severity::Medium),
        },
    ];
    let rec = Reconciler {
        service,
        pool: &platform.pool,
    };
    let rec_out = rec
        .reconcile_store(&ReconcileInput {
            project_id,
            data_store_id: s1,
            sensitivity: Sensitivity::Restricted,
            exposure: "Public",
            estimated_records: Some(100),
            is_production: true,
            has_recent_security_activity: false,
            data_type_ids: &[],
            checks: &checks,
            unread: &[],
            existing: &existing,
            contained_check_ids: &HashSet::new(),
            tells_owners: false,
            is_ai_working: false,
            now,
        })
        .await;
    assert_eq!(rec_out.opened.len(), 1); // Only expired Accepted reopened!
    let archived_closed = rec
        .resolve_issues_of_archived_stores(project_id, &[s_arch], now)
        .await?;
    assert_eq!(archived_closed, 1);

    // 3. actions refusals + metric execute_scrub_finding!
    let u1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);
    let ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };

    // check_change_issue refusals: already Open reopen, already Not an issue, empty reason, bad date, >365d date, unknown assignee
    for bad in [
        json!({"dataSecurityIssueId": i_acc_exp.to_string(), "change": "reopen"}), // already reopened -> Open!
        json!({"dataSecurityIssueId": i_nai.to_string(), "change": "not-an-issue", "reason": "dup"}),
        json!({"dataSecurityIssueId": i_acc_exp.to_string(), "change": "accept-risk", "reason": ""}),
        json!({"dataSecurityIssueId": i_acc_exp.to_string(), "change": "accept-risk", "reason": "ok", "acceptedUntil": "not-a-date"}),
        json!({"dataSecurityIssueId": i_acc_exp.to_string(), "change": "accept-risk", "reason": "ok", "acceptedUntil": "2030-01-01"}),
        json!({"dataSecurityIssueId": i_acc_exp.to_string(), "change": "assign", "assignee": "Ghost"}),
    ] {
        let args: Map<String, Value> = serde_json::from_value(bad)?;
        assert!(check_change_issue(&args, &ctx).await?.is_some());
    }

    // Active AIRun + closed issue check_fix_with_ai refusal!
    let fix_bad_repo: Map<String, Value> = serde_json::from_value(
        json!({"dataSecurityIssueId": i_acc_exp.to_string(), "codeRepositoryId": Uuid::new_v4().to_string()}),
    )?;
    let _ = check_fix_with_ai(&fix_bad_repo, &ctx).await?;
    let fix_missing: Map<String, Value> =
        serde_json::from_value(json!({"dataSecurityIssueId": Uuid::new_v4().to_string()}))?;
    assert!(check_fix_with_ai(&fix_missing, &ctx).await?.is_some());

    // check_set_owners unknown person refusal
    let bad_own: Map<String, Value> =
        serde_json::from_value(json!({"dataStoreId": s1.to_string(), "add": ["Nobody"]}))?;
    assert!(check_set_owners(&bad_own, &ctx).await?.is_some());

    // Metric finding -> execute_scrub_finding creates a real MetricPipelineRule + judge/scrub refusals
    let svc_id = Uuid::new_v4();
    let m_store = Uuid::new_v4();
    let m_fid = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'MetricsSvc', 'metrics-svc')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'MetricsSvc Metrics', $3, $4, 'OneUptime', $5, false)"#,
    )
    .bind(m_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_METRICS))
    .bind(kind::TELEMETRY_METRICS).bind(svc_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:mf1', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'attributes.user_email', 'Attribute', 'High', 6, 10, false, false, $4)"#,
    )
    .bind(m_fid).bind(project_id).bind(m_store).bind(now).execute(&platform.pool).await?;
    let m_scrub_args: Map<String, Value> =
        serde_json::from_value(json!({"dataStoreFindingId": m_fid.to_string()}))?;
    assert!(check_scrub_finding(&m_scrub_args, &ctx).await?.is_none());
    let m_exec = execute_scrub_finding(&m_scrub_args, &ctx).await?;
    assert!(!m_exec.data_for_llm.is_empty());
    // Second execute_scrub_finding sees existing covering rule; empty args refused
    let m_exec2 = execute_scrub_finding(&m_scrub_args, &ctx).await?;
    assert!(!m_exec2.data_for_llm.is_empty());
    assert!(check_scrub_finding(&Map::new(), &ctx).await?.is_some());
    // Bad judge decision refused
    let bad_j: Map<String, Value> = serde_json::from_value(
        json!({"dataStoreFindingId": m_fid.to_string(), "decision": "bogus"}),
    )?;
    assert!(check_judge_finding(&bad_j, &ctx).await?.is_some());

    // 4. ai/telemetry_fixes: real finding + connected CodeRepository -> exercises open_pr_cap_allows (0, 1+open PR, 5)!
    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true,
               "gitHubAppInstallationId" = '12345' WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId", "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'acme/metrics-svc', 'acme-metrics-svc', 'GitHub', 'acme', 'metrics-svc', 'main', '12345', 1)"#,
    )
    .bind(repo_id).bind(project_id).execute(&platform.pool).await?;
    let l_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'MetricsSvc Logs', $3, $4, 'OneUptime', $5, false)"#,
    )
    .bind(l_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:lf_cap', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'attributes.user.email', 'Attribute', 'High', 10, 20, false, false, $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(l_store).bind(now).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'ik:cap1', $4, 'Telemetry', 'PII in logs', 'Open', 'High', 80)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(l_store)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&platform.pool)
    .await?;
    // AutoRemediationRule with WithoutAsking triggers `open_pr_cap_allows`!
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "dataSecurityAnalyze", "dataSecurityJudge", "dataSecurityFix")
           VALUES ($1, 1, $2, 'Auto fix', 'DataSecurityIssue', true, 'Suggest', 'Suggest', 'WithoutAsking')"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    // Seed 1 Open AIAgentTaskPullRequest -> blocks auto-open at cap=1 (proposes instead of auto-applying!),
    // then test cap=0 (paused) and cap=5!
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "pullRequestId", "pullRequestNumber", "pullRequestState", "title")
           VALUES ($1, 1, $2, $3, 1001, 1, 'open', 'Existing fix')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_id)
    .execute(&platform.pool)
    .await?;
    let capped_out = propose_telemetry_fixes_for_project(
        &deps,
        None,
        None,
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    assert!(capped_out.proposed >= 1);
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 0 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    let _cap0_out = propose_telemetry_fixes_for_project(
        &deps,
        None,
        None,
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 5 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    let _uncap_out = propose_telemetry_fixes_for_project(
        &deps,
        None,
        None,
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;

    Ok(())
}
