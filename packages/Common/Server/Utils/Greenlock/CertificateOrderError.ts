import { CertificateOrderFailureCause } from "../../../Types/CustomDomain/CertificateOrderFailureCause";

/*
 * WHAT A FAILED CERTIFICATE ORDER SAYS (#12969).
 *
 * Every failed order used to say the same thing - "Please make sure that
 * your server can be accessed publicly over port 80 (HTTP) and port 443
 * (HTTPS)" - in the domain's Status column, from Check now, in Admin Health
 * and on the CoreSSL log line, because acme-client throws plain Errors and
 * only OneUptime's own Exceptions were passed on. Let's Encrypt's answer says
 * what is wrong, and it is often not the ports: a DNS record that is gone, a
 * CAA record, a rate limit with a time to wait, port 80 answering from
 * another server. So the order's error is read here, and the sentence names
 * what happened and the one thing to do about it:
 *
 *   - Let's Encrypt's answer (acme-client's message is the problem's detail):
 *     "Let's Encrypt refused the certificate for <domain>: <detail>", and
 *     the next step of its kind;
 *   - acme-client's own fetch of the challenge, from inside OneUptime's
 *     network, before it asks Let's Encrypt to check (verifyChallenge, at
 *     http://<domain>/.well-known/acme-challenge/): a failure there is not
 *     Let's Encrypt refusing - hairpin NAT, split DNS or the outbound proxy
 *     can stop it while the internet reaches the domain;
 *   - no answer from Let's Encrypt at all: "OneUptime could not reach Let's
 *     Encrypt", directly or through the outbound proxy. acme-client 5.4
 *     hides such a failure behind "Cannot read properties of undefined
 *     (reading 'config')", so the order's trace (CertificateOrderTrace)
 *     keeps the request that got no answer.
 *
 * On OneUptime Cloud a cause the domain's owner cannot act on - the shared
 * account's limits, Let's Encrypt out of reach, anything unexpected - still
 * says to contact support; a DNS or CAA record is theirs to fix, and said.
 */

export const LETS_ENCRYPT_API_HOST: string = "acme-v02.api.letsencrypt.org";

const ACME_PROBLEM_PREFIX: string = "urn:ietf:params:acme:error:";

// How much of Let's Encrypt's detail, or of an unexpected error, is kept.
const LONGEST_DETAIL_LENGTH: number = 500;

export const CERTIFICATE_ORDER_SUPPORT_SENTENCE: (domain: string) => string = (
  domain: string,
): string => {
  return `Unable to order certificate for ${domain}. Please contact support at support@oneuptime.com for more information.`;
};

// A request of the order that got no answer at all.
export interface CertificateOrderNetworkFailure {
  url: string;
  code?: string | undefined;
  message: string;
}

// Let's Encrypt's last problem document in the order.
export interface CertificateOrderProblem {
  type: string;
  detail: string;
}

export interface CertificateOrderErrorFacts {
  domain: string;
  error: unknown;
  // HOST's own certificate: its records are the admin's.
  isPrimaryHost: boolean;
  isBillingEnabled: boolean;
  // From the order's trace (CertificateOrderTrace).
  networkFailure?: CertificateOrderNetworkFailure | undefined;
  problem?: CertificateOrderProblem | undefined;
  /*
   * The outbound proxy a request to this URL goes through (its host and
   * port, never its user name or password), or null for directly.
   */
  proxyOf: (url: URL) => string | null;
  /*
   * The ACME server the order went to when it is not Let's Encrypt
   * (ACME_DIRECTORY_URL, #12984): the words name it in Let's Encrypt's place.
   */
  certificateAuthority?: CertificateOrderAuthority | undefined;
  /*
   * The DNS provider that added HOST's TXT record, when HOST's name is
   * proved over DNS (ACME_DNS_PROVIDER, #12984): "Cloudflare".
   */
  dnsChallengeProvider?: string | undefined;
}

// An ACME server other than Let's Encrypt: its host, and its directory.
export interface CertificateOrderAuthority {
  host: string;
  directoryUrl: string;
}

// What the words call the ACME server, at the start of a sentence and within one.
interface CertificateOrderAuthorityWords {
  name: string;
  inSentence: string;
  host: string;
  directoryUrl: string;
  isLetsEncrypt: boolean;
}

export interface CertificateOrderErrorAnswer {
  cause: CertificateOrderFailureCause;
  // What the domain's Status column, Check now and the logs say.
  message: string;
}

