import OnlineCheck from "../../OnlineCheck";
import MonitorRetry from "../MonitorRetry";
import MonitorCheckBudget from "../MonitorCheckBudget";
import ProxyConfig from "../../ProxyConfig";
import ProbeDnsLookup from "../ProbeDnsLookup";
import CertificateRevocationChecker, {
  CertificateRevocationCheckResult,
  DEFAULT_REVOCATION_CHECK_TIMEOUT_IN_MS,
} from "../CertificateRevocation/CertificateRevocationChecker";
import CertificateRevocationStatus from "Common/Types/Monitor/SSLMonitor/CertificateRevocationStatus";
import URL from "Common/Types/API/URL";
import Hostname from "Common/Types/API/Hostname";
import type { HttpsProxyAgent } from "https-proxy-agent";
import type { HttpProxyAgent } from "http-proxy-agent";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import SslMonitorResponse from "Common/Types/Monitor/SSLMonitor/SslMonitorResponse";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import ObjectUtil from "Common/Utils/ObjectUtil";
import ProbeNetworkFailureUtil, {
  ProbeNetworkFailure,
  ProbeNetworkOperation,
} from "Common/Utils/ProbeNetworkFailureUtil";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import crypto from "crypto";
import { ClientRequest, IncomingMessage } from "http";
import { isIP, Socket } from "net";
import https, { RequestOptions } from "https";
import tls, { TLSSocket } from "tls";
import { writeProbeTimeoutFailureCause } from "Common/Utils/Monitor/ProbeFailureReading";

export interface SslResponse extends SslMonitorResponse {
  isOnline: boolean;
  failureCause: string;
  isTimeout?: boolean | undefined;
  probeAttempts?: Array<ProbeAttempt> | undefined;
  totalAttempts?: number | undefined;
}

export interface SSLMonitorOptions {
  timeout?: PositiveNumber;
  retry?: number | undefined;
  currentRetryCount?: number | undefined;
  monitorId?: ObjectID | undefined;
  isOnlineCheckRequest?: boolean | undefined;
  attempts?: Array<ProbeAttempt> | undefined;
}

/*
 * Node's TLS validation error codes. A strict handshake that fails with one
 * of these has produced a VERDICT about the certificate - the peer is
 * reachable and served a chain, it just is not trustworthy. Anything else
 * (ECONNREFUSED, ENOTFOUND, ETIMEDOUT, ...) is a connection failure and says
 * nothing about the certificate, which is the distinction the old code lost
 * when it treated every strict-pass failure as evidence of self-signing.
 */
const TLS_VALIDATION_ERROR_CODES: Set<string> = new Set<string>([
  "CERT_CHAIN_TOO_LONG",
  "CERT_HAS_EXPIRED",
  "CERT_NOT_YET_VALID",
  "CERT_REJECTED",
  "CERT_REVOKED",
  "CERT_SIGNATURE_FAILURE",
  "CERT_UNTRUSTED",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "HOSTNAME_MISMATCH",
  "INVALID_CA",
  "INVALID_PURPOSE",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
  "UNSUPPORTED_CERTIFICATE_PURPOSE",
]);

/*
 * The two codes that actually mean "self-signed". Every other validation
 * failure leaves isSelfSigned false and is described by the error code.
 */
const SELF_SIGNED_ERROR_CODES: Set<string> = new Set<string>([
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "SELF_SIGNED_CERT_IN_CHAIN",
]);

// Matches WebsiteMonitor / PortMonitor when the caller supplies no timeout.
export const DEFAULT_SSL_MONITOR_TIMEOUT_IN_MS: number = 5000;

const LOG_PREFIX: string = "SSL Certificate Monitor";

/*
 * Retries for ping() when the caller passes no retry option: five attempts,
 * the same as before retries were counted after the first attempt.
 */
const DEFAULT_RETRIES_WHEN_UNSET: number = 4;

/*
 * Connection retries inside getCertificate when the caller passes none: three
 * handshake attempts, the same as when its `retry` counted total attempts.
 */
const DEFAULT_CERTIFICATE_RETRIES_WHEN_UNSET: number = 2;

const PQC_HYBRID_GROUPS: ReadonlyArray<string> = [
  "X25519MLKEM768",
  "SecP256r1MLKEM768",
  "SecP384r1MLKEM1024",
];

// The most each of the post-quantum probe's handshakes waits.
export const DEFAULT_PQC_PROBE_TIMEOUT_IN_MS: number = 2000;

/*
 * The least a handshake of the probe is given: one given less would be
 * indeterminate before it began. With less left of its check, or a shorter
 * timeout, the probe asks nothing more.
 */
export const MIN_PQC_PROBE_TIMEOUT_IN_MS: number = 200;

interface TlsConnectionInfo {
  protocol?: string | undefined;
  cipher?: string | undefined;
}

interface PostQuantumKeyExchangeResult {
  supportsPostQuantumKeyExchange?: boolean | undefined;
  postQuantumKeyExchangeGroup?: string | undefined;
}

type PqcHandshakeOutcome = "supported" | "rejected" | "indeterminate";

export default class SSLMonitor {
  private static cachedSupportedPqcGroups: ReadonlyArray<string> | null = null;
  // burn domain names into the code to see if this probe is online.

