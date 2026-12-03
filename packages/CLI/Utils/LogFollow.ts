/*
 * HOW `oneuptime logs --follow` POLLS (#12464).
 *
 * Each poll asks for the logs at or after a cursor. The cursor used to move
 * only when a poll printed a newer line, so a follow whose filter rarely
 * matches (--search, a quiet --service, --severity Error) kept it at --since,
 * and every poll scanned the whole window since then: an hour into
 * `oneuptime logs -f --search timeout`, two hours of the project's logs,
 * every two seconds, for as long as the terminal stayed open.
 *
 * Now each answer moves the cursor to the time the server answered, less
 * FOLLOW_OVERLAP_MS, so a poll reads no more than the time since the one
 * before and that overlap. The overlap is for a line that reaches OneUptime
 * after lines newer than it - an agent's batch, a retry, a clock a little
 * behind - which the newest line's time, where the cursor used to go, left
 * out; a line read again in it is not printed again (the follow's seen set).
 * The server's clock, from the answer's Date header, rather than this
 * machine's, so a laptop whose clock runs ahead skips nothing; an answer
 * without one moves the cursor to the newest line printed, as before.
 *
 * A poll that prints nothing doubles the wait before the next one, up to
 * FOLLOW_MAX_IDLE_INTERVAL_SECONDS (or --interval, when that is longer), and
 * a poll that prints a line goes back to --interval. A poll the server
 * refuses with a 429 waits its Retry-After (or the longest idle wait) and
 * polls again, rather than ending the follow.
 */

// How far before the server's time of the last answer the next poll reads.
export const FOLLOW_OVERLAP_MS: number = 30 * 1000;

// The longest wait between two polls that printed nothing.
export const FOLLOW_MAX_IDLE_INTERVAL_SECONDS: number = 30;

// The longest wait a 429's Retry-After is taken for.
export const FOLLOW_MAX_RETRY_AFTER_SECONDS: number = 5 * 60;

// A Retry-After given in seconds.
const WHOLE_SECONDS: RegExp = /^\d+$/;

function isValidDate(value: Date | undefined): value is Date {
  return value !== undefined && !Number.isNaN(value.getTime());
}

/*
 * Where the next poll starts: the server's time of the last answer less the
 * overlap, or, when the answer says no time, the newest line printed; never
 * before the cursor.
 */
export function nextFollowCursor(data: {
  cursor: Date;
  newestLineTime?: Date | undefined;
  answeredAt?: Date | undefined;
}): Date {
  let next: Date | undefined;

  if (isValidDate(data.answeredAt)) {
    next = new Date(data.answeredAt.getTime() - FOLLOW_OVERLAP_MS);
  } else if (isValidDate(data.newestLineTime)) {
    next = data.newestLineTime;
  }

  return next && next > data.cursor ? next : data.cursor;
}

/*
 * The wait before the next poll, in seconds: --interval after a poll that
 * printed a line, else twice the last wait, up to the longest idle wait (or
 * --interval, when that is longer).
 */
export function nextFollowIntervalSeconds(data: {
  lastIntervalSeconds: number;
  intervalSeconds: number;
  printedLines: number;
}): number {
  if (data.printedLines > 0) {
    return data.intervalSeconds;
  }

  return Math.max(
    data.intervalSeconds,
    Math.min(data.lastIntervalSeconds * 2, FOLLOW_MAX_IDLE_INTERVAL_SECONDS),
  );
}

// The time an answer's Date header gives, or undefined.
export function parseServerDate(value: string | undefined): Date | undefined {
  if (!value) {
    return undefined;
  }

  const date: Date = new Date(value);

  return isValidDate(date) ? date : undefined;
}

/*
 * The seconds a Retry-After asks for - a number of seconds, or an HTTP date -
 * at most FOLLOW_MAX_RETRY_AFTER_SECONDS, or undefined when it asks for none.
 */
export function parseRetryAfterSeconds(
  value: string | undefined,
  now: Date,
): number | undefined {
  if (!value) {
    return undefined;
  }

  const text: string = value.trim();
  let seconds: number | undefined;

  if (WHOLE_SECONDS.test(text)) {
    seconds = Number(text);
  } else {
    const date: Date | undefined = parseServerDate(text);

    if (date) {
      seconds = Math.ceil((date.getTime() - now.getTime()) / 1000);
    }
  }

  if (seconds === undefined || !Number.isFinite(seconds)) {
    return undefined;
  }

  return Math.min(Math.max(seconds, 0), FOLLOW_MAX_RETRY_AFTER_SECONDS);
}
