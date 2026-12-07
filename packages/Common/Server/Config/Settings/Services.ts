import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../Types/Configuration/Setting";

const ServicesSettings: SettingGroupDefinition = {
  id: "services",
  title: "OneUptime's services inside Docker",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "SERVER_APP_HOSTNAME",
      type: SettingType.String,
      defaultValue: "localhost",
      template: {
        value: "app",
        comment: [
          "Hostnames and ports of OneUptime's services inside Docker. Usually they",
          "do not need to change.",
        ],
      },
    },
    {
      name: "APP_PORT",
      type: SettingType.String,
      defaultValue: "80",
      readBy: [SettingReader.App, SettingReader.Runner],
      template: {
        value: "3002",
      },
    },
    {
      name: "TEST_SERVER_PORT",
      type: SettingType.String,
      template: {
        value: "3800",
      },
    },
    {
      name: "HOME_PORT",
      type: SettingType.String,
      defaultValue: "80",
      template: {
        value: "1444",
      },
    },
    {
      name: "NGINX_LISTEN_ADDRESS",
      type: SettingType.String,
      readBy: [SettingReader.Ingress],
      helm: "nginx.listenAddress",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Where the ingress listens inside its container. Left empty, it listens on",
          "every IPv4 and IPv6 address it has. To listen on one address only, name it:",
          "IPv4 only:",
          "NGINX_LISTEN_ADDRESS=0.0.0.0:",
          "IPv6 only:",
          "NGINX_LISTEN_ADDRESS=[::]:",
          "NGINX_LISTEN_OPTIONS are options of the listening socket, such as",
          "backlog=4096.",
        ],
      },
    },
    {
      name: "NGINX_LISTEN_OPTIONS",
      type: SettingType.String,
      readBy: [SettingReader.Ingress],
      helm: "nginx.listenOptions",
      template: {
        value: "",
      },
    },
    {
      name: "NGINX_HTTP2",
      type: SettingType.Enum,
      values: ["on", "off"],
      isExact: true,
      readBy: [SettingReader.Ingress],
      helm: "nginx.http2",
      template: {
        value: "on",
        isNewBlock: true,
        comment: [
          "HTTP/2 for HOST on the ingress's HTTPS port, which it serves itself only with",
          "PROVISION_SSL=true or your own certificate (SSL_CERTIFICATE_FILE), and on",
          "ONEUPTIME_OTLP_GRPC_PORT. OTLP over gRPC to HOST needs it. off turns it off",
          "there, and changes nothing else: OTLP over gRPC to HOST stops, while OTLP",
          "over HTTP and browsers keep working over HTTP/1.1. Turn it off when nginx",
          "fixes a vulnerability in HTTP/2 and you cannot upgrade OneUptime yet;",
          "upgrading is the fix. See https://oneuptime.com/docs/self-hosted/hardening",
        ],
      },
    },
    {
      name: "NGINX_WORKER_PROCESSES",
      type: SettingType.String,
      readBy: [SettingReader.Ingress],
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "nginx's worker processes in the ingress, a number or auto. Empty, it starts",
          "one for each CPU core the ingress may use, about 7 MiB each;",
          "docker-compose.low-ram.yml holds it to 2. See",
          "https://oneuptime.com/docs/installation/docker-compose",
        ],
      },
    },
    {
      name: "NGINX_UPSTREAM_KEEPALIVE",
      type: SettingType.Boolean,
      isExact: true,
      readBy: [SettingReader.Ingress],
      helm: "nginx.upstreamKeepalive.enabled",
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "The ingress's connections to the app. true: nginx keeps them open and sends",
          "the next request on one of them, rather than open a connection for every",
          "request. Each nginx worker keeps up to NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS",
          "idle ones for the app's API, and as many for telemetry. nginx looks the",
          "app's address up again every 30 seconds, so it follows the app to a new",
          "address when the app's container is recreated. false opens a connection for",
          "every request.",
        ],
      },
    },
    {
      name: "NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS",
      type: SettingType.Integer,
      readBy: [SettingReader.Ingress],
      helm: "nginx.upstreamKeepalive.connections",
      template: {
        value: "16",
      },
    },
    {
      name: "NGINX_STATUS_PAGE_PROXY_CACHE",
      type: SettingType.Boolean,
      isExact: true,
      readBy: [SettingReader.Ingress],
      helm: "nginx.statusPageProxyCache.enabled",
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "The status page micro-cache. The ingress keeps what the app answers about a",
          "status page that is open to everyone - its overview, summary, settings, badge",
          "and lists - for the seconds the app's Cache-Control allows, answers the next",
          "visitors itself, and keeps serving it while the app restarts or fails.",
          "Nothing of a page that is not open to everyone (private, behind a password or",
          "single sign-on, or with an IP allowlist) is kept but its embedded status",
          "badge, which anyone with the badge's link may see. false turns it off.",
        ],
      },
    },
    {
      name: "NGINX_EDGE_RATE_LIMIT",
      type: SettingType.Boolean,
      isExact: true,
      readBy: [SettingReader.Ingress],
      helm: "nginx.edgeRateLimit.enabled",
      template: {
        value: "false",
        isNewBlock: true,
        comment: [
          "Rate limiting of the public status page and dashboard APIs at the ingress:",
          "NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND requests a second per visitor",
          "address, and up to NGINX_EDGE_RATE_LIMIT_BURST more at once, then 429.",
          "Off unless true: nginx counts by the address the ingress accepted the",
          "connection from, and behind a proxy or load balancer that hides the",
          "visitor's own address, every visitor shares one limit.",
        ],
      },
    },
    {
      name: "NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND",
      type: SettingType.Integer,
      readBy: [SettingReader.Ingress],
      helm: "nginx.edgeRateLimit.requestsPerSecond",
      template: {
        value: "60",
      },
    },
    {
      name: "NGINX_EDGE_RATE_LIMIT_BURST",
      type: SettingType.Integer,
      readBy: [SettingReader.Ingress],
      helm: "nginx.edgeRateLimit.burst",
      template: {
        value: "120",
      },
    },
    {
      name: "SERVER_HOME_HOSTNAME",
      type: SettingType.String,
      defaultValue: "localhost",
    },
  ] as Array<SettingDefinition>,
};

export default ServicesSettings;
