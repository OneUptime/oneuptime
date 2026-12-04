import type { CorsOptions as ExpressCorsOptions } from "cors";
import { FIELDS_LEFT_OUT_HEADER } from "../../Types/API/FieldsLeftOut";
import { WRITE_WARNING_HEADER } from "../../Types/API/WriteWarnings";
import { REQUEST_ID_HEADER } from "../Middleware/RequestId";

/*
 * CORS options for the shared Express app.
 *
 * These live in their own module rather than inline in StartServer so a test
 * can drive a real OPTIONS request through `cors(CorsOptions)` without
 * importing StartServer, which builds the whole API surface at module load.
 *
 * They are options on the cors middleware, not headers written by
 * setDefaultHeaders, because cors 2.8.5 short-circuits preflights:
 * `preflightContinue` defaults to false, so cors answers OPTIONS itself and
 * calls res.end() before setDefaultHeaders (registered after it) ever runs.
 * Anything a preflight has to carry therefore has to be configured here.
 */

/*
 * Only the CORS-safelisted response headers (Cache-Control, Content-Language,
 * Content-Type, Expires, Last-Modified, Pragma) are readable from a page on
 * another origin. The session replay recorder's entire stand-down mechanism
 * rides in these three, and the recorder runs on the customer's own origin,
 * so every one of its ingest responses is cross-origin: without exposing them
 * the recorder sees a bodyless 204 with no directive (removing the only fast
 * path for the kill switch) and a 429 with no Retry-After.
 */
export const CORS_EXPOSED_HEADERS: Array<string> = [
  "x-oneuptime-replay-directive",
  "x-oneuptime-replay-config-epoch",
  "x-oneuptime-replay-reason",
  "Retry-After",
  /*
   * What a create through the API left out because only OneUptime writes
   * it (Types/API/FieldsLeftOut, #10136), for a page on another origin
   * that creates records with a project's API key.
   */
  FIELDS_LEFT_OUT_HEADER.toLowerCase(),
  /*
   * What a write through the API does that its caller should know - a drop
   * filter that takes what monitors or Security Events read
   * (Types/API/WriteWarnings, #10436) - for the same page.
   */
  WRITE_WARNING_HEADER.toLowerCase(),
  /*
   * The request's id (Middleware/RequestId, #12828), whose first eight hex
   * digits are the reference a failure's log lines carry, for the same page.
   */
  REQUEST_ID_HEADER.toLowerCase(),
];

/*
 * Without this the browser applies its own default preflight cache (5 seconds
 * in Chrome), which would preflight very nearly every replay chunk flush,
 * doubling the request count on the highest-volume browser endpoint we have.
 * 24 hours is the maximum Chrome honours.
 */
export const CORS_PREFLIGHT_MAX_AGE_SECONDS: number = 86400;

/*
 * `allowedHeaders` is deliberately absent: the cors default reflects
 * Access-Control-Request-Headers verbatim, which is strictly more permissive
 * than any list maintained here and cannot go stale the first time a client
 * starts sending a new header.
 */
const CorsOptions: ExpressCorsOptions = {
  exposedHeaders: CORS_EXPOSED_HEADERS,
  maxAge: CORS_PREFLIGHT_MAX_AGE_SECONDS,
};

export default CorsOptions;
