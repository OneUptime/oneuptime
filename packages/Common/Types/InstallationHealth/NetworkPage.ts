import CertificateOrderFailureCauseUtil, {
  CertificateOrderFailureCause,
} from "../CustomDomain/CertificateOrderFailureCause";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
  AddressCheckStepResult,
} from "./AddressCheck";
import AddressCheckFindings, {
  ADDRESS_CHECK_STEP_FINDINGS,
  describeAddressCheckBytes,
} from "./AddressCheckFindings";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthSharedVisitorAddress,
  InstallationHealthTlsCertificateIssue,
} from "./InstallationHealth";
import {
  InstallKindWords,
  getInstallKindWords,
  readServerInstallKind,
} from "./InstallKindWords";
import NetworkCheckUtil, {
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
} from "./NetworkCheck";
import {
  SERVED_CERTIFICATE_FAILING_STATES,
  ServedCertificateFact,
  ServedCertificateState,
} from "./ServedCertificate";

/*
 * ADMIN > HEALTH > NETWORK & DOMAINS (#12982).
 *
 * Whether the network around OneUptime is right, on one page of every
 * edition, in four parts:
 *
 *   - Your address: HTTP_PROTOCOL://HOST opened from the server the way
 *     visitors open it (the address check, #12976) - the name, reaching
 *     this OneUptime, the host name and scheme it arrives with, WebSockets,
 *     a 50 MB request, OTLP over gRPC, HSTS - and the certificate people
 *     get there (#12970).
 *   - Visitor addresses: how many proxies OneUptime trusts
 *     (TRUSTED_PROXY_HOPS), how many addresses X-Forwarded-For held when
 *     the address check's request arrived, and whether several people sign
 *     in from one private address.
 *   - Custom domains: every project's, counted by state, with how many
 *     of their certificates fail to renew or expire and why the free ones
 *     fail (#12969). Counts only: a domain is its project's, whose Setup
 *     health says what is wrong with it (#13012), so none is a finding
 *     here.
 *   - Outbound: each host the server's settings use, reached the way
 *     OneUptime's own requests reach it, directly or through the outbound
 *     proxy (the Network check, #12778).
 *
 * The server reads the facts and builds the findings (`build`), with the
 * catalogue's words and fixes, so a row says what `npm run doctor`,
 * diagnose.sh and OneUptime Health say of the same failure. The page reads
 * them back (`parse`) and lays them out in rows (`get*Rows`). React-free
 * and server-safe.
 */

export enum NetworkPageRowState {
  Ok = "ok",
  // Something to fix.
  Failed = "failed",
  // Worth a look.
  Warn = "warn",
  // Worth knowing: nothing to fix.
  Info = "info",
  // Not checked, or nothing to judge by: never a failure.
  NotChecked = "not-checked",
}

// What the server reads of the visitors' addresses.
export interface NetworkPageVisitors {
  // TRUSTED_PROXY_HOPS, as the server reads it.
  trustedProxyHops: number;
  // How many days of sign-ins the shared addresses are read from.
  windowDays: number;
  // Private addresses several people signed in from; null when they could not be read.
  sharedAddresses: Array<InstallationHealthSharedVisitorAddress> | null;
}

// Every project's custom domains, counted.
export interface NetworkPageCustomDomainCounts {
  total: number;
  // Whose CNAME record was found pointing here.
  verified: number;
  // Served with a free certificate OneUptime got.
  issued: number;
  // Served with a certificate their owner uploaded.
  uploaded: number;
}

// Why the free certificates' last orders failed: how many domains for each cause.
export interface NetworkPageFailureReason {
  cause: CertificateOrderFailureCause;
  domains: number;
}

/*
 * A free certificate the renewals found something wrong with (#12969):
 * expired or about to, or failing to renew. The page counts it; it never
 * names it.
 */
export interface NetworkPageCertificateFact {
  domain: string;
  // HOST's own certificate, which Your address shows: never counted here.
  isPrimaryHost?: boolean | undefined;
  status: string;
  recentOrderFailures: number;
  lastOrderCause?: string | null | undefined;
}

// Every project's custom domains' certificates, counted.
export interface NetworkPageCustomDomainCertificates {
  // Free certificates whose renewal keeps failing.
  failing: number;
  // Free certificates expired, or about to.
  expiring: number;
  // Uploaded certificates that expire soon, or have.
  uploadedExpiring: number;
  // Most domains first.
  reasons: Array<NetworkPageFailureReason>;
}

export interface NetworkPageCustomDomains
  extends NetworkPageCustomDomainCounts,
    NetworkPageCustomDomainCertificates {}

// What the server reads for the page; each null when it could not be read.
export interface NetworkPageFacts {
  installKind: ServerInstallKind | null;
  // HTTP_PROTOCOL://HOST, as the server is set up: the address people open.
  publicAddress: string | null;
  // The last address check, while it is fresh.
  address: AddressCheckResult | null;
  servedCertificate: ServedCertificateFact | null;
  visitors: NetworkPageVisitors | null;
  customDomainCounts: NetworkPageCustomDomainCounts | null;
  /*
   * Every custom domain's certificates, counted from all the certificates
   * OneUptime keeps (countCustomDomainCertificates), never from HOST's
   * alone.
   */
  customDomainCertificates: NetworkPageCustomDomainCertificates | null;
  // HOST's own certificate, as OneUptime Health reads it (#13012): Your address's.
  tlsCertificateIssues: Array<InstallationHealthTlsCertificateIssue> | null;
  // The last Network check, while it is fresh.
  network: NetworkCheckResult | null;
}

