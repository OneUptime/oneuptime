import { listProductFiles } from "../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../Helpers/TagStripScan";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * Every route of the product that takes OneUptime's cluster key, read from
 * the source: a router call (get, post, put, patch, delete, all, use) that
 * hands it ClusterKeyAuthorization's check, isAuthorizedServiceMiddleware
 * (the key in a request header). No Runner registers with the cluster key:
 * the check that let the shared Runner do so is gone with that Runner.
 *
 * The over-HTTP suites in App (Tests/ClusterKey/ClusterKeyRoutesOverHttp.test.ts
 * and WrongClusterKeysOverHttp.test.ts) hold their own lists of routes to
 * this one, so a new route that takes the cluster key is noticed: one sends
 * every value this repository ships to every route, the other too many
 * different wrong keys. ClusterKeyGuard checks every use of a check is such a
 * route, and that each route is called by OneUptime's own code
 * (CLUSTER_KEY_ROUTE_CALLERS below) or by one of the installation's own
 * tools that run on the server (CLUSTER_KEY_ROUTE_TOOL_CALLERS).
 */

export interface ClusterKeyRoute {
  // The file, from the repository root.
  file: string;
  // The router method, upper-cased (GET, POST, ...).
  method: string;
  // The source text of the path argument, as written.
  path: string;
  // The check the route is handed (one of CLUSTER_KEY_MIDDLEWARES).
  middleware: string;
}

export interface ClusterKeyMiddlewareUse {
  file: string;
  line: number;
  // The check used (one of CLUSTER_KEY_MIDDLEWARES).
  middleware: string;
  // Whether this use is an argument of a router call (a route).
  isRouteArgument: boolean;
}

// The key in a request header: every route that takes the cluster key.
export const SERVICE_MIDDLEWARE: string = "isAuthorizedServiceMiddleware";

export const CLUSTER_KEY_MIDDLEWARES: Array<string> = [SERVICE_MIDDLEWARE];

const ROUTER_METHODS: Array<string> = [
  "get",
  "post",
  "put",
  "patch",
  "delete",
  "all",
  "use",
];

const CODE_FILE: RegExp = /\.(?:ts|tsx)$/;

const MIDDLEWARE_OBJECT: string = "ClusterKeyAuthorization";

const NOTIFICATION_API: string = "packages/App/FeatureSet/Notification/API";

/*
 * Who calls each cluster-key route: the product file that presents the key
 * to it, and the address it calls, as that file writes it. A route takes
 * the cluster key only because one of OneUptime's own services calls it;
 * a route nothing calls is removed, and a caller presents the key to these
 * routes alone.
 */
export interface ClusterKeyRouteCaller {
  route: {
    file: string;
    method: string;
    path: string;
  };
  // The file that calls it, from the repository root.
  caller: string;
  // What in the caller's code names the address it calls.
  calls: string;
}