  public static async ping(
    url: URL,
    pingOptions?: SSLMonitorOptions,
  ): Promise<SslResponse | null> {
    if (!pingOptions) {
      pingOptions = {};
    }

    if (pingOptions?.currentRetryCount === undefined) {
      pingOptions.currentRetryCount = 1;
    }

    if (!pingOptions.attempts) {
      pingOptions.attempts = [];
    }

    /*
     * The attempt's timeout, or what is left of its check's time budget when
     * that is less (MonitorCheckBudget, #12298).
     */
    const timeoutInMs: number = MonitorCheckBudget.capAttemptTimeoutInMs(
      pingOptions.timeout?.toNumber() || DEFAULT_SSL_MONITOR_TIMEOUT_IN_MS,
    );

    /*
     * The URL's authority carries the port ("example.com:8443"), and
     * URL.fromString does not split it off - it hands the whole authority to
     * Hostname. Re-parsing it here is what keeps an SSL monitor on a
     * non-443 port from trying to resolve a host literally named
     * "example.com:8443".
     */
    const target: Hostname = Hostname.fromAuthority(url.hostname.toString());
    /*
     * fromAuthority hands back the host in its AUTHORITY spelling, so an IPv6
     * literal still wears its brackets ("[2001:db8::1]"). Those are URL
     * syntax. https.get does not strip them — it resolves "[2001:db8::1]" as
     * a name and fails ENOTFOUND — so every IPv6 SSL monitor died on a DNS
     * error for an address that never needed DNS.
     */
    const host: string = HostAddressUtil.stripBrackets(target.hostname);
    const port: number = target.port?.toNumber() || 443;

    logger.debug(
      `${LOG_PREFIX} - Pinging ${pingOptions?.monitorId?.toString()} ${host}:${port} - Retry: ${
        pingOptions?.currentRetryCount
      }`,
    );

    const attemptedAt: Date = new Date();
    try {
      const res: SslResponse = await this.getSslMonitorResponse(
        host,
        port,
        timeoutInMs,
        /*
         * An attempt opens a strict handshake, and one more for the
         * certificate's details when that one fails validation. The
         * post-quantum probe is the check's, not the attempt's: see below.
         */
        { probePostQuantumKeyExchange: false },
      );

      logger.debug(
        `${LOG_PREFIX} - Pinging ${pingOptions?.monitorId?.toString()} ${host}:${port} success: `,
      );
      logger.debug(res);

      const responseReceivedAt: Date = new Date();
      const responseTimeInMs: number =
        responseReceivedAt.getTime() - attemptedAt.getTime();

      pingOptions.attempts.push({
        attemptNumber: pingOptions.currentRetryCount,
        attemptedAt,
        responseReceivedAt,
        responseTimeInMs,
        isOnline: res.isOnline,
        failureCause:
          res.isOnline && res.isValidCertificate !== false
            ? undefined
            : res.failureCause,
      });

      /*
       * Each failed check consumes one attempt, whether the peer could not
       * be reached, the handshake timed out, or its certificate failed
       * validation. A reachable peer with a bad certificate is still a
       * failed certificate check; the next connection may reach a different
       * backend or observe a certificate that has just been replaced.
       */
      if (
        (!res.isOnline || res.isValidCertificate === false || res.isTimeout) &&
        MonitorRetry.canRetry({
          attemptNumber: pingOptions.currentRetryCount,
          retries: pingOptions.retry,
          defaultRetries: DEFAULT_RETRIES_WHEN_UNSET,
        })
      ) {
        pingOptions.currentRetryCount++;
        await Sleep.sleep(1000);
        return await this.ping(url, pingOptions);
      }

      /*
       * Recorded so SSL monitors produce a ResponseTime metric like every
       * other probe monitor type. Only meaningful when we actually spoke to
       * the peer.
       */
      if (res.isOnline) {
        res.responseTimeInMs = responseTimeInMs;
      }

      /*
       * Whether the server takes a post-quantum hybrid key exchange (#13473)
       * is asked here: once per check, for the result the check keeps, and
       * only when that result read a certificate. Asking opens connections
       * of its own - one handshake offering every ML-KEM hybrid group, then
       * up to one per group to name the one the server takes - and the
       * answer is the server's, not one attempt's. Asked on every attempt, a
       * server whose certificate failed validation, retried N times, got N
       * more rounds of those handshakes on top of each attempt's strict and
       * details handshakes. Nor is it part of the response time above, which
       * stays the certificate's.
       */
      if (res.isOnline) {
        const pqcResult: PostQuantumKeyExchangeResult =
          await SSLMonitor.probePostQuantumKeyExchange({
            host,
            port,
            tlsProtocol: res.tlsProtocol,
            timeoutInMs,
          });

        res.supportsPostQuantumKeyExchange =
          pqcResult.supportsPostQuantumKeyExchange;
        res.postQuantumKeyExchangeGroup = pqcResult.postQuantumKeyExchangeGroup;
      }

      res.probeAttempts = pingOptions.attempts;
      res.totalAttempts = pingOptions.attempts.length;
      return res;
    } catch (err: unknown) {
      logger.debug(
        `${LOG_PREFIX} - Pinging ${pingOptions?.monitorId?.toString()} ${host}:${port} error: `,
      );
      logger.debug(err);

      if (!pingOptions) {
        pingOptions = {};
      }

      if (!pingOptions.currentRetryCount) {
        pingOptions.currentRetryCount = 0;
      }

      if (!pingOptions.attempts) {
        pingOptions.attempts = [];
      }

      const failureCause: string = SSLMonitor.describeConnectionFailure(
        host,
        err,
      );

      const responseReceivedAt: Date = new Date();
      pingOptions.attempts.push({
        attemptNumber: pingOptions.currentRetryCount || 1,
        attemptedAt,
        responseReceivedAt,
        responseTimeInMs: responseReceivedAt.getTime() - attemptedAt.getTime(),
        isOnline: false,
        failureCause: failureCause,
      });

      if (
        MonitorRetry.canRetry({
          attemptNumber: pingOptions.currentRetryCount,
          retries: pingOptions.retry,
          defaultRetries: DEFAULT_RETRIES_WHEN_UNSET,
        })
      ) {
        pingOptions.currentRetryCount++;
        await Sleep.sleep(1000);
        return await this.ping(url, pingOptions);
      }

      // check if the probe is online.
      if (!pingOptions.isOnlineCheckRequest) {
        if (!(await OnlineCheck.canProbeMonitorWebsiteMonitors())) {
          logger.error(
            `${LOG_PREFIX} - Probe is not online. Cannot ping ${pingOptions?.monitorId?.toString()} ${host}:${port} - ERROR: ${err}`,
          );
          return null;
        }
      }

      // check if timeout exceeded and if yes, report it as offline.
      if (SSLMonitor.isTimeoutError(err)) {
        /*
         * The tenant's TLS peer never completed a handshake inside the
         * budget, after every retry. Detecting that is the check working, so
         * it is reported as an offline result and not as our defect.
         */
        logger.error(
          `${LOG_PREFIX} - Timeout exceeded ${pingOptions.monitorId?.toString()} ${host}:${port} - ERROR: ${err}`,
          EXTERNAL_FAULT,
        );

        return {
          /*
           * A check that never completed is NOT evidence the endpoint is
           * healthy. This used to return isOnline: true, which made a
           * permanently stalled TLS peer read as an operational monitor and
           * left every "Is Online = False" criterion dead.
           */
          isOnline: false,
          isTimeout: true,
          isValidCertificate: false,
          failureCause: writeProbeTimeoutFailureCause(
            pingOptions.currentRetryCount,
          ),
          probeAttempts: pingOptions.attempts,
          totalAttempts: pingOptions.attempts.length,
        };
      }

      // if AggregateError is thrown, it means that the request failed
      if (
        API.getFriendlyErrorMessage(err as Error).includes("AggregateError")
      ) {
        return null;
      }

      /*
       * The connection to the tenant's host failed outright. Same as the
       * timeout branch above: the failure is the answer, returned below as an
       * offline result with the cause attached.
       */
      logger.error(
        `${LOG_PREFIX} - Failed to check ${pingOptions.monitorId?.toString()} ${host}:${port} - ERROR: ${err}`,
        EXTERNAL_FAULT,
      );

      return {
        isOnline: false,
        isTimeout: false,
        isValidCertificate: false,
        failureCause: failureCause,
        probeAttempts: pingOptions.attempts,
        totalAttempts: pingOptions.attempts.length,
      };
    }
  }

