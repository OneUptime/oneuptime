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
      "Atlassian Statuspage waits for humans to type updates while outages unfold. OneUptime connects unlimited public and private status pages directly to live monitoring, on-call, observability, and AI root-cause resolution.",
    verdictSummary:
      "Replace isolated manual status pages with unlimited, monitor-driven status portals backed by a complete observability and incident platform.",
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
        competitorLabel: "Subscriber caps, separate private product",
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
        competitorLabel: "Closed Atlassian SaaS",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Operates in complete isolation—cannot detect downtime, page on-call engineers, or investigate why a service degraded.",
      "Public, private, and audience-specific status pages are fragmented across separate products with hard subscriber ceilings.",
      "Updates rely on engineers stopping mid-incident to manually toggle components and copy updates from other tools.",
      "Closed-source Atlassian SaaS with no self-hosting, air-gapped deployment, or open-source customization.",
    ],
    oneuptimeAdvantages: [
      "Live monitors and incidents drive your public and private status pages automatically—customers see truthful status in real time without manual toggling.",
      "Unlimited public, SSO-protected private, and audience-specific status pages on custom domains with unlimited subscribers and full HTML/CSS/JS control.",
      "Complete incident lifecycle behind the page: global & synthetic monitoring, on-call rotations, live call routing, OpenTelemetry observability, and AI root-cause fix PRs.",
      "Open-source Apache 2.0 core deployable on OneUptime Cloud, self-hosted Kubernetes/Docker, or air-gapped internal networks.",
    ],
    productDescription:
      "Atlassian Statuspage is a dedicated status communication tool for publishing component states and incident notices. Because it has no monitoring probes, no on-call alerting, and no observability engine, teams must stitch together separate monitoring and incident tools—and manually keep Statuspage in sync during stressful outages.",
    competitorFocus:
      "Isolated status communication requiring separate monitoring, alerting, incident response, and observability vendors.",
    oneUptimeDescription:
      "OneUptime combines fully customizable public and private status pages with native global monitoring, on-call scheduling, incident command, full-stack OpenTelemetry observability, and an AI agent that diagnoses root cause and opens fix pull requests—all in one open-source platform.",
    oneuptimeFocus:
      "Automated, truthful customer communication backed by end-to-end monitoring, observability, and AI incident resolution.",
    description:
      "Atlassian Statuspage only publishes manual updates after another tool detects a failure. OneUptime delivers unlimited public and private status pages with unlimited subscribers that update automatically from built-in uptime monitoring, on-call workflows, incident management, full-stack OpenTelemetry observability, and AI root-cause resolution.",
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
          "An external uptime checker alerts PagerDuty. Ten minutes into debugging, someone remembers to log into Atlassian Statuspage, manually mark Checkout as Degraded, and write updates while juggling two other consoles.",
        competitorOutcome: "Delayed manual updates & frustrated support queues",
        oneuptimeExperience:
          "OneUptime's global probes detect the API failure within seconds, page the on-call engineer, run AI root-cause investigation over correlated traces and logs, and update the status page and subscribers automatically.",
        oneuptimeOutcome: "Instant customer transparency, zero manual sync",
      },
      {
        tag: "02 · Scaling Subscribers & Enterprise Client Portals",
        scenario:
          "Rapidly growing SaaS company needs public status plus private portals for enterprise accounts",
        competitorExperience:
          "Subscriber caps force constant tier management, while private employee pages and audience-specific customer portals require separate Atlassian products with disconnected configurations.",
        competitorOutcome: "Artificially capped audiences & fragmented portals",
        oneuptimeExperience:
          "Launch unlimited public, private (SAML/OIDC SSO), and customer-specific status pages from one unified project with unlimited subscribers and granular component subscriptions.",
        oneuptimeOutcome: "Unrestricted growth for every audience",
      },
      {
        tag: "03 · Internal & Air-Gapped Status Portals",
        scenario:
          "Regulated organization needs an internal reliability portal inside a private network",
        competitorExperience:
          "Atlassian Statuspage is cloud-only SaaS—internal operational health must be hosted outside your network boundary.",
        competitorOutcome: "No private-network or air-gapped option",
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
            productColumn: "Separate product",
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
            productColumn: "Restricted to top tiers",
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
            productColumn: "Public notices only",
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
      "Import your existing components, groups, historical uptime metrics, and subscriber lists smoothly via UI or REST API.",
      "Point your custom status domain (e.g., status.yourcompany.com) to OneUptime with automatic SSL provisioning.",
      "Preserve every subscriber notification channel your customers rely on: email, SMS, webhook, RSS, Slack, and Microsoft Teams.",
      "Link components directly to native OneUptime monitors so status updates happen automatically instead of manually.",
      "Consolidate separate uptime monitors, PagerDuty/Opsgenie alerting, and incident tools into the same workspace.",
      "Grow your subscriber base and spin up private or enterprise client pages without ever hitting subscriber caps.",
    ],
    faq: [
      {
        question: "How does OneUptime compare to Atlassian Statuspage?",
        answer:
          "Atlassian Statuspage is a standalone status page product that depends on external tools to detect outages and manage incidents, while capping subscriber counts and splitting private pages into separate products. OneUptime gives you unlimited public and private status pages with unlimited subscribers—connected natively to built-in monitoring, on-call scheduling, incident management, OpenTelemetry observability, and AI root-cause fix PRs.",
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
          "Yes. You can import subscriber lists, recreate component groups and incident history via the UI or REST API, and cut over your custom domain (with automatic HTTPS) seamlessly with zero downtime.",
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
    competitorArchetype: "Lightweight Status Page Tool",
    heroHeadline:
      "Beyond Instatus. Status pages backed by a complete observability platform.",
    tagline:
      "Instatus builds static status pages that wait on external monitoring. OneUptime pairs fast, customizable status pages with native global monitoring, on-call, OpenTelemetry observability, and AI root-cause fixes.",
    verdictSummary:
      "Upgrade from a standalone status page wrapper to a unified open-source platform for monitoring, telemetry, on-call, AI fixes, and unlimited status pages.",
    cardHighlights: [
      "Native Monitoring + Full OTel Stack",
      "Built-In On-Call & Incident Command",
      "Open-Source & Self-Hostable",
    ],
    scorecard: [
      {
        pillar: "Monitoring & Synthetics",
        competitorStatus: "partial",
        competitorLabel: "Basic add-on pings only",
        oneuptimeLabel: "Global, API, synthetic & infra probes",
      },
      {
        pillar: "On-Call & Incident Response",
        competitorStatus: "missing",
        competitorLabel: "Not included",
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
        competitorLabel: "Closed SaaS only",
        oneuptimeLabel: "Apache 2.0, Helm & air-gapped",
      },
    ],
    competitorLimitations: [
      "Built as a lightweight status page generator—lacks deep synthetic monitoring, infrastructure visibility, and OpenTelemetry observability.",
      "No native on-call rotations, escalation policies, voice/SMS responder paging, or live incoming call routing.",
      "No incident war rooms, automated runbooks, postmortem workflows, or AI root-cause investigation.",
      "Closed-source SaaS only—cannot be audited, self-hosted, or run inside private or air-gapped networks.",
    ],
    oneuptimeAdvantages: [
      "Unlimited public and SSO-protected private status pages with unlimited subscribers, custom domains, and full HTML/CSS/JS branding.",
      "Real monitoring engine underneath: global HTTP/API/TCP/DNS/SSL checks, Playwright browser synthetics, Kubernetes, cloud, databases, and queues.",
      "Complete SRE incident platform: on-call rotations, escalations, live call routing, Slack/Teams ChatOps, runbooks, and structured postmortems.",
      "OpenTelemetry-native logs, metrics, traces, profiling, and OneUptime AI that finds root causes and opens fix PRs—all open source and self-hostable.",
    ],
    productDescription:
      "Instatus focuses on fast, clean status pages with simple third-party monitoring hooks. While quick to spin up for basic status publishing, it stops at the public page—requiring separate tools for real monitoring depth, on-call scheduling, incident response, and observability telemetry.",
    competitorFocus:
      "Standalone hosted status pages requiring separate monitoring, alerting, incident response, and observability tools.",
    oneUptimeDescription:
      "OneUptime delivers fast, customizable status pages as part of a complete AI-native observability and reliability platform—connecting global and private monitoring, on-call scheduling, incident command, full-stack OpenTelemetry telemetry, and automated AI root-cause fixes on one timeline.",
    oneuptimeFocus:
      "Status communication seamlessly integrated with real detection, observability, on-call response, and AI remediation.",
    description:
      "Instatus gives you a standalone hosted status page, but leaves monitoring, on-call alerting, incident response, and telemetry to other tools. OneUptime delivers unlimited public and private status pages with unlimited subscribers alongside native monitoring, on-call scheduling, incident management, OpenTelemetry observability, and AI root-cause fix pull requests.",
    descriptionLine2:
      "Give customers a fast, trustworthy status page while giving your engineering team the entire detection-to-fix platform behind it.",
    price: "",
    oneuptimePrice: "",
    annualSavings: "",
    lastUpdated: "2026",
    keyDifferences: [
      {
        title: "Real Monitoring Engine Behind Your Status Page",
        description:
          "Drive component status automatically from global HTTP, API, multi-step Playwright synthetic, Kubernetes, database, and private-network checks instead of basic pings or external glue.",
        icon: "monitoring",
      },
      {
        title: "Full On-Call & Incident Response Included",
        description:
          "Wake the right engineer via voice, SMS, push, Slack, or Microsoft Teams, run automated playbooks, and coordinate resolution from the same platform updating your customers.",
        icon: "on-call",
      },
      {
        title: "OpenTelemetry Logs, Metrics, Traces & Profiling",
        description:
          "When your status page turns amber, jump straight into correlated trace waterfalls, error logs, flamegraphs, and service topology to fix the outage fast.",
        icon: "observability",
      },
      {
        title: "AI Agent That Investigates and Opens Fix PRs",
        description:
          "OneUptime AI reads live telemetry and recent deploys the moment an incident opens, cites the root cause, and opens a reviewed pull request on GitHub or GitLab.",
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
          "A basic ping still reports 200 OK while users fail at checkout. Engineers notice via support tickets, debug across separate APM and logging tools, and manually post an incident to Instatus.",
        competitorOutcome:
          "Blind to real user failures & manual status updates",
        oneuptimeExperience:
          "OneUptime's Playwright synthetic monitor catches the broken checkout step immediately, pages on-call, runs AI root-cause diagnosis across correlated traces, and updates the status page automatically.",
        oneuptimeOutcome:
          "Proactive detection, AI diagnosis & auto-updated status",
      },
      {
        tag: "02 · Scaling From Startup to Enterprise",
        scenario:
          "Growing engineering org needs on-call rotations, private SSO status pages, and audit compliance",
        competitorExperience:
          "Teams outgrow Instatus's standalone status scope and have to bolt on PagerDuty, an uptime tool, and an APM suite—multiplying logins and operational complexity.",
        competitorOutcome: "Tool sprawl as reliability needs mature",
        oneuptimeExperience:
          "Start with a status page and monitors, and turn on on-call schedules, Slack/Teams incident command, OpenTelemetry APM, and private SSO status pages inside the exact same platform.",
        oneuptimeOutcome: "Grows effortlessly from day one to enterprise",
      },
      {
        tag: "03 · Infrastructure Sovereignty",
        scenario:
          "Company needs internal status pages and telemetry hosted in its own cloud account",
        competitorExperience:
          "Instatus is closed SaaS only with no self-hosting or air-gapped option.",
        competitorOutcome: "Locked into third-party hosted SaaS",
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
            productColumn: "tick",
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
            productColumn: "Limited / 3rd-party webhooks",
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
            productColumn: "Basic ping add-on",
            oneuptimeColumn: "Full synthetic & uptime suite",
          },
          {
            title: "On-Call Schedules, Escalations & Live Calls",
            description:
              "Rotations, overrides, voice/SMS/push paging, and incoming call routing",
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "Incident Command, Runbooks & Postmortems",
            description:
              "Slack/Teams war rooms, automated workflows, timelines, and MTTR analytics",
            productColumn: "Status notices only",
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
            productColumn: "",
            oneuptimeColumn: "Built-in",
          },
          {
            title: "AI Root-Cause Investigation & Fix PRs",
            description:
              "Correlates live telemetry + commits and opens reviewed fix PRs",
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
      "Import components, subscriber lists, and branding settings smoothly via OneUptime's UI or REST API.",
      "Switch your custom status domain over with automatic SSL certificates and zero downtime.",
      "Replace basic ping checks with deep API, Playwright synthetic, and private-network monitors in one step.",
      "Turn on native on-call rotations, Slack/Teams incident command, and automated runbooks right behind your status page.",
      "Connect OpenTelemetry logs, metrics, and traces so engineers resolve incidents in the same console customers watch.",
      "Keep complete portability with an Apache 2.0 open-source core you can run on Cloud or self-host anytime.",
    ],
    faq: [
      {
        question: "Why choose OneUptime over Instatus?",
        answer:
          "Instatus gives you a standalone hosted status page, but stops there. OneUptime gives you unlimited, fully customizable public and private status pages with unlimited subscribers—backed natively by global and synthetic monitoring, on-call rotations, live call routing, incident management, OpenTelemetry observability, and an AI agent that diagnoses root cause and opens fix pull requests.",
      },
      {
        question: "Can OneUptime match Instatus's customization and speed?",
        answer:
          "Yes. OneUptime status pages support custom domains, SSL, logos, brand colors, scheduled maintenance, subscriber notifications across email, SMS, Slack, Teams, webhooks, and RSS, plus full custom HTML, CSS, and JavaScript.",
      },
      {
        question: "Can we self-host OneUptime's status pages?",
        answer:
          "Yes. OneUptime's Apache 2.0 Community Edition (including SAML and OIDC SSO) is free to self-host on Docker Compose or Kubernetes Helm, and even runs behind an air gap. Instatus is a closed, hosted-only SaaS.",
      },
      {
        question: "Do status pages update automatically from monitoring?",
        answer:
          "Yes. Link components directly to OneUptime's website, API, synthetic, Kubernetes, or infrastructure monitors so degradations and recoveries update your status page automatically without manual toggling.",
      },
      {
        question: "How easy is migrating from Instatus to OneUptime?",
        answer:
          "Export your subscribers and components from Instatus, import them into OneUptime via UI or API, bind your monitors, and point your custom DNS record to OneUptime—most teams switch in under an hour.",
      },
      {
        question: "What else do we get beyond status pages?",
        answer:
          "Everything needed to keep services reliable: uptime and synthetic monitoring, on-call scheduling and escalations, Slack and Teams incident management, OpenTelemetry logs, metrics, traces, error tracking, profiling, RUM, infrastructure monitoring, visual workflows, and OneUptime AI.",
      },
    ],
  },
};