export const CLUSTER_KEY_ROUTE_CALLERS: Array<ClusterKeyRouteCaller> = [
  {
    route: {
      file: `${NOTIFICATION_API}/Call.ts`,
      method: "POST",
      path: '"/make-call"',
    },
    caller: "packages/Common/Server/Services/CallService.ts",
    calls: '"/api/notification/call/make-call"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/CallAndSmsGateway.ts`,
      method: "POST",
      path: '"/test"',
    },
    caller: "packages/Common/Server/Utils/CallAndSmsGatewayTest.ts",
    calls: '"/api/notification/call-and-sms-gateway/test"',
  },
  /*
   * The Enterprise Edition's custom channels: core hands each request to
   * the route ee/ serves, under "/api".
   */
  {
    route: {
      file: "ee/Server/CustomNotificationChannels/API/CustomChannelSendAPI.ts",
      method: "POST",
      path: "CUSTOM_CHANNEL_SEND_PATH",
    },
    caller:
      "packages/Common/Server/Services/CustomNotificationChannelDeliveryService.ts",
    calls: '"/api/notification/custom-channel/send"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/Mail.ts`,
      method: "POST",
      path: '"/send"',
    },
    caller: "packages/Common/Server/Services/MailService.ts",
    calls: '"/api/notification/email/send"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/PhoneNumber.ts`,
      method: "POST",
      path: '"/internal/release"',
    },
    caller: "packages/Common/Server/Utils/IncomingCallPhoneNumber.ts",
    calls: '"/api/notification/phone-number/internal/release"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/SMS.ts`,
      method: "POST",
      path: '"/send"',
    },
    caller: "packages/Common/Server/Services/SmsService.ts",
    calls: '"/api/notification/sms/send"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/Telegram.ts`,
      method: "POST",
      path: '"/send"',
    },
    caller: "packages/Common/Server/Services/TelegramService.ts",
    calls: '"/api/notification/telegram/send"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/Webhook.ts`,
      method: "POST",
      path: '"/send"',
    },
    caller: "packages/Common/Server/Services/WebhookService.ts",
    calls: '"/api/notification/webhook/send"',
  },
  {
    route: {
      file: `${NOTIFICATION_API}/WhatsApp.ts`,
      method: "POST",
      path: '"/send"',
    },
    caller: "packages/Common/Server/Services/WhatsAppService.ts",
    calls: '"/api/notification/whatsapp/send"',
  },
  {
    route: {
      file: "packages/App/FeatureSet/Telemetry/API/TelemetryWriter.ts",
      method: "POST",
      path: '"/telemetry-writer/insert"',
    },
    caller: "packages/Common/Server/Utils/Telemetry/TelemetryWriterClient.ts",
    calls: '"/telemetry-writer/insert"',
  },
  {
    route: {
      file: "packages/App/FeatureSet/Workflow/API/Workflow.ts",
      method: "POST",
      path: "`/update/:workflowId`",
    },
    caller: "packages/Common/Server/Services/WorkflowService.ts",
    calls: '"/workflow/update/"',
  },
  {
    route: {
      file: "packages/Common/Server/Types/Workflow/Components/BaseModel/OnTriggerBaseModel.ts",
      method: "POST",
      path: "`/model/:projectId/${this.modelId}/${this.type}`",
    },
    caller: "packages/Common/Server/Services/DatabaseService.ts",
    calls: "/model/${projectId.toString()}/",
  },
  {
    route: {
      file: "packages/Common/Server/Types/Workflow/Components/IncomingEmail.ts",
      method: "POST",
      path: "INCOMING_EMAIL_TRIGGER_DELIVERY_PATH",
    },
    caller:
      "packages/App/FeatureSet/Telemetry/Services/IncomingEmailWorkflowDelivery.ts",
    calls: "INCOMING_EMAIL_TRIGGER_DELIVERY_PATH",
  },
];

/*
 * The installation's own tools that present the cluster key (#6826): scripts
 * an operator runs on the server, which read the key from the installation's
 * own configuration - config.env on a Docker Compose host, the app's
 * container or pod's environment, the file ONEUPTIME_SECRET_FILE names, the
 * quickstart's server-secrets volume - and ask the app at an address of
 * that server alone, never at HOST, so the key never leaves it. They call
 * six routes: the doctor's POST (`npm run doctor` at the ingress and
 * inside the app's container, diagnose.sh inside the app pod, `helm test`
 * at the release's own Service, the quickstart's doctor at the app's name
 * on its network), the support bundle's POST, for the archive `npm run
 * doctor -- --bundle` and `diagnose.sh --bundle` write (#12797, asked where
 * the doctor's is), the one `npm run backup` tells the server it ran with
 * (#7026), the one the ingress's certificate fetch asks for the TLS
 * certificates nginx serves (#12140), at the app's address where the
 * ingress proxies to it, the one the scheduled doctor reports what it saw
 * to (#12820), and the one `npm run doctor` and diagnose.sh ask to check
 * what the proxy in front of OneUptime lets through (#12976).
 * ClusterKeyGuard holds each to how it is listed here, and fails on any
 * other file outside the product's own code that names the key's header. A
 * tool with more than one script that presents the key is listed once for
 * each.
 */
