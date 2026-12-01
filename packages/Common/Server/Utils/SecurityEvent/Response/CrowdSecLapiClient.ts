import APIException from "../../../../Types/Exception/ApiException";
import BadDataException from "../../../../Types/Exception/BadDataException";
import Dictionary from "../../../../Types/Dictionary";
import { JSONArray, JSONObject, JSONValue } from "../../../../Types/JSON";
import {
  DATED_CERTIFICATE_CODES,
  UNTRUSTED_CERTIFICATE_CODES,
  UNVERIFIED_CERTIFICATE_CODES,
} from "../../../../Types/Runbook/HttpStepCertificates";
import {
  CROWDSEC_DECISION_BAN,
  CROWDSEC_ONEUPTIME_ALERT_KIND,
  CROWDSEC_ONEUPTIME_ORIGIN,
  CROWDSEC_ONEUPTIME_SCENARIO,
  CROWDSEC_META_CONNECTION,
  CrowdSecScope,
} from "../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import { lookupTable } from "../../../../Utils/LookupTable";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  getRequestErrorCode,
  withRequestErrorCause,
} from "../../../../Utils/RequestErrorCode";
import { readCrowdSecMeta } from "../../../../Utils/SecurityEvent/Connectors/CrowdSecNormalizer";
import { AppVersion } from "../../../EnvironmentConfig";
import { TargetTlsOptions } from "../../OutboundProxyAgents";
import OutboundUserAgent, {
  OUTBOUND_USER_AGENT_PRODUCT,
} from "../../OutboundUserAgent";
import { ConnectorTransport } from "../Connectors/Types";
import ResponseHttp, { ResponseHttpResult } from "./ResponseHttp";

/*
 * CROWDSEC'S LOCAL API (LAPI), AS ONE OF ITS MACHINES (#11158).
 *
 * What blocking through CrowdSec calls, built against CrowdSec v1.8.2
 * (pkg/models/localapi_swagger.yaml and pkg/apiserver behind it). A
 * machine - a watcher, in LAPI's words - is the only credential LAPI lets
 * add or delete decisions: a remediation component's API key (a bouncer's)
 * only reads them. So the connection holds a machine, which signs in one
 * of two ways:
 *
 *   - with its ID and password, made with
 *     `cscli machines add oneuptime --auto -f -`;
 *   - with a TLS client certificate (#11517), CrowdSec's mTLS: one signed
 *     by the CA LAPI trusts (api.server.tls.ca_cert_path), with an OU it
 *     lets machines in with (agents_allowed_ou, "agent-ou" unless changed).
 *     No cscli step makes such a machine: LAPI registers it, validated, the
 *     first time it signs in, as "<the certificate's CN>@<its address>", and
 *     the token it hands out names it.
 *
 * Over https, LAPI's own certificate is checked as every request's is, or,
 * given the organization's own CA certificate, against that CA alone - its
 * dates and host name still checked. Nothing here ever skips the check.
 *
 *   login           POST /v1/watchers/login: {machine_id, password}, or
 *                   with a client certificate the list of scenarios the
 *                   machine runs ({"scenarios": []}: LAPI refuses a TLS
 *                   login without one). A JWT for an hour, sent as a Bearer
 *                   token. LAPI takes a login only from a User-Agent of
 *                   exactly one name and one version ("OneUptime/18.0.0"):
 *                   any other - the product's usual "OneUptime/18.0.0
 *                   (+https://...)" - is refused 401 as if the password were
 *                   wrong (middlewares/v1/jwt.go), so this client sends its
 *                   own;
 *   readHealth      GET /health, which needs no login: whether LAPI is
 *                   there at all, and - over https - whether its certificate
 *                   and the client certificate pass;
 *   listOwnDecisions GET /v1/alerts?scenario=oneuptime/blocklist&origin=
 *                   cscli&has_active_decision=true&limit=0: every alert
 *                   holding one of OneUptime's decisions still in force -
 *                   bans, captchas (#11516), an AS's (#11520) - of which only
 *                   this connection's (its alert meta names it) are kept. A
 *                   decision read back says how long it has left
 *                   ("23h59m58s"), and so when it ends;
 *   addDecisions    POST /v1/alerts: an alert per decision, as
 *                   `cscli decisions add` writes one (CrowdSecDecisions), a
 *                   hundred to a request - LAPI takes 50 MiB;
 *   deleteDecision  DELETE /v1/decisions/{id}: LAPI ends the decision at
 *                   once (it is expired, not deleted), and answers a
 *                   decision it no longer has with "doesn't exist" - gone
 *                   either way. Any machine may end any decision, CrowdSec's
 *                   own included (#11519);
 *   findDecisionsOn GET /v1/alerts?ip=...|range=...&has_active_decision=
 *                   true&limit=0: the decisions in force on exactly one
 *                   address or range, whoever made them - what lifting
 *                   CrowdSec's ban of one of the project's own addresses
 *                   ends (#11519);
 *   readAllowlists  GET /v1/allowlists?with_content=true: the addresses and
 *                   ranges CrowdSec's own allowlists hold (LAPI 1.6.8 and
 *                   later; an older LAPI has none and answers 404).
 *
 * Every request goes through the connection's transport (the SSRF-guarded
 * DataSourceHttpFetch in production), and every message that leaves here
 * has the password, the client key and the token scrubbed out of it.
 * Nothing here is ever logged with any of them.
 */

