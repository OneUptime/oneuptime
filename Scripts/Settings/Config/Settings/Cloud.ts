import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const CloudSettings: SettingGroupDefinition = {
  id: "cloud",
  title: "OneUptime Cloud only: billing, plans, analytics and marketplaces",
  // In config.cloud.example.env: a self-hosted server needs none of them (#12851).
  template: SettingTemplatePart.Cloud,
  settings: [
    {
      name: "SUBSCRIPTION_PLAN_BASIC",
      type: SettingType.String,
      helm: "subscriptionPlan.basic",
      template: {
        value: "Basic,priceMonthlyId,priceYearlyId,0,0,1,0",
        comment: [
          "Plans",
          "This is in the format of PlanName,PlanIdFromBillingProvider,MonthlySubscriptionPlanAmountInUSD,YearlySubscriptionPlanAmountInUSD,Order,TrialPeriodInDays",
          "Enterprise plan will have -1 which means custom pricing. ",
        ],
      },
    },
    {
      name: "SUBSCRIPTION_PLAN_GROWTH",
      type: SettingType.String,
      helm: "subscriptionPlan.growth",
      template: {
        value: "Growth,priceMonthlyId,priceYearlyId,0,0,2,14",
      },
    },
    {
      name: "SUBSCRIPTION_PLAN_SCALE",
      type: SettingType.String,
      helm: "subscriptionPlan.scale",
      template: {
        value: "Scale,priceMonthlyId,priceYearlyId,0,0,3,0",
      },
    },
    {
      name: "SUBSCRIPTION_PLAN_ENTERPRISE",
      type: SettingType.String,
      helm: "subscriptionPlan.enterprise",
      template: {
        value: "Enterprise,priceMonthlyId,priceYearlyId,-1,-1,4,14",
      },
    },
    {
      name: "BILLING_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      isExact: true,
      readBy: [SettingReader.App, SettingReader.Probe],
      helm: "billing.enabled",
      template: {
        value: "false",
        isNewBlock: true,
        comment: ["IS BILLING ENABLED for this installer."],
      },
    },
    {
      name: "BILLING_PUBLIC_KEY",
      type: SettingType.String,
      isSecret: false,
      helm: "billing.publicKey",
      template: {
        value: "",
        comment: [
          "Public and private key for billing provider, usually stripe.",
        ],
      },
    },
    {
      name: "BILLING_PRIVATE_KEY",
      type: SettingType.Secret,
      helm: "billing.privateKey",
      template: {
        value: "",
      },
    },
    {
      name: "BILLING_WEBHOOK_SECRET",
      type: SettingType.Secret,
      helm: "billing.webhookSecret",
      template: {
        value: "",
        comment: [
          "Webhook secret for verifying Stripe webhook events (for automatic invoice emails)",
          "Get this from Stripe Dashboard > Developers > Webhooks > Your endpoint > Signing secret",
        ],
      },
    },
    {
      name: "SMS_DEFAULT_COST_IN_CENTS",
      type: SettingType.Integer,
      defaultValue: "0",
      isAnyNumberForm: true,
      min: 0,
      helm: "billing.smsDefaultValueInCents",
      template: {
        value: "",
        isNewBlock: true,
      },
    },
    {
      name: "CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE",
      type: SettingType.Integer,
      defaultValue: "0",
      isAnyNumberForm: true,
      min: 0,
      helm: "billing.callDefaultValueInCentsPerMinute",
      template: {
        value: "",
      },
    },
    {
      name: "SMS_HIGH_RISK_COST_IN_CENTS",
      type: SettingType.Integer,
      defaultValue: "0",
      isAnyNumberForm: true,
      min: 0,
      helm: "billing.smsHighRiskValueInCents",
      template: {
        value: "",
        isNewBlock: true,
      },
    },
    {
      name: "WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS",
      type: SettingType.Integer,
      defaultValue: "0",
      isAnyNumberForm: true,
      min: 0,
      helm: "billing.whatsAppTextDefaultValueInCents",
      template: {
        value: "",
      },
    },
    {
      name: "CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE",
      type: SettingType.Integer,
      defaultValue: "0",
      isAnyNumberForm: true,
      min: 0,
      helm: "billing.callHighRiskValueInCentsPerMinute",
      template: {
        value: "",
      },
    },
    {
      name: "AVERAGE_SPAN_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "1024",
      min: 0,
      isMinExcluded: true,
      helm: "billing.telemetry.averageSpanRowSizeInBytes",
      template: {
        value: "1024",
        isNewBlock: true,
        comment: [
          "Average telemetry row sizes in bytes used to estimate usage when reporting to the billing provider.",
        ],
      },
    },
    {
      name: "AVERAGE_LOG_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "1024",
      min: 0,
      isMinExcluded: true,
      helm: "billing.telemetry.averageLogRowSizeInBytes",
      template: {
        value: "1024",
      },
    },
    {
      name: "AVERAGE_METRIC_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "1024",
      min: 0,
      isMinExcluded: true,
      helm: "billing.telemetry.averageMetricRowSizeInBytes",
      template: {
        value: "1024",
      },
    },
    {
      name: "AVERAGE_EXCEPTION_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "1024",
      min: 0,
      isMinExcluded: true,
      helm: "billing.telemetry.averageExceptionRowSizeInBytes",
      template: {
        value: "1024",
      },
    },
    {
      name: "ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN",
      type: SettingType.Integer,
      defaultValue: "10",
      min: 0,
      helm: "billing.allowedActiveMonitorCountInFreePlan",
      template: {
        value: "10",
        isNewBlock: true,
        comment: [
          "This is the number of active monitors allowed in the free plan.",
        ],
      },
    },
    {
      name: "WATCHED_TABLES_INCLUDED_PER_PROJECT",
      type: SettingType.Number,
      min: 0,
      helm: "billing.watchedTables.includedPerProject",
      template: {
        value: "100",
        isNewBlock: true,
        comment: [
          "What Data Observability's watched tables cost. Only used with BILLING_ENABLED=true.",
          "A view is free, and so is any table of a database nobody is watching.",
          "Tables every project watches free.",
        ],
      },
    },
    {
      name: "WATCHED_TABLE_PRICE_IN_USD",
      type: SettingType.Number,
      min: 0,
      helm: "billing.watchedTables.pricePerTableInUSD",
      template: {
        value: "1",
        comment: ["What each table past those costs a month, in USD."],
      },
    },
    {
      name: "WATCHED_TABLE_VOLUME_THRESHOLD",
      type: SettingType.Number,
      min: 0,
      helm: "billing.watchedTables.volumeThreshold",
      template: {
        value: "1000",
        comment: [
          "Past this many tables, each further table costs WATCHED_TABLE_VOLUME_PRICE_IN_USD.",
        ],
      },
    },
    {
      name: "WATCHED_TABLE_VOLUME_PRICE_IN_USD",
      type: SettingType.Number,
      min: 0,
      helm: "billing.watchedTables.volumePricePerTableInUSD",
      template: {
        value: "0.25",
      },
    },
    {
      name: "WATCHED_TABLE_STRIPE_PRICE_ID",
      type: SettingType.String,
      helm: "billing.watchedTables.stripePriceId",
      template: {
        value: "",
        comment: [
          "The Stripe price watched tables bill against: metered, one cent a unit, aggregating",
          'usage as "last during period". OneUptime works out each month\'s cost from the rates',
          "above and reports it in cents. Leave it empty and nothing is charged: projects only",
          "see what their tables would cost.",
        ],
      },
    },
    {
      name: "ANALYTICS_KEY",
      type: SettingType.String,
      isSecret: false,
      helm: "analytics.key",
      template: {
        value: "",
        isNewBlock: true,
      },
    },
    {
      name: "ANALYTICS_HOST",
      type: SettingType.String,
      helm: "analytics.host",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_TAG_MANAGER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      helm: "analytics.googleTagManager.enabled",
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "Google Tag Manager. Only ever loaded when BILLING_ENABLED=true, so a",
          "self-hosted install never reaches googletagmanager.com regardless of this",
          "value. Set to false to keep the container off even on a billing-enabled",
          "deployment - which is what the end-to-end suite does, so its scripted",
          "registrations are not reported as real sign_up conversions.",
        ],
      },
    },
    {
      name: "GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET",
      type: SettingType.Secret,
      helm: "analytics.googleAnalytics.measurementProtocolApiSecret",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Google Analytics Measurement Protocol API secret (OneUptime Cloud only).",
          "Created in Google Analytics under Admin > Data streams > the web stream >",
          "Measurement Protocol API secrets. With it, a free trial that converts into a",
          "payment reaches Google Analytics as a purchase, sent by the server because",
          "no browser is present when Stripe charges the card. Empty sends nothing, and",
          "so does GOOGLE_TAG_MANAGER_ENABLED=false.",
          "See Docs/analytics/marketing-event-webhooks.md.",
        ],
      },
    },
    {
      name: "OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL",
      type: SettingType.String,
      isSecret: true,
      helm: "openSourceDeployment.webhookUrl",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Open Source Deployment Webhook",
          "This webhook is called when a new self-hosted open source deployment registers.",
        ],
      },
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER",
      type: SettingType.String,
      isSecret: true,
      helm: "notifications.webhooks.slack.onCreateUser",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Notifications Webhook (Slack)",
          "This webhook notifies slack when the new user signs up or is created.",
        ],
      },
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT",
      type: SettingType.String,
      isSecret: true,
      helm: "notifications.webhooks.slack.onCreateProject",
      template: {
        value: "",
        comment: [
          "This webhook notifies slack when the new project is created.",
        ],
      },
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT",
      type: SettingType.String,
      isSecret: true,
      helm: "notifications.webhooks.slack.onDeleteProject",
      template: {
        value: "",
        comment: [
          "This webhook notifies slack when the project is deleted, with the feedback the customer gave for deleting it.",
        ],
      },
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE",
      type: SettingType.String,
      isSecret: true,
      helm: "notifications.webhooks.slack.onSubscriptionUpdate",
      template: {
        value: "",
        comment: [
          "This webhook notifies slack when the subscription is updated, and when a project's SMS and call balance or AI balance is refilled or adjusted by a master admin.",
        ],
      },
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK",
      type: SettingType.String,
      isSecret: true,
      helm: "notifications.webhooks.slack.onAiFeedback",
      template: {
        value: "",
        comment: [
          "This webhook notifies slack of each thumbs up or thumbs down people give an answer from OneUptime AI in Microsoft Teams, with what they wrote - reports of wrong or inappropriate answers to act on.",
        ],
      },
    },
    {
      name: "AWS_MARKETPLACE_ACCESS_KEY_ID",
      type: SettingType.String,
      isSecret: true,
      helm: "cloudMarketplace.aws.accessKeyId",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Cloud marketplaces (OneUptime Cloud only - billing must be enabled)",
          "Sell OneUptime on AWS Marketplace, Microsoft Marketplace (Azure) and Google",
          "Cloud Marketplace. A marketplace is offered only when all of its settings",
          "are set. How to set each one up, and the URLs to give each marketplace, is in",
          "packages/Common/Server/Utils/Marketplace/RELEASING.md.",
          "",
          "AWS Marketplace (SaaS, pay as you go). Fulfillment URL:",
          "https://<HOST>/api/marketplace/aws/register. Events: an EventBridge rule for",
          "source aws.agreement-marketplace -> API destination",
          "https://<HOST>/api/marketplace/aws/events, with an API key connection whose",
          "header is x-oneuptime-marketplace-secret and whose value is",
          "AWS_MARKETPLACE_EVENTS_SECRET.",
        ],
      },
    },
    {
      name: "AWS_MARKETPLACE_SECRET_ACCESS_KEY",
      type: SettingType.Secret,
      helm: "cloudMarketplace.aws.secretAccessKey",
      template: {
        value: "",
      },
    },
    {
      name: "AWS_MARKETPLACE_PRODUCT_CODE",
      type: SettingType.String,
      helm: "cloudMarketplace.aws.productCode",
      template: {
        value: "",
      },
    },
    {
      name: "AWS_MARKETPLACE_EVENTS_SECRET",
      type: SettingType.Secret,
      helm: "cloudMarketplace.aws.eventsSecret",
      template: {
        value: "",
      },
    },
    {
      name: "AZURE_MARKETPLACE_TENANT_ID",
      type: SettingType.String,
      helm: "cloudMarketplace.azure.tenantId",
      template: {
        value: "",
        comment: [
          "Microsoft Marketplace (transactable SaaS offer). Landing page:",
          "https://<HOST>/api/marketplace/azure/landing. Connection webhook:",
          "https://<HOST>/api/marketplace/azure/webhook. The tenant and the",
          "single-tenant Entra app named in the offer's Technical configuration.",
        ],
      },
    },
    {
      name: "AZURE_MARKETPLACE_CLIENT_ID",
      type: SettingType.String,
      helm: "cloudMarketplace.azure.clientId",
      template: {
        value: "",
      },
    },
    {
      name: "AZURE_MARKETPLACE_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "cloudMarketplace.azure.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID",
      type: SettingType.String,
      helm: "cloudMarketplace.googleCloud.providerId",
      template: {
        value: "",
        comment: [
          "Google Cloud Marketplace (integrated SaaS). Sign-up URL:",
          "https://<HOST>/api/marketplace/google-cloud/signup. Pub/Sub push endpoint:",
          "https://<HOST>/api/marketplace/google-cloud/events. The service account key",
          "may be the downloaded JSON or the same JSON base64-encoded.",
        ],
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY",
      type: SettingType.Secret,
      helm: "cloudMarketplace.googleCloud.serviceAccountKey",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME",
      type: SettingType.String,
      helm: "cloudMarketplace.googleCloud.serviceName",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC",
      type: SettingType.String,
      helm: "cloudMarketplace.googleCloud.usageMetric",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL",
      type: SettingType.String,
      helm: "cloudMarketplace.googleCloud.pubSubServiceAccountEmail",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE",
      type: SettingType.String,
      helm: "cloudMarketplace.googleCloud.signupAudience",
      template: {
        value: "",
        comment: ["Optional: default to HOST and to the push endpoint's URL."],
      },
    },
    {
      name: "GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE",
      type: SettingType.String,
      helm: "cloudMarketplace.googleCloud.pubSubAudience",
      template: {
        value: "",
      },
    },
    {
      name: "VERCEL_MARKETPLACE_CLIENT_ID",
      type: SettingType.String,
      helm: "cloudMarketplace.vercel.clientId",
      template: {
        value: "",
        comment: [
          "Vercel Marketplace (native integration). Base URL:",
          "https://<HOST>/api/marketplace/vercel. Redirect Login URL:",
          "https://<HOST>/identity/vercel/sso. Webhook URL:",
          "https://<HOST>/api/marketplace/vercel/webhook. Log drain endpoint:",
          "https://<HOST>/telemetry/vercel/v1/logs. The client ID (oac_...) and client",
          "secret are the integration's credentials in Vercel's Integration Console.",
        ],
      },
    },
    {
      name: "VERCEL_MARKETPLACE_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "cloudMarketplace.vercel.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "MARKETING_WEBHOOK_URL",
      type: SettingType.String,
      isSecret: true,
      helm: "marketing.webhook.url",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Marketing conversion webhooks",
          "OneUptime does not store conversions. Signups, plan upgrades/downgrades,",
          "first payments, subscriptions ending and issued enterprise licenses are",
          "POSTed to this endpoint as they happen and kept nowhere afterwards — leave",
          "the URL empty and those moments are simply not measured.",
          "Requests are signed with HMAC-SHA256 over the exact body bytes, hex encoded,",
          "in the x-oneuptime-signature-256 header. Both values are required: a URL set",
          "without a secret is refused rather than sent unsigned.",
          "See Docs/analytics/marketing-event-webhooks.md for the payload structure.",
        ],
      },
    },
    {
      name: "MARKETING_WEBHOOK_SECRET",
      type: SettingType.Secret,
      helm: "marketing.webhook.secret",
      template: {
        value: "",
      },
    },
    {
      name: "AIRTABLE_API_KEY",
      type: SettingType.Secret,
    },
    {
      name: "AIRTABLE_BASE_ID",
      type: SettingType.String,
    },
    {
      name: "ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN",
      type: SettingType.Integer,
      description:
        "The status pages a project on the Free plan may have, where the server bills its projects.",
      defaultValue: "1",
      min: 0,
    },
    {
      name: "ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN",
      type: SettingType.Integer,
      description:
        "The status page subscribers a project on the Free plan may have, where the server bills its projects.",
      defaultValue: "100",
      min: 0,
    },
    {
      name: "ALLOW_BILLING_WITHOUT_ENTERPRISE",
      type: SettingType.Boolean,
      defaultValue: "false",
      isExact: true,
    },
    {
      name: "AVERAGE_PROFILE_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "1024",
      min: 0,
      isMinExcluded: true,
    },
    {
      name: "AVERAGE_PROFILE_SAMPLE_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "512",
      min: 0,
      isMinExcluded: true,
    },
    {
      name: "AVERAGE_SECURITY_EVENT_ROW_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "2048",
      min: 0,
      isMinExcluded: true,
    },
    {
      name: "AVERAGE_SESSION_REPLAY_SESSION_SIZE_IN_BYTES",
      type: SettingType.Number,
      defaultValue: "49152",
      min: 0,
      isMinExcluded: true,
    },
    {
      name: "BILLING_METERED_REPORT_CONCURRENCY",
      type: SettingType.String,
    },
    {
      name: "BILLING_STRIPE_MIN_INTERVAL_MS",
      type: SettingType.String,
    },
    {
      name: "ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY",
      type: SettingType.Secret,
    },
    {
      name: "TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS",
      type: SettingType.Integer,
      defaultValue: "0",
      isAnyNumberForm: true,
      min: 0,
    },
  ] as Array<SettingDefinition>,
};

export default CloudSettings;
