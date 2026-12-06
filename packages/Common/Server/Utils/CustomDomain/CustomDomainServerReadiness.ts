import DnsLookup, { DnsLookupAnswer } from "./DnsLookup";
import Domain from "../../Types/Domain";
import logger, { LogAttributes } from "../Logger";
import { issuesFreeCustomDomainCertificates } from "../../EnvironmentConfig";
import TokenSigningKey from "../TokenSigningKey";
import { ExpressRequest } from "../Express";
import RequestTransport from "../RequestTransport";
import OneUptimeDate from "../../../Types/Date";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  CustomDomainReadinessCheck,
  CustomDomainReadinessCheckId,
  CustomDomainReadinessOutcome,
  CustomDomainReadinessReason,
  CustomDomainServerReadinessResult,
} from "../../../Types/CustomDomain/CustomDomainServerReadiness";
import { normalizeDnsName } from "../../../Types/CustomDomain/DnsRecordCheck";
import AddressCheckUtil, {
  ADDRESS_CHECK_PROXY_HEADERS,
} from "../../../Types/InstallationHealth/AddressCheck";
import crypto from "crypto";
import net from "net";

/*
 * Whether this self-hosted server can serve a custom domain, checked before
 * anybody changes their DNS (see Types/CustomDomain/CustomDomainServerReadiness
 * for what is checked and why).
 *
 * Port 80 is checked with a request only this installation answers: the
 * status page API's custom-domain-readiness address answers 200 to a proof
 * signed with a key derived from this installation's TokenSigningKey for
 * this purpose alone (createProof, isValidProof): never ENCRYPTION_SECRET
 * itself, which is public on an installation still using a value this
 * repository ships. So a proxy that answers the target itself - a 404 page, a
 * redirect, another site - is told apart from this OneUptime, which is what
 * #1521 and #1774 ran into: requests for the custom domain reached a proxy
 * that did not pass them on.
 *
 * The answer is kept for a few minutes per target: the Custom Domains page
 * asks whenever it opens, and each answer costs requests out of the server.
 */

/*
 * A proof's nonce: 16 bytes, as hex. Those made since #12976 open with the
 * moment they were made, in milliseconds, as 12 hex characters (6 bytes),
 * and end with 10 random bytes: isFreshProof reads it, so a body sent to the
 * readiness address (the address check's) needs a proof made minutes ago.
 */
const NONCE: RegExp = /^[0-9a-f]{32}$/;
const NONCE_TIME_LENGTH: number = 12;

// What the proof's key is derived for (TokenSigningKey.deriveKey).
const PROOF_KEY_LABEL: string = "custom-domain-readiness-proof";

export interface ReadinessRequest {
  // The address CNAME records point to: STATUS_PAGE_CNAME_RECORD.
  target: string;
  // The variable that sets it, and its Helm value, named when it is unset.
  variable: string;
  helmValue: string;
}

export default class CustomDomainServerReadiness {
  public static readonly CACHE_IN_MS: number = 5 * 60 * 1000;
  public static readonly CONNECT_TIMEOUT_IN_MS: number = 5000;
  // How many targets' answers are kept: one per kind of custom domain.
  public static readonly MAX_CACHED_TARGETS: number = 8;
  // The path, after the host, that answers a proof.
  public static readonly PROOF_PATH: string =
    "/status-page-api/custom-domain-readiness/";

  private static readonly cache: Map<
    string,
    { at: number; result: CustomDomainServerReadinessResult }
  > = new Map();

  private static sign(nonce: string): string {
    return crypto
      .createHmac("sha256", TokenSigningKey.deriveKey(PROOF_KEY_LABEL))
      .update(`custom-domain-readiness:${nonce}`)
      .digest("hex");
  }

  /*
   * How long a proof takes a body (isFreshProof): the address check sends
   * its bodies within seconds of making it.
   */
  public static readonly PROOF_FRESH_FOR_IN_MS: number = 15 * 60 * 1000;