// How many decisions one POST /v1/alerts carries.
export const CROWDSEC_DECISIONS_PER_REQUEST: number = 100;

// A decision LAPI's ExpireDecisionByID no longer finds ("decision with id '7' doesn't exist").
const GONE_DECISION_PATTERN: RegExp = /doesn'?t exist|not found/i;

// A decision's id, as LAPI numbers them.
const DECISION_ID_PATTERN: RegExp = /^\d+$/;

export interface CrowdSecLoginHints {
  password: string;
  validated: string;
  missing: string;
  method: string;
  certificateOu: string;
  certificateMachineTaken: string;
  certificateNotAsked: string;
  certificateRevoked: string;
  certificate: string;
}

export const CROWDSEC_LOGIN_HINTS: Readonly<CrowdSecLoginHints> = {
  password:
    "Check the machine ID and password. `sudo cscli machines list` shows the machine; give it a new password with `sudo cscli machines add <machine ID> --force --auto -f -`.",
  validated:
    "Validate the machine on the CrowdSec host with `sudo cscli machines validate <machine ID>`.",
  missing:
    "LAPI has no machine of that ID. Add one on the CrowdSec host with `sudo cscli machines add oneuptime --auto -f -`.",
  method:
    "The machine signs in with a TLS certificate, not a password. Give the connection its client certificate and key in place of the password, or add a machine that signs in with a password: `sudo cscli machines add oneuptime --auto -f -`.",
  certificateOu:
    "LAPI lets a machine sign in with a certificate only from an OU in api.server.tls.agents_allowed_ou of its config.yaml (agent-ou unless you changed it). Make the certificate with one of those OUs, or add its OU there.",
  certificateMachineTaken:
    "A machine that signs in with a password already has the ID this certificate signs in as. Delete it on the CrowdSec host with `sudo cscli machines delete <machine ID>`, and the certificate's machine is made at its first sign-in.",
  certificateNotAsked:
    "LAPI did not ask for the client certificate, so it signed in with no machine. Turn on TLS client authentication: set api.server.tls.ca_cert_path in CrowdSec's config.yaml to the CA that signs your machines' certificates.",
  certificateRevoked:
    "The client certificate is revoked. Make a new one for OneUptime, signed by the CA LAPI trusts.",
  certificate:
    "Check that the client certificate is signed by the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml, and has not expired.",
};

/*
 * The certificates a connection reaches LAPI with (#11517), each in PEM:
 * the organization's own CA that signed LAPI's certificate, and a client
 * certificate with its key for a machine that signs in with one.
 */
export interface CrowdSecLapiTls {
  caCertificate?: string | undefined;
  clientCertificate?: string | undefined;
  clientKey?: string | undefined;
}

// One decision LAPI holds, as it reads back.
export interface CrowdSecHeldDecision {
  // LAPI's id of the decision: what deleteDecision takes.
  id: string;
  alertId: string;
  type: string;
  scope: string;
  value: string;
  // Who made it, and under which scenario: "crowdsec", "crowdsecurity/http-probing".
  origin: string;
  scenario: string;
  // What it had left when read: "23h59m58s".
  duration: string;
  // When it ends, worked out from that; null when LAPI gave no duration it could read.
  expiresAt: Date | null;
  // The alert's meta, by key.
  meta: Map<string, Array<string>>;
}

// A decision OneUptime asks LAPI to hold: a ban, or a captcha (#11516).
export interface CrowdSecDecisionRequest {
  scope: CrowdSecScope;
  // As the scope writes it: an address, a range, or an AS's number alone ("64500").
  value: string;
  // CROWDSEC_DECISION_BAN or CROWDSEC_DECISION_CAPTCHA.
  type: string;
  // How long the decision lasts from now, in whole seconds; at least one.
  durationInSeconds: number;
  // The alert's message: what `cscli alerts inspect` shows.
  message: string;
  // The alert's meta: the connection, the block, when it ends.
  meta: Array<{ key: string; value: string }>;
}

export interface CrowdSecDecisionBatchResult {
  decisions: Array<CrowdSecDecisionRequest>;
  isDone: boolean;
  // LAPI's ids of the alerts it made, in order, when it did.
  alertIds: Array<string>;
  error?: string | undefined;
}

export interface CrowdSecAllowlist {
  name: string;
  // The addresses and ranges it holds.
  values: Array<string>;
}

// The units of a Go duration, in milliseconds.
const GO_DURATION_UNITS: ReadonlyMap<string, number> = lookupTable<number>({
  ns: 1e-6,
  us: 1e-3,
  µs: 1e-3,
  ms: 1,
  s: 1000,
  m: 60 * 1000,
  h: 60 * 60 * 1000,
});

