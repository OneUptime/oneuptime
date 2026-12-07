import {
  Host,
  HttpProtocol,
  ServesOwnHostCertificate,
} from "../../EnvironmentConfig";
import HostAddressUtil from "../../../Utils/HostAddressUtil";
import CertificateLifetime from "../Greenlock/CertificateLifetime";
import Protocol from "../../../Types/API/Protocol";
import {
  SERVED_CERTIFICATE_WARNING_DAYS,
  ServedCertificateFact,
  ServedCertificateState,
} from "../../../Types/InstallationHealth/ServedCertificate";
import net from "net";
import tls from "tls";

/*
 * READING THE CERTIFICATE PEOPLE GET AT HOST, FROM THE SERVER ITSELF (#12970).
 *
 * Admin Health's TLS finding knew only the certificates OneUptime orders
 * and keeps. A HOST whose first order never succeeded served the ingress's
 * temporary self-signed certificate for ever, a certificate at the
 * operator's own proxy, load balancer or cert-manager was never looked at,
 * and an ingress serving a stale copy looked fine - while browsers said
 * "Your connection is not private".
 *
 * So, when HTTP_PROTOCOL=https, the server opens HOST - its name and port,
 * 443 unless HOST names one - with the name as SNI, as a browser does, and
 * reads the certificate it is served (classify). Nothing outside the
 * network is asked: an air-gapped server opens only its own address. One
 * that cannot open it - hairpin NAT, split DNS - says it could not check,
 * never that the certificate is wrong. The answer is kept ten minutes: the
 * Health page, the setup checklist and the job that emails the master
 * admins share it.
 */

const CACHE_TTL_IN_MS: number = 10 * 60 * 1000;
const TIMEOUT_IN_MS: number = 5000;
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// What Node reads of the certificate a server presents (tls.PeerCertificate).
export interface ServedPeerCertificate {
  subject?: Record<string, unknown> | undefined;
  issuer?: Record<string, unknown> | undefined;
  subjectaltname?: string | undefined;
  valid_from?: string | undefined;
  valid_to?: string | undefined;
}

// HOST's name and port, as a browser opens https://HOST.
export interface ServedCertificateTarget {
  hostname: string;
  port: number;
}

// Node's reasons for a certificate that is fine but for its dates or name.
const DATE_OR_NAME_ERRORS: ReadonlyArray<string> = [
  "CERT_HAS_EXPIRED",
  "ERR_TLS_CERT_ALTNAME_INVALID",
];

const firstOf: (value: unknown) => string = (value: unknown): string => {
  if (Array.isArray(value)) {
    return firstOf(value[0]);
  }

  return typeof value === "string" ? value.trim() : "";
};

export default class ServedCertificate {
  private static cached: {
    key: string;
    fact: ServedCertificateFact;
    readAtInMs: number;
  } | null = null;

  /*
   * What a browser opens for https://HOST, or null when there is nothing to
   * check: HTTP_PROTOCOL is not https, or HOST is empty.
   */
  public static targetOf(data: {
    host: string;
    protocol: Protocol;
  }): ServedCertificateTarget | null {
    if (data.protocol !== Protocol.HTTPS) {
      return null;
    }

    const host: string = (data.host || "").trim().toLowerCase();
    const hostname: string = HostAddressUtil.stripPort(host)
      .trim()
      .replace(/^\[(.*)\]$/, "$1");

    if (!hostname) {
      return null;
    }

    const portText: string = host.slice(HostAddressUtil.stripPort(host).length);
    const portMatch: RegExpMatchArray | null = portText.match(/^:(\d+)$/);
    const port: number = portMatch ? Number(portMatch[1]) : 443;

    return { hostname: hostname, port: port > 0 && port < 65536 ? port : 443 };
  }

  /*
   * The certificate people get at HOST, read at most every ten minutes, or
   * null when nothing is to be checked (targetOf).
   */
  public static async check(options?: {
    force?: boolean | undefined;
    now?: Date | undefined;
  }): Promise<ServedCertificateFact | null> {
    const target: ServedCertificateTarget | null = ServedCertificate.targetOf({
      host: Host,
      protocol: HttpProtocol,
    });

    if (!target) {
      return null;
    }

    const now: Date = options?.now || new Date();
    const key: string = `${target.hostname}:${target.port}`;
    const cached: typeof ServedCertificate.cached = ServedCertificate.cached;

    if (
      !options?.force &&
      cached &&
      cached.key === key &&
      now.getTime() - cached.readAtInMs < CACHE_TTL_IN_MS
    ) {
      return cached.fact;
    }

    const read: ServedCertificateFact = await ServedCertificate.read({
      target: target,
      now: now,
    });
    // Your own certificate for HOST (#12971): its fix is yours, not a renewal's.
    const fact: ServedCertificateFact = ServesOwnHostCertificate
      ? { ...read, isOwnCertificate: true }
      : read;

    ServedCertificate.cached = {
      key: key,
      fact: fact,
      readAtInMs: now.getTime(),
    };

    return fact;
  }

  // Forgets the answer kept: for tests.
  public static clearCache(): void {
    ServedCertificate.cached = null;
  }

