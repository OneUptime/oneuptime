import {
  RequestBodyMaxBytes,
  RequestBodyMaxJsonValues,
} from "../EnvironmentConfig";
import { JsonElementLimits } from "../../Utils/JsonElementCount";

/*
 * HOW MUCH BODY A REQUEST MAY BRING, BY THE ROUTE IT IS FOR (#10183).
 *
 * StartServer reads every request's body before routing, and so before
 * anyone is signed in: whatever a route allows, it allows to anyone. Every
 * route used to take 50 MiB of JSON and parse it whole. 50 MiB of "[],"
 * parses into 17 million empty arrays - three seconds of blocked event loop
 * and 667 MiB of heap, measured on Node 26 - and it gzips to 50 KB.
 *
 * Now a body is held to two things before it is parsed:
 *
 *   - its size, as sent and once inflated (`bytes`);
 *   - how many values its JSON holds, counted over its bytes before
 *     JSON.parse sees them (JsonElementTally) - every value, and the
 *     objects, arrays and strings among them, which JSON.parse makes an
 *     object of its own for.
 *
 * Almost every route takes ORDINARY_REQUEST_BODY_LIMIT: what the Dashboard,
 * the API, the CLI and Terraform send is a record, a query or a few ids.
 * The largest dashboard template is 13 KB and 1,056 values, the largest
 * workflow template 43 KB and 250 (measured), against 1 MiB and 100,000.
 * The routes that take more are listed below, each with why, and so are the
 * few that take less (SMALL_REQUEST_BODY_ROUTES). They match as the App's
 * routers do: in any case, with or without a trailing slash, under every
 * prefix their router is mounted on. A path that is not listed, one no route
 * answers included, is ordinary.
 *
 * A self-hosted server can raise the ordinary limits with
 * REQUEST_BODY_MAX_BYTES and REQUEST_BODY_MAX_JSON_VALUES (EnvironmentConfig),
 * for a client that sends more to a route not listed here. They change no
 * listed route's limit.
 */

export interface RequestBodyLimit extends JsonElementLimits {
  // The most bytes the body may be: as sent, and once a gzip body inflates.
  bytes: number;
}

const KIB: number = 1024;
const MIB: number = 1024 * KIB;

// What the App has always taken, and its ingress (nginx) takes on /api.
export const LARGE_REQUEST_BODY_BYTES: number = 50 * MIB;

/*
 * The JSON values a large body may hold: the limit the compatible endpoints
 * hold their JSON to (COMPATIBLE_JSON_MAX_VALUES). Counted, a body of a
 * million empty objects is refused after its first 3 MiB, in milliseconds;
 * a million values parse in about a tenth of a second.
 */
export const LARGE_REQUEST_BODY_JSON_VALUES: number = 1000000;

export const ORDINARY_REQUEST_BODY_LIMIT: RequestBodyLimit = {
  bytes: RequestBodyMaxBytes,
  values: RequestBodyMaxJsonValues,
  objectsArraysAndStrings: RequestBodyMaxJsonValues,
};

export const LARGE_REQUEST_BODY_LIMIT: RequestBodyLimit = {
  bytes: LARGE_REQUEST_BODY_BYTES,
  values: LARGE_REQUEST_BODY_JSON_VALUES,
  objectsArraysAndStrings: LARGE_REQUEST_BODY_JSON_VALUES,
};

/*
 * A file the Dashboard uploads travels as JSON, one number for each of its
 * bytes (a Buffer's JSON): a 10 MB file is 36 MB of JSON and 10.5 million
 * numbers. Numbers cost JSON.parse a slot in their array and nothing more
 * (50 MiB of a file's numbers parse in a quarter of a second), so they are
 * held only by the size: one number takes at least two bytes. Objects,
 * arrays and strings are held as on any large route.
 */