  public static async getSslMonitorResponse(
    host: string,
    port = 443,
    timeoutInMs: number = DEFAULT_SSL_MONITOR_TIMEOUT_IN_MS,
    options?: {
      /*
       * Whether to ask the server, in handshakes of its own, if it takes a
       * post-quantum hybrid key exchange. A single look at a certificate
       * does; ping() turns it off for each attempt and asks once per check.
       */
      probePostQuantumKeyExchange?: boolean | undefined;
    },
  ): Promise<SslResponse> {
    let certificate: tls.PeerCertificate | null = null;

    let validationErrorCode: string = "";
    let validationErrorMessage: string = "";

    const checkRevocation: boolean = CertificateRevocationChecker.isEnabled();
    let stapledOcspResponse: Buffer | null = null;
    let tlsConnectionInfo: TlsConnectionInfo = {};

    /*
     * Two passes, and the FIRST one is the one that produces the verdict.
     * The strict pass answers "would a browser trust this?"; the lenient
     * pass exists only to fetch the certificate's contents so the monitor
     * can still report expiry, issuer and fingerprints for a chain that
     * failed validation.
     */
    try {
      certificate = await this.getCertificate({
        host,
        port,
        rejectUnauthorized: true,
        timeoutInMs,
        // ping() owns the monitor's retry budget; do not multiply it here.
        retry: 0,
        onStapledOcspResponse: checkRevocation
          ? (response: Buffer | null): void => {
              stapledOcspResponse = response;
            }
          : undefined,
        onTlsConnectionInfo: (info: TlsConnectionInfo): void => {
          tlsConnectionInfo = info;
        },
      });
    } catch (strictError) {
      validationErrorCode = SSLMonitor.getErrorCode(strictError);
      validationErrorMessage = API.getFriendlyErrorMessage(
        strictError as Error,
      );

      const isValidationFailure: boolean =
        TLS_VALIDATION_ERROR_CODES.has(validationErrorCode);

      /*
       * A strict failure that is NOT a TLS validation code is a connection
       * problem (refused, DNS, timeout). Retrying it without verification
       * would not tell us anything new about the certificate, and reporting
       * it as a certificate verdict is exactly the bug this replaces.
       */
      if (!isValidationFailure) {
        const isTimeout: boolean = SSLMonitor.isTimeoutError(strictError);

        return {
          isOnline: false,
          /*
           * Carried explicitly: this method resolves rather than throws, so
           * ping()'s own timeout branch never sees the error. Without this
           * a timed-out check reached criteria with isTimeout undefined and
           * "Is Request Timeout" could never fire.
           */
          isTimeout: isTimeout,
          /*
           * Left false rather than undefined even though no certificate was
           * seen. Criteria already treat an offline response as not valid,
           * but the dashboard reads a missing field as an old probe's payload
           * and would label this "Signed by a CA".
           */
          isValidCertificate: false,
          isSelfSigned: false,
          /*
           * Deliberately NOT populated. We never got far enough to inspect
           * a certificate, and putting a connection error (ECONNREFUSED,
           * ETIMEDOUT) in a certificate-validation field is how the
           * original bug described a network problem as a certificate
           * verdict.
           */
          certificateValidationError: "",
          certificateValidationErrorCode: "",
          failureCause: isTimeout
            ? `${LOG_PREFIX} - the connection timed out after ${timeoutInMs}ms.`
            : SSLMonitor.describeConnectionFailure(host, strictError),
        };
      }

      try {
        certificate = await this.getCertificate({
          host,
          port,
          rejectUnauthorized: false,
          /*
           * Within what is left of the check's time for its attempts
           * (#12298): the strict handshake may have used most of it.
           */
          timeoutInMs: MonitorCheckBudget.capToTimeLeftInMs(timeoutInMs),
          retry: 0,
          onTlsConnectionInfo: (info: TlsConnectionInfo): void => {
            tlsConnectionInfo = info;
          },
        });
      } catch (lenientError) {
        return {
          isOnline: false,
          isTimeout: SSLMonitor.isTimeoutError(lenientError),
          isValidCertificate: false,
          isSelfSigned: SELF_SIGNED_ERROR_CODES.has(validationErrorCode),
          certificateValidationError: validationErrorMessage,
          certificateValidationErrorCode: validationErrorCode,
          failureCause: SSLMonitor.describeConnectionFailure(
            host,
            lenientError,
          ),
        };
      }
    }

    if (!certificate || ObjectUtil.isEmpty(certificate)) {
      return {
        isOnline: false,
        isValidCertificate: false,
        failureCause: "No certificate found",
        certificateValidationError: validationErrorMessage,
        certificateValidationErrorCode: validationErrorCode,
      };
    }

    /*
     * Node checked everything but revocation. Ask the issuer about a
     * certificate that passed the rest; one that failed is already not
     * valid, and its revocation status changes nothing.
     */
    let revocation: CertificateRevocationCheckResult | undefined = undefined;

    if (checkRevocation && !validationErrorCode) {
      revocation = await SSLMonitor.checkRevocation(
        certificate as tls.DetailedPeerCertificate,
        stapledOcspResponse,
      );

      if (revocation.status === CertificateRevocationStatus.Revoked) {
        validationErrorCode = "CERT_REVOKED";
        validationErrorMessage =
          CertificateRevocationChecker.describeRevocation(revocation);
      }
    }

    const isValidCertificate: boolean = !validationErrorCode;

    const issuer: string | undefined = SSLMonitor.distinguishedName(
      certificate.issuer,
    );
    const subject: string | undefined = SSLMonitor.distinguishedName(
      certificate.subject,
    );

    /*
     * Self-signed is now a fact about the chain, not a leftover of control
     * flow: either Node named it, or the leaf issued itself.
     */
    const isSelfSigned: boolean =
      SELF_SIGNED_ERROR_CODES.has(validationErrorCode) ||
      Boolean(issuer && subject && issuer === subject);

    const publicKeyAlgorithm: string | undefined =
      SSLMonitor.describePublicKeyAlgorithm(certificate);

    const pqcResult: PostQuantumKeyExchangeResult =
      options?.probePostQuantumKeyExchange === false
        ? {}
        : await SSLMonitor.probePostQuantumKeyExchange({
            host,
            port,
            tlsProtocol: tlsConnectionInfo.protocol,
            timeoutInMs,
          });

    const res: SslResponse = {
      /*
       * isOnline describes reachability: we completed a TLS handshake and
       * read a certificate. Whether that certificate is TRUSTWORTHY is
       * isValidCertificate's job - keeping the two apart is what lets a
       * criterion distinguish "host is down" from "host is up with a bad
       * certificate".
       */
      isOnline: true,
      isValidCertificate: isValidCertificate,
      isSelfSigned: isSelfSigned,
      certificateValidationError: validationErrorMessage,
      certificateValidationErrorCode: validationErrorCode,
      revocationStatus: revocation?.status,
      revocationCheckMethod: revocation?.method,
      revokedAt: revocation?.revokedAt,
      revocationReason: revocation?.reason,
      revocationCheckError: revocation?.error,
      createdAt: OneUptimeDate.fromString(certificate.valid_from),
      expiresAt: OneUptimeDate.fromString(certificate.valid_to),
      commonName: SSLMonitor.certificateField(certificate.subject?.CN),
      organizationalUnit: SSLMonitor.certificateField(certificate.subject?.OU),
      organization: SSLMonitor.certificateField(certificate.subject?.O),
      locality: SSLMonitor.certificateField(certificate.subject?.L),
      state: SSLMonitor.certificateField(certificate.subject?.ST),
      country: SSLMonitor.certificateField(certificate.subject?.C),
      issuer: issuer,
      serialNumber: certificate.serialNumber,
      fingerprint: certificate.fingerprint,
      fingerprint256: certificate.fingerprint256,
      tlsProtocol: tlsConnectionInfo.protocol,
      tlsCipher: tlsConnectionInfo.cipher,
      publicKeyAlgorithm: publicKeyAlgorithm,
      supportsPostQuantumKeyExchange: pqcResult.supportsPostQuantumKeyExchange,
      postQuantumKeyExchangeGroup: pqcResult.postQuantumKeyExchangeGroup,
      /*
       * failureCause carries the validation problem so it reaches whoever
       * gets paged, instead of being discarded as it was when every failure
       * collapsed into isSelfSigned.
       */
      failureCause: validationErrorMessage,
    };

    return res;
  }