interface AxiosLikeError {
  code?: unknown;
  config?: { url?: unknown } | undefined;
  response?: { status?: unknown } | undefined;
}

// What Let's Encrypt's answers say, by cause (classify).
const CAA_PATTERN: RegExp = /CAA record.*prevents issuance/i;
const RATE_LIMIT_PATTERN: RegExp =
  /too many (?:certificates|failed authorizations|new orders|registrations|new registrations|currently pending|requests)|rate ?limit|temporarily prevented from requesting/i;
const DNS_PATTERN: RegExp =
  /DNS problem|NXDOMAIN|SERVFAIL|No valid IP addresses found/i;
const REJECTED_NAME_PATTERN: RegExp =
  /Cannot issue for|forbidden by policy|does not end with a valid public suffix|can ?not issue a certificate for an IP|Invalid identifiers? requested|contains an invalid character/i;
const CONNECTION_PATTERN: RegExp =
  /Timeout during connect|Timeout after connect|Connection refused|Connection reset|connection timed out|no route to host|network is unreachable|Error getting validation data/i;
const INCORRECT_RESPONSE_PATTERN: RegExp =
  /Invalid response from|key authorization file|did not match|Invalid host in redirect|Too many redirects|redirect to non/i;
// A rate limit of the installation's own account, not of one name.
const ACCOUNT_LIMIT_PATTERN: RegExp =
  /new orders|from this account|registrations|this IP address|temporarily prevented|currently pending/i;
// acme-client's own check of the challenge, before Let's Encrypt is asked.
const SELF_CHECK_PATTERN: RegExp = /Authorization not found in HTTP response/i;
// The same check of a DNS-01 challenge's TXT record (#12984).
const DNS_SELF_CHECK_PATTERN: RegExp =
  /Authorization not found in DNS TXT record|No TXT records found for name/i;
const SENTENCE_END_PATTERN: RegExp = /[.!?]$/;
/*
 * Node's codes for an HTTPS certificate whose issuer it does not trust: an
 * ACME server of your own whose certificate authority OneUptime is not told
 * to trust yet (#12984).
 */
const UNTRUSTED_ISSUER_CODES: ReadonlyArray<string> = [
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "CERT_UNTRUSTED",
];

export default class CertificateOrderError {
  public static describe(
    facts: CertificateOrderErrorFacts,
  ): CertificateOrderErrorAnswer {
    const domain: string = facts.domain;

    if (
      DNS_SELF_CHECK_PATTERN.test(CertificateOrderError.messageOf(facts.error))
    ) {
      return CertificateOrderError.dnsSelfCheckFailed(facts);
    }

    if (CertificateOrderError.isSelfCheckError(facts.error)) {
      return CertificateOrderError.selfCheckFailed(facts, facts.error);
    }

    const unanswered: CertificateOrderNetworkFailure | null =
      CertificateOrderError.unansweredRequestOf(
        facts.error,
        facts.networkFailure,
      );

    if (unanswered) {
      if (CertificateOrderError.isChallengeUrl(unanswered.url)) {
        return CertificateOrderError.selfCheckFailed(facts, facts.error);
      }

      return CertificateOrderError.letsEncryptUnreachable(
        facts,
        unanswered.url,
        CertificateOrderError.networkReason(unanswered),
        unanswered.code,
      );
    }

    const message: string = CertificateOrderError.messageOf(facts.error);

    const directory: RegExpMatchArray | null = message.match(
      /Attempting to read ACME directory returned (?:error (\d+)|no data)/i,
    );

    if (directory) {
      return CertificateOrderError.letsEncryptUnreachable(
        facts,
        CertificateOrderError.authorityOf(facts).directoryUrl,
        directory[1]
          ? CertificateOrderError.statusReason(Number(directory[1]))
          : "it answered with nothing",
      );
    }

    const problemType: string | undefined =
      facts.problem &&
      facts.problem.detail &&
      message.includes(facts.problem.detail.replace(/\n/g, ""))
        ? facts.problem.type
        : undefined;

    const cause: CertificateOrderFailureCause =
      CertificateOrderError.classifyDetail(message, problemType);

    /*
     * Not an answer of Let's Encrypt's that OneUptime knows - or, on
     * OneUptime Cloud, one about the shared account rather than the domain.
     */
    if (
      cause === CertificateOrderFailureCause.Other &&
      (!problemType || facts.isBillingEnabled)
    ) {
      return {
        cause: CertificateOrderFailureCause.Other,
        message: facts.isBillingEnabled
          ? CERTIFICATE_ORDER_SUPPORT_SENTENCE(domain)
          : `Unable to order certificate for ${domain}: ${CertificateOrderError.sentenceOf(message || "the order failed without saying why")} OneUptime orders again by itself. If it keeps failing, look for ${domain} in the app and worker logs; LOG_LEVEL=DEBUG logs each step.`,
      };
    }

    if (
      cause === CertificateOrderFailureCause.AccountRateLimit &&
      facts.isBillingEnabled
    ) {
      return {
        cause: cause,
        message: CERTIFICATE_ORDER_SUPPORT_SENTENCE(domain),
      };
    }

    const authority: CertificateOrderAuthorityWords =
      CertificateOrderError.authorityOf(facts);

    return {
      cause: cause,
      message: `${authority.name} refused the certificate for ${domain}: ${CertificateOrderError.sentenceOf(message)} ${CertificateOrderError.nextStepOf(
        {
          cause: cause,
          domain: domain,
          isPrimaryHost: facts.isPrimaryHost,
          retryAfter: CertificateOrderError.readRetryAfter(message),
          authority: authority,
          dnsChallengeProvider: facts.dnsChallengeProvider,
        },
      )}`,
    };
  }

