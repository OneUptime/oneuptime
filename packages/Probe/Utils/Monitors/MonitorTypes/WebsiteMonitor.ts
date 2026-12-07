import OnlineCheck from "../../OnlineCheck";
import MonitorLogUrl from "../MonitorLogUrl";
import MonitorRetry from "../MonitorRetry";
import MonitorCheckBudget from "../MonitorCheckBudget";
import HeadRequestRefusals from "../HeadRequestRefusals";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import Headers from "Common/Types/API/Headers";
import Protocol from "Common/Types/API/Protocol";
import URL from "Common/Types/API/URL";
import HTML from "Common/Types/Html";
import ObjectID from "Common/Types/ObjectID";
import Sleep from "Common/Types/Sleep";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import RequestFailedDetails from "Common/Types/Probe/RequestFailedDetails";
import WebsiteRequest, { WebsiteResponse } from "Common/Types/WebsiteRequest";
import HttpPhaseTimings from "Common/Types/Monitor/HttpPhaseTimings";
import { StatusCodeRange } from "Common/Types/Monitor/StatusCodeRanges";
import API from "Common/Utils/API";
import RequestFailedDetailsUtil from "Common/Utils/RequestFailedDetailsUtil";
import MonitorUrlInText from "Common/Utils/Monitor/MonitorUrlInText";
import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import axios from "axios";
import BadDataException from "Common/Types/Exception/BadDataException";
import EgressGuardException from "Common/Types/Exception/EgressGuardException";
import TimeoutException from "Common/Types/Exception/TimeoutException";
import { HttpTimingCollector } from "../../HttpTimingAgents";
import HttpMonitorRequest, {
  HttpMonitorExecutionContext,
  PreparedHttpMonitorRequest,
  RedirectRequest,
} from "../HttpMonitorRequest";
import CertificateRevocationChecker from "../CertificateRevocation/CertificateRevocationChecker";
import { TlsPeerCertificateRecorder } from "../CertificateRevocation/TlsPeerCertificates";
import { writeProbeTimeoutFailureCause } from "Common/Utils/Monitor/ProbeFailureReading";
import {
  ProbeFailureCause,
  writeProbeFailureCause,
} from "Common/Utils/Monitor/ProbeFailureCauses";

// Five attempts, the same as before retries were counted after the first attempt.
const DEFAULT_RETRIES_WHEN_UNSET: number = 4;

export interface ProbeWebsiteResponse {
  url: URL;
  requestHeaders: Headers;
  isSecure: boolean;
  responseTimeInMS: PositiveNumber;
  statusCode: number | undefined;
  responseBody: HTML | string | undefined;
  responseHeaders: Headers | undefined;
  isOnline: boolean;
  failureCause: string;
  requestFailedDetails?: RequestFailedDetails | undefined;
  isTimeout?: boolean;
  probeAttempts?: Array<ProbeAttempt> | undefined;
  totalAttempts?: number | undefined;
  httpTimings?: HttpPhaseTimings | undefined;
}

