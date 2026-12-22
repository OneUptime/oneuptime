import Dictionary from "../Dictionary";

/*
 * HOW MANY SYNTHETIC MONITORS ONE CLAIM MAY HAND A PROBE (#12299).
 *
 * A probe runs its synthetic (Playwright) checks in a lane of their own: a
 * few at once (PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY) and a bounded queue
 * behind them (PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE). It used to ask for
 * monitors by count alone, so one claim could hand it more synthetic
 * monitors than that lane had room for. The server had already moved each
 * one to its next check, and the probe skipped the ones that did not fit:
 * no check and no result for that interval. While the lane was full the
 * probe stopped asking altogether, so its Website, API, Ping and Port
 * monitors waited too.
 *
 * Now the probe holds room in the lane before it asks and sends it as
 * `syntheticLimit` beside `limit`; the server hands out at most that many
 * synthetic monitors and fills the rest of the batch with other monitors,
 * leaving the synthetic monitors it did not hand out due. The answer says
 * so in a header, so a probe knows the server held its claim to the limit.
 * A probe that sends no limit (an older one) is handed monitors as before,
 * and an older server, which sends no header, is asked as before.
 */

// The request body's field: how many synthetic monitors the probe can take.
export const PROBE_SYNTHETIC_LIMIT_FIELD: string = "syntheticLimit";

/*
 * The answer's header: the synthetic limit the server held the claim to.
 * Header names arrive lower-cased.
 */
export const PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER: string =
  "x-oneuptime-synthetic-limit-applied";

type HeaderValue = string | Array<string> | undefined;

export default class ProbeSyntheticClaimLimit {
  /*
   * The limit a probe sent: a whole number, at least 0. Undefined when it
   * sent none - an older probe - or something that is no count, which is
   * read as no limit, as an older probe's request is.
   */
  public static readFromRequest(value: unknown): number | undefined {
    if (value === undefined || value === null || value === "") {
      return undefined;
    }

    const asked: number = Math.floor(Number(value));

    if (!Number.isFinite(asked)) {
      return undefined;
    }

    return Math.max(0, asked);
  }

  // The header the server answers a claim it held to `limit` with.
  public static buildAppliedHeader(limit: number): Dictionary<string> {
    return {
      [PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER]: String(
        Math.max(0, Math.floor(limit) || 0),
      ),
    };
  }

  /*
   * Whether an answer says the server held its claim to the synthetic
   * limit the probe sent. False for an answer without the header: a server
   * from before #12299, which hands out synthetic monitors whatever room
   * the probe has.
   */
  public static wasApplied(
    headers: Dictionary<HeaderValue> | null | undefined,
  ): boolean {
    if (!headers || typeof headers !== "object") {
      return false;
    }

    for (const [name, value] of Object.entries(headers)) {
      if (name.toLowerCase() !== PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER) {
        continue;
      }

      const first: string | undefined = Array.isArray(value) ? value[0] : value;

      return (
        typeof first === "string" &&
        first.trim() !== "" &&
        Number.isFinite(Number(first))
      );
    }

    return false;
  }
}
