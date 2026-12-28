/*
 * THE OTHER COMPANIES' PRODUCTS ONEUPTIME SHOWS BY THEIR OWN MARK.
 *
 * Wherever the product names a service someone connects, sends to, imports
 * from or instruments with - Google Cloud Storage in the audit log export,
 * Slack on a workspace page, PagerDuty in Import from another tool, Python
 * in the telemetry guide - it shows that service's official mark next to its
 * name, so it is recognised at a glance. A generic thing (a webhook, syslog,
 * any S3-compatible storage) keeps a generic icon.
 *
 * Every mark is drawn as an icon is: an inline SVG in one colour, the colour
 * of the icons around it (currentColor), so it sits with OneUptime's own
 * icons in the light and the dark theme. Never an image, never in the
 * brand's colours. How each value is drawn - its own mark, its maker's mark,
 * or one of OneUptime's icons where the brand's rules allow no logo in a
 * product like this - is in ProviderLogoMarks.ts; where each mark comes
 * from, and the brand's rules, in this folder's README.
 *
 * React-free and free of the drawings themselves, so catalogs the server
 * reads too (audit log destinations, security connectors, cloud and AI
 * connections) can name a logo.
 */
enum ProviderLogo {
  // Storage
  AmazonS3 = "amazon-s3",
  GoogleCloudStorage = "google-cloud-storage",
  AzureBlobStorage = "azure-blob-storage",
  Cloudflare = "cloudflare",
  Backblaze = "backblaze",
  Wasabi = "wasabi",
  MinIO = "minio",

  // Security
  MicrosoftSentinel = "microsoft-sentinel",
  MicrosoftDefender = "microsoft-defender",
  CrowdStrike = "crowdstrike",
  Splunk = "splunk",
  Elastic = "elastic",
  AwsSecurityHub = "aws-security-hub",
  Okta = "okta",
  GoogleSecurityOperations = "google-security-operations",
  MicrosoftEntraId = "microsoft-entra-id",
  GoogleWorkspace = "google-workspace",
  CrowdSec = "crowdsec",
  NeuVector = "neuvector",

  // Clouds
  Aws = "aws",
  Azure = "azure",
  GoogleCloud = "google-cloud",

  // AI
  OpenAI = "openai",
  Anthropic = "anthropic",
  AzureOpenAI = "azure-openai",
  AmazonBedrock = "amazon-bedrock",
  GoogleVertexAI = "google-vertex-ai",
  Claude = "claude",
  Cursor = "cursor",
  MicrosoftCopilot = "microsoft-copilot",
  Groq = "groq",
  MistralAI = "mistral-ai",
  Ollama = "ollama",

  // Calendars and networks
  GoogleCalendar = "google-calendar",
  // Cisco Meraki: Meraki is Cisco's, and is shown by Cisco's logo.
  Cisco = "cisco",

  // Video calls and chat
  Zoom = "zoom",
  GoogleMeet = "google-meet",
  MicrosoftTeams = "microsoft-teams",
  Slack = "slack",
  Discord = "discord",
  Telegram = "telegram",
  Mattermost = "mattermost",
  Matrix = "matrix",

  // On-call, incident, uptime and status page tools
  Opsgenie = "opsgenie",
  PagerDuty = "pagerduty",
  IncidentIo = "incident-io",
  Grafana = "grafana",
  AtlassianStatuspage = "atlassian-statuspage",
  BetterStack = "better-stack",
  Pingdom = "pingdom",
  UptimeKuma = "uptime-kuma",
  UptimeRobot = "uptimerobot",
  StatusCake = "statuscake",

  // Telemetry: the standard, its collectors, and the languages it instruments
  OpenTelemetry = "opentelemetry",
  FluentBit = "fluent-bit",
  Fluentd = "fluentd",
  Kubernetes = "kubernetes",
  // The operating system of the Android devices the Android agent reports as hosts.
  Android = "android",
  NodeJs = "nodejs",
  Python = "python",
  Go = "go",
  Java = "java",
  DotNet = "dotnet",
  Rust = "rust",
  Php = "php",
  Ruby = "ruby",
  Elixir = "elixir",
  CPlusPlus = "cplusplus",
  Swift = "swift",
  React = "react",
  Angular = "angular",
  // The frameworks and runtimes the OpenTelemetry guides are written for
  Express = "express",
  NestJs = "nestjs",
  NextJs = "nextjs",
  Fastify = "fastify",
  Koa = "koa",
  Hapi = "hapi",
  Bun = "bun",
  Deno = "deno",
  Django = "django",
  Flask = "flask",
  FastAPI = "fastapi",
  Celery = "celery",
  SpringBoot = "spring-boot",
  Quarkus = "quarkus",
  Kotlin = "kotlin",
  Ktor = "ktor",
  Gin = "gin",
  Rails = "rails",
  Sinatra = "sinatra",
  Sidekiq = "sidekiq",
  Slim = "slim",
  ActixWeb = "actix-web",
  Phoenix = "phoenix",

