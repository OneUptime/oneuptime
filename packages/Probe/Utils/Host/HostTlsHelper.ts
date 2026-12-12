import {
  VSphereCertificateError,
  VSphereConnectTimeoutError,
  VSphereVerifyingAgent,
} from "../VMware/VSphereTls";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import { HostPresentedIdentity } from "Common/Types/HostCollection/HostProbeCollection";
import { VMwarePresentedCertificate } from "Common/Types/VMware/VMwareProbeCollection";
import HostIdentityFingerprint from "Common/Utils/HostCollection/HostIdentityFingerprint";
import SSRFProtection, {
  ValidatedWebhookTarget,
} from "Common/Server/Utils/SSRFProtection";
import http, { IncomingMessage } from "http";
import https from "https";

/*
 * Shared verified HTTPS/HTTP client for agentless host collectors that talk
 * over TLS (Windows WinRM HTTPS and bare-metal Redfish BMCs).
 *
 * Uses VSphereVerifyingAgent so TLS chain/hostname validation OR exact SHA-256
 * certificate pinning runs BEFORE a single HTTP byte or credential is written
 * to the socket, returning structured HostPresentedIdentity metadata on
 * untrusted or rotated certificates.
 */

const DEFAULT_CONNECT_TIMEOUT_MS: number = 15_000;
const DEFAULT_REQUEST_TIMEOUT_MS: number = 25_000;
const DEFAULT_MAX_RESPONSE_BYTES: number = 8 * 1024 * 1024;

export interface HostHttpResponse {
  statusCode: number;
  headers: http.IncomingHttpHeaders;
  body: string;
}

export interface HostHttpClient {
  request: (params: {
    method: "GET" | "POST";
    path: string;
    headers?: Record<string, string> | undefined;
    body?: string | undefined;
    timeoutMs?: number | undefined;
    maxResponseBytes?: number | undefined;
  }) => Promise<HostHttpResponse>;
  destroy: () => void;
}

export interface MappedHostTlsError {
  errorCode: HostCollectionErrorCode;
  errorMessage: string;
  presentedIdentity?: HostPresentedIdentity | undefined;
}

export function mapTlsOrNetworkError(err: unknown): MappedHostTlsError {
  if (err instanceof VSphereCertificateError) {
    const cert: VMwarePresentedCertificate = err.presentedCertificate;
    const identity: HostPresentedIdentity = {
      kind: "tls-certificate",
      fingerprint256: cert.fingerprint256,
    };

    if (cert.subject) {
      identity.subject = cert.subject;
    }

    if (cert.issuer) {
      identity.issuer = cert.issuer;
    }

    if (cert.validFrom) {
      identity.validFrom = cert.validFrom;
    }

    if (cert.validTo) {
      identity.validTo = cert.validTo;
    }

    if (cert.subjectAltName) {
      identity.subjectAltName = cert.subjectAltName;
    }

    if (cert.isSelfSigned !== undefined) {
      identity.isSelfSigned = cert.isSelfSigned;
    }

    if (cert.verificationError) {
      identity.verificationError = cert.verificationError;
    }

    return {
      errorCode:
        err.kind === "changed"
          ? HostCollectionErrorCode.CertificateChanged
          : HostCollectionErrorCode.CertificateUntrusted,
      errorMessage: err.message,
      presentedIdentity: identity,
    };
  }

  const errorObj: Error & { code?: unknown } =
    err instanceof Error ? err : new Error(String(err));
  /*
   * Node's socket errors carry a string code (ECONNREFUSED); OneUptime's own
   * exceptions carry a number, such as the BadDataException SSRFProtection
   * refuses a loopback or metadata target with. Read only the former, as the
   * VMware and storage collectors do: calling toUpperCase on the number threw
   * a TypeError in place of the refusal.
   */
  const code: string =
    typeof errorObj.code === "string" ? errorObj.code.toUpperCase() : "";
  const message: string = errorObj.message || "Connection failed";

  if (
    err instanceof VSphereConnectTimeoutError ||
    code === "ETIMEDOUT" ||
    code === "ESOCKETTIMEDOUT" ||
    message.toLowerCase().includes("timed out")
  ) {
    return {
      errorCode: HostCollectionErrorCode.Timeout,
      errorMessage: `Connection timed out: ${message}`,
    };
  }

  if (
    code === "ECONNREFUSED" ||
    code === "EHOSTUNREACH" ||
    code === "ENETUNREACH" ||
    code === "ENOTFOUND" ||
    code === "EAI_AGAIN" ||
    code === "ECONNRESET"
  ) {
    return {
      errorCode: HostCollectionErrorCode.Unreachable,
      errorMessage: `Could not reach host (${code}): ${message}`,
    };
  }

  return {
    errorCode: HostCollectionErrorCode.ProtocolError,
    errorMessage: message,
  };
}

