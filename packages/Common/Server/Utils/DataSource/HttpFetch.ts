import axios, { AxiosRequestConfig, AxiosResponse } from "axios";
import API from "../../../Utils/API";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES,
  DATA_SOURCE_QUERY_TIMEOUT_IN_MS,
} from "../../../Types/DataSource/DataSourceLimits";
import { withRequestErrorCause } from "../../../Utils/RequestErrorCode";
import OutboundUserAgent from "../OutboundUserAgent";
import DataSourceEgressGuard, {
  EgressGuardOptions,
  TargetTlsOptions,
} from "./EgressGuard";
import { DataSourceConnectionSettings } from "./Types";

/*
 * SSRF-hardened HTTP client for HTTP-based Data Source connectors
 * (Prometheus, Loki, Elasticsearch, REST API).
 *
 * Every request:
 *  - validates the URL through DataSourceEgressGuard and PINS the resolved,
 *    validated addresses into the socket lookup — the address that was
 *    checked is the address that gets dialed, closing the DNS-rebind
 *    window while TLS still verifies against the original hostname;
 *  - goes through the outbound proxy the operator configured (HTTPS_PROXY,
 *    HTTP_PROXY, ALL_PROXY), as every other request of the server does,
 *    whether it is named by address or by host name; a host in NO_PROXY is
 *    dialled directly, at the address that was checked;
 *  - refuses redirects (maxRedirects: 0) — a 3xx from the target could
 *    otherwise bounce the request to an unvalidated host;
 *  - caps response size and wall-clock time;
 *  - identifies itself with OneUptime's User-Agent unless the caller set
 *    one. Left to axios, every request would go out as `axios/<version>`,
 *    which WAFs and bot-management products block by default — a target
 *    that answers 403 to a bare library UA never gets to see the query.
 *
 * Uses axios directly (not Common/Utils/API.fetch) because the shared
 * wrapper does not expose maxContentLength, and the response-size cap is a
 * hard requirement here.
 */

export interface DataSourceHttpRequest {
  /*
   * DELETE is for the security response actions (ending a person's Okta
   * sessions is a DELETE); it carries no body, like GET. PUT is an object
   * storage upload (an audit log export's file): it carries a body, like
   * POST. PATCH changes one setting of a cloud resource (Data Security's
   * response actions) and carries a body too.
   */
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  url: string;
  headers?: Dictionary<string> | undefined;
  /*
   * POST, PUT or PATCH body. Strings are sent as-is; a Buffer is sent as its bytes
   * (application/octet-stream unless a Content-Type is given); objects are
   * JSON-encoded unless formUrlEncoded is set (Prometheus' query endpoints
   * take form bodies).
   */
  body?: string | Buffer | Dictionary<string> | undefined;
  formUrlEncoded?: boolean | undefined;
  timeoutInMs?: number | undefined;
  // Test seam — forwarded to the egress guard.
  egressOptions?: EgressGuardOptions | undefined;
  /*
   * How the target's certificate is checked, for this request alone: a
   * self-managed search cluster's own CA, or none for one whose
   * certificate no authority signed (Data Security, #11140). Unset, it is
   * checked as every request's is.
   */
  tls?: TargetTlsOptions | undefined;
  /*
   * Answer every status as a response instead of throwing for anything
   * outside 2xx: for a client that reads the status and headers itself - a
   * 429's Retry-After, a redirect's Location (still never followed here: a
   * redirect is the caller's to vet) - as the network controller clients
   * do. Off by default.
   */
  acceptAnyStatus?: boolean | undefined;
  /*
   * Keep the body's bytes as they came, in bodyBytes, beside its text: for
   * a reader of files - a gzip, a spreadsheet - whose bytes are not text.
   * Off by default.
   */
  keepBodyBytes?: boolean | undefined;
}

export interface DataSourceHttpResponse {
  statusCode: number;
  bodyText: string;
  // The body's bytes, when the request asked to keep them (keepBodyBytes).
  bodyBytes?: Buffer | undefined;
  // Parsed JSON body, or undefined when the body is not valid JSON.
  bodyJson: unknown;
  /*
   * Response headers with lowercased names. Some protocols carry
   * pagination state in headers rather than the body (TAXII 2.1's
   * X-TAXII-Date-Added-Last cursor), so the transport surfaces them.
   * Optional so hand-built responses (test fixtures) stay minimal.
   */
  headers?: Dictionary<string> | undefined;
}

/*
 * What the transport throws for an answer outside 2xx: its status and the
 * start of its body, where Prometheus or Elasticsearch put the real reason
 * ("parse error at char 5"). Other code reads the status back from these
 * words (LlmProviderError, the security connectors' clients), so a caller
 * that asks for every status and judges it itself (AwsApi) throws the very
 * same error.
 */
export function getDataSourceHttpStatusError(
  statusCode: number,
  body: string,
): BadDataException {
  return new BadDataException(
    `Data source responded with HTTP ${statusCode}: ${body.substring(0, 500)}`,
  );
}

export default class DataSourceHttpFetch {
  /*
   * Standard auth headers for a data source: Bearer token wins, else HTTP
   * basic from username/password; custom headers are applied last so an
   * explicit Authorization header in customHeaders takes precedence.
   */
  public static buildAuthHeaders(
    settings: DataSourceConnectionSettings,
  ): Dictionary<string> {
    const headers: Dictionary<string> = {};

    if (settings.apiToken) {
      headers["Authorization"] = `Bearer ${settings.apiToken}`;
    } else if (settings.username || settings.password) {
      const encoded: string = Buffer.from(
        `${settings.username || ""}:${settings.password || ""}`,
      ).toString("base64");
      headers["Authorization"] = `Basic ${encoded}`;
    }

    if (settings.customHeaders) {
      for (const key of Object.keys(settings.customHeaders)) {
        headers[key] = settings.customHeaders[key] as string;
      }
    }

    return headers;
  }

