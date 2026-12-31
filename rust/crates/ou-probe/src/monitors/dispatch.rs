//! Per-monitor-type step execution helpers for [`MonitorExecutor::execute_step`].

use super::*;

pub(super) struct StepExecCtx<'a> {
    pub(super) monitor_type: &'a str,
    pub(super) project_id: &'a str,
    pub(super) monitor_id: &'a str,
    pub(super) step: &'a Value,
    pub(super) default_monitor_status_id: Option<&'a str>,
    pub(super) totp_secrets: BTreeMap<String, TotpSecretSpec>,
    pub(super) request_timeout: Duration,
    pub(super) retries: u32,
    /// When the check must have ended, for one that must.
    pub(super) limit: Option<CheckLimit>,
}

impl MonitorExecutor {
    pub(super) async fn execute_website_step(
        &self,
        ctx: StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let dest = extract_wrapped_str(ctx.step.get("monitorDestination")).unwrap_or_default();
        let use_head = is_website_head_request(ctx.step, ctx.default_monitor_status_id);
        let retry_hints = resolve_step_retry_hints(ctx.step, ctx.default_monitor_status_id);
        resp.monitor_destination = Some(TaggedDestination::Url(dest.clone()));
        let mut cfg = HttpMonitorRequestConfig::website(dest, use_head, self.ssrf_policy.clone())
            .with_private_network_hint(self.private_network_hint.clone());
        apply_step_http_options(
            &mut cfg,
            ctx.step,
            self.certificate_revocation_check_enabled,
        );
        cfg.trusted_cas = self.trusted_cas.clone();
        cfg.proxy = self.proxy.clone();
        cfg.timeout = ctx.request_timeout;
        cfg.retries = ctx.retries;
        cfg.totp_secrets = ctx.totp_secrets;
        cfg.healthy_error_status_codes = retry_hints.healthy_error_status_codes;
        cfg.retry_slow_responses = retry_hints.retry_slow_responses;
        cfg.monitor_id = (!ctx.monitor_id.is_empty()).then(|| ctx.monitor_id.to_string());
        cfg.head_refusals = Some(Arc::clone(&self.head_refusals));
        let out = execute_http_monitor(&cfg).await;
        if !self.is_reportable(&out).await {
            return None;
        }
        apply_http_outcome(resp, out);
        Some(())
    }

    pub(super) async fn execute_api_step(
        &self,
        ctx: StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let dest = extract_wrapped_str(ctx.step.get("monitorDestination")).unwrap_or_default();
        let method = ctx
            .step
            .get("requestType")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .and_then(|m| Method::from_bytes(m.to_ascii_uppercase().as_bytes()).ok())
            .unwrap_or(Method::GET);
        let headers = extract_request_headers(ctx.step.get("requestHeaders"));
        let is_text_format = ctx
            .step
            .get("requestBodyFormat")
            .and_then(Value::as_str)
            .is_some_and(|fmt| fmt.trim().eq_ignore_ascii_case("text"));
        // Match Node `MonitorRequestBody.getText` + `ApiMonitor.getBody`:
        // whitespace-only / empty string means no body; `requestBodyFormat: "Text"`
        // sends raw text; default/JSON validates JSON/JSON5 and form-encodes objects.
        let body = match ctx.step.get("requestBody") {
            Some(Value::String(s)) if !s.trim().is_empty() => {
                if is_text_format {
                    ApiRequestBody::Text(s.clone())
                } else {
                    ApiRequestBody::JsonText(s.clone())
                }
            }
            None | Some(Value::Null | Value::String(_)) => ApiRequestBody::None,
            Some(v) => ApiRequestBody::Json(v.clone()),
        };
        let retry_hints = resolve_step_retry_hints(ctx.step, ctx.default_monitor_status_id);
        resp.monitor_destination = Some(TaggedDestination::Url(dest.clone()));
        let mut cfg =
            HttpMonitorRequestConfig::api(dest, method, headers, body, self.ssrf_policy.clone())
                .with_private_network_hint(self.private_network_hint.clone());
        apply_step_http_options(
            &mut cfg,
            ctx.step,
            self.certificate_revocation_check_enabled,
        );
        cfg.trusted_cas = self.trusted_cas.clone();
        cfg.proxy = self.proxy.clone();
        cfg.timeout = ctx.request_timeout;
        cfg.retries = ctx.retries;
        cfg.totp_secrets = ctx.totp_secrets;
        cfg.healthy_error_status_codes = retry_hints.healthy_error_status_codes;
        cfg.retry_slow_responses = retry_hints.retry_slow_responses;
        cfg.monitor_id = (!ctx.monitor_id.is_empty()).then(|| ctx.monitor_id.to_string());
        cfg.head_refusals = Some(Arc::clone(&self.head_refusals));
        let mut out = execute_http_monitor(&cfg).await;
        if !self.is_reportable(&out).await {
            return None;
        }
        if out.is_online {
            // An empty answer as Node reports it: "Not Contains" is met by it, and
            // `{{responseBody.data}}` is an empty text.
            let body = out.response_body.get_or_insert_default();
            if body.is_empty() {
                *body = r#"{"data":""}"#.to_string();
            }
        }
        apply_http_outcome(resp, out);
        Some(())
    }

