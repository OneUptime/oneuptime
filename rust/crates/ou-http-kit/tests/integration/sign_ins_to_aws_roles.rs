//! Every place in the sources that signs in to an AWS role is listed here. A role that a customer
//! made for OneUptime is signed in to in one way: once AWS refused it with another external id
//! than the project's. A reader with a sign-in of its own would have to check that again, so it
//! uses the shared one.

use std::error::Error;

use crate::marks_in_sources::{check_all_are_listed, line_of};

/// The names of AWS's calls that give out a role's session, as a request says them.
const SIGNS_IN: [&str; 3] = [
    "\"AssumeRole\"",
    "\"AssumeRoleWithWebIdentity\"",
    "Action=AssumeRole",
];

/// The files that call one, and as whom.
const ALLOWED: [(&str, &str); 5] = [
    (
        "crates/ou-domain-core/src/cloud_savings/aws/mod.rs",
        "the role of a cloud or an AWS Security Hub connection, once it was checked: every read of a customer's account",
    ),
    (
        "crates/ou-notifications/src/aws_sts.rs",
        "the role that a project sends its email and messages as, checked in the same way",
    ),
    (
        "crates/ou-agent/src/cloud_ai/aws.rs",
        "an agent's own role, for the changes that somebody approved in its account",
    ),
    (
        "crates/ou-notifications/src/aws_credentials/mod.rs",
        "this server's own role",
    ),
    (
        "../ee/Rust/ou-ee/src/marketplace_clients/self_hosted_transport.rs",
        "this server's own role, for the AWS Marketplace",
    ),
];

#[test]
fn a_customers_aws_role_is_signed_in_to_in_one_way() -> Result<(), Box<dyn Error>> {
    // The Enterprise crates are not in every checkout.
    let has_enterprise = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../ee/Rust")
        .is_dir();
    let allowed: Vec<_> = ALLOWED
        .into_iter()
        .filter(|(file, _)| has_enterprise || !file.starts_with("../ee/"))
        .collect();
    check_all_are_listed(
        &SIGNS_IN,
        &[],
        &allowed,
        "these sign in to an AWS role by themselves. Sign in with ou_domain_core::cloud_savings::aws: sign_in for a cloud connection, sign_in_to_role for any other.",
    )
}

#[test]
fn a_sign_in_to_a_role_is_found() {
    for (code, line) in [
        ("let who = (\"Action\", \"GetCallerIdentity\");\n", None),
        (
            "let form = [\n    (\"Action\", \"AssumeRole\".to_string()),\n",
            Some(2),
        ),
        ("format!(\"Action=AssumeRole&RoleArn={role}\")\n", Some(1)),
        (
            ".append_pair(\"Action\", \"AssumeRoleWithWebIdentity\")\n",
            Some(1),
        ),
        ("read_tag(&role, \"AssumeRolePolicyDocument\")\n", None),
        ("// answers \"AssumeRole\"\n", None),
        ("#[cfg(test)]\nmod tests {\n    \"AssumeRole\"\n", None),
    ] {
        assert_eq!(line_of(&SIGNS_IN, code), line, "{code}");
    }
}
