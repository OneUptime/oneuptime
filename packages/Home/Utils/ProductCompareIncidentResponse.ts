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
      "PagerDuty wakes engineers up. OneUptime detects the outage, correlates the traces and logs, drafts the root-cause PR, updates your status page, and closes the loop in one open-source platform.",
    verdictSummary:
      "Replace PagerDuty plus separate uptime monitors, APM, logs, and status pages with one AI-native reliability platform.",
    cardHighlights: [
      "Native Monitoring & OTel APM",
      "AI Root-Cause & Fix PRs",
      "Built-In Status Pages & Live Call Routing",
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
        competitorStatus: "addon",
        competitorLabel: "Separate module, subscriber caps",
        oneuptimeLabel: "Unlimited pages & subscribers",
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
        competitorLabel: "Alert summaries only",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Proprietary SaaS only",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Alerting router only: depends on external monitors, log stores, and APM suites to actually know what broke.",
      "Responders wake up to a webhook payload and must tab across four disconnected consoles to gather telemetry.",
      "Status pages, AIOps correlation, and runbook automation live in separate modules rather than sharing a single telemetry graph.",
      "Closed-source SaaS only—cannot be self-hosted inside your VPC or deployed behind an air gap.",
    ],
    oneuptimeAdvantages: [
      "Native uptime, synthetic, infrastructure, and OpenTelemetry monitoring triggers on-call alerts with full evidence attached.",
      "OneUptime AI reads correlated traces, logs, metrics, and recent deploys automatically and opens a reviewed fix PR on GitHub or GitLab.",
      "Public and private status pages update directly from live monitors and incidents with unlimited subscribers and zero manual sync.",
      "Run managed on OneUptime Cloud or self-host on Kubernetes, Docker, or air-gapped networks with full data ownership.",
    ],
    productDescription:
      "PagerDuty is an established alerting router and on-call scheduler designed to receive webhooks from third-party monitoring systems and page responders. Because it does not monitor endpoints, ingest OpenTelemetry logs/metrics/traces, or inspect application code, teams still assemble a multi-vendor stack around it and bridge the gaps manually during outages.",
    competitorFocus:
      "Specialized in routing alerts from external tools—leaving monitoring, telemetry investigation, root-cause fixes, and self-hosting to other vendors.",
    oneUptimeDescription:
      "OneUptime unifies every stage of the reliability lifecycle in one open-source platform: global and private monitoring, on-call rotations, live call routing, incident collaboration, automated status pages, OpenTelemetry logs/metrics/traces/profiling/RUM, infrastructure observability, visual workflows, and an AI agent that diagnoses root cause and opens pull requests.",
    oneuptimeFocus:
      "One AI-native observability and reliability platform from first failed check to merged fix and customer update.",
    description:
      "PagerDuty routes alerts from external monitoring tools to on-call responders, but stops at the page. OneUptime combines on-call scheduling, live call routing, and incident management with native uptime monitoring, unlimited status pages, full-stack OpenTelemetry observability, and an AI agent that investigates telemetry and opens fix pull requests—available on Cloud, self-hosted, or air-gapped.",
    descriptionLine2:
      "Eliminate the gap between getting paged and resolving production outages. Every monitor check, trace waterfall, log line, AI root-cause report, and status update stays connected on one timeline.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "End-to-End Context, Not a Bare Webhook",
        description:
          "PagerDuty wakes your engineer with a third-party payload and leaves them hunting across dashboards. OneUptime opens the incident with failing probe results, correlated trace waterfalls, error logs, and affected service topology already attached.",
        icon: "unified",
      },
      {
        title: "AI That Diagnoses Telemetry and Opens Fix PRs",
        description:
          "Because OneUptime owns both the incident timeline and the underlying OpenTelemetry data, OneUptime AI pinpoints the exact deploy or bottleneck, cites every metric and span, and drafts a fix PR on GitHub or GitLab for your review.",
        icon: "ai",
      },
      {
        title: "Native Global, Synthetic & Infrastructure Monitoring",
        description:
          "Monitor websites, APIs, multi-step Playwright synthetics, Kubernetes clusters, cloud accounts, databases, queues, hosts, and network devices directly—no brittle alert pipelines to wire up.",
        icon: "monitoring",
      },
      {
        title: "Built-In Status Pages That Update Automatically",
        description:
          "Publish unlimited public and private status pages on your own domains with unlimited subscribers. Monitors and incidents keep customers informed automatically across email, SMS, Slack, Teams, and webhooks.",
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
          "An external APM fires a webhook into PagerDuty. The responder acknowledges the page, switches to Datadog or Grafana to inspect metrics, jumps to a log tool to grep errors, opens GitHub to hunt recent commits, and manually posts updates to a separate status page.",
        competitorOutcome: "4+ disconnected tools, slow manual triage",
        oneuptimeExperience:
          "OneUptime's synthetic check and latency alert open an incident automatically, page the primary on-call engineer, and attach the slow trace waterfall and error logs. OneUptime AI identifies the misconfigured connection pool from the latest release and prepares a fix PR while your status page updates automatically.",
        oneuptimeOutcome: "Single timeline from detection to fix PR",
      },
      {
        tag: "02 · Incident Command & Customer Trust",
        scenario:
          "Major regional degradation requiring coordinated response and executive updates",
        competitorExperience:
          "Engineers coordinate in Slack while updating PagerDuty notes, separately edit Atlassian Statuspage for customers, and copy timelines into a wiki for postmortems—leaving gaps between internal reality and external communication.",
        competitorOutcome: "Manual sync overhead & stale updates",
        oneuptimeExperience:
          "Responders run the entire incident from Slack, Microsoft Teams, or OneUptime's incident view. Runbooks trigger automated diagnostics, customer-facing public and private status pages reflect real service health, and structured postmortems capture the complete timeline automatically.",
        oneuptimeOutcome: "Synchronized internal & external truth",
      },
      {
        tag: "03 · Regulated & Sovereign Infrastructure",
        scenario:
          "Defense, banking, or healthcare team needing full telemetry sovereignty",
        competitorExperience:
          "PagerDuty is closed-source SaaS only. Sensitive incident payloads, service metadata, and responder schedules must leave your network and depend on external cloud availability.",
        competitorOutcome: "SaaS-only vendor lock-in",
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
            productColumn: "Separate module / Enterprise",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Alert Deduplication & Grouping",
            description:
              "Suppress alert storms and group correlated signals automatically",
            productColumn: "Separate AIOps module",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident-Aware Quiet Context",
            description:
              "Attach live traces, logs, and failing probe screenshots straight onto the alert",
            productColumn: "Webhook text only",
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
              "HTTP/HTTPS, TCP, UDP, DNS, SSL, ICMP, and Playwright browser checks",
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
            productColumn: "Alert metadata summary",
            oneuptimeColumn: "Full telemetry + code RCA",
          },
          {
            title: "Automated Fix Pull Requests",
            description:
              "Opens reviewed fix PRs on GitHub and GitLab with cited evidence",
            productColumn: "",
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
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Visual Workflows & Automated Runbooks",
            description:
              "Trigger diagnostics, ticketing, and remediation across 5,000+ integrations",
            productColumn: "Separate automation module",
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
            productColumn: "Separate module",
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
            productColumn: "",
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
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Air-Gapped Operation",
            description:
              "Zero outbound connectivity, signed Helm chart, private image registry",
            productColumn: "",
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
      "Recreate rotations, escalation ladders, overrides, and live call routing policies cleanly through the UI, REST API, or Terraform provider.",
      "Replace external uptime checkers and status page tools simultaneously so alerts carry real telemetry from day one.",
      "Point existing OpenTelemetry collectors at OneUptime to connect logs, metrics, and traces directly to your on-call policies.",
      "Connect GitHub or GitLab repositories so OneUptime AI begins surfacing root causes and opening fix PRs immediately.",
      "Deploy on OneUptime Cloud or inside your own Kubernetes cluster with identical schemas and full API portability.",
    ],
    faq: [
      {
        question: "How is OneUptime fundamentally different from PagerDuty?",
        answer:
          "PagerDuty is an alerting router that waits for external monitoring tools to send webhooks. OneUptime is a complete AI-native observability and reliability platform: it runs your uptime and synthetic checks, ingests OpenTelemetry logs, metrics, traces, profiles, and RUM, pages on-call engineers (including live incoming call routing), runs an AI root-cause investigation that opens a fix pull request, and updates your public and private status pages automatically—all on one timeline.",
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
          "Most of PagerDuty's integrations exist because PagerDuty has no built-in monitoring or observability. OneUptime includes native website, API, synthetic, Kubernetes, cloud, host, database, queue, and network monitoring plus native OpenTelemetry ingestion—eliminating dozens of brittle webhook bridges. For everything else, OneUptime integrates natively with Slack, Microsoft Teams, GitHub, GitLab, Jira, Linear, incoming webhooks, REST API, Terraform, MCP, and 5,000+ workflow connections.",
      },
      {
        question: "How does OneUptime AI compare to PagerDuty Advance?",
        answer:
          "PagerDuty Advance summarizes alert payloads and chat threads because PagerDuty cannot see your underlying telemetry or source code. OneUptime AI queries your live traces, logs, metrics, exceptions, and recent deploys inside the same platform, explains the exact root cause with cited evidence, and opens a pull request with a proposed fix on GitHub or GitLab. Investigations are read-only, secrets are redacted automatically, and you can bring your own LLM or run a local model in-cluster.",
      },
      {
        question: "Can we migrate from PagerDuty without risking missed pages?",
        answer:
          "Yes. Teams typically run OneUptime and PagerDuty in parallel during cutover, routing existing alert sources via webhooks or OpenTelemetry while validating rotations, escalation policies, and Slack/Teams workflows team by team. Once verified, you can retire PagerDuty alongside any separate status page and uptime tools.",
      },
      {
        question: "Can we self-host OneUptime or run it behind an air gap?",
        answer:
          "Yes—something PagerDuty cannot offer. OneUptime's Apache 2.0 Community Edition deploys on Docker Compose or Kubernetes via our signed Helm chart, and runs completely air-gapped with images mirrored to your private registry, internal identity and mail relays, and local AI models.",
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
    competitorArchetype: "Slack-First Incident Coordinator",
    heroHeadline:
      "Beyond Incident.io. Coordinate incidents where your telemetry lives.",
    tagline:
      "Incident.io manages the Slack channel after someone notices a problem. OneUptime detects the failure, investigates the traces and logs with AI, opens the fix PR, and runs Slack and Teams response natively.",
    verdictSummary:
      "Get Slack-native incident workflows plus built-in monitoring, OpenTelemetry observability, status pages, and AI code fixes in one platform.",
    cardHighlights: [
      "Slack & Teams Command + Full Telemetry",
      "Built-In Monitoring & Synthetics",
      "Open-Source & Self-Hostable",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call & Slack/Teams Response",
        competitorStatus: "core",
        competitorLabel: "Slack-centric workflows",
        oneuptimeLabel: "Native Slack, Teams & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "partial",
        competitorLabel: "Basic pages, manual triggers",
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
        competitorStatus: "partial",
        competitorLabel: "Chat summaries & suggestions",
        oneuptimeLabel: "Live telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Proprietary SaaS only",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Zero built-in monitoring or telemetry—relies entirely on external tools to detect outages and diagnose root cause.",
      "Deeply tied to Slack as the primary control plane; teams using Microsoft Teams or needing standalone web/air-gapped workflows face friction.",
      "AI features mainly summarize Slack chatter rather than inspecting live OpenTelemetry traces, profiling flamegraphs, and code to open a fix PR.",
      "Closed-source SaaS with no self-hosted or air-gapped deployment path for regulated environments.",
    ],
    oneuptimeAdvantages: [
      "Full bi-directional Slack and Microsoft Teams incident command paired with a complete web console, mobile push, SMS, voice, and live call routing.",
      "Every incident starts with live monitoring failures, correlated traces, logs, metrics, exceptions, and topology maps already inside the workspace.",
      "OneUptime AI investigates actual telemetry and commits to identify root cause and open a GitHub or GitLab fix PR for review.",
      "Open-source Apache 2.0 core with full self-hosting, air-gapped support, and OpenTelemetry standardization.",
    ],
    productDescription:
      "Incident.io delivers a polished Slack-first incident coordination workflow for declaring incidents, assigning roles, and running follow-ups. Because it has no monitoring probes, no log/metric/trace engine, and no infrastructure observability, responders still switch to external observability tools to investigate what actually broke.",
    competitorFocus:
      "Focused on Slack-based incident coordination and on-call workflows without native monitoring, telemetry, or self-hosting.",
    oneUptimeDescription:
      "OneUptime delivers fast Slack and Microsoft Teams incident coordination inside a complete AI-native observability platform. Detection, on-call escalation, live telemetry investigation, AI root-cause PRs, automated status pages, and postmortems share one unified engine.",
    oneuptimeFocus:
      "Full-lifecycle reliability: detect, coordinate in Slack or Teams, diagnose with OpenTelemetry + AI, fix in code, and update customers.",
    description:
      "Incident.io excels at Slack incident coordination, but relies on external tools for monitoring, observability, and actual debugging. OneUptime brings Slack and Microsoft Teams incident response together with built-in uptime monitoring, full-stack OpenTelemetry logs, metrics, traces, and profiling, automated status pages, and an AI agent that opens fix pull requests.",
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
          "Instead of pasting screenshots from another APM into Slack, OneUptime links every incident directly to failing monitors, distributed traces, error logs, flamegraphs, and service topology.",
        icon: "observability",
      },
      {
        title: "Real AI Root Cause & Fix PRs—Not Just Chat Summaries",
        description:
          "OneUptime AI reads your actual metrics, traces, logs, and recent deploys the instant an incident opens, cites the exact evidence, and opens a pull request on GitHub or GitLab.",
        icon: "ai",
      },
      {
        title: "First-Class Slack AND Microsoft Teams Support",
        description:
          "Declare incidents, assign roles, trigger runbooks, and post status updates from either Slack or Microsoft Teams—without locking your response workflow to a single chat vendor.",
        icon: "incident",
      },
      {
        title: "Built-In Monitoring & Synthetic Checks",
        description:
          "Monitor APIs, websites, user journeys, Kubernetes clusters, databases, queues, and cloud infrastructure natively so incidents open seconds after failure.",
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
          "An external monitor alerts Incident.io, which spins up a Slack channel. Engineers manually hunt through Datadog, Sentry, and CloudWatch, paste snippets back into Slack, and rely on AI to summarize what humans already typed.",
        competitorOutcome: "Human-driven context copying across tools",
        oneuptimeExperience:
          "OneUptime detects the latency breach, opens the incident and Slack/Teams channel automatically, attaches the slow traces and database metrics, and runs OneUptime AI to pinpoint the exact leak and open a fix PR.",
        oneuptimeOutcome: "Telemetry-backed RCA ready before engineers join",
      },
      {
        tag: "02 · Multi-Team Enterprise Collaboration",
        scenario:
          "Engineering uses Slack while IT operations and leadership use Microsoft Teams",
        competitorExperience:
          "Incident.io's core experience revolves around Slack, creating friction for cross-functional teams running Microsoft Teams or requiring private internal status portals for stakeholders.",
        competitorOutcome: "Fragmented cross-team communication",
        oneuptimeExperience:
          "Native Slack and Microsoft Teams integrations work seamlessly alongside SSO-protected private status pages, structured incident timelines, and automated runbooks.",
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
            productColumn: "Limited",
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
            productColumn: "Manual / webhook steps",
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
            productColumn: "Separate module",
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
            productColumn: "",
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
            productColumn: "",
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
            productColumn: "Chat summarization",
            oneuptimeColumn: "Telemetry RCA + Fix PRs",
          },
          {
            title: "Built-In MCP Server",
            description:
              "Connect AI coding assistants directly to live incidents and telemetry",
            productColumn: "",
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
            productColumn: "Manual / basic",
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
      "Connect Slack and Microsoft Teams workspaces in minutes and import your incident severities, roles, and workflows.",
      "Replace Incident.io's alert webhooks with native OneUptime monitors and OpenTelemetry pipelines gradually at your own pace.",
      "Keep all existing alert integrations active during transition via OneUptime's REST API and incoming webhooks.",
      "Consolidate separate status page, on-call, and uptime tools into a single timeline with zero disruption to responders.",
      "Activate OneUptime AI on your GitHub or GitLab repositories to move from chat summaries to real code fixes.",
      "Maintain full portability between OneUptime Cloud and self-hosted Kubernetes deployments.",
    ],
    faq: [
      {
        question: "Why choose OneUptime over Incident.io?",
        answer:
          "Incident.io organizes your Slack response, but it cannot monitor your services, store your logs, metrics, and traces, or debug production telemetry. OneUptime gives you fast Slack and Microsoft Teams incident workflows inside a unified observability platform—so the alert, the trace waterfall, the AI root-cause fix PR, and the customer status page all operate together.",
      },
      {
        question:
          "Does OneUptime support Slack-driven incident response like Incident.io?",
        answer:
          "Yes. Teams can declare incidents, assign responders, update severities, post public status updates, run workflows, and resolve incidents straight from Slack—and OneUptime offers the same first-class experience for Microsoft Teams as well.",
      },
      {
        question:
          "How is OneUptime AI different from Incident.io's AI features?",
        answer:
          "Because Incident.io only sees chat messages and webhook text, its AI mostly summarizes conversations. OneUptime AI queries your live OpenTelemetry traces, logs, metrics, exceptions, and recent commits, writes a cited root-cause analysis, and opens a fix pull request on GitHub or GitLab for your team to review.",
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
          "You can connect Slack or Teams, mirror your on-call schedules and escalation policies, and ingest alerts from existing monitoring tools via webhooks in parallel before retiring Incident.io—zero downtime and zero missed pages.",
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
      "With Opsgenie being sunset into Jira Service Management, teams face a forced migration. Upgrade to one open-source, AI-native platform for on-call, monitoring, status pages, and full-stack observability.",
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
        competitorStatus: "missing",
        competitorLabel: "Requires external tools",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call, Routing & Escalations",
        competitorStatus: "core",
        competitorLabel: "Sunset into JSM",
        oneuptimeLabel: "Active, modern on-call + live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Requires Statuspage separately",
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
        competitorLabel: "Closed Atlassian SaaS",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Atlassian is retiring standalone Opsgenie and pushing teams into Jira Service Management—a heavy ITSM suite built for IT ticketing, not engineering SRE speed.",
      "Never included native uptime monitoring, OpenTelemetry observability, or built-in customer status pages.",
      "Locks your reliability workflows inside a closed ecosystem where status pages, alerting, and observability are fragmented across separate products.",
      "Zero self-hosting or air-gapped option—and no AI agent that inspects telemetry and opens code fixes.",
    ],
    oneuptimeAdvantages: [
      "Purpose-built for engineering and SRE teams—replace Opsgenie's schedules, heartbeats, routing rules, and escalations without adopting heavyweight ITSM.",
      "Gain native uptime monitoring, synthetic checks, unlimited status pages, full-stack OpenTelemetry observability, and infrastructure monitoring in one upgrade.",
      "OneUptime AI investigates live traces, logs, and recent deploys automatically and opens reviewed fix pull requests on GitHub or GitLab.",
      "Apache 2.0 open-source foundation with Cloud, self-hosted Kubernetes/Docker, and air-gapped deployment—you will never be sunset again.",
    ],
    productDescription:
      "Opsgenie served engineering teams for years as a flexible alerting and on-call scheduler, including heartbeat monitoring and routing rules. With Atlassian discontinuing standalone Opsgenie in favor of Jira Service Management, engineering teams are forced to migrate—and many do not want their incident response buried inside an IT service desk.",
    competitorFocus:
      "Standalone alerting router being folded into Jira Service Management, with no native monitoring, telemetry, or self-hosted option.",
    oneUptimeDescription:
      "OneUptime gives Opsgenie teams a clean, engineering-first home that goes far beyond alert routing: on-call rotations, heartbeats, live call routing, global and private monitoring, unlimited status pages, full-stack OpenTelemetry observability, automated workflows, and an AI reliability agent—open source and built to last.",
    oneuptimeFocus:
      "Engineering-first reliability and observability in one unified, open-source platform you control.",
    description:
      "As Opsgenie sunsets into Jira Service Management, OneUptime offers engineering teams a far stronger path forward than ITSM lock-in. Migrate your on-call rotations, escalations, and heartbeats into one open-source platform that also brings native monitoring, status pages, OpenTelemetry logs, metrics, and traces, and AI root-cause fix PRs.",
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
          "Migrating into Jira Service Management forces engineers through IT service desk queues, complex permission schemes, and fragmented add-ons for status pages and monitoring.",
        competitorOutcome: "Forced into bloated ITSM tooling",
        oneuptimeExperience:
          "Teams import schedules, escalation ladders, and heartbeat checks into OneUptime in parallel via API/Terraform, keep Jira synced via native workflows, and consolidate monitoring and status pages in the same rollout.",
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
          "Opsgenie alerts the team, while someone separately logs into Atlassian Statuspage to update affected components and manually writes updates throughout the outage.",
        competitorOutcome: "Disconnected alerting and status tools",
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
            productColumn: "Retiring into JSM",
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
            productColumn: "Basic",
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
            productColumn: "Separate Atlassian Statuspage",
            oneuptimeColumn: "Built-in & Unlimited",
          },
          {
            title: "Jira, Slack & Teams Integration",
            description:
              "Bi-directional issue creation and chat-driven incident response",
            productColumn: "Atlassian-centric",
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
      "Migrate off Opsgenie cleanly before end-of-life without forcing engineers into Jira Service Management.",
      "Recreate on-call schedules, escalation rules, and heartbeat checks via UI, REST API, or Terraform while running both systems in parallel.",
      "Keep bi-directional Jira integration via OneUptime Workflows while gaining native Slack and Microsoft Teams incident response.",
      "Retire separate uptime checkers and Atlassian Statuspage in the same migration with built-in monitors and unlimited status pages.",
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
          "Yes. Route alerts from your existing monitoring stack to both Opsgenie and OneUptime via webhooks while validating rotations, escalation policies, and notifications team by team before switching off Opsgenie.",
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
    competitorArchetype: "Alerting & Incident Response Tool",
    heroHeadline:
      "Beyond Squadcast. Unify incident response with full observability and AI.",
    tagline:
      "Squadcast tracks alerts and SLOs from other tools. OneUptime monitors your entire stack, ingests OpenTelemetry telemetry, pinpoints root cause with AI, opens fix PRs, and manages incidents in one place.",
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
        competitorLabel: "Basic status pages",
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
        competitorStatus: "missing",
        competitorLabel: "No telemetry RCA or code PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Proprietary SaaS only",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Cannot monitor websites, APIs, servers, or containers directly—every incident starts from an external integration.",
      "No built-in logs, metrics, traces, profiling, or RUM, forcing engineers to leave Squadcast the moment they start debugging.",
      "No AI agent capable of reading live telemetry and code to open a pull request fix.",
      "Closed-source SaaS only—cannot be audited, self-hosted, or run inside air-gapped networks.",
    ],
    oneuptimeAdvantages: [
      "Combines on-call, incident management, runbooks, and SLO tracking with native global/synthetic monitoring and OpenTelemetry observability.",
      "OneUptime AI investigates failing traces, logs, metrics, and deploys automatically and drafts reviewed fix pull requests.",
      "Monitor-linked public and private status pages with unlimited subscribers and full HTML/CSS/JS customization.",
      "Open-source Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or air-gapped clusters.",
    ],
    productDescription:
      "Squadcast focuses on SRE incident response, on-call scheduling, alert deduplication, and SLO tracking driven by external alerting webhooks. While useful as an alerting router, it leaves uptime monitoring, infrastructure health, OpenTelemetry telemetry, and deep root-cause debugging to other platforms.",
    competitorFocus:
      "Alert aggregation and on-call management requiring separate monitoring, APM, log, and infrastructure tools.",
    oneUptimeDescription:
      "OneUptime brings SRE incident response together with native monitoring, OpenTelemetry logs/metrics/traces/profiling/RUM, Kubernetes and cloud observability, unlimited status pages, visual workflows, and an AI agent that diagnoses root cause and opens fix pull requests.",
    oneuptimeFocus:
      "Complete SRE reliability and observability in one open-source, AI-native platform.",
    description:
      "Squadcast routes alerts from external monitoring tools into on-call workflows. OneUptime delivers the full reliability loop in one open-source platform: native uptime and synthetic monitoring, OpenTelemetry logs, metrics, and traces, on-call scheduling with live call routing, unlimited status pages, and an AI agent that diagnoses outages and opens fix PRs.",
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
          "Squadcast deduplicates webhooks based on text rules, but responders still cannot inspect live topology or network probe results inside the platform.",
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
          "Squadcast runs strictly as a proprietary cloud service with no self-hosted or air-gapped deployment model.",
        competitorOutcome: "Cannot satisfy strict in-boundary policies",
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
            productColumn: "Limited",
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
            productColumn: "",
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
            productColumn: "Basic",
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
      "Enable OneUptime AI to move from manual alert triage to automated root-cause reports and fix PRs.",
      "Choose between managed OneUptime Cloud or self-hosted Kubernetes/Docker with full API compatibility.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Squadcast?",
        answer:
          "Squadcast focuses on alert routing, on-call schedules, and incident response fed by external monitoring tools. OneUptime includes all of those incident response capabilities inside a complete, open-source observability platform—adding native uptime and synthetic monitoring, OpenTelemetry logs, metrics, traces, profiling, RUM, infrastructure monitoring, unlimited status pages, and AI root-cause fix PRs.",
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
          "Yes. Unlike Squadcast's SaaS-only model, OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) deploys on Docker Compose or Kubernetes via our signed Helm chart, and supports completely air-gapped operation.",
      },
      {
        question: "How does migration from Squadcast work?",
        answer:
          "Recreate your teams, rotations, and escalation rules via UI, REST API, or Terraform, mirror alert webhooks during parallel verification, and cut over smoothly service by service with zero alerting gaps.",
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
      "FireHydrant orchestrates incident checklists and service catalogs after an external tool alerts. OneUptime brings monitoring, OpenTelemetry observability, runbooks, status pages, and AI root-cause PRs into one platform.",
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
        competitorStatus: "missing",
        competitorLabel: "Requires external monitors",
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
        competitorLabel: "Basic, manual updates",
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
        competitorLabel: "Retrospective & summary AI",
        oneuptimeLabel: "Live telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Proprietary SaaS only",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Service catalog entries are static metadata unless wired up manually—there is no native monitoring or distributed tracing feeding live service health.",
      "Zero built-in logs, metrics, traces, profiling, or infrastructure telemetry; engineers still jump to external observability stacks to find root cause.",
      "Runbooks orchestrate administrative tasks (opening channels, creating tickets) rather than pairing with live telemetry diagnosis and automated code fixes.",
      "Proprietary SaaS only with no open-source core, self-hosting, or air-gapped deployment capability.",
    ],
    oneuptimeAdvantages: [
      "Live Service Catalog & Topology Maps populated directly from real OpenTelemetry spans, monitors, and infrastructure discovery.",
      "Executable Runbooks and visual Workflows trigger alongside live monitoring failures, telemetry diagnostics, and Slack/Teams incident command.",
      "OneUptime AI investigates live traces, logs, metrics, and deploys automatically and opens reviewed fix pull requests on GitHub or GitLab.",
      "Open-source Apache 2.0 Community Edition with self-hosted Kubernetes/Docker and air-gapped deployment freedom.",
    ],
    productDescription:
      "FireHydrant combines incident response workflows, runbook automation, a service catalog, and on-call signals for SRE organizations. Because it lacks built-in monitoring and observability telemetry, its service catalog and runbooks stay disconnected from the live logs, traces, and metrics engineers rely on to actually resolve incidents.",
    competitorFocus:
      "Incident workflow orchestration and service catalogs dependent on external monitoring and observability suites.",
    oneUptimeDescription:
      "OneUptime unites live service catalogs, topology maps, automated runbooks, on-call rotations, and incident response with native monitoring, full-stack OpenTelemetry observability, unlimited status pages, and an AI agent that diagnoses root cause and opens fix pull requests.",
    oneuptimeFocus:
      "Live service reliability where monitoring, telemetry, topology, runbooks, status pages, and AI code fixes work as one system.",
    description:
      "FireHydrant automates incident coordination and runbooks, but relies on external platforms to detect failures and debug production systems. OneUptime brings service catalogs, automated runbooks, on-call scheduling, and incident workflows together with built-in uptime monitoring, OpenTelemetry logs, metrics, and traces, unlimited status pages, and AI root-cause fix PRs.",
    descriptionLine2:
      "Replace static service catalogs and fragmented incident tooling with a live, telemetry-backed reliability platform you can run on Cloud or self-host.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Live Service Topology—Not Static Catalog Entries",
        description:
          "OneUptime maps real request paths, error rates, and latency between services automatically from OpenTelemetry traces and monitors—so responders see live blast radius instantly.",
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
          "Instead of summarizing ticket fields after the fact, OneUptime AI analyzes live spans, logs, metrics, and recent releases to explain root cause and open a pull request fix.",
        icon: "ai",
      },
      {
        title: "Full-Stack OpenTelemetry Without Tool Sprawl",
        description:
          "Logs, metrics, distributed traces, error tracking, continuous profiling, RUM, security events, and infrastructure health all live inside the same platform as your incidents.",
        icon: "unified",
      },
      {
        title: "Unlimited Automatic Status Pages",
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
          "FireHydrant's runbook opens a Slack channel and links static catalog owners, while responders manually jump into external tracing tools to discover which downstream dependency is actually failing.",
        competitorOutcome: "Static catalog lags behind live failures",
        oneuptimeExperience:
          "OneUptime's live topology highlights the degraded Redis cluster edge immediately, attaches failing traces and metrics to the incident, pages the owning team, and runs OneUptime AI to pinpoint the exact query regression.",
        oneuptimeOutcome: "Live blast-radius map + AI root cause",
      },
      {
        tag: "02 · Standardized Response & Communication",
        scenario:
          "High-severity incident requires coordinated runbook steps and customer transparency",
        competitorExperience:
          "Runbooks trigger administrative updates in Slack and Jira, while engineers still check external uptime monitors and manually confirm recovery before clearing status pages.",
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
          "FireHydrant is a closed SaaS platform with no option to deploy inside your own cluster or air-gapped enclave.",
        competitorOutcome: "Blocked by SaaS-only architecture",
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
            productColumn: "Static service catalog",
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
            productColumn: "",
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
            productColumn: "Retrospective summaries",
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
            productColumn: "Manual updates",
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
      "Import your service catalog, team ownership, and on-call schedules via API or Terraform while running in parallel.",
      "Replace administrative runbooks with telemetry-aware OneUptime Runbooks and Workflows connected to live monitors.",
      "Stream OpenTelemetry spans into OneUptime to turn static service entries into live dependency topology maps.",
      "Connect Slack, Microsoft Teams, Jira, and GitHub/GitLab natively without rebuilding team habits.",
      "Consolidate separate monitoring and status page tools into one unified system during your transition.",
      "Gain the option to deploy on Cloud, self-hosted Kubernetes, or air-gapped environments anytime.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to FireHydrant?",
        answer:
          "FireHydrant focuses on incident orchestration, service catalogs, and runbooks fed by external tools. OneUptime includes service catalogs, live OpenTelemetry topology maps, automated runbooks, on-call scheduling, and incident workflows—plus native uptime and synthetic monitoring, full-stack logs/metrics/traces/profiling/RUM, unlimited status pages, and an AI agent that diagnoses root cause and opens fix pull requests.",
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
          "In OneUptime, every service in your catalog connects live to its uptime monitors, OpenTelemetry traces, logs, metrics, error tracking, dependencies, on-call owners, and status page components—giving responders real-time health instead of stale documentation.",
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
          "Yes. Teams typically migrate service by service—mirroring alert webhooks and schedules in OneUptime, connecting OpenTelemetry telemetry, and cutting over smoothly with zero downtime.",
      },
    ],
  },

  rootly: {
    productName: "Rootly",
    group: "incident-response",
    competitorArchetype: "Slack Incident & Workflow Platform",
    heroHeadline:
      "Beyond Rootly. AI that reads live telemetry and opens the fix PR.",
    tagline:
      "Rootly automates Slack incident workflows and connects to external monitors via integrations. OneUptime owns the monitoring, OpenTelemetry telemetry, on-call, status pages, and AI code fixes in one open-source platform.",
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
        competitorStatus: "missing",
        competitorLabel: "Requires external tools",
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
        competitorLabel: "Incident-triggered only",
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
        competitorLabel: "Proprietary SaaS only",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "No built-in uptime monitoring, synthetic checks, or OpenTelemetry storage—every diagnostic depends on chaining external observability vendors.",
      "AI SRE capabilities depend on fragile cross-vendor API connectors rather than querying a unified native telemetry graph.",
      "Status pages cannot monitor endpoints on their own without third-party uptime tools.",
      "Proprietary SaaS only—no open-source auditability, self-hosting, or air-gapped deployment path.",
    ],
    oneuptimeAdvantages: [
      "First-party telemetry graph: OneUptime AI queries native traces, logs, metrics, exceptions, profiles, and deploys directly with zero connector lag—and opens reviewed fix PRs.",
      "Complete reliability platform: native global & private monitoring, full-stack OpenTelemetry observability, on-call with live call routing, visual workflows, runbooks, and unlimited status pages.",
      "Built-in MCP server lets Claude, Cursor, and engineering agents query live incidents and telemetry directly from your IDE.",
      "Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or completely air-gapped networks with local LLMs.",
    ],
    productDescription:
      "Rootly streamlines incident management, Slack workflows, retrospectives, and on-call coordination, layered with AI assistance over third-party observability integrations. Because Rootly does not provide its own monitoring probes or OpenTelemetry engine, teams still operate separate APM, logging, and uptime vendors alongside it.",
    competitorFocus:
      "Incident workflow automation layered on top of external monitoring and observability vendors.",
    oneUptimeDescription:
      "OneUptime fuses incident workflow automation with native monitoring, OpenTelemetry logs/metrics/traces/profiling/RUM, infrastructure visibility, unlimited status pages, and an AI reliability agent that diagnoses live telemetry and opens pull requests—all in one open-source platform.",
    oneuptimeFocus:
      "First-party observability, incident automation, and AI root-cause remediation in one unified platform.",
    description:
      "Rootly automates Slack incident workflows and bridges external observability vendors. OneUptime delivers automated incident workflows, on-call rotations, and retrospectives inside a complete open-source observability platform—with native monitoring, OpenTelemetry logs, metrics, and traces, unlimited status pages, and an AI agent that diagnoses live telemetry and opens fix pull requests.",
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
          "Replace Rootly plus separate uptime monitors, APM, log management, and status page vendors with one cohesive platform where every signal shares the same timeline.",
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
          "Rootly coordinates the Slack channel and attempts to pull context across third-party APM and log connectors, while engineers still open external tools to trace spans, inspect flamegraphs, and author the fix.",
        competitorOutcome: "Fragmented AI context across external silos",
        oneuptimeExperience:
          "OneUptime catches the error spike natively, correlates the exact failing trace waterfall, stack trace, and deploy commit inside one database, and OneUptime AI opens a pull request fix with cited evidence.",
        oneuptimeOutcome: "Native telemetry diagnosis straight to fix PR",
      },
      {
        tag: "02 · Consolidating Tool Sprawl",
        scenario:
          "Platform team wants one unified source of truth across SRE and development",
        competitorExperience:
          "Teams still maintain separate vendors for uptime checks, logs, traces, infrastructure monitoring, and customer status pages alongside Rootly.",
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
          "Rootly is closed SaaS with no self-hosted cluster deployment or in-cluster air-gapped LLM execution.",
        competitorOutcome: "Blocked for sensitive or air-gapped workloads",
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
            productColumn: "",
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
            productColumn: "External connector AI",
            oneuptimeColumn: "Native Telemetry RCA + Fix PRs",
          },
          {
            title: "Local / BYO LLM & MCP Server",
            description:
              "Bring your own keys or local in-cluster models plus IDE MCP server",
            productColumn: "Hosted SaaS AI",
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
            productColumn: "Incident-driven only",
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
      "Run OneUptime alongside Rootly via inbound webhooks during cutover so teams migrate with zero risk.",
      "Replace external monitoring checkers and status pages at the same time to eliminate vendor handoffs.",
      "Stream OpenTelemetry logs, metrics, and traces directly into OneUptime to power first-party AI investigations.",
      "Point OneUptime AI at your preferred LLM provider—or an in-cluster model—with built-in secret redaction.",
      "Keep full deployment freedom between OneUptime Cloud and self-hosted Kubernetes.",
    ],
    faq: [
      {
        question: "How is OneUptime different from Rootly?",
        answer:
          "Rootly orchestrates incident workflows in Slack and pulls context from third-party observability tools. OneUptime combines incident workflows, on-call rotations, and retrospectives with built-in uptime monitoring, full-stack OpenTelemetry logs, metrics, traces, profiling, RUM, infrastructure monitoring, unlimited status pages, and an AI agent that diagnoses live telemetry and opens fix PRs.",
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
          "Teams connect Slack or Teams, import schedules and workflows via UI, REST API, or Terraform, and verify alerts in parallel before retiring Rootly and any standalone monitoring tools.",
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
      "xMatters focuses on legacy enterprise alert routing and Flow Designer webhooks. OneUptime gives engineering teams native monitoring, OpenTelemetry observability, modern on-call, status pages, and AI root-cause PRs.",
    verdictSummary:
      "Replace legacy notification routing with a fast, open-source, AI-native observability and reliability platform built for modern engineering.",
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
        competitorLabel: "Legacy notification hub",
        oneuptimeLabel: "Modern on-call, live calls & workflows",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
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
        competitorStatus: "missing",
        competitorLabel: "No telemetry RCA or PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Closed proprietary SaaS",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Built as a legacy enterprise notification router—lacks native monitoring, distributed tracing, log analytics, and infrastructure observability.",
      "Heavy administrative setup in Flow Designer just to stitch together basic alert-to-incident workflows across external tools.",
      "No built-in public or private status pages for customer and stakeholder transparency during outages.",
      "Closed-source Everbridge SaaS with no open-source transparency, self-hosting, or air-gapped cluster deployment.",
    ],
    oneuptimeAdvantages: [
      "Intuitive modern engineering UX: launch monitors, on-call rotations, live call routing, status pages, and visual workflows in minutes.",
      "Complete OpenTelemetry observability—logs, metrics, traces, profiling, RUM, error tracking, Kubernetes, cloud, databases, and network devices—built in.",
      "OneUptime AI reads correlated telemetry and recent deploys to explain root cause and open reviewed GitHub or GitLab fix PRs.",
      "Open-source Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or air-gapped networks with full enterprise compliance.",
    ],
    productDescription:
      "xMatters (part of Everbridge) is an enterprise alert routing and workflow tool built to dispatch notifications from external monitoring and ITSM systems. While capable of complex routing trees, it lacks native monitoring, observability telemetry, customer status pages, and modern AI-driven root-cause remediation.",
    competitorFocus:
      "Enterprise alert dispatch and notification flows relying on separate monitoring, observability, and status page vendors.",
    oneUptimeDescription:
      "OneUptime replaces fragmented enterprise notification glue with one modern, open-source reliability platform: native monitoring, full-stack OpenTelemetry observability, on-call scheduling with live call routing, automated workflows and runbooks, unlimited status pages, and an AI agent that diagnoses root cause and opens fix PRs.",
    oneuptimeFocus:
      "Modern end-to-end observability, incident response, and AI automation with enterprise governance and deployment freedom.",
    description:
      "xMatters routes notifications from external tools through legacy enterprise workflows. OneUptime replaces notification silos with one modern, open-source platform combining native monitoring, full-stack OpenTelemetry observability, on-call scheduling and live call routing, visual workflows, unlimited status pages, and AI root-cause fix pull requests.",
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
          "Replace alert dispatchers plus separate uptime monitors, APM tools, and status page portals with one unified platform that detects, diagnoses, and resolves outages.",
        icon: "unified",
      },
      {
        title: "AI Root-Cause Diagnosis & Pull Request Fixes",
        description:
          "Move past static escalation trees. OneUptime AI investigates correlated traces, logs, metrics, and recent releases to explain what broke and open a reviewed fix PR.",
        icon: "ai",
      },
      {
        title: "Clean Visual Workflows & Automated Runbooks",
        description:
          "Build conditional triage, ChatOps, Jira/ServiceNow sync, and automated diagnostics visually across 5,000+ integrations without maintaining brittle legacy scripts.",
        icon: "automation",
      },
      {
        title: "Native Public & Private Status Pages",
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
        tag: "01 · Modernizing Legacy Alert Pipelines",
        scenario:
          "Enterprise IT and SRE teams retire brittle Flow Designer scripts",
        competitorExperience:
          "Every new service requires custom Flow Designer integrations to translate alerts from external monitoring tools into notifications, with no unified telemetry view for responders.",
        competitorOutcome: "High maintenance, disconnected context",
        oneuptimeExperience:
          "Services send standard OpenTelemetry signals and attach directly to OneUptime monitors, on-call policies, visual workflows, and live topology maps automatically.",
        oneuptimeOutcome: "Standardized OTel onboarding in minutes",
      },
      {
        tag: "02 · Executive & Customer Communications",
        scenario:
          "Multi-region service disruption requires internal executive briefings and public updates",
        competitorExperience:
          "xMatters blasts stakeholder emails, but there is no live self-serve status portal showing real-time component health or incident history.",
        competitorOutcome: "Email blasts without a live source of truth",
        oneuptimeExperience:
          "OneUptime pairs instant multi-channel notifications with unlimited SSO-protected internal status pages and public customer status portals driven straight from live monitors.",
        oneuptimeOutcome: "Always-accurate stakeholder visibility",
      },
      {
        tag: "03 · Strict Security & Air-Gapped Enclaves",
        scenario:
          "Regulated enterprise requires zero external SaaS dependency for critical infrastructure",
        competitorExperience:
          "xMatters operates as a proprietary external cloud service that cannot run inside isolated or air-gapped networks.",
        competitorOutcome: "Locked out of air-gapped environments",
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
            productColumn: "Basic",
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
            productColumn: "",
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
            productColumn: "",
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
      "Replace complex Flow Designer webhook scripts with clean visual workflows and native monitoring triggers.",
      "Unify internal stakeholder updates and external customer transparency with built-in unlimited status pages.",
      "Bring existing OpenTelemetry instrumentation directly into OneUptime for instant trace, log, and metric correlation.",
      "Preserve enterprise governance with SAML/OIDC SSO, SCIM provisioning, RBAC, audit logs, and custom data residency.",
      "Unlock self-hosted Kubernetes and air-gapped deployment options whenever security requirements demand them.",
    ],
    faq: [
      {
        question: "Why switch from xMatters to OneUptime?",
        answer:
          "xMatters focuses on routing alerts from external monitoring tools through legacy enterprise flows. OneUptime gives you modern on-call scheduling, live call routing, visual workflows, and ChatOps inside a complete open-source observability platform—adding native monitoring, OpenTelemetry logs, metrics, traces, infrastructure visibility, unlimited status pages, and AI root-cause fix PRs.",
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
          "Yes. OneUptime includes unlimited public and SSO-protected private status pages with unlimited subscribers that update automatically from your monitors and incidents—something xMatters does not provide.",
      },
      {
        question: "How do teams migrate off xMatters safely?",
        answer:
          "Import schedules and escalation policies through OneUptime's API or Terraform provider, dual-route alerts via webhooks during verification, and cut over smoothly without risking a single missed notification.",
      },
    ],
  },
};
