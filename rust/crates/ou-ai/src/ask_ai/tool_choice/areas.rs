//! The areas of a project a question can be about: the words that name each, the Dashboard's
//! pages about it, and its tools (Node's `PROMPT_DOMAIN_RULES`, `getDomainsForPageContext` and
//! `TOOL_DOMAIN_MEMBERS`, with more of the words people use).

/// An area of a project.
pub(super) struct Area {
    /// The words that name it in a question: patterns for text in lower case, each matching from
    /// the start of a word to the end of one.
    pub words: &'static [&'static str],
    /// The types of the pages about it.
    pub pages: &'static [&'static str],
    /// What the address of a page about it holds, for pages whose type does not say it.
    pub addresses: &'static [&'static str],
    /// Its tools, those most questions need first.
    pub tools: &'static [&'static str],
}

/// Every area, in the order a question about several is given their tools.
pub(super) const AREAS: &[Area] = &[
    // Setting something up.
    Area {
        words: &[
            r"set ?up|configure|onboard|enable|turn on|apply .*fix|fix .*setup|setup health|invite",
            r"(create|add) ((a|an|new) )*((website|api|ssl|port|ping|metric|log) )?(monitor|slo|statuspage|on-?call|paging|rule)",
            r"(monitor|watch) (https?://|[a-z0-9-]+\.[a-z]{2,})|publish (a )?statuspage",
            r"(text|call|page|notify|tell|e-?mail) (me|us|my phone)",
        ],
        pages: &[],
        addresses: &["/setup-health", "/monitors/create"],
        tools: &[
            "set_up_website_monitoring",
            "set_up_monitor",
            "set_up_service_monitor",
            "set_up_slo",
            "set_up_paging",
            "add_to_on_call_policy",
            "set_how_to_reach_me",
            "invite_people",
            "publish_status_page",
            "add_monitors_to_status_page",
            "apply_setup_health_fix",
            "query_monitors",
            "query_on_call_policies",
            "query_status_pages",
            "query_slos",
            "query_teams",
        ],
    },
    // Monitors.
    Area {
        words: &[
            r"monitors?|monitoring|watch|uptime|downtime|probes?|ssl|tls|certs?|certificates?|ports?|ping",
            r"synthetic|heartbeats?|endpoints?|websites?|sites?|api check|is (up|down)|goes down|stops answering",
            r"https?://[a-z0-9-]+|[a-z0-9-]+\.(com|org|net|io|dev|app|ai|co|example|uk|de|fr|eu)",
        ],
        pages: &["Monitor", "MonitorsList"],
        addresses: &["/monitors/create"],
        tools: &[
            "query_monitors",
            "set_up_website_monitoring",
            "set_up_monitor",
            "set_up_service_monitor",
            "query_probes",
            "query_slos",
            "query_status_pages",
            "query_incidents",
            "query_alerts",
        ],
    },
    // Incidents.
    Area {
        words: &[
            r"incidents?|inc-\d+|outages?|problems?|sev-?[0-4]|severity|postmortems?|status updates?",
            r"acknowledge|resolve|declare|what happened|happened before",
        ],
        pages: &["Incident", "IncidentsList"],
        addresses: &["/incidents/create"],
        tools: &[
            "query_incidents",
            "search_incidents",
            "get_incident_timeline",
            "get_ai_investigation",
            "query_ai_insights",
            "acknowledge_incident",
            "resolve_incident",
            "create_incident",
            "create_incident_note",
            "post_incident_status_update",
            "change_incident_severity",
            "add_incident_affected_resources",
            "start_investigation",
            "page_on_call_policy",
            "search_logs",
            "query_metrics",
            "query_traces",
            "top_exceptions",
            "query_feature_flag_impact",
            "recent_changes",
        ],
    },
    // Alerts.
    Area {
        words: &[
            r"alerts?|alerting|fired|firing|episodes?|acknowledge|resolve",
            r"(the|that|this|a|past) ([0-9a-z-]+ )?warnings?",
        ],
        pages: &["Alert", "AlertsList"],
        addresses: &["/alerts/create"],
        tools: &[
            "query_alerts",
            "search_alerts",
            "get_alert_timeline",
            "get_ai_investigation",
            "query_ai_insights",
            "acknowledge_alert",
            "resolve_alert",
            "create_alert",
            "create_alert_note",
            "add_alert_affected_resources",
            "start_investigation",
            "page_on_call_policy",
            "search_logs",
            "query_metrics",
            "query_traces",
            "top_exceptions",
            "query_feature_flag_impact",
            "recent_changes",
        ],
    },
    // Who is on call, and who is told.
    Area {
        words: &[
            r"on[- ]?call|pager|pages?|paged|paging|escalat\w+|polic(y|ies)|schedules?|shifts?|rotations?",
            r"responders?|sms|phone|called|whatsapp|telegram|reach|notified|wake|woken|teams?|owns|owners?",
            r"[^\s@]+@[^\s@]+\.[a-z]+",
        ],
        pages: &[
            "OnCall",
            "OnCallPolicy",
            "OnCallSchedule",
            "IncomingCallPolicy",
            "Team",
            "UserSettings",
        ],
        addresses: &["/setup-health", "/on-call-duty"],
        tools: &[
            "query_on_call_policies",
            "get_on_call_status",
            "page_on_call_policy",
            "query_on_call_pages",
            "query_teams",
            "set_up_paging",
            "add_to_on_call_policy",
            "set_how_to_reach_me",
            "invite_people",
            "apply_setup_health_fix",
        ],
    },
    // Status pages.
    Area {
        words: &[
            r"statuspages?|public page|subscribers?|announcements?",
            r"(tell|told|inform|update) ((all|our|the) )*customers",
        ],
        pages: &["StatusPage", "StatusPagesList"],
        addresses: &["/status-pages"],
        tools: &[
            "query_status_pages",
            "query_status_page_announcements",
            "query_scheduled_maintenance",
            "query_monitors",
            "publish_status_page",
            "add_monitors_to_status_page",
            "post_incident_status_update",
        ],
    },
    // Scheduled maintenance.
    Area {
        words: &[r"maintenance|planned"],
        pages: &["ScheduledMaintenanceEvent", "ScheduledMaintenanceList"],
        addresses: &["/scheduled-maintenance-events"],
        tools: &[
            "query_scheduled_maintenance",
            "query_monitors",
            "query_status_pages",
        ],
    },
    // Service level objectives.
    Area {
        words: &[
            r"slos?|slis?|error budgets?|burn rates?|availability targets?|service level objectives?",
            r"99\.\d+|\d+% of the time",
        ],
        pages: &["Slo"],
        addresses: &["/slos"],
        tools: &[
            "query_slos",
            "set_up_slo",
            "query_monitors",
            "query_telemetry_resources",
            "query_traces",
        ],
    },
    // Logs.
    Area {
        words: &[r"logs?|logging|stderr|stdout|syslog|fluent|error messages?"],
        pages: &["LogsExplorer"],
        addresses: &[],
        tools: &[
            "search_logs",
            "log_histogram",
            "top_exceptions",
            "query_telemetry_resources",
            "recent_changes",
            "get_change_details",
            "set_up_monitor",
            "set_up_service_monitor",
            "create_alert",
            "create_incident",
        ],
    },
    // Metrics.
    Area {
        words: &[
            r"metrics?|cpu|memory|disks?|ram|latency|p95|p99|throughput|traffic|rps|qps|promql|histograms?",
            r"gauges?|counters?|charts?|baselines?|anomal\w+|unusual|usual|normal|weird|spik\w+",
            r"error rates?|response times?|per (second|minute|hour)",
        ],
        pages: &["MetricsExplorer"],
        addresses: &[],
        tools: &[
            "query_metrics",
            "baseline_anomaly",
            "query_telemetry_resources",
            "query_resource_telemetry",
            "recent_changes",
            "get_change_details",
            "set_up_monitor",
            "set_up_service_monitor",
            "create_alert",
            "create_incident",
        ],
    },
    // Traces.
    Area {
        words: &[
            r"traces?|spans?|waterfall|distributed tracing|requests?|response times?|slow|slower|slowest",
            r"take the longest|flags?",
        ],
        pages: &["TracesExplorer", "Trace"],
        addresses: &[],
        tools: &[
            "query_traces",
            "get_trace",
            "query_feature_flag_impact",
            "top_exceptions",
            "search_logs",
            "query_telemetry_resources",
            "recent_changes",
            "get_change_details",
            "set_up_service_monitor",
            "create_alert",
            "create_incident",
        ],
    },
    // Profiles.
    Area {
        words: &[
            r"profiles?|profiler|profiling|flame ?graphs?|hotspots?|cpu|heap|memory|stack frames?|functions?",
        ],
        pages: &["ProfilesExplorer"],
        addresses: &[],
        tools: &[
            "get_profile_hotspots",
            "compare_profiles",
            "get_profile_function",
            "query_telemetry_resources",
            "recent_changes",
            "get_change_details",
            "search_code",
            "read_code_file",
        ],
    },
    // Exceptions.
    Area {
        words: &[
            r"\w*exceptions?|errors|stack ?traces?|crash\w*|unhandled|error groups?|tracebacks?",
            r"typeerror|nullpointer|referenceerror|bugs?",
        ],
        pages: &["Exception", "ExceptionsList"],
        addresses: &[],
        tools: &[
            "top_exceptions",
            "find_code_for_exception",
            "query_feature_flag_impact",
            "list_code_repositories",
            "search_code",
            "read_code_file",
            "query_traces",
            "get_trace",
            "search_logs",
            "set_up_service_monitor",
            "open_code_pull_request",
            "commit_code_to_branch",
            "create_incident",
            "create_alert",
        ],
    },
    // Infrastructure, and what changed on it.
    Area {
        words: &[
            r"hosts?|servers?|nodes?|kubernetes|k8s|pods?|clusters?|containers?|docker|podman|proxmox|vmware",
            r"openstack|xcp-?ng|ceph|storage|networks?|transceivers?|optics?|fiber|switch|switches|routers?",
            r"clouds?|aws|azure|gcp|ec2|ecs|eks|rds|lambda|services?|databases?|postgres|mysql|redis|mongo",
            r"queues?|kafka|rabbitmq|deploy\w*|rollouts?|releases?|changed|(recent|last|that|this) changes?",
        ],
        pages: &[
            "TelemetryService",
            "TelemetryServicesList",
            "Resource",
            "ResourcesList",
            "CloudAccount",
            "CloudAccountsList",
        ],
        addresses: &[],
        tools: &[
            "query_telemetry_resources",
            "query_resource_telemetry",
            "query_containers",
            "query_network_transceivers",
            "query_cloud_resource",
            "query_cloud_accounts",
            "query_metrics",
            "search_logs",
            "recent_changes",
            "get_change_details",
            "query_ai_insights",
            "query_incidents",
            "query_alerts",
            "create_incident",
            "create_alert",
        ],
    },
    // Real User Monitoring.
    Area {
        words: &[
            r"rum|real users?|web vitals|lcp|cls|inp|fid|ttfb|browsers?|frontend|session replays?",
            r"page loads?|pages load",
        ],
        pages: &["RumApplication", "RumApplications"],
        addresses: &[],
        tools: &[
            "query_rum_applications",
            "query_rum_web_vitals",
            "query_feature_flag_impact",
            "query_traces",
            "top_exceptions",
            "query_metrics",
        ],
    },
    // Data tables.
    Area {
        words: &[
            r"data observability|tables?|columns?|stale|fresh|freshness|lineage|upstream|downstream",
            r"dbt|airflow|warehouses?|schema changes?",
        ],
        pages: &["DataTable"],
        addresses: &[],
        tools: &[
            "get_data_table_freshness",
            "get_data_table_lineage",
            "query_metrics",
            "query_alerts",
            "query_incidents",
        ],
    },
    // Security events and cases.
    Area {
        words: &[
            r"security|siem|soar|threats?|iocs?|mitre|cve-\d+|playbooks?|cases?|intrusions?|malware|malicious",
            r"phishing|suspicious|compromised|brute force|attack\w*|sign[- ]?ins?|log[- ]?ins?|logged in",
            r"blocklists?|hash|\d{1,3}(\.\d{1,3}){3}",
        ],
        pages: &["SecurityCase", "SecurityEvents"],
        addresses: &[],
        tools: &[
            "search_security_events",
            "security_event_summary",
            "query_security_cases",
            "lookup_threat_intel",
            "security_entity_activity",
            "query_security_playbooks",
            "add_security_case_note",
            "run_security_playbook",
        ],
    },
    // Data Security.
    Area {
        words: &[
            r"data security|dspm|pii|phi|sensitive|personal (data|info\w*|details)|health data|data residency",
            r"customer (data|details|e-?mails?|names?|records?)|(data )?stores?|buckets?|snapshots?",
            r"public access|publicly|exposed|exposure|leaks?|scrub|gdpr|hipaa|pci|ssn|credit cards?|card numbers?",
            r"passwords?|secrets?|classifications?|findings?|encrypt\w*|unencrypted|accept the risk",
            r"who (can|may|has)|has access",
        ],
        pages: &["DataStore", "DataSecurityIssue", "DataSecurity"],
        addresses: &[],
        tools: &[
            "query_data_stores",
            "query_data_security_issues",
            "respond_on_data_store",
            "scrub_data_security_finding",
            "judge_data_security_finding",
            "save_data_security_rule",
            "change_data_security_issue",
            "draft_data_security_rule",
            "query_data_store_access",
            "query_data_security_proposals",
            "set_data_store_owners",
            "fix_data_security_issue_with_ai",
            "decide_data_security_proposal",
        ],
    },
    // Source code.
    Area {
        words: &[
            r"code|codebase|repos?|repository|repositories|github|gitlab|pull requests?|prs?|branch|branches",
            r"commits?|diffs?|merge|source files?|files?|functions?|bugs?",
            r"[0-9a-z_-]+\.(tsx?|jsx?|py|go|rs|java|kt|rb|php|cs|cpp|ya?ml|json|toml)",
        ],
        pages: &[],
        addresses: &["/code"],
        tools: &[
            "list_code_repositories",
            "find_code_for_exception",
            "search_code",
            "read_code_file",
            "open_code_pull_request",
            "commit_code_to_branch",
            "top_exceptions",
        ],
    },
    // Workflows.
    Area {
        words: &[r"workflows?|flows?|automat\w+|triggers?|webhooks?|whenever|slack"],
        pages: &["Workflow"],
        addresses: &["/workflows"],
        tools: &[
            "query_workflows",
            "find_workflow_components",
            "check_workflow_draft",
            "create_workflow",
            "update_workflow",
        ],
    },
    // Runbooks.
    Area {
        words: &[r"runbooks?|remediation steps?|procedures?|steps|guide"],
        pages: &["Runbook"],
        addresses: &["/runbooks"],
        tools: &[
            "query_runbooks",
            "run_runbook",
            "query_incidents",
            "query_alerts",
        ],
    },
    // What OneUptime AI found.
    Area {
        words: &[r"insights?|investigat\w+|root causes?|rca|why did"],
        pages: &["AIInsight", "AIInsightsList"],
        addresses: &["/ai/insights"],
        tools: &[
            "query_ai_insights",
            "get_ai_investigation",
            "query_feature_flag_impact",
            "query_incidents",
            "query_alerts",
            "top_exceptions",
            "start_investigation",
        ],
    },
];