  /*
   * The kind of Let's Encrypt's answer: by the problem's type when the
   * order's trace has it, and by its words otherwise - acme-client keeps
   * only the detail.
   */
  public static classifyDetail(
    detail: string,
    problemType?: string | undefined,
  ): CertificateOrderFailureCause {
    const type: string = (problemType || "").startsWith(ACME_PROBLEM_PREFIX)
      ? (problemType || "").slice(ACME_PROBLEM_PREFIX.length)
      : "";

    if (type === "caa") {
      return CertificateOrderFailureCause.Caa;
    }

    if (type === "dns") {
      return CertificateOrderFailureCause.Dns;
    }

    if (type === "rateLimited") {
      return CertificateOrderError.isAccountLimit(detail)
        ? CertificateOrderFailureCause.AccountRateLimit
        : CertificateOrderFailureCause.NameRateLimit;
    }

    if (type === "connection") {
      return CertificateOrderFailureCause.Connection;
    }

    if (type === "incorrectResponse" || type === "tls") {
      return CertificateOrderFailureCause.IncorrectResponse;
    }

    if (type === "rejectedIdentifier") {
      return CertificateOrderFailureCause.RejectedName;
    }

    if (CAA_PATTERN.test(detail)) {
      return CertificateOrderFailureCause.Caa;
    }

    if (RATE_LIMIT_PATTERN.test(detail)) {
      return CertificateOrderError.isAccountLimit(detail)
        ? CertificateOrderFailureCause.AccountRateLimit
        : CertificateOrderFailureCause.NameRateLimit;
    }

    if (DNS_PATTERN.test(detail)) {
      return CertificateOrderFailureCause.Dns;
    }

    if (REJECTED_NAME_PATTERN.test(detail)) {
      return CertificateOrderFailureCause.RejectedName;
    }

    if (CONNECTION_PATTERN.test(detail)) {
      return CertificateOrderFailureCause.Connection;
    }

    if (INCORRECT_RESPONSE_PATTERN.test(detail)) {
      return CertificateOrderFailureCause.IncorrectResponse;
    }

    return CertificateOrderFailureCause.Other;
  }

  /*
   * When Let's Encrypt's rate limit says another order may come: its
   * "retry after 2026-12-05 10:00:00 UTC". Null when it does not say.
   */
  public static readRetryAfter(detail: string): Date | null {
    const match: RegExpMatchArray | null = detail.match(
      /retry after (\d{4}-\d{2}-\d{2})[ T](\d{2}:\d{2}(?::\d{2})?)/i,
    );

    if (!match) {
      return null;
    }

    const time: string = match[2]!.length === 5 ? `${match[2]}:00` : match[2]!;
    const date: Date = new Date(`${match[1]}T${time}Z`);

    return isNaN(date.getTime()) ? null : date;
  }

  // "2026-12-05 10:00 UTC".
  public static formatTime(date: Date): string {
    return `${date.toISOString().slice(0, 16).replace("T", " ")} UTC`;
  }

