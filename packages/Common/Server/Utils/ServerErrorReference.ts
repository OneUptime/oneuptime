import {
  ERROR_REFERENCE_FIELD,
  toErrorReference,
} from "../../Types/Exception/UnexplainedError";
import { JSONObject } from "../../Types/JSON";

/*
 * EVERY SERVER FAILURE'S ANSWER NAMES ITS REFERENCE (#12828).
 *
 * A failure nobody explained was answered with a sentence and the
 * request's reference (#6836, UnexplainedServerError). One that was
 * explained - a statement timeout, a ClickHouse error, an SMTP server or an
 * LLM provider that did not answer, a dependency that is down - was
 * answered with its message alone, so the person who read it had nothing to
 * give whoever runs the server, and that person had to guess words and a
 * time to find its log lines.
 *
 * Now every 5xx the API answers with JSON (Response.sendErrorResponse,
 * StartServer's error handler, the notification API called in process)
 * names the reference beside its message (ERROR_REFERENCE_FIELD): the first
 * eight hex digits of the request's id, which the line that logged the
 * error carries, with its stack (#12829's "[ref 1a2b3c4d]"), as does the
 * ingress's access line of the request (req=..., RequestId). The Dashboard
 * draws it beside the message, with a copy button (ErrorExplanation).
 *
 * A refusal (4xx) is the client's, and is answered as it was: it names no
 * reference unless nothing explained it either. An answer that names a
 * reference already - another service's, passed on as it came - keeps its
 * own.
 */

// Whether a status is a server failure's: 500 to 599.
export const isServerErrorStatus: (status: unknown) => boolean = (
  status: unknown,
): boolean => {
  return (
    typeof status === "number" &&
    Number.isInteger(status) &&
    status >= 500 &&
    status <= 599
  );
};

// A JSON object an answer can carry a field in: not an array, nor a class's instance.
const isPlainObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const prototype: unknown = Object.getPrototypeOf(value);

  return prototype === Object.prototype || prototype === null;
};

/*
 * `body` as a 5xx answers it: with the reference of the request whose id is
 * `requestId` beside what it says. Any other status, a body that is no JSON
 * object, a body that names a reference already, and a request with no id
 * that has one (no request at all) are left as they are.
 */
export const withServerErrorReference: <T>(
  body: T,
  data: { status: number; requestId: string | null | undefined },
) => T | JSONObject = <T>(
  body: T,
  data: { status: number; requestId: string | null | undefined },
): T | JSONObject => {
  if (!isServerErrorStatus(data.status) || !isPlainObject(body)) {
    return body;
  }

  if (Object.prototype.hasOwnProperty.call(body, ERROR_REFERENCE_FIELD)) {
    return body;
  }

  const reference: string | null = toErrorReference(data.requestId);

  if (!reference) {
    return body;
  }

  return { ...body, [ERROR_REFERENCE_FIELD]: reference };
};

export default withServerErrorReference;
