use super::*;

impl AwsLiveRead<'_> {
    /// `lambdaQualifier`: the version or alias a Lambda ARN names after the function, or "".
    pub(super) fn lambda_qualifier(&self) -> String {
        let alias = self.part("alias");
        if !alias.is_empty() {
            return alias.to_string();
        }
        let marker = format!(":function:{}:", self.part("functionName"));
        match self.id().find(&marker) {
            Some(index) => self.id()[index + marker.len()..].to_string(),
            None => String::new(),
        }
    }

    pub(super) async fn read_lambda_configuration(
        &self,
        region: &str,
    ) -> Result<Value, LiveReadFailure> {
        let function_name = self.part("functionName").to_string();
        let qualifier = self.lambda_qualifier();
        let not_found = not_found_in(format!(
            "Lambda function {function_name}{} in {region}",
            if qualifier.is_empty() {
                String::new()
            } else {
                format!(":{qualifier}")
            }
        ));
        let query: Vec<(&str, String)> = if qualifier.is_empty() {
            Vec::new()
        } else {
            vec![("Qualifier", qualifier.clone())]
        };
        let path = format!("/2015-03-31/functions/{function_name}/configuration");
        self.rest_get(
            &AwsRestOp {
                service: "lambda",
                region,
                path: &path,
                permission: "lambda:GetFunctionConfiguration",
                step: "GetFunctionConfiguration request",
            },
            &query,
            Some(&not_found),
        )
        .await
    }

    pub(super) async fn describe_lambda(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let function_name = self.part("functionName").to_string();
        let alias = self.part("alias").to_string();
        let configuration = self.read_lambda_configuration(&region).await?;
        let mut calls: Vec<&str> = vec!["Lambda GetFunctionConfiguration"];
        let alias_answer = if alias.is_empty() {
            None
        } else {
            let not_found = not_found_in(format!(
                "Lambda alias {alias} of {function_name} in {region}"
            ));
            let alias_path = format!("/2015-03-31/functions/{function_name}/aliases/{alias}");
            Some(
                self.rest_get(
                    &AwsRestOp {
                        service: "lambda",
                        region: &region,
                        path: &alias_path,
                        permission: "lambda:GetAlias",
                        step: "GetAlias request",
                    },
                    &[],
                    Some(&not_found),
                )
                .await?,
            )
        };
        if alias_answer.is_some() {
            calls.push("GetAlias");
        }
        let concurrency_path = format!("/2019-09-30/functions/{function_name}/concurrency");
        let concurrency_read = self
            .rest_get(
                &AwsRestOp {
                    service: "lambda",
                    region: &region,
                    path: &concurrency_path,
                    permission: "lambda:GetFunctionConcurrency",
                    step: "GetFunctionConcurrency request",
                },
                &[],
                None,
            )
            .await;
        let concurrency = self.optional_part("Reserved concurrency", concurrency_read)?;
        if concurrency.is_some() {
            calls.push("GetFunctionConcurrency");
        }
        let mut text = self.header(
            &calls,
            &format!(
                "{} {}",
                if alias.is_empty() {
                    "Lambda function"
                } else {
                    "Lambda alias"
                },
                self.id()
            ),
        );
        if let Some(alias_answer) = alias_answer.as_ref() {
            let weights = read_object(
                read_object(alias_answer.get("RoutingConfig")).get("AdditionalVersionWeights"),
            );
            text.fact_value(
                "alias points to version",
                alias_answer.get("FunctionVersion"),
            );
            text.fact(
                "alias also routes",
                &js_keys(weights)
                    .into_iter()
                    .take(DESCRIBE_MAX_ITEMS)
                    .map(|version| {
                        let weight = read_number(weights.get(version)).unwrap_or(0.0);
                        format!(
                            "{}% to version {version}",
                            js_number(js_round(weight * 1000.0) / 10.0)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            text.fact_value("alias description", alias_answer.get("Description"));
        }
        let field = |key: &str| read_text(configuration.get(key));
        let state_reason = field("StateReason");
        text.fact(
            "state",
            &format!(
                "{}{}",
                field("State"),
                if state_reason.is_empty() {
                    String::new()
                } else {
                    let code = field("StateReasonCode");
                    format!(
                        " ({}: {state_reason})",
                        if code.is_empty() {
                            "reason"
                        } else {
                            code.as_str()
                        }
                    )
                }
            ),
        );
        let update_reason = field("LastUpdateStatusReason");
        text.fact(
            "last update",
            &format!(
                "{}{}",
                field("LastUpdateStatus"),
                if update_reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({update_reason})")
                }
            ),
        );
        let runtime = field("Runtime");
        text.fact(
            "runtime",
            &if !runtime.is_empty() {
                runtime
            } else if field("PackageType") == "Image" {
                "container image".to_string()
            } else {
                String::new()
            },
        );
        text.fact_value("handler", configuration.get("Handler"));
        text.fact_value("version", configuration.get("Version"));
        text.fact("last modified", &live_time(&field("LastModified"), false));
        let memory = read_number(configuration.get("MemorySize"));
        let timeout = read_number(configuration.get("Timeout"));
        let storage = read_number(read_object(configuration.get("EphemeralStorage")).get("Size"));
        text.fact(
            "memory",
            &memory.map_or_else(String::new, |memory| {
                format!("{} MB", format_number(memory))
            }),
        );
        text.fact(
            "timeout",
            &timeout.map_or_else(String::new, |timeout| {
                format!("{}s", format_number(timeout))
            }),
        );
        text.fact(
            "ephemeral storage",
            &storage.map_or_else(String::new, |storage| {
                format!("{} MB", format_number(storage))
            }),
        );
        text.fact(
            "architectures",
            &read_array(configuration.get("Architectures"))
                .iter()
                .map(|architecture| read_text(Some(architecture)))
                .collect::<Vec<_>>()
                .join(", "),
        );
        text.fact(
            "code size",
            &read_number(configuration.get("CodeSize"))
                .map_or_else(String::new, |size| format!("{} bytes", format_number(size))),
        );
        let layers = read_array(configuration.get("Layers")).len();
        if layers > 0 {
            text.fact("layers", &layers.to_string());
        }
        let logging = read_object(configuration.get("LoggingConfig"));
        let log_group = read_text(logging.get("LogGroup"));
        let log_format = read_text(logging.get("LogFormat"));
        text.fact(
            "log group",
            &if log_group.is_empty() {
                String::new()
            } else if log_format.is_empty() {
                log_group
            } else {
                format!("{log_group} ({log_format})")
            },
        );
        let vpc = read_object(configuration.get("VpcConfig"));
        let vpc_id = read_text(vpc.get("VpcId"));
        text.fact(
            "VPC",
            &if vpc_id.is_empty() {
                String::new()
            } else {
                format!(
                    "{vpc_id}, {} subnets",
                    read_array(vpc.get("SubnetIds")).len()
                )
            },
        );
        text.fact_value(
            "dead-letter target",
            read_object(configuration.get("DeadLetterConfig")).get("TargetArn"),
        );
        text.fact_value(
            "tracing",
            read_object(configuration.get("TracingConfig")).get("Mode"),
        );
        if let Some(concurrency) = concurrency.as_ref() {
            text.fact(
                "reserved concurrency",
                &read_number(concurrency.get("ReservedConcurrentExecutions")).map_or_else(
                    || "none (it runs on the account's unreserved concurrency)".to_string(),
                    format_number,
                ),
            );
        }
        Ok(self.finish(text))
    }

    pub(super) async fn describe_sqs_queue(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let queue_name = self.part("queueName").to_string();
        let account_id = if self.target.resource.account_id.is_empty() {
            self.target.account_id.clone()
        } else {
            self.target.resource.account_id.clone()
        };
        let not_found = not_found_in(format!("SQS queue {queue_name} in {region}"));
        let answer = self
            .json(
                &AwsJsonOp {
                    service: "sqs",
                    region: &region,
                    target: SQS_GET_ATTRIBUTES_TARGET,
                    json_version: "1.0",
                    permission: "sqs:GetQueueAttributes",
                },
                &json!({
                    "QueueUrl": format!("https://{}/{account_id}/{queue_name}", aws_host("sqs", &region)),
                    "AttributeNames": ["All"],
                }),
                Some(&not_found),
            )
            .await?;
        let attributes = read_object(answer.get("Attributes"));
        let attribute = |key: &str| read_text(attributes.get(key));
        let seconds = |key: &str| {
            read_number(attributes.get(key))
                .map_or_else(String::new, |value| format!("{}s", format_number(value)))
        };
        let timestamp = |key: &str| {
            read_number(attributes.get(key))
                .map_or_else(String::new, |value| live_time_ms(value * 1000.0, false))
        };
        let or_zero = |key: &str| {
            let value = attribute(key);
            if value.is_empty() {
                "0".to_string()
            } else {
                value
            }
        };
        let mut text = self.header(
            &["SQS GetQueueAttributes"],
            &format!("SQS queue {}", self.id()),
        );
        text.fact(
            "messages",
            &format!(
                "visible {}, in flight {}, delayed {}",
                or_zero("ApproximateNumberOfMessages"),
                or_zero("ApproximateNumberOfMessagesNotVisible"),
                or_zero("ApproximateNumberOfMessagesDelayed")
            ),
        );
        text.fact("visibility timeout", &seconds("VisibilityTimeout"));
        text.fact("retention", &seconds("MessageRetentionPeriod"));
        text.fact("delivery delay", &seconds("DelaySeconds"));
        text.fact("receive wait", &seconds("ReceiveMessageWaitTimeSeconds"));
        let largest = attribute("MaximumMessageSize");
        text.fact(
            "largest message",
            &if largest.is_empty() {
                String::new()
            } else {
                format!("{largest} bytes")
            },
        );
        if attribute("FifoQueue") == "true" {
            text.fact(
                "FIFO",
                &format!(
                    "yes{}",
                    if attribute("ContentBasedDeduplication") == "true" {
                        ", content-based deduplication"
                    } else {
                        ""
                    }
                ),
            );
        }
        let redrive = parse_json_text(attributes.get("RedrivePolicy"), 10000);
        let dead_letter = read_text(redrive.get("deadLetterTargetArn"));
        text.fact(
            "dead-letter queue",
            &if dead_letter.is_empty() {
                String::new()
            } else {
                format!(
                    "{dead_letter} after {} receives",
                    format_number(read_number(redrive.get("maxReceiveCount")).unwrap_or(0.0))
                )
            },
        );
        let allow = parse_json_text(attributes.get("RedriveAllowPolicy"), 10000);
        let permission = read_text(allow.get("redrivePermission"));
        let sources = read_array(allow.get("sourceQueueArns")).len();
        text.fact(
            "may be a dead-letter queue for",
            &if permission.is_empty() {
                String::new()
            } else {
                format!(
                    "{permission}{}",
                    if sources > 0 {
                        format!(" ({sources} queues)")
                    } else {
                        String::new()
                    }
                )
            },
        );
        text.fact(
            "encryption",
            if !attribute("KmsMasterKeyId").is_empty() {
                "a KMS key"
            } else if attribute("SqsManagedSseEnabled") == "true" {
                "SQS-managed"
            } else {
                ""
            },
        );
        text.fact("created", &timestamp("CreatedTimestamp"));
        text.fact("last changed", &timestamp("LastModifiedTimestamp"));
        Ok(self.finish(text))
    }

    pub(super) async fn read_target_groups(
        &self,
        region: &str,
        fields: &[(&str, String)],
        what: String,
    ) -> Result<Vec<AwsXmlElement>, LiveReadFailure> {
        let not_found = not_found_in(what);
        let root = self
            .query(
                "elasticloadbalancing",
                "DescribeTargetGroups",
                ELB_VERSION,
                region,
                fields,
                Some(&not_found),
            )
            .await?;
        Ok(xml_find(Some(&root), "TargetGroups")
            .map(|found| found.children.clone())
            .unwrap_or_default())
    }

    pub(super) async fn describe_target_group(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let groups = self
            .read_target_groups(
                &region,
                &[("TargetGroupArns.member.1", self.id().to_string())],
                format!("target group {name} in {region}"),
            )
            .await?;
        let Some(group) = groups.first() else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no target group {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(group), path);
        let mut text = self.header(
            &["ELB DescribeTargetGroups"],
            &format!("target group {}", self.id()),
        );
        text.fact("name", &at("TargetGroupName"));
        let protocol_version = at("ProtocolVersion");
        text.fact(
            "protocol",
            &format!(
                "{} {}{}",
                at("Protocol"),
                at("Port"),
                if protocol_version.is_empty() {
                    String::new()
                } else {
                    format!(" ({protocol_version})")
                }
            ),
        );
        text.fact("target type", &at("TargetType"));
        text.fact("VPC", &at("VpcId"));
        let path = at("HealthCheckPath");
        let http_code = at("Matcher/HttpCode");
        let grpc_code = at("Matcher/GrpcCode");
        text.fact(
            "health check",
            &format!(
                "{}{} port {}{} every {}s, timeout {}s, healthy after {}, unhealthy after {}{}",
                if at("HealthCheckEnabled") == "false" {
                    "off; "
                } else {
                    ""
                },
                at("HealthCheckProtocol"),
                at("HealthCheckPort"),
                if path.is_empty() {
                    String::new()
                } else {
                    format!(" {path}")
                },
                at("HealthCheckIntervalSeconds"),
                at("HealthCheckTimeoutSeconds"),
                at("HealthyThresholdCount"),
                at("UnhealthyThresholdCount"),
                if !http_code.is_empty() {
                    format!(", expects {http_code}")
                } else if !grpc_code.is_empty() {
                    format!(", expects gRPC {grpc_code}")
                } else {
                    String::new()
                }
            ),
        );
        text.list(
            "load balancers",
            &Self::texts(xml_list(Some(group), "LoadBalancerArns")),
            None,
            None,
            None,
        );
        Ok(self.finish(text))
    }

    pub(super) async fn describe_load_balancer(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("load balancer {name} in {region}"));
        let root = self
            .query(
                "elasticloadbalancing",
                "DescribeLoadBalancers",
                ELB_VERSION,
                &region,
                &[("LoadBalancerArns.member.1", self.id().to_string())],
                Some(&not_found),
            )
            .await?;
        let Some(balancer) =
            xml_find(Some(&root), "LoadBalancers").and_then(|found| found.children.first())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no load balancer {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(balancer), path);
        let mut text = self.header(
            &["ELB DescribeLoadBalancers"],
            &format!("load balancer {}", self.id()),
        );
        text.fact("name", &at("LoadBalancerName"));
        text.fact("type", &at("Type"));
        text.fact("scheme", &at("Scheme"));
        let reason = at("State/Reason");
        text.fact(
            "state",
            &format!(
                "{}{}",
                at("State/Code"),
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                }
            ),
        );
        text.fact("DNS name", &at("DNSName"));
        text.fact("VPC", &at("VpcId"));
        text.fact("IP address type", &at("IpAddressType"));
        text.list(
            "availability zones",
            &xml_list(Some(balancer), "AvailabilityZones")
                .iter()
                .map(|zone| {
                    let subnet = xml_text(Some(zone), "SubnetId");
                    format!(
                        "{}{}",
                        xml_text(Some(zone), "ZoneName"),
                        if subnet.is_empty() {
                            String::new()
                        } else {
                            format!(" ({subnet})")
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

    /// Not live: what the account's inventory last listed of the resource.
    pub(super) fn describe_stored_copy(&self) -> Result<String, LiveReadFailure> {
        let Some(inventory) = self.target.inventory.as_ref() else {
            return Err(LiveReadFailure::Refused(format!(
                "cloud describe reads {LIVE_DESCRIBE_KINDS} live on AWS, and OneUptime holds no stored copy of {} either: the account's inventory does not list it.",
                live_text(self.id(), 200, false)
            )));
        };
        let listed_at = inventory
            .inventoried_at
            .map(|at| live_time_of_millis(at.timestamp_millis(), false))
            .unwrap_or_default();
        let mut text = LiveReadText::new(format!(
            "NOT LIVE: OneUptime's stored copy of {}{}, as the account's inventory {}. cloud describe reads only {LIVE_DESCRIBE_KINDS} live on AWS.",
            live_text(self.id(), 1000, false),
            if inventory.resource_type.is_empty() {
                String::new()
            } else {
                format!(" ({})", live_text(&inventory.resource_type, 200, false))
            },
            if listed_at.is_empty() {
                "holds it (it has not been listed)".to_string()
            } else {
                format!("listed it at {listed_at}")
            }
        ));
        // The inventory keeps no property that can hold a secret; a path that names an
        // environment, a secret or a key is left out here as well, so the copy never depends on
        // that alone.
        let properties: Map<String, Value> = inventory
            .properties
            .iter()
            .filter(|(path, _)| !is_hidden_property(path))
            .map(|(path, value)| (path.clone(), value.clone()))
            .collect();
        text.fact("name", &inventory.name);
        text.fact("region", &inventory.region);
        text.list(
            "properties",
            &live_entries(Some(&properties), 50),
            Some(properties.len()),
            None,
            None,
        );
        text.list(
            "tags",
            &live_entries(Some(&inventory.tags), MAX_TAGS),
            Some(inventory.tags.len()),
            None,
            None,
        );
        Ok(text.text())
    }
}