  // Why a request got no answer, in words: "the connection was refused (ECONNREFUSED)".
  public static networkReason(failure: {
    code?: string | undefined;
    message: string;
  }): string {
    const code: string = (failure.code || "").toUpperCase();
    const named: string | null =
      code === "ENOTFOUND" || code === "EAI_AGAIN"
        ? "the name does not resolve"
        : code === "ECONNREFUSED"
          ? "the connection was refused"
          : code === "ETIMEDOUT" ||
              code === "ECONNABORTED" ||
              code === "ESOCKETTIMEDOUT"
            ? "the connection timed out"
            : code === "ECONNRESET"
              ? "the connection was reset"
              : code === "EHOSTUNREACH" || code === "ENETUNREACH"
                ? "there is no route to it"
                : null;

    if (named) {
      return `${named} (${code})`;
    }

    const message: string = CertificateOrderError.truncate(
      (failure.message || "").trim(),
    );

    if (code && message && !message.includes(code)) {
      return `${message} (${code})`;
    }

    return message || code || "no answer";
  }

  private static selfCheckFailed(
    facts: CertificateOrderErrorFacts,
    error: unknown,
  ): CertificateOrderErrorAnswer {
    const domain: string = facts.domain;
    const challengeUrl: string = `http://${domain}/.well-known/acme-challenge/`;
    const proxy: string | null = CertificateOrderError.proxyOf(
      facts,
      challengeUrl,
    );

    return {
      cause: CertificateOrderFailureCause.SelfCheck,
      message: `OneUptime could not fetch its own challenge at ${challengeUrl} from inside its network${proxy ? ` (through the outbound proxy ${proxy})` : ""}, so it did not ask ${CertificateOrderError.authorityOf(facts).inSentence} to check the domain: ${CertificateOrderError.selfCheckReason(error, facts.networkFailure)}. Check that ${domain} resolves to this server and answers on port 80 from inside the network too: hairpin NAT, split DNS or the outbound proxy can stop it.`,
    };
  }

  /*
   * acme-client's own look-up of HOST's TXT record, after the DNS provider
   * added it (DNS-01, #12984): with the default resolver, then with the
   * zone's own name servers, for a few minutes.
   */
  private static dnsSelfCheckFailed(
    facts: CertificateOrderErrorFacts,
  ): CertificateOrderErrorAnswer {
    const recordName: string = `_acme-challenge.${facts.domain}`;
    const provider: string = facts.dnsChallengeProvider || "your DNS provider";

    return {
      cause: CertificateOrderFailureCause.SelfCheck,
      message: `OneUptime added the TXT record ${recordName} through ${provider}, but could not find it in DNS from this server, so it did not ask ${CertificateOrderError.authorityOf(facts).inSentence} to check the name. Check that ${provider} serves the zone of ${facts.domain}, as the NS records at its registrar say, and that ${recordName} has no CNAME record. OneUptime orders again by itself.`,
    };
  }

  /*
   * The ACME server, as the words name it: Let's Encrypt, or the one
   * ACME_DIRECTORY_URL names (#12984).
   */
  private static authorityOf(
    facts: CertificateOrderErrorFacts,
  ): CertificateOrderAuthorityWords {
    const authority: CertificateOrderAuthority | undefined =
      facts.certificateAuthority;

    if (!authority) {
      return {
        name: "Let's Encrypt",
        inSentence: "Let's Encrypt",
        host: LETS_ENCRYPT_API_HOST,
        directoryUrl: `https://${LETS_ENCRYPT_API_HOST}/directory`,
        isLetsEncrypt: true,
      };
    }

    return {
      name: `The ACME server ${authority.host}`,
      inSentence: `the ACME server ${authority.host}`,
      host: authority.host,
      directoryUrl: authority.directoryUrl,
      isLetsEncrypt: false,
    };
  }

  private static selfCheckReason(
    error: unknown,
    networkFailure: CertificateOrderNetworkFailure | undefined,
  ): string {
    const message: string = CertificateOrderError.messageOf(error);

    if (SELF_CHECK_PATTERN.test(message)) {
      return "the answer did not hold the challenge";
    }

    const status: number | null = CertificateOrderError.statusOf(error);

    if (status) {
      return CertificateOrderError.statusReason(status);
    }

    const unanswered: CertificateOrderNetworkFailure | null =
      CertificateOrderError.unansweredRequestOf(error, networkFailure);

    if (unanswered) {
      return CertificateOrderError.networkReason(unanswered);
    }

    return CertificateOrderError.truncate(message) || "no answer";
  }

