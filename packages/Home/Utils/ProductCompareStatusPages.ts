import Dictionary from "Common/Types/Dictionary";
import ProviderLogo from "Common/Types/ProviderLogo/ProviderLogo";
import { Product } from "./ProductCompareTypes";

export const StatusPageProducts: Dictionary<Product> = {
  "statuspage.io": {
    productName: "Atlassian Statuspage",
    logo: ProviderLogo.AtlassianStatuspage,
    group: "status-pages",
    competitorArchetype: "Standalone Status Page Tool",
    heroHeadline:
      "Beyond Atlassian Statuspage. Status pages powered by real system health.",
    tagline:
      "Atlassian Statuspage publishes updates entered by hand or pushed from integrated tools, but has no monitoring of its own. OneUptime connects unlimited public and private status pages directly to live monitoring, on-call, observability, and AI root-cause resolution.",
    verdictSummary:
      "Replace a standalone status page fed by other tools with unlimited, monitor-driven status portals backed by a complete observability and incident platform.",
    cardHighlights: [
      "Automatic Monitor-Driven Updates",
      "Unlimited Pages & Subscribers",
      "Built-In Monitoring, On-Call & AI",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Built-in global & private probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Not included",
        oneuptimeLabel: "Full on-call, war rooms & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "core",
        competitorLabel: "Subscriber caps; private pages on separate plans",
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
        competitorStatus: "missing",
        competitorLabel: "Not included",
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
      "Has no monitoring, paging, or diagnostics of its own: it relies on other tools to detect downtime, page on-call engineers, and investigate why a service degraded.",
      "Public, private, and audience-specific pages are separate page types, each with its own plans, and subscribers are capped by plan.",
      "Updates are entered by hand or pushed from integrated tools such as Opsgenie, PagerDuty, or xMatters, so the page is only as current as those separate tools and their wiring.",
      "Proprietary Atlassian SaaS; no self-hosted or air-gapped edition offered.",
    ],
    oneuptimeAdvantages: [
      "Live monitors and incidents drive your public and private status pages automatically—customers see truthful status in real time without manual toggling.",
      "Unlimited public, SSO-protected private, and audience-specific status pages on custom domains with unlimited subscribers and full HTML/CSS/JS control.",
      "Complete incident lifecycle behind the page: global & synthetic monitoring, on-call rotations, live call routing, OpenTelemetry observability, and AI root-cause fix PRs.",
      "Open-source Apache 2.0 core deployable on OneUptime Cloud, self-hosted Kubernetes/Docker, or air-gapped internal networks.",
    ],
    productDescription:
      "Atlassian Statuspage is a dedicated status communication tool for publishing component states, incident and maintenance notices, and postmortems. It publishes updates entered by hand or pushed from integrated monitoring and alerting tools, but has no monitoring probes, on-call alerting, or observability engine of its own, so teams run and connect separate monitoring and incident tools to feed it.",
    competitorFocus:
      "Status communication fed by hand or by separate monitoring, alerting, and incident tools, with no monitoring or observability of its own.",
    oneUptimeDescription:
      "OneUptime combines fully customizable public and private status pages with native global monitoring, on-call scheduling, incident command, full-stack OpenTelemetry observability, and an AI agent that diagnoses root cause and opens fix pull requests—all in one open-source platform.",
    oneuptimeFocus:
      "Automated, truthful customer communication backed by end-to-end monitoring, observability, and AI incident resolution.",
    description:
      "Atlassian Statuspage publishes updates entered by hand or pushed from integrated monitoring and alerting tools; it has no monitoring of its own. OneUptime delivers unlimited public and private status pages with unlimited subscribers that update automatically from built-in uptime monitoring, on-call workflows, incident management, full-stack OpenTelemetry observability, and AI root-cause resolution.",
    descriptionLine2:
      "Give customers real-time transparency backed by live monitors and eliminate the manual gap between internal incident response and external communication.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Automatic Updates Driven by Live System Health",
        description:
          "Connect status page resources straight to OneUptime's website, API, synthetic, and infrastructure monitors. When a service degrades or recovers, your status page reflects reality automatically.",
        icon: "status-page",
      },
      {
        title: "Unlimited Public, Private & Audience Pages—No Subscriber Caps",
        description:
          "Create public customer portals, SAML/OIDC-protected internal status pages, and dedicated enterprise client pages with unlimited subscribers across email, SMS, Slack, Teams, webhooks, and RSS.",
        icon: "unified",
      },
      {
        title: "Built-In Global, API & Synthetic Monitoring",
        description:
          "Eliminate separate uptime tools. Monitor HTTP endpoints, multi-step browser journeys, SSL certificates, DNS, Kubernetes clusters, databases, and cloud services from the same platform.",
        icon: "monitoring",
      },
      {
        title: "Complete On-Call & Incident Response Behind Every Page",
        description:
          "Page the right responder via voice, SMS, push, Slack, or Microsoft Teams, run automated playbooks, publish status updates from chat, and generate structured postmortems.",
        icon: "on-call",
      },
      {
        title: "Full OpenTelemetry Observability & AI Fix PRs",
        description:
          "Go beyond telling customers something broke—correlate live traces, logs, metrics, and profiling flamegraphs, and let OneUptime AI diagnose the root cause and open a fix PR.",
        icon: "ai",
      },
      {
        title: "Full Brand Control, Open Source & Self-Hostable",
        description:
          "Customize domains, logos, layouts, announcements, scheduled maintenance, and custom HTML/CSS/JS—on Cloud or self-hosted via Docker Compose, Kubernetes Helm, or air-gapped clusters.",
        icon: "open-source",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · Outage Transparency Without Extra Work",
        scenario:
          "Payment gateway API experiences regional errors during peak traffic",
        competitorExperience:
          "An external uptime checker alerts PagerDuty, which can push an incident and component status to Statuspage through its integration. The page is only as current as that chain of separate tools, and the traces and logs that explain the failure sit in other consoles.",
        competitorOutcome: "Status depends on a chain of separate tools",
        oneuptimeExperience:
          "OneUptime's global probes catch the API failure on their next check, page the on-call engineer, run AI root-cause investigation over correlated traces and logs, and update the status page and subscribers automatically.",
        oneuptimeOutcome: "Instant customer transparency, zero manual sync",
      },
      {
        tag: "02 · Scaling Subscribers & Enterprise Client Portals",
        scenario:
          "Rapidly growing SaaS company needs public status plus private portals for enterprise accounts",
        competitorExperience:
          "Subscriber caps tie audience growth to plan upgrades, and private and audience-specific pages are separate page types, each with its own plans and configuration.",
        competitorOutcome: "Capped audiences, separately planned portals",
        oneuptimeExperience:
          "Launch unlimited public, private (SAML/OIDC SSO), and customer-specific status pages from one unified project with unlimited subscribers and granular component subscriptions.",
        oneuptimeOutcome: "Unrestricted growth for every audience",
      },
      {
        tag: "03 · Internal & Air-Gapped Status Portals",
        scenario:
          "Regulated organization needs an internal reliability portal inside a private network",
        competitorExperience:
          "Atlassian Statuspage is vendor-hosted SaaS with no self-hosted edition offered, so internal operational health is hosted outside your network boundary.",
        competitorOutcome: "No self-hosted edition offered",
        oneuptimeExperience:
          "Self-host OneUptime inside your private VPC or air-gapped Kubernetes cluster with SAML/OIDC SSO included in the Apache 2.0 Community Edition.",
        oneuptimeOutcome: "Complete internal status sovereignty",
      },
    ],
    items: [
      {
        name: "Status Pages & Subscriber Experience",
        data: [
          {
            title: "Public Status Pages",
            description:
              "Branded customer-facing status portals with custom domains and SSL",
            productColumn: "tick",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "Private & SSO-Protected Status Pages",
            description:
              "Internal employee and enterprise client portals with SAML/OIDC SSO",
            productColumn: "Separate plans; SAML SSO included",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "Subscriber Capacity",
            description:
              "Email, SMS, Slack, Microsoft Teams, webhook, and RSS notifications",
            productColumn: "Hard caps by tier",
            oneuptimeColumn: "Unlimited",
          },
          {
            title: "Automatic Monitor-Linked Status Updates",
            description:
              "Update component states automatically from live probe and telemetry checks",
            productColumn: "Requires 3rd-party integration",
            oneuptimeColumn: "Native & automatic",
          },
          {
            title: "Full Custom Branding, HTML, CSS & JS",
            description:
              "Tailor every visual detail, header, footer, and embedded status badge",
            productColumn: "CSS mid-tier+; HTML/JS higher tiers",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Scheduled Maintenance & Uptime History",
            description:
              "Planned maintenance announcements, subscriber reminders, and SLA charts",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
        ],
      },
      {
        name: "Built-In Monitoring, On-Call & Incidents",
        data: [
          {
            title: "Global, API & Synthetic Monitoring",
            description:
              "HTTP, API, TCP, DNS, SSL, and multi-step Playwright checks",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "On-Call Rotations, Escalations & Live Calls",
            description:
              "Schedules, voice, SMS, push, Slack, Teams, and inbound call routing",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Management & Postmortems",
            description:
              "Unified internal war rooms, timelines, runbooks, and structured reviews",
            productColumn: "Notices & postmortems only",
            oneuptimeColumn: "Full incident platform",
          },
        ],
      },
      {
        name: "Observability, AI & Sovereignty",
        data: [
          {
            title: "OpenTelemetry Logs, Metrics, Traces & Profiling",
            description:
              "Correlate customer-visible outages directly to traces, logs, and flamegraphs",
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
      "Bring your Statuspage pages, components and groups, uptime history, and confirmed email subscribers over with Import from another tool (Project Settings → Advanced → Import from another tool) and a Statuspage API key; nobody is emailed during the move.",
      "Point your custom status domain (e.g., status.yourcompany.com) to OneUptime with automatic SSL provisioning.",
      "Offer the subscriber channels your customers rely on: email, SMS, webhook, RSS, Slack, and Microsoft Teams. The importer brings confirmed email subscribers, and its preview counts the rest.",
      "Attach native OneUptime monitors to your status page components so status changes on its own when a check fails, instead of waiting for another tool to push it.",
      "Consolidate separate uptime monitors, PagerDuty/Opsgenie alerting, and incident tools into the same workspace.",
      "Grow your subscriber base and spin up private or enterprise client pages without ever hitting subscriber caps.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Atlassian Statuspage?",
        answer:
          "Atlassian Statuspage is a standalone status page product that depends on external tools to detect outages and manage incidents, while capping subscribers by plan and selling private and audience-specific pages on their own plans. OneUptime gives you unlimited public and private status pages with unlimited subscribers—connected natively to built-in monitoring, on-call scheduling, incident management, OpenTelemetry observability, and AI root-cause fix PRs.",
      },
      {
        question:
          "Can our status page update automatically when something goes down?",
        answer:
          "Yes. Because monitoring and incident management live inside OneUptime, you can bind status page resources directly to website, API, synthetic, or infrastructure monitors so degradations and recoveries publish automatically—or require one-click team approval if you prefer curated notices.",
      },
      {
        question:
          "Can we migrate our existing Statuspage subscribers and custom domain?",
        answer:
          "Yes. Import from another tool (Project Settings → Advanced → Import from another tool) reads your Statuspage account with an API key and brings over your pages, their components and groups, uptime history, and confirmed email subscribers; nobody is emailed during the move. Incidents, scheduled maintenance, and subscribers on other channels stay in Statuspage. Then add your custom domain in OneUptime and point its DNS record at OneUptime, with HTTPS certificates issued automatically.",
      },
      {
        question:
          "Does OneUptime support private internal status pages with SSO?",
        answer:
          "Yes. You can create unlimited private status pages protected by SAML 2.0 or OpenID Connect SSO, password authentication, or IP allowlists—for internal teams or specific enterprise customers.",
      },
      {
        question: "Can we customize the look and feel to match our brand?",
        answer:
          "Yes. OneUptime supports custom domains, logos, favicons, brand colors, custom announcements, embeddable status badges, multi-language support, and full custom HTML, CSS, and JavaScript.",
      },
      {
        question:
          "Can we self-host our status pages on our own infrastructure?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) can be self-hosted via Docker Compose or Kubernetes Helm, and even operated inside air-gapped networks.",
      },
    ],
  },

  instatus: {
    productName: "Instatus",
    logo: ProviderLogo.Instatus,
    group: "status-pages",
    competitorArchetype: "Status Pages with Monitoring & On-Call",
    heroHeadline:
      "Beyond Instatus. Status pages backed by a complete observability platform.",
    tagline:
      "Instatus bundles status pages with uptime and cron monitoring, on-call, and newer error tracking, logs, and traces, but caps subscribers and lists no browser synthetics or self-hosting. OneUptime pairs fast, customizable status pages with Playwright browser checks, private probes, profiling, AI fix PRs, and a self-hostable open-source core.",
    verdictSummary:
      "Move from a hosted status page bundle to an open-source, self-hostable platform with browser synthetics, profiling, AI fix PRs, and unlimited status pages.",
    cardHighlights: [
      "Playwright Synthetics & Private Probes",
      "AI Fix PRs From Native Telemetry",
      "Open-Source & Self-Hostable",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Uptime, API, DNS & cron; no browser checks",
        oneuptimeLabel: "Global, API, synthetic & infra probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "partial",
        competitorLabel: "Schedules, escalations, phone/SMS",
        oneuptimeLabel: "Full rotations, escalations & live calls",
      },
      {
        pillar: "Public & Private Status Pages",
        competitorStatus: "core",
        competitorLabel: "Core focus",
        oneuptimeLabel: "Unlimited public & private pages",
      },
      {
        pillar: "Logs, Metrics, Traces & Profiling",
        competitorStatus: "partial",
        competitorLabel: "Logs, traces & metrics; no profiling",
        oneuptimeLabel: "OpenTelemetry-native full stack",
      },
      {
        pillar: "AI Root-Cause & Fix PRs",
        competitorStatus: "partial",
        competitorLabel: "AI error RCA; no fix PRs",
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
      "Monitors cover website, API, ping, TCP, UDP, DNS, and cron checks, but no browser synthetics are listed for multi-step user journeys.",
      "Status page subscribers are capped by plan, so audience growth is tied to plan limits.",
      "Incidents run from the dashboard, Slack, or Teams with AI postmortem drafts, and its AI finds the root cause of errors, but it opens no fix pull requests and lists no profiling.",
      "Proprietary, vendor-hosted SaaS; no self-hosted or air-gapped edition offered.",
    ],
    oneuptimeAdvantages: [
      "Unlimited public and SSO-protected private status pages with unlimited subscribers, custom domains, and full HTML/CSS/JS branding.",
      "Monitoring beyond uptime checks: global HTTP/API/TCP/DNS/SSL checks plus Playwright browser synthetics, Kubernetes, cloud, databases, and queues.",
      "Complete SRE incident platform: on-call rotations, escalations, live call routing, Slack/Teams ChatOps, runbooks, and structured postmortems.",
      "OpenTelemetry-native logs, metrics, traces, profiling, and OneUptime AI that finds root causes and opens fix PRs—all open source and self-hostable.",
    ],
    productDescription:
      "Instatus focuses on fast, clean status pages and bundles them with uptime and cron monitoring (website, API, ping, TCP, UDP, and DNS checks), on-call schedules and escalations, Slack and Teams incidents, and newer error tracking, logs, traces, and metrics. It caps subscribers by plan, lists no browser synthetics or profiling, its AI opens no fix pull requests, and it offers no self-hosted edition.",
    competitorFocus:
      "Hosted status pages bundled with uptime and cron monitoring, on-call, and newer error tracking, logs, and traces; subscribers capped by plan, with no browser synthetics or self-hosting listed.",
    oneUptimeDescription:
      "OneUptime delivers fast, customizable status pages as part of a complete AI-native observability and reliability platform—connecting global and private monitoring, on-call scheduling, incident command, full-stack OpenTelemetry telemetry, and automated AI root-cause fixes on one timeline.",
    oneuptimeFocus:
      "Status communication seamlessly integrated with real detection, observability, on-call response, and AI remediation.",
    description:
      "Instatus bundles status pages with uptime and cron monitoring, on-call, and newer error tracking, logs, and traces, but caps subscribers and lists no browser synthetics or self-hosting. OneUptime delivers unlimited public and private status pages with unlimited subscribers alongside native monitoring with Playwright browser checks, on-call scheduling, incident management, OpenTelemetry observability with profiling, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Give customers a fast, trustworthy status page while giving your engineering team the entire detection-to-fix platform behind it.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Browser Synthetics & Private-Network Checks",
        description:
          "Instatus checks websites, APIs, DNS, and cron jobs. OneUptime runs those checks plus multi-step Playwright browser journeys, Kubernetes, database, and private-network checks from probes you can host, all driving component status automatically.",
        icon: "monitoring",
      },
      {
        title: "On-Call With Live Call Routing & Runbooks",
        description:
          "Wake the right engineer via voice, SMS, push, Slack, or Microsoft Teams, route inbound calls to whoever is on call, run automated playbooks, and coordinate resolution from the same platform updating your customers.",
        icon: "on-call",
      },
      {
        title: "Logs, Metrics, Traces Plus Profiling",
        description:
          "When your status page turns amber, jump straight into correlated trace waterfalls, error logs, profiling flamegraphs, and service topology, all stored in the same platform as your monitors and incidents.",
        icon: "observability",
      },
      {
        title: "AI Agent That Investigates and Opens Fix PRs",
        description:
          "Instatus's AI explains the root cause of errors. OneUptime AI reads live telemetry and recent deploys the moment an incident opens, cites the root cause, and opens a reviewed pull request on GitHub, GitLab, Forgejo, or Gitea (a fix branch on any other Git server).",
        icon: "ai",
      },
      {
        title: "Unlimited Public, Private & Branded Status Pages",
        description:
          "Custom domains, unlimited subscribers, SAML/OIDC private pages, scheduled maintenance, multi-channel notifications, and full HTML/CSS/JS customization.",
        icon: "status-page",
      },
      {
        title: "Open Source, Self-Hostable & Air-Gap Ready",
        description:
          "Audit the Apache 2.0 Community Edition on GitHub and run on Cloud, Docker Compose, Kubernetes Helm, or air-gapped networks with zero vendor lock-in.",
        icon: "open-source",
      },
    ],
    workflowScenarios: [
      {
        tag: "01 · From Detection to Customer Clarity",
        scenario:
          "Checkout flow breaks for users due to an upstream payment webhook timeout",
        competitorExperience:
          "Instatus's website and API checks keep returning 200 OK because no browser check walks the multi-step checkout flow. Engineers learn about it from support tickets, then open the incident from the Instatus dashboard, Slack, or Teams.",
        competitorOutcome: "Multi-step failures go unseen",
        oneuptimeExperience:
          "OneUptime's Playwright synthetic monitor catches the broken checkout step immediately, pages on-call, runs AI root-cause diagnosis across correlated traces, and updates the status page automatically.",
        oneuptimeOutcome:
          "Proactive detection, AI diagnosis & auto-updated status",
      },
      {
        tag: "02 · Scaling From Startup to Enterprise",
        scenario:
          "Growing engineering org needs deeper debugging, browser checks, and room for every subscriber",
        competitorExperience:
          "Instatus adds on-call, uptime checks, and newer logs, traces, and metrics as the team grows, but subscribers stay capped by plan, no browser synthetics or profiling are listed, and its AI explains errors without opening fix PRs.",
        competitorOutcome: "Caps and gaps as reliability needs grow",
        oneuptimeExperience:
          "Start with a status page and monitors, then add Playwright browser checks, profiling, AI fix PRs, on-call with live call routing, and private SSO status pages inside the exact same platform.",
        oneuptimeOutcome: "Grows effortlessly from day one to enterprise",
      },
      {
        tag: "03 · Infrastructure Sovereignty",
        scenario:
          "Company needs internal status pages and telemetry hosted in its own cloud account",
        competitorExperience:
          "Instatus is vendor-hosted SaaS; no self-hosted or air-gapped edition is offered.",
        competitorOutcome: "No self-hosted edition offered",
        oneuptimeExperience:
          "Self-host OneUptime's Apache 2.0 Community Edition (including SAML/OIDC SSO) on Docker Compose or Kubernetes Helm with total control over data residency.",
        oneuptimeOutcome: "Complete control over hosting & data",
      },
    ],
    items: [
      {
        name: "Status Pages & Customization",
        data: [
          {
            title: "Public & Private Status Pages",
            description:
              "Custom-domain public pages and SAML/OIDC-protected internal portals",
            productColumn: "tick",
            oneuptimeColumn: "Unlimited built-in",
          },
          {
            title: "Unlimited Subscribers & Multi-Channel Alerts",
            description:
              "Email, SMS, Slack, Microsoft Teams, webhook, and RSS notifications",
            productColumn: "Capped by plan",
            oneuptimeColumn: "tick",
          },
          {
            title: "Custom HTML, CSS, JS & Branding",
            description:
              "Complete design flexibility, custom domains, and embeddable badges",
            productColumn: "tick",
            oneuptimeColumn: "tick",
          },
          {
            title: "Native Monitor-Driven Status Automation",
            description:
              "Automatic state changes powered by global, synthetic, and infra checks",
            productColumn: "Native (uptime & cron monitors)",
            oneuptimeColumn: "Native end-to-end",
          },
        ],
      },
      {
        name: "Monitoring, On-Call & Incident Response",
        data: [
          {
            title: "Global, API & Playwright Synthetic Monitoring",
            description:
              "Deep endpoint, multi-step browser, certificate, and private-network checks",
            productColumn: "Uptime/API/DNS/cron; no browser checks",
            oneuptimeColumn: "Full synthetic & uptime suite",
          },
          {
            title: "On-Call Schedules, Escalations & Live Calls",
            description:
              "Rotations, overrides, voice/SMS/push paging, and incoming call routing",
            productColumn: "Schedules, escalations, phone/SMS",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, automated workflows, timelines, and MTTR analytics",
            productColumn: "Slack/Teams incidents & postmortems",
            oneuptimeColumn: "Complete incident platform",
          },
        ],
      },
      {
        name: "Observability, AI & Open Source",
        data: [
          {
            title: "OpenTelemetry Logs, Metrics, Traces & Profiling",
            description:
              "Full-stack observability, RUM, error tracking, and infrastructure maps",
            productColumn: "Logs, traces & metrics; no profiling",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Investigation & Fix PRs",
            description:
              "Correlates live telemetry + commits and opens reviewed fix PRs",
            productColumn: "AI error RCA; no fix PRs",
            oneuptimeColumn: "Built-in",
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
      "Recreate components, subscriber lists, and branding settings via OneUptime's UI or REST API.",
      "Point your custom status domain at OneUptime when the new page is ready; the SSL certificate is issued and renewed for you.",
      "Recreate your Instatus uptime checks as OneUptime monitors, then add Playwright browser journeys and private-network checks.",
      "Move on-call rotations into OneUptime and add live call routing, Slack/Teams incident command, and automated runbooks right behind your status page.",
      "Connect OpenTelemetry logs, metrics, and traces so engineers resolve incidents in the same console customers watch.",
      "Keep complete portability with an Apache 2.0 open-source core you can run on Cloud or self-host anytime.",
    ],
    faq: [
      {
        question: "Why choose OneUptime over Instatus?",
        answer:
          "Instatus bundles status pages with uptime and cron monitoring, on-call, and newer error tracking, logs, and traces, but caps subscribers and lists no browser synthetics or self-hosting. OneUptime gives you unlimited, fully customizable public and private status pages with unlimited subscribers—backed natively by global, Playwright synthetic, and private-network monitoring, on-call rotations, live call routing, incident management, OpenTelemetry observability with profiling, and an AI agent that diagnoses root cause and opens fix pull requests.",
      },
      {
        question: "Can OneUptime match Instatus's customization and speed?",
        answer:
          "Yes. OneUptime status pages support custom domains, SSL, logos, brand colors, scheduled maintenance, subscriber notifications across email, SMS, Slack, Teams, webhooks, and RSS, plus full custom HTML, CSS, and JavaScript.",
      },
      {
        question: "Can we self-host OneUptime's status pages?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) is free to self-host on Docker Compose or Kubernetes Helm, and even runs behind an air gap. Instatus is vendor-hosted SaaS with no self-hosted edition offered.",
      },
      {
        question: "Do status pages update automatically from monitoring?",
        answer:
          "Yes. Link components directly to OneUptime's website, API, synthetic, Kubernetes, or infrastructure monitors so degradations and recoveries update your status page automatically without manual toggling.",
      },
      {
        question: "How easy is migrating from Instatus to OneUptime?",
        answer:
          "Recreate your components in OneUptime, add your subscribers on the dashboard, in bulk, or through the REST API, attach monitors to each resource, and point your custom DNS record at OneUptime when the page looks right.",
      },
      {
        question: "What else do we get beyond status pages?",
        answer:
          "Everything needed to keep services reliable: uptime and synthetic monitoring, on-call scheduling and escalations, Slack and Teams incident management, OpenTelemetry logs, metrics, traces, error tracking, profiling, RUM, infrastructure monitoring, visual workflows, and OneUptime AI.",
      },
    ],
  },
};