export async function resolvePinnedAddresses(
  host: string,
): Promise<Array<string>> {
  const cleanHost: string = host.replace(/^\[|\]$/g, "").trim();
  const formattedHost: string = cleanHost.includes(":")
    ? `[${cleanHost}]`
    : cleanHost;

  /*
   * Block loopback (127/8, ::1), link-local / cloud metadata (169.254/16,
   * fe80::/10), unspecified, multicast, and IPv4-mapped IPv6 equivalents while
   * allowing RFC-1918 private host targets (matching VMware/OpenStack/Storage
   * probe collectors). Returns DNS-pinned addresses to prevent rebinding.
   */
  const resolved: ValidatedWebhookTarget =
    await SSRFProtection.validateAndResolveWebhookTarget(
      `https://${formattedHost}`,
      {
        allowPrivateNetworkTargets: true,
        privateNetworkAccessIsAllowed: true,
        targetLabel: "Host collection target",
      },
    );

  const unique: Array<string> = [];

  for (const entry of resolved.addresses) {
    if (entry.address && !unique.includes(entry.address)) {
      unique.push(entry.address);
    }
  }

  if (unique.length === 0) {
    throw new Error(`DNS lookup returned no addresses for ${cleanHost}.`);
  }

  return unique;
}

export async function createHostHttpClient(params: {
  address: string;
  port: number;
  useTls: boolean;
  trustedIdentityFingerprint?: string | undefined;
  connectTimeoutMs?: number | undefined;
}): Promise<HostHttpClient> {
  const cleanHost: string = params.address.replace(/^\[|\]$/g, "").trim();
  const pinnedAddresses: Array<string> =
    await resolvePinnedAddresses(cleanHost);
  const trustedFingerprint: string | null = params.trustedIdentityFingerprint
    ? HostIdentityFingerprint.normalize(params.trustedIdentityFingerprint)
    : null;

  const agent: http.Agent | https.Agent = params.useTls
    ? new VSphereVerifyingAgent({
        host: cleanHost,
        port: params.port,
        pinnedAddresses,
        trustedFingerprint,
        connectTimeoutInMs:
          params.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS,
      })
    : new http.Agent({
        keepAlive: true,
        maxSockets: 1,
      });

  const request: HostHttpClient["request"] = (reqParams: {
    method: "GET" | "POST";
    path: string;
    headers?: Record<string, string> | undefined;
    body?: string | undefined;
    timeoutMs?: number | undefined;
    maxResponseBytes?: number | undefined;
  }): Promise<HostHttpResponse> => {
    const timeoutMs: number = reqParams.timeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
    const maxBytes: number =
      reqParams.maxResponseBytes ?? DEFAULT_MAX_RESPONSE_BYTES;
    const bodyBuffer: Buffer | undefined =
      reqParams.body !== undefined
        ? Buffer.from(reqParams.body, "utf8")
        : undefined;

    const headers: Record<string, string> = {
      ...(reqParams.headers || {}),
    };

    if (bodyBuffer !== undefined) {
      headers["Content-Length"] = String(bodyBuffer.length);
    }

    return new Promise<HostHttpResponse>(
      (
        resolve: (res: HostHttpResponse) => void,
        reject: (err: Error) => void,
      ) => {
        let settled: boolean = false;
        const done: (err: Error | null, res?: HostHttpResponse) => void = (
          err: Error | null,
          res?: HostHttpResponse,
        ): void => {
          if (settled) {
            return;
          }

          settled = true;
          clearTimeout(timer);

          if (err) {
            reject(err);
          } else {
            resolve(res!);
          }
        };

        const requestOptions: https.RequestOptions = {
          hostname: params.useTls ? cleanHost : pinnedAddresses[0]!,
          port: params.port,
          path: reqParams.path,
          method: reqParams.method,
          headers: {
            Host:
              params.port === (params.useTls ? 443 : 80)
                ? cleanHost
                : `${cleanHost}:${params.port}`,
            ...headers,
          },
          agent,
        };

        const req: http.ClientRequest = params.useTls
          ? https.request(requestOptions)
          : http.request(requestOptions);

        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          req.destroy(
            new VSphereConnectTimeoutError(
              `Request to ${cleanHost}:${params.port}${reqParams.path} timed out after ${timeoutMs}ms.`,
            ),
          );
        }, timeoutMs);

        req.on("error", (err: Error) => {
          done(err);
        });

        req.on("response", (res: IncomingMessage) => {
          const chunks: Array<Buffer> = [];
          let totalBytes: number = 0;

          res.on("data", (chunk: Buffer) => {
            totalBytes += chunk.length;

            if (totalBytes > maxBytes) {
              res.destroy();
              done(
                new Error(
                  `Response from ${cleanHost}:${params.port}${reqParams.path} exceeded ${maxBytes} bytes.`,
                ),
              );
              return;
            }

            chunks.push(chunk);
          });

          res.on("error", (err: Error) => {
            done(err);
          });

          res.on("end", () => {
            done(null, {
              statusCode: res.statusCode || 0,
              headers: res.headers,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        });

        if (bodyBuffer !== undefined) {
          req.write(bodyBuffer);
        }

        req.end();
      },
    );
  };

  return {
    request,
    destroy: (): void => {
      agent.destroy();
    },
  };
}
