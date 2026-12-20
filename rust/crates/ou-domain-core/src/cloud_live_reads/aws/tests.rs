use super::*;

#[test]
fn a_filter_is_one_quoted_term_of_the_characters_a_search_may_hold() {
    assert_eq!(
        to_aws_filter_pattern("pool exhausted"),
        "\"pool exhausted\""
    );
    assert_eq!(to_aws_filter_pattern(" a\"b\\c{d} "), "\"abcd\"");
    assert_eq!(
        aws_operation_of("ec2.amazonaws.com", "RunInstances"),
        "ec2:RunInstances"
    );
    assert!(is_aws_change_noise("STS.amazonaws.com", "AssumeRole"));
    assert!(is_aws_change_noise("ec2.amazonaws.com", "CreateTags"));
    assert!(!is_aws_change_noise("ecs.amazonaws.com", "UpdateService"));
    assert!(is_aws_region_name("us-east-1"));
    assert!(is_aws_region_name("us-gov-west-1"));
    assert!(!is_aws_region_name("us-east"));
    assert!(!is_aws_region_name("US-east-1"));
    assert!(is_log_group_name("/aws/lambda/checkout"));
    assert!(!is_log_group_name("/aws/lambda/check out"));
    assert!(is_hidden_property("taskDefinition.Environment.DB"));
    assert!(!is_hidden_property("instanceType"));
    assert_eq!(quota_service_codes("autoscaling"), vec!["ec2"]);
    assert_eq!(quota_service_codes("ecs"), vec!["ecs", "fargate"]);
    assert_eq!(quota_service_codes("dynamodb"), vec!["dynamodb"]);
    assert_eq!(
        last_segment("arn:aws:ecs:us-east-1:1:task-definition/web:42"),
        "web:42"
    );
}

#[test]
fn a_not_found_answer_is_said_with_its_code() {
    let recognise = not_found_in("ECS cluster prod in us-east-1".to_string());
    let gone = CloudError {
        message: "x".to_string(),
        kind: FailureKind::Other,
        status: Some(400),
        body: r#"{"__type":"ClusterNotFoundException","message":"Cluster not found."}"#.to_string(),
    };
    assert_eq!(
        recognise(&gone).as_deref(),
        Some("AWS has no ECS cluster prod in us-east-1 (ClusterNotFoundException): it may have been deleted or renamed since OneUptime listed it.")
    );
    let throttled = CloudError {
        body: r#"{"__type":"ThrottlingException"}"#.to_string(),
        ..gone
    };
    assert_eq!(recognise(&throttled), None);
}

#[test]
fn the_newest_events_are_kept_once_each_newest_first() {
    let event = |time_ms: f64, id: &str, message: &str| AwsLogEvent {
        time_ms,
        group: "g".to_string(),
        stream: "s".to_string(),
        message: message.to_string(),
        id: id.to_string(),
    };
    let kept = AwsLiveRead::newest(
        vec![
            event(1.0, "a", "one"),
            event(3.0, "c", "three"),
            event(3.0, "c", "three again"),
            event(2.0, "", "two"),
            event(2.0, "", "two"),
        ],
        3,
    );
    let said: Vec<&str> = kept.iter().map(|event| event.message.as_str()).collect();
    assert_eq!(said, vec!["three", "two", "one"]);
    let weights = json!({"10": 0.1, "2": 0.25, "x": 0.5});
    let empty = Map::new();
    let keys: Vec<&str> = js_keys(weights.as_object().unwrap_or(&empty))
        .into_iter()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec!["2", "10", "x"]);
}