// The findings each part of the page shows.
export interface NetworkPageFindings {
  address: Array<InstallationHealthFinding>;
  visitors: Array<InstallationHealthFinding>;
  outbound: Array<InstallationHealthFinding>;
}

// GET /admin/health/network's `page`.
export interface NetworkPageAnswer {
  readAt: string;
  installKind: ServerInstallKind | null;
  publicAddress: string | null;
  address: AddressCheckResult | null;
  servedCertificate: ServedCertificateFact | null;
  visitors: NetworkPageVisitors | null;
  customDomains: NetworkPageCustomDomains | null;
  network: NetworkCheckResult | null;
  findings: NetworkPageFindings;
}

// Words with {{placeholders}}, and what fills them.
export interface NetworkPageWords {
  words: string;
  values: Record<string, string>;
}

// One row of the page.
export interface NetworkPageRow {
  // Unique within its part.
  key: string;
  // English, the key the Admin Dashboard translates it by.
  title: string;
  state: NetworkPageRowState;
  // What was seen; null when the state says it all.
  detail: NetworkPageWords | null;
  // Outbound: the host and port asked, as written.
  target?: string | undefined;
  // Outbound: how the server reaches the host, directly or through the proxy.
  route?: NetworkPageWords | undefined;
  // Outbound: how long connecting took, when it was reachable.
  latencyMs?: number | null | undefined;
  /*
   * The fix of a row that says what is wrong in `detail`: reaching the
   * address, in the doctor's words.
   */
  fix?: string | undefined;
  // What is wrong and its fix, as OneUptime Health says it.
  finding: InstallationHealthFinding | null;
}

export const NETWORK_PAGE_TITLES: Readonly<{
  dns: string;
  reach: string;
  host: string;
  forwardedProto: string;
  webSocket: string;
  requestSize: string;
  grpc: string;
  hsts: string;
  certificate: string;
  trustedProxyHops: string;
  forwardedFor: string;
  sharedAddresses: string;
  aroundTheProxy: string;
}> = {
  dns: translationKey("DNS"),
  reach: translationKey("Reaches this OneUptime"),
  host: translationKey("Host name"),
  forwardedProto: translationKey("HTTPS behind the proxy"),
  webSocket: translationKey("WebSockets"),
  requestSize: translationKey("Requests of 50 MB"),
  grpc: translationKey("OTLP over gRPC"),
  hsts: translationKey("HSTS"),
  certificate: translationKey("Certificate"),
  trustedProxyHops: translationKey("Trusted proxy hops"),
  forwardedFor: translationKey("Hops seen in X-Forwarded-For"),
  sharedAddresses: translationKey("Shared visitor addresses"),
  aroundTheProxy: translationKey("Gateway around the proxy"),
};

/*
 * What a row says of what it saw. Reaching the address, and not, in the
 * words `npm run doctor` says them (Scripts/Install/Doctor.js,
 * addressFindings), with the same fixes.
 */