/*
 * A Go duration as LAPI writes one ("3h57m38s", "-1m2s", "0s", "1.5s"), in
 * milliseconds; null for what is none.
 */
export function parseGoDurationInMs(text: string): number | null {
  const trimmed: string = (text || "").trim();

  if (!trimmed) {
    return null;
  }

  if (trimmed === "0") {
    return 0;
  }

  const match: RegExpMatchArray | null = trimmed.match(
    /^([+-])?((?:\d+(?:\.\d+)?(?:ns|us|µs|ms|h|m|s))+)$/,
  );

  if (!match || !match[2]) {
    return null;
  }

  let total: number = 0;

  for (const part of match[2].matchAll(/(\d+(?:\.\d+)?)(ns|us|µs|ms|h|m|s)/g)) {
    total += Number(part[1]) * (GO_DURATION_UNITS.get(part[2] || "") || 0);
  }

  return match[1] === "-" ? -total : total;
}

/*
 * The URL LAPI is reached at, as people paste it: the credentials file's
 * "http://127.0.0.1:8080/", with or without /v1. Refuses what would break
 * every call: no http(s), a query, a fragment, a user name in it.
 */
export function normalizeLapiUrl(raw: string): string {
  let parsed: URL;

  try {
    parsed = new URL((raw || "").trim());
  } catch {
    throw new BadDataException(
      "The Local API URL must be an address such as https://crowdsec.example.com:8080.",
    );
  }

  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
    throw new BadDataException("The Local API URL must use https or http.");
  }

  if (parsed.search || parsed.hash || parsed.username || parsed.password) {
    throw new BadDataException(
      "The Local API URL must not hold a query, a fragment, a user name or a password.",
    );
  }

  const path: string = parsed.pathname.replace(/\/+$/, "").replace(/\/v1$/, "");

  return `${parsed.origin}${path.replace(/\/+$/, "")}`;
}

/*
 * The User-Agent LAPI takes a login from: one name, one version, one slash
 * between them. OneUptime's version where it has one, filtered as every
 * outbound User-Agent's is.
 */
export function getCrowdSecUserAgent(version: string = AppVersion): string {
  const sanitized: string = OutboundUserAgent.sanitizeVersion(version);

  return `${OUTBOUND_USER_AGENT_PRODUCT}/${sanitized || "dev"}`;
}

/*
 * The machine a LAPI token was handed to: its "id" claim, which LAPI writes
 * as the machine's ID ("oneuptime", or a TLS machine's "oneuptime@10.0.0.5").
 * Read for what to say, never trusted for anything else: the token is
 * LAPI's to check. Null for a token that holds none.
 */
export function readCrowdSecTokenMachineId(token: string): string | null {
  const payload: string | undefined = (token || "").split(".")[1];

  if (!payload) {
    return null;
  }

  try {
    const claims: unknown = JSON.parse(
      Buffer.from(payload, "base64url").toString("utf8"),
    );
    const id: unknown =
      claims && typeof claims === "object"
        ? (claims as JSONObject)["id"]
        : undefined;

    return typeof id === "string" && id.trim() ? id.trim().slice(0, 255) : null;
  } catch {
    return null;
  }
}

/*
 * The TLS alerts a server sends when it refuses the certificate a client
 * signed in with, as OpenSSL 3 names them in Node's errors.
 */
const CLIENT_CERTIFICATE_REFUSED_CODES: ReadonlyArray<string> = [
  "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA",
  "ERR_SSL_SSLV3_ALERT_BAD_CERTIFICATE",
  "ERR_SSL_SSLV3_ALERT_CERTIFICATE_UNKNOWN",
  "ERR_SSL_SSLV3_ALERT_UNSUPPORTED_CERTIFICATE",
  "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED",
  "ERR_SSL_SSLV3_ALERT_CERTIFICATE_REVOKED",
  "ERR_SSL_TLSV1_ALERT_ACCESS_DENIED",
  "ERR_SSL_TLSV1_ALERT_DECRYPT_ERROR",
];

// The alert of a server that takes no client without a certificate.
const CLIENT_CERTIFICATE_REQUIRED_CODE: string =
  "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED";

/*
 * The same alerts as OpenSSL words them, for a connection that names none
 * by its code: over TLS 1.2 Node reports a refused client certificate as
 * EPROTO, the alert in its message ("tlsv1 alert unknown ca"), as it did
 * against CrowdSec v1.8.2's Local API.
 */
const ALERTS_IN_MESSAGES: ReadonlyArray<[RegExp, string]> = [
  [/alert unknown ca\b/i, "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA"],
  [/alert bad certificate\b/i, "ERR_SSL_SSLV3_ALERT_BAD_CERTIFICATE"],
  [/alert certificate expired\b/i, "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED"],
  [/alert certificate revoked\b/i, "ERR_SSL_SSLV3_ALERT_CERTIFICATE_REVOKED"],
  [/alert certificate unknown\b/i, "ERR_SSL_SSLV3_ALERT_CERTIFICATE_UNKNOWN"],
  [
    /alert certificate required\b/i,
    "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED",
  ],
  [/alert access denied\b/i, "ERR_SSL_TLSV1_ALERT_ACCESS_DENIED"],
];