export const FILE_REQUEST_BODY_LIMIT: RequestBodyLimit = {
  bytes: LARGE_REQUEST_BODY_BYTES,
  values: Math.ceil(LARGE_REQUEST_BODY_BYTES / 2),
  objectsArraysAndStrings: LARGE_REQUEST_BODY_JSON_VALUES,
};

/*
 * A probe's collection of a large vCenter, OpenStack cloud or XCP-ng pool is
 * up to 48 MiB of OTLP metrics (VMWARE_COLLECTION_MAX_PAYLOAD_BYTES,
 * OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES, XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES),
 * about 8 bytes a value: some six million values. A forwarding pod's
 * ClickHouse rows are up to 30 MB a request (TELEMETRY_WRITER_MAX_BODY_BYTES),
 * about 13 bytes a value.
 *
 * Eight million values take JSON.parse about 1.4 s and 490 MiB of heap
 * (Node 26), so only a caller whose key was checked first is held to this
 * (#10222): the routes that take it read their bodies themselves, after
 * that (readsBodyAfterAuthentication).
 */
export const REPORT_REQUEST_BODY_LIMIT: RequestBodyLimit = {
  bytes: LARGE_REQUEST_BODY_BYTES,
  values: 8000000,
  objectsArraysAndStrings: 8000000,
};

/*
 * A limit held by its size alone: as many JSON values as its bytes can hold
 * (one in two bytes, "0,"), so counting them refuses nothing the size lets
 * through. For a route that takes less than an ordinary one, whose size is
 * already the tighter bound.
 */
const heldBySize: (bytes: number) => RequestBodyLimit = (
  bytes: number,
): RequestBodyLimit => {
  return {
    bytes: bytes,
    values: Math.ceil(bytes / 2),
    objectsArraysAndStrings: Math.ceil(bytes / 2),
  };
};

/*
 * The MCP OAuth endpoints' bodies (#10672): the token, revocation and
 * authorization forms, client registration and the consent page's answers,
 * each a handful of short parameters, from anyone. 64 KB, as their own
 * parsers have always held them (OAuthRoutes): now held to it before
 * routing too, whatever the body's encoding.
 */
export const MCP_OAUTH_REQUEST_BODY_LIMIT: RequestBodyLimit = heldBySize(
  64 * KIB,
);

/*
 * The docs' "Was this page helpful?" and "found nothing" reports (#10672):
 * a few dozen bytes, from any reader. 2 KB, as their own parser has always
 * held them (Docs/Index.ts).
 */
export const DOCS_REPORT_REQUEST_BODY_LIMIT: RequestBodyLimit = heldBySize(
  2 * KIB,
);

/*
 * The most an OpAMP AgentToServer may be (#10770). OneUptime's installers
 * do not ask for the collector's component list, and OneUptime turns off
 * the collector's report of the config it runs, so a message is a few
 * kilobytes - tens when a supervisor sends its own merge of the config
 * files, as it does when it starts; this leaves room for a long error
 * message. The ingress lets more than this through
 * (Nginx/default.conf.template), so the 413 is the App's.
 */
export const OPAMP_MESSAGE_MAX_BYTES: number = MIB;

/*
 * OpAMP's body, read once the host's key is right, held to the message's
 * own size (protobuf has no JSON values to count). Its route's reader held
 * it to a large route's 50 MB, and the handler then refused anything over
 * 1 MiB: a key holder could have 50 MB read, or inflated, a request, each
 * refused at 1 MiB.
 */
export const OPAMP_REQUEST_BODY_LIMIT: RequestBodyLimit = heldBySize(
  OPAMP_MESSAGE_MAX_BYTES,
);

export interface RequestBodyRoute {
  /*
   * The paths, as the App receives them: "/" between segments, a ":name"
   * segment for any one segment, and a last segment "*" for the path and
   * everything under it.
   */
  paths: ReadonlyArray<string>;
  limit: RequestBodyLimit;
  /*
   * Set for a route that checks its caller's key before it reads the body
   * (#10222, #10673): StartServer leaves the body unread, and the route
   * reads and parses it itself, held to `limit` once it knows who sent it
   * (Middleware/RequestBodyAfterAuthentication).
   */
  readsBodyAfterAuthentication?: boolean;
  // Why this route takes more, or less, than an ordinary one.
  reason: string;
}

