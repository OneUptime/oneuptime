import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import crypto from "crypto";

/*
 * ONE ID FOR A REQUEST, FROM THE INGRESS TO THE APP (#12828).
 *
 * Every request the app answers has an id: the TelemetryContext of the
 * request carries it, so every line the app logs for the request carries
 * its reference, the id's first eight hex digits (toErrorReference, #12829's
 * "[ref 1a2b3c4d]"), and a failure's answer names that reference for the
 * person who saw it. The id used to be a new UUID made here, whatever the
 * request came with, and no answer said it: the ingress's access log could
 * not be tied to the app's lines of the same request, so a 502 or 504 the
 * ingress answered for a request the app was still working on led nowhere.
 *
 * Now one id runs through:
 *
 *   - The ingress (packages/Nginx/nginx.conf, $oneuptime_request_id) keeps a
 *     caller's own X-Request-Id when it is well formed, or makes one, writes
 *     it in its access log as req=..., and sends it to the app in
 *     X-Request-Id.
 *   - The app (here) keeps an X-Request-Id that is well formed, as the
 *     ingress's always is, and makes a UUID for a request that has none (one
 *     sent to the app directly). It answers every request with the id in
 *     X-Request-Id.
 *
 * Well formed is what the ingress takes too (WELL_FORMED_REQUEST_ID_PATTERN,
 * which nginx.conf's map repeats; packages/Nginx's RequestIdPropagation test
 * holds them to each other): eight hex digits first, so the reference is the
 * id's own start and a search for it finds the ingress's line as well as the
 * app's - a UUID, the 32 hex digits nginx and ingress-nginx make - then at
 * most 120 letters, digits, dots, dashes, underscores or colons. That is at
 * most 128 characters, none of which can start a new log line, a field of a
 * JSON line or a header. Anything else is replaced, never trimmed or cut:
 * an id half kept would name another request's lines.
 */

// The header a request's id comes in, and every answer carries.
export const REQUEST_ID_HEADER: string = "X-Request-Id";

/*
 * What a request id the app keeps looks like. nginx.conf's map of
 * $http_x_request_id holds the same pattern, character for character.
 */
export const WELL_FORMED_REQUEST_ID_PATTERN: string =
  "^[0-9A-Fa-f]{8}[0-9A-Za-z._:-]{0,120}$";

// The longest request id kept: eight hex digits, and 120 more characters.
export const MAX_REQUEST_ID_LENGTH: number = 128;

const WELL_FORMED_REQUEST_ID: RegExp = new RegExp(
  WELL_FORMED_REQUEST_ID_PATTERN,
);

// Whether a value is a request id the app keeps.
export const isWellFormedRequestId: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return (
    typeof value === "string" &&
    value.length <= MAX_REQUEST_ID_LENGTH &&
    WELL_FORMED_REQUEST_ID.test(value)
  );
};

/*
 * The id of a request that came with `incoming` in its X-Request-Id: that
 * value when it is well formed, a new UUID otherwise. Node joins a repeated
 * header with ", ", which no id is, so a request that names two ids gets one
 * of its own.
 */
export const resolveRequestId: (incoming: unknown) => string = (
  incoming: unknown,
): string => {
  return isWellFormedRequestId(incoming) ? incoming : crypto.randomUUID();
};

export default class RequestId {
  /*
   * Ahead of everything that can answer (StartServer mounts it second, after
   * the span that continues a caller's trace): the request gets its id, and
   * its answer says it, whoever writes that answer - a route, a refusal of a
   * body, the error handler, a CORS preflight.
   */
  public static middleware(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    const requestId: string = resolveRequestId(
      req.headers?.[REQUEST_ID_HEADER.toLowerCase()],
    );

    (req as OneUptimeRequest).requestId = requestId;
    res.setHeader(REQUEST_ID_HEADER, requestId);

    next();
  }
}