export const NETWORK_PAGE_WORDS: Readonly<{
  notCheckedYet: string;
  loopbackHost: string;
  notReached: string;
  notHttps: string;
  hostRewritten: string;
  noAnswer: string;
  answered: string;
  resolvesTo: string;
  reaches: string;
  unreachable: string;
  unreachableFix: string;
  notThisOneUptime: string;
  notThisOneUptimeFix: string;
  reachedAs: string;
  reachedAsHttps: string;
  webSocketOpened: string;
  bodyGotThrough: string;
  grpcAnswered: string;
  hsts: string;
  noHsts: string;
  certificate: string;
  certificateNotRead: string;
  certificateUnread: string;
  certificateOverHttp: string;
  trustedProxyHops: string;
  forwardedForMatches: string;
  forwardedForDiffers: string;
  sharedAddressesNone: string;
  sharedAddressesNotRead: string;
  aroundTheProxy: string;
  aroundTheProxyOnQuickstart: string;
  direct: string;
  throughProxy: string;
}> = {
  notCheckedYet: translationKey("Not checked in the last day."),
  loopbackHost: translationKey(
    "Not checked: HOST is {{host}}, which only this server opens.",
  ),
  notReached: translationKey(
    "Not checked: the address did not reach this OneUptime.",
  ),
  notHttps: translationKey("Not checked: HTTP_PROTOCOL is http."),
  hostRewritten: translationKey(
    "Not checked: the request reached OneUptime as another host name, so what follows would be said of the wrong page.",
  ),
  noAnswer: translationKey("Not checked: there was no answer to judge by."),
  answered: translationKey("The address answered {{answer}}."),
  resolvesTo: translationKey("Resolves to {{addresses}}."),
  reaches: translationKey("{{address}} reaches this OneUptime."),
  unreachable: translationKey(
    "This server could not open {{address}} ({{answer}}).",
  ),
  unreachableFix: translationKey(
    "If people can open it from elsewhere, nothing is wrong: some networks do not let a server reach its own public address. If they cannot, point HOST's DNS record at this server and open ports 80 and 443 in its firewall.",
  ),
  notThisOneUptime: translationKey(
    "{{address}} answers ({{answer}}), but not as this OneUptime, so people who open it do not reach this server.",
  ),
  notThisOneUptimeFix: translationKey(
    "Point HOST's DNS record at this server. If a proxy is in front, have it pass every request on to OneUptime, with the host name the browser asked for.",
  ),
  reachedAs: translationKey("Reached OneUptime as {{host}}."),
  reachedAsHttps: translationKey("Reached OneUptime as HTTPS."),
  webSocketOpened: translationKey("A WebSocket opened on /realtime/."),
  bodyGotThrough: translationKey("A request of {{size}} got through."),
  grpcAnswered: translationKey(
    "A gRPC call over HTTP/2 was answered by OneUptime.",
  ),
  hsts: translationKey("Strict-Transport-Security: {{value}}"),
  noHsts: translationKey(
    "No Strict-Transport-Security header: a browser that opens the address over http:// is not sent to https:// before it asks.",
  ),
  certificate: translationKey("Issued by {{issuer}}, expires {{expiresAt}}."),
  certificateNotRead: translationKey(
    "Not read: this server could not open {{address}} ({{reason}}).",
  ),
  certificateUnread: translationKey(
    "Not read: the certificate could not be read just now.",
  ),
  certificateOverHttp: translationKey(
    "Not checked: HTTP_PROTOCOL is http, so no certificate is served.",
  ),
  /*
   * The step that makes the setting safe comes first, as wherever OneUptime
   * names it (#12792): what a proxy writes in X-Forwarded-For is the
   * visitor's address only while nobody reaches OneUptime around it.
   */
  trustedProxyHops: translationKey(
    "Behind a proxy of your own, make it the only way in to OneUptime: TRUSTED_PROXY_HOPS is {{hops}}, so OneUptime reads each visitor's address that many addresses from the end of X-Forwarded-For, OneUptime's own ingress included.",
  ),
  forwardedForMatches: translationKey(
    "The address check's request arrived with {{count}} in X-Forwarded-For, as many as OneUptime trusts.",
  ),
  forwardedForDiffers: translationKey(
    "The address check's request arrived with {{count}} in X-Forwarded-For, and OneUptime trusts {{hops}}. Visitors who come another way, such as through a CDN this server's own request skips, may arrive with more: Shared visitor addresses below says when OneUptime takes a proxy's address for theirs.",
  ),
  sharedAddressesNone: translationKey(
    "No private address several people signed in from in the last {{days}} days.",
  ),
  sharedAddressesNotRead: translationKey(
    "Not read: the sign-ins could not be read.",
  ),
  aroundTheProxy: translationKey(
    "Checked where OneUptime runs: npm run doctor on Docker Compose and diagnose.sh on Kubernetes say when its gateway can be opened without going through your proxy.",
  ),
  /*
   * The standalone quickstart's (#13059): its doctor reads neither its
   * ports nor TRUSTED_PROXY_HOPS (Scripts/Install/QuickstartDoctor.js),
   * so nothing says it. Its gateway's ports are .env's
   * ONEUPTIME_HTTP_PORT and STATUS_PAGE_HTTPS_PORT, as on Docker Compose.
   */
  aroundTheProxyOnQuickstart: translationKey(
    "Not checked on the quickstart: its doctor does not say when its gateway can be opened without going through your proxy. With the proxy on this server, publish the gateway on 127.0.0.1 only, such as ONEUPTIME_HTTP_PORT=127.0.0.1:8080 and STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443 in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
  ),
  direct: translationKey("Direct"),
  throughProxy: translationKey("Through the proxy {{proxy}}"),
};

/*
 * Where the gateway around the proxy is checked, beside `aroundTheProxy`,
 * which names Docker Compose's and Kubernetes' doctors: the standalone
 * quickstart's own (#13059), whose doctor does not check it.
 */
export const NETWORK_PAGE_AROUND_THE_PROXY_ON: InstallKindWords = {
  [ServerInstallKind.DockerComposeQuickstart]:
    NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart,
};

/*
 * What the address answered, as `npm run doctor` says it (answerOf, in
 * Scripts/Install/ServerFindings.js, which every doctor uses): Node's error
 * in words where the doctor has them, else as Node said it.
 */
export const NETWORK_PAGE_ANSWER_WORDS: Readonly<Record<string, string>> = {
  ECONNREFUSED: translationKey("connection refused"),
  ENOTFOUND: translationKey("the name does not resolve"),
  EAI_AGAIN: translationKey("the name does not resolve"),
  ETIMEDOUT: translationKey("no answer in time"),
  ECONNRESET: translationKey("the connection was closed"),
  EHOSTUNREACH: translationKey("the host cannot be reached"),
};

// What a step's answer was, in words: "HTTP 502", "connection refused".
export const NETWORK_PAGE_NO_ANSWER: string = translationKey("no answer");

// Why the free certificates' last orders failed, in a few words each (#12969).
export const NETWORK_PAGE_FAILURE_CAUSE_TITLES: Readonly<
  Record<CertificateOrderFailureCause, string>
