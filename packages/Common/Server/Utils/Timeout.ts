/*
 * ONE BOUNDED WAIT FOR EVERY SERVER OPERATION (#13332).
 *
 * Races an async operation against an unref()'d timer:
 *   - resolves or rejects with the operation's own outcome when it settles in
 *     time, clearing the timer and any outer AbortSignal listener;
 *   - when the wait expires, rejects with OperationTimeoutError (or the
 *     caller's custom error) and aborts the AbortSignal handed to the work so
 *     clients that accept one stop the underlying request instead of holding
 *     connections open;
 *   - subscribes to the underlying work through Promise.race so any late
 *     settlement or rejection of abandoned work is observed and never crashes
 *     the process with an unhandled rejection;
 *   - calls unref() on its timer so a pending deadline never keeps Node or
 *     Jest alive on shutdown.
 */

export class OperationTimeoutError extends Error {
  public readonly what: string;
  public readonly timeoutInMs: number;

  public constructor(
    what: string,
    timeoutInMs: number,
    message?: string | undefined,
  ) {
    /*
     * A no-break space keeps the figure and its unit on one line if a caller
     * shows the message on a page (#8303).
     */
    super(message || `${what} did not answer within ${timeoutInMs}\u00A0ms.`);
    this.name = "OperationTimeoutError";
    this.what = what;
    this.timeoutInMs = timeoutInMs;
    Object.setPrototypeOf(this, new.target.prototype);
  }
}

export interface WithTimeoutOptions<T> {
  // What is being waited on (for example "Valkey", "PostgreSQL", "ClickHouse's disks").
  what: string;
  // How long to wait before giving up, in milliseconds.
  timeoutInMs: number;
  /*
   * Runs the operation. The signal aborts when the timeout expires (with the
   * timeout error as its reason) or when the outer `signal` aborts.
   */
  run: (signal: AbortSignal) => Promise<T>;
  // Optional outer signal whose abort also cancels the work and settles the wait.
  signal?: AbortSignal | undefined;
  /*
   * Optional explicit timeout error message for callers with an existing
   * user-facing wording contract. Still rejects with OperationTimeoutError.
   */
  message?: string | undefined;
  /*
   * Optional custom timeout error factory for callers that need a domain Error
   * subclass (such as InstallationHealthDeadlineError) both as the rejection
   * and as `signal.reason`.
   */
  createTimeoutError?:
    | ((what: string, timeoutInMs: number) => Error)
    | undefined;
}

const abortReasonOf: (signal: AbortSignal, what: string) => unknown = (
  signal: AbortSignal,
  what: string,
): unknown => {
  if (signal.reason !== undefined) {
    return signal.reason;
  }

  return new Error(`${what} was aborted.`);
};

export function withTimeout<T>(options: WithTimeoutOptions<T>): Promise<T> {
  const { what, timeoutInMs, run, signal: outerSignal } = options;

  const makeTimeoutError: () => Error = (): Error => {
    if (options.createTimeoutError) {
      return options.createTimeoutError(what, timeoutInMs);
    }

    return new OperationTimeoutError(what, timeoutInMs, options.message);
  };

  if (outerSignal?.aborted) {
    return Promise.reject(abortReasonOf(outerSignal, what));
  }

  if (Number.isNaN(timeoutInMs) || timeoutInMs <= 0) {
    return Promise.reject(makeTimeoutError());
  }

  const controller: AbortController = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined = undefined;
  let onOuterAbort: (() => void) | undefined = undefined;

  const cleanup: () => void = (): void => {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }

    if (outerSignal && onOuterAbort) {
      outerSignal.removeEventListener("abort", onOuterAbort);
      onOuterAbort = undefined;
    }
  };

  let work: Promise<T>;

  try {
    work = Promise.resolve(run(controller.signal));
  } catch (err) {
    return Promise.reject(err);
  }

  const racers: Array<Promise<T>> = [work];

  if (Number.isFinite(timeoutInMs)) {
    racers.push(
      new Promise<never>(
        (
          _resolve: (value: never) => void,
          reject: (reason: Error) => void,
        ): void => {
          timer = setTimeout((): void => {
            const timeoutError: Error = makeTimeoutError();

            /*
             * Reject the race first so it settles with the timeout error, not a
             * different error the aborted operation may immediately throw when
             * the signal fires.
             */
            reject(timeoutError);
            controller.abort(timeoutError);
          }, timeoutInMs);
          (timer as { unref?: () => void }).unref?.();
        },
      ),
    );
  }

  if (outerSignal) {
    racers.push(
      new Promise<never>(
        (
          _resolve: (value: never) => void,
          reject: (reason: unknown) => void,
        ): void => {
          onOuterAbort = (): void => {
            const reason: unknown = abortReasonOf(outerSignal, what);

            reject(reason);
            controller.abort(reason);
          };

          if (outerSignal.aborted) {
            onOuterAbort();
          } else {
            outerSignal.addEventListener("abort", onOuterAbort, {
              once: true,
            });
          }
        },
      ),
    );
  }

  return Promise.race(racers).finally(cleanup);
}
