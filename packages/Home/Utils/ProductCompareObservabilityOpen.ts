import Dictionary from "Common/Types/Dictionary";
import ProviderLogo from "Common/Types/ProviderLogo/ProviderLogo";
import { Product } from "./ProductCompareTypes";

export const ObservabilityOpenProducts: Dictionary<Product> = {
  signoz: {
    productName: "SigNoz",
    group: "observability",
    competitorArchetype: "Open-Core Telemetry Viewer",
    heroHeadline:
      "Beyond SigNoz. OpenTelemetry observability plus the entire incident lifecycle.",
    tagline:
      "SigNoz stores OpenTelemetry logs, metrics, and traces—then hands off to other tools when production breaks. OneUptime delivers the full OTel stack plus uptime monitoring, on-call, status pages, SSO in Community Edition, and AI fix PRs.",
    verdictSummary:
      "Get OpenTelemetry logs, metrics, traces, profiling, and RUM plus native monitoring, on-call, status pages, Community SSO, and AI code fixes in one platform.",
    cardHighlights: [
      "Full OTel + Uptime, On-Call & Status Pages",
      "SAML & OIDC SSO in Community Edition",
      "AI Root-Cause & Automated PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Built-in global, API & Playwright checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Alert rules only (no on-call)",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "core",
        competitorLabel: "Core focus (OTel + ClickHouse)",
        oneuptimeLabel: "OTel + ClickHouse + Profiling, RUM & Infra",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "missing",
        competitorLabel: "No automated fix PR agent",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Community SSO, Open-Core & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "Open-core; SSO is Enterprise only",
        oneuptimeLabel: "Open-core; SSO in Community Edition",
      },
    ],
    competitorLimitations: [
      "Telemetry viewer only: no built-in uptime or synthetic probes, no on-call rotations or live call routing, no incident command, and no public or private status pages.",
      "Gates SAML/OIDC single sign-on behind its commercial Enterprise tier rather than shipping it in the open-source Community Edition.",
      "No continuous profiling, RUM, security events / Sigma detections, visual workflow builder, or deep hybrid virtualization/network monitoring.",
      "No AI reliability agent that reads live telemetry and deploys to open reviewed GitHub or GitLab fix pull requests.",
    ],
    oneuptimeAdvantages: [
      "Same modern OpenTelemetry + ClickHouse foundation—plus built-in uptime & Playwright synthetics, on-call schedules, live call routing, incident command, postmortems, and unlimited status pages.",
      "Ships SAML and OIDC single sign-on directly inside the Apache 2.0 Community Edition (and on the Scale plan on Cloud), so self-hosted teams are not locked out of SSO.",
      "Broader observability depth: continuous profiling, RUM, error tracking, service topology, security events, AI/LLM & data observability, Kubernetes eBPF, cloud, VMware, Proxmox, Ceph, and network devices.",
      "OneUptime AI investigates live telemetry and recent deploys automatically and opens reviewed fix PRs—supporting hosted, BYO, or air-gapped in-cluster LLMs.",
    ],
    productDescription:
      "SigNoz is an open-core OpenTelemetry observability tool built on ClickHouse for viewing logs, metrics, and traces. While clean for basic telemetry storage, it stops at dashboards and alert webhooks—requiring separate vendors for uptime monitoring, on-call scheduling, incident management, and status pages, and gating SSO behind its Enterprise tier.",
    competitorFocus:
      "Open-core OpenTelemetry logs, metrics, and traces viewer without uptime monitoring, on-call, incident command, or status pages.",
    oneUptimeDescription:
      "OneUptime shares the modern OpenTelemetry and ClickHouse foundation while completing the entire reliability platform: logs, metrics, traces, profiling, RUM, error tracking, infrastructure monitoring, global synthetics, on-call with live call routing, incident management, unlimited status pages, Community Edition SSO, and AI fix PRs.",
    oneuptimeFocus:
      "Complete OpenTelemetry observability plus monitoring, on-call, status pages, Community SSO, and AI code remediation.",
    description:
      "SigNoz covers OpenTelemetry logs, metrics, and traces, but leaves uptime monitoring, on-call scheduling, incident command, and customer status pages to other vendors—and locks SSO to Enterprise. OneUptime delivers the full ClickHouse-backed OpenTelemetry stack plus monitoring, on-call, unlimited status pages, Community Edition SAML/OIDC SSO, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Both projects follow an open-core model on OpenTelemetry and ClickHouse—OneUptime gives you the complete reliability platform from detection to merged fix.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Full Incident Lifecycle Built Around Your Telemetry",
        description:
          "SigNoz stops at firing an alert webhook. OneUptime connects OpenTelemetry traces, logs, and metrics straight into on-call rotations, live call routing, Slack/Teams war rooms, postmortems, and unlimited status pages.",
        icon: "unified",
      },
      {
        title: "SAML & OIDC Single Sign-On Included in Community Edition",
        description:
          "While both follow an open-core model, OneUptime includes SAML and OIDC single sign-on right in the Apache 2.0 Community Edition—whereas SigNoz restricts SSO to its Enterprise tier.",
        icon: "security",
      },
      {
        title: "Native Global, API & Synthetic Monitoring",
        description:
          "Monitor public websites, APIs, SSL certificates, DNS, private endpoints, and multi-step Playwright user flows directly without pairing an external uptime checker.",
        icon: "monitoring",
      },
      {
        title: "Deeper Observability & Hybrid Infrastructure Coverage",
        description:
          "Go beyond logs, metrics, and traces with continuous profiling, RUM, security events, AI/LLM & data observability, Kubernetes eBPF, cloud accounts, databases, queues, VMware, Proxmox, Ceph, and network devices.",
        icon: "infrastructure",
      },
      {
        title: "OneUptime AI Diagnoses Telemetry and Opens Fix PRs",
        description:
          "Automatically investigate live traces, logs, metrics, and deploys when an incident triggers and open a reviewed pull request fix on GitHub or GitLab—even with local in-cluster LLMs.",
        icon: "ai",
      },
      {
        title: "Unlimited Automatic Status Pages & Visual Workflows",
        description:
          "Publish unlimited public and private status pages that update from live monitors, and automate remediation across 5,000+ integrations and executable runbooks.",
        icon: "status-page",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Complete Reliability Loop on ClickHouse",
        scenario:
          "Team wants OpenTelemetry observability without running 4 extra tools for outages",
        competitorExperience:
          "SigNoz ingests OTLP traces and logs, but the team still adopts Pingdom for external checks, PagerDuty for on-call schedules, and Atlassian Statuspage for customers—splitting every outage across four tools.",
        competitorOutcome: "Telemetry viewer + 3 extra reliability tools",
        oneuptimeExperience:
          "OneUptime ingests the exact same OpenTelemetry OTLP data into ClickHouse while running external synthetics, on-call rotations, Slack/Teams incident command, AI root-cause fix PRs, and automatic status pages in one place.",
        oneuptimeOutcome: "One platform for telemetry & reliability",
      },
      {
        tag: "02 · Self-Hosted Security & SSO",
        scenario:
          "Engineering org self-hosts on Kubernetes and mandates Okta or Azure AD SSO",
        competitorExperience:
          "SigNoz locks SAML and OIDC SSO behind its paid Enterprise edition, forcing self-hosted open-source teams to choose between password logins or upgrading early.",
        competitorOutcome: "SSO locked behind Enterprise wall",
        oneuptimeExperience:
          "OneUptime includes SAML and OIDC single sign-on directly in the Apache 2.0 Community Edition, deploys via one signed Helm chart, and operates cleanly behind an air gap.",
        oneuptimeOutcome: "Enterprise identity right in Community Edition",
      },
      {
        tag: "03 · Full-Stack Debugging Beyond Basic Traces",
        scenario:
          "Production latency spike involves frontend RUM slowness, CPU spikes, and database contention",
        competitorExperience:
          "Teams see basic spans and logs in SigNoz, then turn to separate tools for continuous profiling flamegraphs, RUM sessions, and automated code fixes.",
        competitorOutcome: "Missing profiling, RUM & AI code remediation",
        oneuptimeExperience:
          "Correlate browser RUM, trace waterfalls, CPU/memory profiling flamegraphs, database query metrics, and error logs in OneUptime—then let OneUptime AI open the fix PR.",
        oneuptimeOutcome: "End-to-end visibility from browser to kernel",
      },
    ],
    items: [
      {
        name: "OpenTelemetry Observability Depth",
        data: [
          {
            title: "OpenTelemetry Logs, Metrics & Traces",
            description: "ClickHouse-backed OTLP ingestion and correlation",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Continuous Profiling & Real User Monitoring (RUM)",
            description:
              "CPU/memory flamegraphs and frontend user performance tracking",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Service Topology, Security Events & Data/AI Observability",
            description:
              "Live maps, Sigma SIEM rules, LLM token tracking, and data freshness",
            productColumn: "Basic service map",
            oneuptimeColumn: "Full suite built in",
          },
          {
            title:
              "Hybrid Infrastructure (K8s eBPF, Cloud, VMware, Proxmox, Ceph, Network)",
            description:
              "Curated out-of-the-box views across cloud, containers, hypervisors, and SNMP",
            productColumn: "Host & K8s metrics",
            oneuptimeColumn: "30+ curated infra views",
          },
        ],
      },
      {
        name: "Monitoring, On-Call, Incidents & Status Pages",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "External and private-network endpoint, SSL, DNS, and browser flow checks",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "On-Call Schedules, Escalations & Live Call Routing",
            description:
              "Rotations, voice/SMS/push notifications, and inbound call routing",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, executable runbooks, and structured retrospectives",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers updated by monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
        ],
      },
      {
        name: "AI, Licensing & Enterprise Governance",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Correlates telemetry + commits and opens reviewed GitHub/GitLab fix PRs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Open Source License",
            description: "Open-core model and licensing structure",
            productColumn: "Open-core (ee module)",
            oneuptimeColumn: "Open-core (Apache 2.0 core; ee module)",
          },
          {
            title: "SSO/SAML",
            description:
              "SAML 2.0 and OpenID Connect single sign-on availability",
            productColumn: "Enterprise only",
            oneuptimeColumn: "Community Edition; Scale plan on Cloud",
          },
          {
            title: "Air-Gapped Kubernetes Deployment & Local AI",
            description:
              "Signed Helm chart, zero outbound calls, in-cluster Ollama/vLLM support",
            productColumn: "Manual self-host",
            oneuptimeColumn: "Turnkey signed Helm + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Zero instrumentation changes required—repoint your existing OpenTelemetry OTLP exporter straight at OneUptime.",
      "Unlock SAML and OIDC single sign-on immediately inside OneUptime's Apache 2.0 Community Edition.",
      "Replace separate uptime monitors, PagerDuty/Opsgenie on-call tools, and status pages in one consolidation.",
      "Add continuous profiling, RUM, security events, and curated Kubernetes/cloud/database views effortlessly.",
      "Connect GitHub or GitLab so OneUptime AI automatically investigates incidents and opens fix PRs.",
      "Deploy cleanly on OneUptime Cloud, Docker Compose, or Kubernetes via our signed Helm chart.",
    ],
    faq: [
      {
        question: "Is SigNoz really open source like OneUptime?",
        answer:
          "Both are open source and self-hostable, and both follow an open-core model: the core is permissively licensed while an enterprise (ee) module is under a separate commercial license. SigNoz focuses on observability data and keeps SSO in its enterprise tier. OneUptime's Apache 2.0 Community Edition covers the whole incident lifecycle—monitoring, on-call, incidents, status pages, and telemetry—along with SAML and OIDC single sign-on, and its enterprise module adds SCIM, audit logs, and instance administration.",
      },
      {
        question:
          "Why choose OneUptime over SigNoz if both use OpenTelemetry and ClickHouse?",
        answer:
          "SigNoz stops at viewing logs, metrics, and traces. OneUptime builds the entire reliability platform on top of that same modern ClickHouse + OpenTelemetry architecture—adding global and synthetic uptime monitoring, full on-call scheduling and live call routing, Slack/Teams incident command, unlimited status pages, continuous profiling, RUM, deep hybrid infrastructure views, visual workflows, and AI root-cause fix PRs.",
      },
      {
        question:
          "Can we switch from SigNoz to OneUptime without changing our code?",
        answer:
          "Yes. Because both platforms speak native OpenTelemetry OTLP, switching is as simple as pointing your OpenTelemetry Collector endpoint to OneUptime—zero application code rewrites.",
      },
      {
        question: "Does OneUptime include SAML and OIDC SSO when self-hosted?",
        answer:
          "Yes. SAML 2.0 and OpenID Connect single sign-on ship inside OneUptime's Apache 2.0 Community Edition (and on the Scale plan on Cloud), whereas SigNoz gates SSO behind its commercial Enterprise tier.",
      },
      {
        question: "What does OneUptime AI add on top of OpenTelemetry data?",
        answer:
          "When an alert or incident opens, OneUptime AI reads the related traces, logs, metrics, exceptions, and recent deploys, writes a plain-English root-cause explanation with citations, and opens a pull request fix on GitHub or GitLab—using hosted, BYO, or in-cluster local models.",
      },
      {
        question: "Can OneUptime run air-gapped on our Kubernetes cluster?",
        answer:
          "Yes. OneUptime provides a signed Kubernetes Helm chart with cosign-verified images, full air-gapped documentation, and local LLM support with zero outbound internet required.",
      },
    ],
  },

  sentry: {
    productName: "Sentry",
    logo: ProviderLogo.Sentry,
    group: "observability",
    competitorArchetype: "Application Error & Crash Tracker",
    heroHeadline:
      "Beyond Sentry. Error tracking unified with full-stack observability and incident response.",
    tagline:
      "Sentry catches unhandled application exceptions—but leaves infrastructure, logs, uptime checks, on-call rotations, and status pages to other vendors. OneUptime connects grouped exceptions directly to logs, traces, infrastructure, incidents, and AI fix PRs.",
    verdictSummary:
      "Unify error tracking with OpenTelemetry logs, metrics, traces, profiling, RUM, uptime monitoring, on-call, status pages, and AI fix PRs.",
    cardHighlights: [
      "Error Tracking + Full Telemetry & Infra",
      "Built-In Monitoring, On-Call & Status Pages",
      "Apache 2.0 Open Source vs BSL/FSL",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Basic uptime/cron add-ons",
        oneuptimeLabel: "Global, API, Playwright & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Alert emails/webhooks only",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Error Tracking, Logs, Metrics & Traces",
        competitorStatus: "core",
        competitorLabel: "Strong exceptions; thin logs/infra",
        oneuptimeLabel:
          "Unified OTel exceptions, logs, metrics, traces, profiles & RUM",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "Stack-trace fix suggestions",
        oneuptimeLabel: "Full telemetry + infra + deploy RCA & PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "FSL source-available (not OSI)",
        oneuptimeLabel: "Apache 2.0 OSI core + signed Helm",
      },
    ],
    competitorLimitations: [
      "Application exception focus means teams still run separate tools for structured logs, infrastructure metrics, Kubernetes/cloud monitoring, uptime checks, on-call schedules, and customer status pages.",
      "Moved away from OSI open source to the Functional Source License (FSL), restricting commercial and derivative use.",
      "Self-hosting Sentry requires operating a heavy multi-service footprint (Snuba, Relay, Kafka, ClickHouse, Postgres, Redis, Symbolicator) that still only covers crash tracking.",
      "No built-in on-call rotations, escalation policies, live call routing, incident war rooms, or public/private status pages.",
    ],
    oneuptimeAdvantages: [
      "Grouped exception tracking and stack traces correlated directly with OpenTelemetry traces, structured logs, continuous profiling flamegraphs, browser RUM, and Kubernetes/cloud infrastructure.",
      "Complete reliability platform built in: global & synthetic monitoring, on-call rotations, live call routing, Slack/Teams incident command, runbooks, and unlimited status pages.",
      "OneUptime AI sees far beyond a single stack trace—it correlates infra metrics, database contention, logs, spans, and recent commits to explain root cause and open reviewed GitHub/GitLab fix PRs.",
      "True OSI-approved Apache 2.0 Community Edition (with SAML & OIDC SSO included) deployable via one signed Helm chart, including air-gapped networks.",
    ],
    productDescription:
      "Sentry excels at capturing application exceptions, stack traces, and frontend session replays. However, when an exception is caused by database lock contention, Kubernetes OOM kills, or upstream timeouts—or when you need to page on-call engineers and update customers—Sentry stops short and relies on separate monitoring, logging, alerting, and status page vendors.",
    competitorFocus:
      "Source-available (FSL) application crash and error tracker without full infrastructure observability, on-call, or status pages.",
    oneUptimeDescription:
      "OneUptime pairs OpenTelemetry-native exception tracking with full-stack logs, metrics, traces, continuous profiling, RUM, Kubernetes and cloud infrastructure visibility, uptime monitoring, on-call scheduling, unlimited status pages, and an AI agent that diagnoses root cause across the whole stack and opens fix PRs.",
    oneuptimeFocus:
      "Error tracking unified with full observability, infrastructure health, incident response, status pages, and AI code fixes.",
    description:
      "Sentry tracks application exceptions, but leaves infrastructure observability, structured logs, on-call rotations, incident command, and status pages to other tools. OneUptime unifies grouped error tracking with OpenTelemetry logs, metrics, traces, profiling, RUM, uptime monitoring, on-call, unlimited status pages, and AI fix PRs under an Apache 2.0 core.",
    descriptionLine2:
      "See every exception in full production context—infrastructure, traces, logs, deploys, and customer impact—in one open-source platform.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Exceptions Connected to Full Production Context",
        description:
          "A stack trace rarely tells the whole story. OneUptime connects every grouped exception directly to its distributed trace waterfall, structured logs, CPU/memory flamegraph, and underlying Kubernetes pod or database metrics.",
        icon: "observability",
      },
      {
        title: "Full-Stack AI Root Cause & Fix Pull Requests",
        description:
          "Because OneUptime AI inspects both code commits AND full infrastructure/application telemetry, it catches systemic root causes (like connection pool exhaustion or OOM loops) and opens reviewed fix PRs.",
        icon: "ai",
      },
      {
        title:
          "Complete Reliability Platform: Monitoring, On-Call & Status Pages",
        description:
          "Go straight from an exception spike to on-call voice/SMS/Slack paging, live call routing, incident command, automated runbooks, and automatic customer status page updates.",
        icon: "unified",
      },
      {
        title: "True OSI-Approved Apache 2.0 Open-Source Core",
        description:
          "Sentry is source-available under FSL, not OSI open source at release. OneUptime's Community Edition is true Apache 2.0 on GitHub—with SAML and OIDC SSO included.",
        icon: "open-source",
      },
      {
        title: "30+ Infrastructure, Cloud & Telemetry Products",
        description:
          "Monitor Kubernetes eBPF, AWS/GCP/Azure, databases, queues, hosts, VMware, Proxmox, Ceph, OpenStack, serverless, IoT, and network devices alongside application errors.",
        icon: "infrastructure",
      },
      {
        title: "Air-Gapped & Self-Hosted With One Signed Helm Chart",
        description:
          "Deploy the entire error tracking, observability, and incident stack cleanly on Kubernetes or Docker—including air-gapped clusters with local LLMs.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · When an Exception Is Only a Symptom",
        scenario:
          "Checkout throws `TimeoutError` exceptions across 15% of requests",
        competitorExperience:
          "Sentry groups the `TimeoutError` stack trace, but engineers must leave Sentry to check database pools in Datadog, inspect pod throttling in Kubernetes, alert on-call via PagerDuty, and update Statuspage.",
        competitorOutcome: "Stack trace isolated from systemic cause",
        oneuptimeExperience:
          "OneUptime links the grouped exception directly to the slow trace span, database pool saturation metric, and recent config deploy—pages on-call, updates the status page, and OneUptime AI opens the fix PR.",
        oneuptimeOutcome: "Symptom to systemic fix PR in one place",
      },
      {
        tag: "02 · Open-Source Licensing & Ownership",
        scenario:
          "Engineering org prefers true OSI open-source software for core developer infrastructure",
        competitorExperience:
          "Sentry's Functional Source License (FSL) is source-available rather than OSI open source, and self-hosting Sentry still leaves teams without logging, infra monitoring, on-call, or status pages.",
        competitorOutcome: "Non-OSI license + narrow feature scope",
        oneuptimeExperience:
          "OneUptime's Community Edition is Apache 2.0 (SAML and OIDC SSO included) and covers exceptions, logs, metrics, traces, profiling, RUM, uptime, on-call, and status pages in one deployment.",
        oneuptimeOutcome: "Permissive Apache 2.0 + complete platform",
      },
      {
        tag: "03 · Full Frontend-to-Backend Visibility",
        scenario:
          "Users report sluggish checkout screens and intermittent JS failures",
        competitorExperience:
          "Frontend exceptions appear in Sentry, while backend logs, synthetic checks, and customer status communications sit in disconnected dashboards.",
        competitorOutcome: "Fragmented frontend and backend operations",
        oneuptimeExperience:
          "Real User Monitoring (RUM), frontend & backend exception grouping, end-to-end OpenTelemetry traces, Playwright synthetics, and customer status pages all connect seamlessly.",
        oneuptimeOutcome: "Unbroken trace from browser click to DB row",
      },
    ],
    items: [
      {
        name: "Error Tracking & Full-Stack Observability",
        data: [
          {
            title: "Exception Grouping, Stack Traces & Ownership",
            description:
              "Capture, fingerprint, assign, and track errors across services",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "OpenTelemetry Logs, Metrics & Distributed Traces",
            description:
              "Correlate every exception directly with full logs, metrics, and traces",
            productColumn: "Traces focus; limited logs",
            oneuptimeColumn: "Full unified OTel stack",
          },
          {
            title: "Continuous Profiling & Real User Monitoring (RUM)",
            description:
              "CPU/memory flamegraphs and frontend Core Web Vitals & sessions",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Kubernetes, Cloud, Databases, Queues & Infra",
            description:
              "eBPF cluster maps, AWS/GCP/Azure, hypervisors, databases, network devices",
            productColumn: "",
            oneuptimeColumn: "30+ infra products built in",
          },
        ],
      },
      {
        name: "Monitoring, On-Call, Incidents & Status Pages",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "Multi-step browser flows, API assertions, SSL, DNS, and private probes",
            productColumn: "Basic uptime/cron",
            oneuptimeColumn: "Full global & private synthetics",
          },
          {
            title: "On-Call Rotations, Escalations & Live Call Routing",
            description:
              "Schedules, voice/SMS/push paging, and direct inbound call routing",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, automated workflows, timelines, and retrospectives",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers updated by monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
        ],
      },
      {
        name: "AI, Licensing & Deployment",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Correlates full telemetry + infra + deploys and opens GitHub/GitLab PRs",
            productColumn: "Code-only suggestions",
            oneuptimeColumn: "Full-stack telemetry RCA + Fix PRs",
          },
          {
            title: "Open-Source License",
            description: "OSI-approved permissive licensing for core platform",
            productColumn: "FSL (source-available)",
            oneuptimeColumn: "Apache 2.0 Community Edition",
          },
          {
            title: "Self-Hosted & Air-Gapped",
            description:
              "One signed Kubernetes Helm chart with local in-cluster LLM support",
            productColumn: "Heavy self-host stack",
            oneuptimeColumn: "Unified signed Helm + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Capture exceptions using standard OpenTelemetry SDKs so error tracking, traces, and logs correlate automatically.",
      "Run OneUptime alongside Sentry while validating exception grouping, stack traces, and alert routing.",
      "Eliminate separate uptime monitors, PagerDuty schedules, log aggregators, and status page vendors in one move.",
      "Move onto an OSI-approved Apache 2.0 core with SAML and OIDC SSO included for self-hosted clusters.",
      "Enable OneUptime AI to turn exception spikes and correlated telemetry straight into reviewed fix PRs.",
      "Operate on OneUptime Cloud or self-host cleanly on Kubernetes via one signed Helm chart.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Sentry?",
        answer:
          "Sentry focuses on application crash and exception tracking under a source-available (FSL) license, leaving structured logs, infrastructure monitoring, on-call scheduling, incident management, and status pages to other vendors. OneUptime delivers OpenTelemetry-native error tracking unified with logs, metrics, traces, profiling, RUM, deep infrastructure visibility, uptime monitoring, on-call, unlimited status pages, and AI fix PRs under an Apache 2.0 core.",
      },
      {
        question:
          "Does OneUptime capture exception stack traces and group errors like Sentry?",
        answer:
          "Yes. OneUptime Error Tracking captures exceptions via OpenTelemetry across your services, fingerprints and groups recurring errors, tracks ownership and resolution states, and links every error straight to its full trace waterfall, logs, and infrastructure metrics.",
      },
      {
        question:
          "Why does full telemetry make error debugging faster than Sentry alone?",
        answer:
          "Many production exceptions—timeouts, pool exhaustion, OOM kills, DNS errors—originate outside the line of code that threw the error. Having logs, distributed traces, profiling flamegraphs, database metrics, and Kubernetes health in the same view lets engineers and OneUptime AI pinpoint the true root cause immediately.",
      },
      {
        question: "How does OneUptime's license differ from Sentry's?",
        answer:
          "Sentry uses the Functional Source License (FSL), which is source-available rather than OSI open source at release. OneUptime's Community Edition is permissively licensed under Apache 2.0, SAML and OIDC SSO included. Enterprise governance modules such as SCIM and audit logs live in a separately licensed ee/ directory.",
      },
      {
        question:
          "Can OneUptime also replace our uptime monitor, on-call pager, and status page?",
        answer:
          "Yes. OneUptime includes global and private synthetic monitoring, on-call rotations, live call routing, Slack/Teams incident command, automated runbooks, and unlimited public and private status pages natively.",
      },
      {
        question: "Can we migrate from Sentry incrementally?",
        answer:
          "Yes. Emit exceptions through OpenTelemetry to OneUptime in parallel with Sentry, verify grouping, ownership, and incident notifications service by service, and retire Sentry cleanly when ready.",
      },
    ],
  },

  elastic: {
    productName: "Elastic Observability",
    logo: ProviderLogo.Elastic,
    group: "observability",
    competitorArchetype: "Search-Engine Observability Stack",
    heroHeadline:
      "Beyond Elastic. Turnkey observability and reliability without managing Elasticsearch.",
    tagline:
      "Elastic Observability layers APM and logs onto a heavy search engine that still lacks on-call rotations, incident command, and status pages. OneUptime gives you ClickHouse speed, OpenTelemetry simplicity, full incident response, and AI fix PRs.",
    verdictSummary:
      "Leave Elasticsearch shard tuning and fragmented alerting behind for one unified, Apache 2.0 observability and reliability platform.",
    cardHighlights: [
      "ClickHouse Speed vs Heavy JVM Clusters",
      "Built-In On-Call & Unlimited Status Pages",
      "Apache 2.0 Core + AI Root-Cause PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Basic Heartbeat / Synthetics",
        oneuptimeLabel: "Global, API, Playwright & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Alert webhooks only (no on-call)",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces, Profiling & SIEM",
        competitorStatus: "core",
        competitorLabel: "Heavy Elasticsearch / Kibana stack",
        oneuptimeLabel: "Unified ClickHouse + OTel + Sigma SIEM",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "Kibana chat assistant",
        oneuptimeLabel: "Auto telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "ELv2 / SSPL / AGPL complex ops",
        oneuptimeLabel: "Apache 2.0 core, single Helm & air-gap",
      },
    ],
    competitorLimitations: [
      "Elasticsearch JVM heap tuning, index lifecycle policies, shard sizing, and mapping explosions consume massive platform engineering effort.",
      "No built-in on-call rotations, voice/SMS escalation ladders, live call routing, incident war rooms, or public/private status pages.",
      "Kibana UX feels like a search tool retrofitted for observability rather than a cohesive SRE reliability platform.",
      "Complex Elastic licensing history (ELv2/SSPL/AGPL) and feature gating complicate self-hosted enterprise governance.",
    ],
    oneuptimeAdvantages: [
      "Purpose-built columnar ClickHouse storage engineered specifically for high-volume OpenTelemetry logs, metrics, and traces—dramatically lower operational overhead than JVM search clusters.",
      "Complete incident lifecycle natively connected to your telemetry: global & synthetic monitoring, on-call scheduling, live call routing, Slack/Teams war rooms, runbooks, and unlimited status pages.",
      "OneUptime AI reads live logs, traces, metrics, and deploys automatically and opens reviewed GitHub or GitLab fix pull requests—with BYO or local in-cluster LLM options.",
      "Permissive Apache 2.0 Community Edition (SAML and OIDC SSO included) deployed via one signed Kubernetes Helm chart with turnkey air-gapped operation.",
    ],
    productDescription:
      "Elastic Observability builds logs, APM, synthetics, and SIEM on top of Elasticsearch and Kibana. While powerful for full-text search, operating Elasticsearch clusters at scale requires constant shard, mapping, and JVM care—and teams still must buy separate on-call, incident response, and customer status page tools.",
    competitorFocus:
      "Search-engine-based log and APM stack requiring heavy cluster tuning plus separate on-call and status page tools.",
    oneUptimeDescription:
      "OneUptime unifies ClickHouse-powered OpenTelemetry logs, metrics, traces, profiling, RUM, error tracking, and Sigma security events with native uptime monitoring, on-call rotations, live call routing, incident management, unlimited status pages, and AI root-cause fix PRs.",
    oneuptimeFocus:
      "Turnkey ClickHouse + OpenTelemetry observability unified with full incident response, status pages, and AI code fixes.",
    description:
      "Elastic Observability forces teams to tune heavy Elasticsearch clusters while still stitching together separate on-call pagers and status pages. OneUptime delivers fast ClickHouse-backed OpenTelemetry logs, metrics, traces, profiling, RUM, and security events alongside built-in monitoring, on-call, unlimited status pages, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Stop babysitting shards and index mappings—run one cohesive, Apache 2.0 observability and reliability platform.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Columnar ClickHouse Efficiency vs Elasticsearch Overhead",
        description:
          "Skip JVM garbage-collection pauses, shard rebalancing, and mapping explosions. OneUptime stores OpenTelemetry logs, metrics, and traces in horizontally scalable ClickHouse purpose-built for telemetry.",
        icon: "observability",
      },
      {
        title: "Complete Reliability Loop: On-Call, Incidents & Status Pages",
        description:
          "Elastic stops at Kibana alerts. OneUptime includes native on-call rotations, live call routing, Slack/Teams incident command, automated runbooks, postmortems, and unlimited status pages.",
        icon: "unified",
      },
      {
        title: "AI That Investigates Telemetry and Opens Fix PRs",
        description:
          "Move beyond a query sidebar. OneUptime AI correlates live logs, traces, metrics, and recent deploys automatically, explains the root cause with citations, and opens a reviewed fix pull request.",
        icon: "ai",
      },
      {
        title: "Built-In Security Events With Sigma Detections",
        description:
          "Keep SRE observability and security signals together—ingest security telemetry and run scheduled Sigma detection rules connected directly to your workflows and on-call policies.",
        icon: "security",
      },
      {
        title: "30+ Turnkey Infrastructure & Cloud Products",
        description:
          "Curated out-of-the-box screens for Kubernetes eBPF, AWS/GCP/Azure, databases, queues, Docker, Podman, VMware, Proxmox, Ceph, OpenStack, IoT, and network devices.",
        icon: "infrastructure",
      },
      {
        title: "Apache 2.0 Community Edition With SSO & Air-Gap",
        description:
          "Self-host the Apache 2.0 Community Edition (including SAML and OIDC SSO) via one signed Helm chart—or run completely air-gapped with local in-cluster LLMs.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · High-Volume Logs Without Cluster Headaches",
        scenario:
          "Microservice burst sends millions of structured log lines during a traffic spike",
        competitorExperience:
          "Elasticsearch hits dynamic field-mapping limits, JVM heap pressure spikes, and platform engineers spend hours tuning ILM rollovers while developers wait for Kibana to respond.",
        competitorOutcome: "Cluster tuning interrupts incident response",
        oneuptimeExperience:
          "OneUptime's ClickHouse storage and dedicated writer tier absorb high-cardinality OpenTelemetry logs smoothly, correlating error lines directly to traces, incidents, and AI root cause.",
        oneuptimeOutcome: "Fast columnar ingestion with zero shard drama",
      },
      {
        tag: "02 · Closing the Gap Between Kibana Alerts and Outage Resolution",
        scenario: "API error threshold breaches during evening peak",
        competitorExperience:
          "Elastic fires a webhook to PagerDuty. Responders manually correlate Kibana Discover searches with APM traces, coordinate in Slack, and update a separate customer status page.",
        competitorOutcome: "Disconnected alerting, triage & status updates",
        oneuptimeExperience:
          "OneUptime detects the breach, pages on-call with correlated logs and trace waterfalls inline, updates the status page automatically, and OneUptime AI opens the fix PR.",
        oneuptimeOutcome: "Single cohesive incident-to-fix timeline",
      },
      {
        tag: "03 · Enterprise Self-Hosting With Clean Licensing",
        scenario:
          "Security-conscious org self-hosts observability with Okta SAML SSO",
        competitorExperience:
          "Elastic gates SAML/OIDC SSO behind paid Platinum/Enterprise subscriptions and requires managing complex Beats, Logstash, Elasticsearch, and Kibana topologies.",
        competitorOutcome: "Complex multi-component ops & gated SSO",
        oneuptimeExperience:
          "OneUptime's Apache 2.0 Community Edition includes SAML and OIDC SSO out of the box and deploys through a single signed Kubernetes Helm chart—including air-gapped installs.",
        oneuptimeOutcome: "Simpler operations + SSO in Community Edition",
      },
    ],
    items: [
      {
        name: "Logs, Observability & Security",
        data: [
          {
            title: "High-Volume Log Management & Live Tailing",
            description:
              "Structured search, attribute filtering, drop filters, and log monitors",
            productColumn: "Elasticsearch / Kibana",
            oneuptimeColumn: "ClickHouse + OpenTelemetry",
          },
          {
            title: "Distributed Traces, Metrics, Profiling & RUM",
            description:
              "Full-stack OTLP observability correlated on one timeline",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Security Events & Sigma Detections",
            description: "Security signals and scheduled Sigma detection rules",
            productColumn: "Elastic Security",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Turnkey Infrastructure & Hybrid Virtualization",
            description:
              "K8s eBPF, AWS/GCP/Azure, databases, queues, VMware, Proxmox, Ceph, network",
            productColumn: "Beats / Elastic Agent configs",
            oneuptimeColumn: "30+ curated views built in",
          },
        ],
      },
      {
        name: "Monitoring, On-Call & Status Pages",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "External and private-network endpoint, SSL, DNS, and browser checks",
            productColumn: "Heartbeat / Synthetics",
            oneuptimeColumn: "Built-in global & private probes",
          },
          {
            title: "On-Call Scheduling, Escalations & Live Call Routing",
            description:
              "Rotations, voice/SMS/push notifications, and inbound call routing",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, automated workflows, timelines, and retrospectives",
            productColumn: "Basic alert cases",
            oneuptimeColumn: "Complete incident platform",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited branded pages & subscribers updated by monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
        ],
      },
      {
        name: "AI, Licensing & Enterprise Governance",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Diagnoses live telemetry + commits and opens reviewed GitHub/GitLab PRs",
            productColumn: "Kibana chat assistant",
            oneuptimeColumn: "Telemetry RCA + Auto Fix PRs",
          },
          {
            title: "SAML & OIDC Single Sign-On",
            description:
              "Enterprise identity integration for projects and private status pages",
            productColumn: "Paid Platinum / Enterprise only",
            oneuptimeColumn: "Community Edition & Cloud Scale+",
          },
          {
            title: "Open Source, Signed Helm & Air-Gap",
            description:
              "Apache 2.0 core on Kubernetes or Docker with zero outbound connectivity",
            productColumn: "ELv2 / SSPL / AGPL",
            oneuptimeColumn: "Apache 2.0 core + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Replace Filebeat, Metricbeat, and Logstash pipelines incrementally with standard OpenTelemetry collectors.",
      "Dual-stream logs, metrics, and traces into OneUptime alongside Elastic to verify search and alerting parity.",
      "Eliminate Elasticsearch shard management, JVM heap tuning, and index mapping maintenance.",
      "Consolidate PagerDuty, Opsgenie, and status page vendors into OneUptime in the same move.",
      "Keep SAML and OIDC SSO right inside OneUptime's Apache 2.0 Community Edition when self-hosting.",
      "Deploy on OneUptime Cloud or Kubernetes via one signed Helm chart with full air-gap readiness.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Elastic Observability (ELK)?",
        answer:
          "Elastic Observability layers logs and APM onto Elasticsearch and Kibana—requiring ongoing shard, mapping, and JVM cluster care while still omitting on-call rotations, incident command, and status pages. OneUptime runs unified OpenTelemetry logs, metrics, traces, profiling, RUM, and security events on ClickHouse alongside native uptime monitoring, on-call with live call routing, unlimited status pages, and AI fix PRs.",
      },
      {
        question:
          "Why is ClickHouse better suited for observability than Elasticsearch?",
        answer:
          "ClickHouse is a columnar analytical database engineered for high-throughput time-series and structured log ingestion, compression, and fast aggregations—avoiding the heavy JVM memory footprint, dynamic mapping collisions, and shard management overhead common in Elasticsearch clusters.",
      },
      {
        question:
          "Can we replace Filebeat, Metricbeat, and Logstash with OpenTelemetry?",
        answer:
          "Yes. Standard OpenTelemetry collectors ingest logs, host/container metrics, and distributed traces cleanly into OneUptime without maintaining separate Beats fleets or custom Logstash pipelines.",
      },
      {
        question: "Does OneUptime include on-call scheduling and status pages?",
        answer:
          "Yes. Unlike Elastic, OneUptime includes native on-call rotations, multi-channel escalations, live incoming call routing, Slack/Teams incident command, automated runbooks, and unlimited public and private status pages.",
      },
      {
        question: "Can we run OneUptime self-hosted or behind an air gap?",
        answer:
          "Yes. OneUptime deploys on Kubernetes via our signed Helm chart or Docker Compose on a single host, and operates completely air-gapped with mirrored container images and local in-cluster LLM support.",
      },
      {
        question:
          "Does OneUptime meet enterprise security and compliance needs?",
        answer:
          "Yes. OneUptime supports SAML and OIDC single sign-on, role-based access control, SCIM provisioning, and audit logs, and OneUptime Cloud is ISO/IEC 27001 and CSA STAR Level 2 certified, SOC 2 Type II attested, and supports GDPR DPA and HIPAA BAA. The Apache 2.0 Community Edition, SAML and OIDC single sign-on included, is open source and self-hostable; audit logs are part of the Enterprise Edition, licensed under the OneUptime Enterprise License.",
      },
    ],
  },

  prometheus: {
    productName: "Prometheus",
    logo: ProviderLogo.Prometheus,
    group: "observability",
    competitorArchetype: "Time-Series Metrics Engine",
    heroHeadline:
      "Beyond Prometheus. Keep PromQL—add logs, traces, incidents, status pages, and AI.",
    tagline:
      "Prometheus scrapes time-series metrics well, but leaves long-term storage, logs, traces, uptime synthetics, on-call rotations, and status pages for you to build yourself. OneUptime is Prometheus-compatible and completes the entire stack.",
    verdictSummary:
      "Keep your Prometheus exporters and PromQL workflows while unifying long-term storage, logs, traces, monitoring, on-call, status pages, and AI fix PRs.",
    cardHighlights: [
      "PromQL + OpenTelemetry Logs & Traces",
      "Built-In On-Call, Synthetics & Status Pages",
      "Horizontally Scalable ClickHouse Storage",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "DIY Blackbox Exporter only",
        oneuptimeLabel: "Built-in global, API & Playwright checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Alertmanager routes only",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Metrics, Logs, Traces & Profiling",
        competitorStatus: "partial",
        competitorLabel: "Local metrics only (no logs/traces)",
        oneuptimeLabel: "Metrics + Logs, Traces, Profiling & RUM",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "core",
        competitorLabel: "Apache 2.0 (DIY assembly required)",
        oneuptimeLabel: "Apache 2.0 complete turnkey Helm + Air-Gap",
      },
    ],
    competitorLimitations: [
      "Metrics only—cannot store structured logs, distributed traces, error stack traces, continuous profiles, or browser RUM sessions.",
      "Single-node local TSDB design requires bolting on Thanos, Cortex, or Mimir for long-term retention, HA, and horizontal scale.",
      "Alertmanager dispatches raw webhooks but has no on-call rotations, overrides, voice/SMS paging, incident timelines, postmortems, or status pages.",
      "Assembling Prometheus + Thanos + Grafana + Loki + Tempo + Blackbox + PagerDuty + Statuspage turns your SRE team into a full-time observability vendor.",
    ],
    oneuptimeAdvantages: [
      "Works seamlessly with your existing Prometheus exporters and OpenTelemetry collectors while storing metrics in horizontally scalable ClickHouse for long-term retention.",
      "Adds unified structured logs, distributed traces, error tracking, continuous profiling, RUM, service topology, and global Playwright synthetics in the exact same platform.",
      "Replaces Alertmanager + PagerDuty + Statuspage with built-in on-call rotations, live call routing, Slack/Teams incident command, automated runbooks, and unlimited status pages.",
      "OneUptime AI investigates metric spikes together with correlated traces, logs, and deploys—and opens reviewed GitHub/GitLab fix PRs under an Apache 2.0 core.",
    ],
    productDescription:
      "Prometheus is the gold-standard open-source metrics scraper and time-series engine. However, Prometheus intentionally solves only one narrow slice—short-term local metrics—requiring teams to bolt on Thanos or Mimir for scale, Grafana for dashboards, Loki and Tempo for logs and traces, Alertmanager + PagerDuty for on-call, and Statuspage for customers.",
    competitorFocus:
      "Metrics scraping and local TSDB engine requiring a large DIY ecosystem for storage, logs, traces, on-call, and status pages.",
    oneUptimeDescription:
      "OneUptime builds on open standards (OpenTelemetry and Prometheus compatibility) to deliver one complete, Apache 2.0 observability and reliability platform—horizontally scalable metrics, logs, traces, profiling, RUM, global synthetics, on-call rotations, incident management, unlimited status pages, and AI fix PRs.",
    oneuptimeFocus:
      "Prometheus-compatible metrics unified with logs, traces, monitoring, on-call, status pages, and AI root-cause fixes.",
    description:
      "Prometheus handles local metrics scraping, but leaves long-term storage, logs, traces, synthetic checks, on-call scheduling, and status pages for your team to stitch together. OneUptime works with your existing Prometheus and OpenTelemetry instrumentation while delivering the complete, horizontally scalable observability and reliability platform in one Apache 2.0 deployment.",
    descriptionLine2:
      "Keep every Prometheus exporter you already run—and retire the patchwork of Thanos, Loki, Tempo, Blackbox, Alertmanager, and external pagers.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Keep Your Exporters—Lose the DIY Observability Patchwork",
        description:
          "Stream Prometheus metrics via OpenTelemetry Collector or remote write straight into OneUptime and immediately pair them with logs, distributed traces, profiling, and RUM.",
        icon: "observability",
      },
      {
        title: "Horizontally Scalable Long-Term Storage Built In",
        description:
          "Skip wiring up Thanos sidecars, Cortex, or Mimir object stores. OneUptime stores metrics, logs, and traces in horizontally scalable ClickHouse out of the box.",
        icon: "infrastructure",
      },
      {
        title: "Real On-Call, Incident Command & Unlimited Status Pages",
        description:
          "Alertmanager only fires webhooks. OneUptime gives you multi-layer rotations, overrides, voice/SMS/push paging, live call routing, Slack/Teams war rooms, and monitor-linked status pages.",
        icon: "on-call",
      },
      {
        title: "Global & Playwright Synthetics vs Blackbox Exporter",
        description:
          "Replace manual Blackbox Exporter YAML with managed global probes, private-network probes, SSL/DNS assertions, and multi-step Playwright browser checks.",
        icon: "monitoring",
      },
      {
        title: "AI Root-Cause Analysis & Fix Pull Requests",
        description:
          "When a metric threshold breaches, OneUptime AI inspects correlated traces, logs, and recent deploys automatically and opens a reviewed fix PR on GitHub or GitLab.",
        icon: "ai",
      },
      {
        title: "Same Apache 2.0 Open-Source Ethos—Ready for Air-Gap",
        description:
          "OneUptime's Community Edition is Apache 2.0 on GitHub (SAML and OIDC SSO included) and deploys cleanly via one signed Kubernetes Helm chart, including air-gapped clusters.",
        icon: "open-source",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Eliminating the 6-Tool DIY Stack",
        scenario:
          "Kubernetes platform team needs HA metrics, logs, traces, alerting, and customer status",
        competitorExperience:
          "Engineers stitch together Prometheus, Thanos, Grafana, Loki, Tempo, Alertmanager, PagerDuty, and Statuspage—spending sprint after sprint upgrading and securing disparate pieces.",
        competitorOutcome: "High DIY maintenance across 7+ tools",
        oneuptimeExperience:
          "Deploy one signed OneUptime Helm chart. Existing Prometheus exporters and OpenTelemetry apps stream directly into unified storage with dashboards, on-call, incidents, AI, and status pages ready day one.",
        oneuptimeOutcome: "One Apache 2.0 platform replaces the patchwork",
      },
      {
        tag: "02 · From Metric Spike to Root-Cause PR",
        scenario:
          "Pod CPU and HTTP 5xx rate jump across a production deployment",
        competitorExperience:
          "Prometheus fires an Alertmanager webhook to PagerDuty. The on-call engineer opens Grafana to view the metric, jumps elsewhere for logs and traces, and investigates manually.",
        competitorOutcome: "Metric alert isolated from traces, logs & code",
        oneuptimeExperience:
          "OneUptime triggers the alert, opens an incident with the exact metric spike, correlated error logs, trace waterfall, and profiling flamegraph, and OneUptime AI opens the fix PR.",
        oneuptimeOutcome: "Metric anomaly to reviewed fix in minutes",
      },
      {
        tag: "03 · Enterprise Multi-Tenancy & Access Control",
        scenario:
          "Growing engineering org needs SSO, RBAC, and team isolation over observability",
        competitorExperience:
          "Vanilla Prometheus and Alertmanager ship without built-in multi-tenancy, RBAC, SAML/OIDC SSO, or audit trails.",
        competitorOutcome: "No native auth, RBAC, or multi-tenancy",
        oneuptimeExperience:
          "OneUptime provides multi-project isolation, RBAC, and SAML/OIDC SSO directly in the Apache 2.0 Community Edition, with SCIM, custom roles, and audit logs in Enterprise Edition.",
        oneuptimeOutcome: "Enterprise governance out of the box",
      },
    ],
    items: [
      {
        name: "Metrics, Logs, Traces & Scale",
        data: [
          {
            title: "Prometheus Exporters & PromQL Compatibility",
            description:
              "Ingest Prometheus metrics seamlessly via OTel Collector / remote write",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Long-Term Horizontally Scalable Storage",
            description:
              "Multi-region HA and long retention without sidecar engines",
            productColumn: "Requires Thanos / Mimir",
            oneuptimeColumn: "ClickHouse sharding built in",
          },
          {
            title: "Logs, Distributed Traces, Profiling & RUM",
            description:
              "Correlate metrics directly with logs, trace waterfalls, flamegraphs, and RUM",
            productColumn: "",
            oneuptimeColumn: "All built in",
          },
          {
            title: "Curated Dashboards & Service Topology",
            description:
              "Ready-made views for K8s eBPF, cloud, DBs, queues, VMware, Proxmox, network",
            productColumn: "Requires Grafana",
            oneuptimeColumn: "Curated views + custom dashboards",
          },
        ],
      },
      {
        name: "Monitoring, On-Call & Status Pages",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "Multi-location external and private-network endpoint and browser checks",
            productColumn: "DIY Blackbox Exporter",
            oneuptimeColumn: "Built-in global & private probes",
          },
          {
            title: "On-Call Schedules, Escalations & Live Call Routing",
            description:
              "Rotations, voice/SMS/push notifications, and inbound call routing",
            productColumn: "Alertmanager webhooks only",
            oneuptimeColumn: "Complete on-call + live calls",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, automated workflows, timelines, and retrospectives",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited branded pages & subscribers updated automatically",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
        ],
      },
      {
        name: "AI, Identity & Deployment",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Correlates metrics, traces, logs & deploys and opens GitHub/GitLab PRs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Built-In Multi-Tenancy, RBAC & SAML/OIDC SSO",
            description:
              "Team isolation and enterprise identity right out of the box",
            productColumn: "",
            oneuptimeColumn: "Community Edition & Cloud Scale+",
          },
          {
            title: "Open Source (Apache 2.0) & Air-Gapped",
            description:
              "Signed Kubernetes Helm chart, Docker Compose, zero outbound calls",
            productColumn: "Apache 2.0 (DIY stack)",
            oneuptimeColumn: "Apache 2.0 complete platform",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Keep all existing Prometheus exporters and `/metrics` endpoints—forward them into OneUptime via OpenTelemetry Collector.",
      "Eliminate Thanos, Cortex, Mimir, Blackbox Exporter, and Alertmanager operational sprawl in one step.",
      "Immediately gain correlated logs, distributed traces, error tracking, profiling, and RUM beside your metrics.",
      "Replace external PagerDuty and Statuspage tools with built-in on-call rotations and unlimited status pages.",
      "Add SAML/OIDC SSO, RBAC, and team isolation natively inside the Apache 2.0 Community Edition.",
      "Run managed on OneUptime Cloud or self-host via one signed Kubernetes Helm chart—including air-gapped clusters.",
    ],
    faq: [
      {
        question: "Does OneUptime work with our existing Prometheus exporters?",
        answer:
          "Yes. You can scrape all your existing Prometheus `/metrics` endpoints with the OpenTelemetry Collector or forward metrics directly into OneUptime—keeping your instrumentation investment intact while upgrading the entire platform around it.",
      },
      {
        question:
          "Why move from Prometheus + Grafana + Alertmanager to OneUptime?",
        answer:
          "Prometheus only handles short-term local metrics, forcing teams to assemble and operate Thanos/Mimir, Grafana, Loki, Tempo, Blackbox Exporter, Alertmanager, PagerDuty, and Statuspage. OneUptime unifies all of those capabilities—plus AI root-cause fix PRs—in one cohesive Apache 2.0 platform.",
      },
      {
        question:
          "How does OneUptime scale metrics better than standalone Prometheus?",
        answer:
          "OneUptime persists telemetry in horizontally scalable ClickHouse with sharding and replication, giving you long-term retention, high availability, and unified querying across metrics, logs, and traces without running separate Thanos or Mimir clusters.",
      },
      {
        question: "Is OneUptime open source and self-hostable like Prometheus?",
        answer:
          "Yes. OneUptime's Community Edition is licensed under Apache 2.0 (including SAML and OIDC SSO) and deploys via Docker Compose or our signed Kubernetes Helm chart—including fully air-gapped clusters. Enterprise Edition adds SCIM, audit logs, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question: "Does OneUptime replace Alertmanager?",
        answer:
          "Yes—and goes far beyond it. OneUptime includes alert deduplication, multi-layer on-call rotations, escalation policies, voice/SMS/push notifications, live incoming call routing, Slack/Teams incident command, automated runbooks, and postmortems.",
      },
      {
        question: "Can we migrate gradually from Prometheus?",
        answer:
          "Yes. Add OneUptime as a destination alongside your existing Prometheus setup, validate dashboards, monitors, and on-call policies team by team, and retire redundant DIY components at your own pace.",
      },
    ],
  },

  zabbix: {
    productName: "Zabbix",
    group: "observability",
    competitorArchetype: "Legacy Infrastructure & SNMP Monitor",
    heroHeadline:
      "Beyond Zabbix. Modern infrastructure, cloud-native OTel, on-call, and AI in one platform.",
    tagline:
      "Zabbix monitors servers and SNMP switches well, but feels stuck in an earlier era—missing distributed tracing, structured logs, modern on-call rotations, status pages, and AI fixes. OneUptime covers everything from SNMP and VMware to Kubernetes and AI PRs.",
    verdictSummary:
      "Keep deep host, VMware, and SNMP network monitoring while upgrading to OpenTelemetry logs/traces, modern on-call, status pages, and AI fix PRs.",
    cardHighlights: [
      "Hosts, VMware & Network + Modern OTel",
      "Modern UI, On-Call & Unlimited Status Pages",
      "AI Root-Cause & Automated PRs",
    ],
    scorecard: [
      {
        pillar: "Infrastructure, Hosts & Network",
        competitorStatus: "core",
        competitorLabel: "Strong SNMP & host checks",
        oneuptimeLabel: "Hosts, SNMP, VMware, Proxmox, Ceph, K8s & Cloud",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "Basic email/script actions",
        oneuptimeLabel: "Full rotations, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces, Profiling & RUM",
        competitorStatus: "missing",
        competitorLabel: "No native traces, logs, profiling or RUM",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "core",
        competitorLabel: "AGPLv3, legacy PHP/DB setup",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Zero native distributed tracing, structured log analytics, error tracking, continuous profiling, or browser RUM for modern applications.",
      "Dated administrative UX with dense XML/YAML templates and manual trigger expressions slows down engineering onboarding.",
      "No built-in on-call rotations, follow-the-sun schedules, voice/SMS escalation ladders, live call routing, incident war rooms, or customer status pages.",
      "Relies on traditional relational database tuning at scale instead of columnar ClickHouse telemetry storage, and offers no AI root-cause or fix PR workflow.",
    ],
    oneuptimeAdvantages: [
      "Covers Zabbix's traditional home turf—Linux/macOS/Windows hosts, SNMP network switches/routers/firewalls, VMware, Proxmox, OpenStack, Ceph, and databases—AND adds full Kubernetes eBPF, Docker, Podman, serverless, and AWS/GCP/Azure.",
      "Full OpenTelemetry logs, metrics, distributed traces, error tracking, profiling, RUM, security events, and Playwright synthetics in one modern UI.",
      "Built-in on-call rotations, voice/SMS/push paging, live call routing, Slack/Teams incident command, automated runbooks, and unlimited public/private status pages.",
      "Apache 2.0 Community Edition (SAML/OIDC SSO included) with ClickHouse scale, air-gapped Helm deployment, and OneUptime AI fix pull requests.",
    ],
    productDescription:
      "Zabbix is a mature, open-source infrastructure monitor widely used for server metrics, SNMP network devices, and template-driven threshold checks. However, it lacks modern OpenTelemetry observability (logs, traces, profiling, RUM), built-in on-call scheduling, incident response workflows, customer status pages, and AI-powered root-cause remediation.",
    competitorFocus:
      "Traditional template-based server and SNMP monitoring without OpenTelemetry APM, logs, on-call rotations, or status pages.",
    oneUptimeDescription:
      "OneUptime unifies deep bare-metal, virtualization, and network device monitoring with cloud-native OpenTelemetry logs, metrics, traces, profiling, RUM, global synthetics, full on-call scheduling, incident command, unlimited status pages, and AI root-cause fix PRs in one modern Apache 2.0 platform.",
    oneuptimeFocus:
      "Modern infrastructure + application observability, on-call, status pages, and AI remediation in one unified platform.",
    description:
      "Zabbix covers traditional server and SNMP monitoring, but lacks OpenTelemetry logs, traces, profiling, modern on-call rotations, incident management, status pages, and AI root-cause resolution. OneUptime covers hosts, SNMP network devices, VMware, Proxmox, Ceph, Kubernetes, and cloud alongside full-stack observability, on-call, unlimited status pages, and AI fix PRs.",
    descriptionLine2:
      "Upgrade from legacy template monitoring to one modern, Apache 2.0 platform that bridges data-center infrastructure and cloud-native engineering.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Full Data-Center + Cloud-Native Coverage Together",
        description:
          "Monitor SNMP switches, routers, firewalls, VMware vCenter/ESXi, Proxmox, OpenStack, Ceph, hosts, and databases right beside Kubernetes eBPF, AWS/GCP/Azure, Docker, and serverless.",
        icon: "infrastructure",
      },
      {
        title: "Full OpenTelemetry Logs, Traces, Profiling & RUM",
        description:
          "Bridge the gap between infrastructure ops and application developers with correlated distributed traces, structured logs, error tracking, flamegraphs, and browser RUM.",
        icon: "observability",
      },
      {
        title: "Modern On-Call Rotations, Live Calls & ChatOps",
        description:
          "Replace fragile Zabbix email scripts with multi-layer schedules, escalation policies, voice/SMS/push paging, live incoming call routing, and Slack/Teams incident command.",
        icon: "on-call",
      },
      {
        title: "Unlimited Automatic Public & Private Status Pages",
        description:
          "Keep internal stakeholders and customers updated automatically from live infrastructure and endpoint monitors with custom domains and unlimited subscribers.",
        icon: "status-page",
      },
      {
        title: "AI Root-Cause Analysis & Fix Pull Requests",
        description:
          "OneUptime AI investigates correlated infrastructure metrics, logs, traces, and deploys automatically—explaining root cause with citations and opening reviewed fix PRs.",
        icon: "ai",
      },
      {
        title: "Apache 2.0 Core, ClickHouse Scale & Air-Gapped Ready",
        description:
          "Move from AGPLv3 and relational DB bottlenecks to Apache 2.0, horizontally scalable ClickHouse, signed Kubernetes Helm charts, and full air-gapped operation.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Bridging Infra Ops & App Developers",
        scenario:
          "Database disk IOPS saturation causes slow API checkouts across production",
        competitorExperience:
          "Zabbix emails an infra admin about disk utilization while developers stare at separate application tools trying to guess why checkout traces are timing out.",
        competitorOutcome: "Infra alerts siloed from app traces & logs",
        oneuptimeExperience:
          "OneUptime correlates the host disk IOPS spike, database query latency, slow OpenTelemetry spans, and error logs on one incident timeline—pages the right team and runs OneUptime AI.",
        oneuptimeOutcome: "Unified infra-to-application root cause",
      },
      {
        tag: "02 · Network & Virtualization Visibility Without Template Pain",
        scenario:
          "Ops team monitors SNMP switches, firewalls, VMware clusters, and Proxmox nodes",
        competitorExperience:
          "Managing complex Zabbix XML templates, proxies, and PostgreSQL/MySQL housekeeping jobs requires specialized Zabbix expertise.",
        competitorOutcome: "High template and database tuning overhead",
        oneuptimeExperience:
          "OneUptime ships curated, zero-fuss monitoring for network devices (SNMP v1/v2c/v3 + traps), VMware, Proxmox, Ceph, OpenStack, and hosts backed by ClickHouse.",
        oneuptimeOutcome: "Clean modern UX across your entire estate",
      },
      {
        tag: "03 · Air-Gapped On-Premise Deployment",
        scenario:
          "Industrial, telecom, or government network runs fully disconnected from the internet",
        competitorExperience:
          "Zabbix runs on-prem, but still leaves teams without logs, traces, status pages, incident workflows, or local AI investigation inside the enclave.",
        competitorOutcome: "Isolated checks without modern observability",
        oneuptimeExperience:
          "Deploy OneUptime behind your air gap via Docker Compose or our signed Kubernetes Helm chart—complete with internal probes, SNMP, logs, traces, status pages, and local Ollama/vLLM AI.",
        oneuptimeOutcome: "Complete modern platform inside your air gap",
      },
    ],
    items: [
      {
        name: "Infrastructure, Virtualization & Network",
        data: [
          {
            title: "Linux, macOS & Windows Host Monitoring",
            description:
              "CPU, memory, disk, network, processes, and systemd unit health",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Network Devices (SNMP v1/v2c/v3 & Traps)",
            description:
              "Switches, routers, firewalls, interfaces, and SNMP trap ingestion",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "VMware, Proxmox, OpenStack & Ceph",
            description:
              "Hypervisors, VMs, datastores, storage clusters, and pools",
            productColumn: "Template-based",
            oneuptimeColumn: "Curated native products",
          },
          {
            title: "Kubernetes (eBPF), Cloud, Docker & Serverless",
            description:
              "Modern container orchestration, service maps, and AWS/GCP/Azure",
            productColumn: "Limited templates",
            oneuptimeColumn: "First-class cloud-native suite",
          },
        ],
      },
      {
        name: "Application Observability & Synthetics",
        data: [
          {
            title: "OpenTelemetry Logs, Distributed Traces & Profiling",
            description:
              "Full-stack APM, structured log search, and CPU/memory flamegraphs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Error Tracking, RUM & Security Events",
            description:
              "Grouped exceptions, real user monitoring, and Sigma SIEM detections",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Global & Multi-Step Playwright Synthetics",
            description:
              "External global probes, private probes, and real browser journeys",
            productColumn: "Basic web scenarios",
            oneuptimeColumn: "Global probes + Playwright",
          },
        ],
      },
      {
        name: "On-Call, Status Pages, AI & Licensing",
        data: [
          {
            title: "On-Call Schedules, Escalations & Live Call Routing",
            description:
              "Rotations, voice/SMS/push paging, Slack/Teams war rooms, live calls",
            productColumn: "Basic action scripts",
            oneuptimeColumn: "Complete on-call + live calls",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited branded pages & subscribers driven by live monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Diagnoses live telemetry + commits and opens GitHub/GitLab fix PRs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Open-Source License & Architecture",
            description:
              "Permissive license and horizontally scalable telemetry engine",
            productColumn: "AGPLv3 + relational DB",
            oneuptimeColumn: "Apache 2.0 core + ClickHouse",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Deploy OneUptime alongside Zabbix and migrate host, SNMP, VMware, and database checks group by group.",
      "Replace Zabbix notification scripts and separate PagerDuty tools with native on-call rotations and Slack/Teams command.",
      "Unify infrastructure ops with developers by adding OpenTelemetry logs, traces, profiling, and RUM in the same platform.",
      "Eliminate Zabbix PostgreSQL/MySQL tuning bottlenecks with horizontally scalable ClickHouse telemetry storage.",
      "Publish unlimited automatic internal and public status pages directly from your infrastructure monitors.",
      "Deploy on OneUptime Cloud, Docker Compose, or air-gapped Kubernetes under the permissive Apache 2.0 core.",
    ],
    faq: [
      {
        question:
          "Can OneUptime monitor SNMP network devices and on-prem servers like Zabbix?",
        answer:
          "Yes. OneUptime natively monitors Linux, macOS, and Windows hosts, network switches, routers, and firewalls (SNMP v1, v2c, v3 and traps), VMware vCenter/ESXi, Proxmox, OpenStack, Ceph, databases, and queues—alongside Kubernetes, Docker, Podman, and AWS/GCP/Azure.",
      },
      {
        question: "What does OneUptime give us that Zabbix doesn't?",
        answer:
          "OneUptime adds everything Zabbix lacks for modern engineering: OpenTelemetry logs, distributed traces, error tracking, continuous profiling, real user monitoring, Playwright synthetics, built-in on-call rotations and live call routing, Slack/Teams incident command, unlimited status pages, visual workflows, and AI root-cause fix PRs.",
      },
      {
        question:
          "Can we self-host OneUptime on-premise or air-gapped like Zabbix?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) deploys via Docker Compose on a single server or on Kubernetes via our signed Helm chart, and runs completely air-gapped with zero outbound internet required.",
      },
      {
        question: "How does OneUptime scale better than Zabbix?",
        answer:
          "Instead of storing high-frequency metrics and logs in a traditional relational database that requires careful housekeeping and partitioning, OneUptime stores telemetry in horizontally scalable ClickHouse built specifically for high-volume observability workloads.",
      },
      {
        question: "How does OneUptime's license compare to Zabbix?",
        answer:
          "Zabbix uses AGPLv3. OneUptime's Community Edition is permissively licensed under Apache 2.0 (SAML and OIDC SSO included), while enterprise governance modules (SCIM, audit logs, team compliance, custom roles, IP allowlists, instance health dashboards) live in a separately licensed ee/ directory.",
      },
      {
        question: "Can we transition off Zabbix gradually?",
        answer:
          "Yes. Run OneUptime in parallel, deploy lightweight infrastructure and OpenTelemetry agents group by group, verify alerts and on-call policies, and retire Zabbix cleanly with zero blind spots.",
      },
    ],
  },

  nagios: {
    productName: "Nagios",
    group: "observability",
    competitorArchetype: "Legacy Check-Script Monitor",
    heroHeadline:
      "Beyond Nagios. Retire 1990s config files for AI-native observability and reliability.",
    tagline:
      "Nagios relies on manual text configs, shell check plugins, and binary UP/DOWN alerts built decades ago. OneUptime brings modern infrastructure monitoring, OpenTelemetry logs/metrics/traces, on-call rotations, status pages, and AI fix PRs into one open-source platform.",
    verdictSummary:
      "Modernize from static Nagios plugins and alert storms to one unified, OpenTelemetry-native observability and incident platform.",
    cardHighlights: [
      "Zero Config-File Maintenance",
      "Full OTel Logs, Metrics, Traces & Infra",
      "Built-In On-Call, Status Pages & AI PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "Manual shell plugins & NRPE",
        oneuptimeLabel: "Global, API, Playwright & infra checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Basic email notifications only",
        oneuptimeLabel: "Full rotations, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces, Profiling & RUM",
        competitorStatus: "missing",
        competitorLabel: "Binary OK/WARN/CRIT only",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "GPL Core; closed legacy Nagios XI",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Built around static config files, NRPE check scripts, and binary OK/WARNING/CRITICAL states—cannot capture distributed traces, structured logs, profiling flamegraphs, or RUM.",
      "Zero native auto-discovery for ephemeral Kubernetes pods, cloud auto-scaling groups, containers, or serverless functions.",
      "No built-in on-call rotations, follow-the-sun escalations, voice/SMS paging, live call routing, ChatOps war rooms, or customer status pages.",
      "Alert fatigue is rampant because Nagios checks run in isolation with no service topology, telemetry correlation, or AI root-cause analysis.",
    ],
    oneuptimeAdvantages: [
      "Replaces brittle check scripts with modern UI, API, Terraform, OpenTelemetry, and curated infrastructure agents covering hosts, SNMP networks, VMware, Proxmox, Ceph, databases, queues, Kubernetes, and cloud.",
      "Full-stack OpenTelemetry logs, metrics, traces, error tracking, continuous profiling, RUM, and live service topology explain WHY something failed—not just `CRITICAL`.",
      "Built-in on-call schedules, escalations, live call routing, Slack/Teams incident command, automated runbooks, postmortems, and unlimited public/private status pages.",
      "Apache 2.0 Community Edition (SAML/OIDC SSO included) deployable on Cloud, Docker Compose, or air-gapped Kubernetes—plus OneUptime AI fix pull requests.",
    ],
    productDescription:
      "Nagios pioneered host and service check monitoring over two decades ago using config files and plugin scripts. While familiar to legacy ops teams, it provides only binary pass/fail checks without OpenTelemetry logs, traces, cloud-native discovery, modern on-call rotations, customer status pages, or AI-driven diagnostics.",
    competitorFocus:
      "Legacy plugin-based UP/DOWN host and service checks without modern telemetry, cloud discovery, on-call, or status pages.",
    oneUptimeDescription:
      "OneUptime replaces decades-old check scripts with a single modern, Apache 2.0 observability and reliability platform: infrastructure and network monitoring, global synthetics, OpenTelemetry logs/metrics/traces/profiling/RUM, on-call scheduling, incident management, unlimited status pages, and AI root-cause fix PRs.",
    oneuptimeFocus:
      "Modern OpenTelemetry observability, hybrid infrastructure, on-call, status pages, and AI code fixes in one platform.",
    description:
      "Nagios stops at manual config files and binary UP/DOWN plugin alerts. OneUptime delivers a complete modern replacement—unifying host, SNMP network, VMware, Kubernetes, cloud, and synthetic monitoring with OpenTelemetry logs, metrics, and traces, on-call rotations, unlimited status pages, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Keep the reliability discipline Nagios taught the industry—upgrade to a modern open-source platform built for cloud, hybrid, and AI-assisted operations.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Modern UI, API & Terraform—No Manual Config Files",
        description:
          "Retire fragile `.cfg` files and NRPE agents. Manage monitors, alert rules, and infrastructure discovery cleanly through OneUptime's web UI, REST API, or Terraform provider.",
        icon: "automation",
      },
      {
        title: "See WHY It Broke—Not Just `CRITICAL`",
        description:
          "Move from binary check scripts to correlated OpenTelemetry traces, structured logs, host/systemd journal diagnostics, CPU flamegraphs, and live service topology.",
        icon: "observability",
      },
      {
        title: "Built for Both On-Premises & Ephemeral Cloud",
        description:
          "Monitor Linux/Windows hosts, SNMP switches, firewalls, VMware, Proxmox, Ceph, and databases alongside dynamic Kubernetes clusters, Docker, Podman, AWS, GCP, and Azure.",
        icon: "infrastructure",
      },
      {
        title: "Built-In On-Call Rotations, Live Calls & Status Pages",
        description:
          "Replace Nagios email floods with deduplicated alerts, multi-layer rotations, voice/SMS/push paging, Slack/Teams war rooms, and unlimited monitor-linked status pages.",
        icon: "on-call",
      },
      {
        title: "OneUptime AI Investigates and Opens Fix PRs",
        description:
          "When an incident triggers, OneUptime AI correlates telemetry and recent commits automatically, cites the root cause, and opens a reviewed GitHub or GitLab fix pull request.",
        icon: "ai",
      },
      {
        title: "Apache 2.0 Open Source & Air-Gapped Ready",
        description:
          "Deploy on OneUptime Cloud or self-host via Docker Compose or our signed Kubernetes Helm chart—including completely air-gapped data centers with local AI models.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Ending Nagios Alert Storms",
        scenario:
          "Core network switch flap triggers 80 cascading host checks at 4 AM",
        competitorExperience:
          "Nagios floods engineers' inboxes with dozens of disconnected `CRITICAL` emails, leaving humans to SSH into servers and hunt logs manually.",
        competitorOutcome: "Inbox flood & manual SSH triage",
        oneuptimeExperience:
          "OneUptime deduplicates correlated failures, shows the exact failing upstream switch and affected services on live topology, pages the on-call engineer once, and updates internal status pages.",
        oneuptimeOutcome: "One clean incident with clear blast radius",
      },
      {
        tag: "02 · Scaling Beyond Static Hosts to Containers & Cloud",
        scenario:
          "Organization expands from static VMs into Kubernetes and AWS/GCP services",
        competitorExperience:
          "Static Nagios host configs break constantly as pods scale and recycle, forcing teams to adopt separate cloud-native monitoring tools anyway.",
        competitorOutcome: "Static configs cannot track ephemeral infra",
        oneuptimeExperience:
          "OneUptime monitors both legacy static hosts/SNMP devices AND dynamic Kubernetes clusters, cloud services, and OpenTelemetry applications in one unified console.",
        oneuptimeOutcome: "One modern platform across old & new infra",
      },
      {
        tag: "03 · Air-Gapped Data Center Modernization",
        scenario:
          "Isolated facility currently runs Nagios Core with zero internet access",
        competitorExperience:
          "Nagios runs offline, but offers no modern dashboards, log search, traces, status portals, or automated incident workflows.",
        competitorOutcome: "Stuck in 1990s ops tooling",
        oneuptimeExperience:
          "Deploy OneUptime behind your air gap using Docker Compose or our signed Kubernetes Helm chart with internal probes, SNMP, logs, traces, status pages, and local LLM support.",
        oneuptimeOutcome: "2026-grade observability inside your air gap",
      },
    ],
    items: [
      {
        name: "Infrastructure, Cloud & Synthetic Monitoring",
        data: [
          {
            title: "Hosts, Processes, Services & SNMP Network Devices",
            description:
              "Linux/macOS/Windows hosts, systemd diagnostics, switches, routers, firewalls",
            productColumn: "Plugin scripts / NRPE",
            oneuptimeColumn: "Native modern agents & SNMP",
          },
          {
            title: "Kubernetes (eBPF), Docker, Cloud & Virtualization",
            description:
              "Dynamic K8s discovery, AWS/GCP/Azure, VMware, Proxmox, Ceph, OpenStack",
            productColumn: "Manual static plugins",
            oneuptimeColumn: "Dynamic auto-discovery built in",
          },
          {
            title: "Global, API & Playwright Synthetic Checks",
            description:
              "Multi-region HTTP/API, SSL, DNS, and multi-step browser journeys",
            productColumn: "Basic HTTP plugin",
            oneuptimeColumn: "Global + private Playwright probes",
          },
        ],
      },
      {
        name: "Full-Stack Observability & AI",
        data: [
          {
            title: "OpenTelemetry Logs, Metrics, Traces & Profiling",
            description:
              "Structured log search, distributed trace waterfalls, and flamegraphs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Error Tracking, RUM & Security Events",
            description:
              "Grouped exceptions, real user monitoring, and Sigma SIEM rules",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Correlates telemetry + deploys and opens reviewed GitHub/GitLab PRs",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "On-Call, Status Pages & Deployment",
        data: [
          {
            title: "On-Call Schedules, Escalations & Live Call Routing",
            description:
              "Rotations, voice/SMS/push paging, Slack/Teams war rooms, live calls",
            productColumn: "Email alerts only",
            oneuptimeColumn: "Complete on-call + live calls",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers updated by monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "Open Source (Apache 2.0) & Air-Gapped",
            description:
              "Docker Compose or signed Kubernetes Helm chart with SAML/OIDC SSO",
            productColumn: "GPL Core / proprietary XI",
            oneuptimeColumn: "Apache 2.0 core + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Run OneUptime alongside Nagios while replacing static check scripts group by group with zero monitoring gaps.",
      "Replace Nagios NRPE and custom plugins cleanly with OneUptime's infrastructure agent, SNMP monitors, and synthetic checks.",
      "Manage monitors as code with OneUptime's Terraform provider and REST API instead of brittle `.cfg` files.",
      "Eliminate email alert storms with native deduplication, on-call rotations, live call routing, and Slack/Teams command.",
      "Add OpenTelemetry logs, traces, profiling, and unlimited status pages inside the exact same platform.",
      "Deploy on OneUptime Cloud or self-host cleanly via Docker Compose or air-gapped Kubernetes Helm.",
    ],
    faq: [
      {
        question: "Why upgrade from Nagios to OneUptime?",
        answer:
          "Nagios relies on legacy config files, plugin scripts, and binary OK/CRITICAL alerts that cannot observe modern distributed systems. OneUptime replaces Nagios with modern host, SNMP network, VMware, Kubernetes, cloud, and synthetic monitoring—plus OpenTelemetry logs, metrics, traces, profiling, on-call rotations, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question: "Can OneUptime run custom check scripts like Nagios plugins?",
        answer:
          "Yes. In addition to turnkey HTTP, API, TCP, UDP, DNS, SSL, ICMP, Playwright synthetic, SNMP, host, and database checks, OneUptime supports custom JavaScript/Playwright monitors and incoming webhook/heartbeat monitors so any custom check migrates easily.",
      },
      {
        question:
          "Can we self-host OneUptime on-premise or air-gapped like Nagios Core?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) runs on a single host with Docker Compose or on Kubernetes with our signed Helm chart, and operates completely air-gapped with zero outbound connectivity.",
      },
      {
        question: "How does OneUptime reduce Nagios-style alert fatigue?",
        answer:
          "OneUptime deduplicates and groups correlated alerts natively, maps live service and infrastructure topology so you see the root cause instead of 80 downstream symptoms, and routes alerts through clean on-call escalation policies.",
      },
      {
        question:
          "Does OneUptime cover SNMP network switches and legacy servers?",
        answer:
          "Yes. OneUptime monitors Linux, macOS, and Windows hosts (including failed systemd unit journal diagnostics), SNMP v1/v2c/v3 network switches, routers, and firewalls, VMware, Proxmox, Ceph, and databases out of the box.",
      },
      {
        question: "How do teams migrate off Nagios safely?",
        answer:
          "Deploy OneUptime in parallel, import or define your endpoint, host, and SNMP monitors via UI or Terraform, verify alerting with your on-call schedules, and decommission Nagios smoothly with zero downtime.",
      },
    ],
  },
};