  // A proof this installation answers: a nonce, made now, and its signature.
  public static createProof(now?: Date): string {
    const madeAt: string = Math.max(
      0,
      Math.floor((now || OneUptimeDate.getCurrentDate()).getTime()),
    )
      .toString(16)
      .padStart(NONCE_TIME_LENGTH, "0")
      .slice(-NONCE_TIME_LENGTH);
    const nonce: string = `${madeAt}${crypto
      .randomBytes((32 - NONCE_TIME_LENGTH) / 2)
      .toString("hex")}`;

    return `${nonce}.${CustomDomainServerReadiness.sign(nonce)}`;
  }

  /*
   * A valid proof made within PROOF_FRESH_FOR_IN_MS (createProof says when
   * in its nonce): the readiness address reads a body only with one, so a
   * proof seen once - on its way to a custom domain over plain HTTP - does
   * not have this server read bodies for long.
   */
  public static isFreshProof(proof: string | undefined, now?: Date): boolean {
    if (!CustomDomainServerReadiness.isValidProof(proof)) {
      return false;
    }

    const madeAt: number = parseInt(
      String(proof).slice(0, NONCE_TIME_LENGTH),
      16,
    );
    const at: number = (now || OneUptimeDate.getCurrentDate()).getTime();

    return (
      Number.isFinite(madeAt) &&
      madeAt <= at + 60 * 1000 &&
      at - madeAt <= CustomDomainServerReadiness.PROOF_FRESH_FOR_IN_MS
    );
  }

  /*
   * What the readiness address answers a valid proof: the proof, and how
   * the request reached the app (#7050, #7051). `npm run doctor` and
   * diagnose.sh ask it through HOST, so whatever stands in front of
   * OneUptime - a reverse proxy, a load balancer, an ingress controller -
   * carried that request, and they compare what arrived with what they
   * sent:
   *
   *   - host: the host name the request named, by the Host header
   *     OneUptime's ingress passed on (its $host: no port). A proxy that
   *     does not pass on the browser's Host sends its own upstream's name,
   *     and OneUptime's ingress then routes HOST's visitors as a status
   *     page's custom domain.
   *   - isHttps: whether the app took the request for HTTPS (req.secure:
   *     the X-Forwarded-Proto the ingress wrote, https when it ended TLS
   *     itself or the proxy in front said the visitor used https). A proxy
   *     that ends TLS and sends no X-Forwarded-Proto makes the app write
   *     http:// links and keep custom domains' cookies off HTTPS.
   *
   *   - forwardedFor: how many addresses X-Forwarded-For held (#12976):
   *     one is OneUptime's own ingress's, each further one a proxy's in
   *     front of it.
   *   - proxyHeaders and via: the headers a proxy in front writes beyond
   *     those OneUptime's ingress does (ADDRESS_CHECK_PROXY_HEADERS), by
   *     name, and Via, which names the proxies: the address check tells
   *     Cloudflare, Traefik, ingress-nginx and others apart by them, to say
   *     each one's fix.
   *
   * Only what the caller's own request carried, and nothing of the
   * installation's: a proof is made only by this installation, for the
   * doctor (behind the cluster key) and its own readiness check.
   */
  public static answerTo(data: {
    proof: string;
    req: ExpressRequest;
  }): JSONObject {
    const headers: ExpressRequest["headers"] = data.req.headers || {};
    const forwardedFor: string | Array<string> | undefined =
      headers["x-forwarded-for"];
    const via: string | Array<string> | undefined = headers["via"];

    return {
      proof: data.proof,
      request: {
        host: RequestTransport.requestHostnameOf(data.req),
        isHttps: data.req.secure === true,
        forwardedFor: AddressCheckUtil.countForwardedFor(
          Array.isArray(forwardedFor) ? forwardedFor.join(",") : forwardedFor,
        ),
        proxyHeaders: ADDRESS_CHECK_PROXY_HEADERS.filter(
          (name: string): boolean => {
            return headers[name] !== undefined;
          },
        ),
        via: typeof via === "string" ? via.slice(0, 200) : null,
      },
    };
  }

