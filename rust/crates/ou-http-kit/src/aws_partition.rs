//! AWS's partitions - its usual Regions, AWS GovCloud (US) and China - and the ARNs of IAM roles.
//! Each partition has accounts, roles and sessions of its own: a role of one opens nothing in
//! another.

/// The partition `region` is in, as an ARN names it.
pub fn aws_partition(region: &str) -> &'static str {
    let region = region.trim();
    let is_in = |prefix: &str| {
        region
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    if is_in("cn-") {
        "aws-cn"
    } else if is_in("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

/// The home Region of the partition `region` is in: where STS is asked. It is on in every account,
/// and its sessions work in every Region of the partition.
pub fn aws_home_region(region: &str) -> &'static str {
    match aws_partition(region) {
        "aws-cn" => "cn-north-1",
        "aws-us-gov" => "us-gov-west-1",
        _ => "us-east-1",
    }
}

/// Whether `text` is an IAM role's ARN (`arn:aws:iam::123456789012:role/OneUptime`), as Node's
/// `isAwsRoleArn`.
pub fn is_aws_role_arn(text: &str) -> bool {
    let parts: Vec<&str> = text.split(':').collect();
    let &["arn", partition, "iam", "", account, resource] = parts.as_slice() else {
        return false;
    };
    let Some(name) = resource.strip_prefix("role/") else {
        return false;
    };
    matches!(partition, "aws" | "aws-us-gov" | "aws-cn")
        && account.len() == 12
        && account.bytes().all(|byte| byte.is_ascii_digit())
        && !name.is_empty()
        && !name.ends_with('/')
        && resource.len() <= 517
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+=,.@_-/".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_is_in_its_partition_which_has_a_home() {
        for (region, partition, home) in [
            ("us-east-1", "aws", "us-east-1"),
            ("eu-west-1", "aws", "us-east-1"),
            ("us-gov-west-1", "aws-us-gov", "us-gov-west-1"),
            ("us-gov-east-1", "aws-us-gov", "us-gov-west-1"),
            (" US-GOV-WEST-1 ", "aws-us-gov", "us-gov-west-1"),
            ("cn-north-1", "aws-cn", "cn-north-1"),
            ("cn-northwest-1", "aws-cn", "cn-north-1"),
            ("", "aws", "us-east-1"),
            // Cut inside a character, it is no prefix.
            ("us-go\u{e9}", "aws", "us-east-1"),
        ] {
            assert_eq!(aws_partition(region), partition, "{region}");
            assert_eq!(aws_home_region(region), home, "{region}");
        }
    }

    #[test]
    fn a_roles_arn_names_one_role_of_one_account() {
        for arn in [
            "arn:aws:iam::123456789012:role/OneUptime",
            "arn:aws-us-gov:iam::123456789012:role/path/to/One.Up_time+=,@-1",
            "arn:aws-cn:iam::123456789012:role/OneUptime",
        ] {
            assert!(is_aws_role_arn(arn), "{arn}");
        }
        let too_long = format!("arn:aws:iam::123456789012:role/{}", "a".repeat(513));
        for other in [
            "",
            "OneUptime",
            "arn:aws:iam::123456789012:user/OneUptime",
            "arn:aws:iam::12345678901:role/OneUptime",
            "arn:aws:iam::12345678901a:role/OneUptime",
            "arn:aws:iam:us-east-1:123456789012:role/OneUptime",
            "arn:aws:sts::123456789012:role/OneUptime",
            "arn:aws:sts::123456789012:assumed-role/OneUptime/session",
            "arn:other:iam::123456789012:role/OneUptime",
            "arn:aws:iam::123456789012:role/",
            "arn:aws:iam::123456789012:role/path/",
            "arn:aws:iam::123456789012:role/One Uptime",
            "arn:aws:iam::123456789012:role/One:Uptime",
            " arn:aws:iam::123456789012:role/OneUptime",
            "arn:aws:iam::123456789012:role/OneUptime\n",
            too_long.as_str(),
        ] {
            assert!(!is_aws_role_arn(other), "{other}");
        }
    }
}