  /*
   * Asks the issuer of a certificate that passed strict validation whether
   * it has revoked it. Node links the chain it verified through
   * issuerCertificate; a certificate that links to itself has no issuer to
   * ask. Never throws: no answer is an Unknown status, never a revocation.
   */
  private static async checkRevocation(
    certificate: tls.DetailedPeerCertificate,
    stapledOcspResponse: Buffer | null,
  ): Promise<CertificateRevocationCheckResult> {
    const issuerDer: Buffer | undefined = certificate.issuerCertificate?.raw;

    if (
      !Buffer.isBuffer(certificate.raw) ||
      !Buffer.isBuffer(issuerDer) ||
      issuerDer.equals(certificate.raw)
    ) {
      return {
        status: CertificateRevocationStatus.Unknown,
        error:
          "The certificate that issued this one was not available, so its issuer could not be asked.",
      };
    }

    return await CertificateRevocationChecker.check({
      certificate: certificate.raw,
      issuer: issuerDer,
      stapledOcspResponse: stapledOcspResponse,
      // Within what is left of the check's time for its attempts (#12298).
      timeoutInMs: MonitorCheckBudget.capToTimeLeftInMs(
        DEFAULT_REVOCATION_CHECK_TIMEOUT_IN_MS,
      ),
    });
  }