// A client certificate and key OpenSSL cannot use as they are.
const CLIENT_CERTIFICATE_UNUSABLE_CODES: ReadonlyArray<string> = [
  "ERR_OSSL_X509_KEY_VALUES_MISMATCH",
  "ERR_OSSL_PEM_NO_START_LINE",
  "ERR_OSSL_PEM_BAD_END_LINE",
  "ERR_OSSL_EVP_BAD_DECRYPT",
  "ERR_OSSL_UNSUPPORTED",
];

/*
 * What went wrong with a certificate when a request to LAPI failed with
 * `code`, naming which one (#11517): LAPI's own, against the CA certificate
 * the connection was given or the CAs OneUptime trusts; or the client
 * certificate, as LAPI refused it. Null when `code` is no certificate's
 * failure (a refused connection, a timeout), which keeps the words it came
 * with.
 */
export function describeCrowdSecCertificateFailure(data: {
  code: string | undefined | null;
  // The failure's words, where a TLS alert is named when no code names it.
  message?: string | undefined | null;
  host: string;
  hasCaCertificate: boolean;
  hasClientCertificate: boolean;
}): string | null {
  let code: string = data.code || "";

  if (
    !CLIENT_CERTIFICATE_REFUSED_CODES.includes(code) &&
    code !== CLIENT_CERTIFICATE_REQUIRED_CODE
  ) {
    for (const [pattern, alert] of ALERTS_IN_MESSAGES) {
      if (pattern.test(data.message || "")) {
        code = alert;
        break;
      }
    }
  }

  if (!code) {
    return null;
  }

  if (UNTRUSTED_CERTIFICATE_CODES.includes(code)) {
    return data.hasCaCertificate
      ? `The Local API's certificate is not signed by the CA certificate the connection holds (${code}). Paste the certificate of the CA that signed the one in api.server.tls.cert_file of CrowdSec's config.yaml.`
      : `The Local API's certificate is signed by a CA OneUptime does not trust (${code}). Paste your CA's certificate in CA certificate: the one that signed api.server.tls.cert_file of CrowdSec's config.yaml.`;
  }

  if (code === "CERT_HAS_EXPIRED") {
    return "The Local API's certificate has expired. Renew api.server.tls.cert_file on the CrowdSec host.";
  }

  if (code === "CERT_NOT_YET_VALID") {
    return "The Local API's certificate is not valid yet. Check the clocks of the CrowdSec host and of OneUptime.";
  }

  if (
    code === "ERR_TLS_CERT_ALTNAME_INVALID" ||
    code === "ERR_TLS_CERT_ALTNAME_FORMAT"
  ) {
    return `The Local API's certificate is not for ${data.host}. Reach the Local API by a name its certificate lists, or give it a certificate for ${data.host}.`;
  }

  if (
    UNVERIFIED_CERTIFICATE_CODES.includes(code) ||
    DATED_CERTIFICATE_CODES.includes(code)
  ) {
    return `The Local API's certificate could not be verified (${code}).`;
  }

  if (CLIENT_CERTIFICATE_REQUIRED_CODE === code) {
    return data.hasClientCertificate
      ? `The Local API did not take the client certificate (${code}). Check that it is signed by the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml.`
      : `The Local API takes no client without a certificate (${code}). Give the connection a machine's client certificate and key, or set api.server.tls.client_verification to VerifyClientCertIfGiven in CrowdSec's config.yaml.`;
  }

  if (CLIENT_CERTIFICATE_REFUSED_CODES.includes(code)) {
    if (!data.hasClientCertificate) {
      return `The Local API refused the connection at its TLS handshake (${code}).`;
    }

    if (code === "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA") {
      return `The Local API refused the client certificate: it is not signed by the CA the Local API trusts for machines (${code}). Sign it with the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml.`;
    }

    if (code === "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED") {
      return `The Local API refused the client certificate: it has expired (${code}). Make a new one for OneUptime.`;
    }

    if (code === "ERR_SSL_SSLV3_ALERT_CERTIFICATE_REVOKED") {
      return `The Local API refused the client certificate: it is revoked (${code}). Make a new one for OneUptime.`;
    }

    return `The Local API refused the client certificate (${code}). Check that it is signed by the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml, and has not expired.`;
  }

  if (CLIENT_CERTIFICATE_UNUSABLE_CODES.includes(code)) {
    return data.hasClientCertificate
      ? `OneUptime could not use the client certificate and key (${code}). Paste the machine's certificate and the key that goes with it, in PEM, the key without a passphrase.`
      : null;
  }

  return null;
}

