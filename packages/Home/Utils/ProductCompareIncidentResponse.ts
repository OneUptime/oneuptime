import Dictionary from "Common/Types/Dictionary";
import ProviderLogo from "Common/Types/ProviderLogo/ProviderLogo";
import { Product } from "./ProductCompareTypes";

export const IncidentResponseProducts: Dictionary<Product> = {
  pagerduty: {
    productName: "PagerDuty",
    logo: ProviderLogo.PagerDuty,
    group: "incident-response",
    competitorArchetype: "Alerting & On-Call Hub",
    heroHeadline:
      "Beyond PagerDuty. Detect, diagnose, and fix in one platform.",
    tagline:
      "PagerDuty routes alerts from your other tools and triages them with AI that reaches your data through connectors. OneUptime runs the checks itself, stores the traces and logs, drafts the fix PR from that telemetry, and updates your status page from live monitors, all in one open-source platform.",
    verdictSummary:
      "Replace PagerDuty plus separate uptime monitors, APM, and log tools with one AI-native reliability platform.",
    cardHighlights: [
      "Native Monitoring & OTel APM",
      "AI Fix PRs From Native Telemetry",
      "Monitor-Driven Status Pages",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "missing",
        competitorLabel: "Requires external tools",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call, Escalations & Live Calls",
        competitorStatus: "core",
        competitorLabel: "Core focus",
        oneuptimeLabel: "Built-in rotations & call routing",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Included; subscriber caps by plan",
        oneuptimeLabel: "Monitor-linked, unlimited subscribers",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI agent RCA via connected tools",
        oneuptimeLabel: "Native telemetry RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "Vendor-hosted; only Runbook Automation self-hosts",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Routes external alerts and adds AI triage and approved remediation, but stores no telemetry: it depends on external monitors, log stores, and APM suites to know what broke.",
      "Alerts carry the payload, links, and images the sending tool includes; live traces, logs, and metrics stay in other vendors' tools, reached through connectors or by switching consoles.",
      "Status pages are included, but subscribers are capped by plan and updates follow incident status rather than probe results; ML alert grouping sits in AIOps and Runbook Automation is an add-on.",
      "The incident platform is vendor-hosted SaaS with no self-hosted edition offered; only Runbook Automation self-hosts, so alerts, schedules, and incident data stay in PagerDuty's cloud.",
    ],
    oneuptimeAdvantages: [
      "Native uptime, synthetic, infrastructure, and OpenTelemetry monitoring triggers on-call alerts with full evidence attached.",
      "OneUptime AI reads the correlated traces, logs, metrics, and recent deploys OneUptime stores, with no connectors to other vendors, and opens a reviewed fix PR on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server).",
      "Public and private status pages update directly from live monitors and incidents with unlimited subscribers and zero manual sync.",
      "Run managed on OneUptime Cloud or self-host on Kubernetes, Docker, or air-gapped networks with full data ownership.",
    ],
    productDescription:
      "PagerDuty is an established on-call and incident response platform that routes alerts from third-party monitoring tools, with built-in incident workflows, status pages, and AI agents that triage incidents and propose fixes using data pulled from connected tools. Because it does not probe endpoints or store logs, metrics, or traces itself, teams still run separate monitoring and observability vendors alongside it.",
    competitorFocus:
      "Routes external alerts and adds AI triage and approved remediation, but stores no telemetry: monitoring, logs, metrics, and traces stay with other vendors.",
    oneUptimeDescription:
      "OneUptime unifies every stage of the reliability lifecycle in one open-source platform: global and private monitoring, on-call rotations, live call routing, incident collaboration, automated status pages, OpenTelemetry logs/metrics/traces/profiling/RUM, infrastructure observability, visual workflows, and an AI agent that diagnoses root cause and opens pull requests.",
    oneuptimeFocus:
      "One AI-native observability and reliability platform from first failed check to merged fix and customer update.",
    description:
      "PagerDuty routes external alerts to on-call responders and adds AI triage and approved remediation, but stores no telemetry of its own. OneUptime combines on-call scheduling, live call routing, and incident management with native uptime monitoring, unlimited status pages, full-stack OpenTelemetry observability, and an AI agent that investigates the telemetry it stores and opens fix pull requests—available on Cloud, self-hosted, or air-gapped.",
    descriptionLine2:
      "Eliminate the gap between getting paged and resolving production outages. Every monitor check, trace waterfall, log line, AI root-cause report, and status update stays connected on one timeline.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Context From Native Telemetry, Not Just a Payload",
        description:
          "PagerDuty alerts carry the payload, links, and images the sending tool includes, while the telemetry itself stays in other vendors' tools. OneUptime opens the incident with failing probe results, correlated trace waterfalls, error logs, and affected service topology from data it stores itself.",
        icon: "unified",
      },
      {
        title: "AI That Reads Its Own Telemetry and Opens Fix PRs",
        description:
          "PagerDuty's AI agents reach logs and code through connectors to other vendors. Because OneUptime owns both the incident timeline and the underlying OpenTelemetry data, OneUptime AI pinpoints the exact deploy or bottleneck, cites every metric and span, and drafts a fix PR on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server) for your review.",
        icon: "ai",
      },
      {
        title: "Native Global, Synthetic & Infrastructure Monitoring",
        description:
          "Monitor websites, APIs, multi-step Playwright synthetics, Kubernetes clusters, cloud accounts, databases, queues, hosts, and network devices directly—no brittle alert pipelines to wire up.",
        icon: "monitoring",
      },
      {
        title: "Status Pages Driven by Live Monitors",
        description:
          "PagerDuty's status pages post updates when incident status changes, with subscribers capped by plan. OneUptime's update from live monitor checks as well as incidents, with unlimited public and private pages and subscribers on your own domains, across email, SMS, Slack, Teams, and webhooks.",
        icon: "status-page",
      },
      {
        title: "Full On-Call Parity Plus Live Call Routing",
        description:
          "Run multi-layer rotations, follow-the-sun schedules, overrides, escalation policies, mobile push, SMS, voice calls, Slack/Teams actions, and incoming live call routing in one cohesive workspace.",
        icon: "on-call",
      },
      {
        title: "Open Source, Self-Hostable & Air-Gap Ready",
        description:
          "Audit the Apache 2.0 Community Edition on GitHub, deploy with Docker Compose or our signed Kubernetes Helm chart, or operate completely air-gapped with an in-cluster LLM.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · 3 AM Production Outage",
        scenario: "Checkout API latency spikes past 3 seconds after a release",
        competitorExperience:
          "An external APM fires an alert into PagerDuty. Its SRE agent pulls logs and code context through connectors to tools like Datadog, Grafana, and GitHub, but no check ran inside PagerDuty and the traces and metrics stay in the APM vendor's console, so the responder still switches tools to confirm the cause.",
        competitorOutcome: "Triage depends on other vendors' data",
        oneuptimeExperience:
          "OneUptime's synthetic check and latency alert open an incident automatically, page the primary on-call engineer, and attach the slow trace waterfall and error logs. OneUptime AI identifies the misconfigured connection pool from the latest release and prepares a fix PR while your status page updates automatically.",
        oneuptimeOutcome: "Single timeline from detection to fix PR",
      },
      {
        tag: "02 · Incident Command & Customer Trust",
        scenario:
          "Major regional degradation requiring coordinated response and executive updates",
        competitorExperience:
          "Responders coordinate in Slack or Microsoft Teams through PagerDuty, and its status page posts updates as incident status changes. The evidence behind those updates (failing checks, traces, logs) still lives in separate monitoring and observability tools that responders check before they can say what is broken.",
        competitorOutcome: "Updates track status, not evidence",
        oneuptimeExperience:
          "Responders run the entire incident from Slack, Microsoft Teams, or OneUptime's incident view. Runbooks trigger automated diagnostics, customer-facing public and private status pages reflect real service health, and structured postmortems capture the complete timeline automatically.",
        oneuptimeOutcome: "Synchronized internal & external truth",
      },
      {
        tag: "03 · Regulated & Sovereign Infrastructure",
        scenario:
          "Defense, banking, or healthcare team needing full telemetry sovereignty",
        competitorExperience:
          "PagerDuty's incident platform is vendor-hosted SaaS with no self-hosted edition offered; only its Runbook Automation module self-hosts, including in air-gapped networks. Incident payloads, service metadata, and responder schedules still live in PagerDuty's cloud.",
        competitorOutcome: "Incident data stays in the vendor cloud",
        oneuptimeExperience:
          "Deploy OneUptime inside your own Kubernetes cluster or fully air-gapped enclave using our signed Helm chart, internal SMTP/identity providers, and local Ollama/vLLM models—zero outbound internet dependency.",
        oneuptimeOutcome: "100% in-boundary sovereignty",
      },
    ],
    items: [
      {
        name: "On-Call, Escalations & Live Call Routing",
        data: [
          {
            title: "Multi-Channel Paging",
            description:
              "Voice calls, SMS, push notifications, email, Slack, and Microsoft Teams",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Complex On-Call Schedules",
            description:
              "Multi-layer rotations, follow-the-sun handoffs, and temporary overrides",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Multi-Level Escalation Policies",
            description:
              "Automated escalation ladders across users, schedules, and teams",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Live Incoming Call Routing",
            description:
              "Route inbound phone calls straight to active on-call responders with escalation",
            productColumn: "Paid add-on",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Alert Deduplication & Grouping",
            description:
              "Suppress alert storms and group correlated signals automatically",
            productColumn: "Dedup built in; ML grouping in AIOps",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident-Aware Quiet Context",
            description:
              "Attach live traces, logs, and failing probe screenshots straight onto the alert",
            productColumn: "Links & images; no native telemetry",
            oneuptimeColumn: "Native correlated telemetry",
          },
        ],
      },
      {
        name: "Monitoring & Full-Stack Observability",
        data: [
          {
            title: "Website, API & Multi-Step Synthetic Monitoring",
            description:
              "HTTP/HTTPS, TCP, DNS, SSL, ICMP, and Playwright browser checks",
            productColumn: "Requires external monitor",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Global & Private Network Probes",
            description:
              "Check public endpoints globally and internal services inside your VPC",
            productColumn: "",
            oneuptimeColumn: "Managed + self-hosted probes",
          },
          {
            title: "OpenTelemetry Logs, Metrics & Traces",
            description:
              "Native OTLP ingestion with correlated trace waterfalls and log tailing",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Error Tracking, Profiling & RUM",
            description:
              "Grouped exceptions, CPU/memory flamegraphs, and real user monitoring",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Infrastructure, Kubernetes & Cloud Observability",
            description:
              "Kubernetes eBPF, AWS/GCP/Azure, hosts, databases, queues, VMware, Proxmox, Ceph, and network devices",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Service Topology & Security Events",
            description:
              "Live dependency maps plus SIEM signals and scheduled Sigma detections",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "AI Reliability Agent & Incident Automation",
        data: [
          {
            title: "Telemetry-Backed Root-Cause Analysis",
            description:
              "Automatically inspects correlated traces, logs, metrics, and recent deploys",
            productColumn: "AI agent RCA via connected tools",
            oneuptimeColumn: "Full telemetry + code RCA",
          },
          {
            title: "Automated Fix Pull Requests",
            description:
              "Opens reviewed fix PRs with cited evidence on GitHub, GitLab, Forgejo, or Gitea; a fix branch on other Git servers",
            productColumn: "Via GitHub agent",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Bring Your Own or Local LLM",
            description:
              "Use hosted models or in-cluster Ollama/vLLM with automatic secret redaction",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Built-In MCP Server",
            description:
              "Let Claude, Cursor, and coding agents query incidents and telemetry directly",
            productColumn: "tick",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Visual Workflows & Automated Runbooks",
            description:
              "Trigger diagnostics, ticketing, and remediation across 5,000+ integrations",
            productColumn: "Workflows built in; runbooks add-on",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "Status Pages & Incident Communication",
        data: [
          {
            title: "Public & Private Status Pages",
            description:
              "Customer-facing and SSO-protected internal status portals on custom domains",
            productColumn: "Included; private page on Business",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "Status Page Subscribers",
            description:
              "Notify customers via email, SMS, Slack, Microsoft Teams, webhooks, and RSS",
            productColumn: "Capped by tier",
            oneuptimeColumn: "Unlimited",
          },
          {
            title: "Automatic Monitor-Driven Status Updates",
            description:
              "Reflect live probe health and open incidents without manual editing",
            productColumn: "Incident-driven; no native probes",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Postmortems, Action Items & MTTR Analytics",
            description:
              "Structured incident reviews, custom severities, roles, and SLA tracking",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "Deployment Sovereignty & Security",
        data: [
          {
            title: "Open-Source Core (Apache 2.0)",
            description:
              "Transparent source code on GitHub with zero proprietary lock-in",
            productColumn: "",
            oneuptimeColumn: "Apache 2.0 Community Edition",
          },
          {
            title: "Self-Hosted Kubernetes & Docker Deployment",
            description:
              "Run on your own infrastructure with Helm chart or Docker Compose",
            productColumn: "Runbook Automation only",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Air-Gapped Operation",
            description:
              "Zero outbound connectivity, signed Helm chart, private image registry",
            productColumn: "Runbook Automation only",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "SAML & OIDC Single Sign-On",
            description:
              "Enterprise identity integration for projects and private status pages",
            productColumn: "tick",
            oneuptimeColumn: "Community Edition & Cloud Scale+",
          },
          {
            title: "RBAC, SCIM & Audit Logs",
            description:
              "Granular permissions, directory sync, and tamper-evident activity logs",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Run OneUptime alongside PagerDuty via inbound webhooks while teams transition service by service with zero alerting downtime.",
      "Bring your users, teams, schedules, escalation policies, and services over with Import from another tool (Project Settings → Advanced → Import from another tool) and a read-only PagerDuty API key; nothing in PagerDuty changes, and you add any schedule overrides you still need afterwards.",
      "Replace external uptime checkers and any separate status page tool at the same time so alerts carry real telemetry from day one.",
      "Point existing OpenTelemetry collectors at OneUptime to connect logs, metrics, and traces directly to your on-call policies.",
      "Connect GitHub, GitLab, Forgejo, Gitea, or any Git server so OneUptime AI can turn the root causes it finds into fixes for your team to review.",
      "Deploy on OneUptime Cloud or inside your own Kubernetes cluster with identical schemas and full API portability.",
    ],
    faq: [
      {
        question: "How is OneUptime fundamentally different from PagerDuty?",
        answer:
          "PagerDuty routes alerts from external monitoring tools and adds AI triage and approved remediation on top, but it stores no telemetry of its own. OneUptime is a complete AI-native observability and reliability platform: it runs your uptime and synthetic checks, ingests OpenTelemetry logs, metrics, traces, profiles, and RUM, pages on-call engineers (including live incoming call routing), runs an AI root-cause investigation over that data that opens a fix pull request, and updates your public and private status pages from live monitors—all on one timeline.",
      },
      {
        question:
          "Does OneUptime match PagerDuty's on-call scheduling and escalation depth?",
        answer:
          "Yes. OneUptime includes multi-layer rotation schedules, follow-the-sun handoffs, temporary overrides, multi-level escalation policies, live incoming call routing, alert deduplication, and multi-channel notifications via voice call, SMS, push notifications, email, Slack, and Microsoft Teams. The difference is that every page arrives with the failing check, correlated traces, logs, and AI diagnosis already attached.",
      },
      {
        question:
          "What about PagerDuty's ecosystem of monitoring integrations?",
        answer:
          "Many of PagerDuty's integrations exist to bring in signals from monitoring and observability tools, because PagerDuty has no built-in monitoring or telemetry store. OneUptime includes native website, API, synthetic, Kubernetes, cloud, host, database, queue, and network monitoring plus native OpenTelemetry ingestion—eliminating dozens of brittle webhook bridges. For everything else, OneUptime integrates natively with Slack, Microsoft Teams, GitHub, GitLab, Jira, Linear, incoming webhooks, REST API, Terraform, MCP, and 5,000+ workflow connections.",
      },
      {
        question: "How does OneUptime AI compare to PagerDuty's AI agents?",
        answer:
          "PagerDuty's SRE agent pulls logs and code from connected tools such as Datadog, Grafana, CloudWatch, New Relic, Splunk, and GitHub, and its GitHub agent can suggest fixes as pull requests. OneUptime AI queries the traces, logs, metrics, exceptions, and profiles OneUptime stores natively, plus recent deploys, so it needs no connectors to other vendors; it explains the exact root cause with cited evidence and opens a pull request with a proposed fix on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server). Investigations are read-only, secrets are redacted automatically, and you can bring your own LLM or run a local model such as Ollama in-cluster.",
      },
      {
        question: "Can we migrate from PagerDuty without risking missed pages?",
        answer:
          "Yes. Import from another tool (Project Settings → Advanced → Import from another tool) reads your PagerDuty account with a read-only API key and brings over the users, teams, schedules, escalation policies, and services you tick, without changing anything in PagerDuty. Teams then run both in parallel, routing existing alert sources to OneUptime via webhooks or OpenTelemetry, sending a test page to each imported policy, and switching off PagerDuty notifications once OneUptime pages the right people. Once verified, you can retire PagerDuty alongside any separate status page and uptime tools.",
      },
      {
        question: "Can we self-host OneUptime or run it behind an air gap?",
        answer:
          "Yes. PagerDuty's incident platform is vendor-hosted SaaS with no self-hosted edition offered (only its Runbook Automation module self-hosts), while OneUptime's Apache 2.0 Community Edition deploys on Docker Compose or Kubernetes via our signed Helm chart, and runs completely air-gapped with images mirrored to your private registry, internal identity and mail relays, and local AI models.",
      },
      {
        question: "Is OneUptime enterprise-ready?",
        answer:
          "Yes. OneUptime Cloud is ISO/IEC 27001, 27017, 27018, 9001 and CSA STAR Level 2 certified, SOC 2 Type II and PCI DSS attested, and supports GDPR DPA and HIPAA BAA with EU/US data residency options. Enterprise features include SAML and OIDC single sign-on, role-based access control, SCIM provisioning, and audit logs. The Apache 2.0 Community Edition, SAML and OIDC single sign-on included, can be self-hosted for complete infrastructure control; self-hosted audit logs need the Enterprise Edition and an Enterprise license.",
      },
    ],
  },

  "incident.io": {
    productName: "Incident.io",
    logo: ProviderLogo.IncidentIo,
    group: "incident-response",
    competitorArchetype: "Chat-Native Incident Coordinator",
    heroHeadline:
      "Beyond Incident.io. Coordinate incidents where your telemetry lives.",
    tagline:
      "Incident.io runs the incident in Slack or Teams once an alert arrives from its heartbeats or your other tools. OneUptime probes your endpoints itself, investigates the traces and logs it already stores, opens the fix PR, and runs Slack and Teams response side by side.",
    verdictSummary:
      "Get Slack and Teams incident workflows plus built-in monitoring, native OpenTelemetry observability, and AI fixes that need no third-party connectors, in one platform.",
    cardHighlights: [
      "Slack & Teams Command + Full Telemetry",
      "Built-In Monitoring & Synthetics",
      "Open-Source & Self-Hostable",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Heartbeats only; no probes",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call & Slack/Teams Response",
        competitorStatus: "core",
        competitorLabel: "Slack or Teams (one per org)",
        oneuptimeLabel: "Native Slack, Teams & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Incident-driven; no native probes",
        oneuptimeLabel: "Monitor-linked, unlimited pages",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "External tools required",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "addon",
        competitorLabel: "AI SRE add-on: RCA via integrations + PRs",
        oneuptimeLabel: "Native telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Vendor-hosted SaaS; no self-hosted edition offered",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Monitoring stops at heartbeats: no endpoint probes and no stored logs, metrics, or traces, so detection and diagnosis rely on external tools.",
      "Runs the incident lifecycle in Slack or Microsoft Teams, but not both in one organization, so companies split across the two chat tools must pick one.",
      "Its AI SRE is an add-on that queries logs, metrics, and traces through integrations with tools like Datadog, Grafana, and CloudWatch before opening a pull request, so every investigation depends on connectors to data other vendors store.",
      "Proprietary, vendor-hosted SaaS; no self-hosted or air-gapped edition is offered for regulated environments.",
    ],
    oneuptimeAdvantages: [
      "Full bi-directional Slack and Microsoft Teams incident command, side by side on the same incident, paired with a complete web console, mobile push, SMS, voice, and live call routing.",
      "Every incident starts with live monitoring failures, correlated traces, logs, metrics, exceptions, and topology maps already inside the workspace.",
      "OneUptime AI investigates the telemetry OneUptime stores and recent commits, with no connectors to other vendors, to identify root cause and open a fix PR on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server).",
      "Open-source Apache 2.0 core with full self-hosting, air-gapped support, and OpenTelemetry standardization.",
    ],
    productDescription:
      "Incident.io delivers a polished incident coordination workflow in Slack or Microsoft Teams for declaring incidents, assigning roles, and running follow-ups, with an on-call add-on, status pages, and an AI SRE add-on. Because it runs no endpoint probes (only heartbeats) and stores no logs, metrics, or traces, detection and investigation still depend on external monitoring and observability tools that it reaches through integrations.",
    competitorFocus:
      "Incident coordination in Slack or Teams, with on-call and AI investigations that depend on external monitoring and telemetry vendors; vendor-hosted SaaS with no self-hosted edition offered.",
    oneUptimeDescription:
      "OneUptime delivers fast Slack and Microsoft Teams incident coordination inside a complete AI-native observability platform. Detection, on-call escalation, live telemetry investigation, AI root-cause PRs, automated status pages, and postmortems share one unified engine.",
    oneuptimeFocus:
      "Full-lifecycle reliability: detect, coordinate in Slack or Teams, diagnose with OpenTelemetry + AI, fix in code, and update customers.",
    description:
      "Incident.io excels at incident coordination in Slack or Teams, but relies on external tools for monitoring and telemetry, and its AI reaches that data through integrations. OneUptime brings Slack and Microsoft Teams incident response together with built-in uptime monitoring, full-stack OpenTelemetry logs, metrics, traces, and profiling, monitor-driven status pages, and an AI agent that investigates the telemetry it stores and opens fix pull requests.",
    descriptionLine2:
      "Keep the speed of chat-driven incident response while eliminating the blind spot between your incident channel and your production telemetry.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Incidents Connected Directly to Live Telemetry",
        description:
          "Instead of reaching into another vendor's APM for evidence, OneUptime links every incident directly to failing monitors, distributed traces, error logs, flamegraphs, and service topology it stores itself.",
        icon: "observability",
      },
      {
        title: "AI Root Cause From Native Telemetry, Not Connectors",
        description:
          "Incident.io's AI SRE add-on reaches logs, metrics, and traces through integrations with other vendors. OneUptime AI reads the metrics, traces, logs, and recent deploys OneUptime already stores the instant an incident opens, cites the exact evidence, and opens a pull request on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server), on your own LLM if you prefer.",
        icon: "ai",
      },
      {
        title: "First-Class Slack AND Microsoft Teams Support",
        description:
          "Incident.io lets an organization run incidents in Slack or Microsoft Teams, but not both. In OneUptime, declare incidents, assign roles, trigger runbooks, and post status updates from Slack and Microsoft Teams at once, with one incident able to have channels in both.",
        icon: "incident",
      },
      {
        title: "Built-In Monitoring & Synthetic Checks",
        description:
          "Monitor APIs, websites, user journeys, Kubernetes clusters, databases, queues, and cloud infrastructure natively so an incident opens on the check that fails.",
        icon: "monitoring",
      },
      {
        title: "Monitor-Driven Public & Private Status Pages",
        description:
          "Publish unlimited custom-domain status pages with unlimited subscribers that update automatically from live checks and incident milestones.",
        icon: "status-page",
      },
      {
        title: "Open Source & Deployable Anywhere",
        description:
          "Run on OneUptime Cloud or self-host the Apache 2.0 Community Edition on Kubernetes or Docker—including air-gapped environments where SaaS incident tools cannot operate.",
        icon: "open-source",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Automated Detection to Resolution",
        scenario:
          "Database connection leak degrades API responses across production",
        competitorExperience:
          "An external monitor alerts Incident.io, which spins up a Slack or Teams channel. With the AI SRE add-on, it queries Datadog, Grafana, or CloudWatch through integrations and can open a PR, but the failing check and the telemetry live in other vendors' tools, each behind its own connector.",
        competitorOutcome: "Diagnosis depends on third-party connectors",
        oneuptimeExperience:
          "OneUptime detects the latency breach, opens the incident and Slack/Teams channel automatically, attaches the slow traces and database metrics, and runs OneUptime AI to pinpoint the exact leak and open a fix PR.",
        oneuptimeOutcome: "Telemetry-backed RCA ready before engineers join",
      },
      {
        tag: "02 · Multi-Team Enterprise Collaboration",
        scenario:
          "Engineering uses Slack while IT operations and leadership use Microsoft Teams",
        competitorExperience:
          "Incident.io supports Slack or Microsoft Teams, but not both in one organization, so either engineering or IT operations has to work outside its usual chat tool.",
        competitorOutcome: "One team works outside its chat tool",
        oneuptimeExperience:
          "Native Slack and Microsoft Teams integrations run side by side, with one incident able to have channels in both, alongside SSO-protected private status pages, structured incident timelines, and automated runbooks.",
        oneuptimeOutcome: "Unified command across every team",
      },
      {
        tag: "03 · Full Post-Incident Prevention",
        scenario:
          "Turning a painful outage into permanent reliability improvements",
        competitorExperience:
          "Postmortems capture chat timestamps and follow-up tickets, but the underlying trace waterfalls, logs, and monitor alerts live in separate tools that age out or lose linkage.",
        competitorOutcome: "Disconnected postmortem records",
        oneuptimeExperience:
          "Postmortems, action items, root-cause telemetry snapshots, automated runbooks, and new synthetic monitors live together in OneUptime so the same failure never slips through again.",
        oneuptimeOutcome: "Closed-loop reliability engineering",
      },
    ],
    items: [
      {
        name: "Incident Management & ChatOps",
        data: [
          {
            title: "Slack Incident Command",
            description:
              "Declare, triage, escalate, and resolve directly from Slack channels",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Microsoft Teams Native Workflows",
            description:
              "Full incident lifecycle management inside Microsoft Teams",
            productColumn: "Slack or Teams (one per org)",
            oneuptimeColumn: "Full native support",
          },
          {
            title: "Custom Severities, Roles & Workflows",
            description:
              "Automated role assignment, severity routing, and custom incident fields",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Postmortems & Action Tracking",
            description:
              "Auto-assembled timelines, templates, and follow-up tracking",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Automated Runbooks",
            description:
              "Executable response playbooks triggered automatically by incident state",
            productColumn: "Auto-triggered workflows",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "On-Call & Alerting",
        data: [
          {
            title: "On-Call Rotations & Overrides",
            description:
              "Multi-layer schedules, timezone handoffs, and temporary overrides",
            productColumn: "Add-on",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Voice, SMS, Push & Escalations",
            description:
              "Redundant multi-channel alerting with automatic escalation ladders",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Live Incoming Call Routing",
            description:
              "Direct inbound phone hotline routed to active on-call responders",
            productColumn: "Pro & Enterprise",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "Monitoring, Observability & AI",
        data: [
          {
            title: "Uptime, API & Synthetic Monitoring",
            description:
              "Global and private checks for endpoints, certs, and browser flows",
            productColumn: "Heartbeats only",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Logs, Metrics, Traces, Profiling & RUM",
            description:
              "OpenTelemetry-native full-stack observability correlated to incidents",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Kubernetes, Cloud & Infra Monitoring",
            description:
              "eBPF cluster visibility, AWS/GCP/Azure, databases, queues, hosts, network",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Investigation & Fix PRs",
            description:
              "Reads live telemetry + deploys, cites evidence, and opens GitHub/GitLab PRs",
            productColumn: "Add-on; RCA via integrations + PRs",
            oneuptimeColumn: "Telemetry RCA + Fix PRs",
          },
          {
            title: "Built-In MCP Server",
            description:
              "Connect AI coding assistants directly to live incidents and telemetry",
            productColumn: "Hosted MCP (beta)",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "Status Pages & Deployment Sovereignty",
        data: [
          {
            title: "Monitor-Driven Status Pages",
            description:
              "Unlimited public & private pages with unlimited subscribers",
            productColumn: "Incident-driven; no native probes",
            oneuptimeColumn: "Automatic + Unlimited",
          },
          {
            title: "Open Source (Apache 2.0)",
            description:
              "Auditable Community Edition on GitHub with SAML & OIDC SSO",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted & Air-Gapped",
            description:
              "Deploy via Docker Compose or Kubernetes Helm with zero outbound calls",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Bring your incident.io users, teams, schedules, escalation paths, catalog services, severities, statuses, roles, and custom fields over with Import from another tool (Project Settings → Advanced → Import from another tool) and a read-only API key; nothing in incident.io changes, and workflows, status pages, and alert routes are set up again in OneUptime.",
      "Replace Incident.io's alert webhooks with native OneUptime monitors and OpenTelemetry pipelines gradually at your own pace.",
      "Keep all existing alert integrations active during transition via OneUptime's REST API and incoming webhooks.",
      "Consolidate separate uptime and observability tools onto the same timeline as your on-call, incidents, and status pages.",
      "Connect GitHub, GitLab, Forgejo, Gitea, or any Git server so OneUptime AI turns diagnoses from the telemetry it stores into fixes for your team to review.",
      "Maintain full portability between OneUptime Cloud and self-hosted Kubernetes deployments.",
    ],
    faq: [
      {
        question: "Why choose OneUptime over Incident.io?",
        answer:
          "Incident.io organizes your response in Slack or Teams, with heartbeat checks and an AI add-on that reaches telemetry through integrations, but it does not probe your endpoints or store your logs, metrics, and traces. OneUptime gives you fast Slack and Microsoft Teams incident workflows inside a unified observability platform—so the alert, the trace waterfall, the AI root-cause fix PR, and the customer status page all operate together.",
      },
      {
        question:
          "Does OneUptime support Slack-driven incident response like Incident.io?",
        answer:
          "Yes. Teams can declare incidents, assign responders, update severities, post public status updates, run workflows, and resolve incidents straight from Slack—and OneUptime offers the same first-class experience for Microsoft Teams, with both able to run side by side.",
      },
      {
        question:
          "How is OneUptime AI different from Incident.io's AI features?",
        answer:
          "Incident.io's AI SRE add-on (Investigations) starts automatically, queries logs, metrics, and traces through integrations such as Datadog, Grafana, and CloudWatch, and can open a pull request. OneUptime AI works on the traces, logs, metrics, exceptions, and profiles OneUptime stores natively, plus recent commits, so it needs no connectors to other vendors; it writes a cited root-cause analysis and opens a fix pull request on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server) for your team to review, and it can run on your own LLM, including local Ollama.",
      },
      {
        question:
          "Can OneUptime replace our separate monitoring and status page tools too?",
        answer:
          "Yes. OneUptime includes website, API, and synthetic monitoring, unlimited public and private status pages with unlimited subscribers, on-call rotations and live call routing, plus full-stack OpenTelemetry observability and infrastructure monitoring.",
      },
      {
        question:
          "Can we self-host OneUptime if our compliance team requires it?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC single sign-on) can be self-hosted via Docker Compose or Kubernetes Helm, and even operated fully air-gapped. Enterprise Edition adds SCIM, audit logs, custom roles, IP allowlists, and instance health dashboards under a commercial license.",
      },
      {
        question: "How smooth is migrating from Incident.io to OneUptime?",
        answer:
          "Import from another tool (Project Settings → Advanced → Import from another tool) reads your incident.io account with a read-only API key and brings over the users, teams, schedules, escalation paths, catalog services, severities, statuses, roles, and custom fields you tick; nothing in incident.io changes. Then connect Slack or Teams, point your alert sources at OneUptime, send a test page to each imported policy, and switch off paging in incident.io once OneUptime pages the right people.",
      },
    ],
  },

  opsgenie: {
    productName: "Opsgenie",
    logo: ProviderLogo.Opsgenie,
    group: "incident-response",
    competitorArchetype: "Retiring Atlassian Alerting Tool",
    heroHeadline:
      "Move past Opsgenie without getting locked into Jira Service Management.",
    tagline:
      "Atlassian ended Opsgenie sales on June 4, 2025 and ends support on April 5, 2027; teams must move to Jira Service Management, Compass, or another tool. Upgrade to one open-source, AI-native platform for on-call, monitoring, status pages, and full-stack observability.",
    verdictSummary:
      "Turn Opsgenie's sunset into an architectural upgrade—unify on-call, monitoring, observability, AI root cause, and status pages with zero vendor lock-in.",
    cardHighlights: [
      "Future-Proof Open-Source Migration",
      "Native Monitoring, OTel & Status Pages",
      "AI Root-Cause & Fix PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Heartbeats only",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call, Routing & Escalations",
        competitorStatus: "core",
        competitorLabel: "Retiring Apr 2027 (JSM/Compass)",
        oneuptimeLabel: "Active, modern on-call + live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Internal only; public via Statuspage",
        oneuptimeLabel: "Built-in, unlimited pages & subs",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "missing",
        competitorLabel: "No telemetry RCA or PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Vendor-hosted SaaS; no self-hosted edition offered",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Atlassian ended Opsgenie sales on June 4, 2025 and ends support on April 5, 2027; teams must move to Jira Service Management, Compass, or another tool, and Jira Service Management is an ITSM suite built around IT service desk ticketing.",
      "Monitoring stops at heartbeats: no endpoint probes, synthetic checks, or OpenTelemetry observability.",
      "Its service status pages are internal only; customer-facing pages need a separate Statuspage subscription, and logs, metrics, and traces live with other vendors.",
      "Vendor-hosted SaaS with no self-hosted edition offered, and no AI in Opsgenie itself to inspect telemetry or open code fixes.",
    ],
    oneuptimeAdvantages: [
      "Purpose-built for engineering and SRE teams—replace Opsgenie's schedules, heartbeats, routing rules, and escalations without adopting heavyweight ITSM.",
      "Gain native uptime monitoring, synthetic checks, unlimited status pages, full-stack OpenTelemetry observability, and infrastructure monitoring in one upgrade.",
      "OneUptime AI investigates live traces, logs, and recent deploys automatically and opens reviewed fix pull requests on GitHub or GitLab.",
      "Apache 2.0 open-source foundation with Cloud, self-hosted Kubernetes/Docker, and air-gapped deployment—you will never be sunset again.",
    ],
    productDescription:
      "Opsgenie served engineering teams for years as a flexible alerting and on-call scheduler, with heartbeat monitoring, routing rules, incoming call routing, and internal service status pages. Atlassian ended Opsgenie sales on June 4, 2025 and ends support on April 5, 2027, when unmigrated data is deleted; teams must move to Jira Service Management, Compass, or another tool, and many engineering teams would rather not run incident response inside an IT service desk.",
    competitorFocus:
      "Alerting and on-call tool that Atlassian stops supporting on April 5, 2027, with heartbeats but no endpoint monitoring or telemetry; vendor-hosted SaaS with no self-hosted edition offered.",
    oneUptimeDescription:
      "OneUptime gives Opsgenie teams a clean, engineering-first home that goes far beyond alert routing: on-call rotations, heartbeats, live call routing, global and private monitoring, unlimited status pages, full-stack OpenTelemetry observability, automated workflows, and an AI reliability agent—open source and built to last.",
    oneuptimeFocus:
      "Engineering-first reliability and observability in one unified, open-source platform you control.",
    description:
      "Atlassian ended Opsgenie sales on June 4, 2025 and ends support on April 5, 2027; teams must move to Jira Service Management, Compass, or another tool. OneUptime gives engineering teams a path beyond ITSM: import your Opsgenie users, teams, schedules, escalations, and services, then add heartbeats, native monitoring, status pages, OpenTelemetry logs, metrics, and traces, and AI root-cause fix PRs in one open-source platform.",
    descriptionLine2:
      "Never go through another forced vendor sunset. Own your reliability stack with Apache 2.0 transparency, Cloud or self-hosted flexibility, and full Jira/Slack/Teams integration.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Built for SREs—Not Heavyweight ITSM Ticketing",
        description:
          "Skip the complexity of migrating on-call workflows into Jira Service Management. OneUptime keeps alerting, rotations, heartbeats, and escalations fast and engineering-first—while still syncing cleanly with Jira.",
        icon: "on-call",
      },
      {
        title: "Heartbeat Monitoring Plus Full Uptime & Synthetics",
        description:
          "Keep Opsgenie-style dead-man's-switch heartbeat checks for cron jobs and pipelines, and gain global HTTP, API, TCP, DNS, SSL, and browser synthetic monitoring in the same console.",
        icon: "monitoring",
      },
      {
        title: "Full-Stack OpenTelemetry Observability Built In",
        description:
          "Correlate every alert directly to distributed traces, structured logs, metrics, profiling flamegraphs, error tracking, RUM, and Kubernetes/cloud infrastructure health.",
        icon: "observability",
      },
      {
        title: "AI Agent That Diagnoses Outages and Opens Fix PRs",
        description:
          "Go beyond alert routing. OneUptime AI automatically investigates telemetry and recent commits when an incident triggers and opens a pull request fix for your team to review.",
        icon: "ai",
      },
      {
        title: "Native Status Pages Without Separate Atlassian Products",
        description:
          "Replace both Opsgenie and Atlassian Statuspage in one move with unlimited public and private status pages that update automatically from your monitors and incidents.",
        icon: "status-page",
      },
      {
        title: "Open Source & Immune to Vendor Sunsets",
        description:
          "OneUptime's Apache 2.0 Community Edition is public on GitHub and self-hostable on Kubernetes or Docker—including air-gapped deployments—so no vendor roadmap can ever force you off your stack.",
        icon: "open-source",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Escaping the Opsgenie Sunset",
        scenario:
          "Engineering org must migrate off Opsgenie before end-of-life without slowing down",
        competitorExperience:
          "Moving into Jira Service Management means adopting an IT service desk with its own queues and permission schemes, and JSM's native status pages require its Service Collection Enterprise plan.",
        competitorOutcome: "An ITSM suite for on-call work",
        oneuptimeExperience:
          "Teams bring users, teams, schedules, escalations, and services over with OneUptime's built-in Opsgenie importer, recreate heartbeat checks as incoming request monitors, keep Jira synced via native workflows, and consolidate monitoring and status pages in the same rollout.",
        oneuptimeOutcome: "Clean SRE upgrade, zero lock-in",
      },
      {
        tag: "02 · Scheduled Job & Pipeline Failures",
        scenario: "Nightly billing batch job silently fails to run",
        competitorExperience:
          "Opsgenie's heartbeat alert pages an engineer with a bare timeout notification, leaving them to hunt through external log aggregators and Kubernetes pods to figure out why the job stalled.",
        competitorOutcome: "Alert fires with zero diagnostic proof",
        oneuptimeExperience:
          "OneUptime's incoming request / heartbeat monitor fires the alert, links directly to the Kubernetes CronJob pod logs, OOM metrics, and trace context, and OneUptime AI surfaces the root cause immediately.",
        oneuptimeOutcome: "Heartbeat alert + root cause in one view",
      },
      {
        tag: "03 · End-to-End Incident & Status Sync",
        scenario: "Customer-facing API outage during peak business hours",
        competitorExperience:
          "Opsgenie alerts the team. Customer updates need a separate Statuspage subscription, synced via integration or by hand, and the logs and traces that explain the outage sit in other vendors' tools.",
        competitorOutcome: "Alerts, status, and telemetry split apart",
        oneuptimeExperience:
          "Detection, on-call paging, Slack/Teams war room, live telemetry investigation, customer status page updates, and postmortem documentation happen automatically inside OneUptime.",
        oneuptimeOutcome: "Unified response & instant customer clarity",
      },
    ],
    items: [
      {
        name: "On-Call, Routing & Heartbeats",
        data: [
          {
            title: "On-Call Schedules, Rotations & Overrides",
            description:
              "Multi-layer rotations, follow-the-sun schedules, and vacation overrides",
            productColumn: "Retiring Apr 2027 (JSM/Compass)",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Multi-Channel Alerting & Escalations",
            description:
              "Voice calls, SMS, mobile push, email, Slack, and Microsoft Teams",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Heartbeat / Cron Job Monitoring",
            description:
              "Dead-man's-switch alerts when scheduled jobs miss a check-in",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Live Incoming Call Routing",
            description:
              "Route direct inbound calls straight to active on-call schedules",
            productColumn: "Standard/Enterprise",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Alert Routing & Deduplication",
            description:
              "Flexible rules to filter, group, and route alerts to the right team",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "Monitoring & Observability",
        data: [
          {
            title: "Website, API & Synthetic Monitoring",
            description:
              "Global and private probes for HTTP, API, TCP, DNS, SSL, and Playwright flows",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "OpenTelemetry Logs, Metrics & Traces",
            description:
              "Full-stack OTLP observability correlated directly to alerts and incidents",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Kubernetes, Cloud & Infrastructure Monitoring",
            description:
              "Clusters, eBPF, AWS/GCP/Azure, databases, queues, hosts, VMware, network",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Error Tracking, Profiling & RUM",
            description:
              "Exception grouping, flamegraphs, and real user monitoring built in",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "AI, Status Pages & Platform Sovereignty",
        data: [
          {
            title: "AI Root-Cause Investigation & Fix PRs",
            description:
              "Diagnoses live telemetry + deploys and opens reviewed GitHub/GitLab PRs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Built-In Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers synced to live monitors",
            productColumn: "Internal only; public via Statuspage",
            oneuptimeColumn: "Built-in & Unlimited",
          },
          {
            title: "Jira, Slack & Teams Integration",
            description:
              "Bi-directional issue creation and chat-driven incident response",
            productColumn: "tick",
            oneuptimeColumn: "Open ecosystem + 5,000+ workflows",
          },
          {
            title: "Open Source, Self-Hostable & Air-Gapped",
            description:
              "Apache 2.0 Community Edition on GitHub; run on Cloud, Helm, or air-gapped",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Migrate off Opsgenie cleanly before support ends on April 5, 2027, without forcing engineers into Jira Service Management.",
      "Bring users, teams, schedules, escalations, and services over with Import from another tool (Project Settings → Advanced → Import from another tool) and an Opsgenie API key with Read and Configuration access; nothing in Opsgenie changes, and you recreate heartbeats, routing rules, and overrides, which do not come over, while running both systems in parallel.",
      "Keep bi-directional Jira integration via OneUptime Workflows while gaining native Slack and Microsoft Teams incident response.",
      "Retire separate uptime checkers and Atlassian Statuspage in the same migration with built-in monitors and unlimited status pages; the same importer brings Statuspage pages, components, and confirmed email subscribers over too.",
      "Connect OpenTelemetry pipelines so migrated alerts immediately carry live traces, logs, metrics, and AI root-cause analysis.",
      "Eliminate future vendor-sunset risk with an Apache 2.0 open-source core you can run on Cloud or self-host indefinitely.",
    ],
    faq: [
      {
        question:
          "Why migrate from Opsgenie to OneUptime instead of Jira Service Management?",
        answer:
          "Jira Service Management is built around IT service desk ticketing and change queues, which adds friction for fast-moving engineering and SRE teams. OneUptime gives you dedicated on-call scheduling, heartbeats, escalations, and incident management—plus built-in uptime monitoring, status pages, OpenTelemetry observability, and an AI root-cause agent—while still integrating cleanly with Jira.",
      },
      {
        question: "Does OneUptime support Opsgenie-style heartbeat monitoring?",
        answer:
          "Yes. OneUptime includes incoming request and heartbeat monitoring for cron jobs, batch workers, and CI/CD pipelines, alerting your on-call team immediately if a scheduled task fails to report in.",
      },
      {
        question:
          "Can we keep using Jira for engineering tickets alongside OneUptime?",
        answer:
          "Absolutely. OneUptime's visual workflow engine integrates directly with Jira, Linear, GitHub Issues, and GitLab so incidents and postmortem action items sync cleanly to your existing issue tracker without locking your reliability stack inside Atlassian.",
      },
      {
        question:
          "How does OneUptime protect us from another forced product sunset?",
        answer:
          "OneUptime's core platform is open source under Apache 2.0 and developed in public on GitHub. You can run on OneUptime Cloud or self-host on your own Kubernetes or Docker infrastructure with identical APIs and schemas—ensuring permanent control over your reliability platform.",
      },
      {
        question:
          "Can we run OneUptime in parallel with Opsgenie during migration?",
        answer:
          "Yes. Import from another tool brings your Opsgenie users, teams, schedules, escalations, and services over without changing anything in Opsgenie. Then route alerts from your existing monitoring stack to both Opsgenie and OneUptime via webhooks, send a test page to each imported policy, and switch off Opsgenie notifications once OneUptime pages the right people.",
      },
      {
        question: "What else do we gain by moving from Opsgenie to OneUptime?",
        answer:
          "Beyond replacing Opsgenie's on-call and alerting, you unlock native global and private monitoring, unlimited public and private status pages, OpenTelemetry logs, metrics, traces, error tracking, profiling, RUM, Kubernetes and cloud observability, automated runbooks, and OneUptime AI.",
      },
    ],
  },

  squadcast: {
    productName: "Squadcast",
    group: "incident-response",
    competitorArchetype: "Now SolarWinds Incident Response",
    heroHeadline:
      "Beyond Squadcast, now SolarWinds Incident Response. Unify on-call with full observability and AI.",
    tagline:
      "SolarWinds acquired Squadcast in March 2025 and now sells it as SolarWinds Incident Response, fed by external tools or SolarWinds Observability. OneUptime monitors your stack itself, stores your OpenTelemetry data, pinpoints root cause with AI, opens fix PRs, and manages incidents in one place.",
    verdictSummary:
      "Move from an external alert aggregator to a unified, open-source platform covering detection, observability, AI fixes, on-call, and status pages.",
    cardHighlights: [
      "Full OpenTelemetry Observability",
      "AI Root-Cause & Automated PRs",
      "Self-Hostable & Air-Gap Ready",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "missing",
        competitorLabel: "Requires external monitors",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "core",
        competitorLabel: "Core focus",
        oneuptimeLabel: "Full on-call, war rooms & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Public & private; no native probes",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI summaries; no fix PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Vendor-hosted SaaS; no self-hosted edition offered",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Cannot monitor endpoints natively; alerts come from external tools or SolarWinds Observability.",
      "Logs, metrics, and traces are not part of this product; SolarWinds sells them separately as SolarWinds Observability, so debugging happens in another product.",
      "AI covers incident summaries, Incident Suggestions, and ML alert grouping, but no code or pull-request agent is documented.",
      "Proprietary, vendor-hosted SaaS; no self-hosted or air-gapped edition offered.",
    ],
    oneuptimeAdvantages: [
      "Combines on-call, incident management, runbooks, and SLO tracking with native global/synthetic monitoring and OpenTelemetry observability.",
      "OneUptime AI investigates failing traces, logs, metrics, and deploys automatically and drafts reviewed fix pull requests.",
      "Monitor-linked public and private status pages with unlimited subscribers and full HTML/CSS/JS customization.",
      "Open-source Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or air-gapped clusters.",
    ],
    productDescription:
      "SolarWinds acquired Squadcast in March 2025 and now sells it as SolarWinds Incident Response (formerly Squadcast). It focuses on on-call, deduplication, and SLOs, with postmortems, checklist runbooks, workflows, status pages, and AI incident summaries, fed by external tools or SolarWinds Observability. It runs no endpoint checks of its own, and logs, metrics, and traces live in SolarWinds Observability, sold separately, or with other vendors.",
    competitorFocus:
      "On-call, deduplication, and SLOs fed by external tools or SolarWinds Observability, which SolarWinds sells separately.",
    oneUptimeDescription:
      "OneUptime brings SRE incident response together with native monitoring, OpenTelemetry logs/metrics/traces/profiling/RUM, Kubernetes and cloud observability, unlimited status pages, visual workflows, and an AI agent that diagnoses root cause and opens fix pull requests.",
    oneuptimeFocus:
      "Complete SRE reliability and observability in one open-source, AI-native platform.",
    description:
      "SolarWinds Incident Response (formerly Squadcast) focuses on on-call, deduplication, and SLOs, fed by external tools or SolarWinds Observability. OneUptime delivers the full reliability loop in one open-source platform: native uptime and synthetic monitoring, OpenTelemetry logs, metrics, and traces, on-call scheduling with live call routing, unlimited status pages, and an AI agent that diagnoses outages and opens fix PRs.",
    descriptionLine2:
      "Stop jumping between Squadcast and separate observability tools every time an alert fires. Keep detection, diagnosis, communication, and resolution under one roof.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Full Telemetry Attached to Every Incident",
        description:
          "Eliminate the blind jump from an alert payload to external dashboards. OneUptime connects incidents directly to distributed traces, logs, metrics, flamegraphs, and service topology.",
        icon: "observability",
      },
      {
        title: "AI Root-Cause Analysis & Fix Pull Requests",
        description:
          "OneUptime AI automatically correlates telemetry anomalies with recent deploys, explains the root cause with cited evidence, and opens a GitHub or GitLab PR for review.",
        icon: "ai",
      },
      {
        title: "Built-In Monitoring Across Endpoints & Infrastructure",
        description:
          "Run HTTP, API, multi-step synthetic, Kubernetes, cloud, database, queue, host, and network device monitoring directly—no external monitor required.",
        icon: "monitoring",
      },
      {
        title: "Automated, Unlimited Status Pages",
        description:
          "Publish unlimited public and private status pages with custom domains, full branding, unlimited subscribers, and automatic monitor-driven updates.",
        icon: "status-page",
      },
      {
        title: "Visual Workflows & Automated Runbooks",
        description:
          "Automate triage, diagnostics, ChatOps updates, and remediation across 5,000+ integrations plus executable response runbooks.",
        icon: "automation",
      },
      {
        title: "Open Source, Self-Hostable & Air-Gapped",
        description:
          "Run on OneUptime Cloud or self-host the Apache 2.0 Community Edition via Docker Compose or Kubernetes Helm—including fully air-gapped environments.",
        icon: "open-source",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · SLO Burn & Root-Cause Hunt",
        scenario:
          "Error budget burns rapidly on a critical payment microservice",
        competitorExperience:
          "Squadcast raises an SLO alert from an external metric source. Responders switch to a separate APM for traces, a log store for exceptions, and GitHub for recent deploys to piece together what changed.",
        competitorOutcome: "Fragmented debugging across 3–4 consoles",
        oneuptimeExperience:
          "OneUptime tracks the SLO, opens the incident with failing spans and grouped exceptions inline, and runs OneUptime AI to surface the exact offending commit and draft a fix PR.",
        oneuptimeOutcome: "SLO breach to reviewed code fix in one place",
      },
      {
        tag: "02 · Noise Reduction With Real Context",
        scenario:
          "Upstream cloud networking hiccup triggers cascading service alerts",
        competitorExperience:
          "Squadcast groups alerts with rules and ML and maps dependencies in its Service Graph, but probe results and telemetry live elsewhere, so responders leave the tool to find the upstream cause.",
        competitorOutcome: "Deduplicated alerts, missing root context",
        oneuptimeExperience:
          "OneUptime groups alerts with live service topology, multi-location probe traces, and correlated infrastructure metrics so teams see the single upstream cause immediately.",
        oneuptimeOutcome: "Instant blast-radius and root-cause clarity",
      },
      {
        tag: "03 · Security & Data Ownership",
        scenario:
          "Enterprise customer requires telemetry and incident data to stay in-VPC",
        competitorExperience:
          "SolarWinds Incident Response is vendor-hosted SaaS; no self-hosted or air-gapped edition is offered.",
        competitorOutcome: "No in-boundary deployment offered",
        oneuptimeExperience:
          "Deploy OneUptime directly inside your own Kubernetes cluster with full Apache 2.0 transparency, SAML/OIDC SSO, and optional air-gapped operation.",
        oneuptimeOutcome: "Full infrastructure & data sovereignty",
      },
    ],
    items: [
      {
        name: "On-Call & Incident Response",
        data: [
          {
            title: "On-Call Schedules, Escalations & Overrides",
            description:
              "Multi-layer rotations, follow-the-sun schedules, and escalation policies",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Multi-Channel Notifications",
            description:
              "Voice calls, SMS, push, email, Slack, and Microsoft Teams",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Live Incoming Call Routing",
            description:
              "Direct inbound phone hotline routed to active on-call responders",
            productColumn: "Enterprise add-on",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Alert Deduplication & Grouping",
            description:
              "Reduce alert noise with intelligent correlation and grouping",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Postmortems, Runbooks & Workflows",
            description:
              "Automated timelines, executable runbooks, and 5,000+ workflow integrations",
            productColumn: "Checklist runbooks + workflows",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "Monitoring, Observability & AI",
        data: [
          {
            title: "Uptime, API & Synthetic Monitoring",
            description:
              "Global and private probes for websites, APIs, SSL, DNS, and Playwright flows",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "OpenTelemetry Logs, Metrics & Traces",
            description:
              "Native OTLP ingestion correlated directly with incidents and alerts",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Error Tracking, Profiling & RUM",
            description:
              "Grouped exceptions, CPU/memory flamegraphs, and real user monitoring",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Kubernetes, Cloud & Infrastructure",
            description:
              "eBPF cluster maps, AWS/GCP/Azure, databases, queues, hosts, network devices",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Investigation & Fix PRs",
            description:
              "Inspects live telemetry + deploys and opens GitHub/GitLab fix pull requests",
            productColumn: "AI summaries; no fix PRs",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "Status Pages & Deployment Freedom",
        data: [
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers synced to live monitors",
            productColumn: "Public & private; no native probes",
            oneuptimeColumn: "Unlimited + Monitor-linked",
          },
          {
            title: "Open Source (Apache 2.0)",
            description:
              "Auditable Community Edition on GitHub with SAML & OIDC SSO",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted & Air-Gapped",
            description:
              "Deploy on Docker Compose or Kubernetes Helm with zero outbound calls",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Run OneUptime alongside Squadcast via incoming webhooks while migrating schedules and escalation rules incrementally.",
      "Replace external monitoring checkers and status pages at the same time so incidents open with full diagnostic context.",
      "Stream existing OpenTelemetry logs, metrics, and traces into OneUptime to correlate telemetry with on-call policies.",
      "Connect Slack, Microsoft Teams, Jira, and GitHub/GitLab natively through OneUptime Workflows.",
      "Enable OneUptime AI to go beyond incident summaries to root-cause reports from native telemetry and fix PRs.",
      "Choose between managed OneUptime Cloud or self-hosted Kubernetes/Docker with full API compatibility.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Squadcast?",
        answer:
          "SolarWinds Incident Response (formerly Squadcast) focuses on on-call, deduplication, and SLOs, fed by external tools or SolarWinds Observability. OneUptime includes all of those incident response capabilities inside a complete, open-source observability platform—adding native uptime and synthetic monitoring, OpenTelemetry logs, metrics, traces, profiling, RUM, infrastructure monitoring, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question:
          "Does OneUptime support alert deduplication and noise reduction?",
        answer:
          "Yes. OneUptime deduplicates and groups correlated alerts natively, and enriches them with live service topology and telemetry context so responders see one actionable incident instead of an alert storm.",
      },
      {
        question:
          "Can OneUptime replace both Squadcast and our external monitoring tools?",
        answer:
          "Yes. OneUptime natively monitors websites, APIs, multi-step synthetic journeys, Kubernetes clusters, cloud services, databases, queues, hosts, and network devices, automatically routing failures into your on-call policies and status pages.",
      },
      {
        question: "Does OneUptime work with Slack, Microsoft Teams, and Jira?",
        answer:
          "Yes. OneUptime integrates natively with Slack and Microsoft Teams for end-to-end ChatOps incident command, and connects with Jira, Linear, GitHub, GitLab, and 5,000+ services through visual workflows.",
      },
      {
        question: "Can we self-host OneUptime on our own infrastructure?",
        answer:
          "Yes. Squadcast is vendor-hosted SaaS with no self-hosted edition offered, while OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) deploys on Docker Compose or Kubernetes via our signed Helm chart, and supports completely air-gapped operation.",
      },
      {
        question: "How does migration from Squadcast work?",
        answer:
          "Recreate your teams, rotations, and escalation rules via UI, REST API, or Terraform, mirror alert webhooks during parallel verification, and cut over service by service once each team is paged from OneUptime.",
      },
    ],
  },

  firehydrant: {
    productName: "FireHydrant",
    group: "incident-response",
    competitorArchetype: "Incident Management & Runbooks",
    heroHeadline:
      "Beyond FireHydrant. Connect runbooks directly to live telemetry and AI fixes.",
    tagline:
      "FireHydrant, now part of Freshworks, automates incident runbooks, on-call, and status pages around alerts from other tools. OneUptime brings monitoring, OpenTelemetry observability, runbooks, status pages, and AI root-cause PRs into one platform.",
    verdictSummary:
      "Unify service catalogs, runbooks, and incident workflows with real-time monitoring, full-stack telemetry, and AI code remediation.",
    cardHighlights: [
      "Service Topology + Live Telemetry",
      "Automated Runbooks & AI Fix PRs",
      "Open-Source & Self-Hostable",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Heartbeats only; no uptime probes",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call, Runbooks & Incidents",
        competitorStatus: "core",
        competitorLabel: "Core focus",
        oneuptimeLabel: "Built-in on-call, runbooks & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Incident/runbook-driven; no probes",
        oneuptimeLabel: "Unlimited, monitor-synchronized",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "External tools required",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "Live & retro AI summaries; no fix PRs",
        oneuptimeLabel: "Live telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Vendor-hosted SaaS; no self-hosted edition offered",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "The service catalog syncs from Backstage or OpsLevel and links change events, but no native monitoring or distributed tracing feeds it live service health.",
      "Zero built-in logs, metrics, traces, profiling, or infrastructure telemetry; engineers still jump to external observability stacks to find root cause.",
      "Runbooks automate coordination and webhooks, without native telemetry diagnosis or fix PRs.",
      "Proprietary, vendor-hosted SaaS with US and EU instances; no open-source core or self-hosted edition offered.",
    ],
    oneuptimeAdvantages: [
      "Live Service Catalog & Topology Maps populated directly from real OpenTelemetry spans, monitors, and infrastructure discovery.",
      "Executable Runbooks and visual Workflows trigger alongside live monitoring failures, telemetry diagnostics, and Slack/Teams incident command.",
      "OneUptime AI investigates live traces, logs, metrics, and deploys automatically and opens reviewed fix pull requests on GitHub or GitLab.",
      "Open-source Apache 2.0 Community Edition with self-hosted Kubernetes/Docker and air-gapped deployment freedom.",
    ],
    productDescription:
      "FireHydrant (now part of Freshworks, which is integrating it into Freshservice) combines incident response workflows, runbooks with webhook steps, a service catalog synced from Backstage or OpsLevel, Signals on-call, status pages, and AI summaries. Because it offers heartbeats but no endpoint probes, and stores no logs, metrics, or traces, responders still diagnose incidents in external observability tools.",
    competitorFocus:
      "Incident workflow orchestration and service catalogs dependent on external monitoring and observability suites.",
    oneUptimeDescription:
      "OneUptime unites live service catalogs, topology maps, automated runbooks, on-call rotations, and incident response with native monitoring, full-stack OpenTelemetry observability, unlimited status pages, and an AI agent that diagnoses root cause and opens fix pull requests.",
    oneuptimeFocus:
      "Live service reliability where monitoring, telemetry, topology, runbooks, status pages, and AI code fixes work as one system.",
    description:
      "FireHydrant (now part of Freshworks) automates incident coordination and runbooks, but relies on external platforms for endpoint monitoring and for the telemetry needed to debug production systems. OneUptime brings service catalogs, automated runbooks, on-call scheduling, and incident workflows together with built-in uptime monitoring, OpenTelemetry logs, metrics, and traces, unlimited status pages, and AI root-cause fix PRs.",
    descriptionLine2:
      "Replace catalog-only service views and fragmented incident tooling with a live, telemetry-backed reliability platform you can run on Cloud or self-host.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Live Service Topology, Not Just Catalog Entries",
        description:
          "OneUptime maps real request paths, error rates, and latency between services automatically from OpenTelemetry traces and monitors—so responders see the live blast radius.",
        icon: "observability",
      },
      {
        title: "Runbooks Backed by Native Monitoring & Telemetry",
        description:
          "Pair automated response runbooks and 5,000+ visual workflow actions directly with built-in HTTP, API, synthetic, Kubernetes, cloud, database, and host monitors.",
        icon: "automation",
      },
      {
        title: "AI Root Cause + Fix PRs Across Telemetry and Code",
        description:
          "FireHydrant's AI writes live incident summaries, retrospectives, and status drafts. OneUptime AI goes further, analyzing the spans, logs, metrics, and recent releases OneUptime stores to explain root cause and open a pull request fix on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server).",
        icon: "ai",
      },
      {
        title: "Full-Stack OpenTelemetry Without Tool Sprawl",
        description:
          "Logs, metrics, distributed traces, error tracking, continuous profiling, RUM, security events, and infrastructure health all live inside the same platform as your incidents.",
        icon: "unified",
      },
      {
        title: "Status Pages Driven by Monitor Health",
        description:
          "Keep internal stakeholders and public customers updated automatically from real monitor health across unlimited custom-domain status pages and unlimited subscribers.",
        icon: "status-page",
      },
      {
        title: "Open Source, Self-Hosted & Air-Gap Capable",
        description:
          "Audit every line of the Apache 2.0 Community Edition on GitHub and deploy via Docker Compose or our signed Kubernetes Helm chart—including fully air-gapped environments.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Service Dependency Cascading Failure",
        scenario:
          "Downstream cache latency slows three customer-facing services simultaneously",
        competitorExperience:
          "FireHydrant's runbook opens a Slack channel and pulls owners and recent changes from its synced catalog, but with no live health data, responders jump into external tracing tools to find which downstream dependency is failing.",
        competitorOutcome: "Catalog shows owners, not live health",
        oneuptimeExperience:
          "OneUptime's live topology highlights the degraded Redis cluster edge immediately, attaches failing traces and metrics to the incident, pages the owning team, and runs OneUptime AI to pinpoint the exact query regression.",
        oneuptimeOutcome: "Live blast-radius map + AI root cause",
      },
      {
        tag: "02 · Standardized Response & Communication",
        scenario:
          "High-severity incident requires coordinated runbook steps and customer transparency",
        competitorExperience:
          "Runbooks automate Slack, Jira, webhook, and status page steps, but recovery evidence comes from external uptime monitors, so engineers confirm it in another tool before resolving the incident.",
        competitorOutcome: "Manual verification across external tools",
        oneuptimeExperience:
          "OneUptime runbooks, Slack/Teams commands, live monitor verification, and automatic public/private status page updates operate on one real-time health state.",
        oneuptimeOutcome: "Verified recovery & zero stale status pages",
      },
      {
        tag: "03 · Enterprise Architecture Control",
        scenario:
          "Security team mandates full code auditability and in-region self-hosting",
        competitorExperience:
          "FireHydrant is vendor-hosted SaaS with US and EU instances; no self-hosted or air-gapped edition is offered.",
        competitorOutcome: "No in-cluster deployment offered",
        oneuptimeExperience:
          "Run OneUptime inside your own Kubernetes cluster with Apache 2.0 transparency, SAML/OIDC SSO, private network probes, and local LLM support.",
        oneuptimeOutcome: "Passes strict sovereignty reviews cleanly",
      },
    ],
    items: [
      {
        name: "Incident Response, Catalog & Runbooks",
        data: [
          {
            title: "Service Catalog & Live Topology Maps",
            description:
              "Track services, ownership, dependencies, and real-time request health",
            productColumn: "Synced catalog; no live health",
            oneuptimeColumn: "Catalog + Live OTel Topology",
          },
          {
            title: "Automated Runbooks & Workflows",
            description:
              "Trigger diagnostics, ChatOps actions, and ticketing automatically",
            productColumn: "tick",
            oneuptimeColumn: "Runbooks + 5,000+ workflows",
          },
          {
            title: "Slack & Microsoft Teams Command",
            description:
              "Manage incidents, roles, and updates directly from chat",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Retrospectives & Postmortems",
            description:
              "Automatic timelines, structured templates, and action items",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "On-Call Scheduling & Live Call Routing",
            description:
              "Multi-layer rotations, escalations, voice/SMS/push, and inbound hotlines",
            productColumn: "Signals module",
            oneuptimeColumn: "Built-in + Live Call Routing",
          },
        ],
      },
      {
        name: "Monitoring, Telemetry & AI",
        data: [
          {
            title: "Uptime, API & Synthetic Monitoring",
            description:
              "Global and private checks for websites, APIs, certs, and user journeys",
            productColumn: "Heartbeats only",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Logs, Metrics, Traces, Profiling & RUM",
            description:
              "OpenTelemetry-native full-stack observability linked to every service",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Kubernetes, Cloud & Infrastructure",
            description:
              "eBPF cluster insights, AWS/GCP/Azure, databases, queues, hosts, network",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Analysis & Fix PRs",
            description:
              "Correlates live telemetry + commits and opens reviewed GitHub/GitLab PRs",
            productColumn: "Live & retro AI summaries",
            oneuptimeColumn: "Live Telemetry RCA + Fix PRs",
          },
        ],
      },
      {
        name: "Status Pages & Deployment Sovereignty",
        data: [
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited pages and subscribers automatically driven by monitors",
            productColumn: "Incident/runbook-driven; no probes",
            oneuptimeColumn: "Monitor-linked & Unlimited",
          },
          {
            title: "Open Source (Apache 2.0)",
            description:
              "Public codebase on GitHub with SAML & OIDC SSO in Community Edition",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted & Air-Gapped",
            description:
              "Run on Kubernetes Helm or Docker Compose with zero outbound calls",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Recreate your service catalog, team ownership, and on-call schedules via the REST API or Terraform while running in parallel.",
      "Rebuild your runbooks as telemetry-aware OneUptime Runbooks and Workflows connected to live monitors.",
      "Stream OpenTelemetry spans into OneUptime to turn service entries into live dependency topology maps.",
      "Connect Slack, Microsoft Teams, Jira, and GitHub/GitLab natively without rebuilding team habits.",
      "Consolidate separate monitoring and status page tools into one unified system during your transition.",
      "Gain the option to deploy on Cloud, self-hosted Kubernetes, or air-gapped environments anytime.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to FireHydrant?",
        answer:
          "FireHydrant (now part of Freshworks) focuses on incident orchestration, a synced service catalog, and runbooks fed by external tools. OneUptime includes service catalogs, live OpenTelemetry topology maps, automated runbooks, on-call scheduling, and incident workflows—plus native uptime and synthetic monitoring, full-stack logs/metrics/traces/profiling/RUM, unlimited status pages, and an AI agent that diagnoses root cause and opens fix pull requests.",
      },
      {
        question:
          "Does OneUptime have automated runbooks and workflows like FireHydrant?",
        answer:
          "Yes. OneUptime ships with both structured Runbooks and a visual Workflow engine supporting 5,000+ integrations, webhooks, Slack/Teams actions, Jira/Linear sync, and custom JavaScript execution—triggered directly by monitors, alerts, incidents, or telemetry.",
      },
      {
        question: "How is OneUptime's service catalog better?",
        answer:
          "In OneUptime, every service in your catalog connects live to its uptime monitors, OpenTelemetry traces, logs, metrics, error tracking, dependencies, on-call owners, and status page components—giving responders real-time health next to ownership, not just catalog metadata.",
      },
      {
        question:
          "Does OneUptime support Slack and Microsoft Teams incident response?",
        answer:
          "Yes. Both Slack and Microsoft Teams are natively supported so engineers can declare incidents, assign roles, run playbooks, and communicate updates without leaving chat.",
      },
      {
        question: "Can we self-host OneUptime instead of relying on SaaS?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) deploys via Docker Compose or our signed Kubernetes Helm chart and supports fully air-gapped networks. Enterprise Edition adds SCIM, audit logs, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question: "Can we migrate from FireHydrant incrementally?",
        answer:
          "Yes. Teams typically migrate service by service—mirroring alert webhooks and schedules in OneUptime, connecting OpenTelemetry telemetry, and switching off the old paging once OneUptime pages the right people.",
      },
    ],
  },

  rootly: {
    productName: "Rootly",
    group: "incident-response",
    competitorArchetype: "Chat-Native Incident & Workflow Platform",
    heroHeadline:
      "Beyond Rootly. AI that reads telemetry it stores itself and opens the fix PR.",
    tagline:
      "Rootly automates incident workflows in Slack and Microsoft Teams and connects to external monitors via integrations. OneUptime owns the monitoring, OpenTelemetry telemetry, on-call, status pages, and AI code fixes in one open-source platform.",
    verdictSummary:
      "Get automated incident workflows plus native monitoring, full-stack OpenTelemetry observability, and an AI agent that fixes root causes in code.",
    cardHighlights: [
      "First-Party Telemetry + AI Fix PRs",
      "Native Monitoring & Unlimited Status Pages",
      "Open-Source, Self-Hostable & Air-Gapped",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Heartbeats only; no probes",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call & Incident Workflows",
        competitorStatus: "core",
        competitorLabel: "Core focus",
        oneuptimeLabel: "Full on-call, workflows & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Incident/workflow/API updates; no probes",
        oneuptimeLabel: "Monitor-linked, unlimited pages",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "External tools via connectors",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "Connector-dependent AI SRE",
        oneuptimeLabel: "First-party telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel:
          "Proprietary SaaS; only connectors and agents run in your network",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Monitoring stops at heartbeats: no endpoint probes, synthetic checks, or OpenTelemetry storage, so every diagnostic depends on external observability vendors.",
      "AI SRE capabilities depend on fragile cross-vendor API connectors rather than querying a unified native telemetry graph.",
      "Status pages update by hand, by workflow, or via API; with no probes of its own, endpoint health has to come from third-party uptime tools.",
      "Proprietary SaaS; only connectors and agents (the Edge Connector and Private Agent) run inside your network.",
    ],
    oneuptimeAdvantages: [
      "First-party telemetry graph: OneUptime AI queries native traces, logs, metrics, exceptions, profiles, and deploys directly with zero connector lag—and opens reviewed fix PRs.",
      "Complete reliability platform: native global & private monitoring, full-stack OpenTelemetry observability, on-call with live call routing, visual workflows, runbooks, and unlimited status pages.",
      "Built-in MCP server lets Claude, Cursor, and engineering agents query live incidents and telemetry directly from your IDE.",
      "Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or completely air-gapped networks with local LLMs.",
    ],
    productDescription:
      "Rootly streamlines incident management, Slack and Teams workflows, retrospectives, and on-call coordination, layered with AI assistance over third-party observability integrations. Because Rootly does not provide its own monitoring probes or OpenTelemetry engine, teams still operate separate APM, logging, and uptime vendors alongside it.",
    competitorFocus:
      "Incident workflow automation layered on top of external monitoring and observability vendors.",
    oneUptimeDescription:
      "OneUptime fuses incident workflow automation with native monitoring, OpenTelemetry logs/metrics/traces/profiling/RUM, infrastructure visibility, unlimited status pages, and an AI reliability agent that diagnoses live telemetry and opens pull requests—all in one open-source platform.",
    oneuptimeFocus:
      "First-party observability, incident automation, and AI root-cause remediation in one unified platform.",
    description:
      "Rootly automates incident workflows in Slack and Microsoft Teams and bridges external observability vendors. OneUptime delivers automated incident workflows, on-call rotations, and retrospectives inside a complete open-source observability platform—with native monitoring, OpenTelemetry logs, metrics, and traces, unlimited status pages, and an AI agent that diagnoses live telemetry and opens fix pull requests.",
    descriptionLine2:
      "Why bolt an incident orchestrator onto four separate monitoring vendors when one unified platform detects, diagnoses, fixes, and communicates natively?",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "First-Party Telemetry Makes AI Dramatically Better",
        description:
          "An AI agent is only as good as the data it can inspect. OneUptime AI queries native traces, logs, metrics, exceptions, and recent commits directly inside OneUptime—and opens reviewed GitHub or GitLab fix PRs.",
        icon: "ai",
      },
      {
        title: "One Unified Platform Instead of Fragile Glue",
        description:
          "Replace Rootly plus separate uptime monitors, APM, and log management vendors with one cohesive platform where every signal shares the same timeline.",
        icon: "unified",
      },
      {
        title: "Native Global, Synthetic & Infrastructure Monitoring",
        description:
          "Monitor websites, APIs, Playwright browser journeys, Kubernetes eBPF clusters, cloud accounts, databases, queues, hosts, and network devices out of the box.",
        icon: "monitoring",
      },
      {
        title: "Visual Workflows, Runbooks & Built-In MCP Server",
        description:
          "Automate every step of incident response across 5,000+ integrations, Slack, Microsoft Teams, and Jira—plus let coding agents inspect live telemetry through OneUptime's MCP server.",
        icon: "automation",
      },
      {
        title: "Unlimited Monitor-Driven Status Pages",
        description:
          "Run unlimited public and private status pages with unlimited subscribers that update straight from real monitor checks and incident states.",
        icon: "status-page",
      },
      {
        title: "Open Source, Self-Hostable & Air-Gap Ready",
        description:
          "Audit the Apache 2.0 Community Edition on GitHub, deploy via Docker Compose or Kubernetes Helm, and run completely air-gapped with local in-cluster LLMs.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · AI Incident Investigation",
        scenario:
          "Production error rate jumps 10x after a microservice deployment",
        competitorExperience:
          "Rootly coordinates the Slack channel while its AI SRE pulls evidence through third-party connectors to tools like Datadog, Grafana, New Relic, or Splunk and hands the fix to a coding agent such as Claude Code, Codex, Cursor, or Devin for a pull request; the telemetry itself stays in those outside tools.",
        competitorOutcome: "AI evidence held in outside tools",
        oneuptimeExperience:
          "OneUptime catches the error spike natively, correlates the exact failing trace waterfall, stack trace, and deploy commit inside one database, and OneUptime AI opens a pull request fix with cited evidence.",
        oneuptimeOutcome: "Native telemetry diagnosis straight to fix PR",
      },
      {
        tag: "02 · Consolidating Tool Sprawl",
        scenario:
          "Platform team wants one unified source of truth across SRE and development",
        competitorExperience:
          "Teams still maintain separate vendors for uptime checks, logs, traces, and infrastructure monitoring alongside Rootly.",
        competitorOutcome: "Multiple vendors, dashboards & alert pipelines",
        oneuptimeExperience:
          "Developers and SREs share one OpenTelemetry-native platform for monitoring, logs, metrics, traces, on-call, incidents, runbooks, and status pages.",
        oneuptimeOutcome: "One platform for every engineer",
      },
      {
        tag: "03 · Privacy-First AI & Self-Hosting",
        scenario:
          "Enterprise security prohibits sending production logs or code context to third-party SaaS AI",
        competitorExperience:
          "Rootly is proprietary SaaS. Its Edge Connector and Private Agent run inside your network and its AI can route through your own Azure OpenAI, but the platform itself runs in Rootly's cloud, with no self-hosted or air-gapped edition offered.",
        competitorOutcome: "Platform runs outside your boundary",
        oneuptimeExperience:
          "Self-host OneUptime on Kubernetes with secret redaction enforced before every model call, or point OneUptime AI directly at your own in-cluster Ollama or vLLM deployment.",
        oneuptimeOutcome: "Zero data leaves your security boundary",
      },
    ],
    items: [
      {
        name: "Incident Workflows, ChatOps & On-Call",
        data: [
          {
            title: "Slack & Microsoft Teams Incident Command",
            description:
              "Declare, coordinate, escalate, and resolve incidents inside chat",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Visual Workflow Automation & Runbooks",
            description:
              "Automated triage, ticketing, notifications, and 5,000+ integrations",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "On-Call Scheduling & Escalations",
            description:
              "Multi-layer rotations, overrides, SMS, voice, push, and live call routing",
            productColumn: "Separate on-call module",
            oneuptimeColumn: "Built-in + Live Call Routing",
          },
          {
            title: "Retrospectives, Postmortems & Analytics",
            description:
              "Auto-built timelines, templates, action items, and MTTR insights",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "Monitoring, Observability & AI",
        data: [
          {
            title: "Uptime, API & Synthetic Monitoring",
            description:
              "Global and private checks for websites, APIs, certs, and user flows",
            productColumn: "Heartbeats only",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "OpenTelemetry Logs, Metrics & Traces",
            description:
              "Native OTLP ingestion correlated straight to alerts and incidents",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Error Tracking, Profiling, RUM & Infra",
            description:
              "Exceptions, flamegraphs, real user monitoring, Kubernetes, cloud, DBs, queues",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Analysis & Fix PRs",
            description:
              "First-party telemetry RCA with evidence citations and GitHub/GitLab fix PRs",
            productColumn: "Via connectors; PRs via coding agents",
            oneuptimeColumn: "Native Telemetry RCA + Fix PRs",
          },
          {
            title: "Local / BYO LLM & MCP Server",
            description:
              "Bring your own keys or local in-cluster models plus IDE MCP server",
            productColumn: "MCP server; Azure OpenAI option",
            oneuptimeColumn: "BYO LLM, Local AI & MCP",
          },
        ],
      },
      {
        name: "Status Pages & Deployment Sovereignty",
        data: [
          {
            title: "Monitor-Driven Status Pages",
            description:
              "Unlimited public & private pages with unlimited subscribers",
            productColumn: "Incident/workflow/API updates; no probes",
            oneuptimeColumn: "Monitor-linked & Unlimited",
          },
          {
            title: "Open Source (Apache 2.0)",
            description:
              "Auditable Community Edition on GitHub with SAML & OIDC SSO",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted & Air-Gapped",
            description:
              "Deploy on Docker Compose or Kubernetes Helm with zero outbound calls",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Connect Slack, Microsoft Teams, Jira, and GitHub/GitLab quickly and replicate your incident workflows visually.",
      "Run OneUptime alongside Rootly via inbound webhooks during cutover, so every team verifies its paging before it switches.",
      "Replace external monitoring checkers at the same time, and drive your status pages from the same monitors, to eliminate vendor handoffs.",
      "Stream OpenTelemetry logs, metrics, and traces directly into OneUptime to power first-party AI investigations.",
      "Point OneUptime AI at your preferred LLM provider—or an in-cluster model—with built-in secret redaction.",
      "Keep full deployment freedom between OneUptime Cloud and self-hosted Kubernetes.",
    ],
    faq: [
      {
        question: "How is OneUptime different from Rootly?",
        answer:
          "Rootly orchestrates incident workflows in Slack and Microsoft Teams, and its AI SRE pulls context from third-party observability tools and hands fixes to coding agents. OneUptime combines incident workflows, on-call rotations, and retrospectives with built-in uptime monitoring, full-stack OpenTelemetry logs, metrics, traces, profiling, RUM, infrastructure monitoring, unlimited status pages, and an AI agent that diagnoses live telemetry and opens fix PRs.",
      },
      {
        question: "Why does native telemetry matter for AI incident response?",
        answer:
          "Because OneUptime stores your traces, logs, metrics, exceptions, and monitor checks natively, OneUptime AI queries live evidence immediately when an incident opens—without fragile third-party connectors—and turns that diagnosis straight into a reviewed pull request on GitHub or GitLab.",
      },
      {
        question: "Can OneUptime match Rootly's workflow automation?",
        answer:
          "Yes. OneUptime includes automated Runbooks and a visual Workflow builder with 5,000+ integrations, conditional triggers, Slack/Teams automation, Jira/Linear sync, webhooks, and custom code steps.",
      },
      {
        question:
          "Does OneUptime support bringing our own LLM or running local AI?",
        answer:
          "Yes. OneUptime AI supports your own LLM API keys as well as local, in-cluster models (such as Ollama or vLLM) on self-hosted and air-gapped deployments. All investigations are read-only and redact secrets before anything reaches a model.",
      },
      {
        question: "Can we self-host OneUptime?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (SAML and OIDC SSO included) runs on Docker Compose or Kubernetes via our signed Helm chart, with full air-gapped support. Enterprise Edition adds SCIM, audit logs, team compliance, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question: "How easy is it to transition from Rootly?",
        answer:
          "Teams connect Slack or Teams, recreate schedules and workflows via the UI, REST API, or Terraform, and verify alerts in parallel before retiring Rootly and any standalone monitoring tools.",
      },
    ],
  },

  xmatters: {
    productName: "xMatters",
    group: "incident-response",
    competitorArchetype: "Enterprise Notification & Workflow Engine",
    heroHeadline:
      "Beyond xMatters. Modern observability, incident response, and AI in one stack.",
    tagline:
      "xMatters focuses on enterprise alert routing, on-call, and Flow Designer integrations. OneUptime gives engineering teams native monitoring, OpenTelemetry observability, on-call, monitor-driven status pages, and AI root-cause PRs.",
    verdictSummary:
      "Replace enterprise notification routing with a fast, open-source, AI-native observability and reliability platform built for engineering teams.",
    cardHighlights: [
      "Modern SRE UX & Visual Workflows",
      "Full OpenTelemetry Observability",
      "AI Root-Cause PRs & Air-Gapped Ready",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "missing",
        competitorLabel: "Requires external tools",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call, Alerting & Flows",
        competitorStatus: "core",
        competitorLabel: "Enterprise alerting & on-call",
        oneuptimeLabel: "Modern on-call, live calls & workflows",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Advanced plan only",
        oneuptimeLabel: "Unlimited public & private pages",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI cause hints; no fix PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Vendor-hosted SaaS; no self-hosted edition offered",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Built as an enterprise notification router—lacks native monitoring, distributed tracing, log analytics, and infrastructure observability.",
      "Alert sources connect via prebuilt or custom Flow Designer integrations, and detection depends on those external tools because xMatters runs no checks of its own.",
      "Internal and public status pages come only with the Advanced plan, and with no native monitoring behind them, component health depends on alerts from external tools.",
      "Proprietary Everbridge SaaS hosted on Google Cloud; no self-hosted or air-gapped edition offered.",
    ],
    oneuptimeAdvantages: [
      "Intuitive modern engineering UX: launch monitors, on-call rotations, live call routing, status pages, and visual workflows in minutes.",
      "Complete OpenTelemetry observability—logs, metrics, traces, profiling, RUM, error tracking, Kubernetes, cloud, databases, and network devices—built in.",
      "OneUptime AI reads correlated telemetry and recent deploys to explain root cause and open reviewed GitHub or GitLab fix PRs.",
      "Open-source Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or air-gapped networks with full enterprise compliance.",
    ],
    productDescription:
      "Everbridge xMatters is an enterprise alerting, on-call, and workflow tool built to dispatch notifications from external monitoring and ITSM systems, with an Incident Console, status pages on its Advanced plan, and AI root-cause suggestions. It runs no endpoint checks, stores no logs, metrics, or traces, and its AI does not open fix pull requests.",
    competitorFocus:
      "Enterprise alert dispatch and notification flows relying on separate monitoring and observability vendors.",
    oneUptimeDescription:
      "OneUptime replaces fragmented enterprise notification glue with one modern, open-source reliability platform: native monitoring, full-stack OpenTelemetry observability, on-call scheduling with live call routing, automated workflows and runbooks, unlimited status pages, and an AI agent that diagnoses root cause and opens fix PRs.",
    oneuptimeFocus:
      "Modern end-to-end observability, incident response, and AI automation with enterprise governance and deployment freedom.",
    description:
      "xMatters routes notifications from external tools through enterprise workflows. OneUptime replaces notification silos with one open-source platform combining native monitoring, full-stack OpenTelemetry observability, on-call scheduling and live call routing, visual workflows, unlimited status pages, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Give engineering teams a fast, unified reliability platform while giving enterprise security teams ISO 27001, SOC 2 Type II, self-hosting, and air-gapped control.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Full Reliability & Observability—Not Just Notifications",
        description:
          "Replace alert dispatchers plus separate uptime monitors and APM tools with one unified platform that detects, diagnoses, and resolves outages.",
        icon: "unified",
      },
      {
        title: "AI Root-Cause Diagnosis & Pull Request Fixes",
        description:
          "xMatters' AI offers root-cause suggestions but opens no pull requests. OneUptime AI investigates the correlated traces, logs, metrics, and recent releases OneUptime stores to explain what broke and open a reviewed fix PR.",
        icon: "ai",
      },
      {
        title: "Clean Visual Workflows & Automated Runbooks",
        description:
          "Build conditional triage, ChatOps, Jira/ServiceNow sync, and automated diagnostics visually across 5,000+ integrations, triggered directly by native monitors and telemetry events.",
        icon: "automation",
      },
      {
        title: "Status Pages Synced to Live Monitors",
        description:
          "Publish unlimited public customer portals and SSO-protected internal stakeholder pages that stay synchronized automatically with live monitors and incidents.",
        icon: "status-page",
      },
      {
        title: "Complete Infrastructure & Cloud Visibility",
        description:
          "Monitor Kubernetes clusters, AWS/GCP/Azure, VMware, Proxmox, OpenStack, Ceph, databases, queues, hosts, and network devices right beside your on-call policies.",
        icon: "infrastructure",
      },
      {
        title: "Enterprise Governance, Self-Hosting & Air-Gap",
        description:
          "Run on ISO 27001 / CSA STAR Level 2 certified Cloud or deploy inside your own Kubernetes cluster—including fully air-gapped networks—with SAML/OIDC SSO, SCIM, and audit logs.",
        icon: "security",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Standardizing Alert Pipelines",
        scenario:
          "Enterprise IT and SRE teams onboard new services and alert sources",
        competitorExperience:
          "Alert sources connect via prebuilt or custom Flow Designer integrations that turn alerts from external monitoring tools into notifications, but responders get no unified telemetry view.",
        competitorOutcome: "Alerts arrive without telemetry context",
        oneuptimeExperience:
          "Services send standard OpenTelemetry signals and attach directly to OneUptime monitors, on-call policies, visual workflows, and live topology maps automatically.",
        oneuptimeOutcome: "Standardized OTel onboarding in minutes",
      },
      {
        tag: "02 · Executive & Customer Communications",
        scenario:
          "Multi-region service disruption requires internal executive briefings and public updates",
        competitorExperience:
          "xMatters notifies stakeholders and, on its Advanced plan, can publish internal or public status pages, but with no native monitoring, component health on those pages depends on alerts from external tools.",
        competitorOutcome: "Page health depends on outside tools",
        oneuptimeExperience:
          "OneUptime pairs instant multi-channel notifications with unlimited SSO-protected internal status pages and public customer status portals driven straight from live monitors.",
        oneuptimeOutcome: "Always-accurate stakeholder visibility",
      },
      {
        tag: "03 · Strict Security & Air-Gapped Enclaves",
        scenario:
          "Regulated enterprise requires zero external SaaS dependency for critical infrastructure",
        competitorExperience:
          "xMatters is vendor-hosted SaaS on Google Cloud; no self-hosted or air-gapped edition is offered.",
        competitorOutcome: "No air-gapped edition offered",
        oneuptimeExperience:
          "Deploy OneUptime behind your firewall or air gap via our signed Kubernetes Helm chart, private image registry, internal identity provider, and local AI models.",
        oneuptimeOutcome: "Full sovereignty on your own clusters",
      },
    ],
    items: [
      {
        name: "On-Call, Alerting & Workflow Automation",
        data: [
          {
            title: "Multi-Channel Escalations & Rotations",
            description:
              "Voice, SMS, push, email, Slack, and Microsoft Teams with complex rotations",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Live Incoming Call Routing",
            description:
              "Route inbound support and emergency calls straight to on-call teams",
            productColumn: "Base & Advanced plans",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Visual Workflows & Automated Runbooks",
            description:
              "No-code orchestration across 5,000+ integrations, webhooks, and custom code",
            productColumn: "Flow Designer",
            oneuptimeColumn: "Visual Workflows + Runbooks",
          },
          {
            title: "Incident Timelines, Roles & Postmortems",
            description:
              "Structured command, ChatOps collaboration, postmortems, and MTTR analytics",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "Monitoring, Observability & AI",
        data: [
          {
            title: "Uptime, API & Synthetic Monitoring",
            description:
              "Global and private probes for endpoints, certificates, and browser journeys",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "OpenTelemetry Logs, Metrics & Traces",
            description:
              "Native OTLP full-stack observability correlated to every alert and incident",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Kubernetes, Cloud, VMware & Network Monitoring",
            description:
              "Full infrastructure stack from eBPF clusters to switches, routers, and databases",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Analysis & Fix PRs",
            description:
              "Diagnoses live telemetry + deploys and opens GitHub/GitLab fix PRs",
            productColumn: "AI cause hints; no fix PRs",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "Status Pages & Enterprise Deployment",
        data: [
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers synced to live monitors",
            productColumn: "Advanced plan only",
            oneuptimeColumn: "Built-in & Unlimited",
          },
          {
            title: "Open Source (Apache 2.0)",
            description:
              "Public Community Edition with SAML & OIDC SSO included",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted & Air-Gapped",
            description:
              "Signed Kubernetes Helm chart and Docker Compose with zero outbound calls",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Enterprise Compliance & Governance",
            description:
              "ISO 27001, CSA STAR Level 2, SOC 2 Type II, HIPAA BAA, SCIM & audit logs",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Run OneUptime alongside xMatters via webhooks and APIs while migrating schedules and workflows team by team.",
      "Rebuild Flow Designer integrations as visual workflows with native monitoring triggers.",
      "Unify internal stakeholder updates and external customer transparency with built-in unlimited status pages.",
      "Bring existing OpenTelemetry instrumentation directly into OneUptime for instant trace, log, and metric correlation.",
      "Preserve enterprise governance with SAML/OIDC SSO, SCIM provisioning, RBAC, audit logs, and custom data residency.",
      "Unlock self-hosted Kubernetes and air-gapped deployment options whenever security requirements demand them.",
    ],
    faq: [
      {
        question: "Why switch from xMatters to OneUptime?",
        answer:
          "xMatters focuses on routing alerts from external monitoring tools through enterprise flows. OneUptime gives you on-call scheduling, live call routing, visual workflows, and ChatOps inside a complete open-source observability platform—adding native monitoring, OpenTelemetry logs, metrics, traces, infrastructure visibility, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question: "Can OneUptime replace xMatters Flow Designer?",
        answer:
          "Yes. OneUptime's visual Workflow engine and automated Runbooks support conditional branching, webhooks, custom JavaScript, ServiceNow/Jira/Slack/Teams actions, and 5,000+ integrations—directly connected to live monitoring and telemetry events.",
      },
      {
        question:
          "Does OneUptime meet enterprise security and compliance requirements?",
        answer:
          "Yes. OneUptime Cloud is ISO/IEC 27001, 27017, 27018, 9001 and CSA STAR Level 2 certified, SOC 2 Type II and PCI DSS attested, and supports GDPR DPA and HIPAA BAA. The Apache 2.0 Community Edition includes SAML and OIDC SSO, and the Enterprise Edition adds SCIM, audit logs, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question:
          "Can OneUptime run in air-gapped or private cloud environments?",
        answer:
          "Yes. OneUptime deploys on Kubernetes with our signed Helm chart or Docker Compose on a single host, and operates fully air-gapped with images mirrored to your private registry and local AI models.",
      },
      {
        question: "Does OneUptime include customer and internal status pages?",
        answer:
          "Yes. OneUptime includes unlimited public and SSO-protected private status pages with unlimited subscribers that update automatically from your monitors and incidents. xMatters offers internal and public status pages on its Advanced plan, with no native monitoring behind them.",
      },
      {
        question: "How do teams migrate off xMatters safely?",
        answer:
          "Recreate schedules and escalation policies through OneUptime's API or Terraform provider, dual-route alerts via webhooks during verification, and cut over once every escalation is verified.",
      },
    ],
  },
};