  /*
   * Node reports TLS validation failures through `code` on the error, but
   * hostname mismatches arrive as ERR_TLS_CERT_ALTNAME_INVALID on `code`
   * while some paths only set `reason`. Read both.
   */
  private static getErrorCode(err: unknown): string {
    const candidate: NodeJS.ErrnoException = err as NodeJS.ErrnoException;

    if (candidate?.code) {
      return String(candidate.code);
    }

    const reason: unknown = (err as { reason?: unknown })?.reason;

    if (typeof reason === "string" && TLS_VALIDATION_ERROR_CODES.has(reason)) {
      return reason;
    }

    return "";
  }

  private static isTimeoutError(err: unknown): boolean {
    const code: string = SSLMonitor.getErrorCode(err);

    if (code === "ETIMEDOUT" || code === "ESOCKETTIMEDOUT") {
      return true;
    }

    const message: string = String(err);

    return message.includes("timeout") && message.includes("exceeded");
  }

  /*
   * The failure cause for a connection that never got as far as a
   * certificate. A probe with no usable IPv6 fails every IPv6 destination
   * with "connect EADDRNOTAVAIL" before a packet leaves it, and on its own
   * that reads as the customer's endpoint being broken. Those get the shared
   * probe-side wording, which still quotes the OS error.
   *
   * ENETUNREACH from a TCP connect can also be a router's "no route" to the
   * destination, so it is only reworded for an IPv6 destination, where the
   * shared wording says "most likely". IPv4 has no hedged wording, and
   * refused, timed-out and host-unreachable connections say something real
   * about the destination; all of those keep the message they had.
   */
  private static describeConnectionFailure(host: string, err: unknown): string {
    const failure: ProbeNetworkFailure | null =
      ProbeNetworkFailureUtil.classifyError({
        error: err,
        operation: ProbeNetworkOperation.TcpConnect,
      });

    if (!failure) {
      return API.getFriendlyErrorMessage(err as Error);
    }

    /*
     * The address the connect was for decides the family when the error
     * names one. Through a proxy that is the proxy's address, and an IPv4
     * proxy the probe could not reach is no evidence about its IPv6.
     */
    const isIPv6Destination: boolean = HostAddressUtil.isIPv6(
      failure.address || host,
    );

    if (!failure.isCertain && !isIPv6Destination) {
      return API.getFriendlyErrorMessage(err as Error);
    }

    return ProbeNetworkFailureUtil.describe({
      host: host,
      failure: failure,
      isIPv6Destination: isIPv6Destination,
    });
  }

  /*
   * Renders a certificate's subject/issuer into a stable, comparable string.
   * Comparing issuer to subject is how a self-signed leaf is recognised when
   * Node did not hand us a code for it (the lenient pass succeeds silently).
   */
  private static distinguishedName(
    name: tls.PeerCertificate["issuer"] | undefined,
  ): string | undefined {
    if (!name || typeof name !== "object") {
      return undefined;
    }

    const parts: Array<string> = Object.keys(name)
      .sort()
      .map((key: string) => {
        const value: string | undefined = SSLMonitor.certificateField(
          (name as unknown as Record<string, string | Array<string>>)[key],
        );

        return value ? `${key}=${value}` : "";
      })
      .filter((part: string) => {
        return Boolean(part);
      });

    return parts.length > 0 ? parts.join(", ") : undefined;
  }

  /*
   * A relative distinguished name may legitimately repeat — a certificate
   * carrying two OU values hands Node an array rather than a string, which is
   * why tls types these fields as string | string[].
   *
   * Older @types/node declared them as plain strings, so the array case was
   * assigned straight into a string field and surfaced to the user as
   * "[object Object]"-grade noise. Joining keeps every value visible and
   * restores the string contract SslMonitorResponse declares.
   */
  private static certificateField(
    value: string | Array<string> | undefined,
  ): string | undefined {
    if (Array.isArray(value)) {
      return value.join(", ") || undefined;
    }

    return value;
  }

