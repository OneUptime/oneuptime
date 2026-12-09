import AIChatPageContextType, {
  AIChatPageContext,
} from "../../../../Types/AI/AIChatPageContext";
import {
  ADD_MONITORS_TO_STATUS_PAGE_TOOL_NAME,
  ADD_TO_ON_CALL_POLICY_TOOL_NAME,
  APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
  INVITE_PEOPLE_TOOL_NAME,
  PUBLISH_STATUS_PAGE_TOOL_NAME,
  SET_HOW_TO_REACH_ME_TOOL_NAME,
  SET_UP_MONITOR_TOOL_NAME,
  SET_UP_PAGING_TOOL_NAME,
  SET_UP_SERVICE_MONITOR_TOOL_NAME,
  SET_UP_SLO_TOOL_NAME,
  SET_UP_WEBSITE_MONITORING_TOOL_NAME,
  WHO_IS_TOLD_TOOL_NAME,
} from "../../../../Types/AI/AISetupActions";
import { LLMMessage, LLMToolDefinition } from "../../LLM/LLMService";

/*
 * CONTEXT-AWARE ASK AI TOOL SUBSETTING (#11669).
 *
 * Sending all 65 (ReadOnly) to 105+ (Ask/Auto) tool schemas on every turn
 * inflates prompt tokens and breaks tool calling on smaller self-hosted models
 * (such as Ollama). Instead, each turn selects a focused subset of <= 25
 * relevant tools from the permission-filtered toolbox:
 *
 *   1. Always includes core lightweight orientation, docs, setup-health, and
 *      routing tools so Ask AI can answer any "how do I...?" or "is my setup
 *      OK?" question from any page.
 *   2. Adds domain tool groups matching the user's current page/route context
 *      and the user's prompt (plus recent conversation context and any tools
 *      already invoked earlier in the conversation).
 *   3. Gracefully falls back to the full permission-filtered set when a turn
 *      explicitly spans many domains (4+) or requests a cross-platform audit.
 *
 * Pure and stateless: depends only on the tool definitions passed in (which
 * are already filtered by permission mode) and the turn's context/messages.
 */

export const DEFAULT_MAX_TOOLS_PER_TURN: number = 25;

// Threshold of distinct prompt-matched domains that triggers broad fallback.
export const BROAD_FALLBACK_DOMAIN_THRESHOLD: number = 4;

export enum ToolDomain {
  Monitors = "monitors",
  Incidents = "incidents",
  Alerts = "alerts",
  OnCall = "on_call",
  StatusPages = "status_pages",
  ScheduledMaintenance = "scheduled_maintenance",
  Slos = "slos",
  Logs = "logs",
  Metrics = "metrics",
  Traces = "traces",
  Profiles = "profiles",
  Exceptions = "exceptions",
  Infrastructure = "infrastructure",
  Rum = "rum",
  DataObservability = "data_observability",
  SecurityEvents = "security_events",
  DataSecurity = "data_security",
  Code = "code",
  Workflows = "workflows",
  Runbooks = "runbooks",
  Setup = "setup",
  AiInsights = "ai_insights",
}

/*
 * Always-included core lightweight read tools: lookup, docs, page finder,
 * setup health, and who-is-told routing.
 */
export const CORE_TOOL_NAMES: ReadonlyArray<string> = [
  "lookup_context",
  "search_docs",
  "read_docs",
  "find_dashboard_page",
  "get_setup_health",
  WHO_IS_TOLD_TOOL_NAME,
];

// Lightweight triage orientation added when a turn has no specific domain yet.
const GENERAL_TRIAGE_TOOL_NAMES: ReadonlyArray<string> = [
  "query_incidents",
  "query_alerts",
  "query_monitors",
  "query_ai_insights",
  "search_logs",
  "query_metrics",
  "top_exceptions",
  "recent_changes",
  "query_slos",
  "query_on_call_policies",
  "get_on_call_status",
];

