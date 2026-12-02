import Dictionary from "Common/Types/Dictionary";
import ProviderLogo from "Common/Types/ProviderLogo/ProviderLogo";
import { Product } from "./ProductCompareTypes";

export const ObservabilityOpenProducts: Dictionary<Product> = {
  signoz: {
    productName: "SigNoz",
    group: "observability",
    competitorArchetype: "Open-Core OTel Observability Platform",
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
        competitorStatus: "partial",
        competitorLabel: "AI investigations (Noz); no fix PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Community SSO, Open-Core & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "Open-core; SAML/OIDC on Cloud & Enterprise",
        oneuptimeLabel: "Open-core; SSO in Community Edition",
      },
    ],
    competitorLimitations: [
      "Focuses on logs, metrics, traces, dashboards, and alerting: no built-in uptime or synthetic probes, no on-call rotations or live call routing, no incident command, and no public or private status pages.",
      "Limits SAML/OIDC single sign-on to its paid Cloud and Enterprise editions; the open-source Community Edition offers Google sign-in only.",
      "No continuous profiling, RUM, security events / Sigma detections, visual workflow builder, or deep hybrid virtualization/network monitoring.",
      "Its Noz AI (Cloud, beta) investigates logs, traces, and metrics and proposes fixes, but does not open fix pull requests.",
    ],
    oneuptimeAdvantages: [
      "Same modern OpenTelemetry + ClickHouse foundation—plus built-in uptime & Playwright synthetics, on-call schedules, live call routing, incident command, postmortems, and unlimited status pages.",
      "Ships SAML and OIDC single sign-on directly inside the Apache 2.0 Community Edition (and on the Scale plan on Cloud), so self-hosted teams can connect Okta, Microsoft Entra ID, or any SAML/OIDC identity provider without a paid tier.",
      "Broader observability depth: continuous profiling, RUM, security events, data observability, Kubernetes eBPF, cloud, VMware, Proxmox, Ceph, and network devices—alongside error tracking, service topology, and AI/LLM observability.",
      "OneUptime AI investigates live telemetry and recent deploys automatically and opens reviewed fix PRs—supporting hosted, BYO, or air-gapped in-cluster LLMs.",
    ],
    productDescription:
      "SigNoz is an open-core, OpenTelemetry-native observability platform built on ClickHouse for logs, metrics, traces, exceptions, dashboards, and alerting. When production breaks, it stops at alert notifications to tools like Slack and PagerDuty—requiring separate vendors for uptime monitoring, on-call scheduling, incident management, and status pages—and it limits SAML/OIDC SSO to its paid Cloud and Enterprise editions (Community Edition offers Google sign-in only).",
    competitorFocus:
      "Open-core OpenTelemetry observability for logs, metrics, traces, dashboards, and alerting, without uptime monitoring, on-call, incident command, or status pages.",
    oneUptimeDescription:
      "OneUptime shares the modern OpenTelemetry and ClickHouse foundation while completing the entire reliability platform: logs, metrics, traces, profiling, RUM, error tracking, infrastructure monitoring, global synthetics, on-call with live call routing, incident management, unlimited status pages, Community Edition SSO, and AI fix PRs.",
    oneuptimeFocus:
      "Complete OpenTelemetry observability plus monitoring, on-call, status pages, Community SSO, and AI code remediation.",
    description:
      "SigNoz covers OpenTelemetry logs, metrics, and traces, but leaves uptime monitoring, on-call scheduling, incident command, and customer status pages to other vendors—and limits SAML/OIDC SSO to its paid Cloud and Enterprise editions (Community Edition offers Google sign-in only). OneUptime delivers the full ClickHouse-backed OpenTelemetry stack plus monitoring, on-call, unlimited status pages, Community Edition SAML/OIDC SSO, and AI root-cause fix pull requests.",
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
          "SigNoz stops at alert notifications to tools like Slack and PagerDuty. OneUptime connects OpenTelemetry traces, logs, and metrics straight into on-call rotations, live call routing, Slack/Teams war rooms, postmortems, and unlimited status pages.",
        icon: "unified",
      },
      {
        title: "SAML & OIDC Single Sign-On Included in Community Edition",
        description:
          "While both follow an open-core model, OneUptime includes SAML and OIDC single sign-on right in the Apache 2.0 Community Edition—whereas SigNoz limits SAML/OIDC SSO to its paid Cloud and Enterprise editions, and its Community Edition offers Google sign-in only.",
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
          "Go beyond logs, metrics, and traces with continuous profiling, RUM, security events, data observability, Kubernetes eBPF, cloud accounts, databases, queues, VMware, Proxmox, Ceph, and network devices.",
        icon: "infrastructure",
      },
      {
        title: "OneUptime AI Diagnoses Telemetry and Opens Fix PRs",
        description:
          "SigNoz's Noz AI (Cloud, beta) investigates and proposes fixes. OneUptime AI investigates the traces, logs, metrics, and deploys behind an incident and opens a fix pull request for review on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server)—even self-hosted with a local LLM on Ollama or vLLM.",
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
        competitorOutcome: "Observability + 3 extra reliability tools",
        oneuptimeExperience:
          "OneUptime ingests the exact same OpenTelemetry OTLP data into ClickHouse while running external synthetics, on-call rotations, Slack/Teams incident command, AI root-cause fix PRs, and automatic status pages in one place.",
        oneuptimeOutcome: "One platform for telemetry & reliability",
      },
      {
        tag: "02 · Self-Hosted Security & SSO",
        scenario:
          "Engineering org self-hosts on Kubernetes and mandates Okta or Azure AD SSO",
        competitorExperience:
          "Self-hosted SigNoz Community Edition offers Google sign-in only, so connecting Okta or Azure AD over SAML or OIDC means upgrading to SigNoz Enterprise or moving to a paid SigNoz Cloud plan.",
        competitorOutcome: "SAML/OIDC needs SigNoz Enterprise",
        oneuptimeExperience:
          "OneUptime includes SAML and OIDC single sign-on directly in the Apache 2.0 Community Edition, deploys via one signed Helm chart, and operates cleanly behind an air gap.",
        oneuptimeOutcome: "Enterprise identity right in Community Edition",
      },
      {
        tag: "03 · Full-Stack Debugging Beyond Traces & Logs",
        scenario:
          "Production latency spike involves frontend RUM slowness, CPU spikes, and database contention",
        competitorExperience:
          "Teams correlate traces, logs, and metrics in SigNoz, then turn to separate tools for continuous profiling flamegraphs, RUM sessions, and fix pull requests.",
        competitorOutcome: "No profiling, RUM, or AI fix PRs",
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
            productColumn: "Service map + LLM observability",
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
            productColumn: "Noz AI RCA (Cloud); no PRs",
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
              "Self-hosted SAML 2.0 and OpenID Connect single sign-on",
            productColumn: "Enterprise only",
            oneuptimeColumn: "Community Edition; Scale plan on Cloud",
          },
          {
            title: "Air-Gapped Kubernetes Deployment & Local AI",
            description:
              "Signed Helm chart, zero outbound calls, in-cluster Ollama/vLLM support",
            productColumn: "Helm/Docker self-host",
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
          "Both are open source and self-hostable, and both follow an open-core model: the core is permissively licensed while an enterprise (ee) module is under a separate commercial license. SigNoz focuses on observability data and limits SAML/OIDC SSO to its paid Cloud and Enterprise editions (Community Edition offers Google sign-in only). OneUptime's Apache 2.0 Community Edition covers the whole incident lifecycle—monitoring, on-call, incidents, status pages, and telemetry—along with SAML and OIDC single sign-on, and its enterprise module adds SCIM, audit logs, and instance administration.",
      },
      {
        question:
          "Why choose OneUptime over SigNoz if both use OpenTelemetry and ClickHouse?",
        answer:
          "SigNoz focuses on logs, metrics, traces, dashboards, and alerting. OneUptime builds the entire reliability platform on top of that same modern ClickHouse + OpenTelemetry architecture—adding global and synthetic uptime monitoring, full on-call scheduling and live call routing, Slack/Teams incident command, unlimited status pages, continuous profiling, RUM, deep hybrid infrastructure views, visual workflows, and AI investigations that end in fix pull requests.",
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
          "Yes. SAML 2.0 and OpenID Connect single sign-on ship inside OneUptime's Apache 2.0 Community Edition (and on the Scale plan on Cloud). Self-hosted SigNoz Community Edition offers Google sign-in only; SigNoz limits SAML/OIDC SSO to its paid Cloud and Enterprise editions.",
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
    competitorArchetype: "Application Monitoring & Error Tracker",
    heroHeadline:
      "Beyond Sentry. Error tracking unified with full-stack observability and incident response.",
    tagline:
      "Sentry covers application errors, traces, logs, and HTTP uptime checks—but leaves infrastructure monitoring, on-call rotations, and status pages to other vendors. OneUptime connects grouped exceptions directly to logs, traces, infrastructure, incidents, and AI fix PRs.",
    verdictSummary:
      "Unify error tracking with OpenTelemetry logs, metrics, traces, profiling, RUM, uptime monitoring, on-call, status pages, and AI fix PRs.",
    cardHighlights: [
      "Error Tracking + Full Telemetry & Infra",
      "Built-In Monitoring, On-Call & Status Pages",
      "Apache 2.0 Open Source vs FSL",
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
        competitorLabel: "Alerts to Slack/PagerDuty; no on-call",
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
        competitorLabel: "Errors, traces, logs & metrics; no infra",
        oneuptimeLabel:
          "Unified OTel exceptions, logs, metrics, traces, profiles & RUM",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "Seer RCA + fix PRs (app telemetry)",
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
      "Application-level focus means teams still run separate tools for infrastructure metrics, Kubernetes/cloud monitoring, browser synthetics, on-call schedules, and customer status pages.",
      "Uses the Functional Source License (FSL)—not OSI-approved; bars competing commercial use; each release converts to Apache 2.0 after two years.",
      "Self-hosting Sentry requires operating a heavy multi-service footprint (Snuba, Relay, Kafka, ClickHouse, Postgres, Redis, Symbolicator) and excludes Seer AI.",
      "No built-in on-call rotations, escalation policies, live call routing, incident war rooms, or public/private status pages.",
    ],
    oneuptimeAdvantages: [
      "Grouped exception tracking and stack traces correlated directly with OpenTelemetry traces, structured logs, continuous profiling flamegraphs, browser RUM, and Kubernetes/cloud infrastructure.",
      "Complete reliability platform built in: global & synthetic monitoring, on-call rotations, live call routing, Slack/Teams incident command, runbooks, and unlimited status pages.",
      "OneUptime AI reads infrastructure and database metrics as well as logs, spans, exceptions, and recent commits to explain root cause and open reviewed fix PRs on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server)—and it runs on self-hosted OneUptime with your own LLM.",
      "True OSI-approved Apache 2.0 Community Edition (with SAML & OIDC SSO included) deployable via one signed Helm chart, including air-gapped networks.",
    ],
    productDescription:
      "Sentry excels at application monitoring: exceptions, stack traces, tracing, logs, profiling, and frontend session replays. However, when an exception is caused by database lock contention, Kubernetes OOM kills, or a saturated host—or when you need to page on-call engineers and update customers—Sentry stops short and relies on separate infrastructure monitoring, on-call paging, and status page vendors.",
    competitorFocus:
      "Source-available (FSL) application monitoring and error tracker without infrastructure monitoring, on-call, or status pages.",
    oneUptimeDescription:
      "OneUptime pairs OpenTelemetry-native exception tracking with full-stack logs, metrics, traces, continuous profiling, RUM, Kubernetes and cloud infrastructure visibility, uptime monitoring, on-call scheduling, unlimited status pages, and an AI agent that diagnoses root cause across the whole stack and opens fix PRs.",
    oneuptimeFocus:
      "Error tracking unified with full observability, infrastructure health, incident response, status pages, and AI code fixes.",
    description:
      "Sentry tracks application errors, traces, and logs, but leaves infrastructure observability, on-call rotations, incident command, and status pages to other tools. OneUptime unifies grouped error tracking with OpenTelemetry logs, metrics, traces, profiling, RUM, uptime monitoring, on-call, unlimited status pages, and AI fix PRs under an Apache 2.0 core.",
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
          "A stack trace rarely tells the whole story. OneUptime connects every grouped exception to its distributed trace waterfall, structured logs, and CPU/memory flamegraph—and to the underlying Kubernetes pod, host, or database metrics, which Sentry does not monitor.",
        icon: "observability",
      },
      {
        title: "Full-Stack AI Root Cause & Fix Pull Requests",
        description:
          "Sentry's Seer finds root causes in application errors, traces, logs, profiles, and code and opens fix PRs, but Sentry collects no infrastructure telemetry for it to read, and Seer is not part of self-hosted Sentry. OneUptime AI also reads infrastructure telemetry—catching causes like OOM-killed pods or saturated database hosts—and runs self-hosted on your own LLM.",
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
          "Sentry groups the `TimeoutError` and links it to the slow trace, but engineers must leave Sentry to check database server load, inspect pod throttling in Kubernetes, page on-call through PagerDuty, and update Statuspage.",
        competitorOutcome: "Error and trace isolated from infra cause",
        oneuptimeExperience:
          "OneUptime links the grouped exception directly to the slow trace span, database pool saturation metric, and recent config deploy—pages on-call, updates the status page, and OneUptime AI opens the fix PR.",
        oneuptimeOutcome: "Symptom to systemic fix PR in one place",
      },
      {
        tag: "02 · Open-Source Licensing & Ownership",
        scenario:
          "Engineering org prefers true OSI open-source software for core developer infrastructure",
        competitorExperience:
          "Sentry's Functional Source License (FSL) is source-available rather than OSI open source, and self-hosting Sentry still leaves teams without infra monitoring, on-call, status pages, or Seer AI.",
        competitorOutcome: "Non-OSI license + app-only scope",
        oneuptimeExperience:
          "OneUptime's Community Edition is Apache 2.0 (SAML and OIDC SSO included) and covers exceptions, logs, metrics, traces, profiling, RUM, uptime, on-call, and status pages in one deployment.",
        oneuptimeOutcome: "Permissive Apache 2.0 + complete platform",
      },
      {
        tag: "03 · Full Frontend-to-Backend Visibility",
        scenario:
          "Users report sluggish checkout screens and intermittent JS failures",
        competitorExperience:
          "Frontend errors, traces, and logs land in Sentry, while infrastructure metrics, browser synthetics, and customer status updates live in other tools.",
        competitorOutcome: "Infra & status updates in other tools",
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
            productColumn: "Traces, logs & app metrics",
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
            productColumn: "Seer RCA + fix PRs (app telemetry)",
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
      "Keep your Sentry SDKs and change only the DSN: errors, transactions, and logs flow into OneUptime without re-instrumenting your code.",
      "Run OneUptime alongside Sentry while validating exception grouping, stack traces, and alert routing.",
      "Eliminate separate infrastructure monitors, PagerDuty schedules, and status page vendors in one move.",
      "Move onto an OSI-approved Apache 2.0 core with SAML and OIDC SSO included for self-hosted clusters.",
      "Enable OneUptime AI to turn exception spikes and correlated telemetry straight into reviewed fix PRs.",
      "Operate on OneUptime Cloud or self-host cleanly on Kubernetes via one signed Helm chart.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Sentry?",
        answer:
          "Sentry focuses on application monitoring—errors, traces, logs, session replay, and profiling—under a source-available (FSL) license, leaving infrastructure monitoring, on-call scheduling, incident management, and status pages to other vendors. OneUptime delivers OpenTelemetry-native error tracking unified with logs, metrics, traces, profiling, RUM, deep infrastructure visibility, uptime monitoring, on-call, unlimited status pages, and AI fix PRs under an Apache 2.0 core.",
      },
      {
        question:
          "Does OneUptime capture exception stack traces and group errors like Sentry?",
        answer:
          "Yes. OneUptime Error Tracking captures exceptions via OpenTelemetry—or from your existing Sentry SDKs pointed at a OneUptime DSN—fingerprints and groups recurring errors, tracks ownership and resolution states, and links every error straight to its full trace waterfall, logs, and infrastructure metrics.",
      },
      {
        question:
          "Why does full telemetry make error debugging faster than Sentry alone?",
        answer:
          "Many production exceptions—timeouts, pool exhaustion, OOM kills, DNS errors—originate outside the line of code that threw the error. Sentry shows the application side: errors, traces, logs, and profiles. OneUptime puts them beside database metrics and Kubernetes and host health in the same view, so engineers and OneUptime AI can follow a failure to its infrastructure cause.",
      },
      {
        question: "How does OneUptime's license differ from Sentry's?",
        answer:
          "Sentry uses the Functional Source License (FSL), which is source-available rather than OSI open source at release; each release converts to Apache 2.0 after two years. OneUptime's Community Edition is permissively licensed under Apache 2.0, SAML and OIDC SSO included. Enterprise governance modules such as SCIM and audit logs live in a separately licensed ee/ directory.",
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
          "Yes. Move one service at a time by pointing its Sentry SDK at a OneUptime DSN—errors, transactions, and logs arrive with no other code changes, though sessions, replays, and attachments are not kept—or add OpenTelemetry alongside Sentry. Verify grouping, ownership, and incident notifications service by service, and retire Sentry when ready.",
      },
    ],
  },

  elastic: {
    productName: "Elastic Observability",
    logo: ProviderLogo.Elastic,
    group: "observability",
    competitorArchetype: "Search-Engine Observability Stack",
    heroHeadline:
      "Beyond Elastic. Turnkey observability plus on-call, status pages, and AI fix PRs.",
    tagline:
      "Elastic Observability layers APM, logs, and synthetics onto Elasticsearch, with cases and workflows—but still lacks on-call rotations and status pages. OneUptime gives you ClickHouse speed, OpenTelemetry simplicity, full incident response, and AI fix PRs.",
    verdictSummary:
      "Leave self-managed Elasticsearch shard tuning and separate on-call and status page tools behind for one unified, Apache 2.0 observability and reliability platform.",
    cardHighlights: [
      "ClickHouse vs Self-Managed JVM Clusters",
      "Built-In On-Call & Unlimited Status Pages",
      "Apache 2.0 Core + AI Root-Cause PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "Playwright synthetics, global & private",
        oneuptimeLabel: "Global, API, Playwright & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "Alert connectors & cases; no on-call",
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
        competitorLabel: "Full suite on Elasticsearch & Kibana",
        oneuptimeLabel: "Unified ClickHouse + OTel + Sigma SIEM",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI Assistant + agentic RCA; no fix PRs",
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
      "Self-managed Elastic requires JVM heap tuning, index lifecycle policies, shard sizing, and mapping management, which take ongoing platform engineering effort.",
      "No built-in on-call rotations, voice/SMS escalation ladders, live call routing, incident war rooms, or public/private status pages.",
      "Kibana UX feels like a search tool retrofitted for observability rather than a cohesive SRE reliability platform.",
      "Complex Elastic licensing history (ELv2/SSPL/AGPL) and feature gating complicate self-hosted enterprise governance.",
    ],
    oneuptimeAdvantages: [
      "Purpose-built columnar ClickHouse storage engineered specifically for high-volume OpenTelemetry logs, metrics, and traces—with less operational overhead than self-managed JVM search clusters.",
      "Complete incident lifecycle natively connected to your telemetry: global & synthetic monitoring, on-call scheduling, live call routing, Slack/Teams war rooms, runbooks, and unlimited status pages.",
      "OneUptime AI reads live logs, traces, metrics, and deploys automatically and opens reviewed GitHub or GitLab fix pull requests—with BYO or local in-cluster LLM options.",
      "Permissive Apache 2.0 Community Edition (SAML and OIDC SSO included) deployed via one signed Kubernetes Helm chart with turnkey air-gapped operation.",
    ],
    productDescription:
      "Elastic Observability builds logs, APM, metrics, profiling, RUM, synthetics, and SIEM on top of Elasticsearch and Kibana, with an AI Assistant, cases, and workflows. Self-managed Elastic requires ongoing shard, mapping, and JVM care at scale (Elastic Cloud Serverless removes node and shard management)—and teams still need separate on-call paging and status page tools.",
    competitorFocus:
      "Search-engine-based observability stack (self-managed Elastic requires cluster tuning) plus separate on-call and status page tools.",
    oneUptimeDescription:
      "OneUptime unifies ClickHouse-powered OpenTelemetry logs, metrics, traces, profiling, RUM, error tracking, and Sigma security events with native uptime monitoring, on-call rotations, live call routing, incident management, unlimited status pages, and AI root-cause fix PRs.",
    oneuptimeFocus:
      "Turnkey ClickHouse + OpenTelemetry observability unified with full incident response, status pages, and AI code fixes.",
    description:
      "Self-managed Elastic requires teams to tune Elasticsearch clusters, and every Elastic deployment still needs separate on-call pagers and status pages. OneUptime delivers fast ClickHouse-backed OpenTelemetry logs, metrics, traces, profiling, RUM, and security events alongside built-in monitoring, on-call, unlimited status pages, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Stop babysitting self-managed shards and index mappings—run one cohesive, Apache 2.0 observability and reliability platform.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Columnar ClickHouse Efficiency vs Elasticsearch Overhead",
        description:
          "Skip the JVM heap tuning, shard rebalancing, and mapping management that self-managed Elasticsearch requires. OneUptime stores OpenTelemetry logs, metrics, and traces in horizontally scalable ClickHouse purpose-built for telemetry.",
        icon: "observability",
      },
      {
        title: "Complete Reliability Loop: On-Call, Incidents & Status Pages",
        description:
          "Elastic offers alerting, cases, and workflows, but no on-call rotations or status pages. OneUptime includes native on-call rotations, live call routing, Slack/Teams incident command, automated runbooks, postmortems, and unlimited status pages.",
        icon: "unified",
      },
      {
        title: "AI That Investigates Telemetry and Opens Fix PRs",
        description:
          "Go from AI investigation to a reviewed fix PR. OneUptime AI correlates live logs, traces, metrics, and recent deploys automatically, explains the root cause with citations, and opens the pull request on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server).",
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
          "On a self-managed cluster, a burst like this can hit dynamic field-mapping limits and JVM heap pressure, and platform engineers tune ILM rollovers while developers wait for Kibana to respond.",
        competitorOutcome: "Cluster tuning interrupts incident response",
        oneuptimeExperience:
          "OneUptime's ClickHouse storage and dedicated writer tier absorb high-cardinality OpenTelemetry logs smoothly, correlating error lines directly to traces, incidents, and AI root cause.",
        oneuptimeOutcome: "Fast columnar ingestion with zero shard drama",
      },
      {
        tag: "02 · Closing the Gap Between Kibana Alerts and Outage Resolution",
        scenario: "API error threshold breaches during evening peak",
        competitorExperience:
          "Elastic routes the alert through its PagerDuty connector and can open a case, but on-call schedules live in PagerDuty, and responders still update a separate customer status page.",
        competitorOutcome: "On-call & status pages in other tools",
        oneuptimeExperience:
          "OneUptime detects the breach, pages on-call with correlated logs and trace waterfalls inline, updates the status page automatically, and OneUptime AI opens the fix PR.",
        oneuptimeOutcome: "Single cohesive incident-to-fix timeline",
      },
      {
        tag: "03 · Enterprise Self-Hosting With Clean Licensing",
        scenario:
          "Security-conscious org self-hosts observability with Okta SAML SSO",
        competitorExperience:
          "Elastic limits SAML/OIDC SSO to paid subscriptions, and self-managed deployments still mean operating Elasticsearch and Kibana.",
        competitorOutcome: "Cluster ops + paid-only SSO",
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
            productColumn: "Playwright synthetics, global & private",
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
            productColumn: "Cases & workflows",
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
            productColumn: "AI Assistant + agentic RCA; no fix PRs",
            oneuptimeColumn: "Telemetry RCA + Auto Fix PRs",
          },
          {
            title: "SAML & OIDC Single Sign-On",
            description:
              "Enterprise identity integration for projects and private status pages",
            productColumn: "Paid subscriptions only",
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
      "Eliminate self-managed Elasticsearch shard management, JVM heap tuning, and index mapping maintenance.",
      "Consolidate PagerDuty, Opsgenie, and status page vendors into OneUptime in the same move.",
      "Keep SAML and OIDC SSO right inside OneUptime's Apache 2.0 Community Edition when self-hosting.",
      "Deploy on OneUptime Cloud or Kubernetes via one signed Helm chart with full air-gap readiness.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Elastic Observability (ELK)?",
        answer:
          "Elastic Observability layers logs, APM, metrics, and synthetics onto Elasticsearch and Kibana, with cases and workflows. Self-managed Elastic requires ongoing shard, mapping, and JVM cluster care, and Elastic still omits on-call rotations and status pages. OneUptime runs unified OpenTelemetry logs, metrics, traces, profiling, RUM, and security events on ClickHouse alongside native uptime monitoring, on-call with live call routing, unlimited status pages, and AI fix PRs.",
      },
      {
        question:
          "Why is ClickHouse better suited for observability than Elasticsearch?",
        answer:
          "ClickHouse is a columnar analytical database engineered for high-throughput time-series and structured log ingestion, compression, and fast aggregations—avoiding the heavy JVM memory footprint, dynamic mapping collisions, and shard management overhead common in self-managed Elasticsearch clusters.",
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
          "Yes. Elastic has no native on-call scheduling or status pages; OneUptime includes native on-call rotations, multi-channel escalations, live incoming call routing, Slack/Teams incident command, automated runbooks, and unlimited public and private status pages.",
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
      "Prometheus scrapes time-series metrics well, but leaves clustered long-term storage, logs, traces, uptime synthetics, on-call rotations, and status pages for you to build yourself. OneUptime is Prometheus-compatible and completes the entire stack.",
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
      "Local TSDB is single-node and not clustered or replicated; durable long-term storage and horizontal scale typically need remote-write backends such as Thanos or Mimir.",
      "Alertmanager routes and dedupes alerts to email, Slack, PagerDuty, and webhooks but has no on-call schedules, overrides, incident timelines, postmortems, or status pages.",
      "Assembling Prometheus + Thanos + Grafana + Loki + Tempo + Blackbox + PagerDuty + Statuspage turns your SRE team into a full-time observability vendor.",
    ],
    oneuptimeAdvantages: [
      "Works seamlessly with your existing Prometheus exporters and OpenTelemetry collectors while storing metrics in horizontally scalable ClickHouse for long-term retention.",
      "Adds unified structured logs, distributed traces, error tracking, continuous profiling, RUM, service topology, and global Playwright synthetics in the exact same platform.",
      "Replaces Alertmanager + PagerDuty + Statuspage with built-in on-call rotations, live call routing, Slack/Teams incident command, automated runbooks, and unlimited status pages.",
      "OneUptime AI investigates metric spikes together with correlated traces, logs, and deploys—and opens reviewed GitHub/GitLab fix PRs under an Apache 2.0 core.",
    ],
    productDescription:
      "Prometheus is the gold-standard open-source metrics scraper and time-series engine. However, Prometheus intentionally solves only one narrow slice—single-node local metrics—requiring teams to bolt on Thanos or Mimir for durable long-term storage and horizontal scale, Grafana for dashboards, Loki and Tempo for logs and traces, Alertmanager + PagerDuty for on-call, and Statuspage for customers.",
    competitorFocus:
      "Metrics scraping and single-node TSDB engine requiring a large DIY ecosystem for scale-out storage, logs, traces, on-call, and status pages.",
    oneUptimeDescription:
      "OneUptime builds on open standards (OpenTelemetry and Prometheus compatibility) to deliver one complete, Apache 2.0 observability and reliability platform—horizontally scalable metrics, logs, traces, profiling, RUM, global synthetics, on-call rotations, incident management, unlimited status pages, and AI fix PRs.",
    oneuptimeFocus:
      "Prometheus-compatible metrics unified with logs, traces, monitoring, on-call, status pages, and AI root-cause fixes.",
    description:
      "Prometheus handles local metrics scraping, but leaves clustered long-term storage, logs, traces, synthetic checks, on-call scheduling, and status pages for your team to stitch together. OneUptime works with your existing Prometheus and OpenTelemetry instrumentation while delivering the complete, horizontally scalable observability and reliability platform in one Apache 2.0 deployment.",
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
          "Alertmanager routes and dedupes alerts to email, Slack, PagerDuty, and webhooks but has no on-call schedules. OneUptime gives you multi-layer rotations, overrides, voice/SMS/push paging, live call routing, Slack/Teams war rooms, and monitor-linked status pages.",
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
          "Alertmanager routes the alert to PagerDuty. The on-call engineer opens Grafana to view the metric, jumps elsewhere for logs and traces, and investigates manually.",
        competitorOutcome: "Metric alert isolated from traces, logs & code",
        oneuptimeExperience:
          "OneUptime triggers the alert, opens an incident with the exact metric spike, correlated error logs, trace waterfall, and profiling flamegraph, and OneUptime AI opens the fix PR.",
        oneuptimeOutcome: "Metric anomaly to a fix ready for review",
      },
      {
        tag: "03 · Enterprise Multi-Tenancy & Access Control",
        scenario:
          "Growing engineering org needs SSO, RBAC, and team isolation over observability",
        competitorExperience:
          "Vanilla Prometheus and Alertmanager support basic auth and TLS, but ship without built-in multi-tenancy, RBAC, SAML/OIDC SSO, or audit trails.",
        competitorOutcome: "Basic auth/TLS only; no RBAC or tenancy",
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
            productColumn: "Typically Thanos / Mimir",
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
            productColumn: "Alertmanager routing; no on-call",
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
      "Keep all existing Prometheus exporters and `/metrics` endpoints: add OneUptime as a remote write target, and Prometheus keeps scraping as it does now while sending a copy of every sample.",
      "Import Prometheus rule files and Grafana dashboards and alert rules—Grafana's PromQL is kept as written, and OneUptime previews what each rule and panel becomes before anything is created.",
      "Retire the Thanos, Cortex or Mimir, Blackbox Exporter, and Alertmanager you run today: OneUptime stores long-term metrics, runs the probes, and routes the alerts.",
      "Immediately gain correlated logs, distributed traces, error tracking, profiling, and RUM beside your metrics.",
      "Replace external PagerDuty and Statuspage tools with built-in on-call rotations and unlimited status pages.",
      "Add SAML/OIDC SSO, RBAC, and team isolation natively inside the Apache 2.0 Community Edition.",
      "Run managed on OneUptime Cloud or self-host via one signed Kubernetes Helm chart—including air-gapped clusters.",
    ],
    faq: [
      {
        question: "Does OneUptime work with our existing Prometheus exporters?",
        answer:
          "Yes. Add OneUptime as a Prometheus remote write target—Prometheus keeps scraping as it does now and sends a copy of every sample—or scrape your `/metrics` endpoints with the OpenTelemetry Collector, keeping your instrumentation investment intact while upgrading the entire platform around it.",
      },
      {
        question:
          "Why move from Prometheus + Grafana + Alertmanager to OneUptime?",
        answer:
          "Prometheus handles only single-node local metrics, so teams typically assemble and operate Thanos/Mimir, Grafana, Loki, Tempo, Blackbox Exporter, Alertmanager, PagerDuty, and Statuspage. OneUptime unifies all of those capabilities—plus AI root-cause fix PRs—in one cohesive Apache 2.0 platform.",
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
          "Yes. Add OneUptime as a remote write target alongside your existing Prometheus setup, import your Prometheus rule files and Grafana dashboards (OneUptime previews what each rule and panel becomes before creating anything), validate monitors and on-call policies team by team, and retire redundant DIY components at your own pace.",
      },
    ],
  },

  zabbix: {
    productName: "Zabbix",
    group: "observability",
    competitorArchetype: "Infrastructure & SNMP Network Monitor",
    heroHeadline:
      "Beyond Zabbix. Modern infrastructure, cloud-native OTel, on-call, and AI in one platform.",
    tagline:
      "Zabbix monitors servers and SNMP switches well, and 8.0 LTS adds OpenTelemetry traces and logs—but it still lacks on-call rotations, status pages, profiling, RUM, and AI fix PRs. OneUptime covers everything from SNMP and VMware to Kubernetes and AI PRs.",
    verdictSummary:
      "Keep deep host, VMware, and SNMP network monitoring while adding on-call rotations, status pages, profiling, RUM, and AI fix PRs in one platform.",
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
        competitorLabel: "Escalations + SMS/push/webhooks; no rotations",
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
        competitorStatus: "partial",
        competitorLabel: "OTel traces/logs (8.0); no profiling/RUM",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "missing",
        competitorLabel: "MCP server only; no AI RCA/PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "core",
        competitorLabel: "AGPLv3; PHP frontend + SQL database",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "No error tracking, profiling, or browser RUM; OpenTelemetry traces/logs arrived only in 8.0 LTS and require ClickHouse.",
      "Administration built on dense XML/YAML templates and manual trigger expressions slows down engineering onboarding.",
      "Escalates alerts through email, SMS, push, and webhooks, but has no on-call rotations, live call routing, incident war rooms, or customer status pages.",
      "Stores history in a SQL database by default (ClickHouse is optional in 8.0), and its AI support is an MCP server, with no AI root-cause analysis or fix PR workflow.",
    ],
    oneuptimeAdvantages: [
      "Covers Zabbix's traditional home turf—Linux/macOS/Windows hosts, SNMP network switches/routers/firewalls, VMware, Proxmox, OpenStack, Ceph, and databases—AND adds full Kubernetes eBPF, Docker, Podman, serverless, and AWS/GCP/Azure.",
      "Full OpenTelemetry logs, metrics, distributed traces, error tracking, profiling, RUM, security events, and Playwright synthetics in one modern UI.",
      "Built-in on-call rotations, voice/SMS/push paging, live call routing, Slack/Teams incident command, automated runbooks, and unlimited public/private status pages.",
      "Apache 2.0 Community Edition (SAML/OIDC SSO included) with ClickHouse scale, air-gapped Helm deployment, and OneUptime AI fix pull requests.",
    ],
    productDescription:
      "Zabbix is a mature, open-source infrastructure monitor widely used for server metrics, SNMP network devices, and template-driven threshold checks, and 8.0 LTS adds OpenTelemetry traces and logs stored in ClickHouse. However, it has no profiling, RUM, or error tracking, no on-call rotations or incident command, no customer status pages, and no AI-powered root-cause remediation.",
    competitorFocus:
      "Template-based server and SNMP monitoring (OpenTelemetry APM new in 8.0 LTS) without on-call rotations, status pages, or AI fix PRs.",
    oneUptimeDescription:
      "OneUptime unifies deep bare-metal, virtualization, and network device monitoring with cloud-native OpenTelemetry logs, metrics, traces, profiling, RUM, global synthetics, full on-call scheduling, incident command, unlimited status pages, and AI root-cause fix PRs in one modern Apache 2.0 platform.",
    oneuptimeFocus:
      "Modern infrastructure + application observability, on-call, status pages, and AI remediation in one unified platform.",
    description:
      "Zabbix covers server and SNMP monitoring, and 8.0 LTS adds OpenTelemetry traces and logs, but it lacks profiling, RUM, on-call rotations, incident command, status pages, and AI root-cause resolution. OneUptime covers hosts, SNMP network devices, VMware, Proxmox, Ceph, Kubernetes, and cloud alongside full-stack observability, on-call, unlimited status pages, and AI fix PRs.",
    descriptionLine2:
      "Move beyond template-based monitoring to one modern platform with an Apache 2.0 core that bridges data-center infrastructure and cloud-native engineering.",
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
          "Bridge infrastructure ops and application developers. Zabbix 8.0 adds OpenTelemetry traces and logs; OneUptime also brings error tracking, CPU/memory flamegraphs, and browser RUM, correlated with traces, logs, and infrastructure metrics in one place.",
        icon: "observability",
      },
      {
        title: "Modern On-Call Rotations, Live Calls & ChatOps",
        description:
          "Zabbix escalates alerts through email, SMS, push, and webhooks but has no on-call rotations. OneUptime adds multi-layer schedules, escalation policies, voice/SMS/push paging, live incoming call routing, and Slack/Teams incident command.",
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
          "Zabbix is AGPLv3, with ClickHouse history storage a new, optional backend in 8.0. OneUptime pairs an Apache 2.0 core with horizontally scalable ClickHouse built in, signed Kubernetes Helm charts, and full air-gapped operation.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Bridging Infra Ops & App Developers",
        scenario:
          "Database disk IOPS saturation causes slow API checkouts across production",
        competitorExperience:
          "Zabbix alerts an infra admin about disk utilization while developers investigate slow checkout traces on their own—with no on-call rotation, incident command, or AI investigation to bring the two together.",
        competitorOutcome: "Infra and app teams triage separately",
        oneuptimeExperience:
          "OneUptime correlates the host disk IOPS spike, database query latency, slow OpenTelemetry spans, and error logs on one incident timeline—pages the right team and runs OneUptime AI.",
        oneuptimeOutcome: "Unified infra-to-application root cause",
      },
      {
        tag: "02 · Network & Virtualization Visibility Without Template Pain",
        scenario:
          "Ops team monitors SNMP switches, firewalls, VMware clusters, and Proxmox nodes",
        competitorExperience:
          "Managing complex Zabbix templates, proxies, and PostgreSQL/MySQL housekeeping jobs requires specialized Zabbix expertise.",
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
          "Zabbix runs on-prem, but still leaves teams without status pages, incident command, or built-in AI investigation inside the enclave.",
        competitorOutcome: "No status pages, incident command, or AI",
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
            productColumn: "OTel traces/logs (8.0); no profiling",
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
            productColumn: "Web scenarios + WebDriver browser items",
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
            productColumn: "Escalations + SMS/push; no rotations",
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
            productColumn: "AGPLv3; SQL DB + optional ClickHouse",
            oneuptimeColumn: "Apache 2.0 core + ClickHouse",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Deploy OneUptime alongside Zabbix and move group by group: one command installs the host collector on each Linux, Windows, or macOS server, and a discovery scan finds switches, routers, and firewalls across an address range to import as SNMP network devices.",
      "Replace Zabbix alert actions and separate PagerDuty tools with native on-call rotations and Slack/Teams command.",
      "Unify infrastructure ops with developers: OpenTelemetry logs, traces, profiling, and RUM sit in the same platform as your host and network monitors.",
      "Replace Zabbix PostgreSQL/MySQL housekeeping with OneUptime's horizontally scalable ClickHouse telemetry storage.",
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
          "OneUptime adds what Zabbix lacks for modern engineering: error tracking, continuous profiling, real user monitoring, built-in on-call rotations and live call routing, Slack/Teams incident command, unlimited status pages, visual workflows, and AI root-cause fix PRs—alongside OpenTelemetry logs, metrics, and traces in the same platform.",
      },
      {
        question:
          "Can we self-host OneUptime on-premise or air-gapped like Zabbix?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) deploys via Docker Compose on a single server or on Kubernetes via our signed Helm chart, and runs completely air-gapped with zero outbound internet required.",
      },
      {
        question: "How does OneUptime's telemetry storage compare with Zabbix?",
        answer:
          "By default, Zabbix keeps history in a SQL database, where large installations rely on housekeeping and partitioning; ClickHouse is a new, optional backend in 8.0 and is required for its OpenTelemetry APM. OneUptime stores metrics, logs, and traces in horizontally scalable ClickHouse from day one, built for high-volume observability workloads.",
      },
      {
        question: "How does OneUptime's license compare to Zabbix?",
        answer:
          "Zabbix uses AGPLv3. OneUptime's Community Edition is permissively licensed under Apache 2.0 (SAML and OIDC SSO included), while enterprise governance modules (SCIM, audit logs, team compliance, custom roles, IP allowlists, instance health dashboards) live in a separately licensed ee/ directory.",
      },
      {
        question: "Can we transition off Zabbix gradually?",
        answer:
          "Yes. Run OneUptime in parallel and move group by group: install the host collector on each server with one command, import switches and routers from a network discovery scan, and let an alert policy keep a monitor on every network device that matches its sites, roles, or labels. Verify alerts and on-call policies, then retire Zabbix once each group is covered.",
      },
    ],
  },

  nagios: {
    productName: "Nagios",
    group: "observability",
    competitorArchetype: "Plugin-Based Check Monitor",
    heroHeadline:
      "Beyond Nagios. Go from check plugins to AI-native observability and reliability.",
    tagline:
      "Nagios runs check plugins that report states and performance data, configured in text files or Nagios XI wizards—but stops short of traces, on-call rotations, and status pages. OneUptime brings modern infrastructure monitoring, OpenTelemetry logs/metrics/traces, on-call rotations, status pages, and AI fix PRs into one open-source platform.",
    verdictSummary:
      "Modernize from Nagios check plugins and notifications to one unified, OpenTelemetry-native observability and incident platform.",
    cardHighlights: [
      "Zero Config-File Maintenance",
      "Full OTel Logs, Metrics, Traces & Infra",
      "Built-In On-Call, Status Pages & AI PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "Plugins/NRPE; XI wizards & discovery",
        oneuptimeLabel: "Global, API, Playwright & infra checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "Notifications & escalations; no rotations",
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
        competitorStatus: "partial",
        competitorLabel: "Check states + perfdata; no traces",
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
        competitorLabel: "GPLv2 Core; commercial Nagios XI",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Built around check plugins and NRPE that report OK/WARNING/CRITICAL states plus performance data—no distributed traces, profiling flamegraphs, or RUM, and log search needs the separately licensed Nagios Log Server.",
      "Nagios XI adds configuration wizards and auto-discovery, but there is no documented dynamic discovery for ephemeral Kubernetes pods.",
      "No on-call rotation management, live call routing, or customer status pages.",
      "Beyond parent/child reachability rules and flap detection, there is no telemetry correlation or AI root-cause analysis.",
    ],
    oneuptimeAdvantages: [
      "Replaces brittle check scripts with modern UI, API, Terraform, OpenTelemetry, and curated infrastructure agents covering hosts, SNMP networks, VMware, Proxmox, Ceph, databases, queues, Kubernetes, and cloud.",
      "Full-stack OpenTelemetry logs, metrics, traces, error tracking, continuous profiling, RUM, and live service topology explain WHY something failed—not just `CRITICAL`.",
      "Built-in on-call schedules, escalations, live call routing, Slack/Teams incident command, automated runbooks, postmortems, and unlimited public/private status pages.",
      "Apache 2.0 Community Edition (SAML/OIDC SSO included) deployable on Cloud, Docker Compose, or air-gapped Kubernetes—plus OneUptime AI fix pull requests.",
    ],
    productDescription:
      "Nagios pioneered host and service check monitoring over two decades ago using config files and plugin scripts, and Nagios XI adds configuration wizards and auto-discovery. Its checks report states and performance data, but there are no distributed traces, no documented dynamic Kubernetes pod discovery, no on-call rotations, no customer status pages, and no AI-driven diagnostics.",
    competitorFocus:
      "Plugin-based host and service checks with performance data, without distributed tracing, on-call rotations, or status pages.",
    oneUptimeDescription:
      "OneUptime replaces decades-old check scripts with a single modern, Apache 2.0 observability and reliability platform: infrastructure and network monitoring, global synthetics, OpenTelemetry logs/metrics/traces/profiling/RUM, on-call scheduling, incident management, unlimited status pages, and AI root-cause fix PRs.",
    oneuptimeFocus:
      "Modern OpenTelemetry observability, hybrid infrastructure, on-call, status pages, and AI code fixes in one platform.",
    description:
      "Nagios stops at plugin check states, performance data, and notifications. OneUptime delivers a complete modern replacement—unifying host, SNMP network, VMware, Kubernetes, cloud, and synthetic monitoring with OpenTelemetry logs, metrics, and traces, on-call rotations, unlimited status pages, and AI root-cause fix pull requests.",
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
          "Go beyond check states and performance data to correlated OpenTelemetry traces, structured logs, host/systemd journal diagnostics, CPU flamegraphs, and live service topology.",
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
          "Nagios notifies contacts through email or any command (SMS, pager, chat) with escalations, but has no on-call rotations or status pages. OneUptime adds deduplicated alerts, multi-layer rotations, voice/SMS/push paging, Slack/Teams war rooms, and unlimited monitor-linked status pages.",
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
        tag: "01 · From Alert Noise to One Incident",
        scenario:
          "Core network switch flap triggers 80 cascading host checks at 4 AM",
        competitorExperience:
          "Nagios parent/child rules can suppress the unreachable hosts if they are configured, but responders still get bare `CRITICAL` notifications and SSH into servers to hunt through logs by hand.",
        competitorOutcome: "Bare alerts & manual SSH triage",
        oneuptimeExperience:
          "OneUptime deduplicates correlated failures, shows the exact failing upstream switch and affected services on live topology, pages the on-call engineer once, and updates internal status pages.",
        oneuptimeOutcome: "One clean incident with clear blast radius",
      },
      {
        tag: "02 · Scaling Beyond Static Hosts to Containers & Cloud",
        scenario:
          "Organization expands from static VMs into Kubernetes and AWS/GCP services",
        competitorExperience:
          "Nagios XI wizards can add Kubernetes and cloud checks, but with no documented dynamic pod discovery, host definitions fall behind as pods scale and recycle, so teams adopt separate cloud-native tools anyway.",
        competitorOutcome: "Check configs lag behind ephemeral infra",
        oneuptimeExperience:
          "OneUptime monitors both legacy static hosts/SNMP devices AND dynamic Kubernetes clusters, cloud services, and OpenTelemetry applications in one unified console.",
        oneuptimeOutcome: "One modern platform across old & new infra",
      },
      {
        tag: "03 · Air-Gapped Data Center Modernization",
        scenario:
          "Isolated facility currently runs Nagios Core with zero internet access",
        competitorExperience:
          "Nagios Core runs offline, but records only check states and performance data: no traces, customer status pages, on-call rotations, or AI investigation, and log search needs the separately licensed Nagios Log Server.",
        competitorOutcome: "Checks only; no traces or status pages",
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
            productColumn: "XI wizards; no dynamic pod discovery",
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
            productColumn: "Alerts & escalations; no rotations",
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
      "Replace NRPE host checks with OneUptime's host collector: one command per Linux, Windows, or macOS host, and OneUptime sends its config and keeps it up to date.",
      "Import switches, routers, and firewalls from a network discovery scan, and cover a whole fleet of network devices with one alert policy scoped by site, role, or label.",
      "Cut alert noise with native deduplication, on-call rotations, live call routing, and Slack/Teams command.",
      "Add OpenTelemetry logs, traces, profiling, and unlimited status pages inside the exact same platform.",
      "Deploy on OneUptime Cloud or self-host cleanly via Docker Compose or air-gapped Kubernetes Helm.",
    ],
    faq: [
      {
        question: "Why upgrade from Nagios to OneUptime?",
        answer:
          "Nagios runs plugin checks that report OK/WARNING/CRITICAL states and performance data, configured in text files or Nagios XI wizards, but it does not trace requests across distributed systems. OneUptime replaces Nagios with modern host, SNMP network, VMware, Kubernetes, cloud, and synthetic monitoring—plus OpenTelemetry logs, metrics, traces, profiling, on-call rotations, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question: "Can OneUptime run custom check scripts like Nagios plugins?",
        answer:
          "Yes. In addition to turnkey HTTP, API, TCP, DNS, SSL, ICMP, Playwright synthetic, SNMP, host, and database checks, OneUptime supports custom JavaScript/Playwright monitors and incoming webhook/heartbeat monitors so any custom check migrates easily.",
      },
      {
        question:
          "Can we self-host OneUptime on-premise or air-gapped like Nagios Core?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) runs on a single host with Docker Compose or on Kubernetes with our signed Helm chart, and operates completely air-gapped with zero outbound connectivity.",
      },
      {
        question:
          "How does OneUptime reduce alert fatigue during cascading failures?",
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
          "Deploy OneUptime in parallel, add hosts with the one-command host collector, import switches, routers, and firewalls from a network discovery scan, create endpoint monitors in the UI or with Terraform, verify alerting with your on-call schedules, and decommission Nagios once each group is covered.",
      },
    ],
  },
};