export interface ClusterKeyRouteToolCaller {
  route: {
    file: string;
    method: string;
    path: string;
  };
  // The tool's file, from the repository root.
  tool: string;
  /*
   * The shell variable holding the script that presents the key, which the
   * tool runs with node; null when the tool's file is that script.
   */
  script: string | null;
  // The address it calls, as the script writes it.
  calls: string;
  /*
   * The declarations the address is made of, as the script writes them:
   * an address of the server itself (the ingress's: of the app, where it
   * proxies to it), and the route's path.
   */
  address: Array<string>;
  // The route's path on the app: where App/Index.ts mounts its router, then the route's.
  path: string;
  /*
   * Where the script reads the key: the installation's own configuration.
   * Where OneUptime's pods and containers run, and in the chart's own pods
   * beside them, the file ONEUPTIME_SECRET_FILE names when it is set, as the
   * app reads it (#12881, #13114), else ONEUPTIME_SECRET.
   */
  key: string;
  /*
   * The header's value, as the script writes it: the key URI-encoded with
   * the global encodeURIComponent, as ClusterKeyAuthorization.getClusterKey()
   * presents the app's own and isAcceptedClusterKey compares what it is
   * sent, so a key with + / = @ & % or a letter beyond ASCII is accepted.
   */
  presents: string;
  /*
   * How the request never follows a redirect, which would hand the key's
   * header to wherever it points: fetch told not to ("manual"), or Node's
   * http and https, which never follow one.
   */
  client: "fetch" | "node-http";
  /*
   * The request's body, as the script writes it - what the tool has to say,
   * never the key - or left out: the doctor's POST carries none.
   */
  body?: string | undefined;
  /*
   * The function the tool asks, before the request, whether the key is a
   * value this repository ships - which the app refuses from every caller,
   * so presenting it only earns an HTTP 401 that says nothing of why
   * (#7588). The request is made only in the branch where it is not:
   * `if (... && !<check>(<the key>))`. The scripts on a Docker Compose host
   * share ReplacePlaceholderSecrets' isPlaceholderValue; the scripts that run
   * inside the app's container or pod, or in helm test's pod, which cannot
   * import anything of the repository's, the ingress's certificate fetch,
   * which runs without Common, and the quickstart's doctor, on an image
   * with no ReplacePlaceholderSecrets, keep their own copy of
   * EnvironmentConfig.isShippedSecretValue, declared as `checkDeclaration`
   * says, and ClusterKeyGuard runs each copy and the original over the same
   * values.
   */
  check: "isPlaceholderValue" | "isShippedSecretValue";
  // The check's declaration in the script, when the script declares it itself.
  checkDeclaration?: string | undefined;
  /*
   * The Host header the request names beside the key's, as the script writes
   * its value, and the declarations that value is made of: the name the
   * ingress serves OneUptime under, localhost and the ingress's port
   * (FollowIngressPort's ingressRequestOf), never the key. The request still
   * goes to the address `calls` names; asked by that address, the ingress
   * would serve a status page's custom domain instead (#10024). Left out:
   * the request names the clusterkey header alone.
   */
  host?: { value: string; declarations: Array<string> } | undefined;
}

const DOCTOR_ROUTE: ClusterKeyRouteToolCaller["route"] = {
  file: "packages/App/API/AdminHealth.ts",
  method: "POST",
  path: '"/doctor"',
};

// `npm run backup` says it ran (#7026), beside the doctor's POST.
export const BACKUP_RUN_ROUTE: ClusterKeyRouteToolCaller["route"] = {
  file: "packages/App/API/AdminHealth.ts",
  method: "POST",
  path: '"/backup-run"',
};

// The support bundle the doctor and diagnose.sh put in their archive (#12797).
export const SUPPORT_BUNDLE_ROUTE: ClusterKeyRouteToolCaller["route"] = {
  file: "packages/App/API/AdminHealth.ts",
  method: "POST",
  path: '"/support-bundle"',
};