/*
 * A request to LAPI that failed on a certificate, its words saying which
 * and what to change (describeCrowdSecCertificateFailure): LAPI answered
 * at its address, so advice on reaching it is not what it needs.
 */
export class CrowdSecCertificateException extends APIException {}

function readMessage(result: ResponseHttpResult): string {
  const body: unknown = result.bodyJson;

  if (body && typeof body === "object" && !Array.isArray(body)) {
    const message: unknown = (body as JSONObject)["message"];

    if (typeof message === "string") {
      return message;
    }
  }

  return result.bodyText || "";
}

// One decision of an alert LAPI read back, or null for what is none.
function readDecision(data: {
  alert: JSONObject;
  decision: JSONValue;
  meta: Map<string, Array<string>>;
  now: Date;
}): CrowdSecHeldDecision | null {
  if (
    !data.decision ||
    typeof data.decision !== "object" ||
    Array.isArray(data.decision)
  ) {
    return null;
  }

  const read: JSONObject = data.decision as JSONObject;
  const duration: string = String(read["duration"] || "");
  const left: number | null = parseGoDurationInMs(duration);

  // Ended already: LAPI keeps an expired decision until it flushes it.
  if (left !== null && left <= 0) {
    return null;
  }

  return {
    id: String(read["id"] ?? ""),
    alertId: String(data.alert["id"] ?? ""),
    type: String(read["type"] || ""),
    scope: String(read["scope"] || ""),
    value: String(read["value"] || ""),
    origin: String(read["origin"] || ""),
    scenario: String(read["scenario"] || ""),
    duration,
    expiresAt: left === null ? null : new Date(data.now.getTime() + left),
    meta: data.meta,
  };
}

export default class CrowdSecLapiClient {
  private readonly baseUrl: string;
  private readonly machineId: string;
  private readonly password: string;
  private readonly tls: CrowdSecLapiTls;
  private readonly transport: ConnectorTransport;
  private readonly userAgent: string;
  private token: string | null = null;
  private signedInAs: string | null = null;

  public constructor(data: {
    lapiUrl: string;
    // A machine that signs in with its password: its ID and password.
    machineId?: string | undefined;
    password?: string | undefined;
    // The organization's CA, and a machine's client certificate and key (#11517).
    tls?: CrowdSecLapiTls | undefined;
    transport: ConnectorTransport;
    // For a test: what to sign in as.
    userAgent?: string | undefined;
  }) {
    this.baseUrl = normalizeLapiUrl(data.lapiUrl);
    this.machineId = data.machineId || "";
    this.password = data.password || "";
    this.tls = data.tls || {};
    this.transport = data.transport;
    this.userAgent = data.userAgent || getCrowdSecUserAgent();
  }

  public getBaseUrl(): string {
    return this.baseUrl;
  }

  // Whether the machine signs in with a TLS client certificate rather than a password.
  public usesClientCertificate(): boolean {
    return Boolean(this.tls.clientCertificate && this.tls.clientKey);
  }

  // Whether LAPI's certificate is checked against the organization's own CA.
  public usesCaCertificate(): boolean {
    return Boolean(this.tls.caCertificate && this.tls.caCertificate.trim());
  }

  /*
   * The machine the last sign-in was taken as: the token's word for it,
   * or the ID the machine signs in with. A TLS machine's ID is LAPI's to
   * make ("oneuptime@10.0.0.5"), so only its token says it.
   */
  public getSignedInMachineId(): string | null {
    return this.signedInAs || this.machineId || null;
  }