  private static letsEncryptUnreachable(
    facts: CertificateOrderErrorFacts,
    url: string,
    reason: string,
    code?: string | undefined,
  ): CertificateOrderErrorAnswer {
    if (facts.isBillingEnabled) {
      return {
        cause: CertificateOrderFailureCause.LetsEncryptUnreachable,
        message: CERTIFICATE_ORDER_SUPPORT_SENTENCE(facts.domain),
      };
    }

    const proxy: string | null = CertificateOrderError.proxyOf(facts, url);
    const authority: CertificateOrderAuthorityWords =
      CertificateOrderError.authorityOf(facts);

    if (!authority.isLetsEncrypt) {
      if (UNTRUSTED_ISSUER_CODES.includes((code || "").toUpperCase())) {
        return {
          cause: CertificateOrderFailureCause.LetsEncryptUnreachable,
          message: `OneUptime does not trust the HTTPS certificate of ${authority.inSentence}: ${reason}. Have OneUptime trust the certificate authority that issued it - its root certificate in the file TRUSTED_CA_CERTIFICATES_FILE names on Docker Compose, or in ssl.trustedCaBundle on Kubernetes - then restart OneUptime.`,
        };
      }

      return {
        cause: CertificateOrderFailureCause.LetsEncryptUnreachable,
        message: proxy
          ? `OneUptime could not reach ${authority.inSentence} through the outbound proxy ${proxy}: ${reason}. Check that the proxy lets this server reach ${authority.host} over HTTPS, or add ${authority.host} to NO_PROXY when it is inside your network.`
          : `OneUptime could not reach ${authority.inSentence} directly, without a proxy: ${reason}. Check ACME_DIRECTORY_URL (${authority.directoryUrl}), and let this server make HTTPS requests to ${authority.host}.`,
      };
    }

    return {
      cause: CertificateOrderFailureCause.LetsEncryptUnreachable,
      message: proxy
        ? `OneUptime could not reach Let's Encrypt (${LETS_ENCRYPT_API_HOST}) through the outbound proxy ${proxy}: ${reason}. Check that the proxy lets this server reach ${LETS_ENCRYPT_API_HOST} over HTTPS.`
        : `OneUptime could not reach Let's Encrypt (${LETS_ENCRYPT_API_HOST}) directly, without a proxy: ${reason}. Let this server make HTTPS requests to ${LETS_ENCRYPT_API_HOST}, or set HTTPS_PROXY to the proxy it must go through.`,
    };
  }

  private static nextStepOf(data: {
    cause: CertificateOrderFailureCause;
    domain: string;
    isPrimaryHost: boolean;
    retryAfter: Date | null;
    authority: CertificateOrderAuthorityWords;
    dnsChallengeProvider?: string | undefined;
  }): string {
    const { domain, authority } = data;
    // HOST's name proved with its TXT record (#12984), not on port 80.
    const dnsProvider: string | undefined = data.isPrimaryHost
      ? data.dnsChallengeProvider
      : undefined;

    switch (data.cause) {
      case CertificateOrderFailureCause.Dns:
        if (dnsProvider) {
          return `Check that ${dnsProvider} serves the zone of ${domain}, as the NS records at its registrar say: ${authority.inSentence} reads the TXT record _acme-challenge.${domain} from the zone's name servers.`;
        }

        return data.isPrimaryHost
          ? `Point the A or AAAA record of ${domain} at this server.`
          : `Check the DNS records of ${domain}: its CNAME record must point at OneUptime, as its DNS Setup shows.`;
      case CertificateOrderFailureCause.Caa:
        return authority.isLetsEncrypt
          ? `Add letsencrypt.org to that CAA record (0 issue "letsencrypt.org"), or remove the record.`
          : `Allow the certificate authority of ${authority.inSentence} in that CAA record, or remove the record.`;
      case CertificateOrderFailureCause.NameRateLimit:
        return data.retryAfter
          ? `Nothing to change: ${authority.inSentence} allows another order after ${CertificateOrderError.formatTime(data.retryAfter)}, and OneUptime orders again by itself.`
          : "Nothing to change: OneUptime orders again by itself once the limit has passed.";
      case CertificateOrderFailureCause.AccountRateLimit:
        if (!authority.isLetsEncrypt) {
          return data.retryAfter
            ? `Nothing to change on the domain: this installation's account on ${authority.inSentence} may order again after ${CertificateOrderError.formatTime(data.retryAfter)}, and OneUptime orders again by itself.`
            : `Nothing to change on the domain: OneUptime orders again by itself once this installation's account on ${authority.inSentence} may order again.`;
        }

        return data.retryAfter
          ? `Nothing to change on the domain: this installation's Let's Encrypt account may order again after ${CertificateOrderError.formatTime(data.retryAfter)}, and OneUptime orders again by itself.`
          : "Nothing to change on the domain: OneUptime orders again by itself once this installation's Let's Encrypt account may order again.";
      case CertificateOrderFailureCause.Connection:
        return authority.isLetsEncrypt
          ? `Let's Encrypt must reach ${domain} on port 80: open port 80 of this server to the internet, and check that the domain's DNS record points at it.`
          : `${authority.name} must reach ${domain} on port 80: let it reach port 80 of this server, and check that the domain's DNS record points at it.`;
      case CertificateOrderFailureCause.IncorrectResponse:
        return `Port 80 of ${domain} reaches another server, or a proxy that does not pass /.well-known/acme-challenge/ on to OneUptime: point the domain at OneUptime, or have the proxy pass that path on.`;
      case CertificateOrderFailureCause.RejectedName:
        if (!authority.isLetsEncrypt) {
          return `${authority.name} does not issue certificates for ${domain}: check which names it may issue certificates for.`;
        }

        return data.isPrimaryHost
          ? "Let's Encrypt issues certificates only for public domain names: set HOST to one."
          : "Let's Encrypt issues certificates only for public domain names it allows: use another domain.";
      default:
        return "OneUptime orders again by itself.";
    }
  }