  /*
   * Reads a request's body and keeps none of it: how many bytes came, or
   * null once more than `limit` did - the reading stops there - or when
   * the request broke off. For the address check's bodies (#12976), which
   * ask only whether a body of that size gets through to OneUptime.
   */
  public static async countBody(
    req: ExpressRequest,
    limit: number,
  ): Promise<number | null> {
    return await new Promise<number | null>(
      (resolve: (value: number | null) => void) => {
        let received: number = 0;
        let settled: boolean = false;

        const onData: (chunk: Buffer | string) => void = (
          chunk: Buffer | string,
        ): void => {
          received += chunk.length;

          if (received > limit) {
            finish(null);
          }
        };

        const finish: (value: number | null) => void = (
          value: number | null,
        ): void => {
          if (settled) {
            return;
          }

          settled = true;
          req.removeListener("data", onData);
          resolve(value);
        };

        req.on("data", onData);
        req.once("end", () => {
          finish(received);
        });
        req.once("error", () => {
          finish(null);
        });
        req.once("aborted", () => {
          finish(null);
        });
      },
    );
  }

  public static isValidProof(proof: string | undefined): boolean {
    if (!proof || typeof proof !== "string" || proof.length > 200) {
      return false;
    }

    const parts: Array<string> = proof.split(".");

    if (parts.length !== 2 || !NONCE.test(parts[0]!)) {
      return false;
    }

    const expected: Buffer = Buffer.from(
      CustomDomainServerReadiness.sign(parts[0]!),
    );
    const given: Buffer = Buffer.from(parts[1]!);

    return (
      expected.length === given.length &&
      crypto.timingSafeEqual(expected, given)
    );
  }

  // Whether the host accepts a TCP connection on the port, within a bound.
  public static async canConnect(host: string, port: number): Promise<boolean> {
    return await new Promise<boolean>((resolve: (value: boolean) => void) => {
      const socket: net.Socket = net.connect({ host, port });
      let settled: boolean = false;

      const finish: (value: boolean) => void = (value: boolean): void => {
        if (settled) {
          return;
        }

        settled = true;
        socket.destroy();
        resolve(value);
      };

      socket.setTimeout(CustomDomainServerReadiness.CONNECT_TIMEOUT_IN_MS);
      socket.once("connect", () => {
        finish(true);
      });
      socket.once("timeout", () => {
        finish(false);
      });
      socket.once("error", () => {
        finish(false);
      });
    });
  }

  /*
   * A request to the target on port 80 with a fresh proof: whether it
   * reached this OneUptime, and if something else answered, its status.
   */
  public static async probePort80(
    target: string,
  ): Promise<{ reached: boolean; httpStatus?: number | undefined }> {
    try {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await Domain.getForDomainVerification({
          url: `http://${target}${CustomDomainServerReadiness.PROOF_PATH}${CustomDomainServerReadiness.createProof()}`,
          targetLabel: "Custom domain readiness",
        });

      if (result.isSuccess()) {
        return { reached: true };
      }

      const status: number = result.statusCode;

      return {
        reached: false,
        httpStatus: Number.isFinite(status) && status > 0 ? status : undefined,
      };
    } catch (err) {
      logger.debug(`Custom domain readiness: ${target} got no answer`, {
        domain: target,
      } as LogAttributes);
      logger.debug(err, { domain: target } as LogAttributes);

      return { reached: false };
    }
  }