    /// What a check of `port` asks when the server does not answer: a probe that cannot ping may
    /// be at a provider that blocks port 25. Finding out asks mail servers on the internet, so a
    /// probe told to ask nothing there (`PROBE_INTERNET_ACCESS_CHECK_ENABLED`) does not.
    pub(super) fn smtp_egress_of(&self, port: u16) -> Option<&SmtpEgress> {
        let is_asked =
            port == SMTP_PORT && self.online_check.is_enabled() && self.icmp.is_fallback_active();
        is_asked.then_some(&self.smtp_egress)
    }

    pub(super) async fn execute_port_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let Some(raw_dest) = extract_wrapped_str(ctx.step.get("monitorDestination"))
            .filter(|h| !h.trim().is_empty())
        else {
            return Some(());
        };
        let (host, port_opt) = port_target(
            &raw_dest,
            extract_port(ctx.step.get("monitorDestinationPort")),
        );
        resp.monitor_destination = Some(destination_for_host(&host));
        let Some(port) = port_opt else {
            resp.is_online = Some(false);
            resp.response_time_in_ms = Some(0.0);
            resp.failure_cause = "Port is not specified".to_string();
            return Some(());
        };
        resp.monitor_destination_port = Some(TaggedPort(port));
        let approved_ips = match self
            .validate_monitor_target_host(&host, port, ctx.request_timeout, ctx.retries)
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online && !self.online_check.can_probe_port_monitors().await
                {
                    return None;
                }
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.response_time_in_ms = Some(0.0);
                resp.failure_cause = refusal.failure_cause;
                return Some(());
            }
        };
        let requires_ldap_answer = ctx.step.get("requireLdapAnswer") == Some(&Value::Bool(true));
        let wanted = match self.smtp_egress_of(port) {
            _ if requires_ldap_answer => PortAnswer::Directory,
            Some(smtp) => PortAnswer::ConnectionOrBlockedMail(smtp),
            None => PortAnswer::Connection,
        };
        let out = check_port_with_resolver(
            self.target_resolver(approved_ips.as_deref()).as_ref(),
            &host,
            port,
            ctx.request_timeout,
            ctx.retries,
            wanted,
        )
        .await;
        // A probe that cannot connect anywhere says nothing about the port.
        if !out.is_online && !self.online_check.can_probe_port_monitors().await {
            return None;
        }
        resp.is_online = Some(out.is_online);
        resp.is_timeout = Some(out.is_timeout);
        resp.response_time_in_ms = out.response_time_in_ms;
        resp.port_timings = out.port_timings;
        resp.failure_cause = out.failure_cause;
        resp.request_failed_details = out.request_failed_details;
        resp.probe_attempts = Some(out.probe_attempts);
        resp.total_attempts = Some(out.total_attempts);
        if !out.is_online {
            resp.network_path_trace = Some(
                self.trace_failed_network_path(&host, approved_ips.as_deref())
                    .await,
            );
        }
        Some(())
    }

    pub(super) async fn execute_ping_or_ip_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // A step without a destination reports nothing of its own (Monitor.ts).
        let Some((destination, host)) = ping_destination(ctx.step.get("monitorDestination")) else {
            return Some(());
        };
        let Some(target) = PingTarget::new(&host) else {
            // PingMonitor.getPingTarget threw, and the step's check failed with it.
            resp.is_online = Some(false);
            resp.failure_cause = "Ping target has no hostname".to_string();
            return Some(());
        };
        resp.monitor_destination = Some(destination);
        // Ping and IP wait 5 seconds for a reply unless the step sets otherwise, and the
        // connection to port 80 that stands in for them waits as long.
        let ping_timeout = resolve_timeout(ctx.step, None, SHORT_REQUEST_TIMEOUT_MS);
        let check_port_num = if self.icmp.is_fallback_active() {
            self.icmp.fallback_port()
        } else {
            80
        };
        let approved_ips = match self
            .validate_monitor_target_host(
                target.address(),
                check_port_num,
                ping_timeout,
                ctx.retries,
            )
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online && !self.online_check.can_probe_port_monitors().await
                {
                    return None;
                }
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.failure_cause = refusal.failure_cause;
                return Some(());
            }
        };
        let resolver = self.target_resolver(approved_ips.as_deref());
        if self.icmp.is_fallback_active() {
            let out = check_port_with_resolver(
                resolver.as_ref(),
                target.address(),
                self.icmp.fallback_port(),
                ping_timeout,
                ctx.retries,
                PortAnswer::ConnectionOrRefusal,
            )
            .await;
            if !out.is_online && !self.online_check.can_probe_port_monitors().await {
                return None;
            }
            resp.is_online = Some(out.is_online);
            resp.is_timeout = Some(out.is_timeout);
            resp.response_time_in_ms = out.response_time_in_ms;
            resp.failure_cause = out.failure_cause;
            resp.probe_attempts = Some(out.probe_attempts);
            resp.total_attempts = Some(out.total_attempts);
            resp.port_timings = out.port_timings;
            resp.request_failed_details = out.request_failed_details;
            // Says it was a TCP connection to port 80, and why.
            resp.ping_fallback = Some(self.icmp.ping_fallback());
        } else {
            let check = PingCheck {
                program: &self.ping_program,
                resolver: Some(resolver.as_ref()),
                echoes: Echoes::OF_A_CHECK,
                timeout: ping_timeout,
                retries: ctx.retries,
                monitor_id: Some(ctx.monitor_id),
                online_check: Some(&self.online_check),
            };
            let out = ping(&target, check).await?;
            resp.is_online = Some(out.is_online);
            resp.is_timeout = Some(out.is_timeout);
            resp.response_time_in_ms = out.response_time_in_ms;
            resp.failure_cause = out.failure_cause;
            resp.total_attempts = Some(u32::try_from(out.probe_attempts.len()).unwrap_or(u32::MAX));
            resp.probe_attempts = Some(out.probe_attempts);
            resp.ping_response = out.ping_response;
        }
        if resp.is_online == Some(false) {
            resp.network_path_trace = Some(
                self.trace_failed_network_path(target.address(), approved_ips.as_deref())
                    .await,
            );
        }
        Some(())
    }

    pub(super) async fn execute_ssl_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let dest = extract_wrapped_str(ctx.step.get("monitorDestination")).unwrap_or_default();
        if dest.trim().is_empty() {
            // Node Monitor.ts: a step without a destination URL produces an explicit offline
            // verdict without touching DNS/network.
            resp.is_online = Some(false);
            resp.failure_cause =
                "SSL Certificate Monitor - destination URL is not specified.".to_string();
            return Some(());
        }
        let (host, port) = parse_host_port(&dest, 443);
        resp.monitor_destination = Some(TaggedDestination::Url(dest));
        let approved_ips = match self
            .validate_monitor_target_host(&host, port, ctx.request_timeout, ctx.retries)
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online
                    && !self.online_check.can_probe_website_monitors().await
                {
                    return None;
                }
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.ssl_response = Some(SslMonitorResponse {
                    is_online: Some(false),
                    is_timeout: Some(refusal.is_timeout),
                    failure_cause: Some(refusal.failure_cause.clone()),
                    ..no_certificate_seen()
                });
                resp.failure_cause = refusal.failure_cause;
                return Some(());
            }
        };
        let out = check_certificate_with_resolver(
            self.target_resolver(approved_ips.as_deref()).as_ref(),
            SslCheckRequest {
                host: &host,
                port,
                timeout: ctx.request_timeout,
                retries: ctx.retries,
                trusted_cas: &self.trusted_cas,
                proxy: &self.proxy,
                revocation: self.revocation_egress().as_ref(),
            },
        )
        .await;
        if !out.is_online && !self.online_check.can_probe_website_monitors().await {
            return None;
        }
        resp.is_online = Some(out.is_online);
        resp.is_timeout = out.is_timeout;
        resp.failure_cause = out.failure_cause;
        resp.response_time_in_ms = out.response_time_in_ms;
        resp.total_attempts = Some(u32::try_from(out.probe_attempts.len()).unwrap_or(u32::MAX));
        resp.probe_attempts = Some(out.probe_attempts);
        resp.ssl_response = Some(out.ssl_response);
        Some(())
    }

    pub(super) async fn execute_dns_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // A step without a DNS configuration or a name to ask about is refused (Monitor.ts).
        let Some(cfg) = ctx
            .step
            .get("dnsMonitor")
            .filter(|cfg| js_truthy(Some(cfg)))
        else {
            resp.failure_cause = "DNS configuration not specified".to_string();
            return Some(());
        };
        let query_name = cfg
            .get("queryName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if query_name.is_empty() {
            resp.failure_cause = "DNS query name (domain) not specified".to_string();
            return Some(());
        }
        let record_type = cfg
            .get("recordType")
            .and_then(Value::as_str)
            .and_then(|s| {
                serde_json::from_value::<DnsRecordType>(Value::String(s.to_string())).ok()
            })
            .unwrap_or(DnsRecordType::A);
        let resolver_str = cfg
            .get("hostname")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(53) as u16;
        let dns_timeout = resolve_timeout(ctx.step, cfg.get("timeout"), SHORT_REQUEST_TIMEOUT_MS);
        let dns_retries = resolve_retry_count(
            ctx.step,
            cfg.get("retries"),
            self.retry_limit,
            DEFAULT_DNS_RETRIES,
        );
        // Without a server, the system's nameservers are asked, each in turn — except on
        // multi-tenant hosted probes (`!allow_private_networks`), where `/etc/resolv.conf`
        // points to OneUptime's internal cluster/VPC DNS resolver; there we filter out private
        // resolvers and fall back to public recursive resolvers (`1.1.1.1`, `8.8.8.8`).
        // Accept `ip:port`, `[ipv6]:port`, or `host:port` embedded in `hostname` (#21667).
        let (parsed_server_host, servers) = if resolver_str.is_empty() {
            let sys_servers = system_dns_servers(&self.resolv_conf_path).await;
            let effective = match &self.target_policy {
                Some(policy) if !policy.allow_private_networks => {
                    let public_sys: Vec<SocketAddr> = sys_servers
                        .into_iter()
                        .filter(|addr| {
                            let ip_text = addr.ip().to_string();
                            policy.validate_host_and_ips(&ip_text, &[addr.ip()]).is_ok()
                        })
                        .collect();
                    if public_sys.is_empty() {
                        vec![
                            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 53),
                            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 53),
                        ]
                    } else {
                        public_sys
                    }
                }
                _ => sys_servers,
            };
            (None, Ok(effective))
        } else {
            let (server_host, server_port) = parse_host_port(resolver_str, port);
            let look_up = self.resolve_server_addr(
                "DNS server",
                &server_host,
                server_port,
                dns_timeout,
                dns_retries,
            );
            let resolved = look_up.await.map(|addr| vec![addr]);
            (Some(server_host), resolved)
        };
        let question = DnsQuestion {
            name: query_name,
            record_type,
        };
        let dns_res = match servers {
            Ok(servers) => {
                let named = servers
                    .first()
                    .and_then(|addr| parsed_server_host.as_deref().map(|h| (h, *addr)));
                let check = DnsCheck {
                    servers: &servers,
                    timeout: dns_timeout,
                    retries: dns_retries,
                    monitor_id: ctx.monitor_id,
                    online_check: &self.online_check,
                    dnssec_server: dnssec_server(
                        ctx.step,
                        question,
                        named,
                        self.dnssec_fallback_server,
                    ),
                };
                query_dns(question, check).await?
            }
            Err(refusal) => {
                if refusal.check_probe_online
                    && !self.online_check.can_probe_website_monitors().await
                {
                    return None;
                }
                DnsMonitorResponse {
                    failure_cause: refusal.failure_cause,
                    is_timeout: Some(refusal.is_timeout),
                    ..DnsMonitorResponse::default()
                }
            }
        };
        resp.is_online = Some(dns_res.is_online);
        resp.is_timeout = dns_res.is_timeout;
        resp.response_time_in_ms = Some(dns_res.response_time_in_ms);
        resp.failure_cause = dns_res.failure_cause.clone();
        resp.probe_attempts = dns_res.probe_attempts.clone();
        resp.total_attempts = dns_res.total_attempts;
        resp.dns_response = Some(dns_res);
        Some(())
    }

    pub(super) async fn execute_dnssec_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // Match Node `Monitor.ts:1619-1630` and `execute_domain_step`: missing config or empty
        // domain name leaves `is_online` as `None` (no verdict) instead of querying the root zone.
        let cfg = match ctx.step.get("dnssecMonitor").filter(|c| js_truthy(Some(c))) {
            Some(c) => c,
            None if ctx.step.get("domainName").is_some() => ctx.step,
            None => {
                resp.failure_cause = "DNSSEC configuration not specified".to_string();
                return Some(());
            }
        };
        let domain = cfg
            .get("domainName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if domain.is_empty() {
            resp.failure_cause = "DNSSEC domain name not specified".to_string();
            return Some(());
        }
        let check_ns_consistency = cfg
            .get("checkNameserverConsistency")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let dnssec_timeout =
            resolve_timeout(ctx.step, cfg.get("timeout"), LOOKUP_REQUEST_TIMEOUT_MS);
        let dnssec_retries = resolve_retry_count(
            ctx.step,
            cfg.get("retries"),
            self.retry_limit,
            DEFAULT_LOOKUP_RETRIES,
        );
        let resolvers = self.resolve_dnssec_resolvers(cfg, dnssec_timeout, dnssec_retries);
        let sec_res = match resolvers.await {
            Ok(resolvers) => {
                let res = query_dnssec(
                    domain,
                    &resolvers,
                    dnssec_timeout,
                    dnssec_retries,
                    check_ns_consistency
                        .then(|| self.target_resolver(None))
                        .as_deref(),
                )
                .await;
                // Where no DNS server answered, nothing is known of the domain.
                let is_answered = res.resolver_checks.iter().any(|it| it.error.is_none());
                if !(res.is_online && is_answered)
                    && !self.online_check.can_probe_website_monitors().await
                {
                    return None;
                }
                res
            }
            Err(failure) => {
                if failure.check_probe_online
                    && !self.online_check.can_probe_website_monitors().await
                {
                    return None;
                }
                DnssecMonitorResponse {
                    failure_cause: failure.failure_cause,
                    domain_name: domain.to_string(),
                    is_timeout: failure.is_timeout,
                    ..DnssecMonitorResponse::default()
                }
            }
        };
        resp.is_online = Some(sec_res.is_online);
        resp.is_timeout = sec_res.is_timeout;
        resp.response_time_in_ms = Some(sec_res.response_time_in_ms);
        resp.failure_cause = sec_res.failure_cause.clone();
        resp.probe_attempts = sec_res.probe_attempts.clone();
        resp.total_attempts = sec_res.total_attempts;
        resp.dnssec_response = Some(sec_res);
        Some(())
    }

    pub(super) async fn execute_domain_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // Monitor.ts: missing config or empty domain name leaves is_online None (no verdict).
        let cfg = match ctx.step.get("domainMonitor").filter(|c| js_truthy(Some(c))) {
            Some(c) => c,
            None if ctx.step.get("domainName").is_some() => ctx.step,
            None => {
                resp.failure_cause = "Domain configuration not specified".to_string();
                return Some(());
            }
        };
        let raw_domain = cfg
            .get("domainName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if raw_domain.trim().is_empty() {
            resp.failure_cause = "Domain name not specified".to_string();
            return Some(());
        }
        let domain = normalize_domain(raw_domain);
        if !is_valid_domain(&domain) {
            let dom_res = DomainMonitorResponse {
                is_online: false,
                response_time_in_ms: 0.0,
                failure_cause: format!("\"{raw_domain}\" is not a valid domain name."),
                domain_name: domain,
                registrar: None,
                registrar_url: None,
                created_date: None,
                updated_date: None,
                expires_date: None,
                name_servers: None,
                dnssec: None,
                domain_status: None,
                is_timeout: Some(false),
                probe_attempts: None,
                total_attempts: Some(0),
                lookup_method: Some(domain_lookup_method(cfg)),
            };
            resp.is_online = Some(false);
            resp.failure_cause = dom_res.failure_cause.clone();
            resp.domain_response = Some(dom_res);
            return Some(());
        }
        let rdap_override = self
            .rdap_base_url
            .as_deref()
            .map(|base| format!("{base}{domain}"));
        let domain_timeout =
            resolve_timeout(ctx.step, cfg.get("timeout"), LOOKUP_REQUEST_TIMEOUT_MS);
        let domain_retries = resolve_retry_count(
            ctx.step,
            cfg.get("retries"),
            self.retry_limit,
            DEFAULT_LOOKUP_RETRIES,
        );
        let dom_res = lookup_domain(
            &domain,
            rdap_override.as_deref(),
            domain_timeout,
            domain_retries,
            domain_lookup_method(cfg),
            Some(&self.online_check),
            RdapEgress::new(
                &self.trusted_cas,
                &self.proxy,
                &self.registry_policy,
                Some(&self.private_network_hint),
                self.whois_server.as_deref(),
                self.rdap_bootstrap_url.as_deref(),
            ),
        )
        .await?;
        resp.is_online = Some(dom_res.is_online);
        resp.is_timeout = dom_res.is_timeout;
        resp.response_time_in_ms = Some(dom_res.response_time_in_ms);
        resp.failure_cause = dom_res.failure_cause.clone();
        resp.probe_attempts = dom_res.probe_attempts.clone();
        resp.total_attempts = dom_res.total_attempts;
        resp.domain_response = Some(dom_res);
        Some(())
    }

    pub(super) async fn execute_ntp_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // MonitorStep has no NTP settings of its own: the server is the step's
        // destination and port, as the TS probe's Monitor.ts reads them.
        let Some(destination) = extract_wrapped_str(ctx.step.get("monitorDestination"))
            .filter(|destination| !destination.trim().is_empty())
        else {
            resp.is_online = Some(false);
            resp.failure_cause = "NTP server is not specified.".to_string();
            return Some(());
        };
        let (host, port) = ntp_target(
            &destination,
            extract_port(ctx.step.get("monitorDestinationPort")),
        );
        resp.monitor_destination = Some(destination_for_host(&destination));
        resp.monitor_destination_port = Some(TaggedPort(port));
        let ntp_timeout = resolve_timeout(ctx.step, None, SHORT_REQUEST_TIMEOUT_MS);
        let approved_ips = match self
            .validate_monitor_target_host(&host, port, ntp_timeout, ctx.retries)
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online && !self.online_check.can_probe_port_monitors().await
                {
                    return None;
                }
                let ntp_res = NtpMonitorResponse {
                    is_online: false,
                    failure_cause: refusal.failure_cause.clone(),
                    is_timeout: Some(refusal.is_timeout),
                    port: Some(port),
                    ..NtpMonitorResponse::default()
                };
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.failure_cause = refusal.failure_cause;
                resp.ntp_response = Some(ntp_res);
                return Some(());
            }
        };
        let ntp_res = query_ntp(
            self.target_resolver(approved_ips.as_deref()).as_ref(),
            &host,
            port,
            ntp_timeout,
            ctx.retries,
            Some(&self.online_check),
        )
        .await?;
        resp.is_online = Some(ntp_res.is_online);
        resp.is_timeout = ntp_res.is_timeout;
        // A server that never answered took no time to.
        resp.response_time_in_ms = ntp_res.is_online.then_some(ntp_res.response_time_in_ms);
        resp.failure_cause = ntp_res.failure_cause.clone();
        resp.request_failed_details = ntp_res.request_failed_details.clone();
        resp.probe_attempts = ntp_res.probe_attempts.clone();
        resp.total_attempts = ntp_res.total_attempts;
        let ntp_offline = !ntp_res.is_online;
        resp.ntp_response = Some(ntp_res);
        if ntp_offline {
            resp.network_path_trace = Some(
                self.trace_failed_network_path(&host, approved_ips.as_deref())
                    .await,
            );
        }
        Some(())
    }

    pub(super) async fn execute_external_status_page_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // Monitor.ts: missing config or empty status page URL leaves is_online None.
        let cfg = match ctx
            .step
            .get("externalStatusPageMonitor")
            .filter(|c| js_truthy(Some(c)))
        {
            Some(c) => c,
            None if ctx.step.get("statusPageUrl").is_some() => ctx.step,
            None => {
                resp.failure_cause = "External status page configuration not specified".to_string();
                return Some(());
            }
        };
        let url = cfg
            .get("statusPageUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if url.is_empty() {
            resp.failure_cause = "Status page URL not specified".to_string();
            return Some(());
        }
        let provider = cfg
            .get("provider")
            .and_then(|v| serde_json::from_value::<ExternalStatusPageProviderType>(v.clone()).ok())
            .unwrap_or(ExternalStatusPageProviderType::Auto);
        let page_retries = resolve_retry_count(
            ctx.step,
            cfg.get("retries"),
            self.retry_limit,
            DEFAULT_LOOKUP_RETRIES,
        );
        let sp_res = check_external_status_page(
            &ExternalStatusPageConfig {
                url,
                provider,
                scope: PageScope::of_step(cfg),
                timeout: resolve_timeout(ctx.step, cfg.get("timeout"), LOOKUP_REQUEST_TIMEOUT_MS),
                ssrf_policy: self.ssrf_policy.clone(),
                trusted_cas: self.trusted_cas.clone(),
                proxy: self.proxy.clone(),
                private_network_hint: Some(self.private_network_hint.clone()),
            },
            page_retries,
            Some(&self.online_check),
        )
        .await?;
        resp.is_online = Some(sp_res.is_online);
        resp.is_timeout = sp_res.is_timeout;
        resp.response_time_in_ms = Some(sp_res.response_time_in_ms);
        resp.failure_cause = sp_res.failure_cause.clone();
        resp.probe_attempts = sp_res.probe_attempts.clone();
        resp.total_attempts = sp_res.total_attempts;
        resp.external_status_page_response = Some(sp_res);
        Some(())
    }

    pub(super) async fn execute_sql_query_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // Monitor.ts: the step must hold a SQL configuration, a host and a query.
        let Some(cfg) = ctx
            .step
            .get("sqlMonitor")
            .filter(|cfg| js_truthy(Some(cfg)))
        else {
            resp.failure_cause = "SQL monitor configuration not specified".to_string();
            return Some(());
        };
        let mut config = SqlQueryConfig::from_json(cfg);
        if config.connection.host.is_empty() {
            resp.failure_cause = "Database host not specified".to_string();
            return Some(());
        }
        if config.query.is_empty() {
            resp.failure_cause = "SQL query not specified".to_string();
            return Some(());
        }
        let db_port = config.connection.port.unwrap_or(5432);
        let db_timeout =
            Duration::from_millis(config.connection.connection_timeout_ms.max(1.0) as u64);
        let (server, _) = config.connection.server_and_instance();
        let approved_ips = match self
            .resolve_monitor_target_host(server, db_port, db_timeout, ctx.retries)
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online && !self.online_check.can_probe_port_monitors().await
                {
                    return None;
                }
                let sql_res = SqlMonitorResponse {
                    is_online: false,
                    failure_cause: refusal.failure_cause.clone(),
                    query_error: Some(refusal.failure_cause.clone()),
                    is_timeout: Some(refusal.is_timeout),
                    ..SqlMonitorResponse::default()
                };
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.failure_cause = refusal.failure_cause;
                resp.sql_query_monitor_response = Some(sql_res);
                return Some(());
            }
        };
        config.connection.pinned_ips = Some(self.filter_approved_ips(&approved_ips));
        config.connection.onward = Onward(Some(Arc::new(self.clone())));
        let sql_res =
            execute_sql_query(&config, ctx.retries, &self.online_check, ctx.monitor_id).await?;
        resp.is_online = Some(sql_res.is_online);
        resp.is_timeout = sql_res.is_timeout;
        resp.response_time_in_ms = Some(sql_res.response_time_in_ms);
        resp.failure_cause = sql_res.failure_cause.clone();
        resp.probe_attempts = sql_res.probe_attempts.clone();
        resp.total_attempts = sql_res.total_attempts;
        resp.sql_query_monitor_response = Some(sql_res);
        Some(())
    }

    pub(super) async fn execute_database_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        // Monitor.ts: the step must hold a database configuration and a host.
        let Some(cfg) = ctx
            .step
            .get("databaseMonitor")
            .filter(|cfg| js_truthy(Some(cfg)))
        else {
            resp.failure_cause = "Database monitor configuration not specified".to_string();
            return Some(());
        };
        let mut config = DatabaseMonitorConfig::from_json(cfg);
        if config.connection.host.is_empty() {
            resp.failure_cause = "Database host not specified".to_string();
            return Some(());
        }
        let db_port = config.connection.port.unwrap_or(5432);
        let db_timeout =
            Duration::from_millis(config.connection.connection_timeout_ms.max(1.0) as u64);
        let (server, _) = config.connection.server_and_instance();
        let approved_ips = match self
            .resolve_monitor_target_host(server, db_port, db_timeout, ctx.retries)
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online && !self.online_check.can_probe_port_monitors().await
                {
                    return None;
                }
                let db_res = DatabaseMonitorResponse {
                    is_online: false,
                    failure_cause: refusal.failure_cause.clone(),
                    connection_error: Some(refusal.failure_cause.clone()),
                    is_timeout: Some(refusal.is_timeout),
                    ..DatabaseMonitorResponse::default()
                };
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.failure_cause = refusal.failure_cause;
                resp.database_monitor_response = Some(db_res);
                return Some(());
            }
        };
        config.connection.pinned_ips = Some(self.filter_approved_ips(&approved_ips));
        config.connection.onward = Onward(Some(Arc::new(self.clone())));
        let db_res = execute_database_monitor(
            &config,
            ctx.retries,
            &self.online_check,
            &self.database_counters,
            ctx.monitor_id,
        )
        .await?;
        resp.is_online = Some(db_res.is_online);
        resp.is_timeout = db_res.is_timeout;
        resp.response_time_in_ms = Some(db_res.response_time_in_ms);
        resp.failure_cause = db_res.failure_cause.clone();
        resp.probe_attempts = db_res.probe_attempts.clone();
        resp.total_attempts = db_res.total_attempts;
        resp.database_monitor_response = Some(db_res);
        Some(())
    }

    pub(super) async fn execute_custom_code_step(
        &self,
        ctx: StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let script = ctx
            .step
            .get("customCode")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if script.is_empty() {
            resp.failure_cause = "Code not specified. Please add playwright script.".to_string();
            return Some(());
        }
        let cc_res = execute_custom_code(&CustomCodeOptions {
            script: script.to_string(),
            timeout: self.custom_code_timeout,
            ssrf_policy: self.ssrf_policy.clone(),
            trusted_cas: self.trusted_cas.clone(),
            totp_secrets: ctx.totp_secrets,
            private_network_hint: Some(self.private_network_hint.clone()),
            project_id: Some(ctx.project_id.to_string()),
            ..CustomCodeOptions::default()
        })
        .await;
        let has_failed = cc_res.script_error.is_some();
        if has_failed && !self.online_check.can_probe_website_monitors().await {
            return None;
        }
        resp.is_online = Some(!has_failed);
        resp.response_time_in_ms = Some(cc_res.execution_time_in_ms);
        resp.failure_cause = cc_res.script_error.clone().unwrap_or_default();
        resp.custom_code_monitor_response = Some(cc_res);
        Some(())
    }

    pub(super) async fn execute_snmp_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let Some(cfg) = ctx
            .step
            .get("snmpMonitor")
            .filter(|cfg| js_truthy(Some(cfg)))
        else {
            // Monitor.ts: missing configuration returns no verdict (is_online = None)
            // rather than a false offline incident.
            resp.failure_cause = if ctx.monitor_type == "Network Device" {
                "Network Device configuration not available. The referenced device may have been deleted."
            } else {
                "SNMP monitor configuration not specified"
            }
            .to_string();
            return Some(());
        };
        let mut snmp_cfg = SnmpPollConfig::from_json(cfg);
        if ctx
            .step
            .get("networkDeviceMonitor")
            .and_then(|nd| nd.get("collectEndpoints"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            snmp_cfg.collect_endpoints = true;
        }
        snmp_cfg.get_chunk_size = self.snmp_get_chunk_size;
        if snmp_cfg.hostname.is_empty() {
            if let Some(dest) = extract_wrapped_str(ctx.step.get("monitorDestination")) {
                snmp_cfg.hostname = dest;
            }
        }
        if snmp_cfg.hostname.is_empty() {
            resp.is_online = Some(false);
            resp.failure_cause = "SNMP hostname not specified".to_string();
            return Some(());
        }
        snmp_cfg.timeout = resolve_timeout(ctx.step, cfg.get("timeout"), SHORT_REQUEST_TIMEOUT_MS);
        snmp_cfg.retries = resolve_retry_count(
            ctx.step,
            cfg.get("retries"),
            self.retry_limit,
            snmp_cfg.retries,
        );
        resp.monitor_destination = Some(destination_for_host(&snmp_cfg.hostname));
        resp.monitor_destination_port = Some(TaggedPort(snmp_cfg.port));
        let approved_ips = match self
            .resolve_monitor_target_host(
                &snmp_cfg.hostname,
                snmp_cfg.port,
                snmp_cfg.timeout,
                snmp_cfg.retries,
            )
            .await
        {
            Ok(ips) => ips,
            Err(refusal) => {
                if refusal.check_probe_online && !self.online_check.can_probe_port_monitors().await
                {
                    return None;
                }
                let snmp_res = SnmpMonitorResponse {
                    is_online: false,
                    failure_cause: refusal.failure_cause.clone(),
                    is_timeout: Some(refusal.is_timeout),
                    ..SnmpMonitorResponse::default()
                };
                resp.is_online = Some(false);
                resp.is_timeout = Some(refusal.is_timeout);
                resp.failure_cause = refusal.failure_cause;
                resp.snmp_response = Some(snmp_res);
                return Some(());
            }
        };
        if snmp_cfg.oids.is_empty()
            && !snmp_cfg.monitor_interfaces
            && !snmp_cfg.collect_transceivers
            && !snmp_cfg.collect_endpoints
            && snmp_cfg.tables.is_empty()
        {
            // Node Monitor.ts: missing OIDs/interface monitoring leaves is_online unset
            // rather than emitting a false offline alert.
            resp.failure_cause =
                "No OIDs configured for SNMP monitor. Configure OIDs or enable interface monitoring."
                    .to_string();
            return Some(());
        }
        // The poll asks the address that was checked: given the name, it would look it up again.
        if snmp_cfg.hostname.parse::<IpAddr>().is_err() {
            if let Some(ip) = approved_ips.first() {
                snmp_cfg.hostname = ip.to_string();
            }
        }
        let snmp_res = poll_snmp_monitor(&snmp_cfg).await;
        if !snmp_res.is_online && !self.online_check.can_probe_port_monitors().await {
            return None;
        }
        resp.is_online = Some(snmp_res.is_online);
        resp.is_timeout = snmp_res.is_timeout;
        resp.response_time_in_ms = Some(snmp_res.response_time_in_ms);
        resp.failure_cause = snmp_res.failure_cause.clone();
        resp.probe_attempts = snmp_res.probe_attempts.clone();
        resp.total_attempts = snmp_res.total_attempts;
        resp.snmp_response = Some(snmp_res);
        Some(())
    }

    pub(super) async fn execute_synthetic_step(
        &self,
        ctx: &StepExecCtx<'_>,
        resp: &mut ProbeMonitorResponse,
    ) -> Option<()> {
        let script = ctx
            .step
            .get("customCode")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if script.is_empty() {
            resp.failure_cause = "Code not specified. Please add playwright script.".to_string();
            return Some(());
        }
        let retry_count_on_error = ctx
            .step
            .get("retryCountOnError")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map_or(0u32, |n| {
                (n.floor() as u32)
                    .min(crate::monitors::synthetic::MAX_SYNTHETIC_RETRY_COUNT_ON_ERROR)
            });
        let check = SyntheticCheck {
            script,
            runs: &SyntheticRuns::of_step(ctx.step),
            timeout: self.synthetic_timeout,
            totp_secrets: &ctx.totp_secrets,
            retry_count_on_error,
            limit: ctx.limit,
        };
        let syn_results = self.browser_runner.run_synthetic_check(check).await;
        let all_ok = syn_results.iter().all(|r| r.script_error.is_none());
        if !all_ok && !self.online_check.can_probe_website_monitors().await {
            return None;
        }
        resp.is_online = Some(all_ok);
        resp.failure_cause = syn_results
            .iter()
            .find_map(|r| r.script_error.clone())
            .unwrap_or_default();
        resp.synthetic_monitor_response = Some(syn_results);
        Some(())
    }
}