  public static async getCertificate(data: {
    host: string;
    port: number;
    rejectUnauthorized: boolean;
    timeoutInMs?: number;
    // Retries after the first attempt, like every other probe retry value.
    retry?: number | undefined;
    // 1-based number of this attempt.
    currentRetryCount?: number | undefined;
    /*
     * Set to ask the server to staple its OCSP response to the handshake,
     * and to be handed it (null when the server staples none).
     */
    onStapledOcspResponse?: ((response: Buffer | null) => void) | undefined;
    /*
     * Set to capture the negotiated TLS protocol and cipher suite from the
     * primary handshake without changing getCertificate's return type.
     */
    onTlsConnectionInfo?: ((info: TlsConnectionInfo) => void) | undefined;
  }): Promise<tls.PeerCertificate> {
    const { host, rejectUnauthorized, retry } = data;

    let { port } = data;
    const currentRetryCount: number = data.currentRetryCount || 1;
    const timeoutInMs: number =
      data.timeoutInMs || DEFAULT_SSL_MONITOR_TIMEOUT_IN_MS;

    if (!port) {
      port = 443;
    }

    let request: ClientRequest | null = null;
    let deadlineTimer: ReturnType<typeof setTimeout> | null = null;

    /*
     * Held separately from the request. During a TLS handshake that never
     * completes, the ClientRequest has no socket attached yet, so
     * req.destroy() closes nothing and the TCP connection is leaked - one
     * stuck socket per check, forever. Destroying the socket we were handed
     * is what actually hangs up.
     */
    let requestSocket: Socket | null = null;

    const abortRequest: (err: Error) => void = (err: Error): void => {
      request?.destroy(err);

      if (requestSocket && !requestSocket.destroyed) {
        requestSocket.destroy(err);
      }
    };

    const sslPromise: Promise<tls.PeerCertificate> = new Promise(
      (
        resolve: (value: tls.PeerCertificate) => void,
        reject: (err: Error) => void,
      ) => {
        const requestOptions: https.RequestOptions = this.getOptions(
          host,
          port,
          rejectUnauthorized,
          timeoutInMs,
        );

        if (data.onStapledOcspResponse) {
          (requestOptions as tls.ConnectionOptions).requestOCSP = true;
        }

        let isResolvedOrRejected: boolean = false;

        const settleWithError: (err: Error) => void = (err: Error): void => {
          if (isResolvedOrRejected) {
            return;
          }
          isResolvedOrRejected = true;
          reject(err);
        };

        const req: ClientRequest = https.get(
          requestOptions,
          (res: IncomingMessage) => {
            /*
             * Detailed, so the certificate links to the one that issued it
             * (issuerCertificate): the revocation check needs the issuer.
             */
            const tlsSocket: TLSSocket = res.socket as TLSSocket;
            const certificate: tls.PeerCertificate =
              tlsSocket.getPeerCertificate(true);

            if (data.onTlsConnectionInfo) {
              const protocol: string | null =
                typeof tlsSocket.getProtocol === "function"
                  ? tlsSocket.getProtocol()
                  : null;
              const cipherInfo: tls.CipherNameAndProtocol | undefined =
                typeof tlsSocket.getCipher === "function"
                  ? tlsSocket.getCipher()
                  : undefined;

              data.onTlsConnectionInfo({
                protocol: protocol || undefined,
                cipher:
                  cipherInfo?.standardName || cipherInfo?.name || undefined,
              });
            }

            /*
             * Null-check FIRST. ObjectUtil.isEmpty(null) would throw a
             * TypeError inside this callback - where nothing catches it -
             * so the old ordering made the guard it was written for dead.
             */
            if (certificate === null || ObjectUtil.isEmpty(certificate)) {
              return settleWithError(
                new BadDataException("No certificate found"),
              );
            }

            if (isResolvedOrRejected) {
              return;
            }
            isResolvedOrRejected = true;
            return resolve(certificate);
          },
        );

        request = req;

        req.end();

        // Captured so a timeout can close the connection itself.
        req.on("socket", (socket: Socket) => {
          requestSocket = socket;

          /*
           * 'socket' is emitted on the next tick, long before the server's
           * half of the handshake arrives, so the stapled response is not
           * missed.
           */
          if (data.onStapledOcspResponse) {
            const onStapledOcspResponse: (response: Buffer | null) => void =
              data.onStapledOcspResponse;

            socket.on("OCSPResponse", (response: Buffer | null) => {
              onStapledOcspResponse(response);
            });
          }
        });

        req.on("error", (err: Error) => {
          settleWithError(err);
        });

        /*
         * Arms once a socket is assigned and covers a peer that accepts the
         * connection and then goes silent. It does NOT cover a stall before
         * socket assignment (DNS, proxy CONNECT), which is what the
         * Promise.race deadline below is for.
         */
        req.setTimeout(timeoutInMs, () => {
          const timeoutError: NodeJS.ErrnoException = new Error(
            `${LOG_PREFIX} - timeout of ${timeoutInMs}ms exceeded`,
          );
          timeoutError.code = "ETIMEDOUT";
          abortRequest(timeoutError);
          settleWithError(timeoutError);
        });
      },
    );

    const deadlinePromise: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (err: Error) => void) => {
        deadlineTimer = setTimeout(() => {
          const timeoutError: NodeJS.ErrnoException = new Error(
            `${LOG_PREFIX} - timeout of ${timeoutInMs}ms exceeded`,
          );
          timeoutError.code = "ETIMEDOUT";

          /*
           * Destroy the request as well as rejecting: an abandoned
           * ClientRequest keeps its socket - and the event loop - alive.
           */
          abortRequest(timeoutError);
          reject(timeoutError);
        }, timeoutInMs);
      },
    );

    try {
      const certificate: tls.PeerCertificate = await Promise.race([
        sslPromise,
        deadlinePromise,
      ]);
      return certificate;
    } catch (err: unknown) {
      logger.debug(
        `${LOG_PREFIX} - getCertificate failed for host ${host}:${port} - Retry: ${currentRetryCount} - Error: ${err}`,
      );

      /*
       * A validation verdict is deterministic - the same chain fails the
       * same way every time - so retrying it only multiplies the monitor's
       * wall clock. Retry connection problems only.
       */
      const code: string = SSLMonitor.getErrorCode(err);

      if (
        !TLS_VALIDATION_ERROR_CODES.has(code) &&
        !SSLMonitor.isTimeoutError(err) &&
        MonitorRetry.canRetry({
          attemptNumber: currentRetryCount,
          retries: retry,
          defaultRetries: DEFAULT_CERTIFICATE_RETRIES_WHEN_UNSET,
        })
      ) {
        await Sleep.sleep(1000);
        return await this.getCertificate({
          host,
          port,
          rejectUnauthorized,
          timeoutInMs,
          retry,
          currentRetryCount: currentRetryCount + 1,
          onStapledOcspResponse: data.onStapledOcspResponse,
          onTlsConnectionInfo: data.onTlsConnectionInfo,
        });
      }
      throw err;
    } finally {
      /*
       * Always clear the deadline: an un-cleared timer keeps the process
       * (and jest --detectOpenHandles) alive after a successful check.
       */
      if (deadlineTimer) {
        clearTimeout(deadlineTimer);
      }
    }
  }

  private static getOptions(
    url: string,
    port: number,
    rejectUnauthorized: boolean,
    timeoutInMs: number = DEFAULT_SSL_MONITOR_TIMEOUT_IN_MS,
  ): RequestOptions {
    const options: RequestOptions = {
      hostname: url,
      agent: false,
      rejectUnauthorized: rejectUnauthorized,
      ciphers: "ALL",
      port,
      protocol: "https:",
      /*
       * Node's ClientRequest default is 0 (wait forever). Without this an
       * endpoint that completes TCP and then stalls hangs the check - and
       * therefore the monitor - permanently.
       */
      timeout: timeoutInMs,
      /*
       * Resolves without dns.ADDRCONFIG, so an IPv6-only name on a probe
       * without IPv6 fails at connect() as the probe's problem rather than
       * as "getaddrinfo ENOTFOUND": see ProbeDnsLookup. A proxy agent
       * resolves on the proxy and does not use it.
       */
      lookup: ProbeDnsLookup.lookupWithoutAddrConfig,
    };

    // Use proxy agent if proxy is configured
    if (ProxyConfig.isProxyConfigured()) {
      /*
       * NO_PROXY is read for the address the check connects to, as it is for
       * a Website monitor of https://<host>:<port>: the bare host read as
       * http://<host>, port 80, so "example.com:443" never matched (#12965).
       */
      const proxyTarget: string = `https://${HostAddressUtil.formatHostAndPort({
        host: url,
        port,
      })}`;
      const httpsProxyAgent: HttpsProxyAgent<string> | null =
        ProxyConfig.getHttpsProxyAgent(proxyTarget);
      const httpProxyAgent: HttpProxyAgent<string> | null =
        ProxyConfig.getHttpProxyAgent(proxyTarget);

      // Prefer HTTPS proxy agent, fall back to HTTP proxy agent
      const proxyAgent:
        | (HttpsProxyAgent<string> | HttpProxyAgent<string>)
        | null = httpsProxyAgent || httpProxyAgent;

      if (proxyAgent) {
        options.agent = proxyAgent;

        const httpsProxyUrl: string | null = ProxyConfig.getHttpsProxyUrl();
        const httpProxyUrl: string | null = ProxyConfig.getHttpProxyUrl();
        const proxyUrl: string | null = httpsProxyUrl || httpProxyUrl;

        logger.debug(
          `${LOG_PREFIX} - using proxy: ${proxyUrl} (HTTPS: ${Boolean(httpsProxyUrl)}, HTTP: ${Boolean(httpProxyUrl)})`,
        );
      }
    }

    return options;
  }

  public static describePublicKeyAlgorithm(
    certificate: tls.PeerCertificate,
  ): string | undefined {
    if (!Buffer.isBuffer(certificate.raw)) {
      return undefined;
    }

    try {
      const x509: crypto.X509Certificate = new crypto.X509Certificate(
        certificate.raw,
      );
      const publicKey: crypto.KeyObject = x509.publicKey;
      const keyType: string | undefined = publicKey.asymmetricKeyType;
      const details: crypto.AsymmetricKeyDetails | undefined =
        publicKey.asymmetricKeyDetails;

      if (!keyType) {
        return undefined;
      }

      if (keyType === "ec") {
        const curveLabel: string | undefined = SSLMonitor.formatEcCurveName(
          details?.namedCurve,
        );

        return curveLabel ? `ECDSA (${curveLabel})` : "ECDSA";
      }

      if (keyType === "rsa" || keyType === "rsa-pss") {
        const prefix: string = keyType === "rsa-pss" ? "RSA-PSS" : "RSA";
        const modulusLength: number | undefined = details?.modulusLength;

        return modulusLength ? `${prefix} (${modulusLength}-bit)` : prefix;
      }

      if (keyType === "ed25519") {
        return "Ed25519";
      }

      if (keyType === "ed448") {
        return "Ed448";
      }

      return keyType.toUpperCase();
    } catch {
      return undefined;
    }
  }

  private static formatEcCurveName(
    namedCurve: string | undefined,
  ): string | undefined {
    if (!namedCurve) {
      return undefined;
    }

    switch (namedCurve.toLowerCase()) {
      case "prime256v1":
      case "secp256r1":
      case "p-256":
        return "P-256";
      case "secp384r1":
      case "p-384":
        return "P-384";
      case "secp521r1":
      case "p-521":
        return "P-521";
      default:
        return namedCurve;
    }
  }

  public static getSupportedPqcGroups(): ReadonlyArray<string> {
    if (SSLMonitor.cachedSupportedPqcGroups !== null) {
      return SSLMonitor.cachedSupportedPqcGroups;
    }

    const supported: Array<string> = [];

    for (const group of PQC_HYBRID_GROUPS) {
      try {
        tls.createSecureContext({ ecdhCurve: group });
        supported.push(group);
      } catch {
        // OpenSSL in this runtime does not support this group.
      }
    }

    SSLMonitor.cachedSupportedPqcGroups = supported;
    return supported;
  }

  private static isTlsHandshakeRejection(err: unknown): boolean {
    const candidate: { code?: unknown; library?: unknown } = (err || {}) as {
      code?: unknown;
      library?: unknown;
    };
    const code: string =
      typeof candidate.code === "string" ? candidate.code : "";
    const library: string =
      typeof candidate.library === "string" ? candidate.library : "";

    return library === "SSL routines" || code.startsWith("ERR_SSL_");
  }

  private static probePqcHandshake(data: {
    host: string;
    port: number;
    ecdhCurve: string;
    timeoutInMs: number;
  }): Promise<PqcHandshakeOutcome> {
    return new Promise<PqcHandshakeOutcome>(
      (resolve: (outcome: PqcHandshakeOutcome) => void) => {
        let settled: boolean = false;
        let socket: TLSSocket | null = null;
        let timer: ReturnType<typeof setTimeout> | null = null;

        const finish: (outcome: PqcHandshakeOutcome) => void = (
          outcome: PqcHandshakeOutcome,
        ): void => {
          if (settled) {
            return;
          }
          settled = true;

          if (timer) {
            clearTimeout(timer);
            timer = null;
          }

          if (socket && !socket.destroyed) {
            socket.destroy();
          }

          resolve(outcome);
        };

        timer = setTimeout(() => {
          finish("indeterminate");
        }, data.timeoutInMs);

        try {
          const connectOptions: tls.ConnectionOptions = {
            host: data.host,
            port: data.port,
            minVersion: "TLSv1.3",
            maxVersion: "TLSv1.3",
            ecdhCurve: data.ecdhCurve,
            rejectUnauthorized: false,
            lookup: ProbeDnsLookup.lookupWithoutAddrConfig,
          };

          if (!isIP(data.host)) {
            connectOptions.servername = data.host;
          }

          socket = tls.connect(connectOptions, () => {
            finish("supported");
          });

          socket.once("error", (err: Error) => {
            finish(
              SSLMonitor.isTlsHandshakeRejection(err)
                ? "rejected"
                : "indeterminate",
            );
          });

          socket.once("close", () => {
            finish("indeterminate");
          });
        } catch {
          finish("indeterminate");
        }
      },
    );
  }

  public static async probePostQuantumKeyExchange(data: {
    host: string;
    port: number;
    tlsProtocol: string | undefined;
    timeoutInMs: number;
  }): Promise<PostQuantumKeyExchangeResult> {
    // Post-quantum hybrid ML-KEM key exchange requires TLS 1.3.
    if (data.tlsProtocol && data.tlsProtocol !== "TLSv1.3") {
      return {
        supportsPostQuantumKeyExchange: false,
        postQuantumKeyExchangeGroup: undefined,
      };
    }

    // Do not bypass a configured outbound HTTP/HTTPS proxy with a raw socket.
    if (ProxyConfig.isProxyConfigured()) {
      const proxyTarget: string = `https://${HostAddressUtil.formatHostAndPort({
        host: data.host,
        port: data.port,
      })}`;

      if (
        ProxyConfig.getHttpsProxyAgent(proxyTarget) ||
        ProxyConfig.getHttpProxyAgent(proxyTarget)
      ) {
        return {};
      }
    }

    const supportedGroups: ReadonlyArray<string> =
      SSLMonitor.getSupportedPqcGroups();

    if (supportedGroups.length === 0) {
      return {};
    }

    /*
     * The probe runs after the attempt whose result its check keeps, and is
     * not worth running past the check's time (#13482): each handshake
     * waits at most what is left of it, and none starts with less than
     * MIN_PQC_PROBE_TIMEOUT_IN_MS. That is the time left as it is, not
     * capToTimeLeftInMs, which gives a wait the attempt needs at least a
     * second: with it the probe never skipped, and a check whose time was
     * spent still opened its handshakes, up to a second each.
     */
    const boundedTimeoutInMs: number = Math.min(
      DEFAULT_PQC_PROBE_TIMEOUT_IN_MS,
      data.timeoutInMs,
      MonitorCheckBudget.timeLeftInMs(),
    );

    if (boundedTimeoutInMs < MIN_PQC_PROBE_TIMEOUT_IN_MS) {
      return {};
    }

    /*
     * Single-RTT check offering every probe-supported ML-KEM hybrid group at
     * once. A classical-only server rejects this in one handshake so we never
     * multiply latency on non-PQC endpoints.
     */
    const combinedOutcome: PqcHandshakeOutcome =
      await SSLMonitor.probePqcHandshake({
        host: data.host,
        port: data.port,
        ecdhCurve: supportedGroups.join(":"),
        timeoutInMs: boundedTimeoutInMs,
      });

    if (combinedOutcome === "rejected") {
      return {
        supportsPostQuantumKeyExchange: false,
        postQuantumKeyExchangeGroup: undefined,
      };
    }

    if (combinedOutcome === "indeterminate") {
      return {};
    }

    if (supportedGroups.length === 1) {
      return {
        supportsPostQuantumKeyExchange: true,
        postQuantumKeyExchangeGroup: supportedGroups[0],
      };
    }

    // Identify the highest-preference hybrid group the endpoint accepts.
    for (const group of supportedGroups) {
      // Within what is left of the check's time, as above.
      const groupTimeoutInMs: number = Math.min(
        DEFAULT_PQC_PROBE_TIMEOUT_IN_MS,
        data.timeoutInMs,
        MonitorCheckBudget.timeLeftInMs(),
      );

      if (groupTimeoutInMs < MIN_PQC_PROBE_TIMEOUT_IN_MS) {
        break;
      }

      const outcome: PqcHandshakeOutcome = await SSLMonitor.probePqcHandshake({
        host: data.host,
        port: data.port,
        ecdhCurve: group,
        timeoutInMs: groupTimeoutInMs,
      });

      if (outcome === "supported") {
        return {
          supportsPostQuantumKeyExchange: true,
          postQuantumKeyExchangeGroup: group,
        };
      }
    }

    return {
      supportsPostQuantumKeyExchange: true,
      postQuantumKeyExchangeGroup: undefined,
    };
  }
}