  public static async check(
    request: ReadinessRequest,
    options?: { useCache?: boolean | undefined },
  ): Promise<CustomDomainServerReadinessResult> {
    const target: string = normalizeDnsName(request.target);
    const cacheKey: string = `${target}|${request.variable}`;
    const now: number = OneUptimeDate.getCurrentDate().getTime();

    if (options?.useCache !== false) {
      const cached:
        | { at: number; result: CustomDomainServerReadinessResult }
        | undefined = CustomDomainServerReadiness.cache.get(cacheKey);

      if (cached && now - cached.at < CustomDomainServerReadiness.CACHE_IN_MS) {
        return cached.result;
      }
    }

    const result: CustomDomainServerReadinessResult =
      await CustomDomainServerReadiness.runChecks(target, request);

    if (
      CustomDomainServerReadiness.cache.size >=
      CustomDomainServerReadiness.MAX_CACHED_TARGETS
    ) {
      CustomDomainServerReadiness.cache.clear();
    }

    CustomDomainServerReadiness.cache.set(cacheKey, { at: now, result });

    return result;
  }

  public static clearCache(): void {
    CustomDomainServerReadiness.cache.clear();
  }

  private static async runChecks(
    target: string,
    request: ReadinessRequest,
  ): Promise<CustomDomainServerReadinessResult> {
    const checks: Array<CustomDomainReadinessCheck> = [];

    const freeCertificates: CustomDomainReadinessCheck = {
      id: CustomDomainReadinessCheckId.FreeCertificates,
      outcome: issuesFreeCustomDomainCertificates()
        ? CustomDomainReadinessOutcome.Pass
        : CustomDomainReadinessOutcome.Warn,
      values: {},
    };

    const result: CustomDomainServerReadinessResult = {
      target: target,
      checks: checks,
      checkedAt: OneUptimeDate.getCurrentDate(),
    };

    if (!target) {
      checks.push({
        id: CustomDomainReadinessCheckId.TargetSet,
        outcome: CustomDomainReadinessOutcome.Fail,
        values: { variable: request.variable, helmValue: request.helmValue },
      });
      checks.push(freeCertificates);
      return result;
    }

    checks.push({
      id: CustomDomainReadinessCheckId.TargetSet,
      outcome: CustomDomainReadinessOutcome.Pass,
      values: { target, variable: request.variable },
    });

    const addresses: DnsLookupAnswer = await DnsLookup.resolveAddresses(target);

    if (addresses.values.length === 0) {
      checks.push({
        id: CustomDomainReadinessCheckId.TargetResolves,
        outcome: CustomDomainReadinessOutcome.Fail,
        values: { target },
      });
      checks.push(freeCertificates);
      return result;
    }

    checks.push({
      id: CustomDomainReadinessCheckId.TargetResolves,
      outcome: CustomDomainReadinessOutcome.Pass,
      values: { target, addresses: addresses.values.slice(0, 4).join(", ") },
    });

    const [port80, port443] = await Promise.all([
      CustomDomainServerReadiness.probePort80(target),
      CustomDomainServerReadiness.canConnect(target, 443),
    ]);

    if (port80.reached) {
      checks.push({
        id: CustomDomainReadinessCheckId.Port80,
        outcome: CustomDomainReadinessOutcome.Pass,
        values: { target },
      });
    } else if (port80.httpStatus !== undefined) {
      checks.push({
        id: CustomDomainReadinessCheckId.Port80,
        outcome: CustomDomainReadinessOutcome.Fail,
        reason: CustomDomainReadinessReason.NotThisServer,
        values: { target, status: String(port80.httpStatus) },
      });
    } else {
      checks.push({
        id: CustomDomainReadinessCheckId.Port80,
        outcome: CustomDomainReadinessOutcome.Fail,
        reason: CustomDomainReadinessReason.NoAnswer,
        values: { target },
      });
    }

    checks.push({
      id: CustomDomainReadinessCheckId.Port443,
      outcome: port443
        ? CustomDomainReadinessOutcome.Pass
        : CustomDomainReadinessOutcome.Fail,
      values: { target },
    });

    checks.push(freeCertificates);

    return result;
  }
}