> = {
  [CertificateOrderFailureCause.Dns]: translationKey(
    "The domain's DNS record does not point here",
  ),
  [CertificateOrderFailureCause.CnameRemoved]: translationKey(
    "The CNAME record was removed",
  ),
  [CertificateOrderFailureCause.Caa]: translationKey(
    "A CAA record does not allow Let's Encrypt",
  ),
  [CertificateOrderFailureCause.RejectedName]: translationKey(
    "Let's Encrypt does not issue for the name",
  ),
  [CertificateOrderFailureCause.NameRateLimit]: translationKey(
    "Let's Encrypt's limit for the name",
  ),
  [CertificateOrderFailureCause.AccountRateLimit]: translationKey(
    "Let's Encrypt's limit for this server's account",
  ),
  [CertificateOrderFailureCause.Connection]: translationKey(
    "Let's Encrypt could not connect to port 80",
  ),
  [CertificateOrderFailureCause.IncorrectResponse]: translationKey(
    "Port 80 did not answer as OneUptime",
  ),
  [CertificateOrderFailureCause.SelfCheck]: translationKey(
    "OneUptime could not open the domain from inside its network",
  ),
  [CertificateOrderFailureCause.LetsEncryptUnreachable]: translationKey(
    "Let's Encrypt could not be reached",
  ),
  [CertificateOrderFailureCause.Other]: translationKey("Another cause"),
};

// The proxy the address check's answers named, as the page names it.
export const NETWORK_PAGE_PROXY_NAMES: Readonly<
  Record<AddressCheckProxy, string>
> = {
  [AddressCheckProxy.Nginx]: "Nginx",
  [AddressCheckProxy.IngressNginx]: "ingress-nginx",
  [AddressCheckProxy.Traefik]: "Traefik",
  [AddressCheckProxy.Caddy]: "Caddy",
  [AddressCheckProxy.Apache]: "Apache",
  [AddressCheckProxy.HaProxy]: "HAProxy",
  [AddressCheckProxy.Envoy]: "Envoy",
  [AddressCheckProxy.Cloudflare]: "Cloudflare",
  [AddressCheckProxy.AwsLoadBalancer]: translationKey("AWS load balancer"),
  [AddressCheckProxy.GoogleLoadBalancer]: translationKey(
    "Google Cloud load balancer",
  ),
};

// The parts of the address check each step is shown in, in order.
const ADDRESS_STEP_TITLES: ReadonlyArray<[AddressCheckStep, string]> = [
  [AddressCheckStep.Dns, NETWORK_PAGE_TITLES.dns],
  [AddressCheckStep.Reach, NETWORK_PAGE_TITLES.reach],
  [AddressCheckStep.Host, NETWORK_PAGE_TITLES.host],
  [AddressCheckStep.ForwardedProto, NETWORK_PAGE_TITLES.forwardedProto],
  [AddressCheckStep.WebSocket, NETWORK_PAGE_TITLES.webSocket],
  [AddressCheckStep.RequestSize, NETWORK_PAGE_TITLES.requestSize],
  [AddressCheckStep.Grpc, NETWORK_PAGE_TITLES.grpc],
  [AddressCheckStep.Hsts, NETWORK_PAGE_TITLES.hsts],
];

// What the finding functions read beyond the page's facts: all well.
const NEUTRAL_FACTS: InstallationHealthFacts = {
  isPostgresConnected: true,
  isClickhouseConnected: true,
  isValkeyConnected: true,
  migrations: null,
  clickhouseDisks: [],
  queues: [],
  version: {
    current: "",
    latest: null,
    isUpdateAvailable: false,
    isUpdateCheckDisabled: true,
  },
  serverSetup: null,
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readText: (value: unknown, limit: number) => string | null = (
  value: unknown,
  limit: number,
): string | null => {
  return typeof value === "string" && value.trim()
    ? value.trim().slice(0, limit)
    : null;
};

const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : 0;
};