// Even lighter set for pure docs / "how do I...?" questions.
const DOCS_ORIENTATION_TOOL_NAMES: ReadonlyArray<string> = [
  "query_incidents",
  "query_alerts",
  "query_monitors",
  "query_ai_insights",
];

/*
 * Every toolbox tool mapped into its domain group(s), ordered by priority
 * within each group so multi-domain round-robin selection keeps the highest-
 * value tools first when enforcing the per-turn budget.
 */
export const TOOL_DOMAIN_MEMBERS: Readonly<
  Record<ToolDomain, ReadonlyArray<string>>
> = {
  [ToolDomain.Monitors]: [
    "query_monitors",
    SET_UP_WEBSITE_MONITORING_TOOL_NAME,
    SET_UP_MONITOR_TOOL_NAME,
    SET_UP_SERVICE_MONITOR_TOOL_NAME,
    "query_probes",
    "query_slos",
    "query_status_pages",
    "query_incidents",
    "query_alerts",
  ],
  [ToolDomain.Incidents]: [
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
  [ToolDomain.Alerts]: [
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
  [ToolDomain.OnCall]: [
    "query_on_call_policies",
    "get_on_call_status",
    "query_on_call_pages",
    "query_teams",
    SET_UP_PAGING_TOOL_NAME,
    ADD_TO_ON_CALL_POLICY_TOOL_NAME,
    SET_HOW_TO_REACH_ME_TOOL_NAME,
    INVITE_PEOPLE_TOOL_NAME,
    APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
    "page_on_call_policy",
  ],
  [ToolDomain.StatusPages]: [
    "query_status_pages",
    "query_status_page_announcements",
    "query_scheduled_maintenance",
    "query_monitors",
    PUBLISH_STATUS_PAGE_TOOL_NAME,
    ADD_MONITORS_TO_STATUS_PAGE_TOOL_NAME,
    "post_incident_status_update",
  ],
  [ToolDomain.ScheduledMaintenance]: [
    "query_scheduled_maintenance",
    "query_monitors",
    "query_status_pages",
  ],
  [ToolDomain.Slos]: [
    "query_slos",
    SET_UP_SLO_TOOL_NAME,
    "query_monitors",
    "query_telemetry_resources",
    "query_traces",
  ],
  [ToolDomain.Logs]: [
    "search_logs",
    "log_histogram",
    "top_exceptions",
    "query_telemetry_resources",
    "recent_changes",
    "get_change_details",
    SET_UP_MONITOR_TOOL_NAME,
    SET_UP_SERVICE_MONITOR_TOOL_NAME,
    "create_alert",
    "create_incident",
  ],
  [ToolDomain.Metrics]: [
    "query_metrics",
    "baseline_anomaly",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "recent_changes",
    "get_change_details",
    SET_UP_MONITOR_TOOL_NAME,
    SET_UP_SERVICE_MONITOR_TOOL_NAME,
    "create_alert",
    "create_incident",
  ],
  [ToolDomain.Traces]: [
    "query_traces",
    "get_trace",
    "query_feature_flag_impact",
    "top_exceptions",
    "search_logs",
    "query_telemetry_resources",
    "recent_changes",
    "get_change_details",
    SET_UP_SERVICE_MONITOR_TOOL_NAME,
    "create_alert",
    "create_incident",
  ],
  [ToolDomain.Profiles]: [
    "get_profile_hotspots",
    "compare_profiles",
    "get_profile_function",
    "query_telemetry_resources",
    "recent_changes",
    "get_change_details",
    "search_code",
    "read_code_file",
  ],
  [ToolDomain.Exceptions]: [
    "top_exceptions",
    "find_code_for_exception",
    "query_feature_flag_impact",
    "list_code_repositories",
    "search_code",
    "read_code_file",
    "query_traces",
    "get_trace",
    "search_logs",
    SET_UP_SERVICE_MONITOR_TOOL_NAME,
    "open_code_pull_request",
    "commit_code_to_branch",
    "create_incident",
    "create_alert",
  ],
  [ToolDomain.Infrastructure]: [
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
  [ToolDomain.Rum]: [
    "query_rum_applications",
    "query_rum_web_vitals",
    "query_feature_flag_impact",
    "query_traces",
    "top_exceptions",
    "query_metrics",
  ],
  [ToolDomain.DataObservability]: [
    "get_data_table_freshness",
    "get_data_table_lineage",
    "query_metrics",
    "query_alerts",
    "query_incidents",
  ],
  [ToolDomain.SecurityEvents]: [
    "search_security_events",
    "security_event_summary",
    "query_security_cases",
    "lookup_threat_intel",
    "security_entity_activity",
    "query_security_playbooks",
    "add_security_case_note",
    "run_security_playbook",
  ],
  [ToolDomain.DataSecurity]: [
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
  [ToolDomain.Code]: [
    "list_code_repositories",
    "find_code_for_exception",
    "search_code",
    "read_code_file",
    "open_code_pull_request",
    "commit_code_to_branch",
    "top_exceptions",
  ],
  [ToolDomain.Workflows]: [
    "query_workflows",
    "find_workflow_components",
    "check_workflow_draft",
    "create_workflow",
    "update_workflow",
  ],
  [ToolDomain.Runbooks]: [
    "query_runbooks",
    "run_runbook",
    "query_incidents",
    "query_alerts",
  ],
  [ToolDomain.Setup]: [
    SET_UP_WEBSITE_MONITORING_TOOL_NAME,
    SET_UP_MONITOR_TOOL_NAME,
    SET_UP_SERVICE_MONITOR_TOOL_NAME,
    SET_UP_SLO_TOOL_NAME,
    SET_UP_PAGING_TOOL_NAME,
    ADD_TO_ON_CALL_POLICY_TOOL_NAME,
    SET_HOW_TO_REACH_ME_TOOL_NAME,
    INVITE_PEOPLE_TOOL_NAME,
    PUBLISH_STATUS_PAGE_TOOL_NAME,
    ADD_MONITORS_TO_STATUS_PAGE_TOOL_NAME,
    APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
    "query_monitors",
    "query_on_call_policies",
    "query_status_pages",
    "query_slos",
    "query_teams",
  ],
  [ToolDomain.AiInsights]: [
    "query_ai_insights",
    "get_ai_investigation",
    "query_feature_flag_impact",
    "query_incidents",
    "query_alerts",
    "top_exceptions",
    "start_investigation",
  ],
};

const BROAD_AUDIT_PATTERN: RegExp =
  /\b(across everything|all products|full (project )?audit|everything in (this|my|the) project|complete overview|entire (project|platform|stack))\b/i;

const PURE_DOCS_QUESTION_PATTERN: RegExp =
  /^\s*(how do i|how can i|how to|where do i|where is|where can i find|what is|what are|explain how|docs? for|documentation for)\b/i;

interface DomainRule {
  domain: ToolDomain;
  pattern: RegExp;
}

const PROMPT_DOMAIN_RULES: ReadonlyArray<DomainRule> = [
  {
    domain: ToolDomain.Setup,
    pattern:
      /\b(set ?up|configure|onboard|enable|turn on|apply.*fix|fix.*setup|setup health)\b|\b(create|add)\s+(a\s+|an\s+|new\s+)?(website\s+|api\s+|ssl\s+|port\s+|ping\s+|metric\s+|log\s+)?(monitor|slo|status page|on-?call|paging|rule)\b|\b(monitor|watch|überwach\w*)\s+(https?:\/\/|[a-z0-9-]+\.[a-z]{2,})|\b(text|call|page|notify)\s+(me|my phone)\b|\b(tell me when|schick mir)\b|\bpublish\s+(a\s+)?status\s+page\b|\binvite\b/i,
  },
  {
    domain: ToolDomain.Monitors,
    pattern:
      /\b(monitor|monitors|monitoring|uptime|downtime|probe|probes|ssl|tls|cert|certificate|port|ping|synthetic|heartbeat|endpoint|website|api check|is down|goes down|stops answering|überwach\w*)\b|https?:\/\/|[a-z0-9-]+\.(com|org|net|io|dev|app|ai|co|example|uk|de|fr|eu)\b/i,
  },
  {
    domain: ToolDomain.Incidents,
    pattern:
      /\b(incident|incidents|outage|outages|sev[0-4]|severity|postmortem|status update|acknowledge|resolve|declare)\b/i,
  },
  {
    domain: ToolDomain.Alerts,
    pattern: /\b(alert|alerts|alerting|firing|episode|episodes)\b/i,
  },
  {
    domain: ToolDomain.OnCall,
    pattern:
      /\b(on-?call|pager|page|paging|escalat\w+|schedule|shift|rotation|responder|sms|phone call|whatsapp|telegram|how to reach|who is on call|who gets paged|team|teams)\b/i,
  },
  {
    domain: ToolDomain.StatusPages,
    pattern:
      /\b(status page|status pages|subscriber|subscribers|announcement|announcements)\b/i,
  },
  {
    domain: ToolDomain.ScheduledMaintenance,
    pattern: /\b(maintenance|scheduled maintenance|maintenance window)\b/i,
  },
  {
    domain: ToolDomain.Slos,
    pattern:
      /\b(slo|slos|sli|error budget|burn rate|availability target|service level objective|99\.\d+%?)\b/i,
  },
  {
    domain: ToolDomain.Logs,
    pattern:
      /\b(log|logs|logging|log line|log volume|stderr|stdout|error log|syslog|fluent)\b/i,
  },
  {
    domain: ToolDomain.Metrics,
    pattern:
      /\b(metric|metrics|cpu|memory|disk|ram|latency|p95|p99|throughput|rps|qps|promql|histogram|gauge|counter|anomal\w+|baseline|chart)\b/i,
  },
  {
    domain: ToolDomain.Traces,
    pattern:
      /\b(trace|traces|span|spans|waterfall|distributed tracing|slow request|slow endpoint|feature ?flags?|flag variant|flag rollout)\b/i,
  },
  {
    domain: ToolDomain.Profiles,
    pattern:
      /\b(profile|profiles|profiler|profiling|flame ?graph|hotspot|hotspots|cpu profile|heap|memory allocation|stack frame)\b/i,
  },
  {
    domain: ToolDomain.Exceptions,
    pattern:
      /\b(exception|exceptions|stack ?trace|crash|crashes|unhandled|error group|traceback|TypeError|NullPointer|ReferenceError)\b/i,
  },
  {
    domain: ToolDomain.Infrastructure,
    pattern:
      /\b(host|hosts|server|servers|node|nodes|kubernetes|k8s|pod|pods|cluster|deployment|container|containers|docker|podman|proxmox|vmware|openstack|xcp-?ng|ceph|storage|network|transceiver|switch|router|cloud|aws|azure|gcp|ec2|ecs|eks|lambda|service|services|database|postgres|mysql|redis|mongo|queue|kafka|rabbitmq|deploy|recent change|release)\b/i,
  },
  {
    domain: ToolDomain.Rum,
    pattern:
      /\b(rum|real user|web vitals|lcp|cls|inp|fid|ttfb|browser session|frontend performance|session replay)\b/i,
  },
  {
    domain: ToolDomain.DataObservability,
    pattern:
      /\b(data observability|table freshness|stale table|data lineage|upstream table|downstream table|dbt|airflow|warehouse|schema change)\b/i,
  },
  {
    domain: ToolDomain.SecurityEvents,
    pattern:
      /\b(security event|security case|siem|soar|threat|threat intel|ioc|mitre|playbook|playbooks|intrusion|malware|suspicious|brute force|attacker)\b/i,
  },
  {
    domain: ToolDomain.DataSecurity,
    pattern:
      /\b(data security|dspm|pii|sensitive data|personal data|data residency|data store|bucket|buckets|public access|scrub|gdpr|hipaa|pci|ssn|credit card|classification|data exposure)\b/i,
  },
  {
    domain: ToolDomain.Code,
    pattern:
      /\b(code|repo|repository|repositories|github|gitlab|pull request|\bpr\b|branch|commit|diff|source file|fix the code|function|file path)\b/i,
  },
  {
    domain: ToolDomain.Workflows,
    pattern: /\b(workflow|workflows|automation|trigger|webhook workflow)\b/i,
  },
  {
    domain: ToolDomain.Runbooks,
    pattern: /\b(runbook|runbooks|remediation step)\b/i,
  },
  {
    domain: ToolDomain.AiInsights,
    pattern:
      /\b(insight|insights|investigation|investigations|root cause|rca)\b/i,
  },
];

export function getDomainsForPageContext(
  pageContext: AIChatPageContext | null | undefined,
): Array<ToolDomain> {
  if (!pageContext) {
    return [];
  }

  const domains: Array<ToolDomain> = [];
  const add: (domain: ToolDomain) => void = (domain: ToolDomain): void => {
    if (!domains.includes(domain)) {
      domains.push(domain);
    }
  };

  switch (pageContext.type) {
    case AIChatPageContextType.AIInsight:
    case AIChatPageContextType.AIInsightsList:
      add(ToolDomain.AiInsights);
      break;
    case AIChatPageContextType.Incident:
    case AIChatPageContextType.IncidentsList:
      add(ToolDomain.Incidents);
      break;
    case AIChatPageContextType.Alert:
    case AIChatPageContextType.AlertsList:
      add(ToolDomain.Alerts);
      break;
    case AIChatPageContextType.Monitor:
    case AIChatPageContextType.MonitorsList:
      add(ToolDomain.Monitors);
      break;
    case AIChatPageContextType.ScheduledMaintenanceEvent:
    case AIChatPageContextType.ScheduledMaintenanceList:
      add(ToolDomain.ScheduledMaintenance);
      break;
    case AIChatPageContextType.Slo:
      add(ToolDomain.Slos);
      break;
    case AIChatPageContextType.StatusPage:
    case AIChatPageContextType.StatusPagesList:
      add(ToolDomain.StatusPages);
      break;
    case AIChatPageContextType.OnCall:
    case AIChatPageContextType.OnCallPolicy:
    case AIChatPageContextType.OnCallSchedule:
    case AIChatPageContextType.IncomingCallPolicy:
    case AIChatPageContextType.Team:
    case AIChatPageContextType.UserSettings:
      add(ToolDomain.OnCall);
      break;
    case AIChatPageContextType.LogsExplorer:
      add(ToolDomain.Logs);
      break;
    case AIChatPageContextType.MetricsExplorer:
      add(ToolDomain.Metrics);
      break;
    case AIChatPageContextType.TracesExplorer:
    case AIChatPageContextType.Trace:
      add(ToolDomain.Traces);
      break;
    case AIChatPageContextType.ProfilesExplorer:
      add(ToolDomain.Profiles);
      break;
    case AIChatPageContextType.Exception:
    case AIChatPageContextType.ExceptionsList:
      add(ToolDomain.Exceptions);
      break;
    case AIChatPageContextType.RumApplication:
    case AIChatPageContextType.RumApplications:
      add(ToolDomain.Rum);
      break;
    case AIChatPageContextType.TelemetryService:
    case AIChatPageContextType.TelemetryServicesList:
    case AIChatPageContextType.Resource:
    case AIChatPageContextType.ResourcesList:
    case AIChatPageContextType.CloudAccount:
    case AIChatPageContextType.CloudAccountsList:
      add(ToolDomain.Infrastructure);
      break;
    case AIChatPageContextType.DataTable:
      add(ToolDomain.DataObservability);
      break;
    case AIChatPageContextType.SecurityCase:
    case AIChatPageContextType.SecurityEvents:
      add(ToolDomain.SecurityEvents);
      break;
    case AIChatPageContextType.DataStore:
    case AIChatPageContextType.DataSecurityIssue:
    case AIChatPageContextType.DataSecurity:
      add(ToolDomain.DataSecurity);
      break;
    case AIChatPageContextType.Workflow:
      add(ToolDomain.Workflows);
      break;
    case AIChatPageContextType.Runbook:
      add(ToolDomain.Runbooks);
      break;
    default:
      break;
  }

  // Refine with route template hints (e.g. /home/setup-health, /slos, /code).
  const routeTemplate: string = (pageContext.page || "").toLowerCase();

  if (routeTemplate) {
    if (routeTemplate.includes("/setup-health")) {
      add(ToolDomain.Setup);
      add(ToolDomain.OnCall);
    } else if (routeTemplate.includes("/slos")) {
      add(ToolDomain.Slos);
    } else if (routeTemplate.includes("/code")) {
      add(ToolDomain.Code);
    } else if (routeTemplate.includes("/ai-insights")) {
      add(ToolDomain.AiInsights);
    } else if (routeTemplate.includes("/workflows")) {
      add(ToolDomain.Workflows);
    } else if (routeTemplate.includes("/runbooks")) {
      add(ToolDomain.Runbooks);
    } else if (routeTemplate.includes("/monitors/create")) {
      add(ToolDomain.Monitors);
      add(ToolDomain.Setup);
    }
  }

  return domains;
}

export function getDomainsForPrompt(prompt: string): Array<ToolDomain> {
  const trimmed: string = (prompt || "").trim();

  if (!trimmed) {
    return [];
  }

  const domains: Array<ToolDomain> = [];

  for (const rule of PROMPT_DOMAIN_RULES) {
    if (rule.pattern.test(trimmed)) {
      domains.push(rule.domain);
    }
  }

  return domains;
}

export interface ToolSubsetOptions {
  pageContext?: AIChatPageContext | null | undefined;
  prompt?: string | undefined;
  recentPrompts?: ReadonlyArray<string> | undefined;
  recentlyUsedToolNames?: ReadonlyArray<string> | undefined;
  maxTools?: number | undefined;
}

export interface ToolSubsetResult {
  tools: Array<LLMToolDefinition>;
  domains: Array<ToolDomain>;
  usedBroadFallback: boolean;
}

export function extractToolSubsetSignalsFromMessages(
  messages: ReadonlyArray<LLMMessage>,
): {
  prompt: string;
  recentPrompts: Array<string>;
  recentlyUsedToolNames: Array<string>;
} {
  const userPrompts: Array<string> = [];
  const usedTools: Set<string> = new Set();

  for (const message of messages) {
    if (message.role === "user" && typeof message.content === "string") {
      const text: string = message.content.trim();

      if (text) {
        userPrompts.push(text);
      }
    }

    if (message.role === "assistant" && Array.isArray(message.toolCalls)) {
      for (const call of message.toolCalls) {
        if (call?.name) {
          usedTools.add(call.name);
        }
      }
    }
  }

  const latestPrompt: string =
    userPrompts.length > 0 ? userPrompts[userPrompts.length - 1]! : "";
  const previousPrompts: Array<string> = userPrompts.slice(
    Math.max(0, userPrompts.length - 3),
    Math.max(0, userPrompts.length - 1),
  );

  return {
    prompt: latestPrompt,
    recentPrompts: previousPrompts,
    recentlyUsedToolNames: Array.from(usedTools),
  };
}

export function selectRelevantToolsWithReason(
  allDefinitions: ReadonlyArray<LLMToolDefinition>,
  options: ToolSubsetOptions = {},
): ToolSubsetResult {
  const maxTools: number = Math.max(
    CORE_TOOL_NAMES.length,
    options.maxTools ?? DEFAULT_MAX_TOOLS_PER_TURN,
  );
  const byName: Map<string, LLMToolDefinition> = new Map();

  for (const def of allDefinitions) {
    byName.set(def.name, def);
  }

  const currentPrompt: string = (options.prompt || "").trim();
  const promptDomains: Array<ToolDomain> = getDomainsForPrompt(currentPrompt);
  const pageDomains: Array<ToolDomain> = getDomainsForPageContext(
    options.pageContext,
  );

  /*
   * Only consult preceding user messages when the current prompt is a short
   * follow-up that did not name a domain of its own ("acknowledge it", "make
   * it every minute", "yes, do that").
   */
  const recentDomains: Array<ToolDomain> =
    promptDomains.length === 0
      ? (options.recentPrompts || []).flatMap((text: string) => {
          return getDomainsForPrompt(text);
        })
      : [];

  // Broad fallback: explicit full-project audit or 4+ distinct prompt domains.
  const wantsBroadFallback: boolean =
    BROAD_AUDIT_PATTERN.test(currentPrompt) ||
    promptDomains.length >= BROAD_FALLBACK_DOMAIN_THRESHOLD;

  if (wantsBroadFallback) {
    return {
      tools: [...allDefinitions],
      domains: Array.from(
        new Set([...promptDomains, ...pageDomains, ...recentDomains]),
      ),
      usedBroadFallback: true,
    };
  }

  // Merge domains in priority order: current prompt -> page context -> recent.
  const activeDomains: Array<ToolDomain> = [];
  const addDomain: (domain: ToolDomain) => void = (
    domain: ToolDomain,
  ): void => {
    if (!activeDomains.includes(domain)) {
      activeDomains.push(domain);
    }
  };

  for (const domain of promptDomains) {
    addDomain(domain);
  }

  for (const domain of pageDomains) {
    addDomain(domain);
  }

  for (const domain of recentDomains) {
    addDomain(domain);
  }

  const selected: Array<LLMToolDefinition> = [];
  const selectedNames: Set<string> = new Set();

  const tryAdd: (toolName: string) => boolean = (toolName: string): boolean => {
    if (selected.length >= maxTools || selectedNames.has(toolName)) {
      return false;
    }

    const def: LLMToolDefinition | undefined = byName.get(toolName);

    if (!def) {
      return false;
    }

    selectedNames.add(toolName);
    selected.push(def);
    return true;
  };

  // 1. Always include core lightweight tools.
  for (const name of CORE_TOOL_NAMES) {
    tryAdd(name);
  }

  // 2. Keep tools already invoked earlier in this conversation so follow-ups stay coherent.
  for (const name of options.recentlyUsedToolNames || []) {
    tryAdd(name);
  }

  // 3. No specific domain matched: docs/how-to gets a tiny set, otherwise general triage.
  if (activeDomains.length === 0) {
    const orientation: ReadonlyArray<string> = PURE_DOCS_QUESTION_PATTERN.test(
      currentPrompt,
    )
      ? DOCS_ORIENTATION_TOOL_NAMES
      : GENERAL_TRIAGE_TOOL_NAMES;

    for (const name of orientation) {
      tryAdd(name);
    }

    return {
      tools: selected,
      domains: [],
      usedBroadFallback: false,
    };
  }

  /*
   * 4. Round-robin across matched domains so when 2–3 domains match (e.g.
   *    Setup + Monitors + On-Call, or Incident + Logs + Traces), every matched
   *    domain receives its highest-priority tools before reaching maxTools.
   */
  const lists: Array<ReadonlyArray<string>> = activeDomains.map(
    (domain: ToolDomain): ReadonlyArray<string> => {
      return TOOL_DOMAIN_MEMBERS[domain];
    },
  );
  const maxListLength: number = lists.reduce(
    (max: number, list: ReadonlyArray<string>): number => {
      return Math.max(max, list.length);
    },
    0,
  );

  for (let index: number = 0; index < maxListLength; index++) {
    for (const list of lists) {
      const name: string | undefined = list[index];

      if (name) {
        tryAdd(name);
      }

      if (selected.length >= maxTools) {
        break;
      }
    }

    if (selected.length >= maxTools) {
      break;
    }
  }

  return {
    tools: selected,
    domains: activeDomains,
    usedBroadFallback: false,
  };
}

export function selectRelevantToolsForTurn(
  allDefinitions: ReadonlyArray<LLMToolDefinition>,
  options: ToolSubsetOptions = {},
): Array<LLMToolDefinition> {
  return selectRelevantToolsWithReason(allDefinitions, options).tools;
}
