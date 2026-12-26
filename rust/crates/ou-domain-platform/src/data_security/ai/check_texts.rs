//! What each check says to OneUptime AI about a failure: why it matters, how to fix it on a
//! store of its kind, and what it looks for (the `whyItMatters`, `remediation` and `description`
//! of Node's `Types/DataSecurity/DataSecurityCheckCatalog.ts` at `9d77202ce4e`, generated from
//! it).

/// One check's words: why a failure matters, and its fix's steps by kind, provider or `default`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckTexts {
    /// The check's id.
    pub id: &'static str,
    /// `whyItMatters`.
    pub why_it_matters: &'static str,
    /// `remediation`: each key - a kind, a provider or `default` - with its steps.
    pub remediation: &'static [(&'static str, &'static [&'static str])],
}

/// Every check's words, in the catalog's order.
pub const CHECK_TEXTS: &[CheckTexts] = &[
    CheckTexts {
        id: "public-read",
        why_it_matters: "Public stores are found by automated scanners within hours, and everything in them should be treated as already copied.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Open the bucket in the S3 console and choose Permissions.",
                    "Under Block public access, choose Edit, turn on all four settings and save.",
                    "Remove any bucket policy statement whose Principal is \"*\" without a restricting condition, and any ACL grant to Everyone or Authenticated users.",
                ],
            ),
            (
                "Azure Storage Account",
                &[
                    "Open the storage account in the Azure portal and choose Configuration.",
                    "Set Allow Blob anonymous access to Disabled and save.",
                    "Set each container's access level to Private.",
                ],
            ),
            (
                "Google Cloud Storage Bucket",
                &[
                    "Open the bucket in the Cloud console and choose Permissions.",
                    "Remove the allUsers and allAuthenticatedUsers principals.",
                    "Turn on Prevent public access.",
                ],
            ),
            (
                "Google BigQuery Dataset",
                &[
                    "Open the dataset in BigQuery and choose Sharing, then Permissions.",
                    "Remove allUsers and allAuthenticatedUsers.",
                ],
            ),
            (
                "default",
                &[
                    "Remove every grant to anonymous or all-authenticated principals.",
                    "If the store must serve public files, move them to a store marked public by design that holds nothing else.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "public-write",
        why_it_matters: "Anyone can plant malware, replace files your apps serve, or delete everything in it.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Remove bucket policy statements and ACL grants that give s3:PutObject, s3:DeleteObject or WRITE to everyone.",
                    "Turn on all four Block public access settings.",
                ],
            ),
            (
                "default",
                &[
                    "Remove every write or delete grant to anonymous or all-authenticated principals.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "public-access-not-blocked",
        why_it_matters: "Most public-bucket breaches start as a single mistaken policy edit; the block stops that edit from taking effect.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Open the bucket in the S3 console and choose Permissions.",
                    "Under Block public access, choose Edit, turn on all four settings and save.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "internet-reachable",
        why_it_matters: "A reachable database is one leaked or guessed password away from a breach, and is probed for weak credentials constantly.",
        remediation: &[
            (
                "AWS RDS Instance",
                &[
                    "Open the instance in the RDS console and choose Modify.",
                    "Under Connectivity, set Public access to Not publicly accessible.",
                    "Apply immediately or in the next maintenance window.",
                ],
            ),
            (
                "AWS Redshift Cluster",
                &[
                    "Modify the cluster and turn off Publicly accessible.",
                ],
            ),
            (
                "Azure SQL Database",
                &[
                    "Open the SQL server in the Azure portal and choose Networking.",
                    "Set Public network access to Disable and use a private endpoint.",
                ],
            ),
            (
                "Google Cloud SQL Instance",
                &[
                    "Open the instance in the Cloud console and choose Connections.",
                    "Turn off Public IP, and turn on Private IP.",
                ],
            ),
            (
                "default",
                &[
                    "Turn off the public endpoint, and reach the database through a private network or a bastion.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "open-to-all-addresses",
        why_it_matters: "An allow-everything rule removes the network as a layer of defence; only the password stands between the internet and the data.",
        remediation: &[
            (
                "Azure SQL Database",
                &[
                    "Open the SQL server's Networking page and delete the rule that allows 0.0.0.0 to 255.255.255.255.",
                    "Add rules only for the addresses that need access, or use a private endpoint.",
                ],
            ),
            (
                "Google Cloud SQL Instance",
                &[
                    "Open the instance's Connections page and remove the 0.0.0.0/0 authorized network.",
                ],
            ),
            (
                "default",
                &[
                    "Replace the allow-everything rule with the specific addresses or networks that need access.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "snapshot-public",
        why_it_matters: "A public snapshot is a complete copy of the database, handed to anyone who looks.",
        remediation: &[
            (
                "aws",
                &[
                    "Open the snapshot in the RDS console, choose Actions, then Share snapshot.",
                    "Set DB snapshot visibility to Private and save.",
                ],
            ),
            (
                "default",
                &[
                    "Make the snapshot private.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "snapshot-shared-externally",
        why_it_matters: "Whoever controls that account can restore a full copy of the data, outside every control you have.",
        remediation: &[
            (
                "aws",
                &[
                    "Open the snapshot in the RDS console, choose Actions, then Share snapshot, and remove the accounts that should not have it.",
                ],
            ),
            (
                "default",
                &[
                    "Stop sharing the snapshot with outside accounts.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "shared-with-external-accounts",
        why_it_matters: "Access you cannot see the other side of: a vendor's compromised account becomes your breach.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Open the bucket policy and remove, or narrow with conditions, every statement whose Principal is another account.",
                ],
            ),
            (
                "default",
                &[
                    "Review each outside principal, and remove the ones that do not need access.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "readable-without-credentials",
        why_it_matters: "Search clusters and databases left open are found and copied, or wiped and held for ransom, soon after anything can reach them.",
        remediation: &[
            (
                "Elasticsearch",
                &[
                    "Turn security on: set xpack.security.enabled: true in elasticsearch.yml on every node, restart them, and set the built-in users' passwords with elasticsearch-reset-password.",
                    "If anonymous access is on, remove xpack.security.authc.anonymous.roles, or give the anonymous user a role with no index privileges.",
                    "Give each application its own user or API key, with only the roles it needs.",
                ],
            ),
            (
                "OpenSearch",
                &[
                    "Turn the security plugin on: remove plugins.security.disabled: true from opensearch.yml and DISABLE_SECURITY_PLUGIN from the nodes' environment, then restart every node.",
                    "If anonymous authentication is on, set anonymous_auth_enabled: false in the security plugin's config.yml and apply it with securityadmin.sh.",
                    "Give each application its own internal user, mapped to a role with only the permissions it needs.",
                ],
            ),
            (
                "default",
                &[
                    "Require credentials for every request, and give each application its own read-only user.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "not-encrypted-at-rest",
        why_it_matters: "Disks, backups and snapshots of an unencrypted store can be read by anyone who gets hold of them.",
        remediation: &[
            (
                "AWS RDS Instance",
                &[
                    "RDS cannot encrypt an existing instance in place: take a snapshot, copy it with encryption on, and restore the copy.",
                    "Point applications at the restored instance, then delete the old one.",
                ],
            ),
            (
                "AWS Redshift Cluster",
                &[
                    "Modify the cluster and turn on database encryption.",
                ],
            ),
            (
                "default",
                &[
                    "Turn on encryption at rest for the store.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "no-customer-managed-key",
        why_it_matters: "With your own key you can revoke access to every copy at once and see each use of it in your audit log.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Create a KMS key, then set the bucket's default encryption to SSE-KMS with that key.",
                ],
            ),
            (
                "default",
                &[
                    "Encrypt the store with a key you manage in your key service.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "encryption-in-transit-not-enforced",
        why_it_matters: "Data sent without TLS can be read and changed by anyone on the network path.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Add a bucket policy statement that denies every request where aws:SecureTransport is false.",
                ],
            ),
            (
                "Azure Storage Account",
                &[
                    "Turn on Secure transfer required for the storage account.",
                ],
            ),
            (
                "Google Cloud SQL Instance",
                &[
                    "Require SSL connections on the instance.",
                ],
            ),
            (
                "default",
                &[
                    "Require TLS for every connection to the store.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "weak-tls",
        why_it_matters: "TLS 1.0 and 1.1 have known weaknesses, and PCI DSS has not allowed them since 2018.",
        remediation: &[
            (
                "Azure Storage Account",
                &[
                    "Set the storage account's Minimum TLS version to 1.2.",
                ],
            ),
            (
                "default",
                &[
                    "Set the minimum TLS version to 1.2 or later.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "no-backups",
        why_it_matters: "Ransomware, a bad migration or a deleted table is permanent without a backup to restore.",
        remediation: &[
            (
                "AWS RDS Instance",
                &[
                    "Modify the instance and set the backup retention period to at least 7 days.",
                ],
            ),
            (
                "default",
                &[
                    "Turn on automated backups and keep them for at least 7 days.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "no-point-in-time-recovery",
        why_it_matters: "Daily backups lose a day of data; point-in-time recovery restores to the second before the damage.",
        remediation: &[
            (
                "AWS DynamoDB Table",
                &[
                    "Open the table's Backups tab and turn on point-in-time recovery.",
                ],
            ),
            (
                "default",
                &[
                    "Turn on point-in-time recovery.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "deletion-protection-off",
        why_it_matters: "One wrong command or compromised credential deletes the whole database.",
        remediation: &[
            (
                "AWS RDS Instance",
                &[
                    "Modify the instance and turn on Deletion protection.",
                ],
            ),
            (
                "AWS DynamoDB Table",
                &[
                    "Turn on deletion protection for the table.",
                ],
            ),
            (
                "default",
                &[
                    "Turn on deletion protection.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "deleted-data-not-recoverable",
        why_it_matters: "Ransomware that overwrites objects, or a script that deletes them, leaves nothing to restore.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Turn on Bucket Versioning in the bucket's Properties.",
                ],
            ),
            (
                "Azure Storage Account",
                &[
                    "Turn on soft delete for blobs and containers.",
                ],
            ),
            (
                "Google Cloud Storage Bucket",
                &[
                    "Turn on Object Versioning or a soft delete policy.",
                ],
            ),
            (
                "default",
                &[
                    "Turn on versioning or soft delete.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "access-not-logged",
        why_it_matters: "After a breach you cannot say what was taken or whose data it was, which most breach laws require you to tell.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Turn on server access logging in the bucket's Properties, or CloudTrail data events for the bucket.",
                ],
            ),
            (
                "Azure Storage Account",
                &[
                    "Add a diagnostic setting for the blob service that sends StorageRead logs to a Log Analytics workspace.",
                ],
            ),
            (
                "Google Cloud Storage Bucket",
                &[
                    "Turn on Data Access audit logs for Cloud Storage.",
                ],
            ),
            (
                "default",
                &[
                    "Turn on access or audit logging for reads.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "shared-key-access",
        why_it_matters: "An account key is a password to every container, and leaks with every copied connection string.",
        remediation: &[
            (
                "Azure Storage Account",
                &[
                    "Move applications to Microsoft Entra ID, then set Allow storage account key access to Disabled.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "object-acls-enabled",
        why_it_matters: "Per-object rules are invisible in the bucket's policy, and are how single files end up public.",
        remediation: &[
            (
                "AWS S3 Bucket",
                &[
                    "Set Object Ownership to Bucket owner enforced.",
                ],
            ),
            (
                "Google Cloud Storage Bucket",
                &[
                    "Turn on uniform bucket-level access.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "many-readers",
        why_it_matters: "Every reader is a credential that can leak; least privilege is how a single leak stays small.",
        remediation: &[
            (
                "default",
                &[
                    "Open the store's Who can reach it tab, and remove access that is unused or broader than needed.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "unused-access",
        why_it_matters: "Access nobody uses is access nobody watches: a forgotten role or an old key is how a leak reaches data years later.",
        remediation: &[
            (
                "aws",
                &[
                    "Open the store's Who can reach it tab: the identities not used in 90 days are marked.",
                    "For each, confirm with its owner that it is no longer needed.",
                    "Detach the policy that grants the access, or delete the role or user if nothing uses it.",
                ],
            ),
            (
                "default",
                &[
                    "Open the store's Who can reach it tab: the identities not used in 90 days are marked.",
                    "Remove the access each one no longer needs.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "secrets-stored",
        why_it_matters: "A secret in a data store is readable by everyone who can read the store, and is copied into every backup and export.",
        remediation: &[
            (
                "default",
                &[
                    "Rotate every secret found: treat it as leaked.",
                    "Move secrets to a secret manager (AWS Secrets Manager, Azure Key Vault, Google Secret Manager) and delete them from the store.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "card-security-codes-stored",
        why_it_matters: "A card number with its security code is everything a fraudster needs, and keeping codes breaks PCI DSS outright.",
        remediation: &[
            (
                "default",
                &[
                    "Stop the code that writes security codes, delete the stored codes, and confirm none remain in backups.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "card-numbers-readable",
        why_it_matters: "Readable card numbers put the store, and everything that can reach it, in PCI DSS scope.",
        remediation: &[
            (
                "default",
                &[
                    "Tokenize card numbers with your payment provider, or store them encrypted at the field level, and delete the readable copies.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "plaintext-passwords",
        why_it_matters: "One read of this store hands over every user's password, and with password reuse, their other accounts.",
        remediation: &[
            (
                "default",
                &[
                    "Hash passwords with bcrypt, scrypt or argon2 at sign-up and sign-in, migrate the stored ones, and force a reset for every account.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "production-data-in-non-production",
        why_it_matters: "Non-production stores are rarely guarded like production ones, so copies of real customer data leak from them most.",
        remediation: &[
            (
                "default",
                &[
                    "Replace the copy with masked or synthetic data, and delete the real data from the non-production store.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "stale-sensitive-data",
        why_it_matters: "Data you no longer use is pure risk; GDPR's storage limitation principle says to delete it.",
        remediation: &[
            (
                "default",
                &[
                    "Confirm the data is no longer needed, then archive it with a retention date, or delete it.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "new-personal-data-column",
        why_it_matters: "A migration can start collecting personal data without anyone deciding it should. Catching it the day it ships is when it is cheapest to mask, move or drop.",
        remediation: &[
            (
                "default",
                &[
                    "Confirm the column should hold this data, and record why. If it should not, drop it or stop writing to it.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "no-owner",
        why_it_matters: "An issue on a store nobody owns is an issue nobody fixes. Owner rules assign owners from tags.",
        remediation: &[
            (
                "default",
                &[
                    "Add an owner on the store's Owners tab, or an owner rule under Data Security > Settings that matches its tags.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "sensitive-data-in-telemetry",
        why_it_matters: "Telemetry is copied to many places and read by many people; personal data in it widens every privacy obligation.",
        remediation: &[
            (
                "default",
                &[
                    "Press Scrub It on each finding to mask that data at ingest from now on.",
                    "Fix the code that writes it: the finding names the service and the attribute.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "secrets-in-telemetry",
        why_it_matters: "Anyone who can read the telemetry can use the secret; rotate it and stop the code that logs it.",
        remediation: &[
            (
                "default",
                &[
                    "Rotate the secret first: it has been seen by everyone who can read this telemetry.",
                    "Press Scrub It to mask it at ingest, then fix the code that writes it.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "residency-violation",
        why_it_matters: "Personal data moved outside its allowed regions can be an unlawful transfer under GDPR and similar laws.",
        remediation: &[
            (
                "default",
                &[
                    "Move the data to an allowed region, or stop replicating it to the disallowed one.",
                    "If the transfer is lawful (for example under standard contractual clauses), accept the issue and record the basis.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "sensitive-data-to-ai",
        why_it_matters: "Data sent to a model provider leaves your control, may be retained, and is a transfer to a processor.",
        remediation: &[
            (
                "default",
                &[
                    "Redact sensitive values before prompts are sent, or route these calls to a model you host.",
                    "Press Scrub It to stop storing the values in OneUptime's copy of the conversation.",
                ],
            ),
        ],
    },
    CheckTexts {
        id: "sensitive-data-in-ai-store",
        why_it_matters: "Models and retrieval indexes can repeat what they were given to anyone who asks the right question.",
        remediation: &[
            (
                "default",
                &[
                    "Remove or mask the Restricted data before it is used to train or ground a model.",
                ],
            ),
        ],
    },
];

/// `description` of each check in Node's catalog: what it looks for, in OneUptime's words.
pub const CHECK_DESCRIPTIONS: &[(&str, &str)] = &[
    ("public-read", "The store's policy, ACL or IAM bindings let anyone read its data without signing in."),
    ("public-write", "The store's policy, ACL or IAM bindings let anyone write or delete its data."),
    ("public-access-not-blocked", "S3 Block Public Access is not fully on for the bucket or its account, so one policy change can make it public."),
    ("internet-reachable", "The database has a public endpoint or public network access turned on."),
    ("open-to-all-addresses", "A firewall rule or authorized network allows 0.0.0.0/0 or the whole address range."),
    ("snapshot-public", "A database snapshot is shared publicly, so any cloud account can restore a full copy."),
    ("snapshot-shared-externally", "A database snapshot is shared with accounts outside your connected ones."),
    ("shared-with-external-accounts", "The store's policy grants access to accounts, tenants or projects that are not connected to OneUptime."),
    ("readable-without-credentials", "It answered OneUptime without credentials: whoever can reach its address can read its data, and change it when it has no access control at all."),
    ("not-encrypted-at-rest", "Storage encryption is turned off."),
    ("no-customer-managed-key", "The store holds Restricted data but is encrypted with the provider's default key, not a customer-managed one."),
    ("encryption-in-transit-not-enforced", "The store accepts connections that do not use TLS."),
    ("weak-tls", "The minimum TLS version is 1.0 or 1.1."),
    ("no-backups", "Automated backups are off, or kept for fewer than 7 days."),
    ("no-point-in-time-recovery", "The table or database cannot be restored to a moment before a mistake."),
    ("deletion-protection-off", "Deletion protection is off."),
    ("deleted-data-not-recoverable", "Versioning and soft delete are both off."),
    ("access-not-logged", "Reads of the store are not logged: no access logs, no data-access audit logs."),
    ("shared-key-access", "The storage account allows shared key access, which bypasses Microsoft Entra ID and leaves no per-person audit trail."),
    ("object-acls-enabled", "Object ACLs are on, so one object can be made public while the bucket looks private."),
    ("many-readers", "More identities than most teams can review hold read access to the store."),
    ("unused-access", "Roles and users that have not been used in 90 days still hold access to the store's sensitive data."),
    ("secrets-stored", "Passwords, API keys, tokens or private keys were found in the store's data."),
    ("card-security-codes-stored", "CVV or CVC codes were found. PCI DSS forbids keeping them after a payment is authorised, encrypted or not."),
    ("card-numbers-readable", "Full card numbers were found in readable form. PCI DSS requires them to be unreadable wherever they are stored."),
    ("plaintext-passwords", "A password field holds values that are not password hashes (bcrypt, argon2, scrypt or PBKDF2)."),
    ("production-data-in-non-production", "Values found in a production store were also found here, in a development, test or staging store."),
    ("stale-sensitive-data", "The store holds sensitive data, and no service has been seen using it for 90 days."),
    ("new-personal-data-column", "A column added in the last 14 days has a name that says it holds personal data."),
    ("no-owner", "The store holds sensitive data and has no owner."),
    ("sensitive-data-in-telemetry", "Logs, traces, metrics, exceptions, replays or AI conversations carry sensitive data that no rule masks at ingest."),
    ("secrets-in-telemetry", "Passwords, API keys or tokens appear in logs, traces, metrics, exceptions or AI conversations."),
    ("residency-violation", "The store's region, or a region its data is replicated to, breaks a residency rule."),
    ("sensitive-data-to-ai", "AI conversations recorded in OneUptime carry sensitive data to a model provider."),
    ("sensitive-data-in-ai-store", "A store tagged as AI training or retrieval data holds Restricted data."),
];

/// A check's `description`: what it looks for, in OneUptime's words.
pub fn check_description(check_id: &str) -> Option<&'static str> {
    CHECK_DESCRIPTIONS
        .iter()
        .find(|(id, _)| *id == check_id)
        .map(|(_, description)| *description)
}