// HTTP_PROTOCOL://HOST's host name: an IPv6 address in brackets, or a name.
const HOST_OF_ADDRESS: RegExp = /^https?:\/\/(\[[^\]]*\]|[^/:?#]*)/i;

// An address served over plain HTTP: no certificate to read.
const PLAIN_HTTP_ADDRESS: RegExp = /^http:/i;

// The host name of HTTP_PROTOCOL://HOST, as HOST names it.
const getHostOf: (address: string) => string = (address: string): string => {
  const match: RegExpExecArray | null = HOST_OF_ADDRESS.exec(address);

  return match && match[1] ? match[1] : address;
};

const words: (
  text: string,
  values?: Record<string, string>,
) => NetworkPageWords = (
  text: string,
  values: Record<string, string> = {},
): NetworkPageWords => {
  return { words: text, values: values };
};

export default class NetworkPageUtil {
  /*
   * The page, from what the server read: each part's findings built with
   * the catalogue's words and fixes, and the custom domains counted.
   */
  public static build(data: {
    facts: NetworkPageFacts;
    readAt: Date;
  }): NetworkPageAnswer {
    const facts: NetworkPageFacts = data.facts;

    return {
      readAt: data.readAt.toISOString(),
      installKind: facts.installKind,
      publicAddress: facts.publicAddress,
      address: facts.address,
      servedCertificate: facts.servedCertificate,
      visitors: facts.visitors,
      customDomains: NetworkPageUtil.getCustomDomains(facts),
      network: facts.network,
      findings: NetworkPageUtil.getFindings(facts),
    };
  }

  /*
   * Each part's findings, as OneUptime Health builds them from the same
   * facts: HOST's certificate in Your address. The custom domains are
   * counted, never a finding: each is its project's (#13012).
   */
  public static getFindings(facts: NetworkPageFacts): NetworkPageFindings {
    const healthFacts: InstallationHealthFacts = {
      ...NEUTRAL_FACTS,
      installKind: facts.installKind || undefined,
      networkCheck: facts.network,
      servedCertificate: facts.servedCertificate,
      tlsCertificateIssues: facts.tlsCertificateIssues || [],
      sharedVisitorAddresses: facts.visitors
        ? facts.visitors.sharedAddresses
        : null,
    };

    return {
      address: [
        ...AddressCheckFindings.getFindings(facts.address, facts.installKind),
        ...InstallationHealthUtil.tlsCertificateFindings(healthFacts),
        ...InstallationHealthUtil.servedCertificateFindings(healthFacts),
      ],
      visitors: InstallationHealthUtil.runtimeConfigFindings(
        healthFacts,
      ).filter((finding: InstallationHealthFinding): boolean => {
        return (
          finding.id === InstallationHealthFindingId.SharedVisitorAddresses
        );
      }),
      outbound: InstallationHealthUtil.networkFindings(healthFacts),
    };
  }

  /*
   * The custom domains, counted: by state, and their certificates. Null
   * when either could not be read, so the card says so rather than show
   * none failing.
   */
  public static getCustomDomains(
    facts: NetworkPageFacts,
  ): NetworkPageCustomDomains | null {
    if (!facts.customDomainCounts || !facts.customDomainCertificates) {
      return null;
    }

    return {
      ...facts.customDomainCounts,
      ...facts.customDomainCertificates,
    };
  }

  /*
   * Every custom domain's certificates, counted (#12982): the free ones the
   * renewals found something wrong with (#12969), each once, and why their
   * last orders failed, most domains first; and the uploaded ones that
   * expire soon, or have (#12972), as the server counted them. HOST's own
   * certificate is Your address's, and is never counted here.
   */
  public static countCustomDomainCertificates(data: {
    certificates: Array<NetworkPageCertificateFact>;
    uploadedExpiring: number;
  }): NetworkPageCustomDomainCertificates {
    // A certificate listed twice, expired and failing to renew, is one domain.
    const byDomain: Map<string, NetworkPageCertificateFact> = new Map<
      string,
      NetworkPageCertificateFact
    >();

    for (const certificate of data.certificates) {
      const domain: string = (certificate.domain || "").trim().toLowerCase();

      if (
        domain &&
        certificate.isPrimaryHost !== true &&
        !byDomain.has(domain)
      ) {
        byDomain.set(domain, certificate);
      }
    }

    const certificates: Array<NetworkPageCertificateFact> = Array.from(
      byDomain.values(),
    );
    const domainsByCause: Map<CertificateOrderFailureCause, number> = new Map<
      CertificateOrderFailureCause,
      number
    >();

    for (const certificate of certificates) {
      const cause: CertificateOrderFailureCause | null =
        CertificateOrderFailureCauseUtil.read(certificate.lastOrderCause);

      if (cause && certificate.recentOrderFailures > 0) {
        domainsByCause.set(cause, (domainsByCause.get(cause) || 0) + 1);
      }
    }

    return {
      failing: certificates.filter(
        (certificate: NetworkPageCertificateFact): boolean => {
          return certificate.recentOrderFailures > 0;
        },
      ).length,
      expiring: certificates.filter(
        (certificate: NetworkPageCertificateFact): boolean => {
          return (
            certificate.status === "expired" ||
            certificate.status === "expiring_soon"
          );
        },
      ).length,
      uploadedExpiring: readCount(data.uploadedExpiring),
      reasons: Array.from(domainsByCause.entries())
        .map(
          ([cause, domains]: [
            CertificateOrderFailureCause,
            number,
          ]): NetworkPageFailureReason => {
            return { cause: cause, domains: domains };
          },
        )
        .sort(
          (
            a: NetworkPageFailureReason,
            b: NetworkPageFailureReason,
          ): number => {
            return b.domains - a.domains;
          },
        ),
    };
  }

  // The page as the API answered it; null when it is not one.
  public static parse(value: unknown): NetworkPageAnswer | null {
    if (!isObject(value)) {
      return null;
    }

    const readAt: string | null = readText(value["readAt"], 64);

    if (!readAt || !Number.isFinite(Date.parse(readAt))) {
      return null;
    }

    const findings: Record<string, unknown> = isObject(value["findings"])
      ? value["findings"]
      : {};
    const findingsOf: (key: string) => Array<InstallationHealthFinding> = (
      key: string,
    ): Array<InstallationHealthFinding> => {
      return (
        InstallationHealthUtil.parseAnswer({
          findings: Array.isArray(findings[key]) ? findings[key] : [],
        })?.findings || []
      );
    };

    return {
      readAt: readAt,
      installKind: readServerInstallKind(value["installKind"]) || null,
      publicAddress: readText(value["publicAddress"], 300),
      address: AddressCheckUtil.parse(value["address"]),
      servedCertificate: NetworkPageUtil.parseServedCertificate(
        value["servedCertificate"],
      ),
      visitors: NetworkPageUtil.parseVisitors(value["visitors"]),
      customDomains: NetworkPageUtil.parseCustomDomains(value["customDomains"]),
      network: NetworkCheckUtil.parse(value["network"]),
      findings: {
        address: findingsOf("address"),
        visitors: findingsOf("visitors"),
        outbound: findingsOf("outbound"),
      },
    };
  }

  // Your address: each step of the address check, then the certificate.
  public static getAddressRows(page: NetworkPageAnswer): Array<NetworkPageRow> {
    const rows: Array<NetworkPageRow> = ADDRESS_STEP_TITLES.map(
      ([step, title]: [AddressCheckStep, string]): NetworkPageRow => {
        return NetworkPageUtil.getStepRow({
          page: page,
          step: step,
          title: title,
        });
      },
    );

    rows.push(NetworkPageUtil.getCertificateRow(page));

    return rows;
  }

  // Visitor addresses: the hops OneUptime trusts, those seen, and shared addresses.
  public static getVisitorRows(page: NetworkPageAnswer): Array<NetworkPageRow> {
    const rows: Array<NetworkPageRow> = [];
    const visitors: NetworkPageVisitors | null = page.visitors;
    const seen: number | null = page.address
      ? page.address.forwardedForCount
      : null;

    rows.push({
      key: "trusted-proxy-hops",
      title: NETWORK_PAGE_TITLES.trustedProxyHops,
      state: visitors
        ? NetworkPageRowState.Info
        : NetworkPageRowState.NotChecked,
      detail: visitors
        ? words(NETWORK_PAGE_WORDS.trustedProxyHops, {
            hops: String(visitors.trustedProxyHops),
          })
        : null,
      finding: null,
    });

    rows.push({
      key: "forwarded-for",
      title: NETWORK_PAGE_TITLES.forwardedFor,
      state:
        seen === null || !visitors
          ? NetworkPageRowState.NotChecked
          : seen === visitors.trustedProxyHops
            ? NetworkPageRowState.Ok
            : NetworkPageRowState.Info,
      detail:
        seen === null || !visitors
          ? words(NETWORK_PAGE_WORDS.notCheckedYet)
          : words(
              seen === visitors.trustedProxyHops
                ? NETWORK_PAGE_WORDS.forwardedForMatches
                : NETWORK_PAGE_WORDS.forwardedForDiffers,
              {
                count: String(seen),
                hops: String(visitors.trustedProxyHops),
              },
            ),
      finding: null,
    });

    const shared: InstallationHealthFinding | null =
      page.findings.visitors[0] || null;

    rows.push({
      key: "shared-addresses",
      title: NETWORK_PAGE_TITLES.sharedAddresses,
      state: shared
        ? NetworkPageRowState.Warn
        : visitors && visitors.sharedAddresses
          ? NetworkPageRowState.Ok
          : NetworkPageRowState.NotChecked,
      detail: shared
        ? null
        : visitors && visitors.sharedAddresses
          ? words(NETWORK_PAGE_WORDS.sharedAddressesNone, {
              days: String(visitors.windowDays),
            })
          : words(NETWORK_PAGE_WORDS.sharedAddressesNotRead),
      finding: shared,
    });

    rows.push({
      key: "around-the-proxy",
      title: NETWORK_PAGE_TITLES.aroundTheProxy,
      state: NetworkPageRowState.NotChecked,
      detail: words(
        getInstallKindWords({
          installKind: page.installKind,
          both: NETWORK_PAGE_WORDS.aroundTheProxy,
          byInstallKind: NETWORK_PAGE_AROUND_THE_PROXY_ON,
        }),
      ),
      finding: null,
    });

    return rows;
  }

  /*
   * Outbound: each host the Network check asked about, with how it was
   * reached and, when it failed, its finding: the names that did not
   * resolve share one.
   */
  public static getOutboundRows(
    page: NetworkPageAnswer,
  ): Array<NetworkPageRow> {
    if (!page.network) {
      return [];
    }

    return page.network.hosts.map(
      (host: NetworkCheckHostResult): NetworkPageRow => {
        const failed: boolean = NetworkCheckUtil.isFailure(host.outcome);
        const finding: InstallationHealthFinding | null = failed
          ? page.findings.outbound.find(
              (candidate: InstallationHealthFinding): boolean => {
                return host.outcome === NetworkCheckOutcome.DnsFailed
                  ? candidate.id ===
                      InstallationHealthFindingId.NetworkDnsFailed
                  : candidate.id.endsWith(
                      `-${host.service}-${host.host}-${host.port}`,
                    );
              },
            ) || null
          : null;

        return {
          key: `${host.service}-${host.host}-${host.port}`,
          title: INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES[host.service],
          state:
            host.outcome === NetworkCheckOutcome.Reachable
              ? NetworkPageRowState.Ok
              : failed
                ? NetworkPageRowState.Failed
                : NetworkPageRowState.NotChecked,
          detail: null,
          target: `${host.host}:${host.port}`,
          route: host.via
            ? words(NETWORK_PAGE_WORDS.throughProxy, { proxy: host.via })
            : words(NETWORK_PAGE_WORDS.direct),
          latencyMs:
            host.outcome === NetworkCheckOutcome.Reachable
              ? host.latencyMs
              : null,
          finding: finding,
        };
      },
    );
  }

  /*
   * Everything the page shows, for a support request: the answer itself,
   * each finding with its sentence and fix in English.
   */
  public static toSupportText(page: NetworkPageAnswer): string {
    return JSON.stringify(
      {
        kind: "oneuptime-network-and-domains",
        ...JSON.parse(JSON.stringify(page)),
      },
      null,
      2,
    );
  }

  /*
   * What the address answered a step, as `npm run doctor` says it
   * (answerOf): "HTTP 502", "connection refused", Node's code where the
   * doctor has no words for it.
   */
  public static getAnswerWords(step: AddressCheckStepResult): string {
    if (step.status !== null) {
      return `HTTP ${step.status}`;
    }

    if (step.error) {
      return NETWORK_PAGE_ANSWER_WORDS[step.error] || step.error;
    }

    return NETWORK_PAGE_NO_ANSWER;
  }

  private static getStepRow(data: {
    page: NetworkPageAnswer;
    step: AddressCheckStep;
    title: string;
  }): NetworkPageRow {
    const result: AddressCheckResult | null = data.page.address;
    const row: NetworkPageRow = {
      key: data.step,
      title: data.title,
      state: NetworkPageRowState.NotChecked,
      detail: words(NETWORK_PAGE_WORDS.notCheckedYet),
      finding: null,
    };

    if (!result) {
      return row;
    }

    const step: AddressCheckStepResult | undefined = result.steps.find(
      (candidate: AddressCheckStepResult): boolean => {
        return candidate.step === data.step;
      },
    );

    if (!step) {
      return row;
    }

    if (step.outcome === AddressCheckOutcome.Ok) {
      return {
        ...row,
        state: NetworkPageRowState.Ok,
        detail: NetworkPageUtil.getOkWords(result, step),
      };
    }

    // The name and reaching the address, in the doctor's words and with its fixes.
    if (
      data.step === AddressCheckStep.Dns ||
      data.step === AddressCheckStep.Reach
    ) {
      if (step.reason === AddressCheckReason.NotPassedOn) {
        return {
          ...row,
          state: NetworkPageRowState.Failed,
          detail: words(NETWORK_PAGE_WORDS.notThisOneUptime, {
            address: result.address,
            answer: NetworkPageUtil.getAnswerWords(step),
          }),
          fix: NETWORK_PAGE_WORDS.notThisOneUptimeFix,
        };
      }

      if (step.error || step.outcome === AddressCheckOutcome.Failed) {
        return {
          ...row,
          state: NetworkPageRowState.Warn,
          detail: words(NETWORK_PAGE_WORDS.unreachable, {
            address: result.address,
            answer: NetworkPageUtil.getAnswerWords(step),
          }),
          fix: NETWORK_PAGE_WORDS.unreachableFix,
        };
      }
    }

    if (step.outcome === AddressCheckOutcome.NotChecked) {
      return {
        ...row,
        detail: NetworkPageUtil.getNotCheckedWords(result, step),
      };
    }

    // No Strict-Transport-Security header: worth knowing.
    if (data.step === AddressCheckStep.Hsts) {
      return {
        ...row,
        state: NetworkPageRowState.Info,
        detail: words(NETWORK_PAGE_WORDS.noHsts),
      };
    }

    // What the proxy let through, and not: its finding, with the fix for that proxy.
    const findingId: InstallationHealthFindingId | undefined =
      ADDRESS_CHECK_STEP_FINDINGS[data.step];
    const finding: InstallationHealthFinding | null = findingId
      ? data.page.findings.address.find(
          (candidate: InstallationHealthFinding): boolean => {
            return candidate.id === findingId;
          },
        ) || null
      : null;

    /*
     * Red when it did not get through, whatever the finding's level: live
     * updates still fall back to long-polling, but the row says what the
     * proxy stopped.
     */
    return {
      ...row,
      state:
        step.outcome === AddressCheckOutcome.Failed
          ? NetworkPageRowState.Failed
          : NetworkPageRowState.Info,
      detail: finding
        ? null
        : words(NETWORK_PAGE_WORDS.answered, {
            answer: NetworkPageUtil.getAnswerWords(step),
          }),
      finding: finding,
    };
  }

  private static getNotCheckedWords(
    result: AddressCheckResult,
    step: AddressCheckStepResult,
  ): NetworkPageWords {
    switch (step.reason) {
      case AddressCheckReason.LoopbackHost:
        return words(NETWORK_PAGE_WORDS.loopbackHost, {
          host: getHostOf(result.address),
        });
      case AddressCheckReason.NotHttps:
        return words(NETWORK_PAGE_WORDS.notHttps);
      case AddressCheckReason.HostRewritten:
        return words(NETWORK_PAGE_WORDS.hostRewritten);
      case AddressCheckReason.Unreachable:
        return words(NETWORK_PAGE_WORDS.notReached);
      default:
        return words(NETWORK_PAGE_WORDS.noAnswer);
    }
  }

  private static getOkWords(
    result: AddressCheckResult,
    step: AddressCheckStepResult,
  ): NetworkPageWords | null {
    switch (step.step) {
      case AddressCheckStep.Dns:
        return step.value
          ? words(NETWORK_PAGE_WORDS.resolvesTo, { addresses: step.value })
          : null;
      case AddressCheckStep.Reach:
        return words(NETWORK_PAGE_WORDS.reaches, { address: result.address });
      case AddressCheckStep.Host:
        return step.value
          ? words(NETWORK_PAGE_WORDS.reachedAs, { host: step.value })
          : null;
      case AddressCheckStep.ForwardedProto:
        return words(NETWORK_PAGE_WORDS.reachedAsHttps);
      case AddressCheckStep.WebSocket:
        return words(NETWORK_PAGE_WORDS.webSocketOpened);
      case AddressCheckStep.RequestSize:
        return words(NETWORK_PAGE_WORDS.bodyGotThrough, {
          size: describeAddressCheckBytes(step.bytes),
        });
      case AddressCheckStep.Grpc:
        return words(NETWORK_PAGE_WORDS.grpcAnswered);
      case AddressCheckStep.Hsts:
        return step.value
          ? words(NETWORK_PAGE_WORDS.hsts, { value: step.value })
          : null;
      default:
        return null;
    }
  }

  // The certificate people get at HOST (#12970), and its finding.
  private static getCertificateRow(page: NetworkPageAnswer): NetworkPageRow {
    const served: ServedCertificateFact | null = page.servedCertificate;
    const finding: InstallationHealthFinding | null =
      page.findings.address.find(
        (candidate: InstallationHealthFinding): boolean => {
          return (
            candidate.id === InstallationHealthFindingId.TlsServedCertificate ||
            candidate.id.startsWith(
              `${InstallationHealthFindingId.TlsCertificateExpiry}`,
            )
          );
        },
      ) || null;
    const isHttp: boolean = PLAIN_HTTP_ADDRESS.test(page.publicAddress || "");
    const row: NetworkPageRow = {
      key: "certificate",
      title: NETWORK_PAGE_TITLES.certificate,
      state: NetworkPageRowState.NotChecked,
      detail: words(
        isHttp
          ? NETWORK_PAGE_WORDS.certificateOverHttp
          : NETWORK_PAGE_WORDS.certificateUnread,
      ),
      finding: finding,
    };

    if (!served) {
      return finding
        ? { ...row, state: NetworkPageRowState.Failed, detail: null }
        : row;
    }

    if (served.state === ServedCertificateState.Unreachable) {
      return {
        ...row,
        detail: words(NETWORK_PAGE_WORDS.certificateNotRead, {
          address: served.address,
          reason: served.reason || NETWORK_PAGE_NO_ANSWER,
        }),
      };
    }

    const isFailing: boolean = SERVED_CERTIFICATE_FAILING_STATES.includes(
      served.state,
    );

    return {
      ...row,
      state: isFailing
        ? NetworkPageRowState.Failed
        : finding || served.state === ServedCertificateState.ExpiringSoon
          ? NetworkPageRowState.Warn
          : NetworkPageRowState.Ok,
      detail:
        finding && isFailing
          ? null
          : words(NETWORK_PAGE_WORDS.certificate, {
              issuer: served.issuer || "-",
              expiresAt: served.expiresAt || "-",
            }),
    };
  }

  private static parseServedCertificate(
    value: unknown,
  ): ServedCertificateFact | null {
    if (!isObject(value)) {
      return null;
    }

    const state: string = String(value["state"]);
    const address: string | null = readText(value["address"], 300);
    const checkedAt: string | null = readText(value["checkedAt"], 64);

    if (
      !(Object.values(ServedCertificateState) as Array<string>).includes(
        state,
      ) ||
      !address ||
      !checkedAt
    ) {
      return null;
    }

    const issuer: string | null = readText(value["issuer"], 300);
    const expiresAt: string | null = readText(value["expiresAt"], 64);
    const reason: string | null = readText(value["reason"], 300);

    return {
      state: state as ServedCertificateState,
      address: address,
      checkedAt: checkedAt,
      ...(issuer ? { issuer: issuer } : {}),
      ...(expiresAt ? { expiresAt: expiresAt } : {}),
      ...(typeof value["daysUntilExpiry"] === "number"
        ? { daysUntilExpiry: value["daysUntilExpiry"] }
        : {}),
      ...(reason ? { reason: reason } : {}),
    };
  }

  private static parseVisitors(value: unknown): NetworkPageVisitors | null {
    if (!isObject(value)) {
      return null;
    }

    return {
      trustedProxyHops: readCount(value["trustedProxyHops"]),
      windowDays: readCount(value["windowDays"]),
      sharedAddresses: Array.isArray(value["sharedAddresses"])
        ? (value["sharedAddresses"] as Array<unknown>)
            .filter((entry: unknown): entry is Record<string, unknown> => {
              return isObject(entry) && Boolean(readText(entry["address"], 64));
            })
            .map(
              (
                entry: Record<string, unknown>,
              ): InstallationHealthSharedVisitorAddress => {
                return {
                  address: readText(entry["address"], 64) || "",
                  people: readCount(entry["people"]),
                };
              },
            )
            .slice(0, 50)
        : null,
    };
  }

  private static parseCustomDomains(
    value: unknown,
  ): NetworkPageCustomDomains | null {
    if (!isObject(value)) {
      return null;
    }

    return {
      total: readCount(value["total"]),
      verified: readCount(value["verified"]),
      issued: readCount(value["issued"]),
      uploaded: readCount(value["uploaded"]),
      failing: readCount(value["failing"]),
      expiring: readCount(value["expiring"]),
      uploadedExpiring: readCount(value["uploadedExpiring"]),
      reasons: (Array.isArray(value["reasons"]) ? value["reasons"] : [])
        .map((entry: unknown): NetworkPageFailureReason | null => {
          if (!isObject(entry)) {
            return null;
          }

          const cause: CertificateOrderFailureCause | null =
            CertificateOrderFailureCauseUtil.read(entry["cause"]);

          return cause
            ? { cause: cause, domains: readCount(entry["domains"]) }
            : null;
        })
        .filter(
          (
            entry: NetworkPageFailureReason | null,
          ): entry is NetworkPageFailureReason => {
            return entry !== null;
          },
        )
        .slice(0, Object.values(CertificateOrderFailureCause).length),
    };
  }
}
