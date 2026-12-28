//! The command and the Terraform of each check's fix, by the store's kind, its provider or
//! `default` (the `cli` and `terraform` of the remediations of Node's
//! `Types/DataSecurity/DataSecurityCheckCatalog.ts` at `9d77202ce4e`, generated from it): what
//! Fix with AI's request says of the fix beside its steps ([`super::check_texts`]).

/// One remediation's command and Terraform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckCommands {
    /// The check's id.
    pub id: &'static str,
    /// The remediation's key: a kind, a provider or `default`.
    pub key: &'static str,
    /// `cli`: the command that fixes it, with `{name}` and `{region}` to fill.
    pub cli: Option<&'static str>,
    /// `terraform`: the Terraform that fixes it, with `{name}` and `{region}` to fill.
    pub terraform: Option<&'static str>,
}

/// Every remediation with a command or Terraform, in the catalog's order.
pub const CHECK_COMMANDS: &[CheckCommands] = &[
    CheckCommands {
        id: "public-read",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-public-access-block --bucket {name} --public-access-block-configuration BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true"#,
        ),
        terraform: Some(
            r#"resource "aws_s3_bucket_public_access_block" "{name}" {
  bucket                  = "{name}"
  block_public_acls       = true
  ignore_public_acls      = true
  block_public_policy     = true
  restrict_public_buckets = true
}"#,
        ),
    },
    CheckCommands {
        id: "public-read",
        key: "Azure Storage Account",
        cli: Some(r#"az storage account update --name {name} --allow-blob-public-access false"#),
        terraform: Some(
            r#"resource "azurerm_storage_account" "{name}" {
  # ...
  allow_nested_items_to_be_public = false
}"#,
        ),
    },
    CheckCommands {
        id: "public-read",
        key: "Google Cloud Storage Bucket",
        cli: Some(r#"gcloud storage buckets update gs://{name} --public-access-prevention"#),
        terraform: Some(
            r#"resource "google_storage_bucket" "{name}" {
  # ...
  public_access_prevention = "enforced"
}"#,
        ),
    },
    CheckCommands {
        id: "public-read",
        key: "Google BigQuery Dataset",
        cli: Some(
            r#"bq show --format=prettyjson {name} > dataset.json  # remove the allUsers / allAuthenticatedUsers entries, then: bq update --source dataset.json {name}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "public-write",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-public-access-block --bucket {name} --public-access-block-configuration BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "public-access-not-blocked",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-public-access-block --bucket {name} --public-access-block-configuration BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true"#,
        ),
        terraform: Some(
            r#"resource "aws_s3_bucket_public_access_block" "{name}" {
  bucket                  = "{name}"
  block_public_acls       = true
  ignore_public_acls      = true
  block_public_policy     = true
  restrict_public_buckets = true
}"#,
        ),
    },
    CheckCommands {
        id: "internet-reachable",
        key: "AWS RDS Instance",
        cli: Some(
            r#"aws rds modify-db-instance --db-instance-identifier {name} --no-publicly-accessible --apply-immediately --region {region}"#,
        ),
        terraform: Some(
            r#"resource "aws_db_instance" "{name}" {
  # ...
  publicly_accessible = false
}"#,
        ),
    },
    CheckCommands {
        id: "internet-reachable",
        key: "AWS Redshift Cluster",
        cli: Some(
            r#"aws redshift modify-cluster --cluster-identifier {name} --no-publicly-accessible --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "internet-reachable",
        key: "Azure SQL Database",
        cli: Some(
            r#"az sql server update --name {name} --resource-group <group> --enable-public-network false"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "internet-reachable",
        key: "Google Cloud SQL Instance",
        cli: Some(r#"gcloud sql instances patch {name} --no-assign-ip"#),
        terraform: None,
    },
    CheckCommands {
        id: "open-to-all-addresses",
        key: "Azure SQL Database",
        cli: Some(
            r#"az sql server firewall-rule delete --server {name} --resource-group <group> --name <rule>"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "open-to-all-addresses",
        key: "Google Cloud SQL Instance",
        cli: Some(r#"gcloud sql instances patch {name} --authorized-networks=<your-cidr>"#),
        terraform: None,
    },
    CheckCommands {
        id: "snapshot-public",
        key: "aws",
        cli: Some(
            r#"aws rds modify-db-snapshot-attribute --db-snapshot-identifier <snapshot> --attribute-name restore --values-to-remove all --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "snapshot-shared-externally",
        key: "aws",
        cli: Some(
            r#"aws rds modify-db-snapshot-attribute --db-snapshot-identifier <snapshot> --attribute-name restore --values-to-remove <account-id> --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "not-encrypted-at-rest",
        key: "AWS RDS Instance",
        cli: Some(
            r#"aws rds copy-db-snapshot --source-db-snapshot-identifier <snapshot> --target-db-snapshot-identifier <snapshot>-encrypted --kms-key-id alias/aws/rds --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "not-encrypted-at-rest",
        key: "AWS Redshift Cluster",
        cli: Some(
            r#"aws redshift modify-cluster --cluster-identifier {name} --encrypted --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "no-customer-managed-key",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-bucket-encryption --bucket {name} --server-side-encryption-configuration '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"aws:kms","KMSMasterKeyID":"<key-arn>"},"BucketKeyEnabled":true}]}'"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "encryption-in-transit-not-enforced",
        key: "AWS S3 Bucket",
        cli: None,
        terraform: Some(
            r#"data "aws_iam_policy_document" "{name}_tls" {
  statement {
    effect    = "Deny"
    actions   = ["s3:*"]
    resources = ["arn:aws:s3:::{name}", "arn:aws:s3:::{name}/*"]
    principals {
      type        = "*"
      identifiers = ["*"]
    }
    condition {
      test     = "Bool"
      variable = "aws:SecureTransport"
      values   = ["false"]
    }
  }
}"#,
        ),
    },
    CheckCommands {
        id: "encryption-in-transit-not-enforced",
        key: "Azure Storage Account",
        cli: Some(r#"az storage account update --name {name} --https-only true"#),
        terraform: None,
    },
    CheckCommands {
        id: "encryption-in-transit-not-enforced",
        key: "Google Cloud SQL Instance",
        cli: Some(r#"gcloud sql instances patch {name} --ssl-mode=ENCRYPTED_ONLY"#),
        terraform: None,
    },
    CheckCommands {
        id: "weak-tls",
        key: "Azure Storage Account",
        cli: Some(r#"az storage account update --name {name} --min-tls-version TLS1_2"#),
        terraform: None,
    },
    CheckCommands {
        id: "no-backups",
        key: "AWS RDS Instance",
        cli: Some(
            r#"aws rds modify-db-instance --db-instance-identifier {name} --backup-retention-period 7 --apply-immediately --region {region}"#,
        ),
        terraform: Some(
            r#"resource "aws_db_instance" "{name}" {
  # ...
  backup_retention_period = 7
}"#,
        ),
    },
    CheckCommands {
        id: "no-point-in-time-recovery",
        key: "AWS DynamoDB Table",
        cli: Some(
            r#"aws dynamodb update-continuous-backups --table-name {name} --point-in-time-recovery-specification PointInTimeRecoveryEnabled=true --region {region}"#,
        ),
        terraform: Some(
            r#"resource "aws_dynamodb_table" "{name}" {
  # ...
  point_in_time_recovery {
    enabled = true
  }
}"#,
        ),
    },
    CheckCommands {
        id: "deletion-protection-off",
        key: "AWS RDS Instance",
        cli: Some(
            r#"aws rds modify-db-instance --db-instance-identifier {name} --deletion-protection --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "deletion-protection-off",
        key: "AWS DynamoDB Table",
        cli: Some(
            r#"aws dynamodb update-table --table-name {name} --deletion-protection-enabled --region {region}"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "deleted-data-not-recoverable",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-bucket-versioning --bucket {name} --versioning-configuration Status=Enabled"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "deleted-data-not-recoverable",
        key: "Azure Storage Account",
        cli: Some(
            r#"az storage account blob-service-properties update --account-name {name} --enable-delete-retention true --delete-retention-days 14"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "deleted-data-not-recoverable",
        key: "Google Cloud Storage Bucket",
        cli: Some(r#"gcloud storage buckets update gs://{name} --versioning"#),
        terraform: None,
    },
    CheckCommands {
        id: "access-not-logged",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-bucket-logging --bucket {name} --bucket-logging-status '{"LoggingEnabled":{"TargetBucket":"<log-bucket>","TargetPrefix":"{name}/"}}'"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "shared-key-access",
        key: "Azure Storage Account",
        cli: Some(r#"az storage account update --name {name} --allow-shared-key-access false"#),
        terraform: None,
    },
    CheckCommands {
        id: "object-acls-enabled",
        key: "AWS S3 Bucket",
        cli: Some(
            r#"aws s3api put-bucket-ownership-controls --bucket {name} --ownership-controls 'Rules=[{ObjectOwnership=BucketOwnerEnforced}]'"#,
        ),
        terraform: None,
    },
    CheckCommands {
        id: "object-acls-enabled",
        key: "Google Cloud Storage Bucket",
        cli: Some(r#"gcloud storage buckets update gs://{name} --uniform-bucket-level-access"#),
        terraform: None,
    },
    CheckCommands {
        id: "unused-access",
        key: "aws",
        cli: Some(r#"aws iam get-role --role-name ROLE_NAME --query Role.RoleLastUsed"#),
        terraform: None,
    },
];

/// The command and Terraform of the remediation `key` of check `id`, if it has either.
pub fn check_commands(id: &str, key: &str) -> Option<&'static CheckCommands> {
    CHECK_COMMANDS
        .iter()
        .find(|commands| commands.id == id && commands.key == key)
}