/*
 * The prefixes the App mounts its routers under (App/FeatureSet/*\/Index.ts),
 * "" for the root. App/Tests/Utils/RequestBodyLimitRoutes.test.ts reads them
 * there, so a prefix added to a router is added here too.
 */
export const TELEMETRY_ROUTE_PREFIXES: ReadonlyArray<string> = [
  "/telemetry",
  "",
];
export const PROBE_INGEST_ROUTE_PREFIXES: ReadonlyArray<string> = [
  "/probe-ingest",
  "/ingestor",
  "",
];
export const SERVER_MONITOR_ROUTE_PREFIXES: ReadonlyArray<string> = [
  "/server-monitor-ingest",
  "",
];
export const INCOMING_REQUEST_ROUTE_PREFIXES: ReadonlyArray<string> = [
  "/incoming-request-ingest",
  "",
];
export const IDENTITY_ROUTE_PREFIXES: ReadonlyArray<string> = [
  "/api/identity",
  "",
];

const under: (
  prefixes: ReadonlyArray<string>,
  paths: ReadonlyArray<string>,
) => Array<string> = (
  prefixes: ReadonlyArray<string>,
  paths: ReadonlyArray<string>,
): Array<string> => {
  return prefixes.flatMap((prefix: string): Array<string> => {
    return paths.map((path: string): string => {
      return `${prefix}${path}`;
    });
  });
};

// A model's create and update, as BaseAPI answers them under /api.
const createAndUpdate: (crudPath: string) => Array<string> = (
  crudPath: string,
): Array<string> => {
  return [
    `/api${crudPath}`,
    `/api${crudPath}/:id`,
    `/api${crudPath}/:id/update-item`,
  ];
};

/*
 * The security events collectors, SIEMs and SOAR playbooks send, read once
 * their ingest key is checked (#10795), as the batches below are: each
 * sends its key in a header (x-oneuptime-token), and the route reads the
 * body after it with StartServer's own parsers. StartServer reads no
 * telemetry route's body now: OTLP, session replay, the compatible
 * endpoints, the Vercel log drain and the cloud streams read their own, and
 * the rest read theirs once their key is right.
 */
const SECURITY_EVENTS_INGEST_PATHS: ReadonlyArray<string> = [
  "/security-events/v1/ingest",
];

/*
 * The batches collectors, agents and CI send, read once their ingest key is
 * checked (#10702), as the uploads are: StartServer leaves the body unread,
 * and the route reads it after the key with StartServer's own parsers
 * (RequestBodyAfterAuthentication.readBody), so its handler gets the body
 * it always did. Each client sends its key where the check reads it before
 * the body:
 *
 *   - in a header, x-oneuptime-token: Fluentd's HTTP output and Fluent Bit's
 *     (headers), rsyslog's omhttp and syslog-ng's HTTP destination, the
 *     Kubernetes agent's cost poller, the Android agent, the OneUptime CLI's
 *     dbt upload - and the host collector's OpAMP supervisor, whose message
 *     is held to its own limit (TELEMETRY_OPAMP_PATHS, below);
 *   - as Authorization: Bearer, which the route hands on as that header:
 *     OpenLineage clients (api_key), Pyroscope's push (or Basic);
 *   - in the URL: Airbyte's webhook carries the key itself, Fivetran's names
 *     a key by its id and signs the body with it - the key is looked up from
 *     the URL, and the body read to check the signature only for a key that
 *     is there, and a request that carries one.
 */