  // Whether LAPI answers at all, before any sign-in: its health endpoint.
  public async readHealth(): Promise<void> {
    const result: ResponseHttpResult = await this.send({
      method: "GET",
      path: "/health",
      step: "CrowdSec Local API health check",
      authenticated: false,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw this.failure({
        step: "CrowdSec Local API health check",
        result,
      });
    }
  }

  public async login(): Promise<void> {
    const step: string = "CrowdSec Local API login";
    const result: ResponseHttpResult = await this.send({
      method: "POST",
      path: "/v1/watchers/login",
      /*
       * A TLS machine is known by its certificate; LAPI binds the body to
       * the scenarios it runs, and refuses a login without them.
       */
      body: JSON.stringify(
        this.usesClientCertificate()
          ? { scenarios: [] }
          : { machine_id: this.machineId, password: this.password },
      ),
      step,
      authenticated: false,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw this.failure({ step, result, hint: this.loginHint(result) });
    }

    const token: unknown =
      result.bodyJson && typeof result.bodyJson === "object"
        ? (result.bodyJson as JSONObject)["token"]
        : undefined;

    if (typeof token !== "string" || !token) {
      throw new APIException(
        `${step} returned no token. A proxy in front of LAPI may be answering in its place.`,
      );
    }

    this.token = token;
    this.signedInAs = readCrowdSecTokenMachineId(token);
  }

  /*
   * Every one of this connection's decisions LAPI holds in force - its
   * bans and its captchas; with no connection, every one of OneUptime's
   * there, whichever connection made it.
   */
  public async listOwnDecisions(
    connectionId: string | null,
    now: Date = new Date(),
  ): Promise<Array<CrowdSecHeldDecision>> {
    const step: string = "CrowdSec Local API alerts read";
    const query: string = new URLSearchParams({
      scenario: CROWDSEC_ONEUPTIME_SCENARIO,
      origin: CROWDSEC_ONEUPTIME_ORIGIN,
      has_active_decision: "true",
      limit: "0",
    }).toString();

    const alerts: Array<JSONObject> = await this.readAlerts({ step, query });
    const held: Array<CrowdSecHeldDecision> = [];

    for (const alert of alerts) {
      const meta: Map<string, Array<string>> = readCrowdSecMeta(
        alert["meta"] as JSONValue,
      );

      const connections: Array<string> =
        meta.get(CROWDSEC_META_CONNECTION) || [];

      // Another connection's, another project's, or a person's: not this one's.
      if (
        connectionId === null
          ? connections.length === 0
          : !connections.includes(connectionId)
      ) {
        continue;
      }

      const decisions: JSONValue = alert["decisions"] as JSONValue;

      for (const decision of Array.isArray(decisions) ? decisions : []) {
        const read: CrowdSecHeldDecision | null = readDecision({
          alert,
          decision,
          meta,
          now,
        });

        if (
          !read ||
          read.scenario !== CROWDSEC_ONEUPTIME_SCENARIO ||
          read.origin !== CROWDSEC_ONEUPTIME_ORIGIN
        ) {
          continue;
        }

        held.push(read);
      }
    }

    return held;
  }

  /*
   * The decisions in force on exactly `value` - an address of scope Ip, a
   * range of scope Range - whoever made them: CrowdSec's scenarios, a
   * person with cscli, the Console, a blocklist. Never OneUptime's own,
   * which its blocklist keeps. What lifting CrowdSec's ban of one of the
   * project's own addresses ends (#11519).
   */
  public async findDecisionsOn(
    data: { scope: CrowdSecScope.Ip | CrowdSecScope.Range; value: string },
    now: Date = new Date(),
  ): Promise<Array<CrowdSecHeldDecision>> {
    const step: string = "CrowdSec Local API decisions read";
    const wanted: NetworkAddressBlock | null = NetworkAddressBlockUtil.parse(
      data.value,
    );

    if (!wanted) {
      throw new BadDataException(
        `${data.value} is not an address or a range CrowdSec holds decisions on.`,
      );
    }

    const query: string = new URLSearchParams({
      [data.scope === CrowdSecScope.Range ? "range" : "ip"]: data.value,
      has_active_decision: "true",
      limit: "0",
    }).toString();

    const alerts: Array<JSONObject> = await this.readAlerts({ step, query });
    const found: Array<CrowdSecHeldDecision> = [];
    const seen: Set<string> = new Set();

    for (const alert of alerts) {
      const meta: Map<string, Array<string>> = readCrowdSecMeta(
        alert["meta"] as JSONValue,
      );
      const decisions: JSONValue = alert["decisions"] as JSONValue;

      for (const decision of Array.isArray(decisions) ? decisions : []) {
        const read: CrowdSecHeldDecision | null = readDecision({
          alert,
          decision,
          meta,
          now,
        });
        const held: NetworkAddressBlock | null = read
          ? NetworkAddressBlockUtil.parse(read.value)
          : null;

        if (
          !read ||
          !held ||
          seen.has(read.id) ||
          read.scenario === CROWDSEC_ONEUPTIME_SCENARIO ||
          read.scope.toLowerCase() !== data.scope.toLowerCase() ||
          held.text !== wanted.text
        ) {
          continue;
        }

        seen.add(read.id);
        found.push(read);
      }
    }

    return found;
  }

  // Each batch of decisions, as LAPI took it or not.
  public async addDecisions(
    decisions: Array<CrowdSecDecisionRequest>,
    now: Date = new Date(),
  ): Promise<Array<CrowdSecDecisionBatchResult>> {
    const results: Array<CrowdSecDecisionBatchResult> = [];
    const at: string = now.toISOString().replace(/\.\d{3}Z$/, "Z");

    for (
      let index: number = 0;
      index < decisions.length;
      index += CROWDSEC_DECISIONS_PER_REQUEST
    ) {
      const batch: Array<CrowdSecDecisionRequest> = decisions.slice(
        index,
        index + CROWDSEC_DECISIONS_PER_REQUEST,
      );
      const step: string = "CrowdSec Local API decision";

      try {
        const result: ResponseHttpResult = await this.sendAuthenticated({
          method: "POST",
          path: "/v1/alerts",
          body: JSON.stringify(
            batch.map((decision: CrowdSecDecisionRequest): JSONObject => {
              return CrowdSecLapiClient.toAlert(decision, at);
            }),
          ),
          step,
        });

        if (!ResponseHttp.isSuccess(result)) {
          results.push({
            decisions: batch,
            isDone: false,
            alertIds: [],
            error: this.failure({ step, result }).message,
          });
          continue;
        }

        results.push({
          decisions: batch,
          isDone: true,
          alertIds: Array.isArray(result.bodyJson)
            ? (result.bodyJson as JSONArray).map((id: JSONValue): string => {
                return String(id);
              })
            : [],
        });
      } catch (error) {
        results.push({
          decisions: batch,
          isDone: false,
          alertIds: [],
          error: this.scrub(
            error instanceof Error ? error.message : String(error),
          ),
        });
      }
    }

    return results;
  }

  // Ends one decision. Done when LAPI ended it, or no longer has it.
  public async deleteDecision(id: string): Promise<void> {
    const step: string = "CrowdSec Local API decision delete";

    if (!DECISION_ID_PATTERN.test(id)) {
      throw new APIException(
        `${step}: OneUptime does not know which CrowdSec decision holds it.`,
      );
    }

    const result: ResponseHttpResult = await this.sendAuthenticated({
      method: "DELETE",
      path: `/v1/decisions/${id}`,
      step,
    });

    if (ResponseHttp.isSuccess(result)) {
      return;
    }

    if (
      (result.statusCode === 404 || result.statusCode === 500) &&
      GONE_DECISION_PATTERN.test(readMessage(result))
    ) {
      return;
    }

    throw this.failure({ step, result });
  }

  /*
   * CrowdSec's own allowlists, with what each holds. None from a LAPI
   * older than allowlists (1.6.8), which knows no such path.
   */
  public async readAllowlists(): Promise<Array<CrowdSecAllowlist>> {
    const step: string = "CrowdSec Local API allowlists read";
    const result: ResponseHttpResult = await this.sendAuthenticated({
      method: "GET",
      path: "/v1/allowlists?with_content=true",
      step,
    });

    if (result.statusCode === 404 || result.statusCode === 405) {
      return [];
    }

    if (!ResponseHttp.isSuccess(result)) {
      throw this.failure({ step, result });
    }

    const lists: Array<CrowdSecAllowlist> = [];

    for (const item of Array.isArray(result.bodyJson)
      ? (result.bodyJson as JSONArray)
      : []) {
      if (!item || typeof item !== "object" || Array.isArray(item)) {
        continue;
      }

      const list: JSONObject = item as JSONObject;
      const items: JSONValue = list["items"] as JSONValue;

      lists.push({
        name: String(list["name"] || ""),
        values: (Array.isArray(items) ? items : [])
          .map((entry: JSONValue): string => {
            return entry && typeof entry === "object" && !Array.isArray(entry)
              ? String((entry as JSONObject)["value"] || "").trim()
              : "";
          })
          .filter(Boolean),
      });
    }

    return lists;
  }

  /*
   * A decision, as the alert LAPI is sent: as `cscli decisions add --type
   * <ban|captcha> --scope <Ip|Range|AS>` writes one.
   */
  public static toAlert(
    decision: CrowdSecDecisionRequest,
    at: string,
  ): JSONObject {
    const duration: string = `${Math.max(1, Math.ceil(decision.durationInSeconds))}s`;

    return {
      scenario: CROWDSEC_ONEUPTIME_SCENARIO,
      scenario_hash: "",
      scenario_version: "",
      message: decision.message,
      events_count: 1,
      events: [],
      start_at: at,
      stop_at: at,
      capacity: 0,
      leakspeed: "0",
      simulated: false,
      remediation: true,
      kind: CROWDSEC_ONEUPTIME_ALERT_KIND,
      source: CrowdSecLapiClient.toSource(decision),
      decisions: [
        {
          duration,
          origin: CROWDSEC_ONEUPTIME_ORIGIN,
          scenario: CROWDSEC_ONEUPTIME_SCENARIO,
          scope: decision.scope,
          type: decision.type || CROWDSEC_DECISION_BAN,
          value: decision.value,
        },
      ],
      meta: decision.meta.map(
        (item: { key: string; value: string }): JSONObject => {
          return { key: item.key, value: item.value };
        },
      ),
    };
  }

  // The alert's source, as cscli writes it for the decision's scope.
  private static toSource(decision: CrowdSecDecisionRequest): JSONObject {
    switch (decision.scope) {
      case CrowdSecScope.Range:
        return {
          scope: CrowdSecScope.Range,
          value: decision.value,
          range: decision.value,
        };
      case CrowdSecScope.As:
        return {
          scope: CrowdSecScope.As,
          value: decision.value,
          as_number: decision.value,
        };
      default:
        return {
          scope: CrowdSecScope.Ip,
          value: decision.value,
          ip: decision.value,
        };
    }
  }

  private async readAlerts(data: {
    step: string;
    query: string;
  }): Promise<Array<JSONObject>> {
    const result: ResponseHttpResult = await this.sendAuthenticated({
      method: "GET",
      path: `/v1/alerts?${data.query}`,
      step: data.step,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw this.failure({ step: data.step, result });
    }

    if (result.bodyJson !== null && !Array.isArray(result.bodyJson)) {
      throw new APIException(
        `${data.step} returned something other than a list of alerts.`,
      );
    }

    return ((result.bodyJson as JSONArray | null) || []).filter(
      (item: JSONValue): boolean => {
        return (
          Boolean(item) && typeof item === "object" && !Array.isArray(item)
        );
      },
    ) as Array<JSONObject>;
  }

  private loginHint(result: ResponseHttpResult): string {
    const message: string = readMessage(result).toLowerCase();

    if (this.usesClientCertificate()) {
      if (message.includes("doesn't match expected ou")) {
        return CROWDSEC_LOGIN_HINTS.certificateOu;
      }

      if (message.includes("attempted to auth with tls cert")) {
        return CROWDSEC_LOGIN_HINTS.certificateMachineTaken;
      }

      if (message.includes("machine_id in body is required")) {
        return CROWDSEC_LOGIN_HINTS.certificateNotAsked;
      }

      if (message.includes("revoked")) {
        return CROWDSEC_LOGIN_HINTS.certificateRevoked;
      }

      return CROWDSEC_LOGIN_HINTS.certificate;
    }

    if (message.includes("not validated")) {
      return CROWDSEC_LOGIN_HINTS.validated;
    }

    if (message.includes("not found")) {
      return CROWDSEC_LOGIN_HINTS.missing;
    }

    if (message.includes("configured to use")) {
      return CROWDSEC_LOGIN_HINTS.method;
    }

    return CROWDSEC_LOGIN_HINTS.password;
  }

  private async sendAuthenticated(data: {
    method: "GET" | "POST" | "DELETE";
    path: string;
    body?: string | undefined;
    step: string;
  }): Promise<ResponseHttpResult> {
    if (!this.token) {
      await this.login();
    }

    const result: ResponseHttpResult = await this.send({
      ...data,
      authenticated: true,
    });

    // A token that lapsed mid-pass (LAPI's last an hour): once more, signed in again.
    if (result.statusCode === 401) {
      this.token = null;
      await this.login();

      return await this.send({ ...data, authenticated: true });
    }

    return result;
  }

  // The certificates of every request, for that request alone.
  private getTlsOptions(): TargetTlsOptions | undefined {
    if (!this.baseUrl.startsWith("https:")) {
      return undefined;
    }

    const options: TargetTlsOptions = {};

    if (this.usesCaCertificate()) {
      options.ca = this.tls.caCertificate;
    }

    if (this.usesClientCertificate()) {
      options.cert = this.tls.clientCertificate;
      options.key = this.tls.clientKey;
    }

    return Object.keys(options).length > 0 ? options : undefined;
  }

  private async send(data: {
    method: "GET" | "POST" | "DELETE";
    path: string;
    body?: string | undefined;
    step: string;
    authenticated: boolean;
  }): Promise<ResponseHttpResult> {
    const headers: Dictionary<string> = {
      "User-Agent": this.userAgent,
      Accept: "application/json",
    };

    if (data.body !== undefined) {
      headers["Content-Type"] = "application/json";
    }

    if (data.authenticated && this.token) {
      headers["Authorization"] = `Bearer ${this.token}`;
    }

    const tls: TargetTlsOptions | undefined = this.getTlsOptions();

    try {
      return await ResponseHttp.send({
        transport: this.transport,
        request: {
          method: data.method,
          url: `${this.baseUrl}${data.path}`,
          headers,
          ...(data.body !== undefined ? { body: data.body } : {}),
          acceptAnyStatus: true,
          ...(tls ? { tls } : {}),
        },
        step: data.step,
        secrets: this.secrets(),
      });
    } catch (error) {
      // A refused certificate is said by which one it was (#11517).
      const certificate: string | null = describeCrowdSecCertificateFailure({
        code: getRequestErrorCode(error),
        message: error instanceof Error ? error.message : String(error),
        host: new URL(this.baseUrl).hostname,
        hasCaCertificate: this.usesCaCertificate(),
        hasClientCertificate: this.usesClientCertificate(),
      });

      if (certificate) {
        throw withRequestErrorCause(
          new CrowdSecCertificateException(
            `${data.step} could not be completed. ${certificate}`,
          ),
          error,
        );
      }

      throw error;
    }
  }

  private failure(data: {
    step: string;
    result: ResponseHttpResult;
    hint?: string | undefined;
  }): APIException {
    return ResponseHttp.failure({
      step: data.step,
      result: data.result,
      secrets: this.secrets(),
      hint: data.hint,
    });
  }

  private scrub(text: string): string {
    let scrubbed: string = text;

    for (const secret of this.secrets()) {
      scrubbed = scrubbed.split(secret).join("[REDACTED]");
    }

    return scrubbed;
  }

  private secrets(): Array<string> {
    return [this.password, this.token || "", this.tls.clientKey || ""].filter(
      (secret: string) => {
        return secret.length >= 4;
      },
    );
  }
}