// The TLS certificates nginx serves, which the ingress asks the app for (#12140).
export const INGRESS_CERTIFICATES_ROUTE: ClusterKeyRouteToolCaller["route"] = {
  file: "packages/App/API/IngressCertificates.ts",
  method: "POST",
  path: '"/certificates"',
};

// What the scheduled doctor saw on the host or in the cluster (#12820), beside the doctor's POST.
export const HOST_CHECKS_ROUTE: ClusterKeyRouteToolCaller["route"] = {
  file: "packages/App/API/AdminHealth.ts",
  method: "POST",
  path: '"/host-checks"',
};

/*
 * What the proxy in front of OneUptime lets through, which `npm run doctor`
 * and diagnose.sh ask the app to check (#12976), beside the doctor's POST.
 */
export const ADDRESS_CHECK_ROUTE: ClusterKeyRouteToolCaller["route"] = {
  file: "packages/App/API/AdminHealth.ts",
  method: "POST",
  path: '"/address-check"',
};

export const CLUSTER_KEY_ROUTE_TOOL_CALLERS: Array<ClusterKeyRouteToolCaller> =
  [
    // Inside the app pod, with the key the pod holds.
    {
      route: DOCTOR_ROUTE,
      tool: "HelmChart/Public/diagnose.sh",
      script: "SERVER_FINDINGS_SCRIPT",
      calls: '"http://127.0.0.1:" + port + "/api/admin/health/doctor"',
      address: ['const port = process.env.PORT || "3002";'],
      path: "/api/admin/health/doctor",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1; };',
    },
    // `diagnose.sh --bundle`: inside the app pod too, for the bundle it puts in its archive (#12797).
    {
      route: SUPPORT_BUNDLE_ROUTE,
      tool: "HelmChart/Public/diagnose.sh",
      script: "SUPPORT_BUNDLE_SCRIPT",
      calls: '"http://127.0.0.1:" + port + "/api/admin/health/support-bundle"',
      address: ['const port = process.env.PORT || "3002";'],
      path: "/api/admin/health/support-bundle",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(key)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const text = String(value || "").trim(); return text === "" || text === "secret" || text.indexOf("please-change-this") !== -1; };',
    },
    /*
     * diagnose.sh once the address reaches OneUptime (#12976): inside the
     * app pod, with the key the pod holds, it asks the app to open HOST
     * through whatever is in front, as SERVER_FINDINGS_SCRIPT asks it for
     * its findings - a script of its own, held on its own.
     */
    {
      route: ADDRESS_CHECK_ROUTE,
      tool: "HelmChart/Public/diagnose.sh",
      script: "ADDRESS_CHECK_SCRIPT",
      calls: '"http://127.0.0.1:" + port + "/api/admin/health/address-check"',
      address: ['const port = process.env.PORT || "3002";'],
      path: "/api/admin/health/address-check",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1; };',
    },
    /*
     * `helm test` (#12858): its pod, with the key the chart gives every pod,
     * at the Service the test adds in front of the release's app pods
     * (<release>-test-app, ONEUPTIME_TEST_APP_URL).
     */
    {
      route: DOCTOR_ROUTE,
      tool: "HelmChart/Public/oneuptime/files/helm-test.js",
      script: null,
      calls: "doctorUrl",
      address: [
        'const DOCTOR_PATH = "/api/admin/health/doctor";',
        "const doctorUrl = `${settings.appUrl}${DOCTOR_PATH}`;",
      ],
      path: "/api/admin/health/doctor",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
    /*
     * `npm run doctor`: the ingress on this host, with the key in its
     * config.env. While the ingress takes the PROXY protocol (#12980), at
     * 127.0.0.1:7848, where it takes this server's own requests without it.
     * `npm run finish-setup` (FinishSetup.js, #12847) asks with this same
     * request, Doctor.js's askTheServer, and does not name the key's header
     * itself.
     */
    {
      route: DOCTOR_ROUTE,
      tool: "Scripts/Install/Doctor.js",
      script: null,
      calls: "`${ingressUrl}${DOCTOR_PATH}`",
      address: [
        'const DOCTOR_PATH = "/api/admin/health/doctor";',
        'const { PROXY_PROTOCOL_SETTING, ingressRequestOf, readsProxyProtocol, } = require("./FollowIngressPort");',
        "const proxyProtocol = readsProxyProtocol( settings.get(PROXY_PROTOCOL_SETTING), );",
        'const ingress = ingressRequestOf( settings.get("ONEUPTIME_HTTP_PORT"), proxyProtocol, );',
        'const ingressUrl = ingress ? ingress.url : "http://localhost";',
      ],
      path: "/api/admin/health/doctor",
      key: 'String(settings.get("ONEUPTIME_SECRET") || "").trim()',
      presents: "encodeURIComponent(secret)",
      client: "node-http",
      check: "isPlaceholderValue",
      host: {
        value: "ingressHost",
        declarations: [
          'const ingressHost = ingress ? ingress.host : "localhost";',
        ],
      },
    },
    /*
     * `npm run doctor -- --bundle`: the same ingress, for the bundle it puts
     * in its archive (#12797), at 127.0.0.1:7848 too while the ingress takes
     * the PROXY protocol (#13115).
     */
    {
      route: SUPPORT_BUNDLE_ROUTE,
      tool: "Scripts/Install/SupportBundle.js",
      script: null,
      calls: "`${ingressUrl}${SUPPORT_BUNDLE_PATH}`",
      address: [
        'const SUPPORT_BUNDLE_PATH = "/api/admin/health/support-bundle";',
        'const { PROXY_PROTOCOL_SETTING, ingressRequestOf, readsProxyProtocol, } = require("./FollowIngressPort");',
        "const proxyProtocol = readsProxyProtocol( settings.get(PROXY_PROTOCOL_SETTING), );",
        'const ingress = ingressRequestOf( settings.get("ONEUPTIME_HTTP_PORT"), proxyProtocol, );',
        'const ingressUrl = ingress ? ingress.url : "http://localhost";',
      ],
      path: "/api/admin/health/support-bundle",
      key: 'String(settings.get("ONEUPTIME_SECRET") || "").trim()',
      presents: "encodeURIComponent(secret)",
      client: "node-http",
      check: "isPlaceholderValue",
      host: {
        value: "ingressHost",
        declarations: [
          'const ingressHost = ingress ? ingress.host : "localhost";',
        ],
      },
    },
    /*
     * `npm run doctor` once HOST reaches this OneUptime (#12976): the
     * ingress on this host, where it asks the doctor's POST, for the check
     * of what the proxy in front lets through - its own request, in a file
     * of its own, which waits longer than the doctor's other requests.
     */
    {
      route: ADDRESS_CHECK_ROUTE,
      tool: "Scripts/Install/DoctorAddressCheck.js",
      script: null,
      calls: "`${ingressUrl}${ADDRESS_CHECK_PATH}`",
      address: [
        'const ADDRESS_CHECK_PATH = "/api/admin/health/address-check";',
        'const { PROXY_PROTOCOL_SETTING, ingressRequestOf, readsProxyProtocol, } = require("./FollowIngressPort");',
        "const proxyProtocol = readsProxyProtocol( settings.get(PROXY_PROTOCOL_SETTING), );",
        'const ingress = ingressRequestOf( settings.get("ONEUPTIME_HTTP_PORT"), proxyProtocol, );',
        'const ingressUrl = ingress ? ingress.url : "http://localhost";',
      ],
      path: "/api/admin/health/address-check",
      key: 'String(settings.get("ONEUPTIME_SECRET") || "").trim()',
      presents: "encodeURIComponent(secret)",
      client: "node-http",
      check: "isPlaceholderValue",
      host: {
        value: "ingressHost",
        declarations: [
          'const ingressHost = ingress ? ingress.host : "localhost";',
        ],
      },
    },
    /*
     * `npm run doctor` when OneUptime is not ready at the ingress (#12808):
     * DoctorInContainers.js runs it inside the app's container, with the
     * key the container runs with, at the port the app serves on there.
     */
    {
      route: DOCTOR_ROUTE,
      tool: "Scripts/Install/DoctorInAppContainer.js",
      script: null,
      calls: '"http://127.0.0.1:" + port + "/api/admin/health/doctor"',
      address: ['const port = process.env.PORT || "3002";'],
      path: "/api/admin/health/doctor",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
    /*
     * `npm run doctor -- --bundle` when OneUptime does not answer at the
     * ingress (#12797): SupportBundle.js asks for the bundle inside the
     * app's container, as the doctor asks for its checks there.
     */
    {
      route: SUPPORT_BUNDLE_ROUTE,
      tool: "Scripts/Install/SupportBundleInAppContainer.js",
      script: null,
      calls: '"http://127.0.0.1:" + port + "/api/admin/health/support-bundle"',
      address: ['const port = process.env.PORT || "3002";'],
      path: "/api/admin/health/support-bundle",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
    /*
     * The quickstart's doctor (#12818): compose.quickstart.yml's doctor
     * service, on the app's image, with the key init-secrets wrote to the
     * quickstart's server-secrets volume, at the app's name on the
     * quickstart's own network. The image has no ReplacePlaceholderSecrets,
     * so it keeps its own copy of the check, as the certificate fetch does.
     */
    {
      route: DOCTOR_ROUTE,
      tool: "Scripts/Install/QuickstartDoctor.js",
      script: null,
      calls: "doctorUrl",
      address: [
        'const appHost = process.env.SERVER_APP_HOSTNAME || "app";',
        'const appPort = process.env.APP_PORT || "3002";',
        'const doctorUrl = "http://" + appHost + ":" + appPort + "/api/admin/health/doctor";',
      ],
      path: "/api/admin/health/doctor",
      key: 'secretOf("ONEUPTIME_SECRET")',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
    /*
     * `npm run backup`: backup.sh, through WithConfig.sh, hands it
     * config.env's settings; it tells the ingress on this host how the run
     * went (#7026), at 127.0.0.1:7848 while the ingress takes the PROXY
     * protocol (#12980), as the doctor does.
     */
    {
      route: BACKUP_RUN_ROUTE,
      tool: "Scripts/Install/BackupScriptRun.js",
      script: null,
      calls: "`${ingressUrl}${BACKUP_SCRIPT_RUN_PATH}`",
      address: [
        'const BACKUP_SCRIPT_RUN_PATH = "/api/admin/health/backup-run";',
        'const { PROXY_PROTOCOL_SETTING, ingressRequestOf, readsProxyProtocol, } = require("./FollowIngressPort");',
        "const ingress = ingressRequestOf( env.ONEUPTIME_HTTP_PORT, readsProxyProtocol(env[PROXY_PROTOCOL_SETTING]), );",
        'const ingressUrl = ingress ? ingress.url : "http://localhost";',
      ],
      path: "/api/admin/health/backup-run",
      key: 'String(env.ONEUPTIME_SECRET || "").trim()',
      presents: "encodeURIComponent(secret)",
      client: "node-http",
      body: "outcome",
      check: "isPlaceholderValue",
      host: {
        value: "ingressHost",
        declarations: [
          'const ingressHost = ingress ? ingress.host : "localhost";',
        ],
      },
    },
    /*
     * `npm run doctor -- --report` (#12820), which npm start schedules: it
     * tells the ingress on this host what the doctor saw, with the key in
     * its config.env, at 127.0.0.1:7848 while the ingress takes the PROXY
     * protocol (#12980), as the doctor does.
     */
    {
      route: HOST_CHECKS_ROUTE,
      tool: "Scripts/Install/HostChecksReport.js",
      script: null,
      calls: "`${ingressUrl}${HOST_CHECKS_PATH}`",
      address: [
        'const HOST_CHECKS_PATH = "/api/admin/health/host-checks";',
        'const { PROXY_PROTOCOL_SETTING, ingressRequestOf, readsProxyProtocol, } = require("./FollowIngressPort");',
        "const proxyProtocol = readsProxyProtocol( settings.get(PROXY_PROTOCOL_SETTING), );",
        'const ingress = ingressRequestOf( settings.get("ONEUPTIME_HTTP_PORT"), proxyProtocol, );',
        'const ingressUrl = ingress ? ingress.url : "http://localhost";',
      ],
      path: "/api/admin/health/host-checks",
      key: 'String(settings.get("ONEUPTIME_SECRET") || "").trim()',
      presents: "encodeURIComponent(secret)",
      client: "node-http",
      body: "body",
      check: "isPlaceholderValue",
      host: {
        value: "ingressHost",
        declarations: [
          'const ingressHost = ingress ? ingress.host : "localhost";',
        ],
      },
    },
    /*
     * The chart's doctor CronJob (#12820): its pod, with the key the chart
     * gives every pod, tells the release's app Service
     * (ONEUPTIME_DOCTOR_APP_URL) what diagnose.sh --scheduled saw in the
     * cluster.
     */
    {
      route: HOST_CHECKS_ROUTE,
      tool: "HelmChart/Public/oneuptime/files/scheduled-doctor.js",
      script: null,
      calls: "hostChecksUrl",
      address: [
        'const HOST_CHECKS_PATH = "/api/admin/health/host-checks";',
        "const hostChecksUrl = `${settings.appUrl}${HOST_CHECKS_PATH}`;",
      ],
      path: "/api/admin/health/host-checks",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      body: "body",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
    /*
     * The ingress's certificate fetch (#12140): in the ingress's container,
     * with the key it holds - in the file ONEUPTIME_SECRET_FILE names, when
     * it is set (#12881) - at the app's address where nginx proxies to it,
     * for the TLS certificates nginx serves.
     */
    {
      route: INGRESS_CERTIFICATES_ROUTE,
      tool: "packages/Nginx/CertificateFetch.js",
      script: null,
      calls: "certificatesUrl",
      address: [
        'const appHost = process.env.SERVER_APP_HOSTNAME || "app";',
        'const appPort = process.env.APP_PORT || "3002";',
        'const certificatesUrl = "http://" + appHost + ":" + appPort + "/api/ingress/certificates";',
      ],
      path: "/api/ingress/certificates",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "fetch",
      body: "requestBody",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
    /*
     * A Kubernetes install's backups saying they ran (#12904): in the app's
     * image, run by the chart's CronJob for CloudNativePG's backups, or in
     * the app's pod by any other backup tool, with the key the pod holds, at
     * the app's Service as the chart names it to every pod, or else the app
     * in its own pod.
     */
    {
      route: BACKUP_RUN_ROUTE,
      tool: "packages/App/scripts/backup-check-in.js",
      script: null,
      calls: "checkInUrl",
      address: [
        'const BACKUP_CHECK_IN_PATH = "/api/admin/health/backup-run";',
        'const appHost = process.env.SERVER_APP_HOSTNAME || "127.0.0.1";',
        'const appPort = process.env.APP_PORT || process.env.PORT || "3002";',
        'const checkInUrl = "http://" + appHost + ":" + appPort + BACKUP_CHECK_IN_PATH;',
      ],
      path: "/api/admin/health/backup-run",
      key: 'keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || ""',
      presents: "encodeURIComponent(secret)",
      client: "node-http",
      body: "checkIn",
      check: "isShippedSecretValue",
      checkDeclaration:
        'const isShippedSecretValue = (value) => { const trimmed = String(value || "").trim(); return ( trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1 ); };',
    },
  ];

function parse(relativePath: string): ts.SourceFile {
  return ts.createSourceFile(
    path.basename(relativePath),
    fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
    ts.ScriptTarget.Latest,
    true,
    relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
}

// The check a node references, when it is ClusterKeyAuthorization.<check>.
function middlewareReferencedBy(node: ts.Node): string | null {
  if (
    ts.isPropertyAccessExpression(node) &&
    ts.isIdentifier(node.expression) &&
    node.expression.text === MIDDLEWARE_OBJECT &&
    CLUSTER_KEY_MIDDLEWARES.includes(node.name.text)
  ) {
    return node.name.text;
  }

  return null;
}

// The router method a call is, when it is `<anything>.<router method>(...)`.
function routerMethodOf(call: ts.CallExpression): string | null {
  if (!ts.isPropertyAccessExpression(call.expression)) {
    return null;
  }

  const name: string = call.expression.name.text;

  return ROUTER_METHODS.includes(name) ? name : null;
}

/*
 * Product files (packages/ and, when checked out, ee/) whose text mentions
 * a check at all: the cheap first pass.
 */
export function filesMentioningClusterKeyMiddleware(): Array<string> {
  return listProductFiles(REPOSITORY_DIRECTORY, ["packages", "ee"])
    .filter((relativePath: string): boolean => {
      return CODE_FILE.test(relativePath);
    })
    .filter((relativePath: string): boolean => {
      const text: string = fs.readFileSync(
        path.join(REPOSITORY_DIRECTORY, relativePath),
        "utf8",
      );

      return CLUSTER_KEY_MIDDLEWARES.some((middleware: string): boolean => {
        return text.includes(middleware);
      });
    });
}

// Every use of one of ClusterKeyAuthorization's checks in code.
export function findClusterKeyMiddlewareUses(): Array<ClusterKeyMiddlewareUse> {
  const uses: Array<ClusterKeyMiddlewareUse> = [];

  for (const relativePath of filesMentioningClusterKeyMiddleware()) {
    const sourceFile: ts.SourceFile = parse(relativePath);

    const visit: (node: ts.Node) => void = (node: ts.Node): void => {
      const middleware: string | null = middlewareReferencedBy(node);

      if (middleware) {
        const parent: ts.Node = node.parent;
        const isRouteArgument: boolean =
          ts.isCallExpression(parent) &&
          parent.arguments.some((argument: ts.Expression): boolean => {
            return argument === node;
          }) &&
          routerMethodOf(parent) !== null;

        // The middleware's own definition site is not a use.
        if (!relativePath.endsWith("Middleware/ClusterKeyAuthorization.ts")) {
          uses.push({
            file: relativePath,
            line:
              sourceFile.getLineAndCharacterOfPosition(node.getStart()).line +
              1,
            middleware: middleware,
            isRouteArgument: isRouteArgument,
          });
        }
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);
  }

  return uses;
}

// Every route that takes the cluster key, sorted by file, then path, then method.
export function findClusterKeyRoutes(): Array<ClusterKeyRoute> {
  const routes: Array<ClusterKeyRoute> = [];

  for (const relativePath of filesMentioningClusterKeyMiddleware()) {
    const sourceFile: ts.SourceFile = parse(relativePath);

    const visit: (node: ts.Node) => void = (node: ts.Node): void => {
      if (ts.isCallExpression(node)) {
        const method: string | null = routerMethodOf(node);
        const middlewares: Array<string> = node.arguments
          .map(middlewareReferencedBy)
          .filter((middleware: string | null): middleware is string => {
            return middleware !== null;
          });

        if (method && middlewares.length > 0) {
          routes.push({
            file: relativePath,
            method: method.toUpperCase(),
            path: node.arguments[0]!.getText(sourceFile),
            middleware: middlewares.join(","),
          });
        }
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);
  }

  return routes.sort((a: ClusterKeyRoute, b: ClusterKeyRoute): number => {
    return (
      a.file.localeCompare(b.file) ||
      a.path.localeCompare(b.path) ||
      a.method.localeCompare(b.method)
    );
  });
}
