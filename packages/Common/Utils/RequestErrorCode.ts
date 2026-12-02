/*
 * The code a failed request came with - Node's ECONNREFUSED,
 * DEPTH_ZERO_SELF_SIGNED_CERT, ERR_TLS_CERT_ALTNAME_INVALID and the like -
 * found under the errors it arrives wrapped in: axios's AxiosError (its
 * code, or its cause's) and the API client's APIException (its error's).
 * Undefined for an error that carries none.
 *
 * Browser-safe: it reads only what an error holds.
 */
export function getRequestErrorCode(
  error: unknown,
  depth: number = 0,
): string | undefined {
  if (!error || typeof error !== "object" || depth > 4) {
    return undefined;
  }

  const value: { code?: unknown; cause?: unknown; error?: unknown } = error as {
    code?: unknown;
    cause?: unknown;
    error?: unknown;
  };

  if (typeof value.code === "string" && value.code) {
    return value.code;
  }

  return (
    getRequestErrorCode(value.cause, depth + 1) ||
    getRequestErrorCode(value.error, depth + 1)
  );
}

/*
 * `error`, with the error a request failed with kept as its cause, so a
 * caller further up still finds the request's code (getRequestErrorCode)
 * under the sentence that replaced its words: a TLS client words a refused
 * certificate by it (CrowdSec's Local API, #11517). The cause is not
 * enumerable, so it never lands in what the error is logged or sent as.
 */
export function withRequestErrorCause<T extends Error>(
  error: T,
  cause: unknown,
): T {
  if (cause !== undefined && cause !== error) {
    Object.defineProperty(error, "cause", {
      value: cause,
      enumerable: false,
      configurable: true,
      writable: true,
    });
  }

  return error;
}