  public static async fetch(
    request: DataSourceHttpRequest,
  ): Promise<DataSourceHttpResponse> {
    /*
     * Pin the validated addresses: whatever getaddrinfo said at validation
     * time is what the socket dials, even if DNS answers differently a
     * millisecond later.
     */
    const { url, httpAgent, httpsAgent } =
      await DataSourceEgressGuard.assertUrlAllowedAndPin(
        request.url,
        request.egressOptions,
        request.tls ? { tls: request.tls } : undefined,
      );

    const headers: Dictionary<string> = OutboundUserAgent.withDefault(
      request.headers,
    );

    let data: string | Buffer | URLSearchParams | undefined = undefined;
    if (
      (request.method === "POST" ||
        request.method === "PUT" ||
        request.method === "PATCH") &&
      request.body !== undefined
    ) {
      if (Buffer.isBuffer(request.body)) {
        data = request.body;
        if (!headers["Content-Type"]) {
          headers["Content-Type"] = "application/octet-stream";
        }
      } else if (typeof request.body === "string") {
        data = request.body;
        if (!headers["Content-Type"]) {
          headers["Content-Type"] = "application/json";
        }
      } else if (request.formUrlEncoded) {
        data = new URLSearchParams(request.body);
        headers["Content-Type"] = "application/x-www-form-urlencoded";
      } else {
        data = JSON.stringify(request.body);
        headers["Content-Type"] = "application/json";
      }
    }

    const axiosOptions: AxiosRequestConfig = {
      /*
       * The pinned agents are what make the checked address the dialled
       * one, and only Node's http adapter uses agents: named, so the pin
       * never rests on axios picking it from the environment.
       */
      adapter: "http",
      method: request.method,
      url: url.toString(),
      headers: headers,
      data: data,
      timeout: request.timeoutInMs || DATA_SOURCE_QUERY_TIMEOUT_IN_MS,
      maxRedirects: 0,
      maxContentLength: DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES,
      maxBodyLength: DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES,
      /*
       * Keep the raw body so connectors can produce useful errors for
       * non-JSON responses; status handling is ours, not axios'. A reader
       * of files takes the bytes themselves.
       */
      responseType: request.keepBodyBytes ? "arraybuffer" : "text",
      transformResponse: [
        (body: string | ArrayBuffer | Buffer): string | Buffer => {
          if (request.keepBodyBytes) {
            return Buffer.isBuffer(body)
              ? body
              : Buffer.from(body as ArrayBuffer);
          }

          return body as string;
        },
      ],
      validateStatus: (status: number): boolean => {
        /*
         * 3xx must throw — redirects are refused by policy, not followed —
         * unless the caller reads every status itself (maxRedirects stays 0
         * either way, so nothing is followed here).
         */
        return request.acceptAnyStatus ? true : status < 300;
      },
      httpAgent: httpAgent,
      httpsAgent: httpsAgent,
      // The agents go through the outbound proxy themselves.
      proxy: false,
    };

    try {
      const response: AxiosResponse<string | Buffer> =
        await axios(axiosOptions);
      const bodyBytes: Buffer | undefined = Buffer.isBuffer(response.data)
        ? response.data
        : undefined;
      const bodyText: string = bodyBytes
        ? bodyBytes.toString("utf8")
        : (response.data as string) || "";

      let bodyJson: unknown = undefined;
      try {
        bodyJson = JSON.parse(bodyText);
      } catch {
        bodyJson = undefined;
      }

      const responseHeaders: Dictionary<string> = {};
      for (const key of Object.keys(response.headers || {})) {
        const value: unknown = (response.headers as Record<string, unknown>)[
          key
        ];
        if (value !== undefined && value !== null) {
          responseHeaders[key.toLowerCase()] = String(value);
        }
      }

      return {
        statusCode: response.status,
        bodyText: bodyText,
        bodyJson: bodyJson,
        headers: responseHeaders,
        ...(bodyBytes ? { bodyBytes } : {}),
      };
    } catch (error) {
      if (axios.isAxiosError(error) && error.response) {
        /*
         * The server answered with an error status. Surface status + a
         * trimmed body excerpt — Prometheus/Elasticsearch put the real
         * reason ("parse error at char 5") in the body.
         */
        const responseBody: string =
          typeof error.response.data === "string"
            ? error.response.data
            : Buffer.isBuffer(error.response.data)
              ? error.response.data.toString("utf8")
              : JSON.stringify(error.response.data ?? "");
        throw getDataSourceHttpStatusError(error.response.status, responseBody);
      }

      /*
       * The error the request failed with stays its cause, so a caller that
       * words a refused certificate reads its TLS code (getRequestErrorCode)
       * rather than this sentence: CrowdSec's Local API client says which
       * certificate failed (#11517).
       */
      throw withRequestErrorCause(
        new BadDataException(
          `Could not reach data source: ${API.getFriendlyErrorMessage(
            error as Error,
          )}`,
        ),
        error,
      );
    } finally {
      httpAgent.destroy();
      httpsAgent.destroy();
    }
  }
}
