use super::*;

/// Window and filter parameters for paging CloudWatch Logs backwards from `end_ms`.
pub(super) struct LogPageWindow<'a> {
    pub(super) group: &'a AwsLogGroup,
    pub(super) start_ms: f64,
    pub(super) end_ms: f64,
    pub(super) pattern: &'a str,
    pub(super) limit: usize,
}

impl AwsLiveRead<'_> {
    // ---- recent-events ----------------------------------------------------------------------

    pub(super) async fn recent_events(&mut self) -> Result<String, LiveReadFailure> {
        let hours = self.integer_flag("hours", CLOUD_DEFAULT_EVENT_HOURS);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let start = self.at - ChronoDuration::milliseconds(i64::from(hours) * HOUR_MS);
        let span = format!(
            "in the last {hours} hour{}",
            if hours == 1 { "" } else { "s" }
        );
        match self.kind() {
            Some("ecs-service") => self.ecs_service_events(start, limit, &span).await,
            Some("rds-instance" | "rds-cluster") => self.rds_events(start, limit, &span).await,
            Some("autoscaling-group") => self.scaling_activities(start, limit, &span).await,
            _ => self.trail_events(start, limit, &span).await,
        }
    }

    pub(super) async fn ecs_service_events(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let service = self.read_ecs_service(&region).await?;
        let start_ms = start.timestamp_millis() as f64;
        let events: Vec<(f64, String)> = Self::ecs_events(&service)
            .into_iter()
            .filter(|(time, _)| *time >= start_ms)
            .collect();
        let mut text = self.header(
            &["ECS DescribeServices"],
            &format!(
                "what ECS did to ECS service {} {span}, newest first",
                self.id()
            ),
        );
        text.list(
            "events",
            &events
                .iter()
                .take(limit)
                .map(|(time, message)| format!("{} {message}", live_time_ms(*time, false)))
                .collect::<Vec<_>>(),
            Some(events.len()),
            Some(&format!("none {span}")),
            None,
        );
        text.list(
            "deployments now",
            &read_array(service.get("deployments"))
                .iter()
                .take(DESCRIBE_MAX_ITEMS)
                .map(Self::ecs_deployment)
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        Ok(self.finish(text))
    }

    pub(super) async fn rds_events(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let is_cluster = self.kind() == Some("rds-cluster");
        let mut events: Vec<(f64, String)> = Vec::new();
        let mut marker = String::new();
        for _ in 0..MAX_EVENT_PAGES {
            let mut fields: Vec<(&str, String)> = vec![
                ("SourceIdentifier", name.clone()),
                (
                    "SourceType",
                    if is_cluster {
                        "db-cluster"
                    } else {
                        "db-instance"
                    }
                    .to_string(),
                ),
                ("StartTime", iso(&start)),
                ("EndTime", iso(&self.at)),
                ("MaxRecords", "100".to_string()),
            ];
            if !marker.is_empty() {
                fields.push(("Marker", marker.clone()));
            }
            let root = self
                .query("rds", "DescribeEvents", RDS_VERSION, &region, &fields, None)
                .await?;
            for event in xml_find(Some(&root), "Events")
                .map(|found| found.children.as_slice())
                .unwrap_or_default()
            {
                let time = js_date_parse(&xml_text(Some(event), "Date"));
                let categories = Self::texts(xml_list(Some(event), "EventCategories")).join(", ");
                if time.is_finite() {
                    events.push((
                        time,
                        format!(
                            "{}{} {}",
                            live_time_ms(time, false),
                            if categories.is_empty() {
                                String::new()
                            } else {
                                format!(" [{categories}]")
                            },
                            xml_text(Some(event), "Message")
                        ),
                    ));
                }
            }
            let next = xml_text(xml_find(Some(&root), "DescribeEventsResult"), "Marker");
            if next.is_empty() || next == marker {
                break;
            }
            marker = next;
        }
        events.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
        let mut text = self.header(
            &["RDS DescribeEvents"],
            &format!(
                "RDS events of {} {} {span}, newest first",
                if is_cluster {
                    "Aurora cluster"
                } else {
                    "RDS instance"
                },
                self.id()
            ),
        );
        text.list(
            "events",
            &events
                .iter()
                .take(limit)
                .map(|(_, line)| line.clone())
                .collect::<Vec<_>>(),
            Some(events.len()),
            Some(&format!("none {span}")),
            None,
        );
        Ok(self.finish(text))
    }

    pub(super) async fn scaling_activities(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let start_ms = start.timestamp_millis() as f64;
        let mut activities: Vec<String> = Vec::new();
        let mut token = String::new();
        let mut reached_start = false;
        let mut page = 0;
        while page < MAX_EVENT_PAGES && activities.len() < limit && !reached_start {
            page += 1;
            let mut fields: Vec<(&str, String)> = vec![
                ("AutoScalingGroupName", self.part("name").to_string()),
                ("MaxRecords", limit.min(100).to_string()),
            ];
            if !token.is_empty() {
                fields.push(("NextToken", token.clone()));
            }
            let root = self
                .query(
                    "autoscaling",
                    "DescribeScalingActivities",
                    AUTOSCALING_VERSION,
                    &region,
                    &fields,
                    None,
                )
                .await?;
            // Newest first, as Auto Scaling lists them.
            for activity in xml_find(Some(&root), "Activities")
                .map(|found| found.children.as_slice())
                .unwrap_or_default()
            {
                let started = js_date_parse(&xml_text(Some(activity), "StartTime"));
                if started.is_finite() && started < start_ms {
                    reached_start = true;
                    break;
                }
                if activities.len() >= limit {
                    break;
                }
                let message = xml_text(Some(activity), "StatusMessage");
                let cause = xml_text(Some(activity), "Cause");
                activities.push(format!(
                    "{} {}: {}{}{}",
                    live_time_ms(started, false),
                    xml_text(Some(activity), "StatusCode"),
                    xml_text(Some(activity), "Description"),
                    if message.is_empty() {
                        String::new()
                    } else {
                        format!(" ({message})")
                    },
                    if cause.is_empty() {
                        String::new()
                    } else {
                        format!(". Cause: {cause}")
                    }
                ));
            }
            let next = xml_text(
                xml_find(Some(&root), "DescribeScalingActivitiesResult"),
                "NextToken",
            );
            if next.is_empty() || next == token {
                break;
            }
            token = next;
        }
        let mut text = self.header(
            &["Auto Scaling DescribeScalingActivities"],
            &format!(
                "scaling activities of Auto Scaling group {} {span}, newest first",
                self.id()
            ),
        );
        text.list(
            "activities",
            &activities,
            None,
            Some(&format!("none {span}")),
            None,
        );
        Ok(self.finish(text))
    }

    /// `trailNames`: the names a resource's CloudTrail events may give it - its ARN, then its
    /// short name.
    pub(super) fn trail_names(&self) -> Vec<String> {
        let short = ["instanceId", "functionName", "queueName", "name"]
            .iter()
            .map(|part| self.part(part).to_string())
            .find(|part| !part.is_empty())
            .or_else(|| {
                self.target
                    .inventory
                    .as_ref()
                    .map(|row| row.name.clone())
                    .filter(|name| !name.is_empty())
            })
            .unwrap_or_else(|| {
                last_segment(self.id().rsplit(':').next().unwrap_or_default()).to_string()
            });
        if !short.is_empty() && short != self.id() {
            vec![self.id().to_string(), short]
        } else {
            vec![self.id().to_string()]
        }
    }

    pub(super) async fn trail_events(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        // A global resource's events are recorded in us-east-1.
        let region = self
            .region_or_none()
            .unwrap_or_else(|| "us-east-1".to_string());
        let mut kept: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut looked_up_by = String::new();
        let start_seconds = start.timestamp_millis().div_euclid(1000);
        let end_ms = self.at.timestamp_millis();
        let end_seconds = end_ms.div_euclid(1000) + i64::from(end_ms.rem_euclid(1000) != 0);
        for name in self.trail_names() {
            looked_up_by = name.clone();
            let mut token = String::new();
            let mut page = 0;
            while page < MAX_TRAIL_PAGES && kept.len() < limit {
                page += 1;
                let mut body = json!({
                    "LookupAttributes": [{ "AttributeKey": "ResourceName", "AttributeValue": name }],
                    "StartTime": start_seconds,
                    "EndTime": end_seconds,
                    "MaxResults": 50,
                });
                if !token.is_empty() {
                    body["NextToken"] = Value::from(token.as_str());
                }
                let answer = self
                    .json(
                        &AwsJsonOp {
                            service: "cloudtrail",
                            region: &region,
                            target: CLOUDTRAIL_LOOKUP_TARGET,
                            json_version: "1.1",
                            permission: "cloudtrail:LookupEvents",
                        },
                        &body,
                        None,
                    )
                    .await?;
                for event in read_array(answer.get("Events")) {
                    if let Some(line) = Self::trail_event(event, &mut seen) {
                        if kept.len() < limit {
                            kept.push(line);
                        }
                    }
                }
                let next = read_text(answer.get("NextToken"));
                if next.is_empty() || next == token {
                    break;
                }
                token = next;
            }
            if !kept.is_empty() {
                break;
            }
        }
        let mut text = self.header(
            &["CloudTrail LookupEvents"],
            &format!(
                "what was done to {} {span} (CloudTrail management events naming {}), newest first",
                self.id(),
                live_text(&looked_up_by, 300, false)
            ),
        );
        text.list("events", &kept, None, Some(&format!("none {span}")), None);
        Ok(self.finish(text))
    }

    /// `trailEvent`: one CloudTrail event as a line, or `None` for a read (Describe, Get, List)
    /// or machinery. Of its document only `readOnly` and the error code are read.
    pub(super) fn trail_event(event: &Value, seen: &mut HashSet<String>) -> Option<String> {
        let id = read_text(event.get("EventId"));
        let name = read_text(event.get("EventName"));
        let source = read_text(event.get("EventSource"));
        if name.is_empty()
            || (!id.is_empty() && seen.contains(&id))
            || is_aws_change_noise(&source, &name)
        {
            return None;
        }
        if !id.is_empty() {
            seen.insert(id);
        }
        let document = parse_json_text(event.get("CloudTrailEvent"), MAX_TRAIL_EVENT_LENGTH);
        if document.get("readOnly") == Some(&Value::Bool(true)) {
            return None;
        }
        let error_code = read_text(document.get("errorCode"));
        let user = read_text(event.get("Username"));
        Some(format!(
            "{} {}{}{}",
            live_time_ms(read_aws_timestamp(event.get("EventTime")), false),
            aws_operation_of(&source, &name),
            if user.is_empty() {
                String::new()
            } else {
                format!(" by {user}")
            },
            if error_code.is_empty() {
                String::new()
            } else {
                format!(", failed: {error_code}")
            }
        ))
    }

    // ---- target-health ----------------------------------------------------------------------

    pub(super) async fn read_target_health(
        &self,
        region: &str,
        target_group_arn: &str,
    ) -> Result<TargetHealth, LiveReadFailure> {
        let not_found = not_found_in(format!(
            "target group {} in {region}",
            last_segment(target_group_arn)
        ));
        let root = self
            .query(
                "elasticloadbalancing",
                "DescribeTargetHealth",
                ELB_VERSION,
                region,
                &[("TargetGroupArn", target_group_arn.to_string())],
                Some(&not_found),
            )
            .await?;
        let descriptions = xml_find(Some(&root), "TargetHealthDescriptions")
            .map(|found| found.children.as_slice())
            .unwrap_or_default();
        let state_of = |description: &AwsXmlElement| {
            let state = xml_text(Some(description), "TargetHealth/State");
            if state.is_empty() {
                "unknown".to_string()
            } else {
                state
            }
        };
        let mut counts: Vec<(String, usize)> = Vec::new();
        for description in descriptions {
            let state = state_of(description);
            match counts.iter_mut().find(|(known, _)| *known == state) {
                Some((_, count)) => *count += 1,
                None => counts.push((state, 1)),
            }
        }
        counts.sort_by(|a, b| js_compare(&a.0, &b.0));
        Ok(TargetHealth {
            total: descriptions.len(),
            summary: counts
                .iter()
                .map(|(state, count)| format!("{state} {count}"))
                .collect::<Vec<_>>()
                .join(", "),
            lines: descriptions
                .iter()
                .take(MAX_TARGETS_PER_GROUP)
                .map(|description| {
                    let at = |path: &str| xml_text(Some(description), path);
                    let port = at("Target/Port");
                    let zone = at("Target/AvailabilityZone");
                    let reason = at("TargetHealth/Reason");
                    let why = at("TargetHealth/Description");
                    format!(
                        "{}{}{}: {}{}{}",
                        at("Target/Id"),
                        if port.is_empty() {
                            String::new()
                        } else {
                            format!(":{port}")
                        },
                        if zone.is_empty() {
                            String::new()
                        } else {
                            format!(" ({zone})")
                        },
                        state_of(description),
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" - {reason}")
                        },
                        if why.is_empty() {
                            String::new()
                        } else {
                            format!(": {why}")
                        }
                    )
                })
                .collect(),
        })
    }

    pub(super) async fn target_health(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        if self.kind() == Some("elb-target-group") {
            let health = self.read_target_health(&region, self.id()).await?;
            let mut text = self.header(
                &["ELB DescribeTargetHealth"],
                &format!("target health of target group {}", self.id()),
            );
            text.fact(
                "summary",
                &if health.total > 0 {
                    format!("{} targets: {}", health.total, health.summary)
                } else {
                    String::new()
                },
            );
            text.list(
                "targets",
                &health.lines,
                Some(health.total),
                Some("none registered"),
                None,
            );
            return Ok(self.finish(text));
        }
        let groups = self
            .read_target_groups(
                &region,
                &[("LoadBalancerArn", self.id().to_string())],
                format!("load balancer {} in {region}", self.part("name")),
            )
            .await?;
        let mut text = self.header(
            &["ELB DescribeTargetGroups", "DescribeTargetHealth"],
            &format!("target health of load balancer {}", self.id()),
        );
        if groups.is_empty() {
            text.line("target groups: none (the load balancer forwards to no target group)");
        }
        for group in groups.iter().take(MAX_TARGET_GROUPS) {
            let arn = xml_text(Some(group), "TargetGroupArn");
            let health = self.read_target_health(&region, &arn).await?;
            text.list(
                &format!(
                    "target group {} ({}{})",
                    live_text(&xml_text(Some(group), "TargetGroupName"), 100, false),
                    live_text(
                        &format!(
                            "{} {}",
                            xml_text(Some(group), "Protocol"),
                            xml_text(Some(group), "Port")
                        ),
                        50,
                        false
                    ),
                    if health.total > 0 {
                        format!("; {}", live_text(&health.summary, 200, false))
                    } else {
                        String::new()
                    }
                ),
                &health.lines,
                Some(health.total),
                Some("no targets registered"),
                None,
            );
        }
        if groups.len() > MAX_TARGET_GROUPS {
            self.notes.push(format!(
                "The load balancer has {} target groups; the first {MAX_TARGET_GROUPS} were read.",
                groups.len()
            ));
        }
        Ok(self.finish(text))
    }

    // ---- quota-usage ------------------------------------------------------------------------

    pub(super) async fn list_quotas(
        &self,
        region: &str,
        service_code: &str,
    ) -> Result<Vec<AwsQuota>, LiveReadFailure> {
        let mut quotas: Vec<AwsQuota> = Vec::new();
        let mut token = String::new();
        let not_found = {
            let (service_code, region) = (service_code.to_string(), region.to_string());
            move |error: &CloudError| {
                (error_code(&error.body) == "NoSuchResourceException").then(|| {
                    format!(
                        "Service Quotas has no quotas for the service {service_code} in {region}."
                    )
                })
            }
        };
        for _ in 0..MAX_QUOTA_PAGES {
            let mut body = json!({ "ServiceCode": service_code, "MaxResults": 100 });
            if !token.is_empty() {
                body["NextToken"] = Value::from(token.as_str());
            }
            let answer = self
                .json(
                    &AwsJsonOp {
                        service: "servicequotas",
                        region,
                        target: SERVICE_QUOTAS_TARGET,
                        json_version: "1.1",
                        permission: "servicequotas:ListServiceQuotas",
                    },
                    &body,
                    Some(&not_found),
                )
                .await?;
            for quota in read_array(answer.get("Quotas")) {
                let Some(value) = read_number(quota.get("Value")) else {
                    continue;
                };
                let metric = read_object(quota.get("UsageMetric"));
                let dimensions = read_object(metric.get("MetricDimensions"));
                let namespace = read_text(metric.get("MetricNamespace"));
                let metric_name = read_text(metric.get("MetricName"));
                let mut names: Vec<&String> = dimensions.keys().collect();
                names.sort_by(|a, b| js_compare(a, b));
                let service = read_text(quota.get("ServiceCode"));
                quotas.push(AwsQuota {
                    service_code: if service.is_empty() {
                        service_code.to_string()
                    } else {
                        service
                    },
                    code: read_text(quota.get("QuotaCode")),
                    name: read_text(quota.get("QuotaName")),
                    value,
                    unit: read_text(quota.get("Unit")),
                    usage: None,
                    metric: (!namespace.is_empty() && !metric_name.is_empty()).then(|| {
                        MetricQuery {
                            // Numbered across every service code once all are listed.
                            id: String::new(),
                            namespace,
                            metric_name,
                            dimensions: names
                                .into_iter()
                                .map(|name| Dimension {
                                    name: name.clone(),
                                    value: read_text(dimensions.get(name)),
                                })
                                .collect(),
                            statistic: "Maximum".to_string(),
                            period_seconds: 300,
                            unit: None,
                        }
                    }),
                });
            }
            let next = read_text(answer.get("NextToken"));
            if next.is_empty() || next == token {
                break;
            }
            token = next;
        }
        Ok(quotas)
    }

    pub(super) async fn quota_usage(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let codes = quota_service_codes(self.part("service"));
        let mut quotas: Vec<AwsQuota> = Vec::new();
        for code in &codes {
            for mut quota in self.list_quotas(&region, code).await? {
                if let Some(metric) = quota.metric.as_mut() {
                    metric.id = format!("q{}", quotas.len());
                }
                quotas.push(quota);
            }
        }
        let queries: Vec<MetricQuery> = quotas
            .iter()
            .filter_map(|quota| quota.metric.clone())
            .collect();
        let mut calls: Vec<&str> = vec!["Service Quotas ListServiceQuotas"];
        if !queries.is_empty() {
            let read = CloudWatch {
                clouds: self.clouds,
                keys: self.keys,
                region: &region,
                budget: self.budget,
            }
            .get_metric_data(
                &queries,
                self.at - ChronoDuration::milliseconds(HOUR_MS),
                self.at,
            )
            .await;
            let read = called("cloudwatch:GetMetricData", None, read);
            if let Some(results) = self.optional_part("Quota usage", read)? {
                calls.push("CloudWatch GetMetricData");
                for quota in &mut quotas {
                    let Some(id) = quota.metric.as_ref().map(|metric| metric.id.clone()) else {
                        continue;
                    };
                    let used = results
                        .iter()
                        .filter(|result| result.id == id)
                        .flat_map(|result| result.values.iter().copied())
                        .fold(f64::NEG_INFINITY, f64::max);
                    if used.is_finite() {
                        quota.usage = Some(used);
                    }
                }
            }
        }
        let ratio = |quota: &AwsQuota| match quota.usage {
            Some(usage) if quota.value > 0.0 => usage / quota.value,
            _ => -1.0,
        };
        quotas.sort_by(|a, b| {
            ratio(b)
                .partial_cmp(&ratio(a))
                .unwrap_or(Ordering::Equal)
                .then_with(|| js_compare(&a.name, &b.name))
        });
        let mut text = self.header(
            &calls,
            &format!(
                "the {} service quotas in {region}, for {} {}, highest usage first",
                codes.join(" and "),
                self.kind_name(),
                self.id()
            ),
        );
        text.list(
            "quotas",
            &quotas
                .iter()
                .take(limit)
                .map(|quota| {
                    let label = format!("{} ({} {})", quota.name, quota.service_code, quota.code);
                    match quota.usage {
                        Some(usage) => format!(
                            "{label}: {}",
                            live_usage(usage, quota.value, Some(quota.unit.as_str()))
                        ),
                        None => format!(
                            "{label}: limit {}{}{}",
                            format_number(quota.value),
                            if !quota.unit.is_empty() && quota.unit != "None" {
                                format!(" {}", quota.unit)
                            } else {
                                String::new()
                            },
                            if quota.metric.is_some() {
                                ", no usage in the last hour"
                            } else {
                                ", usage not reported"
                            }
                        ),
                    }
                })
                .collect::<Vec<_>>(),
            Some(quotas.len()),
            Some(&format!(
                "none: Service Quotas lists no applied quotas for {} in {region}",
                codes.join(" or ")
            )),
            None,
        );
        Ok(self.finish(text))
    }

    // ---- read-logs --------------------------------------------------------------------------

    pub(super) async fn lambda_log_groups(&mut self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let region = self.require_region()?;
        let fallback = format!("/aws/lambda/{}", self.part("functionName"));
        let read = self.read_lambda_configuration(&region).await;
        let configuration = self.optional_part("The function's own log group setting", read)?;
        let configured = read_text(
            read_object(
                configuration
                    .as_ref()
                    .and_then(|configuration| configuration.get("LoggingConfig")),
            )
            .get("LogGroup"),
        );
        Ok(vec![AwsLogGroup {
            name: if is_log_group_name(&configured) {
                configured
            } else {
                fallback
            },
            region,
        }])
    }

    pub(super) async fn ecs_log_groups(&self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let region = self.require_region()?;
        let service = self.read_ecs_service(&region).await?;
        let task_definition = read_text(service.get("taskDefinition"));
        if task_definition.is_empty() {
            return Err(LiveReadFailure::Refused(format!(
                "ECS service {} names no task definition, so it has no log groups to read.",
                self.part("name")
            )));
        }
        let not_found = not_found_in(format!(
            "task definition {} in {region}",
            last_segment(&task_definition)
        ));
        let target = format!("{ECS_TARGET_PREFIX}.DescribeTaskDefinition");
        let answer = self
            .json(
                &AwsJsonOp {
                    service: "ecs",
                    region: &region,
                    target: &target,
                    json_version: "1.1",
                    permission: "ecs:DescribeTaskDefinition",
                },
                &json!({ "taskDefinition": task_definition }),
                Some(&not_found),
            )
            .await?;
        let mut groups: Vec<AwsLogGroup> = Vec::new();
        // Only each container's log configuration is read: never its environment or secrets.
        for container in
            read_array(read_object(answer.get("taskDefinition")).get("containerDefinitions"))
        {
            let logging = read_object(container.get("logConfiguration"));
            let options = read_object(logging.get("options"));
            let name = read_text(options.get("awslogs-group"));
            let group_region = read_text(options.get("awslogs-region"));
            let group_region = if group_region.is_empty() {
                region.clone()
            } else {
                group_region
            };
            if read_text(logging.get("logDriver")) != "awslogs"
                || !is_log_group_name(&name)
                || !is_aws_region_name(&group_region)
            {
                continue;
            }
            let group = AwsLogGroup {
                name,
                region: group_region,
            };
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        if groups.is_empty() {
            return Err(LiveReadFailure::Refused(format!(
                "ECS service {}'s task definition {} sends no container's logs to CloudWatch Logs (the awslogs log driver), so there are no log lines to read here.",
                self.part("name"),
                last_segment(&task_definition)
            )));
        }
        Ok(groups)
    }

    pub(super) async fn rds_log_groups(&mut self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let region = self.require_region()?;
        let is_cluster = self.kind() == Some("rds-cluster");
        let prefix = format!(
            "/aws/rds/{}/{}/",
            if is_cluster { "cluster" } else { "instance" },
            self.part("name")
        );
        let target = format!("{LOGS_TARGET_PREFIX}.DescribeLogGroups");
        let answer = self
            .json(
                &AwsJsonOp {
                    service: "logs",
                    region: &region,
                    target: &target,
                    json_version: "1.1",
                    permission: "logs:DescribeLogGroups",
                },
                &json!({ "logGroupNamePrefix": prefix, "limit": 50 }),
                None,
            )
            .await?;
        let mut names: Vec<String> = read_array(answer.get("logGroups"))
            .iter()
            .map(|group| read_text(group.get("logGroupName")))
            .filter(|name| name.starts_with(&prefix) && is_log_group_name(name))
            .collect();
        // The error logs first: they say what broke.
        let weight = |name: &str| -> u8 {
            u8::from(!(name.ends_with("/error") || name.ends_with("/postgresql")))
        };
        names.sort_by(|a, b| weight(a).cmp(&weight(b)).then_with(|| js_compare(a, b)));
        if names.is_empty() {
            return Err(LiveReadFailure::Refused(format!(
                "The {} {} exports no logs to CloudWatch Logs (no log group starts with {prefix}), so there are no log lines to read here. Turn on its log exports to read them.",
                if is_cluster { "Aurora cluster" } else { "RDS instance" },
                self.part("name")
            )));
        }
        if names.len() > MAX_LOG_GROUPS {
            self.notes.push(format!(
                "The database exports {} logs; the first {MAX_LOG_GROUPS} were read: {}.",
                names.len(),
                names[..MAX_LOG_GROUPS].join(", ")
            ));
        }
        Ok(names
            .into_iter()
            .take(MAX_LOG_GROUPS)
            .map(|name| AwsLogGroup {
                name,
                region: region.clone(),
            })
            .collect())
    }

    /// `logGroupOfArn`: the log group a CloudWatch Logs ARN names
    /// (`arn:aws:logs:...:log-group:NAME[:*]`), or "".
    pub(super) fn log_group_of_arn(&self) -> String {
        if self.part("service") != "logs" {
            return String::new();
        }
        const MARKER: &str = ":log-group:";
        let Some(index) = self.id().find(MARKER) else {
            return String::new();
        };
        let name = &self.id()[index + MARKER.len()..];
        let name = name.strip_suffix(":*").unwrap_or(name);
        if is_log_group_name(name) {
            name.to_string()
        } else {
            String::new()
        }
    }

    pub(super) async fn log_groups(&mut self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let group_of_arn = self.log_group_of_arn();
        if !group_of_arn.is_empty() {
            return Ok(vec![AwsLogGroup {
                name: group_of_arn,
                region: self.require_region()?,
            }]);
        }
        match self.kind() {
            Some("lambda-function" | "lambda-alias") => self.lambda_log_groups().await,
            _ if self.part("service") == "lambda" && !self.part("functionName").is_empty() => {
                self.lambda_log_groups().await
            }
            Some("ecs-service") => self.ecs_log_groups().await,
            Some("rds-instance" | "rds-cluster") => self.rds_log_groups().await,
            _ => Err(LiveReadFailure::Refused(format!(
                "cloud read-logs reads the CloudWatch Logs of a Lambda function, an ECS service, an RDS instance or Aurora cluster, or a log group named by its ARN (arn:aws:logs:REGION:ACCOUNT:log-group:NAME) on AWS; {} is none of those.",
                live_text(self.id(), 200, false)
            ))),
        }
    }

    /// `filterLogPage`: one FilterLogEvents page of a group in `[start_ms, end_ms]`, oldest
    /// first, and whether more follow.
    pub(super) async fn filter_log_page(
        &self,
        group: &AwsLogGroup,
        start_ms: f64,
        end_ms: f64,
        pattern: &str,
    ) -> Result<(Vec<AwsLogEvent>, bool), LiveReadFailure> {
        let mut body = json!({
            "logGroupName": group.name,
            "startTime": start_ms.floor() as i64,
            "endTime": end_ms.ceil() as i64,
            "limit": LOG_PAGE_EVENTS,
        });
        if !pattern.is_empty() {
            body["filterPattern"] = Value::from(pattern);
        }
        let not_found = not_found_in(format!("log group {} in {}", group.name, group.region));
        let target = format!("{LOGS_TARGET_PREFIX}.FilterLogEvents");
        let answer = self
            .json(
                &AwsJsonOp {
                    service: "logs",
                    region: &group.region,
                    target: &target,
                    json_version: "1.1",
                    permission: "logs:FilterLogEvents",
                },
                &body,
                Some(&not_found),
            )
            .await?;
        let mut events: Vec<AwsLogEvent> = read_array(answer.get("events"))
            .iter()
            .map(|event| AwsLogEvent {
                time_ms: read_number(event.get("timestamp")).unwrap_or(f64::NAN),
                group: group.name.clone(),
                stream: read_text(event.get("logStreamName")),
                // Cut here: a CloudWatch event can be 256 KB, and only its start is shown.
                message: match event.get("message") {
                    Some(Value::String(message)) => {
                        slice_whole(message, LIVE_READ_MAX_LOG_LINE_LENGTH * 2).to_string()
                    }
                    _ => String::new(),
                },
                id: read_text(event.get("eventId")),
            })
            .filter(|event| event.time_ms.is_finite())
            .collect();
        events.sort_by(|a, b| a.time_ms.partial_cmp(&b.time_ms).unwrap_or(Ordering::Equal));
        Ok((events, !read_text(answer.get("nextToken")).is_empty()))
    }

    /// `readNewestLogEvents`: the newest `limit` lines of one group in `[start_ms, end_ms]`.
    ///
    /// FilterLogEvents lists a stretch oldest first, a page at a time, so the stretch is read
    /// once whole; when it holds more than a page, it is read again from its end, in windows
    /// sized by how dense the first page was (narrowed when one still holds more than a page,
    /// widened as they come back short), until `limit` lines are found or the first page's end
    /// is reached. Not complete when the request budget stopped the read, or a one-second window
    /// held more than a page.
    pub(super) async fn read_newest_log_events(
        &self,
        group: &AwsLogGroup,
        start_ms: f64,
        end_ms: f64,
        pattern: &str,
        limit: usize,
    ) -> Result<(Vec<AwsLogEvent>, bool), LiveReadFailure> {
        let mut found: Vec<AwsLogEvent> = Vec::new();
        let mut complete = true;
        match self
            .read_newest_pages(
                &LogPageWindow {
                    group,
                    start_ms,
                    end_ms,
                    pattern,
                    limit,
                },
                &mut found,
                &mut complete,
            )
            .await
        {
            Ok(()) => {}
            Err(LiveReadFailure::BudgetSpent) => complete = false,
            Err(other) => return Err(other),
        }
        Ok((Self::newest(found, limit), complete))
    }

    pub(super) async fn read_newest_pages(
        &self,
        window: &LogPageWindow<'_>,
        found: &mut Vec<AwsLogEvent>,
        complete: &mut bool,
    ) -> Result<(), LiveReadFailure> {
        let LogPageWindow {
            group,
            start_ms,
            end_ms,
            pattern,
            limit,
        } = *window;
        let (first, more) = self
            .filter_log_page(group, start_ms, end_ms, pattern)
            .await?;
        let first_count = first.len();
        let covered_until = first.last().map_or(start_ms, |event| event.time_ms);
        found.extend(first);
        if !more {
            return Ok(());
        }
        let density = first_count as f64 / (covered_until - start_ms).max(1.0);
        let rest = end_ms - covered_until;
        let mut width = MIN_LOG_WINDOW_MS.max(rest.min(if density > 0.0 {
            ((2 * limit) as f64 / density).ceil()
        } else {
            rest
        }));
        let mut window_end = end_ms;
        let mut newer = 0usize;
        while window_end > covered_until && newer < limit {
            let window_start = covered_until.max(window_end - width);
            let (page, page_more) = self
                .filter_log_page(group, window_start, window_end, pattern)
                .await?;
            if page_more && window_end - window_start > MIN_LOG_WINDOW_MS {
                width = MIN_LOG_WINDOW_MS.max(((window_end - window_start) / 4.0).floor());
                continue;
            }
            if page_more {
                *complete = false;
            }
            newer += page.len();
            found.extend(page);
            window_end = window_start;
            width *= 2.0;
        }
        Ok(())
    }

    /// `newest`: the newest `limit` of some events, newest first, each once.
    pub(super) fn newest(mut events: Vec<AwsLogEvent>, limit: usize) -> Vec<AwsLogEvent> {
        events.sort_by(|a, b| b.time_ms.partial_cmp(&a.time_ms).unwrap_or(Ordering::Equal));
        let mut seen: HashSet<String> = HashSet::new();
        events
            .into_iter()
            .filter(|event| {
                let key = if event.id.is_empty() {
                    format!(
                        "{}|{}|{}|{}",
                        event.group,
                        event.stream,
                        js_number(event.time_ms),
                        event.message
                    )
                } else {
                    event.id.clone()
                };
                seen.insert(key)
            })
            .take(limit)
            .collect()
    }

    pub(super) async fn read_logs(&mut self) -> Result<String, LiveReadFailure> {
        let minutes = self.integer_flag("minutes", CLOUD_DEFAULT_LOG_MINUTES);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let filter = self.text_flag("filter");
        let groups = self.log_groups().await?;
        let end_ms = self.at.timestamp_millis() as f64;
        let start_ms = end_ms - f64::from(minutes) * 60.0 * 1000.0;
        let pattern = if filter.is_empty() {
            String::new()
        } else {
            to_aws_filter_pattern(&filter)
        };
        let mut events: Vec<AwsLogEvent> = Vec::new();
        let mut complete = true;
        for group in &groups {
            let (read, read_complete) = self
                .read_newest_log_events(group, start_ms, end_ms, &pattern, limit)
                .await?;
            events.extend(read);
            complete = complete && read_complete;
        }
        let newest = Self::newest(events, limit);
        let span = format!(
            "the last {minutes} minute{}",
            if minutes == 1 { "" } else { "s" }
        );
        let mut text = self.header(
            &["CloudWatch Logs FilterLogEvents"],
            &format!(
                "log lines of {} {} from {}, {span}{}, newest first",
                self.kind_name(),
                self.id(),
                groups
                    .iter()
                    .map(|group| group.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(", containing \"{filter}\"")
                }
            ),
        );
        text.list(
            "lines",
            &newest
                .iter()
                .map(|event| {
                    let place = [
                        if groups.len() > 1 {
                            event.group.clone()
                        } else {
                            String::new()
                        },
                        live_text(&event.stream, 80, false),
                    ]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                    format!(
                        "{}{} {}",
                        live_time_ms(event.time_ms, true),
                        if place.is_empty() {
                            String::new()
                        } else {
                            format!(" [{place}]")
                        },
                        live_text(&event.message, LIVE_READ_MAX_LOG_LINE_LENGTH, true)
                    )
                })
                .collect::<Vec<_>>(),
            None,
            Some(&format!(
                "none in {span}{}",
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(" containing \"{filter}\"")
                }
            )),
            Some(LIVE_READ_MAX_LOG_LINE_LENGTH + 200),
        );
        if !complete {
            self.notes.push("The read stopped at its request limit, or a second of the log held more lines than one page: lines may be missing between the ones shown. Narrow --minutes or add --filter to read fewer.".to_string());
        }
        Ok(self.finish(text))
    }
}
