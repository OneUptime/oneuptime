import logger, { OPERATOR_NOTICE } from "./Logger";
import TwilioCallbackHealth, {
  TwilioCallbackKind,
} from "./TwilioCallbackHealth";
import { getTwilioCallbackRefusedMessage } from "./TwilioWebhookSignature";

/*
 * A TWILIO CALLBACK REFUSED IS LOGGED AT EVERY LOG_LEVEL, A LINE A MINUTE
 * FOR EACH KIND OF CALLBACK (#12762).
 *
 * The Twilio guide tells operators to look in the server's log for a line
 * whose message starts with "Twilio callback refused" when SMS delivery
 * statuses, call outcomes or keypad acknowledgements stop updating: a proxy that
 * changed what Twilio signed, or a HOST that is not the address Twilio
 * calls. Those lines were logger.warn, which LOG_LEVEL=ERROR - what
 * config.example.env shipped until #12762, and what the installs made
 * before then keep - printed nowhere, and the support bundle did not keep.
 * So the line is an OPERATOR_NOTICE: printed, and kept for Diagnostic Logs
 * and the support bundle, at every LOG_LEVEL but OFF.
 *
 * A proxy that changes the request has every callback of a kind refused,
 * and Twilio sends one for each SMS and each call. So the first refusal of
 * a kind each minute is logged, with how many of that kind were refused
 * since the line before; the others are counted, and logged at debug.
 * Nothing here throws, and what it holds is a count for each kind.
 *
 * Each refusal is also counted for OneUptime Health, by kind, with why
 * (TwilioCallbackHealth, #12940): what the log says once a minute, Admin
 * Health says for the last day.
 */

// The least time between two lines for one kind of callback.
export const TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS: number = 60 * 1000;

// The callbacks Twilio makes to OneUptime (TwilioCallbackHealth), each counted on its own.
export { TwilioCallbackKind };

interface KindRefusals {
  // Refusals since the last line.
  count: number;
  // When the last line was logged (ms since the epoch); none yet.
  lastLoggedAt: number;
}

export class TwilioCallbackRefusalCounter {
  private kinds: Map<TwilioCallbackKind, KindRefusals> = new Map();

  public constructor(
    private now: () => number = (): number => {
      return Date.now();
    },
  ) {}

  /*
   * Log one refused callback: its line, with the count of its kind, when
   * the last line of that kind is a minute old or more; at debug otherwise.
   * Never throws.
   */
  public record(data: {
    kind: TwilioCallbackKind;
    // Which callback: "the SMS status callback for log <id>".
    callback: string;
    // Why it was refused (findTwilioAccountThatSigned), without a token.
    reason: string;
  }): void {
    try {
      const refusals: KindRefusals = this.kinds.get(data.kind) || {
        count: 0,
        lastLoggedAt: Number.NEGATIVE_INFINITY,
      };

      refusals.count++;
      this.kinds.set(data.kind, refusals);

      const message: string = getTwilioCallbackRefusedMessage({
        callback: data.callback,
        reason: data.reason,
      });
      const nowMs: number = this.now();

      if (
        nowMs - refusals.lastLoggedAt <
        TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS
      ) {
        logger.debug(message);
        return;
      }

      const line: string = `${message} ${TwilioCallbackRefusalCounter.describeCount(
        {
          kind: data.kind,
          count: refusals.count,
          since: refusals.lastLoggedAt,
        },
      )}`;

      refusals.lastLoggedAt = nowMs;
      refusals.count = 0;
      logger.warn(line, OPERATOR_NOTICE);
    } catch {
      // A count is never worth an answer.
    }
  }

  // Refusals counted and not yet logged, by kind: for tests.
  public getCounts(): Map<TwilioCallbackKind, number> {
    const counts: Map<TwilioCallbackKind, number> = new Map();

    for (const [kind, refusals] of this.kinds) {
      if (refusals.count > 0) {
        counts.set(kind, refusals.count);
      }
    }

    return counts;
  }

  // Forget everything: for tests.
  public clear(): void {
    this.kinds.clear();
  }

  private static describeCount(data: {
    kind: TwilioCallbackKind;
    count: number;
    since: number;
  }): string {
    const refused: string =
      data.count === 1
        ? `1 ${data.kind} refused`
        : `${data.count} ${data.kind}s refused`;
    const since: string = Number.isFinite(data.since)
      ? ` since ${new Date(data.since).toISOString()}`
      : "";
    const last: string = data.count === 1 ? "" : ", this the last of them";

    return `(${refused}${since}${last}. Each kind of callback refused is logged at most once a minute, with how many were refused.)`;
  }
}

const TwilioCallbackRefusals: TwilioCallbackRefusalCounter =
  new TwilioCallbackRefusalCounter();

export default class TwilioCallbackRefusalLog {
  // Every kind's counts, for tests that read or clear them.
  public static readonly counter: TwilioCallbackRefusalCounter =
    TwilioCallbackRefusals;

  // Log and count one refused callback (see the top of the file). Never throws.
  public static record(data: {
    kind: TwilioCallbackKind;
    callback: string;
    reason: string;
  }): void {
    TwilioCallbackRefusals.record(data);
    TwilioCallbackHealth.recordRefused({
      kind: data.kind,
      reason: data.reason,
    });
  }
}