const TELEMETRY_KEYED_INGEST_PATHS: ReadonlyArray<string> = [
  "/fluentd/v1/logs",
  "/syslog/v1/logs",
  "/kubernetes-cost/ingest",
  "/change-events/v1/ingest",
  "/openlineage/api/v1/lineage",
  "/dbt/v1/artifacts",
  "/android-agent/v1/log-sessions",
  // Pyroscope's push.v1 protobuf; its /ingest is an upload, above.
  "/pyroscope/push.v1.PusherService/Push",
  "/fivetran/v1/webhook/:ingestionKeyId",
  "/airbyte/v1/webhook/:ingestionKey",
];

/*
 * The uploads, read once their ingest key is checked (#10673): a Pyroscope
 * SDK's profile to /ingest (a multipart form, or the profile itself), source
 * maps from CI (a multipart form), an iOS app's dSYMs (the CLI's JSON, or a
 * multipart form). Each client sends its key in a header - Authorization, as
 * Bearer or Basic, or x-oneuptime-token - and none in the body, so the key is
 * checked first and the body read after, by the route (readUpload).
 */
const TELEMETRY_UPLOAD_PATHS: ReadonlyArray<string> = [
  "/pyroscope/ingest",
  "/source-maps/v1/upload",
  "/dsyms/v1/upload",
];

/*
 * The host collector's OpAMP messages (#10770), read once their ingest key
 * is checked, as the batches above are, but held to an OpAMP message's own
 * size (SMALL_REQUEST_BODY_ROUTES): /telemetry/opamp/v1, where the
 * installers point the supervisor, and /opamp/v1 at the root, where hosts
 * installed before still ask (HOST_COLLECTOR_OPAMP_ROUTE).
 */
const TELEMETRY_OPAMP_PATHS: ReadonlyArray<string> = ["/opamp/v1"];

/*
 * A probe's collections (#10222, #11560, #13605): what one read of a
 * vCenter, an OpenStack cloud, an XCP-ng connection (a Xen Orchestra, or a
 * pool's own XAPI), a storage management server or an agentless host (over
 * SSH, WinRM or SNMP) found - its status, and up to 48 MiB of OTLP metrics.
 * Each route runs PROBE_COLLECTION_MIDDLEWARES
 * (App/FeatureSet/Telemetry/Middleware/ProbeCollectionRequest), which check
 * the probe's key before they read a byte of the body. A collection route
 * left off this list falls under the probe routes' "/probe/*" below: its
 * body is parsed by StartServer before the key is checked, and held to a
 * large route's million values, so a large pool's or vCenter's collection
 * is refused and lost - as the XCP-ng one was (#11560). Every route that
 * runs those middlewares is held to this list by
 * App/Tests/Utils/RequestBodyLimitRoutes.test.ts, and every path here to a
 * route that runs them.
 */
export const PROBE_COLLECTION_PATHS: ReadonlyArray<string> = [
  "/probe/vmware/collection",
  "/probe/openstack/collection",
  "/probe/xcp-ng/collection",
  "/probe/storage-array/collection",
  "/probe/host/collection",
];