  // The tools the website compares OneUptime with, beside the ones above
  Datadog = "datadog",
  NewRelic = "new-relic",
  Dynatrace = "dynatrace",
  Sentry = "sentry",
  Instatus = "instatus",
  Prometheus = "prometheus",

  /*
   * Drawn by the icon set (Common/UI/Components/Icon) and the code pages:
   * the chat apps and infrastructure the side menus and buttons name, and
   * the places a repository can be hosted.
   */
  WhatsApp = "whatsapp",
  Docker = "docker",
  Terraform = "terraform",
  Crossplane = "crossplane",
  Proxmox = "proxmox",
  Ceph = "ceph",
  GitHub = "github",
  GitLab = "gitlab",
  Forgejo = "forgejo",
  Gitea = "gitea",
  Git = "git",
}

export default ProviderLogo;

/*
 * The name each logo is read out as (its image's accessible name): the
 * product's own name, as its maker writes it. A product name is a brand,
 * never translated.
 */
export const PROVIDER_LOGO_NAMES: Readonly<Record<ProviderLogo, string>> = {
  [ProviderLogo.AmazonS3]: "Amazon S3",
  [ProviderLogo.GoogleCloudStorage]: "Google Cloud Storage",
  [ProviderLogo.AzureBlobStorage]: "Azure Blob Storage",
  [ProviderLogo.Cloudflare]: "Cloudflare",
  [ProviderLogo.Backblaze]: "Backblaze",
  [ProviderLogo.Wasabi]: "Wasabi",
  [ProviderLogo.MinIO]: "MinIO",
  [ProviderLogo.MicrosoftSentinel]: "Microsoft Sentinel",
  [ProviderLogo.MicrosoftDefender]: "Microsoft Defender",
  [ProviderLogo.CrowdStrike]: "CrowdStrike",
  [ProviderLogo.Splunk]: "Splunk",
  [ProviderLogo.Elastic]: "Elastic",
  [ProviderLogo.AwsSecurityHub]: "AWS Security Hub",
  [ProviderLogo.Okta]: "Okta",
  [ProviderLogo.GoogleSecurityOperations]: "Google Security Operations",
  [ProviderLogo.MicrosoftEntraId]: "Microsoft Entra ID",
  [ProviderLogo.GoogleWorkspace]: "Google Workspace",
  [ProviderLogo.CrowdSec]: "CrowdSec",
  [ProviderLogo.NeuVector]: "NeuVector",
  [ProviderLogo.Aws]: "Amazon Web Services",
  [ProviderLogo.Azure]: "Microsoft Azure",
  [ProviderLogo.GoogleCloud]: "Google Cloud",
  [ProviderLogo.OpenAI]: "OpenAI",
  [ProviderLogo.Anthropic]: "Anthropic",
  [ProviderLogo.AzureOpenAI]: "Azure OpenAI",
  [ProviderLogo.AmazonBedrock]: "Amazon Bedrock",
  [ProviderLogo.GoogleVertexAI]: "Vertex AI",
  [ProviderLogo.Claude]: "Claude",
  [ProviderLogo.Cursor]: "Cursor",
  [ProviderLogo.MicrosoftCopilot]: "Microsoft Copilot",
  [ProviderLogo.Groq]: "Groq",
  [ProviderLogo.MistralAI]: "Mistral AI",
  [ProviderLogo.Ollama]: "Ollama",
  [ProviderLogo.GoogleCalendar]: "Google Calendar",
  [ProviderLogo.Cisco]: "Cisco",
  [ProviderLogo.Zoom]: "Zoom",
  [ProviderLogo.GoogleMeet]: "Google Meet",
  [ProviderLogo.MicrosoftTeams]: "Microsoft Teams",
  [ProviderLogo.Slack]: "Slack",
  [ProviderLogo.Discord]: "Discord",
  [ProviderLogo.Telegram]: "Telegram",
  [ProviderLogo.Mattermost]: "Mattermost",
  [ProviderLogo.Matrix]: "Matrix",
  [ProviderLogo.Opsgenie]: "Opsgenie",
  [ProviderLogo.PagerDuty]: "PagerDuty",
  [ProviderLogo.IncidentIo]: "incident.io",
  [ProviderLogo.Grafana]: "Grafana",
  [ProviderLogo.AtlassianStatuspage]: "Statuspage",
  [ProviderLogo.BetterStack]: "Better Stack",
  [ProviderLogo.Pingdom]: "Pingdom",
  [ProviderLogo.UptimeKuma]: "Uptime Kuma",
  [ProviderLogo.UptimeRobot]: "UptimeRobot",
  [ProviderLogo.StatusCake]: "StatusCake",
  [ProviderLogo.OpenTelemetry]: "OpenTelemetry",
  [ProviderLogo.FluentBit]: "Fluent Bit",
  [ProviderLogo.Fluentd]: "Fluentd",
  [ProviderLogo.Kubernetes]: "Kubernetes",
  [ProviderLogo.Android]: "Android",
  [ProviderLogo.NodeJs]: "Node.js",
  [ProviderLogo.Python]: "Python",
  [ProviderLogo.Go]: "Go",
  [ProviderLogo.Java]: "Java",
  [ProviderLogo.DotNet]: ".NET",
  [ProviderLogo.Rust]: "Rust",
  [ProviderLogo.Php]: "PHP",
  [ProviderLogo.Ruby]: "Ruby",
  [ProviderLogo.Elixir]: "Elixir",
  [ProviderLogo.CPlusPlus]: "C++",
  [ProviderLogo.Swift]: "Swift",
  [ProviderLogo.React]: "React",
  [ProviderLogo.Angular]: "Angular",
  [ProviderLogo.Express]: "Express",
  [ProviderLogo.NestJs]: "NestJS",
  [ProviderLogo.NextJs]: "Next.js",
  [ProviderLogo.Fastify]: "Fastify",
  [ProviderLogo.Koa]: "Koa",
  [ProviderLogo.Hapi]: "hapi",
  [ProviderLogo.Bun]: "Bun",
  [ProviderLogo.Deno]: "Deno",
  [ProviderLogo.Django]: "Django",
  [ProviderLogo.Flask]: "Flask",
  [ProviderLogo.FastAPI]: "FastAPI",
  [ProviderLogo.Celery]: "Celery",
  [ProviderLogo.SpringBoot]: "Spring Boot",
  [ProviderLogo.Quarkus]: "Quarkus",
  [ProviderLogo.Kotlin]: "Kotlin",
  [ProviderLogo.Ktor]: "Ktor",
  [ProviderLogo.Gin]: "Gin",
  [ProviderLogo.Rails]: "Ruby on Rails",
  [ProviderLogo.Sinatra]: "Sinatra",
  [ProviderLogo.Sidekiq]: "Sidekiq",
  [ProviderLogo.Slim]: "Slim",
  [ProviderLogo.ActixWeb]: "Actix Web",
  [ProviderLogo.Phoenix]: "Phoenix",
  [ProviderLogo.Datadog]: "Datadog",
  [ProviderLogo.NewRelic]: "New Relic",
  [ProviderLogo.Dynatrace]: "Dynatrace",
  [ProviderLogo.Sentry]: "Sentry",
  [ProviderLogo.Instatus]: "Instatus",
  [ProviderLogo.Prometheus]: "Prometheus",
  [ProviderLogo.WhatsApp]: "WhatsApp",
  [ProviderLogo.Docker]: "Docker",
  [ProviderLogo.Terraform]: "Terraform",
  [ProviderLogo.Crossplane]: "Crossplane",
  [ProviderLogo.Proxmox]: "Proxmox",
  [ProviderLogo.Ceph]: "Ceph",
  [ProviderLogo.GitHub]: "GitHub",
  [ProviderLogo.GitLab]: "GitLab",
  [ProviderLogo.Forgejo]: "Forgejo",
  [ProviderLogo.Gitea]: "Gitea",
  [ProviderLogo.Git]: "Git",
};

export const ALL_PROVIDER_LOGOS: ReadonlyArray<ProviderLogo> = Object.values(
  ProviderLogo,
) as Array<ProviderLogo>;

export function isProviderLogo(value: unknown): value is ProviderLogo {
  return (
    typeof value === "string" &&
    (ALL_PROVIDER_LOGOS as ReadonlyArray<string>).includes(value)
  );
}

// The name a logo is read out as; empty for anything that is not one.
export function getProviderLogoName(
  logo: ProviderLogo | string | undefined,
): string {
  return isProviderLogo(logo) ? PROVIDER_LOGO_NAMES[logo] : "";
}
