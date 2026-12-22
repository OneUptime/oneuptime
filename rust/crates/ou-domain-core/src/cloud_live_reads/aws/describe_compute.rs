use super::*;

impl AwsLiveRead<'_> {
    // ---- describe ---------------------------------------------------------------------------

    pub(super) async fn describe(&mut self) -> Result<String, LiveReadFailure> {
        match self.kind() {
            Some("ecs-service") => self.describe_ecs_service().await,
            Some("ec2-instance") => self.describe_ec2_instance().await,
            Some("rds-instance") => self.describe_rds_instance().await,
            Some("rds-cluster") => self.describe_rds_cluster().await,
            Some("autoscaling-group") => self.describe_auto_scaling_group().await,
            Some("lambda-function" | "lambda-alias") => self.describe_lambda().await,
            Some("sqs-queue") => self.describe_sqs_queue().await,
            Some("elb-target-group") => self.describe_target_group().await,
            Some("elb-load-balancer") => self.describe_load_balancer().await,
            // A Lambda function's version ARN (function:name:3) is read like its function.
            _ if self.part("service") == "lambda" && !self.part("functionName").is_empty() => {
                self.describe_lambda().await
            }
            _ => self.describe_stored_copy(),
        }
    }

    pub(super) async fn read_ecs_service(&self, region: &str) -> Result<Value, LiveReadFailure> {
        let cluster = self.part("cluster").to_string();
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("ECS cluster {cluster} in {region}"));
        let target = format!("{ECS_TARGET_PREFIX}.DescribeServices");
        let answer = self
            .json(
                &AwsJsonOp {
                    service: "ecs",
                    region,
                    target: &target,
                    json_version: "1.1",
                    permission: "ecs:DescribeServices",
                },
                &json!({ "cluster": cluster, "services": [name] }),
                Some(&not_found),
            )
            .await?;
        let service = read_array(answer.get("services"))
            .iter()
            .find(|candidate| read_text(candidate.get("serviceName")) == name)
            .cloned();
        match service {
            Some(service) => Ok(service),
            None => {
                let reason = read_text(
                    read_array(answer.get("failures"))
                        .first()
                        .and_then(|failure| failure.get("reason")),
                );
                Err(LiveReadFailure::NotFound(format!(
                    "AWS has no ECS service {name} in cluster {cluster} ({region}){}: it may have been deleted or renamed since OneUptime listed it.",
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", live_text(&reason, 100, false))
                    }
                )))
            }
        }
    }

    /// `ecsEvents`: a service's events with a time and words, newest first.
    pub(super) fn ecs_events(service: &Value) -> Vec<(f64, String)> {
        let mut events: Vec<(f64, String)> = read_array(service.get("events"))
            .iter()
            .map(|event| {
                (
                    read_aws_timestamp(event.get("createdAt")),
                    read_text(event.get("message")),
                )
            })
            .filter(|(time, message)| time.is_finite() && !message.is_empty())
            .collect();
        events.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
        events
    }

    /// `ecsDeployment`: "PRIMARY ecs-svc/1: task definition web:42, desired 4, running 3, ...".
    pub(super) fn ecs_deployment(deployment: &Value) -> String {
        let count = |key: &str| format_number(read_number(deployment.get(key)).unwrap_or(0.0));
        let mut parts = vec![
            format!(
                "task definition {}",
                last_segment(&read_text(deployment.get("taskDefinition")))
            ),
            format!("desired {}", count("desiredCount")),
            format!("running {}", count("runningCount")),
            format!("pending {}", count("pendingCount")),
        ];
        if let Some(failed) =
            read_number(deployment.get("failedTasks")).filter(|failed| *failed != 0.0)
        {
            parts.push(format!("failed tasks {}", format_number(failed)));
        }
        let rollout = read_text(deployment.get("rolloutState"));
        let rollout_reason = read_text(deployment.get("rolloutStateReason"));
        if !rollout.is_empty() {
            parts.push(format!(
                "rollout {rollout}{}",
                if rollout_reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", live_text(&rollout_reason, 300, false))
                }
            ));
        }
        let created = live_time_ms(read_aws_timestamp(deployment.get("createdAt")), false);
        let updated = live_time_ms(read_aws_timestamp(deployment.get("updatedAt")), false);
        if !created.is_empty() {
            parts.push(format!("created {created}"));
        }
        if !updated.is_empty() {
            parts.push(format!("updated {updated}"));
        }
        let status = read_text(deployment.get("status"));
        format!(
            "{} {}: {}",
            if status.is_empty() {
                "deployment"
            } else {
                status.as_str()
            },
            read_text(deployment.get("id")),
            parts.join(", ")
        )
    }

    pub(super) async fn describe_ecs_service(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let service = self.read_ecs_service(&region).await?;
        let mut text = self.header(
            &["ECS DescribeServices"],
            &format!("ECS service {}", self.id()),
        );
        let count = |key: &str| format_number(read_number(service.get(key)).unwrap_or(0.0));
        text.fact_value("status", service.get("status"));
        text.fact(
            "tasks",
            &format!(
                "desired {}, running {}, pending {}",
                count("desiredCount"),
                count("runningCount"),
                count("pendingCount")
            ),
        );
        text.fact_value("task definition", service.get("taskDefinition"));
        let launch_type = read_text(service.get("launchType"));
        let launch_type = if launch_type.is_empty() {
            read_array(service.get("capacityProviderStrategy"))
                .iter()
                .map(|strategy| {
                    format!(
                        "{} weight {}",
                        read_text(strategy.get("capacityProvider")),
                        format_number(read_number(strategy.get("weight")).unwrap_or(0.0))
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            launch_type
        };
        text.fact("launch type", &launch_type);
        text.fact_value("platform version", service.get("platformVersion"));
        text.fact_value("scheduling", service.get("schedulingStrategy"));
        let breaker = read_object(
            read_object(service.get("deploymentConfiguration")).get("deploymentCircuitBreaker"),
        );
        if let Some(Value::Bool(enabled)) = breaker.get("enable") {
            text.fact(
                "deployment circuit breaker",
                &if *enabled {
                    format!(
                        "on{}",
                        if breaker.get("rollback") == Some(&Value::Bool(true)) {
                            ", rolls back a failed deployment"
                        } else {
                            ""
                        }
                    )
                } else {
                    "off".to_string()
                },
            );
        }
        if let Some(grace) = read_number(service.get("healthCheckGracePeriodSeconds")) {
            text.fact(
                "health check grace period",
                &format!("{}s", format_number(grace)),
            );
        }
        let load_balancers = read_array(service.get("loadBalancers"));
        text.list(
            "load balancers",
            &load_balancers
                .iter()
                .take(DESCRIBE_MAX_ITEMS)
                .map(|balancer| {
                    let target_group = read_text(balancer.get("targetGroupArn"));
                    format!(
                        "{} to container {}:{}",
                        if target_group.is_empty() {
                            read_text(balancer.get("loadBalancerName"))
                        } else {
                            target_group
                        },
                        read_text(balancer.get("containerName")),
                        format_number(read_number(balancer.get("containerPort")).unwrap_or(0.0))
                    )
                })
                .collect::<Vec<_>>(),
            Some(load_balancers.len()),
            None,
            None,
        );
        let deployments = read_array(service.get("deployments"));
        text.list(
            "deployments",
            &deployments
                .iter()
                .take(DESCRIBE_MAX_ITEMS)
                .map(Self::ecs_deployment)
                .collect::<Vec<_>>(),
            Some(deployments.len()),
            None,
            None,
        );
        let events = Self::ecs_events(&service);
        text.list(
            "newest events",
            &events
                .iter()
                .take(DESCRIBE_MAX_EVENTS)
                .map(|(time, message)| format!("{} {message}", live_time_ms(*time, false)))
                .collect::<Vec<_>>(),
            Some(events.len()),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    pub(super) async fn describe_ec2_instance(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let instance_id = self.part("instanceId").to_string();
        let not_found = not_found_in(format!("EC2 instance {instance_id} in {region}"));
        let root = self
            .query(
                "ec2",
                "DescribeInstances",
                EC2_VERSION,
                &region,
                &[("InstanceId.1", instance_id.clone())],
                Some(&not_found),
            )
            .await?;
        let mut instance: Option<&AwsXmlElement> = None;
        if let Some(reservations) = xml_find(Some(&root), "reservationSet") {
            for reservation in &reservations.children {
                for candidate in xml_list(Some(reservation), "instancesSet") {
                    if xml_text(Some(candidate), "instanceId") == instance_id {
                        instance = Some(candidate);
                    }
                }
            }
        }
        let Some(instance) = instance else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no EC2 instance {instance_id} in {region}: it may have been terminated since OneUptime listed it."
            )));
        };
        let status_read = self
            .query(
                "ec2",
                "DescribeInstanceStatus",
                EC2_VERSION,
                &region,
                &[
                    ("InstanceId.1", instance_id.clone()),
                    ("IncludeAllInstances", "true".to_string()),
                ],
                None,
            )
            .await;
        let status: Option<AwsXmlElement> = self
            .optional_part("Status checks", status_read)?
            .and_then(|answer| {
                xml_list(Some(&answer), "instanceStatusSet")
                    .iter()
                    .find(|item| xml_text(Some(item), "instanceId") == instance_id)
                    .cloned()
            });
        let mut tags: Map<String, Value> = Map::new();
        for tag in xml_list(Some(instance), "tagSet") {
            let key = xml_text(Some(tag), "key");
            if !key.is_empty() {
                tags.insert(key, Value::from(xml_text(Some(tag), "value")));
            }
        }
        let calls: &[&str] = if status.is_some() {
            &["EC2 DescribeInstances", "DescribeInstanceStatus"]
        } else {
            &["EC2 DescribeInstances"]
        };
        let mut text = self.header(calls, &format!("EC2 instance {}", self.id()));
        let at = |path: &str| xml_text(Some(instance), path);
        text.fact_value("name", tags.get("Name"));
        let reason = at("stateReason/message");
        text.fact(
            "state",
            &format!(
                "{}{}",
                at("instanceState/name"),
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                }
            ),
        );
        text.fact("state changed", &at("reason"));
        text.fact("instance type", &at("instanceType"));
        text.fact("availability zone", &at("placement/availabilityZone"));
        text.fact("launched", &live_time(&at("launchTime"), false));
        text.fact("lifecycle", &at("instanceLifecycle"));
        text.fact("private IP", &at("privateIpAddress"));
        text.fact("public IP", &at("ipAddress"));
        text.fact("image", &at("imageId"));
        text.fact("platform", &at("platformDetails"));
        text.fact("architecture", &at("architecture"));
        text.fact("VPC", &at("vpcId"));
        text.fact("subnet", &at("subnetId"));
        text.fact("detailed monitoring", &at("monitoring/state"));
        if let Some(status) = status.as_ref() {
            let check = |path: &str| {
                let failing: Vec<String> = xml_list(Some(status), &format!("{path}/details"))
                    .iter()
                    .filter(|detail| xml_text(Some(detail), "status") != "passed")
                    .map(|detail| {
                        let since = live_time(&xml_text(Some(detail), "impairedSince"), false);
                        format!(
                            "{} {}{}",
                            xml_text(Some(detail), "name"),
                            xml_text(Some(detail), "status"),
                            if since.is_empty() {
                                String::new()
                            } else {
                                format!(" since {since}")
                            }
                        )
                    })
                    .collect();
                let state = xml_text(Some(status), &format!("{path}/status"));
                format!(
                    "{}{}",
                    if state.is_empty() {
                        "unknown".to_string()
                    } else {
                        state
                    },
                    if failing.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", failing.join(", "))
                    }
                )
            };
            text.fact(
                "status checks",
                &format!(
                    "system {}, instance {}{}",
                    check("systemStatus"),
                    check("instanceStatus"),
                    if xml_text(Some(status), "attachedEbsStatus/status").is_empty() {
                        String::new()
                    } else {
                        format!(", attached EBS {}", check("attachedEbsStatus"))
                    }
                ),
            );
            text.list(
                "scheduled events",
                &xml_list(Some(status), "eventsSet")
                    .iter()
                    .map(|event| {
                        let not_before = xml_text(Some(event), "notBefore");
                        format!(
                            "{}: {}{}",
                            xml_text(Some(event), "code"),
                            xml_text(Some(event), "description"),
                            if not_before.is_empty() {
                                String::new()
                            } else {
                                format!(", not before {}", live_time(&not_before, false))
                            }
                        )
                    })
                    .collect::<Vec<_>>(),
                None,
                None,
                None,
            );
        }
        text.list(
            "tags",
            &live_entries(Some(&tags), MAX_TAGS),
            Some(tags.len()),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    /// `leafValues`: the leaf values of an element as "name: value" items (pending modified
    /// values).
    pub(super) fn leaf_values(element: Option<&AwsXmlElement>) -> Vec<String> {
        element
            .map(|element| element.children.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|child| child.children.is_empty() && !child.text.is_empty())
            .map(|child| format!("{}: {}", child.name, child.text))
            .collect()
    }

    pub(super) fn texts(items: &[AwsXmlElement]) -> Vec<String> {
        items.iter().map(|item| item.text.clone()).collect()
    }

    pub(super) async fn describe_rds_instance(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("RDS instance {name} in {region}"));
        let root = self
            .query(
                "rds",
                "DescribeDBInstances",
                RDS_VERSION,
                &region,
                &[("DBInstanceIdentifier", name.clone())],
                Some(&not_found),
            )
            .await?;
        let Some(instance) =
            xml_find(Some(&root), "DBInstances").and_then(|found| found.children.first())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no RDS instance {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(instance), path);
        let mut text = self.header(
            &["RDS DescribeDBInstances"],
            &format!("RDS instance {}", self.id()),
        );
        text.fact("status", &at("DBInstanceStatus"));
        text.fact("class", &at("DBInstanceClass"));
        text.fact(
            "engine",
            &format!("{} {}", at("Engine"), at("EngineVersion")),
        );
        text.fact("Multi-AZ", &at("MultiAZ"));
        text.fact("availability zone", &at("AvailabilityZone"));
        text.fact(
            "standby availability zone",
            &at("SecondaryAvailabilityZone"),
        );
        let address = at("Endpoint/Address");
        text.fact(
            "endpoint",
            &if address.is_empty() {
                String::new()
            } else {
                format!("{address}:{}", at("Endpoint/Port"))
            },
        );
        let allocated = at("AllocatedStorage");
        text.fact(
            "storage",
            &if allocated.is_empty() {
                String::new()
            } else {
                let iops = at("Iops");
                let max = at("MaxAllocatedStorage");
                format!(
                    "{} {allocated} GiB{}{}",
                    at("StorageType"),
                    if iops.is_empty() {
                        String::new()
                    } else {
                        format!(", {iops} IOPS")
                    },
                    if max.is_empty() {
                        String::new()
                    } else {
                        format!(", grows to {max} GiB")
                    }
                )
            },
        );
        text.fact("cluster", &at("DBClusterIdentifier"));
        text.fact("replica of", &at("ReadReplicaSourceDBInstanceIdentifier"));
        text.list(
            "read replicas",
            &Self::texts(xml_list(Some(instance), "ReadReplicaDBInstanceIdentifiers")),
            None,
            None,
            None,
        );
        text.list(
            "status details",
            &xml_list(Some(instance), "StatusInfos")
                .iter()
                .map(|info| {
                    let message = xml_text(Some(info), "Message");
                    format!(
                        "{}: {}{}{}",
                        xml_text(Some(info), "StatusType"),
                        xml_text(Some(info), "Status"),
                        if xml_text(Some(info), "Normal") == "false" {
                            " (not normal)"
                        } else {
                            ""
                        },
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(" - {message}")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        text.list(
            "pending changes",
            &Self::leaf_values(xml_find(Some(instance), "PendingModifiedValues")),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("InstanceCreateTime"), false));
        text.fact(
            "latest restorable time",
            &live_time(&at("LatestRestorableTime"), false),
        );
        text.fact("maintenance window", &at("PreferredMaintenanceWindow"));
        text.fact("deletion protection", &at("DeletionProtection"));
        Ok(self.finish(text))
    }

    pub(super) async fn describe_rds_cluster(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("Aurora cluster {name} in {region}"));
        let root = self
            .query(
                "rds",
                "DescribeDBClusters",
                RDS_VERSION,
                &region,
                &[("DBClusterIdentifier", name.clone())],
                Some(&not_found),
            )
            .await?;
        let Some(cluster) =
            xml_find(Some(&root), "DBClusters").and_then(|found| found.children.first())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no Aurora cluster {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(cluster), path);
        let mut text = self.header(
            &["RDS DescribeDBClusters"],
            &format!("Aurora cluster {}", self.id()),
        );
        text.fact("status", &at("Status"));
        let mode = at("EngineMode");
        text.fact(
            "engine",
            &format!(
                "{} {}{}",
                at("Engine"),
                at("EngineVersion"),
                if mode.is_empty() {
                    String::new()
                } else {
                    format!(" ({mode})")
                }
            ),
        );
        text.fact("Multi-AZ", &at("MultiAZ"));
        text.fact("writer endpoint", &at("Endpoint"));
        text.fact("reader endpoint", &at("ReaderEndpoint"));
        text.fact("port", &at("Port"));
        text.list(
            "members",
            &xml_list(Some(cluster), "DBClusterMembers")
                .iter()
                .map(|member| {
                    let tier = xml_text(Some(member), "PromotionTier");
                    format!(
                        "{}: {}{}",
                        xml_text(Some(member), "DBInstanceIdentifier"),
                        if xml_text(Some(member), "IsClusterWriter") == "true" {
                            "writer"
                        } else {
                            "reader"
                        },
                        if tier.is_empty() {
                            String::new()
                        } else {
                            format!(", promotion tier {tier}")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        let scaling = at("ServerlessV2ScalingConfiguration/MinCapacity");
        if !scaling.is_empty() {
            text.fact(
                "Serverless v2 capacity",
                &format!(
                    "{scaling} to {} ACUs",
                    at("ServerlessV2ScalingConfiguration/MaxCapacity")
                ),
            );
        }
        text.fact("capacity", &at("Capacity"));
        text.list(
            "availability zones",
            &Self::texts(xml_list(Some(cluster), "AvailabilityZones")),
            None,
            None,
            None,
        );
        text.list(
            "pending changes",
            &Self::leaf_values(xml_find(Some(cluster), "PendingModifiedValues")),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("ClusterCreateTime"), false));
        text.fact(
            "latest restorable time",
            &live_time(&at("LatestRestorableTime"), false),
        );
        Ok(self.finish(text))
    }

    pub(super) async fn describe_auto_scaling_group(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let root = self
            .query(
                "autoscaling",
                "DescribeAutoScalingGroups",
                AUTOSCALING_VERSION,
                &region,
                &[("AutoScalingGroupNames.member.1", name.clone())],
                None,
            )
            .await?;
        let Some(group) = xml_find(Some(&root), "AutoScalingGroups").and_then(|found| {
            found
                .children
                .iter()
                .find(|candidate| xml_text(Some(candidate), "AutoScalingGroupName") == name)
        }) else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no Auto Scaling group {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(group), path);
        let mut text = self.header(
            &["Auto Scaling DescribeAutoScalingGroups"],
            &format!("Auto Scaling group {}", self.id()),
        );
        text.fact(
            "capacity",
            &format!(
                "desired {}, minimum {}, maximum {}",
                at("DesiredCapacity"),
                at("MinSize"),
                at("MaxSize")
            ),
        );
        text.fact("status", &at("Status"));
        let health_check = at("HealthCheckType");
        text.fact(
            "health check",
            &if health_check.is_empty() {
                String::new()
            } else {
                format!(
                    "{health_check}, grace period {}s",
                    at("HealthCheckGracePeriod")
                )
            },
        );
        let template = at("LaunchTemplate/LaunchTemplateName");
        text.fact(
            "launch template",
            &if template.is_empty() {
                at("MixedInstancesPolicy/LaunchTemplate/LaunchTemplateSpecification/LaunchTemplateName")
            } else {
                format!("{template} version {}", at("LaunchTemplate/Version"))
            },
        );
        text.fact("launch configuration", &at("LaunchConfigurationName"));
        text.list(
            "availability zones",
            &Self::texts(xml_list(Some(group), "AvailabilityZones")),
            None,
            None,
            None,
        );
        let target_groups = xml_list(Some(group), "TargetGroupARNs");
        text.list(
            "target groups",
            &Self::texts(&target_groups[..target_groups.len().min(DESCRIBE_MAX_ITEMS)]),
            Some(target_groups.len()),
            None,
            None,
        );
        let instances = xml_list(Some(group), "Instances");
        text.list(
            "instances",
            &instances
                .iter()
                .take(DESCRIBE_MAX_INSTANCES)
                .map(|instance| {
                    format!(
                        "{} ({}): {}, {}{}",
                        xml_text(Some(instance), "InstanceId"),
                        xml_text(Some(instance), "AvailabilityZone"),
                        xml_text(Some(instance), "LifecycleState"),
                        xml_text(Some(instance), "HealthStatus"),
                        if xml_text(Some(instance), "ProtectedFromScaleIn") == "true" {
                            ", protected from scale-in"
                        } else {
                            ""
                        }
                    )
                })
                .collect::<Vec<_>>(),
            Some(instances.len()),
            None,
            None,
        );
        text.list(
            "suspended processes",
            &xml_list(Some(group), "SuspendedProcesses")
                .iter()
                .map(|process| {
                    let reason = xml_text(Some(process), "SuspensionReason");
                    format!(
                        "{}{}",
                        xml_text(Some(process), "ProcessName"),
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" ({reason})")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("CreatedTime"), false));
        Ok(self.finish(text))
    }
}