export const LARGE_REQUEST_BODY_ROUTES: ReadonlyArray<RequestBodyRoute> = [
  {
    paths: ["/api/file"],
    limit: FILE_REQUEST_BODY_LIMIT,
    reason:
      "A file the Dashboard uploads - an attachment, an image in a note, a logo - travels as JSON, one number for each of its bytes. The Dashboard takes files of up to 10 MB: 36 MB of JSON.",
  },
  {
    paths: under(TELEMETRY_ROUTE_PREFIXES, TELEMETRY_UPLOAD_PATHS),
    limit: LARGE_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "A Pyroscope profile, source maps from CI and an iOS app's dSYMs are uploads of up to 50 MB, as a multipart form or not, gzip-compressed or not. Each client sends its ingest key in a header, which is checked before a byte of the body is read: a request without the right key is refused with its body unread.",
  },
  {
    paths: under(TELEMETRY_ROUTE_PREFIXES, TELEMETRY_KEYED_INGEST_PATHS),
    limit: LARGE_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "Batches of logs, events, profiles and dbt artifacts that collectors, agents and CI send, gzip-compressed or not, under /telemetry and at the root, as the ingress forwards each. Each client sends its ingest key in a header or the URL, which is checked before a byte of the body is read: a request without the right key is refused with its body unread.",
  },
  {
    paths: under(PROBE_INGEST_ROUTE_PREFIXES, PROBE_COLLECTION_PATHS),
    limit: REPORT_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "A probe's collection of a vCenter, an OpenStack cloud, an XCP-ng connection (a Xen Orchestra or a pool's own XAPI), the storage arrays behind a storage management server (a Unisphere for PowerMax) or an agentless host (polled over SSH, WinRM or SNMP) is up to 48 MiB of OTLP metrics: millions of values, and a refused collection is lost. The probe's key is checked first, from its headers or from the first few kilobytes of its report, and a collection whose probe is not known by then is refused with the rest of it unread.",
  },
  {
    paths: ["/telemetry-writer/insert"],
    limit: REPORT_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "A forwarding pod's ClickHouse rows are up to 30 MB a request: millions of values, and refused rows are lost. The cluster key, in a header, is checked before the body is read.",
  },
  {
    paths: ["/probe-ingest/*", "/ingestor/*", "/probe/*"],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "What probes report: a synthetic monitor's screenshots (up to 50 MB a run), packet captures (up to 25 MB), SNMP walks, discovery scans and data store scans.",
  },
  {
    // Under /probe-ingest too, which the entry above takes.
    paths: ["/incoming-email/*"],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "An inbound email of up to 50 MB, attachments included, as its provider delivers it.",
  },
  {
    paths: under(SERVER_MONITOR_ROUTE_PREFIXES, ["/server-monitor/*"]),
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "The infrastructure agent's report on a host: every process, disk and network interface it has.",
  },
  {
    paths: under(INCOMING_REQUEST_ROUTE_PREFIXES, ["/incoming-request/*"]),
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "Whatever a system sends to an incoming request monitor (nginx sends /heartbeat here too). Bodies of up to 50 MB are documented as accepted.",
  },
  {
    paths: under(TELEMETRY_ROUTE_PREFIXES, SECURITY_EVENTS_INGEST_PATHS),
    limit: LARGE_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "Batches of security events that collectors, SIEMs and SOAR playbooks send, gzip-compressed or not, under /telemetry and at the root, as the ingress forwards each. Each sends its ingest key in a header, which is checked before a byte of the body is read: a request without the right key is refused with its body unread.",
  },
  {
    paths: ["/workflow/*", "/api/huntress/webhook/*"],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "A workflow's webhook trigger takes whatever the system that calls it sends, Huntress's incident reports among them, and the builder saves a workflow's whole graph, its code steps and all.",
  },
  {
    paths: [
      "/runbook/*",
      "/runner-ingest/*",
      "/runbook-agent-ingest/*",
      "/kubernetes-ai-agent-ingest/*",
      "/resource-ai-agent-ingest/*",
      "/api/ai-agent-data/*",
      "/api/ai-agent-task/*",
      "/api/ai-agent-task-log/*",
    ],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "Runners and agents report a job's result with the output of its commands, and the Runner's code agent sends model prompts as large as the model's context window, with the code they hold.",
  },
  {
    paths: ["/api/notification/*"],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "OneUptime's own services send every email, SMS, call, chat message and outgoing webhook through these routes: an email carries the whole note or announcement it tells of. A refused one is a notification lost.",
  },
  {
    paths: [
      "/api/form/public/:shareKey/submit",
      "/api/form/custom-domain/submit",
    ],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "A form submission carries its files, base64-encoded: up to 20 MB of them.",
  },
  {
    paths: [
      "/api/tool-import/upload",
      "/api/security-watchlist/import",
      "/api/incident-video-call/:callId/transcript",
    ],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "Files read in the browser and sent as text: another tool's export (up to 10 MB), a watchlist's values (up to 4 MB) and a call's transcript (up to 5 MB).",
  },
  {
    paths: [
      ...createAndUpdate("/status-page"),
      ...createAndUpdate("/status-page-subscriber-notification-template"),
      ...createAndUpdate("/dashboard"),
    ],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "A status page's custom HTML, CSS and JavaScript, an email template's HTML and a dashboard's widgets have no length limit, and may hold images and fonts inline.",
  },
  {
    paths: under(IDENTITY_ROUTE_PREFIXES, ["/scim/*", "/status-page-scim/*"]),
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "An identity provider provisions a group with all of its members in one request.",
  },
  {
    paths: [
      "/api/github/webhook",
      "/api/gitlab/webhook",
      "/api/gitlab/webhook/:codeRepositoryId",
      "/api/forgejo/webhook",
      "/api/forgejo/webhook/:codeRepositoryId",
      "/api/gitea/webhook",
      "/api/gitea/webhook/:codeRepositoryId",
      "/api/billing/webhook",
    ],
    limit: LARGE_REQUEST_BODY_LIMIT,
    reason:
      "GitHub, GitLab, Forgejo, and Gitea send webhook payloads of up to 25 MB, and Stripe states no limit for an event: one refused is retried for days, then lost.",
  },
  {
    paths: ["/api/status-page/custom-domain-readiness/:proof"],
    limit: LARGE_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "The address check sends a body of 5 MB, then 50 MB, through the proxy in front of OneUptime, to learn whether the proxy lets that much through (#12976). The route counts the bytes and keeps none, and only with a proof made within minutes, signed with a key only this installation holds, which is checked before a byte of the body is read: a request without one is refused with its body unread.",
  },
];