  // The rate limits of the installation's own account, not of one name.
  private static isAccountLimit(detail: string): boolean {
    return ACCOUNT_LIMIT_PATTERN.test(detail);
  }

  /*
   * The request that got no answer: from the error, when it says (an axios
   * error with a code and no response), or from the order's trace, when
   * acme-client hid it behind a TypeError.
   */
  private static unansweredRequestOf(
    error: unknown,
    networkFailure: CertificateOrderNetworkFailure | undefined,
  ): CertificateOrderNetworkFailure | null {
    const axiosError: AxiosLikeError | null =
      error && typeof error === "object" ? (error as AxiosLikeError) : null;

    if (
      axiosError &&
      !axiosError.response &&
      typeof axiosError.code === "string" &&
      typeof axiosError.config?.url === "string"
    ) {
      return {
        url: axiosError.config.url,
        code: axiosError.code,
        message: CertificateOrderError.messageOf(error),
      };
    }

    if (error instanceof TypeError && networkFailure) {
      return networkFailure;
    }

    return null;
  }

  /*
   * What acme-client's own fetch of the challenge throws: an answer without
   * the challenge, or an HTTP error from the challenge's address. A fetch
   * that got no answer at all is in the order's trace instead.
   */
  private static isSelfCheckError(error: unknown): boolean {
    if (SELF_CHECK_PATTERN.test(CertificateOrderError.messageOf(error))) {
      return true;
    }

    const url: unknown =
      error && typeof error === "object"
        ? (error as AxiosLikeError).config?.url
        : undefined;

    return (
      typeof url === "string" &&
      CertificateOrderError.isChallengeUrl(url) &&
      CertificateOrderError.statusOf(error) !== null
    );
  }

  private static statusOf(error: unknown): number | null {
    const status: unknown =
      error && typeof error === "object"
        ? (error as AxiosLikeError).response?.status
        : undefined;

    return typeof status === "number" && status > 0 ? status : null;
  }

  private static statusReason(status: number): string {
    return status === 407
      ? "the proxy asked for a user name and password (HTTP 407)"
      : `it answered HTTP ${status}`;
  }

  private static isChallengeUrl(url: string): boolean {
    return url.includes("/.well-known/acme-challenge/");
  }

  private static proxyOf(
    facts: CertificateOrderErrorFacts,
    url: string,
  ): string | null {
    try {
      return facts.proxyOf(new URL(url));
    } catch {
      return null;
    }
  }

  private static messageOf(error: unknown): string {
    if (error instanceof Error) {
      return (error.message || "").trim();
    }

    return typeof error === "string" ? error.trim() : "";
  }

  // The detail as one sentence: cut to length, and ended.
  private static sentenceOf(text: string): string {
    const sentence: string = CertificateOrderError.truncate(
      text.replace(/\s+/g, " ").trim(),
    );

    return SENTENCE_END_PATTERN.test(sentence) ? sentence : `${sentence}.`;
  }

  private static truncate(text: string): string {
    return text.length > LONGEST_DETAIL_LENGTH
      ? `${text.slice(0, LONGEST_DETAIL_LENGTH - 3).trimEnd()}...`
      : text;
  }
}