export default class WebsiteMonitor {
  public static async ping(
    url: URL,
    options: {
      retry?: number | undefined;
      isHeadRequest?: boolean | undefined;
      currentRetryCount?: number | undefined;
      monitorId?: ObjectID | undefined;
      isOnlineCheckRequest?: boolean | undefined;
      timeout?: PositiveNumber; // timeout in milliseconds
      doNotFollowRedirects?: boolean | undefined;
      allowSelfSignedCertificates?: boolean | undefined;
      tlsClientCertificate?: string | undefined;
      tlsClientKey?: string | undefined;
      tlsClientKeyPassphrase?: string | undefined;
      attempts?: Array<ProbeAttempt> | undefined;
      executionContext?: HttpMonitorExecutionContext | undefined;
      /*
       * What the step's criteria say about trying an answer again (#12305,
       * MonitorRetry): the error statuses they take as healthy, and whether
       * a slow answer is tried again. Unset - a step from an older server -
       * every error and slow answer is, as before.
       */
      healthyErrorStatusCodes?: ReadonlyArray<StatusCodeRange> | undefined;
      retrySlowResponses?: boolean | undefined;
    },
  ): Promise<ProbeWebsiteResponse | null> {
    if (!options) {
      options = {};
    }

    if (options?.currentRetryCount === undefined) {
      options.currentRetryCount = 1;
    }

    if (!options.attempts) {
      options.attempts = [];
    }

    const ownsExecutionContext: boolean = !options.executionContext;
    if (!options.executionContext) {
      /*
       * The attempt's timeout, or what is left of its check's time budget
       * when that is less (MonitorCheckBudget, #12298).
       */
      options.executionContext = new HttpMonitorExecutionContext(
        MonitorCheckBudget.capAttemptTimeoutInMs(
          options.timeout?.toNumber() || 5000,
        ),
      );
    }
    const executionContext: HttpMonitorExecutionContext =
      options.executionContext;

    let requestType: HTTPMethod = HTTPMethod.GET;

    /*
     * Straight to GET for a target that answered HEAD with 405 or 501 in
     * the last hour (HeadRequestRefusals, #12305).
     */
    if (
      options.isHeadRequest &&
      !HeadRequestRefusals.isRefused({
        monitorId: options.monitorId,
        url: url.toString(),
      })
    ) {
      requestType = HTTPMethod.HEAD;
    }

    const timingCollector: HttpTimingCollector = new HttpTimingCollector();

    /*
     * The TLS certificates of every hop that answered, checked for
     * revocation once the response time has been taken.
     */
    const answeredHops: Array<{
      url: string;
      peerCertificates?: TlsPeerCertificateRecorder | undefined;
    }> = [];
    const checkCertificateRevocation: boolean =
      CertificateRevocationChecker.isEnabled();

    /*
     * The URLs this attempt sends - the monitor's own and each hop's as it
     * goes out - which what it reports and logs names by their scheme,
     * host and port alone: the server filled the monitor's secrets into
     * them (#10785). Each is found exactly, so none is cut in two where no
     * pattern can tell where it ends.
     */
    const sentUrls: Array<string> = [url.toString()];

    const attemptedAt: Date = new Date();
    const isDebugLoggingEnabled: boolean =
      typeof logger.isLevelEnabled !== "function" ||
      logger.isLevelEnabled(ConfigLogLevel.DEBUG);
    try {
      if (isDebugLoggingEnabled) {
        logger.debug(
          `Website Monitor - Pinging ${options.monitorId?.toString()} ${requestType} ${MonitorLogUrl.write(url)} - Retry: ${
            options.currentRetryCount
          }`,
        );
      }

      const executeRequest: (
        initialUrl: string,
        initialMethod: HTTPMethod,
      ) => Promise<WebsiteResponse> = async (
        initialUrl: string,
        initialMethod: HTTPMethod,
      ): Promise<WebsiteResponse> => {
        const prepareRequest: (
          requestUrl: string,
          requestHeaders: Headers,
          includeTlsClientIdentity: boolean,
        ) => Promise<PreparedHttpMonitorRequest> = async (
          requestUrl: string,
          requestHeaders: Headers,
          includeTlsClientIdentity: boolean,
        ): Promise<PreparedHttpMonitorRequest> => {
          return await executionContext.run(async () => {
            return await HttpMonitorRequest.prepare(requestUrl, {
              headers: requestHeaders,
              tls: HttpMonitorRequest.getTlsOptionsForHop({
                tls: {
                  allowSelfSignedCertificates:
                    options.allowSelfSignedCertificates,
                  tlsClientCertificate: options.tlsClientCertificate,
                  tlsClientKey: options.tlsClientKey,
                  tlsClientKeyPassphrase: options.tlsClientKeyPassphrase,
                },
                monitorUrl: initialUrl,
                hopUrl: requestUrl,
                includeClientIdentity: includeTlsClientIdentity,
              }),
              timingCollector: timingCollector,
              recordPeerCertificates: checkCertificateRevocation,
            });
          });
        };

        const fetchRequest: (
          preparedRequest: PreparedHttpMonitorRequest,
          method: HTTPMethod,
        ) => Promise<WebsiteResponse> = async (
          preparedRequest: PreparedHttpMonitorRequest,
          method: HTTPMethod,
        ): Promise<WebsiteResponse> => {
          return await executionContext.run(async () => {
            return await WebsiteRequest.fetch(preparedRequest.url, {
              dispatchUrl: preparedRequest.dispatchUrl,
              headers: preparedRequest.headers,
              isHeadRequest: method === HTTPMethod.HEAD,
              timeout: executionContext.remainingTimeoutInMs(),
              doNotFollowRedirects: preparedRequest.doNotFollowRedirects,
              doNotFallbackFromHead: true,
              acceptRedirectResponses: true,
              disableProxy: preparedRequest.disableProxy,
              maxContentLength: Math.min(
                preparedRequest.maxContentLength,
                executionContext.responseBodyBudget.remainingBytes,
              ),
              maxBodyLength: preparedRequest.maxBodyLength,
              httpAgent: preparedRequest.httpAgent,
              httpsAgent: preparedRequest.httpsAgent,
              signal: executionContext.signal,
              responseBodyBudget: executionContext.responseBodyBudget,
              limitRedirectResponseBody: !options.doNotFollowRedirects,
            });
          });
        };

        let currentUrl: string = initialUrl;
        let currentMethod: HTTPMethod = initialMethod;
        let currentHeaders: Headers = {};
        let redirectsFollowed: number = 0;
        let includeTlsClientIdentity: boolean = true;

        while (true) {
          // A refusal of the address quotes it whole.
          sentUrls.push(currentUrl);

          const prepared: PreparedHttpMonitorRequest = await prepareRequest(
            currentUrl,
            currentHeaders,
            includeTlsClientIdentity,
          );

          sentUrls.push(prepared.dispatchUrl, prepared.url.toString());

          let result: WebsiteResponse;
          try {
            result = await fetchRequest(prepared, currentMethod);
          } catch (error) {
            /*
             * Some servers reject HEAD but serve GET. Re-entering the loop
             * deliberately prepares a fresh, validated/pinned connection for
             * the fallback instead of reusing an agent behind the guard.
             */
            if (currentMethod === HTTPMethod.HEAD) {
              // One that says it does not do HEAD is asked with GET for an hour.
              if (
                axios.isAxiosError(error) &&
                HeadRequestRefusals.isRefusalStatus(error.response?.status)
              ) {
                HeadRequestRefusals.note({
                  monitorId: options.monitorId,
                  url: initialUrl,
                });
              }

              currentMethod = HTTPMethod.GET;
              continue;
            }
            throw error;
          } finally {
            prepared.httpAgent?.destroy();
            prepared.httpsAgent?.destroy();
          }

          answeredHops.push({
            url: currentUrl,
            peerCertificates: prepared.peerCertificates,
          });

          if (options.doNotFollowRedirects) {
            return result;
          }

          const redirect: RedirectRequest | null =
            HttpMonitorRequest.getRedirectRequest({
              currentUrl: currentUrl,
              statusCode: result.responseStatusCode,
              responseHeaders: result.responseHeaders,
              currentMethod: currentMethod,
              requestHeaders: currentHeaders,
              redirectsFollowed: redirectsFollowed,
            });

          if (!redirect) {
            return result;
          }

          currentUrl = redirect.url;
          currentMethod = redirect.method;
          currentHeaders = redirect.headers;
          if (redirect.crossesOrigin) {
            /*
             * Only the client certificate stops here; the self-signed
             * allowance follows the monitor's hostname. See
             * HttpMonitorRequest.getTlsOptionsForHop.
             */
            includeTlsClientIdentity = false;
          }
          redirectsFollowed++;
        }
      };

      const startTime: [number, number] = process.hrtime();
      timingCollector.reset();
      const result: WebsiteResponse = await executeRequest(
        url.toString(),
        requestType,
      );

      const endTime: [number, number] = process.hrtime(startTime);
      const responseTimeInMS: PositiveNumber = new PositiveNumber(
        Math.ceil((endTime[0] * 1000000000 + endTime[1]) / 1000000),
      );

      /*
       * A browser refuses a certificate its issuer revoked, so the check
       * fails too - exactly as it does for an expired one, which Node
       * rejects on its own. Throws CertificateRevokedError into the catch
       * below; asked after the response time is taken so it is not counted.
       */
      await HttpMonitorRequest.assertCertificatesNotRevoked({
        hops: answeredHops,
        remainingTimeInMs: executionContext.remainingTimeInMsOrZero(),
      });

      const responseReceivedAt: Date = new Date();

      options.attempts!.push({
        attemptNumber: options.currentRetryCount,
        attemptedAt,
        responseReceivedAt,
        responseTimeInMs: responseTimeInMS.toNumber(),
        responseCode: result.responseStatusCode,
        isOnline: true,
        failureCause:
          result.responseStatusCode >= 400 && result.responseStatusCode < 600
            ? writeProbeFailureCause(ProbeFailureCause.ServerReturned, {
                status: result.responseStatusCode,
              })
            : undefined,
      });

      /*
       * Recheck error responses and responses slower than ten seconds -
       * those the step's criteria could read otherwise (MonitorRetry).
       */

      if (
        (MonitorRetry.isRetriedStatusCode({
          statusCode: result.responseStatusCode,
          healthyErrorStatusCodes: options.healthyErrorStatusCodes,
        }) ||
          MonitorRetry.isRetriedSlowResponse({
            responseTimeInMs: responseTimeInMS.toNumber(),
            retrySlowResponses: options.retrySlowResponses,
          })) &&
        MonitorRetry.canRetry({
          attemptNumber: options.currentRetryCount,
          retries: options.retry,
          defaultRetries: DEFAULT_RETRIES_WHEN_UNSET,
        })
      ) {
        options.currentRetryCount++;
        executionContext.dispose();
        delete options.executionContext;
        await Sleep.sleep(1000);
        return await this.ping(url, options);
      }

      const httpTimings: HttpPhaseTimings = timingCollector.getTimings(
        responseTimeInMS.toNumber(),
      );

      const probeWebsiteResponse: ProbeWebsiteResponse = {
        url: url,
        requestHeaders: {},
        isOnline: true,
        isSecure: url.protocol === Protocol.HTTPS,
        responseTimeInMS: responseTimeInMS,
        statusCode: result.responseStatusCode,
        responseBody: result.responseBody,
        responseHeaders: result.responseHeaders,
        failureCause: "",
        isTimeout: false,
        probeAttempts: options.attempts,
        totalAttempts: options.attempts!.length,
        httpTimings:
          Object.keys(httpTimings).length > 0 ? httpTimings : undefined,
      };

      logger.debug(
        `Website Monitor - Pinging ${options.monitorId?.toString()} ${requestType} ${MonitorLogUrl.write(url)} succeeded with status ${probeWebsiteResponse.statusCode}`,
      );

      return probeWebsiteResponse;
    } catch (err: unknown) {
      if (!options) {
        options = {};
      }

      if (!options.currentRetryCount) {
        options.currentRetryCount = 0; // default value
      }

      if (!options.attempts) {
        options.attempts = [];
      }

      const responseReceivedAt: Date = new Date();
      /*
       * A request that failed on the probe itself (no usable IPv6, say) is
       * worded as such. A bare "connect EADDRNOTAVAIL ..." reads as the site
       * being down, and it goes on to be the incident's root cause.
       *
       * It names the URL the request went to by its scheme, host and port
       * alone, as everything the check reports does (#10785): the server
       * filled the monitor's secrets into it, and the cause is shown to
       * everyone who can read the monitor.
       */
      const failureCauseForAttempt: string = MonitorUrlInText.writeUrls(
        RequestFailedDetailsUtil.getProbeNetworkFailureDescription(err) ||
          API.getFriendlyErrorMessage(err as Error),
        sentUrls,
      );
      // Said in the logs below, its URLs written as the cause's (#10782).
      const errorText: string = MonitorLogUrl.scrub(String(err), sentUrls);
      const statusCodeForAttempt: number | undefined = axios.isAxiosError(err)
        ? err.response?.status
        : undefined;
      /*
       * An answer with a status the step's criteria take as healthy - the
       * 401 of a page behind a login - is the answer the check is for
       * (#12305): it is not tried again, nor logged as a failure.
       */
      const isHealthyAnswer: boolean = MonitorRetry.isHealthyErrorStatusCode({
        statusCode: statusCodeForAttempt,
        healthyErrorStatusCodes: options.healthyErrorStatusCodes,
      });

      /*
       * A sanitized guard refusal must not report how long it took. The two
       * branches it merges do measurably different amounts of work — a DNS
       * failure is retried inside the guard, an address-policy rejection
       * follows one successful lookup — and this number is shipped to the
       * tenant on probeAttempts. Reporting it would hand back, as a plain
       * integer, exactly the "did this hostname resolve?" bit the merged
       * message exists to withhold. Zero matches the top-level
       * responseTimeInMS these same paths already report for the same reason.
       *
       * This closes the REPORTED channel only. A determined tenant can still
       * time checks externally, as they could before any of this; equalizing
       * that would mean padding every refusal out to the full DNS budget.
       */
      const isSanitizedGuardRefusal: boolean =
        err instanceof EgressGuardException && err.isTargetUnreachable();

      options.attempts.push({
        attemptNumber: options.currentRetryCount || 1,
        attemptedAt,
        responseReceivedAt,
        responseTimeInMs: isSanitizedGuardRefusal
          ? 0
          : responseReceivedAt.getTime() - attemptedAt.getTime(),
        responseCode: statusCodeForAttempt,
        isOnline: false,
        failureCause: failureCauseForAttempt,
      });

      if (
        !(err instanceof BadDataException) &&
        !isHealthyAnswer &&
        MonitorRetry.canRetry({
          attemptNumber: options.currentRetryCount,
          retries: options.retry,
          defaultRetries: DEFAULT_RETRIES_WHEN_UNSET,
        })
      ) {
        options.currentRetryCount++;
        executionContext.dispose();
        delete options.executionContext;
        await Sleep.sleep(1000);
        return await this.ping(url, options);
      }

      let probeWebsiteResponse: ProbeWebsiteResponse | undefined = undefined;

      let responsebody: string | undefined = undefined;
      if ((err as any)?.response?.data) {
        responsebody = (err as any).response.data;
      }

      if (typeof responsebody === "object") {
        responsebody = JSON.stringify(responsebody);
      }

      // Get detailed error information, its URLs written as the cause's.
      const requestFailedDetails: RequestFailedDetails =
        MonitorUrlInText.writeRequestFailedDetails(
          RequestFailedDetailsUtil.getRequestFailedDetails(err),
          sentUrls,
        );

      if (axios.isAxiosError(err)) {
        probeWebsiteResponse = {
          url: url,
          isOnline: Boolean(err.response),
          requestHeaders: {},
          isSecure: url.protocol === Protocol.HTTPS,
          responseTimeInMS: new PositiveNumber(0),
          statusCode: err.response?.status,
          responseBody: responsebody,
          isTimeout: false,
          responseHeaders: (err.response?.headers as Headers) || {},
          failureCause: failureCauseForAttempt,
          requestFailedDetails: requestFailedDetails,
          probeAttempts: options.attempts,
          totalAttempts: options.attempts.length,
        };
      } else {
        probeWebsiteResponse = {
          url: url,
          isOnline: false,

          requestHeaders: {},
          isSecure: url.protocol === Protocol.HTTPS,
          responseTimeInMS: new PositiveNumber(0),
          statusCode: (err as any)?.response?.status,
          responseBody: responsebody,
          responseHeaders: ((err as any)?.response?.headers as Headers) || {},
          isTimeout: false,
          failureCause: failureCauseForAttempt,
          requestFailedDetails: requestFailedDetails,
          probeAttempts: options.attempts,
          totalAttempts: options.attempts.length,
        };
      }

      /*
       * The target answered, with a status its criteria take as healthy: no
       * need to ask whether this probe is online, and nothing to log as a
       * failure (#12305).
       */
      if (isHealthyAnswer) {
        if (isDebugLoggingEnabled) {
          logger.debug(
            `Website Monitor - Pinging ${options.monitorId?.toString()} ${requestType} ${MonitorLogUrl.write(url)} answered ${statusCodeForAttempt}, which its criteria take as healthy`,
          );
        }

        return probeWebsiteResponse;
      }

      /*
       * A guard refusal that is about REACHING the target (DNS, or an address
       * policy) is a network failure like any other, so it gets the same
       * probe-health sanity check every other network failure gets: a probe
       * whose own resolver has died must not be believed when it reports that
       * a monitor is down. Only a structurally invalid target skips the check,
       * because that is the tenant's configuration and has to surface as-is.
       *
       * The retry decision above is deliberately NOT changed the same way:
       * retrying only some guard refusals would make the attempt count differ
       * between a hostname that failed DNS and one blocked by policy, which is
       * the distinction the sanitized message exists to hide. Transient
       * resolver failures are retried inside the guard instead.
       */
      const shouldVerifyProbeIsOnline: boolean =
        err instanceof EgressGuardException
          ? err.isTargetUnreachable()
          : !(err instanceof BadDataException) &&
            !(err instanceof TimeoutException);

      if (shouldVerifyProbeIsOnline && !options.isOnlineCheckRequest) {
        if (!(await OnlineCheck.canProbeMonitorWebsiteMonitors())) {
          logger.error(
            `Website Monitor - Probe is not online. Cannot ping ${options.monitorId?.toString()} ${requestType} ${MonitorLogUrl.write(url)} - ERROR: ${errorText}`,
          );
          return null;
        }
      }

      // Preserve timeout metadata after the configured attempts are exhausted.
      if (
        err instanceof TimeoutException ||
        requestFailedDetails.errorCode === "ETIMEDOUT" ||
        requestFailedDetails.errorCode === "ESOCKETTIMEDOUT" ||
        ((err as any).toString().includes("timeout") &&
          (err as any).toString().includes("exceeded"))
      ) {
        logger.debug(
          `Website Monitor - Timeout exceeded ${options.monitorId?.toString()} ${requestType} ${MonitorLogUrl.write(url)} - ERROR: ${errorText}`,
        );

        probeWebsiteResponse.failureCause = writeProbeTimeoutFailureCause(
          options.currentRetryCount,
        );
        probeWebsiteResponse.isOnline = false;
        probeWebsiteResponse.isTimeout = true;

        return probeWebsiteResponse;
      }

      // if AggregateError is thrown, it means that the request failed
      if (
        API.getFriendlyErrorMessage(err as Error).includes("AggregateError")
      ) {
        probeWebsiteResponse.failureCause = writeProbeFailureCause(
          ProbeFailureCause.AllConnectionAttemptsFailed,
          { error: probeWebsiteResponse.failureCause },
        );
        probeWebsiteResponse.isOnline = false;
        return probeWebsiteResponse;
      }

      /*
       * The tenant's own URL refused to answer. That failure is the ANSWER
       * this check exists to produce — it is returned right below as an
       * offline response - so it must never open an Issue against OneUptime.
       * Omit responseBody (which can be up to 512 KB of HTML) from error logs
       * so failing checks do not stall the event loop serializing huge bodies
       * (#11745).
       */
      const { responseBody: omittedResponseBody, ...loggableWebsiteResponse } =
        probeWebsiteResponse;
      const responseBodyLength: number | undefined =
        typeof omittedResponseBody === "string"
          ? omittedResponseBody.length
          : undefined;

      logger.error(
        `Website Monitor - Pinging ${options.monitorId?.toString()} ${requestType} ${MonitorLogUrl.write(url)} - ERROR: ${errorText} Response: ${MonitorLogUrl.scrub(
          JSON.stringify({
            ...loggableWebsiteResponse,
            ...(responseBodyLength !== undefined
              ? { responseBodyLength: responseBodyLength }
              : {}),
            // Its scheme and host alone: the server filled secrets into it (#10782).
            url: MonitorLogUrl.write(url),
          }),
          sentUrls,
        )}`,
        EXTERNAL_FAULT,
      );

      return probeWebsiteResponse;
    } finally {
      if (ownsExecutionContext) {
        executionContext.dispose();
        delete options.executionContext;
      }
    }
  }
}