/*
 * THE ROUTES THAT TAKE NO MORE THAN AN ORDINARY ONE, EACH HELD TO A LIMIT
 * OF ITS OWN (#10672, #10770). StartServer holds the MCP OAuth endpoints and
 * the docs' reports to theirs before routing, as it holds every route to its
 * limit, and OpAMP's reader holds a host's message to its own once the
 * host's key is right (readsBodyAfterAuthentication). Either way a body sent
 * as it is past the limit is refused unread (its Content-Length, or at the
 * chunk that passes it), a gzip one as it is sent or inflates past it, each
 * answered alike. The MCP and docs routes' own parsers held only a gzip body
 * to it - StartServer had parsed an uncompressed one at the ordinary 1 MB
 * and 100,000 values first - so the same 100 KB form was refused gzipped and
 * parsed sent as it is. REQUEST_BODY_MAX_BYTES does not raise these: they
 * are no ordinary routes.
 */
export const SMALL_REQUEST_BODY_ROUTES: ReadonlyArray<RequestBodyRoute> = [
  {
    paths: ["/mcp/oauth/*"],
    limit: MCP_OAUTH_REQUEST_BODY_LIMIT,
    reason:
      "The MCP OAuth endpoints - the token, revocation and authorization forms, client registration, the consent page - take a handful of short parameters, from anyone, so no one makes the server read more to find that out.",
  },
  {
    paths: ["/docs/feedback", "/docs/search/found-nothing"],
    limit: DOCS_REPORT_REQUEST_BODY_LIMIT,
    reason:
      'The docs\' "Was this page helpful?" and "found nothing" reports are a few dozen bytes each, from any reader of the docs.',
  },
  {
    paths: under(TELEMETRY_ROUTE_PREFIXES, TELEMETRY_OPAMP_PATHS),
    limit: OPAMP_REQUEST_BODY_LIMIT,
    readsBodyAfterAuthentication: true,
    reason:
      "The host collector's OpAMP supervisor posts a message of a few kilobytes, and never more than 1 MiB, gzip-compressed or not, with its ingest key in a header, which is checked before a byte of the body is read: a request without the right key is refused with its body unread, and one over 1 MiB with no more of it read.",
  },
];

