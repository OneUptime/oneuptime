import Dictionary from "Common/Types/Dictionary";
import ProviderLogo from "Common/Types/ProviderLogo/ProviderLogo";
import { Product } from "./ProductCompareTypes";

export const ObservabilityCloudProducts: Dictionary<Product> = {
  datadog: {
    productName: "Datadog",
    logo: ProviderLogo.Datadog,
    group: "observability",
    competitorArchetype: "Proprietary Observability Suite",
    heroHeadline:
      "Beyond Datadog. OpenTelemetry-native observability, incident response, and AI fixes.",
    tagline:
      "Datadog offers on-call, status pages and AI fix PRs, but only inside its closed SaaS platform. OneUptime unifies full-stack observability, on-call, incidents, status pages, and AI fix PRs in one open-source platform that runs on OneUptime Cloud, self-hosted, or air-gapped.",
    verdictSummary:
      "Get full-stack OpenTelemetry observability, on-call, unlimited status pages, and AI fix PRs in one open-source platform you can self-host or run air-gapped, with AI on your own LLM if you choose.",
    cardHighlights: [
      "OpenTelemetry-Native, Zero Lock-In",
      "On-Call & Status Pages You Can Self-Host",
      "AI Fix PRs, Local LLMs & Air-Gap Ready",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "API, browser, mobile & private locations",
        oneuptimeLabel: "Global, synthetic & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "core",
        competitorLabel: "Native On-Call & Incident Mgmt",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "core",
        competitorLabel: "Native public, internal & private pages",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces, Profiling & RUM",
        competitorStatus: "core",
        competitorLabel: "Proprietary multi-product silos",
        oneuptimeLabel: "OpenTelemetry-native unified stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "core",
        competitorLabel: "Bits Investigation RCA + Bits Code PRs",
        oneuptimeLabel: "Auto RCA + fix PRs, BYO or local LLM",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "SaaS only (BYOC Logs aside)",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Datadog-specific tracers, query syntax and dashboards can deepen lock-in, even though OTLP ingest is supported.",
      "Datadog's status pages, on-call and AI fixes run only inside its closed SaaS platform.",
      "No self-hosted or air-gapped edition; only BYOC Logs keeps log storage in your own cloud, managed from Datadog's UI.",
      "Sprawling console of 20+ separately gated modules makes day-to-day triage slower instead of keeping one clean reliability timeline.",
    ],
    oneuptimeAdvantages: [
      "100% OpenTelemetry-native from day one—bring standard OTel SDKs and collectors so your instrumentation stays portable forever.",
      "Truly unified reliability + observability: logs, metrics, traces, profiling, RUM, error tracking, topology, SIEM signals, AI/LLM & data observability, plus built-in on-call, live call routing, and unlimited status pages.",
      "OneUptime AI investigates incidents automatically across the telemetry and deploys OneUptime stores and opens reviewed fix pull requests on GitHub, GitLab, Forgejo, or Gitea (or pushes a fix branch to any other Git server)—using hosted models or your own, including local Ollama or vLLM.",
      "Run on OneUptime Cloud or self-host via Docker Compose or our signed Kubernetes Helm chart, including completely air-gapped deployments.",
    ],
    productDescription:
      "Datadog is a broad SaaS observability suite covering infrastructure, APM, logs, RUM, and synthetics, with an Incident Response suite of On-Call, Incident Management, and Status Pages, plus Bits Investigation and Bits Code for AI root cause and fix PRs. Datadog's status pages, on-call and AI fixes run only inside its closed SaaS platform: it has no self-hosted or air-gapped edition, and only BYOC Logs keeps log storage in your own cloud, managed from Datadog's UI.",
    competitorFocus:
      "Closed-source SaaS observability and incident response suite with no self-hosted or air-gapped edition.",
    oneUptimeDescription:
      "OneUptime delivers full-stack OpenTelemetry observability—logs, metrics, traces, profiling, RUM, error tracking, topology, security events, AI/LLM observability, data observability, and deep infrastructure coverage—unified natively with uptime monitoring, on-call rotations, live call routing, incident command, unlimited status pages, and AI root-cause fix PRs.",
    oneuptimeFocus:
      "One OpenTelemetry-native, open-source platform unifying observability, incident response, status pages, and AI remediation.",
    description:
      "Datadog covers on-call, incident management, and status pages, but only as a closed SaaS platform with no self-hosted or air-gapped edition. OneUptime unifies OpenTelemetry logs, metrics, traces, profiling, RUM, error tracking, Kubernetes/cloud infrastructure, uptime monitoring, on-call with live call routing, unlimited status pages, and AI fix PRs—on Cloud, self-hosted, or air-gapped.",
    descriptionLine2:
      "Keep complete portability with OpenTelemetry, run observability and incident response on one data model, and own your telemetry stack on Cloud or your own infrastructure.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "OpenTelemetry-Native—Zero Proprietary Lock-In",
        description:
          "Datadog accepts OTLP, but its dd-trace libraries, query syntax, and dashboards are Datadog-specific. Instrument once with standard OpenTelemetry SDKs and Prometheus/OTLP collectors so your instrumentation and data stay 100% portable.",
        icon: "observability",
      },
      {
        title: "One Incident Timeline, on Cloud or Self-Hosted",
        description:
          "Datadog's On-Call, Incident Management, and Status Pages run only in its closed SaaS. OneUptime puts monitors, telemetry, on-call with live call routing, incidents, and unlimited status pages on one data model, so the alert, the trace, and the customer update belong to the same incident, on OneUptime Cloud or your own servers, air-gapped included.",
        icon: "unified",
      },
      {
        title: "AI Fix PRs With Your Own LLM and Git Server",
        description:
          "Datadog's Bits Code opens fix PRs only within its hosted SaaS. When an incident triggers, OneUptime AI correlates the traces, logs, metrics, and deploys OneUptime stores, cites the evidence, and opens a fix PR on GitHub, GitLab, Forgejo, or Gitea, or pushes a fix branch to any other Git server, using hosted models or your own, including local Ollama or vLLM.",
        icon: "ai",
      },
      {
        title: "Cloud-to-Bare-Metal Coverage, Stored Where You Choose",
        description:
          "Monitor Kubernetes with eBPF service maps, AWS/GCP/Azure, ECS/Cloud Run, hosts, databases, queues, Docker, Podman, Proxmox, VMware, Ceph, OpenStack, serverless, IoT, and network devices, and keep that data in your own data center when you self-host.",
        icon: "infrastructure",
      },
      {
        title: "Self-Hostable & Air-Gap Ready",
        description:
          "Audit the Apache 2.0 Community Edition on GitHub, deploy inside your own Kubernetes cluster with our signed Helm chart, or operate completely air-gapped with an in-cluster LLM.",
        icon: "air-gapped",
      },
      {
        title: "MCP Server in Every Instance & 5,000+ Integrations",
        description:
          "OneUptime's MCP server is part of every instance, self-hosted ones included, so Claude, Cursor, and coding agents can query production incidents and telemetry, while executable runbooks and visual workflows automate remediation.",
        icon: "automation",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Unified Outage Resolution",
        scenario:
          "Kubernetes deployment introduces memory pressure and elevated 5xx errors",
        competitorExperience:
          "Datadog On-Call pages the responder, Bits Investigation proposes a cause, Bits Code drafts a PR, and Status Pages posts the update, all inside Datadog's SaaS.",
        competitorOutcome: "One vendor, but closed SaaS only",
        oneuptimeExperience:
          "OneUptime correlates the Kubernetes pod metrics, eBPF service map, failing traces, profiling flamegraph, and error logs inside one incident, pages on-call, updates the status page automatically, and OneUptime AI opens a fix PR, on OneUptime Cloud or inside your own cluster.",
        oneuptimeOutcome: "Telemetry to PR, on Cloud or self-hosted",
      },
      {
        tag: "02 · Portable OpenTelemetry Architecture",
        scenario:
          "Platform engineering standardizes instrumentation across 40 microservices",
        competitorExperience:
          "Adopting dd-trace libraries, Datadog-specific query syntax, and Datadog dashboard JSON can deepen lock-in over time, even though Datadog accepts OTLP.",
        competitorOutcome: "Switching friction from Datadog-specific tooling",
        oneuptimeExperience:
          "Every service emits standard OpenTelemetry OTLP traces, metrics, and logs to OneUptime—clean, portable, open standards with automatic topology discovery.",
        oneuptimeOutcome: "Zero vendor lock-in across every service",
      },
      {
        tag: "03 · Data Residency & Air-Gapped Sovereignty",
        scenario:
          "Financial or public-sector workload cannot transmit logs or traces to third-party SaaS",
        competitorExperience:
          "Datadog has no self-hosted or air-gapped edition; only BYOC Logs keeps log storage in your own cloud, managed from Datadog's UI, while traces, metrics, and the rest of the platform run in Datadog's SaaS.",
        competitorOutcome: "No air-gapped option for sovereign workloads",
        oneuptimeExperience:
          "Deploy OneUptime directly on your Kubernetes cluster using our signed Helm chart with ClickHouse storage, SAML/OIDC SSO, private probes, and local AI models—nothing leaves your network.",
        oneuptimeOutcome: "Complete data & AI sovereignty",
      },
    ],
    items: [
      {
        name: "Full-Stack Observability & Telemetry",
        data: [
          {
            title: "OpenTelemetry-Native Logs, Metrics & Traces",
            description:
              "First-class OTLP ingestion with correlated trace waterfalls and log tailing",
            productColumn: "Datadog Agent/DDOT + direct OTLP",
            oneuptimeColumn: "100% OpenTelemetry-native",
          },
          {
            title: "Error Tracking, Continuous Profiling & RUM",
            description:
              "Grouped exceptions, CPU/memory flamegraphs, and real user monitoring",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Service Topology & Live Dependency Maps",
            description:
              "Real request paths with live throughput, error rates, and latency",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "AI / LLM & Data Observability",
            description:
              "Track LLM tokens, prompts, and latency plus dataset freshness and lineage",
            productColumn: "Separate modules",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Security Events (SIEM & Sigma Detections)",
            description:
              "Ingest security signals and run scheduled Sigma detection rules",
            productColumn: "Separate Cloud SIEM",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
      {
        name: "Infrastructure, Cloud & Synthetic Monitoring",
        data: [
          {
            title: "Kubernetes (eBPF), Docker, Podman & Swarm",
            description:
              "Cluster health, pods, events, eBPF service maps, and container telemetry",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "AWS, GCP, Azure & Hybrid Virtualization",
            description:
              "Cloud accounts, ECS/Cloud Run, VMware, Proxmox, OpenStack, and Ceph",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Databases, Queues, Hosts, Network & IoT",
            description:
              "Query health, queue lag, Linux/macOS/Windows hosts, switches, routers, fleets",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Global & Private Synthetic Monitoring",
            description:
              "HTTP, API, TCP, DNS, SSL, and multi-step Playwright browser checks",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "On-Call, Incidents, Status Pages & AI",
        data: [
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited branded pages & subscribers driven directly by monitors",
            productColumn: "Native public, internal & private pages",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "On-Call Rotations, Escalations & Live Call Routing",
            description:
              "Full schedules, voice/SMS/push paging, and inbound live call policies",
            productColumn: "Full on-call; live calls via Support",
            oneuptimeColumn: "Complete on-call + live calls",
          },
          {
            title: "AI Root-Cause Analysis & Automated Fix PRs",
            description:
              "Investigates live telemetry + deploys and opens GitHub/GitLab fix PRs",
            productColumn: "Bits Investigation RCA + Bits Code PRs",
            oneuptimeColumn: "Telemetry RCA + Auto Fix PRs",
          },
          {
            title: "Local / BYO LLM & Built-In MCP Server",
            description:
              "Run AI with your keys or in-cluster models plus native IDE MCP integration",
            productColumn: "Hosted AI + MCP server",
            oneuptimeColumn: "BYO LLM, Local AI & MCP",
          },
        ],
      },
      {
        name: "Open Source & Deployment Sovereignty",
        data: [
          {
            title: "Open-Source Core (Apache 2.0)",
            description:
              "Public codebase on GitHub with SAML & OIDC SSO in Community Edition",
            productColumn: "",
            oneuptimeColumn: "Apache 2.0 Community Edition",
          },
          {
            title: "Self-Hosted Kubernetes & Docker",
            description:
              "Run the entire platform on your own clusters with our signed Helm chart",
            productColumn: "Log engine only (BYOC Logs)",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Air-Gapped Operation",
            description:
              "Zero outbound connectivity with private registry and local AI models",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Point existing OpenTelemetry collectors straight at OneUptime's OTLP endpoint for immediate logs, metrics, and traces.",
      "Keep the Datadog Agent at first: point its metrics, logs, and APM traces at OneUptime's Datadog-compatible endpoint, then move to OpenTelemetry collectors and OneUptime's open infrastructure agent at your own pace.",
      "Move on-call schedules, status pages, and uptime checks into OneUptime in the same rollout, whether they live in Datadog, PagerDuty, or Atlassian Statuspage.",
      "Paste Datadog dashboard and monitor JSON exports into OneUptime's importer; the preview shows what each widget and monitor becomes before anything is created.",
      "Connect GitHub or GitLab so OneUptime AI begins diagnosing incidents and opening fix PRs immediately.",
      "Retain total freedom to operate on OneUptime Cloud or migrate to self-hosted Kubernetes on identical schemas.",
    ],
    faq: [
      {
        question:
          "Can OneUptime really replace Datadog for full-stack observability?",
        answer:
          "Yes. OneUptime natively covers logs, metrics, distributed traces, error tracking, continuous profiling, real user monitoring, service topology, security events, AI/LLM observability, data observability, Kubernetes with eBPF, AWS/GCP/Azure, databases, queues, hosts, VMware, Proxmox, Ceph, OpenStack, and network devices—all built on OpenTelemetry. On top of that, OneUptime includes native uptime monitoring, full on-call scheduling with live call routing, incident management, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question:
          "Why is OpenTelemetry-native architecture better than Datadog-specific instrumentation?",
        answer:
          "Datadog accepts OTLP, but its dd-trace libraries, query syntax, and dashboards are Datadog-specific. With OpenTelemetry end to end, your applications and infrastructure emit vendor-neutral traces, metrics, and logs. You never rewrite instrumentation to switch backends, your team builds on industry standards, and all signals correlate cleanly across services inside OneUptime.",
      },
      {
        question: "What does OneUptime offer that Datadog does not?",
        answer:
          "Datadog has status pages, On-Call with live call routing, and Bits Code, which opens fix PRs, but only within its hosted SaaS; it has no self-hosted or air-gapped edition, and only BYOC Logs keeps log storage in your own cloud. OneUptime runs monitors, on-call, incidents, status pages, and telemetry on one data model in one open-source platform: the Apache 2.0 Community Edition, SAML and OIDC SSO included, self-hosts with Docker Compose or Helm, even air-gapped, and OneUptime AI can use your own LLM, such as local Ollama or vLLM, to open fix PRs on GitHub, GitLab, Forgejo, or Gitea, or push a fix branch to any other Git server.",
      },
      {
        question: "How does OneUptime AI compare to Datadog Bits AI?",
        answer:
          "Both investigate incidents and open fix pull requests: Datadog's Bits Investigation proposes a root cause and Bits Code opens GitHub or GitLab PRs, but only within Datadog's hosted SaaS. OneUptime AI reads the traces, logs, metrics, exceptions, and recent deploys that OneUptime itself stores, posts a cited root-cause explanation to the incident, and opens a fix pull request on GitHub, GitLab, Forgejo, or Gitea for your team to review, or pushes a fix branch to any other Git server. It runs on OneUptime Cloud or self-hosted, and you can bring your own LLM keys or run a local model such as Ollama or vLLM, with automatic secret redaction.",
      },
      {
        question:
          "Can we self-host OneUptime inside our own cloud or air-gapped network?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) deploys on Kubernetes via our signed Helm chart or Docker Compose on a single host, and runs completely air-gapped with zero outbound connectivity. Enterprise Edition adds SCIM, audit logs, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question:
          "How do teams migrate from Datadog without disrupting production?",
        answer:
          "Deploy OpenTelemetry collectors that dual-export to both Datadog and OneUptime, or point Datadog Agents at OneUptime's Datadog-compatible endpoint host by host. Import your Datadog dashboards and monitors from their JSON exports, verify dashboards, alerts, on-call rotations, and status pages service by service, and once validated, switch off the Datadog exporter cleanly.",
      },
    ],
  },

  newrelic: {
    productName: "New Relic",
    logo: ProviderLogo.NewRelic,
    group: "observability",
    competitorArchetype: "Managed SaaS APM Suite",
    heroHeadline:
      "Beyond New Relic. OpenTelemetry observability unified with incidents and AI fixes.",
    tagline:
      "New Relic is a managed APM platform that still leaves on-call rotations and customer status pages to other vendors, and hands code fixes to GitHub Copilot. OneUptime delivers observability, on-call, incidents, status pages, and AI fix PRs in one open-source platform.",
    verdictSummary:
      "Unify OpenTelemetry APM, logs, metrics, traces, synthetics, on-call, unlimited status pages, and AI fix PRs—on Cloud or self-hosted.",
    cardHighlights: [
      "OpenTelemetry-Native APM & Logs",
      "Built-In On-Call & Unlimited Status Pages",
      "AI Root-Cause & Automated PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "Synthetics & APM focus",
        oneuptimeLabel: "Global, synthetic & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "No on-call; uses PagerDuty etc.",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces, Profiling & RUM",
        competitorStatus: "core",
        competitorLabel: "NRQL + open-source agents & OTLP",
        oneuptimeLabel: "OpenTelemetry-native unified stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "Autopilot RCA, no native fix PRs",
        oneuptimeLabel: "Auto telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "missing",
        competitorLabel: "Managed SaaS; no documented self-hosting",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "No built-in on-call rotations, escalation policies, live call routing, or customer status pages—requires bolting on PagerDuty and Statuspage.",
      "Dashboards and alerts are written in NRQL, New Relic's own query language, so they stay tied to New Relic even though its agents are open source and OTLP ingest is native.",
      "Offered only as a managed SaaS platform; New Relic documents no self-hosted or air-gapped edition.",
      "Its Autopilot agent recommends actions but does not take them: code fixes are handed off to GitHub Copilot rather than opened by New Relic.",
    ],
    oneuptimeAdvantages: [
      "Full OpenTelemetry APM, distributed tracing, structured logs, PromQL/OTel metrics, continuous profiling, error tracking, and RUM in one clean interface.",
      "Built-in on-call rotations, multi-channel escalations, live call routing, Slack/Teams incident command, automated runbooks, and unlimited status pages.",
      "OneUptime AI investigates live incidents across traces, logs, metrics, and commits automatically and opens reviewed pull requests itself on GitHub, GitLab, Forgejo, or Gitea.",
      "Apache 2.0 Community Edition deployable on Cloud, self-hosted Kubernetes/Docker, or air-gapped networks with full data control.",
    ],
    productDescription:
      "New Relic is a long-standing, fully managed APM and telemetry platform built on open-source agents, native OTLP ingest, and NRQL analytics. It is strong at application traces and browser metrics and adds Issues and Workflow Automation for alert response, but it leaves on-call scheduling and customer status pages to third-party vendors and documents no self-hosted or air-gapped edition.",
    competitorFocus:
      "Fully managed APM and telemetry platform that relies on external on-call and status page vendors.",
    oneUptimeDescription:
      "OneUptime brings OpenTelemetry-native APM, logs, metrics, traces, profiling, RUM, error tracking, and deep infrastructure visibility together with native uptime monitoring, on-call scheduling, incident management, unlimited status pages, and an AI agent that fixes root causes in code.",
    oneuptimeFocus:
      "Complete OpenTelemetry observability plus full incident response, status pages, and AI code fixes in one open-source platform.",
    description:
      "New Relic focuses on managed SaaS APM while leaving on-call paging and customer status pages to other tools. OneUptime unifies OpenTelemetry logs, metrics, traces, profiling, RUM, infrastructure monitoring, uptime checks, on-call rotations, unlimited status pages, and AI fix pull requests in one open-source platform.",
    descriptionLine2:
      "Replace New Relic plus separate on-call and status tools with one OpenTelemetry-native platform you can run on Cloud or self-host.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "On-Call, Incidents & Status Pages Beside Your Traces",
        description:
          "New Relic has no native on-call or status pages, so paging and customer updates still run in PagerDuty and a separate status tool. OneUptime runs on-call rotations, live call routing, Slack/Teams incident command, automated runbooks, postmortems, and unlimited status pages right beside your traces.",
        icon: "unified",
      },
      {
        title: "Open Standards Over Proprietary NRQL Lock-In",
        description:
          "New Relic accepts OTLP natively, but its dashboards and alerts are written in NRQL. Standardize on OpenTelemetry OTLP and PromQL instead of a vendor-specific query language so your services remain portable.",
        icon: "observability",
      },
      {
        title: "AI That Diagnoses Outages and Opens Fix PRs",
        description:
          "New Relic's Autopilot suggests causes and recommends actions, but leaves code fixes to GitHub Copilot. OneUptime AI investigates live telemetry and deploys automatically and opens reviewed fix pull requests itself on GitHub, GitLab, Forgejo, or Gitea.",
        icon: "ai",
      },
      {
        title: "Built-In Unlimited Public & Private Status Pages",
        description:
          "Keep customers and internal stakeholders updated automatically from real monitors and incidents across unlimited custom-domain pages and subscribers.",
        icon: "status-page",
      },
      {
        title: "Modern Infrastructure Coverage From Kubernetes to Bare Metal",
        description:
          "Observe Kubernetes with eBPF topology, AWS/GCP/Azure, ECS/Cloud Run, databases, queues, Docker, Podman, VMware, Proxmox, Ceph, OpenStack, IoT, and network devices.",
        icon: "infrastructure",
      },
      {
        title: "Open Source, Self-Hostable & Air-Gap Ready",
        description:
          "Deploy on OneUptime Cloud or run the Apache 2.0 Community Edition on your own Kubernetes cluster or air-gapped network with signed Helm charts and local AI models.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Slow Trace to Merged Fix",
        scenario:
          "Database N+1 query regression degrades API p95 latency after a release",
        competitorExperience:
          "New Relic alerts PagerDuty and its Autopilot agent (formerly SRE Agent) suggests likely causes and deploys, but paging, fixes and status updates still happen in other tools.",
        competitorOutcome: "Handoffs to other tools for paging & fixes",
        oneuptimeExperience:
          "OneUptime detects the latency regression, pages the primary on-call engineer with the slow trace waterfall and database metrics attached, and OneUptime AI pinpoints the commit and opens a fix PR.",
        oneuptimeOutcome: "Unified trace-to-PR resolution loop",
      },
      {
        tag: "02 · Retiring Fragmented Incident Tools",
        scenario:
          "Team currently pays for and maintains New Relic, PagerDuty, and Atlassian Statuspage",
        competitorExperience:
          "Three separate logins, permission systems, webhook bridges, and service catalogs must stay in sync as microservices evolve.",
        competitorOutcome: "Constant operational overhead across 3 tools",
        oneuptimeExperience:
          "One service catalog in OneUptime owns the OpenTelemetry telemetry, uptime checks, on-call policy, Slack war room, and customer status page component automatically.",
        oneuptimeOutcome: "Single source of truth for every service",
      },
      {
        tag: "03 · Regulated & Sovereign Deployments",
        scenario:
          "Compliance requires telemetry and APM payloads never to leave customer infrastructure",
        competitorExperience:
          "New Relic is offered only as a managed SaaS platform and documents no self-hosted or air-gapped edition.",
        competitorOutcome: "No documented on-prem or air-gapped path",
        oneuptimeExperience:
          "Self-host OneUptime via our signed Kubernetes Helm chart with ClickHouse, SAML/OIDC SSO, private network probes, and local in-cluster LLM support.",
        oneuptimeOutcome: "Full observability inside your own boundary",
      },
    ],
    items: [
      {
        name: "APM, Telemetry & Open Standards",
        data: [
          {
            title: "OpenTelemetry-Native Traces, Metrics & Logs",
            description:
              "Native OTLP ingestion with vendor-neutral instrumentation",
            productColumn: "NRQL + open-source agents & OTLP",
            oneuptimeColumn: "100% OpenTelemetry-native",
          },
          {
            title: "Error Tracking, Continuous Profiling & RUM",
            description:
              "Grouped exceptions, CPU/memory flamegraphs, and browser telemetry",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Service Topology & AI/Data Observability",
            description:
              "Live dependency maps, LLM token/prompt monitoring, and data lineage",
            productColumn: "Partial",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Kubernetes, Cloud, VMware, Proxmox & Network",
            description:
              "Deep eBPF clusters, AWS/GCP/Azure, virtualization, databases, queues, SNMP",
            productColumn: "Cloud, K8s eBPF, vSphere & SNMP",
            oneuptimeColumn: "Full hybrid + bare-metal stack",
          },
        ],
      },
      {
        name: "On-Call, Incidents & Status Pages",
        data: [
          {
            title: "On-Call Rotations, Escalations & Live Calls",
            description:
              "Full schedules, voice/SMS/push paging, and inbound live call routing",
            productColumn: "Requires external tool",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, executable runbooks, and structured retrospectives",
            productColumn: "Issues + Workflow Automation",
            oneuptimeColumn: "Complete incident platform",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers linked to monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
        ],
      },
      {
        name: "AI & Deployment Sovereignty",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Diagnoses live telemetry + deploys and opens GitHub/GitLab fix PRs",
            productColumn: "Autopilot RCA, no native fix PRs",
            oneuptimeColumn: "Telemetry RCA + Fix PRs",
          },
          {
            title: "Built-In MCP Server & Local LLM Support",
            description:
              "Connect coding agents via MCP and run local models in-cluster",
            productColumn: "Hosted AI + GA MCP server",
            oneuptimeColumn: "BYO LLM, Local AI & MCP",
          },
          {
            title: "Open Source, Self-Hosted & Air-Gapped",
            description:
              "Apache 2.0 Community Edition on Cloud, Kubernetes Helm, Docker, or air-gap",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Point OpenTelemetry SDKs and collectors at OneUptime, and replace New Relic agents with standard OpenTelemetry instrumentation service by service.",
      "Dual-export OpenTelemetry data during migration so teams validate dashboards and alerts side by side with zero blind spots.",
      "Retire external on-call pagers and status page vendors at the same time inside one unified workspace.",
      "Turn on automated Slack/Teams incident command, runbooks, and OneUptime AI fix PRs right after telemetry starts flowing.",
      "Standardize alert policies and monitors as code via OneUptime's REST API and Terraform provider.",
      "Gain the freedom to move seamlessly between OneUptime Cloud and self-hosted Kubernetes whenever needed.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to New Relic?",
        answer:
          "New Relic is a fully managed APM suite that still relies on external tools for on-call rotations and customer status pages, and hands code fixes to GitHub Copilot. OneUptime delivers OpenTelemetry-native logs, metrics, traces, error tracking, continuous profiling, RUM, and deep infrastructure monitoring alongside built-in uptime checks, on-call scheduling, live call routing, unlimited status pages, and AI root-cause fix PRs, with an Apache 2.0 Community Edition you can self-host.",
      },
      {
        question: "Do we need to learn a proprietary query language like NRQL?",
        answer:
          "No. OneUptime is built on open standards—OpenTelemetry OTLP, PromQL-compatible metrics, intuitive structured log and trace filtering, and visual dashboard builders—so your engineers stay productive without vendor-specific syntax lock-in.",
      },
      {
        question: "Can OneUptime replace New Relic Synthetics too?",
        answer:
          "Yes. OneUptime includes global and private-network uptime monitoring for HTTP/HTTPS, APIs, TCP, DNS, SSL certificates, and multi-step Playwright browser synthetics—connected directly to your incidents and status pages.",
      },
      {
        question:
          "Does OneUptime include on-call and status pages out of the box?",
        answer:
          "Yes. New Relic has no native on-call or status pages; OneUptime includes complete on-call rotations, escalations, live incoming call routing, Slack/Teams incident command, postmortems, and unlimited public and private status pages with unlimited subscribers.",
      },
      {
        question:
          "Can we self-host OneUptime instead of sending telemetry to SaaS?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (SAML and OIDC SSO included) runs on Docker Compose or Kubernetes via our signed Helm chart, and operates completely air-gapped. Enterprise Edition adds SCIM, audit logs, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question: "How do teams migrate from New Relic to OneUptime?",
        answer:
          "Start streaming telemetry through OpenTelemetry collectors to OneUptime while New Relic remains active, validate dashboards, alerts, and on-call policies service by service, and cut over smoothly with zero visibility gaps.",
      },
    ],
  },

  grafana: {
    productName: "Grafana Cloud",
    logo: ProviderLogo.Grafana,
    group: "observability",
    competitorArchetype: "Multi-Backend Dashboarding Stack",
    heroHeadline:
      "Beyond Grafana. One unified platform instead of four separate telemetry backends.",
    tagline:
      "Grafana Cloud spans separate backends (Mimir, Loki, Tempo, Pyroscope) with separate query languages, and has no native status pages. OneUptime gives you one cohesive open-source platform with on-call, status pages, and AI fix PRs built in.",
    verdictSummary:
      "Replace separate Mimir, Loki, Tempo, and Pyroscope backends and an external status page with one unified, OpenTelemetry-native reliability platform you can self-host or run air-gapped.",
    cardHighlights: [
      "One Platform vs Four Separate Backends",
      "Built-In Status Pages & Live Call Routing",
      "AI Fix PRs, Self-Hosted or Air-Gapped",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "Built-in Synthetics (k6 browser)",
        oneuptimeLabel: "Built-in global, API & Playwright checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "Cloud IRM; live calls in private preview",
        oneuptimeLabel: "Native on-call, live calls & war rooms",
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
        competitorLabel: "4 backends (Loki/Mimir/Tempo/Pyroscope)",
        oneuptimeLabel: "One unified ClickHouse + OTel engine",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "core",
        competitorLabel: "AI Investigations + GitHub/GitLab PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "AGPLv3 stack, complex multi-service ops",
        oneuptimeLabel: "Apache 2.0, single Helm chart & air-gap",
      },
    ],
    competitorLimitations: [
      "Self-hosted Grafana means operating Grafana, Mimir/Prometheus, Loki, Tempo, Pyroscope and Alertmanager, with no maintained on-call tool since OnCall OSS was archived in March 2026.",
      "No native public or private status pages; IRM integrates with Atlassian Statuspage, so teams still run a separate status vendor alongside Grafana.",
      "PromQL, LogQL, TraceQL, and separate datasource configs create cognitive friction when engineers need answers fast during a 3 AM outage.",
      "AGPLv3 licensing across Grafana's core tools creates compliance friction for many enterprises compared to Apache 2.0.",
    ],
    oneuptimeAdvantages: [
      "One cohesive platform and one signed Helm chart deploys everything—monitoring, logs, metrics, traces, profiling, RUM, error tracking, on-call, incidents, status pages, and AI.",
      "Apache 2.0 Community Edition license (permissive, enterprise-friendly, SAML and OIDC SSO included) instead of AGPLv3.",
      "Native unlimited public and private status pages plus live incoming call routing, Slack/Teams incident command, and visual workflows.",
      "OneUptime AI reads correlated traces, logs, metrics, and commits across one unified store, opens reviewed fix pull requests on GitHub, GitLab, Forgejo, or Gitea, and runs on local models when you self-host, air-gapped included.",
    ],
    productDescription:
      "Grafana Cloud packages Grafana dashboards on top of separate telemetry backends (Mimir for metrics, Loki for logs, Tempo for traces, Pyroscope for profiling), with built-in Synthetic Monitoring and Grafana Cloud IRM for on-call and incidents. It is flexible for dashboard crafting, but each backend has its own query language, there are no native status pages, its IRM and AI Assistant depend on Grafana Cloud, and its core projects are licensed under AGPLv3.",
    competitorFocus:
      "Dashboards over separate telemetry backends (Mimir, Loki, Tempo, Pyroscope), with Cloud-only IRM and no native status pages.",
    oneUptimeDescription:
      "OneUptime unifies the entire observability and reliability lifecycle in one open-source platform with an Apache 2.0 Community Edition: native OpenTelemetry logs, metrics, traces, profiling, RUM, error tracking, topology, security events, uptime & synthetic monitoring, on-call with live call routing, incident management, unlimited status pages, and an AI agent that opens fix PRs.",
    oneuptimeFocus:
      "One unified architecture—one Helm chart, one timeline, Apache 2.0 core, built-in status pages, and AI code remediation.",
    description:
      "Grafana Cloud spreads metrics, logs, traces, and profiles across Mimir, Loki, Tempo, and Pyroscope, each with its own query language, and leaves customer status pages to an Atlassian Statuspage integration. OneUptime delivers one unified open-source platform, with an Apache 2.0 Community Edition, combining OpenTelemetry observability, uptime monitoring, on-call with live call routing, unlimited status pages, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Spend engineering time shipping product, not running separate observability backends yourself or switching between PromQL, LogQL, and TraceQL during an outage.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "One Cohesive Engine vs Separate Backends",
        description:
          "Self-hosted Grafana means operating Grafana, Mimir/Prometheus, Loki, Tempo, Pyroscope and Alertmanager, with no maintained on-call tool since OnCall OSS was archived in March 2026. OneUptime runs unified OpenTelemetry storage, on-call, and reliability workflows from one Helm chart.",
        icon: "unified",
      },
      {
        title: "Permissive Apache 2.0 Core vs AGPLv3",
        description:
          "Grafana moved core projects to AGPLv3. OneUptime's Community Edition stays under the permissive Apache 2.0 license—SAML and OIDC single sign-on included—giving legal and platform teams clear peace of mind.",
        icon: "open-source",
      },
      {
        title: "Built-In Unlimited Status Pages & Live Call Routing",
        description:
          "Grafana relies on an Atlassian Statuspage integration and its live call routing is still in private preview. OneUptime includes unlimited monitor-linked public and private status pages plus full on-call schedules and incoming call policies.",
        icon: "status-page",
      },
      {
        title: "AI Investigations & Fix PRs, Even Air-Gapped",
        description:
          "Grafana's Assistant needs a Grafana Cloud stack, and its Investigations are not part of the self-managed Assistant. OneUptime AI correlates live spans, logs, metrics, exceptions, and recent deploys automatically, explains the root cause with cited evidence, and opens a fix PR on GitHub, GitLab, Forgejo, or Gitea, and it runs on local Ollama or vLLM models when you self-host, air-gapped included.",
        icon: "ai",
      },
      {
        title: "Out-of-the-Box Infrastructure Views, Self-Hosted Too",
        description:
          "Grafana Cloud ships prebuilt Kubernetes, cloud, and integration views. OneUptime's curated views for Kubernetes, cloud, databases, queues, VMware, Proxmox, Ceph, and network devices sit in the same platform as your monitors, on-call, incidents, and status pages, whether you use OneUptime Cloud or self-host.",
        icon: "infrastructure",
      },
      {
        title: "Air-Gapped Simplicity With Signed Helm Charts",
        description:
          "Deploy the entire reliability and observability stack behind an air gap with one signed Helm chart, mirrored images, and in-cluster Ollama/vLLM models—zero internet required.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Eliminating Operational Overhead",
        scenario:
          "Platform team maintains self-hosted Grafana + Prometheus + Loki + Tempo + Alertmanager",
        competitorExperience:
          "Engineers must upgrade and scale several independent storage clusters, switch between PromQL, LogQL, and TraceQL to correlate signals, and add separate on-call and status page tools, since OnCall OSS was archived in March 2026.",
        competitorOutcome: "Heavy multi-cluster maintenance burden",
        oneuptimeExperience:
          "One signed OneUptime Helm chart deploys unified ClickHouse-backed OpenTelemetry storage, curated infrastructure screens, uptime monitoring, on-call, incidents, and status pages together.",
        oneuptimeOutcome: "One chart, one upgrade path, zero glue",
      },
      {
        tag: "02 · Faster Outage Diagnosis",
        scenario: "High-severity checkout alert triggers at 2 AM",
        competitorExperience:
          "IRM pages the engineer and Assistant Investigations correlate signals, but customer updates still go through an external status page.",
        competitorOutcome: "Customer updates via an external status page",
        oneuptimeExperience:
          "OneUptime opens the incident with correlated traces, logs, profiling flamegraphs, and failing monitors already linked, runs AI root-cause analysis to draft a fix PR, and updates the status page automatically.",
        oneuptimeOutcome: "Alert, fix PR & status update in one incident",
      },
      {
        tag: "03 · Enterprise Licensing & Air-Gapped Clarity",
        scenario:
          "Legal and security teams review open-source compliance for internal deployment",
        competitorExperience:
          "AGPLv3 terms on Grafana, Loki, Tempo and Mimir raise legal flags, and Grafana's IRM and AI Assistant depend on Grafana Cloud, so neither runs air-gapped.",
        competitorOutcome: "AGPLv3 friction; IRM & AI need Grafana Cloud",
        oneuptimeExperience:
          "OneUptime's Apache 2.0 Community Edition ships SAML/OIDC SSO out of the box, deploys cleanly in air-gapped Kubernetes clusters, and offers clear commercial licensing for Enterprise Edition governance.",
        oneuptimeOutcome: "Clean Apache 2.0 path + air-gap ready",
      },
    ],
    items: [
      {
        name: "Unified Observability & Architecture",
        data: [
          {
            title: "Unified Logs, Metrics, Traces & Profiling",
            description:
              "All telemetry correlated natively in one platform and query workflow",
            productColumn: "4 backends (Loki/Mimir/Tempo/Pyroscope)",
            oneuptimeColumn: "Single unified engine",
          },
          {
            title: "OpenTelemetry & Prometheus Native",
            description: "First-class OTLP and PromQL support out of the box",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Curated Infrastructure, Cloud & Virtualization Views",
            description:
              "Turnkey views for K8s eBPF, AWS/GCP/Azure, DBs, queues, VMware, Proxmox, Ceph",
            productColumn: "Prebuilt K8s, cloud & integration views",
            oneuptimeColumn: "Curated out of the box",
          },
          {
            title: "Error Tracking, RUM, Security Events & Data Observability",
            description:
              "Exceptions, browser monitoring, Sigma SIEM rules, and data lineage",
            productColumn: "Partial / separate tools",
            oneuptimeColumn: "All built in",
          },
        ],
      },
      {
        name: "Reliability, On-Call & Status Pages",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "Uptime, SSL, DNS, and multi-step browser checks natively integrated",
            productColumn: "Built-in Synthetics (k6 browser)",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited custom-domain pages and subscribers updated by monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "On-Call Schedules, Incident Command & Live Call Routing",
            description:
              "Rotations, escalations, Slack/Teams war rooms, and inbound phone routing",
            productColumn: "Cloud IRM; live calls in private preview",
            oneuptimeColumn: "Complete on-call + live calls",
          },
        ],
      },
      {
        name: "AI, Licensing & Self-Hosting",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Diagnoses live telemetry + commits and opens reviewed GitHub/GitLab PRs",
            productColumn: "AI Investigations + GitHub/GitLab PRs",
            oneuptimeColumn: "Telemetry RCA + Fix PRs",
          },
          {
            title: "Open-Source License",
            description: "Enterprise-friendly licensing for core platform",
            productColumn: "AGPLv3",
            oneuptimeColumn: "Apache 2.0 Community Edition",
          },
          {
            title: "Single-Chart Self-Hosted & Air-Gapped Ops",
            description:
              "Deploy full stack with one signed Helm chart and local AI support",
            productColumn: "Multi-stack operational burden",
            oneuptimeColumn: "One signed Helm chart + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Keep your existing OpenTelemetry collectors, Prometheus, and Loki clients—add OneUptime as an OTLP, Prometheus remote write, or Loki push destination.",
      "Replace multiple self-hosted clusters (Loki, Mimir, Tempo, Pyroscope, Alertmanager) with one cohesive Kubernetes Helm chart.",
      "Paste Grafana dashboard JSON models and Grafana or Prometheus alert rules into OneUptime's importer: PromQL is kept as written, and the preview shows what each panel and rule becomes before anything is created.",
      "Import Grafana OnCall or Grafana Cloud IRM users, teams, schedules, and escalation chains with OneUptime's importer, which never writes to OnCall.",
      "Retire external status page vendors and fragile webhook bridges with built-in monitor-linked status pages.",
      "Move off AGPLv3 onto the permissive Apache 2.0 Community Edition with SAML and OIDC SSO included.",
      "Connect GitHub or GitLab so OneUptime AI turns telemetry anomalies straight into reviewed fix pull requests.",
    ],
    faq: [
      {
        question:
          "How does OneUptime compare to Grafana Cloud and the LGTM stack?",
        answer:
          "Grafana Cloud spans separate backends (Mimir, Loki, Tempo, Pyroscope) with separate query languages, and has no native status pages; its IRM and AI Assistant also depend on Grafana Cloud. OneUptime unifies OpenTelemetry logs, metrics, traces, profiling, RUM, error tracking, uptime monitoring, on-call with live call routing, incident management, unlimited status pages, and AI fix PRs in one open-source platform, with an Apache 2.0 Community Edition you can self-host or run air-gapped.",
      },
      {
        question:
          "Why is OneUptime's Apache 2.0 license an advantage over Grafana's AGPLv3?",
        answer:
          "Many enterprise legal teams restrict or prohibit AGPLv3 deployments. OneUptime's Community Edition is permissively licensed under Apache 2.0 (including SAML and OIDC single sign-on), while Enterprise Edition modules in ee/ (SCIM, audit logs, team compliance, custom roles, IP allowlists, instance health dashboards) are clearly separated under a commercial license.",
      },
      {
        question:
          "Can we still use Prometheus and OpenTelemetry with OneUptime?",
        answer:
          "Yes. OneUptime is OpenTelemetry-native and Prometheus-compatible—keep your existing OTel SDKs, collectors, and Prometheus metrics pipelines while simplifying your backend to one platform.",
      },
      {
        question: "Does OneUptime replace Grafana's custom dashboards?",
        answer:
          "Yes. OneUptime includes both curated, ready-to-use views across 30+ observability and infrastructure products AND flexible custom Dashboards where you can combine metrics, logs, traces, monitors, and SLOs on one canvas. You can also paste a Grafana dashboard's JSON model into the importer, which keeps its PromQL as written and previews what each panel becomes.",
      },
      {
        question:
          "How much simpler is self-hosting OneUptime than the Grafana LGTM stack?",
        answer:
          "Self-hosted Grafana means operating Grafana, Mimir/Prometheus, Loki, Tempo, Pyroscope and Alertmanager, with no maintained on-call tool since OnCall OSS was archived in March 2026. OneUptime deploys the entire observability and incident platform, on-call and status pages included, through one signed Kubernetes Helm chart or Docker Compose—and supports true air-gapped operation out of the box.",
      },
      {
        question: "Does OneUptime work alongside Grafana during migration?",
        answer:
          "Yes. Point your OpenTelemetry collectors at both Grafana and OneUptime, add OneUptime as a Prometheus remote write and Loki push target, import your Grafana dashboards, alert rules, and OnCall schedules and escalation chains, validate them team by team, and decommission Grafana's separate backends cleanly.",
      },
    ],
  },

  dynatrace: {
    productName: "Dynatrace",
    logo: ProviderLogo.Dynatrace,
    group: "observability",
    competitorArchetype: "Heavy Proprietary Enterprise APM",
    heroHeadline:
      "Beyond Dynatrace. OpenTelemetry freedom, AI code fixes, and full incident command.",
    tagline:
      "Dynatrace accepts OTLP alongside OneAgent, but its platform is closed source and leaves on-call scheduling and customer status pages outside the box. OneUptime unifies modern OpenTelemetry observability, incident response, status pages, and AI fix PRs.",
    verdictSummary:
      "Trade a closed, proprietary platform for OpenTelemetry-native observability, built-in on-call, unlimited status pages, AI fix PRs, and open-source transparency.",
    cardHighlights: [
      "OpenTelemetry-Native & Open Source",
      "Built-In On-Call & Unlimited Status Pages",
      "AI Fix PRs & Air-Gapped Apache 2.0 Core",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "core",
        competitorLabel: "Proprietary OneAgent & synthetics",
        oneuptimeLabel: "Global, synthetic & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "No on-call; pages via PagerDuty etc.",
        oneuptimeLabel: "Full on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces, Profiling & RUM",
        competitorStatus: "core",
        competitorLabel: "Closed Grail / DQL ecosystem",
        oneuptimeLabel: "OpenTelemetry-native unified stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI agents; fix PRs via partner agents",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "Closed proprietary Managed option",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Even with native OTLP ingest, Grail storage, DQL queries, and OneAgent rollouts keep dashboards and alerts tied to Dynatrace's proprietary platform.",
      "No native on-call rotations, live call routing, or customer status pages.",
      "Dynatrace's agents run only in its proprietary platform, and code fixes depend on partner agents such as Copilot or Kiro; Dynatrace documents no bring-your-own or local LLM option.",
      "Closed-source black box with heavy enterprise onboarding and steep learning curves for everyday developers.",
    ],
    oneuptimeAdvantages: [
      "100% OpenTelemetry-native architecture eliminates proprietary kernel/runtime lock-in while delivering traces, logs, metrics, profiling, RUM, topology, SIEM signals, and full infrastructure observability.",
      "Complete incident lifecycle included: on-call rotations, live call routing, Slack/Teams war rooms, automated runbooks, postmortems, and unlimited public/private status pages.",
      "OneUptime AI pairs live telemetry root-cause analysis with fix PRs it opens itself on GitHub, GitLab, Forgejo, or Gitea, read-only secret redaction, BYO LLM, or air-gapped in-cluster models.",
      "Transparent open-source Apache 2.0 Community Edition with signed Kubernetes Helm charts, air-gapped deployment, and Enterprise Edition governance.",
    ],
    productDescription:
      "Dynatrace is an enterprise observability platform built around its proprietary OneAgent, Grail data lakehouse, DQL, and Davis AI, now with Dynatrace Intelligence agents and native OTLP ingest. It is deep in enterprise instrumentation, but it relies on external vendors such as PagerDuty for on-call scheduling, has no native status pages, and keeps its source code closed.",
    competitorFocus:
      "Closed-source enterprise APM built on OneAgent, Grail, and DQL, without native on-call or status pages.",
    oneUptimeDescription:
      "OneUptime delivers enterprise-grade OpenTelemetry observability across applications, Kubernetes, cloud, VMware, Proxmox, Ceph, OpenStack, databases, queues, and networks—unified natively with uptime monitoring, on-call scheduling, incident management, unlimited status pages, and an AI agent that opens fix PRs.",
    oneuptimeFocus:
      "Open-standards observability, full incident response, AI code fixes, and air-gapped enterprise sovereignty.",
    description:
      "Dynatrace pairs OneAgent and native OTLP ingest with a closed, proprietary platform, while leaving on-call scheduling and customer status pages to other vendors. OneUptime delivers OpenTelemetry-native full-stack observability, deep hybrid infrastructure coverage, built-in on-call and incident response, unlimited status pages, and AI root-cause fix pull requests—open source, self-hostable, and air-gap ready.",
    descriptionLine2:
      "Move from closed-box enterprise APM to a fast, transparent, developer-loved platform built on open standards.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "OpenTelemetry Standards Over Proprietary DQL",
        description:
          "Dynatrace ingests OTLP natively, but its dashboards and alerts live in Grail and DQL. Instrument once with OpenTelemetry and Prometheus and keep every service portable, without a proprietary query language.",
        icon: "observability",
      },
      {
        title: "From Root Cause Straight to a Reviewed Pull Request",
        description:
          "Dynatrace's AI agents run only in its proprietary platform, and code fixes depend on partner agents such as GitHub Copilot or Kiro. OneUptime AI cites the exact spans, logs, and commit, then opens the fix pull request itself on GitHub, GitLab, Forgejo, or Gitea, using hosted models or your own, including local Ollama or vLLM.",
        icon: "ai",
      },
      {
        title: "Native On-Call, Incident Command & Status Pages",
        description:
          "Eliminate separate PagerDuty and Statuspage deployments. OneUptime unites monitoring, telemetry, on-call rotations, live call routing, war rooms, runbooks, and unlimited status pages.",
        icon: "unified",
      },
      {
        title: "Full Hybrid & On-Premise Infrastructure Depth",
        description:
          "Observe Kubernetes with eBPF, AWS/GCP/Azure, VMware vCenter/ESXi, Proxmox, OpenStack, Ceph, databases, queues, hosts, IoT fleets, and network devices in one workspace.",
        icon: "infrastructure",
      },
      {
        title: "Open Source & Air-Gapped With Full Auditability",
        description:
          "Every line of OneUptime is public on GitHub. Deploy on ISO 27001 / CSA STAR Level 2 certified Cloud, self-hosted Kubernetes, or completely air-gapped enclaves with signed Helm charts.",
        icon: "air-gapped",
      },
      {
        title: "Built for Developers as Well as Enterprise Ops",
        description:
          "Fast, intuitive workflows, an MCP server built into every OneUptime instance (self-hosted included) for Claude and Cursor, and clean visual automation let developers get started in minutes.",
        icon: "automation",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Faster Developer Resolution",
        scenario:
          "Microservice update triggers downstream latency across Kubernetes services",
        competitorExperience:
          "Dynatrace raises a Davis problem and its AI agents suggest a cause, then PagerDuty or ServiceNow takes over paging. Code fixes depend on a partner agent such as GitHub Copilot, and status updates live in a separate tool.",
        competitorOutcome: "Paging, fixes & status updates in other tools",
        oneuptimeExperience:
          "OneUptime maps the live eBPF and OpenTelemetry topology bottleneck, pages the owning team in Slack/Teams, runs OneUptime AI to draft the exact fix PR, and updates internal and external status pages.",
        oneuptimeOutcome: "Live topology, AI fix PR & status sync in one flow",
      },
      {
        tag: "02 · Hybrid Cloud + Virtualization Estate",
        scenario:
          "Enterprise operates AWS Kubernetes clusters alongside on-prem VMware and bare-metal databases",
        competitorExperience:
          "Rolling out and licensing OneAgent across mixed cloud and on-prem hypervisors keeps the estate tied to Dynatrace's proprietary platform, even with OTLP ingest available.",
        competitorOutcome: "Proprietary agent rollout & platform lock-in",
        oneuptimeExperience:
          "OneUptime natively monitors AWS/GCP/Azure, Kubernetes, VMware vCenter/ESXi, Proxmox, OpenStack, Ceph, databases, hosts, and switches using open standards from one dashboard.",
        oneuptimeOutcome: "Unified hybrid visibility without lock-in",
      },
      {
        tag: "03 · Air-Gapped & Classified Networks",
        scenario:
          "Defense or critical-infrastructure team needs full observability with zero internet",
        competitorExperience:
          "Dynatrace Managed documents an offline mode, but the platform is closed source and Dynatrace documents no bring-your-own or local LLM option for isolated enclaves.",
        competitorOutcome: "Closed source & no documented local LLM",
        oneuptimeExperience:
          "Inspect OneUptime's public source code, verify cosign-signed images and signed Helm charts, and run the entire observability, incident, and local-LLM stack behind your air gap.",
        oneuptimeOutcome: "Verified supply chain & sovereign local AI",
      },
    ],
    items: [
      {
        name: "Observability, APM & Open Standards",
        data: [
          {
            title: "OpenTelemetry-Native Logs, Metrics & Traces",
            description:
              "Vendor-neutral OTLP ingestion with automatic span-to-log correlation",
            productColumn: "OneAgent + native OTLP ingest",
            oneuptimeColumn: "100% OpenTelemetry-native",
          },
          {
            title: "Error Tracking, Continuous Profiling & RUM",
            description:
              "Grouped exceptions, CPU/memory flamegraphs, and real user monitoring",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Service Topology & eBPF Kubernetes Maps",
            description:
              "Live service request paths, latency, error rates, and cluster visibility",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title:
              "Hybrid Infra (Cloud, VMware, Proxmox, Ceph, OpenStack, Network)",
            description:
              "Unified coverage from public cloud and serverless to hypervisors and switches",
            productColumn: "Enterprise agents",
            oneuptimeColumn: "Full hybrid + bare-metal built in",
          },
        ],
      },
      {
        name: "Incident Response, On-Call & Status Pages",
        data: [
          {
            title: "On-Call Rotations, Escalations & Live Call Routing",
            description:
              "Multi-layer schedules, voice/SMS/push paging, and inbound hotlines",
            productColumn: "Requires external tool",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Slack/Teams Incident Command & Postmortems",
            description:
              "Complete war rooms, executable runbooks, and structured retrospectives",
            productColumn: "Davis problems + ITSM integrations",
            oneuptimeColumn: "Complete incident platform",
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
        name: "AI, Transparency & Sovereignty",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Correlates telemetry + commits and opens reviewed GitHub/GitLab fix PRs",
            productColumn: "AI agents; fix PRs via partner agents",
            oneuptimeColumn: "Telemetry RCA + Auto Fix PRs",
          },
          {
            title: "Bring Your Own or Local In-Cluster LLM + MCP",
            description:
              "Run local Ollama/vLLM models and expose live telemetry via MCP",
            productColumn: "Hosted AI + GA remote MCP server",
            oneuptimeColumn: "BYO LLM, Local AI & MCP",
          },
          {
            title: "Open-Source Auditable Codebase (Apache 2.0 Core)",
            description:
              "Public GitHub repository with SAML/OIDC SSO in Community Edition",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Air-Gapped Kubernetes Deployment",
            description:
              "Signed Helm chart, cosign verification, zero outbound connectivity",
            productColumn: "Managed offline mode (closed source)",
            oneuptimeColumn: "Standard signed Helm chart",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Adopt standard OpenTelemetry collectors alongside Dynatrace to stream traces, logs, and metrics into OneUptime while Dynatrace keeps running.",
      "Consolidate PagerDuty, Atlassian Statuspage, and separate uptime checkers into the same platform.",
      "Replace heavy proprietary OneAgent rollouts gradually with lightweight OpenTelemetry instrumentation.",
      "Connect GitHub or GitLab so OneUptime AI turns alerts directly into cited root-cause reports and fix PRs.",
      "Deploy on OneUptime Cloud or inside your own Kubernetes or air-gapped cluster with full enterprise governance.",
      "Empower developers immediately with intuitive UX and built-in MCP server integration for AI coding assistants.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Dynatrace?",
        answer:
          "Dynatrace is a closed-source enterprise APM built around proprietary OneAgent instrumentation, Grail, and DQL, with native OTLP ingest, while relying on external tools for on-call scheduling and customer status pages. OneUptime delivers OpenTelemetry-native logs, metrics, traces, profiling, RUM, topology, and deep hybrid infrastructure observability—unified with uptime monitoring, on-call rotations, live call routing, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question: "How does OneUptime AI compare to Dynatrace Davis AI?",
        answer:
          "Dynatrace pairs Davis problem detection with Dynatrace Intelligence SRE, Developer, and Security agents, but they run only in Dynatrace's proprietary platform, and code fixes depend on partner coding agents such as GitHub Copilot or Kiro, in integrations built around vulnerability findings. OneUptime AI inspects the OpenTelemetry traces, logs, metrics, exceptions, and recent code commits that OneUptime stores, explains the root cause in plain English with citations, and opens a fix pull request itself on GitHub, GitLab, Forgejo, or Gitea—while letting you bring your own LLM or run a local model such as Ollama or vLLM inside your cluster.",
      },
      {
        question:
          "Does OneUptime support hybrid on-premise infrastructure like VMware and network devices?",
        answer:
          "Yes. Alongside Kubernetes (eBPF), Docker, Podman, AWS, GCP, and Azure, OneUptime natively monitors VMware vCenter/ESXi, Proxmox, OpenStack, Ceph storage clusters, databases, queues, Linux/macOS/Windows hosts, IoT fleets, and network switches, routers, and firewalls.",
      },
      {
        question:
          "Can OneUptime run in air-gapped defense or financial environments?",
        answer:
          "Yes. OneUptime ships a signed Kubernetes Helm chart with cosign-verified images and runs with zero outbound internet connectivity, internal identity/mail integration, and local in-cluster LLM support.",
      },
      {
        question:
          "What enterprise compliance and governance controls does OneUptime provide?",
        answer:
          "OneUptime Cloud is ISO/IEC 27001, 27017, 27018, 9001 and CSA STAR Level 2 certified, SOC 2 Type II and PCI DSS attested, and supports GDPR DPA and HIPAA BAA. SAML and OIDC single sign-on are included in the Apache 2.0 Community Edition, and Enterprise Edition adds SCIM, audit logs, team compliance, custom roles, IP allowlists, and instance health dashboards.",
      },
      {
        question: "Can we migrate incrementally off Dynatrace?",
        answer:
          "Yes. Start exporting OpenTelemetry telemetry to OneUptime alongside Dynatrace, validate dashboards, topology maps, alerts, and incident workflows service by service, and retire proprietary OneAgent dependencies on your schedule.",
      },
    ],
  },

  splunk: {
    productName: "Splunk",
    logo: ProviderLogo.Splunk,
    group: "observability",
    competitorArchetype: "Log Analytics & Acquired Observability Suite",
    heroHeadline:
      "Beyond Splunk. One modern open-source platform instead of stitched-together acquisitions.",
    tagline:
      "Splunk spans SPL log indexing, acquired SignalFx observability, and VictorOps on-call across separate products. OneUptime unifies OpenTelemetry logs, metrics, traces, SIEM signals, on-call, status pages, and AI fix PRs in one modern engine.",
    verdictSummary:
      "Replace separate Splunk products and SPL overhead with one fast, OpenTelemetry-native platform built from the ground up.",
    cardHighlights: [
      "Unified ClickHouse Engine vs Stitched Acquisitions",
      "Logs, Traces, SIEM & On-Call in One Place",
      "AI Fix PRs, Status Pages & Air-Gap Ready",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Separate acquired modules",
        oneuptimeLabel: "Built-in global, API & Playwright checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "Separate Splunk On-Call (VictorOps)",
        oneuptimeLabel: "Native on-call, live calls & war rooms",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Unlimited monitor-linked pages",
      },
      {
        pillar: "Logs, Metrics, Traces & SIEM Signals",
        competitorStatus: "core",
        competitorLabel: "Split across Splunk Cloud & O11y Cloud",
        oneuptimeLabel: "One unified OTel + ClickHouse platform",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI SRE RCA (GA); PR agent in alpha",
        oneuptimeLabel: "Auto telemetry RCA + fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "Closed proprietary Enterprise",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Fragmented across acquired platforms—Splunk Enterprise/Cloud (logs/SIEM), Splunk Observability Cloud (SignalFx/Omnition), and Splunk On-Call (VictorOps)—with separate UIs, schemas, and query languages.",
      "Steep SPL query complexity and an indexer-based architecture slow down cloud-native engineering teams.",
      "No built-in public or private status pages to keep customers and internal stakeholders updated during incidents.",
      "Closed-source core platforms; PR-opening AI remediation is only in alpha.",
    ],
    oneuptimeAdvantages: [
      "Built as one unified codebase from day one on modern ClickHouse + OpenTelemetry architecture—logs, metrics, traces, profiling, RUM, error tracking, and security events share one data model.",
      "Native on-call rotations, live call routing, incident command, runbooks, and unlimited public/private status pages sit directly on top of your telemetry.",
      "OneUptime AI investigates live logs, traces, metrics, and deploys automatically and opens reviewed fix pull requests on GitHub, GitLab, Forgejo, or Gitea.",
      "Apache 2.0 open-source core deployable on Cloud, self-hosted Kubernetes/Docker, or completely air-gapped networks with signed Helm charts and local LLMs.",
    ],
    productDescription:
      "Splunk grew from log indexing and SIEM into a patchwork of acquired products—Splunk Cloud, Splunk Observability Cloud (SignalFx), and Splunk On-Call (VictorOps)—and now adds an AI SRE that groups alerts into incidents and suggests remediation plans. Teams often struggle with disconnected consoles, proprietary SPL lock-in, missing status pages, and heavy operational overhead.",
    competitorFocus:
      "Proprietary log/SIEM platform paired with separately acquired observability and on-call products.",
    oneUptimeDescription:
      "OneUptime is a single, modern, open-source platform engineered from the ground up on OpenTelemetry and ClickHouse—unifying high-volume logs, metrics, distributed traces, profiling, RUM, security events with Sigma detections, global monitoring, on-call, unlimited status pages, and AI root-cause fix PRs.",
    oneuptimeFocus:
      "One modern open-source engine unifying logs, APM, security signals, on-call, status pages, and AI remediation.",
    description:
      "Splunk splits logs, observability, and on-call across separate acquired products with proprietary SPL lock-in and no status pages. OneUptime delivers one unified, OpenTelemetry-native platform combining fast ClickHouse-backed logs, metrics, traces, security events, uptime monitoring, on-call with live call routing, unlimited status pages, and AI fix pull requests.",
    descriptionLine2:
      "Move from separate log, APM, and on-call products to one cohesive, open-source reliability and observability stack.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "One Cohesive Platform vs Stitched Acquisitions",
        description:
          "No jumping between Splunk Cloud, Splunk Observability Cloud, and Splunk On-Call. Every log line, trace span, metric, alert, incident, and status update lives in one unified workspace.",
        icon: "unified",
      },
      {
        title: "Modern ClickHouse + OpenTelemetry Architecture",
        description:
          "Built for cloud-native scale with OpenTelemetry OTLP ingestion and horizontal ClickHouse storage—fast log search and tailing without proprietary forwarders or SPL lock-in.",
        icon: "observability",
      },
      {
        title: "Built-In Security Events & Sigma Detections",
        description:
          "Ingest security signals from cloud, hosts, and Kubernetes alongside your application logs and evaluate scheduled Sigma detection rules—without maintaining a separate silo.",
        icon: "security",
      },
      {
        title: "AI That Diagnoses Outages and Opens Fix PRs",
        description:
          "Splunk's AI SRE suggests causes and remediation plans, but its PR-opening agent is still in alpha. OneUptime AI reads correlated logs, traces, metrics, and commits automatically when incidents open, cites the exact evidence, and opens a reviewed fix PR on GitHub, GitLab, Forgejo, or Gitea.",
        icon: "ai",
      },
      {
        title: "Native On-Call, Live Call Routing & Status Pages",
        description:
          "Replace Splunk On-Call and external status tools simultaneously with built-in schedules, escalations, live call policies, Slack/Teams war rooms, and unlimited status pages.",
        icon: "status-page",
      },
      {
        title: "Open Source, Self-Hostable & Air-Gap Ready",
        description:
          "Audit the Apache 2.0 Community Edition on GitHub and deploy via Docker Compose or our signed Kubernetes Helm chart—including completely air-gapped networks with local AI.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Correlated Log-to-Trace Investigation",
        scenario:
          "Elevated 500 errors hit production checkout across multiple services",
        competitorExperience:
          "Splunk On-Call wakes the responder, who runs complex SPL queries in Splunk Enterprise for logs, jumps to Splunk Observability Cloud for traces, and manually posts status updates elsewhere.",
        competitorOutcome: "Split across 3 separate UIs & query worlds",
        oneuptimeExperience:
          "OneUptime pages on-call with the failing trace waterfall and exact error logs side by side, runs OneUptime AI to pinpoint the regression and open a fix PR, and updates customers automatically.",
        oneuptimeOutcome: "Unified log, trace, AI fix & status workflow",
      },
      {
        tag: "02 · Security & Reliability Together",
        scenario:
          "Suspicious auth anomalies coincide with degraded API performance",
        competitorExperience:
          "Security teams stay inside Splunk SIEM while SREs work inside Observability Cloud and VictorOps, delaying cross-team triage.",
        competitorOutcome: "Siloed security and reliability teams",
        oneuptimeExperience:
          "Security Events (with scheduled Sigma detections) share the same platform, timelines, workflows, and on-call policies as application logs, traces, and infrastructure metrics.",
        oneuptimeOutcome: "Shared operational truth across SRE & SecOps",
      },
      {
        tag: "03 · Air-Gapped & Self-Hosted Scale",
        scenario:
          "Enterprise requires high-volume telemetry inside an isolated Kubernetes environment",
        competitorExperience:
          "Managing Splunk indexer clusters and forwarders on-prem requires specialized admins and closed proprietary binaries.",
        competitorOutcome: "Heavy indexer cluster maintenance",
        oneuptimeExperience:
          "Deploy OneUptime via one signed Kubernetes Helm chart backed by horizontally scalable ClickHouse sharding, OpenTelemetry collectors, and air-gapped local AI models.",
        oneuptimeOutcome: "Modern cloud-native scale on your own terms",
      },
    ],
    items: [
      {
        name: "Logs, Observability & Security Signals",
        data: [
          {
            title: "Unified OpenTelemetry Logs, Metrics & Traces",
            description:
              "One data model and UI for high-volume logs, metrics, and distributed traces",
            productColumn: "Split across Splunk Cloud & O11y Cloud",
            oneuptimeColumn: "Single unified platform",
          },
          {
            title: "Error Tracking, Profiling, RUM & Topology",
            description:
              "Grouped exceptions, flamegraphs, browser monitoring, and live service maps",
            productColumn: "Separate modules",
            oneuptimeColumn: "All built in",
          },
          {
            title: "Security Events & Sigma Detections",
            description:
              "Security log pipelines with scheduled Sigma detection rules",
            productColumn: "Separate Enterprise Security",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Open Standards Ingestion",
            description:
              "Standard OpenTelemetry collectors instead of proprietary forwarders",
            productColumn: "Universal Forwarder + OTel",
            oneuptimeColumn: "100% OpenTelemetry-native",
          },
        ],
      },
      {
        name: "Monitoring, On-Call & Status Pages",
        data: [
          {
            title: "Uptime, API & Synthetic Monitoring",
            description:
              "Global and private checks for websites, APIs, certs, and Playwright flows",
            productColumn: "Separate Synthetic module",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "On-Call Scheduling, Escalations & Live Calls",
            description:
              "Rotations, voice/SMS/push, Slack/Teams war rooms, and live call routing",
            productColumn: "Separate Splunk On-Call",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Public & Private Status Pages",
            description:
              "Unlimited branded pages & subscribers linked to live monitors",
            productColumn: "",
            oneuptimeColumn: "Unlimited built-in",
          },
        ],
      },
      {
        name: "AI & Open-Source Sovereignty",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Diagnoses live telemetry + commits and opens reviewed GitHub/GitLab PRs",
            productColumn: "AI SRE RCA (GA); PR agent in alpha",
            oneuptimeColumn: "Telemetry RCA + Auto Fix PRs",
          },
          {
            title: "Open Source (Apache 2.0 Core)",
            description:
              "Auditable codebase on GitHub with SAML & OIDC SSO in Community Edition",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted Kubernetes & Air-Gapped",
            description:
              "ClickHouse-backed signed Helm chart with zero outbound calls & local LLM",
            productColumn: "Closed proprietary Enterprise",
            oneuptimeColumn: "Open-source Helm + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Route OpenTelemetry collectors directly into OneUptime alongside Splunk to validate log search, traces, and alerts in parallel.",
      "Point Splunk HTTP Event Collector clients at OneUptime with your ingestion key as the HEC token, then replace Universal Forwarders with lightweight OpenTelemetry collectors at your own pace.",
      "Import Splunk On-Call users, teams, rotations, and escalation policies with OneUptime's importer and a read-only API key, then consolidate Splunk Cloud, Splunk Observability Cloud, and external status pages into one platform.",
      "Bring scheduled Sigma detection rules and security signal pipelines into OneUptime Security Events.",
      "Turn on OneUptime AI and the built-in MCP server, so engineers investigate incidents and review fix PRs next to the evidence.",
      "Run managed on OneUptime Cloud or self-host on Kubernetes with ClickHouse horizontal scaling and air-gap readiness.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Splunk?",
        answer:
          "Splunk splits log indexing, APM/observability, and on-call across separate acquired products with proprietary SPL lock-in and no status pages. OneUptime unifies OpenTelemetry logs, metrics, traces, profiling, RUM, security events, uptime monitoring, on-call with live call routing, unlimited status pages, and AI root-cause fix PRs inside one modern open-source platform.",
      },
      {
        question:
          "Can OneUptime handle high-volume log management like Splunk?",
        answer:
          "Yes. OneUptime stores telemetry in horizontally scalable ClickHouse with sharding, replication, and a dedicated writer tier, supporting structured OpenTelemetry log ingestion, fast full-text and attribute search, live tailing, drop filters, and log-based monitors.",
      },
      {
        question:
          "Does OneUptime cover security signals alongside observability?",
        answer:
          "Yes. OneUptime Security Events ingests security telemetry from cloud providers, hosts, and Kubernetes and evaluates scheduled Sigma detection rules—connecting security findings straight into your incident workflows and on-call policies.",
      },
      {
        question: "Can OneUptime replace Splunk On-Call (VictorOps) too?",
        answer:
          "Yes. OneUptime includes complete on-call rotations, follow-the-sun schedules, multi-level escalations, voice/SMS/push alerts, live incoming call routing, Slack/Teams war rooms, and postmortems natively. Its importer brings your Splunk On-Call users, teams, rotations, and escalation policies over with a read-only API key, and changes nothing in Splunk On-Call.",
      },
      {
        question:
          "Can we self-host OneUptime in an air-gapped environment like Splunk Enterprise?",
        answer:
          "Yes. OneUptime deploys on Kubernetes via our signed Helm chart (or Docker Compose) and runs completely air-gapped with mirrored container images, internal identity/mail, and local in-cluster AI models.",
      },
      {
        question: "How do teams migrate from Splunk without losing visibility?",
        answer:
          "Dual-route logs and OpenTelemetry pipelines to both Splunk and OneUptime (a HEC client only needs OneUptime's URL and an ingestion key as its token), import your Splunk On-Call rotations and escalation policies, migrate dashboards and monitors incrementally, then retire Splunk forwarders and separate Splunk modules cleanly.",
      },
    ],
  },

  appdynamics: {
    productName: "AppDynamics",
    logo: undefined,
    group: "observability",
    competitorArchetype: "Proprietary Enterprise APM",
    heroHeadline:
      "Beyond AppDynamics. Modern OpenTelemetry observability, incidents, and AI fixes.",
    tagline:
      "AppDynamics centers on proprietary agents and business-transaction APM, with OpenTelemetry limited to trace ingest and on-call left to other tools. OneUptime delivers cloud-native OpenTelemetry observability, full infrastructure coverage, on-call, status pages, and AI fix PRs in one open-source platform.",
    verdictSummary:
      "Move from proprietary APM agents to an open-source, OpenTelemetry-native observability and incident platform built for today's cloud and hybrid stacks.",
    cardHighlights: [
      "Cloud-Native OpenTelemetry Architecture",
      "Unified Logs, Traces, Profiling & Infra",
      "Built-In On-Call, Status Pages & AI PRs",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Heavy enterprise synthetics",
        oneuptimeLabel: "Fast global, API & Playwright checks",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "No on-call; pages via PagerDuty etc.",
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
        competitorStatus: "partial",
        competitorLabel: "Proprietary APM; OTel trace ingest only",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI anomaly RCA summaries, no fix PRs",
        oneuptimeLabel: "Telemetry + code RCA & fix PRs",
      },
      {
        pillar: "Open Source, Self-Host & Air-Gap",
        competitorStatus: "partial",
        competitorLabel: "Closed Cisco proprietary on-prem",
        oneuptimeLabel: "Apache 2.0, signed Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Proprietary agents and a closed-source on-prem Virtual Appliance, with OpenTelemetry support limited to trace ingest.",
      "Logs, infrastructure, and modern cloud-native workflows feel bolted on rather than unified around OpenTelemetry.",
      "No built-in on-call rotations, live call routing, or public/private status pages; alerts route to PagerDuty, ServiceNow, Jira, or Splunk ITSI instead.",
      "Closed proprietary Cisco ecosystem with zero open-source transparency and no AI agent opening reviewed code fixes.",
    ],
    oneuptimeAdvantages: [
      "Modern OpenTelemetry-native platform unifying logs, metrics, distributed traces, error tracking, continuous profiling, RUM, and live service topology.",
      "Covers both cloud-native (Kubernetes eBPF, serverless, AWS/GCP/Azure, Docker, Podman) and enterprise on-prem (VMware, Proxmox, OpenStack, Ceph, databases, networks).",
      "Built-in on-call scheduling, live call routing, incident command, automated runbooks, unlimited status pages, and OneUptime AI fix PRs.",
      "Apache 2.0 open-source core deployable on Cloud, self-hosted Kubernetes/Docker, or completely air-gapped enclaves.",
    ],
    productDescription:
      "Splunk AppDynamics (Cisco) is an enterprise APM suite known for business-transaction tracing in traditional Java/.NET monoliths, now with AI summaries and suspected root causes for health-rule violations. Modern engineering organizations adopting microservices, Kubernetes, and OpenTelemetry often find its proprietary agents heavy, its OpenTelemetry support limited to trace ingest, and its lack of status pages and on-call tools limiting.",
    competitorFocus:
      "Closed-source enterprise APM centered on proprietary agents, with OpenTelemetry trace ingest but no native on-call or status pages.",
    oneUptimeDescription:
      "OneUptime offers one sleek, open-source, OpenTelemetry-native platform spanning application traces, logs, metrics, profiling, RUM, hybrid infrastructure, uptime monitoring, on-call rotations, unlimited status pages, and AI root-cause fix pull requests.",
    oneuptimeFocus:
      "Modern OpenTelemetry APM, hybrid infrastructure, incident management, status pages, and AI code remediation in one platform.",
    description:
      "AppDynamics ties teams to proprietary APM agents, with OpenTelemetry limited to trace ingest, while omitting on-call scheduling and status pages. OneUptime delivers modern OpenTelemetry logs, metrics, traces, profiling, RUM, cloud and on-prem infrastructure observability, built-in on-call and status pages, and AI fix pull requests—open source, self-hostable, and air-gap ready.",
    descriptionLine2:
      "Modernize your observability stack onto OpenTelemetry and unify APM with incident response in one fast platform.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Built for OpenTelemetry & Cloud-Native Scale",
        description:
          "Replace heavy proprietary Java/.NET agents with lightweight OpenTelemetry SDKs and eBPF Kubernetes visibility—keeping every service portable across languages and clouds.",
        icon: "observability",
      },
      {
        title: "Unified APM, Logs, Metrics, Profiling & RUM",
        description:
          "Jump straight from a slow distributed trace to its exact log lines, CPU/memory flamegraph, database query bottleneck, and browser RUM session in one timeline.",
        icon: "unified",
      },
      {
        title: "Built-In On-Call, Incident Command & Status Pages",
        description:
          "Stop wiring AppDynamics webhooks into PagerDuty and Statuspage. OneUptime delivers full on-call schedules, live call routing, Slack/Teams war rooms, and unlimited status pages natively.",
        icon: "on-call",
      },
      {
        title: "OneUptime AI Pinpoints Root Cause and Opens Fix PRs",
        description:
          "AppDynamics adds AI summaries and suspected root causes to health-rule violations, but opens no fix pull requests. OneUptime AI analyzes live traces, logs, metrics, and recent deploys automatically and opens a reviewed fix pull request on GitHub, GitLab, Forgejo, or Gitea.",
        icon: "ai",
      },
      {
        title: "Full Hybrid Cloud & On-Premise Infrastructure",
        description:
          "Monitor Kubernetes, AWS/GCP/Azure, serverless, databases, queues, VMware vCenter/ESXi, Proxmox, OpenStack, Ceph, hosts, and network devices in one place.",
        icon: "infrastructure",
      },
      {
        title: "Open Source, Signed Helm Chart & Air-Gapped Ready",
        description:
          "Audit the Apache 2.0 Community Edition on GitHub and deploy it on Kubernetes or behind an air gap, with source you can inspect instead of a closed-source appliance.",
        icon: "air-gapped",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Modernizing Legacy Java & Microservices",
        scenario:
          "Enterprise migrates core services from monoliths to Kubernetes microservices",
        competitorExperience:
          "AppDynamics instruments services with its own proprietary agents and ingests only OpenTelemetry traces, while on-call and customer status updates stay in separate tools.",
        competitorOutcome: "Proprietary agents slow OpenTelemetry adoption",
        oneuptimeExperience:
          "Both legacy JVM/.NET apps and new Go/Node/Python microservices emit standard OpenTelemetry signals into OneUptime, sharing live service topology, traces, logs, and AI root cause.",
        oneuptimeOutcome: "Seamless bridge from legacy to cloud-native",
      },
      {
        tag: "02 · Closing the Alert-to-Fix Loop",
        scenario:
          "Critical API transaction slows down during peak order volume",
        competitorExperience:
          "AppDynamics flags the violation with AI-suggested causes and alerts an external pager, while fixes and customer updates happen elsewhere.",
        competitorOutcome: "Slow handoffs from detection to fix",
        oneuptimeExperience:
          "OneUptime detects the slow trace, opens the incident in Slack/Teams with correlated logs and flamegraphs, updates the status page, and OneUptime AI drafts the fix PR.",
        oneuptimeOutcome: "Minutes to root cause and reviewed fix",
      },
      {
        tag: "03 · Air-Gapped On-Premise Control",
        scenario:
          "Regulated enterprise runs self-hosted APM inside an isolated data center",
        competitorExperience:
          "The on-prem option is a closed-source, Kubernetes-based Virtual Appliance, tied to AppDynamics' proprietary agents and tooling.",
        competitorOutcome: "Closed-source on-prem Virtual Appliance",
        oneuptimeExperience:
          "Run OneUptime via one signed Kubernetes Helm chart with Apache 2.0 transparency, SAML/OIDC SSO, private network probes, and local in-cluster LLM support.",
        oneuptimeOutcome: "Lightweight, auditable sovereign deployment",
      },
    ],
    items: [
      {
        name: "APM, Telemetry & Modernization",
        data: [
          {
            title: "OpenTelemetry Distributed Tracing, Logs & Metrics",
            description:
              "Polyglot OTLP instrumentation with correlated trace waterfalls and logs",
            productColumn: "Proprietary agents + OTel trace ingest",
            oneuptimeColumn: "100% OpenTelemetry-native",
          },
          {
            title: "Continuous Profiling, Error Tracking & RUM",
            description:
              "CPU/memory flamegraphs, grouped exceptions, and real user monitoring",
            productColumn: "Partial / separate modules",
            oneuptimeColumn: "All built in",
          },
          {
            title: "Service Topology & Live Dependency Maps",
            description:
              "Automatic request maps with live throughput, errors, and latency",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Kubernetes (eBPF), Cloud & On-Prem Hybrid Infra",
            description:
              "K8s, AWS/GCP/Azure, VMware, Proxmox, OpenStack, Ceph, DBs, queues, network",
            productColumn: "Agent-based server, DB, K8s & network",
            oneuptimeColumn: "Complete modern + hybrid stack",
          },
        ],
      },
      {
        name: "Monitoring, On-Call & Status Pages",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "External and private-network endpoint and multi-step browser checks",
            productColumn: "Separate module",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "On-Call Scheduling, Escalations & Live Call Routing",
            description:
              "Rotations, voice/SMS/push paging, Slack/Teams war rooms, live calls",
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
        name: "AI & Deployment Sovereignty",
        data: [
          {
            title: "AI Root-Cause Analysis & Fix Pull Requests",
            description:
              "Correlates telemetry + commits and opens reviewed GitHub/GitLab fix PRs",
            productColumn: "AI anomaly RCA summaries, no fix PRs",
            oneuptimeColumn: "Telemetry RCA + Auto Fix PRs",
          },
          {
            title: "Open Source (Apache 2.0 Core)",
            description:
              "Auditable codebase on GitHub with SAML & OIDC SSO in Community Edition",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Self-Hosted Kubernetes & Air-Gapped",
            description:
              "Signed Helm chart and Docker Compose with local in-cluster AI",
            productColumn: "Closed-source on-prem Virtual Appliance",
            oneuptimeColumn: "Modern signed Helm + Air-Gap",
          },
        ],
      },
    ],
    migrationBenefits: [
      "Instrument Java, .NET, Node, Python, Go, and Rust services once with standard OpenTelemetry SDKs.",
      "Run OpenTelemetry collectors alongside AppDynamics during cutover to validate trace and metric fidelity service by service.",
      "Consolidate separate log management, on-call alerting, and customer status page tools in the same rollout.",
      "Unlock modern Kubernetes eBPF, cloud, database, queue, and virtualization visibility in one console.",
      "Turn on OneUptime AI and the MCP server, so developers can ask about slow transactions and outages from their editor.",
      "Choose OneUptime Cloud or self-host via our signed Kubernetes Helm chart—including air-gapped enclaves.",
    ],
    faq: [
      {
        question: "Why modernize from AppDynamics to OneUptime?",
        answer:
          "Splunk AppDynamics is built around proprietary APM agents, ingests only OpenTelemetry traces, and leaves out on-call rotations and status pages, routing alerts to PagerDuty, ServiceNow, Jira, or Splunk ITSI instead. OneUptime gives you a modern, OpenTelemetry-native platform unifying distributed traces, logs, metrics, profiling, RUM, hybrid infrastructure, uptime monitoring, on-call with live call routing, unlimited status pages, and AI root-cause fix PRs.",
      },
      {
        question:
          "Does OneUptime support Java and .NET alongside modern microservices?",
        answer:
          "Yes. Because OneUptime is 100% OpenTelemetry-native, Java (JVM), .NET, Go, Python, Node.js, Ruby, Rust, and PHP services all connect seamlessly using official zero-code or SDK OpenTelemetry instrumentation.",
      },
      {
        question:
          "Does OneUptime cover on-premise infrastructure like VMware and databases?",
        answer:
          "Yes. OneUptime natively monitors VMware vCenter/ESXi, Proxmox, OpenStack, Ceph, Linux/macOS/Windows hosts, PostgreSQL/MySQL/MongoDB/Redis databases, queues, and network devices alongside Kubernetes and public clouds.",
      },
      {
        question:
          "Can OneUptime be deployed on-premise or air-gapped like the AppDynamics Virtual Appliance?",
        answer:
          "Yes. OneUptime deploys via a single signed Kubernetes Helm chart or Docker Compose, operates completely air-gapped with mirrored images and local AI models, and keeps the Community Edition under Apache 2.0 with SAML and OIDC SSO included, so you can audit the code you run instead of a closed-source appliance.",
      },
      {
        question:
          "How does OneUptime help developers fix slow transactions faster?",
        answer:
          "Every trace waterfall links directly to correlated logs, database queries, profiling flamegraphs, and recent deploys—and OneUptime AI investigates incidents automatically and opens reviewed fix pull requests on GitHub or GitLab.",
      },
      {
        question:
          "How can we migrate off AppDynamics without disrupting production?",
        answer:
          "Roll out OpenTelemetry instrumentation service by service in parallel with AppDynamics, verify service maps, alerts, and dashboards in OneUptime, and retire proprietary agents cleanly at your own pace.",
      },
    ],
  },
};