  // Opens the target as a browser does, and reads what it is served.
  public static async read(data: {
    target: ServedCertificateTarget;
    now: Date;
    timeoutInMs?: number | undefined;
    // Certificate authorities to trust besides Node's own: for tests.
    ca?: string | Array<string> | undefined;
  }): Promise<ServedCertificateFact> {
    const address: string = ServedCertificate.addressOf(data.target);

    return await new Promise<ServedCertificateFact>(
      (resolve: (fact: ServedCertificateFact) => void): void => {
        let isSettled: boolean = false;

        const settle: (fact: ServedCertificateFact) => void = (
          fact: ServedCertificateFact,
        ): void => {
          if (isSettled) {
            return;
          }

          isSettled = true;
          socket.destroy();
          resolve(fact);
        };

        const unreachable: (reason: string) => void = (
          reason: string,
        ): void => {
          settle({
            state: ServedCertificateState.Unreachable,
            address: address,
            reason: reason,
            checkedAt: data.now.toISOString(),
          });
        };

        const socket: tls.TLSSocket = tls.connect(
          {
            host: data.target.hostname,
            port: data.target.port,
            // SNI takes a name, never an address.
            ...(net.isIP(data.target.hostname)
              ? {}
              : { servername: data.target.hostname }),
            // Read whatever is served, trusted or not; classify says which.
            rejectUnauthorized: false,
            ...(data.ca ? { ca: data.ca } : {}),
          },
          (): void => {
            const peer: tls.PeerCertificate = socket.getPeerCertificate();

            if (!peer || Object.keys(peer).length === 0) {
              unreachable("it presented no certificate");
              return;
            }

            settle(
              ServedCertificate.classify({
                hostname: data.target.hostname,
                address: address,
                certificate: peer,
                authorizationError: socket.authorizationError
                  ? String(socket.authorizationError)
                  : null,
                now: data.now,
              }),
            );
          },
        );

        socket.setTimeout(data.timeoutInMs || TIMEOUT_IN_MS, (): void => {
          unreachable("the connection timed out");
        });

        socket.on("error", (error: Error & { code?: string }): void => {
          unreachable(error.code || error.message || "the connection failed");
        });
      },
    );
  }

  /*
   * Pure: what a certificate a browser is served at `hostname` means, worst
   * first - the ingress's temporary one, expired, for another name, not
   * trusted, expiring soon, or fine. `authorizationError` is Node's reason
   * it is not trusted (TLSSocket.authorizationError), or null.
   */
  public static classify(data: {
    hostname: string;
    address: string;
    certificate: ServedPeerCertificate;
    authorizationError: string | null;
    now: Date;
  }): ServedCertificateFact {
    const issuer: string =
      firstOf(data.certificate.issuer?.["O"]) ||
      firstOf(data.certificate.issuer?.["CN"]);
    const validTo: Date = new Date(data.certificate.valid_to || "");
    const validFrom: Date = new Date(data.certificate.valid_from || "");
    const hasExpiry: boolean = !Number.isNaN(validTo.getTime());
    const msLeft: number = hasExpiry
      ? validTo.getTime() - data.now.getTime()
      : Number.NaN;

    const fact: ServedCertificateFact = {
      state: ServedCertificateState.Ok,
      address: data.address,
      ...(issuer ? { issuer: issuer } : {}),
      ...(hasExpiry
        ? {
            expiresAt: validTo.toISOString(),
            daysUntilExpiry: Math.floor(msLeft / DAY_IN_MS),
          }
        : {}),
      checkedAt: data.now.toISOString(),
    };

    if (
      firstOf(data.certificate.issuer?.["O"]) === "OneUptime" &&
      firstOf(data.certificate.issuer?.["OU"]) === "Ingress"
    ) {
      return { ...fact, state: ServedCertificateState.Placeholder };
    }

    if (hasExpiry && msLeft <= 0) {
      return { ...fact, state: ServedCertificateState.Expired };
    }

    if (
      !Number.isNaN(validFrom.getTime()) &&
      validFrom.getTime() > data.now.getTime()
    ) {
      return {
        ...fact,
        state: ServedCertificateState.Untrusted,
        reason: "CERT_NOT_YET_VALID",
      };
    }

    if (
      tls.checkServerIdentity(
        data.hostname,
        data.certificate as unknown as tls.PeerCertificate,
      )
    ) {
      return { ...fact, state: ServedCertificateState.WrongName };
    }

    if (
      data.authorizationError &&
      !DATE_OR_NAME_ERRORS.includes(data.authorizationError)
    ) {
      return {
        ...fact,
        state: ServedCertificateState.Untrusted,
        reason: data.authorizationError,
      };
    }

    if (
      hasExpiry &&
      msLeft <= ServedCertificate.warningLeadInMs(validFrom, validTo)
    ) {
      return { ...fact, state: ServedCertificateState.ExpiringSoon };
    }

    return fact;
  }

  /*
   * How long before it expires a certificate is said to expire soon:
   * SERVED_CERTIFICATE_WARNING_DAYS, or the same share of its life for one
   * that lives less than 90 days. An ACME server of your own may issue
   * HOST's for a day (step-ca's default, #12984): it would otherwise expire
   * "soon" all its life.
   */
  public static warningLeadInMs(validFrom: Date, validTo: Date): number {
    return CertificateLifetime.leadTimeInMs({
      leadTimeInMs: SERVED_CERTIFICATE_WARNING_DAYS * DAY_IN_MS,
      issuedAt: Number.isNaN(validFrom.getTime()) ? null : validFrom,
      expiresAt: validTo,
    });
  }

  // "oneuptime.example.com", or "oneuptime.example.com:8443" off 443.
  public static addressOf(target: ServedCertificateTarget): string {
    const name: string = net.isIPv6(target.hostname)
      ? `[${target.hostname}]`
      : target.hostname;

    return target.port === 443 ? name : `${name}:${target.port}`;
  }
}