interface CompiledPattern {
  segments: Array<string>;
  // A last segment "*": the path and everything under it.
  isPrefix: boolean;
  limit: RequestBodyLimit;
  readsBodyAfterAuthentication: boolean;
  // The more literal segments, the more specific: it wins.
  specificity: number;
}

// The segments of a path, in lower case, without empty ones.
const segmentsOf: (path: string) => Array<string> = (
  path: string,
): Array<string> => {
  return path
    .toLowerCase()
    .split("/")
    .filter((segment: string): boolean => {
      return segment.length > 0;
    });
};

const compile: (
  routes: ReadonlyArray<RequestBodyRoute>,
) => Map<string, Array<CompiledPattern>> = (
  routes: ReadonlyArray<RequestBodyRoute>,
): Map<string, Array<CompiledPattern>> => {
  const byFirstSegment: Map<string, Array<CompiledPattern>> = new Map();

  for (const route of routes) {
    for (const path of route.paths) {
      const segments: Array<string> = segmentsOf(path);
      const isPrefix: boolean = segments[segments.length - 1] === "*";

      if (isPrefix) {
        segments.pop();
      }

      const literalSegments: number = segments.filter(
        (segment: string): boolean => {
          return !segment.startsWith(":");
        },
      ).length;

      const pattern: CompiledPattern = {
        segments: segments,
        isPrefix: isPrefix,
        limit: route.limit,
        readsBodyAfterAuthentication: Boolean(
          route.readsBodyAfterAuthentication,
        ),
        // An exact path wins over a prefix of as many segments.
        specificity: literalSegments * 2 + (isPrefix ? 0 : 1),
      };

      const first: string = segments[0] || "";
      const patterns: Array<CompiledPattern> = byFirstSegment.get(first) || [];
      patterns.push(pattern);
      byFirstSegment.set(first, patterns);
    }
  }

  return byFirstSegment;
};

const PATTERNS_BY_FIRST_SEGMENT: Map<string, Array<CompiledPattern>> = compile([
  ...LARGE_REQUEST_BODY_ROUTES,
  ...SMALL_REQUEST_BODY_ROUTES,
]);

const matches: (
  pattern: CompiledPattern,
  segments: Array<string>,
) => boolean = (pattern: CompiledPattern, segments: Array<string>): boolean => {
  if (
    pattern.isPrefix
      ? segments.length < pattern.segments.length
      : segments.length !== pattern.segments.length
  ) {
    return false;
  }

  return pattern.segments.every((segment: string, index: number): boolean => {
    return segment.startsWith(":") || segment === segments[index];
  });
};

// The most specific listed path a request's path is, or null for none.
const findPattern: (path: string) => CompiledPattern | null = (
  path: string,
): CompiledPattern | null => {
  const segments: Array<string> = segmentsOf(path || "");

  let best: CompiledPattern | null = null;

  for (const pattern of PATTERNS_BY_FIRST_SEGMENT.get(segments[0] || "") ||
    []) {
    if (
      matches(pattern, segments) &&
      (!best || pattern.specificity > best.specificity)
    ) {
      best = pattern;
    }
  }

  return best;
};

// The limit a request's body is held to: by its path, before routing.
export const getRequestBodyLimit: (path: string) => RequestBodyLimit = (
  path: string,
): RequestBodyLimit => {
  const pattern: CompiledPattern | null = findPattern(path);

  return pattern ? pattern.limit : ORDINARY_REQUEST_BODY_LIMIT;
};

/*
 * Whether a request's route reads its body itself, to check who sent it
 * before the body is parsed, so StartServer leaves the body unread
 * (RequestBodyRoute's readsBodyAfterAuthentication). Matched as
 * getRequestBodyLimit matches: in any case, with or without a trailing
 * slash, under every prefix the route's router is mounted on.
 */
export const readsBodyAfterAuthentication: (path: string) => boolean = (
  path: string,
): boolean => {
  return Boolean(findPattern(path)?.readsBodyAfterAuthentication);
};

export default getRequestBodyLimit;
