use super::*;

#[test]
fn the_external_id_is_nodes() {
    // `oneuptime-` + sha256("cloud-connection-aws-external-id:<id>")[..32], lower-cased.
    let id = external_id_for_project(" 6F9619FF-8B86-D011-B42D-00C04FC964FF ");
    assert_eq!(id.len(), "oneuptime-".len() + 32);
    assert_eq!(
        id,
        external_id_for_project("6f9619ff-8b86-d011-b42d-00c04fc964ff")
    );
    let digest = hex::encode(Sha256::digest(
        b"cloud-connection-aws-external-id:6f9619ff-8b86-d011-b42d-00c04fc964ff",
    ));
    assert_eq!(id, format!("oneuptime-{}", &digest[..32]));
    assert!(
        role_without_external_id_message("6f9619ff-8b86-d011-b42d-00c04fc964ff").contains(
            &format!("add \"Condition\":{{\"StringEquals\":{{\"sts:ExternalId\":\"{id}\"}}}} to")
        )
    );
}

#[test]
fn role_arns_and_session_names_are_nodes() {
    assert!(is_role_arn(
        "arn:aws:iam::123456789012:role/OneUptimeReadOnly"
    ));
    assert!(is_role_arn("arn:aws-cn:iam::123456789012:role/path/Name"));
    assert!(!is_role_arn("arn:aws:iam::123456789012:user/x"));
    assert!(!is_role_arn("arn:aws:iam::12345:role/x"));
    assert!(!is_role_arn("arn:aws:iam::123456789012:role/x/"));
    assert_eq!(
        role_session_name("6f9619ff-8b86-d011-b42d-00c04fc964ff"),
        "OneUptime-6f9619ff8b86d011b42d00c04fc964ff"
    );
    assert_eq!(
        role_for_account("arn:aws:iam::111111111111:role/Read", "222222222222"),
        "arn:aws:iam::222222222222:role/Read"
    );
    assert_eq!(
        role_for_account("arn:aws:iam::111111111111:role/Read", "111111111111"),
        "arn:aws:iam::111111111111:role/Read"
    );
}

#[test]
fn errors_are_read_from_xml_and_json() {
    let xml = "<ErrorResponse><Error><Code>AccessDenied</Code><Message>no &amp; no</Message></Error></ErrorResponse>";
    assert_eq!(error_code(xml), "AccessDenied");
    assert_eq!(error_message(xml), "no & no");
    let json = r#"{"__type":"com.amazon#ThrottlingException","message":"slow"}"#;
    assert_eq!(error_code(json), "ThrottlingException");
    assert_eq!(error_message(json), "slow");
    let error = classify("instance stop", 403, xml, &[]);
    assert_eq!(error.kind, FailureKind::Permission);
    assert_eq!(
        error.message,
        "AWS instance stop failed with HTTP 403: AccessDenied: no & no"
    );
}

#[test]
fn gp3_is_never_slower_than_gp2_was() {
    // 3 IOPS a GiB on gp2, 100 at least and 16,000 at most; 3,000 at least on gp3.
    assert_eq!(gp3_performance(8), (3000, 125));
    assert_eq!(gp3_performance(170), (3000, 125));
    assert_eq!(gp3_performance(171), (3000, 250));
    assert_eq!(gp3_performance(2000), (6000, 250));
    assert_eq!(gp3_performance(16000), (16000, 250));
}

#[test]
fn what_a_step_makes_is_tagged_with_at_most_fifty_tags() {
    let tags: Vec<(String, String)> = (0..60)
        .map(|n| (format!("k{n}"), format!("v{n}")))
        .collect();
    let fields = tags_on("volume", &tags);
    assert_eq!(
        fields.first(),
        Some(&(
            "TagSpecification.1.ResourceType".to_string(),
            "volume".to_string()
        ))
    );
    assert_eq!(fields.len(), 1 + 50 * 2);
    assert_eq!(
        fields.last(),
        Some(&(
            "TagSpecification.1.Tag.50.Value".to_string(),
            "v49".to_string()
        ))
    );
}

#[test]
fn a_refused_resize_names_the_setting_that_grants_it() {
    let call = AwsCall {
        keys: AwsKeys {
            access_key_id: "AKIA".to_string(),
            secret_access_key: "secret".to_string(),
            session_token: None,
        },
        region: "us-east-1".to_string(),
        subject: "The role",
    };
    let refused = || CloudError {
        kind: FailureKind::Permission,
        ..CloudError::from_status("refused", 403, String::new())
    };
    assert_eq!(
        explain(refused(), &call, "ec2:ModifyInstanceAttribute", "instance i-1").message,
        "AWS refused ec2:ModifyInstanceAttribute on instance i-1: the role may not call it. Set the connection's Savings actions to \"Stop, start, clean up and resize\", and run its setup command again."
    );
    assert_eq!(
        explain(refused(), &call, "ec2:DeleteVolume", "volume vol-1").message,
        "AWS refused ec2:DeleteVolume on volume vol-1: the role may not call it. Set the connection's Savings actions to on, and run its setup command again."
    );
}

#[test]
fn forms_are_encoded_as_aws_signs_them() {
    assert_eq!(
        form_encode(&[
            ("A b", "x/y~z".to_string()),
            ("Policy", "{\"a\":1}".to_string())
        ]),
        "A%20b=x%2Fy~z&Policy=%7B%22a%22%3A1%7D"
    );
}
