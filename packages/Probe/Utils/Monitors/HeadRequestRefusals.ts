import ObjectID from "Common/Types/ObjectID";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import crypto from "crypto";

/*
 * TARGETS THAT REFUSE HEAD, REMEMBERED FOR AN HOUR (#12305).
 *
 * A Website check asks with HEAD when its criteria read nothing of the body
 * (useHeadRequest, #11745), and asks again with GET, on a fresh connection,
 * when HEAD fails; an API check set to HEAD asks again with GET when HEAD
 * answers with an error. A server that does not do HEAD answers every one
 * with 405 (Method Not Allowed) or 501 (Not Implemented), so each of its
 * checks made two requests and two TLS handshakes where GET alone gives
 * the answer.
 *
 * This remembers, per monitor and address, that the target said so: for an
 * hour its checks ask with GET straight away, and then HEAD once more, in
 * case the server has learnt it. Any other failure of HEAD - a timeout, a
 * 404 - is asked with GET as before, and remembered by nothing.
 *
 * In this probe's memory, at most HEAD_REFUSALS_KEPT at a time, the one
 * noted longest ago let go first. Kept by a hash of the address: the server
 * filled the monitor's secrets into it (#10785).
 */
export const HEAD_REFUSAL_REMEMBERED_FOR_MS: number = 60 * 60 * 1000;
export const HEAD_REFUSALS_KEPT: number = 10000;

export default class HeadRequestRefusals {
  /*
   * When each refusal stops being remembered, by monitor and address, in the
   * order they were noted: the oldest is let go first, in constant time.
   */
  private static refusedUntil: OldestKeyMap<string, number> = new OldestKeyMap<
    string,
    number
  >();

  // Whether a HEAD answered with this status says the server does not do HEAD.
  public static isRefusalStatus(statusCode: number | undefined): boolean {
    return statusCode === 405 || statusCode === 501;
  }

  public static note(data: {
    monitorId: ObjectID | undefined;
    url: string;
    now?: number | undefined;
  }): void {
    const key: string | null = HeadRequestRefusals.keyOf(data);

    if (!key) {
      return;
    }

    const now: number = data.now ?? Date.now();

    // Noted again, it is the newest: the last to be let go.
    HeadRequestRefusals.refusedUntil.delete(key);
    HeadRequestRefusals.refusedUntil.set(
      key,
      now + HEAD_REFUSAL_REMEMBERED_FOR_MS,
    );

    while (HeadRequestRefusals.refusedUntil.size > HEAD_REFUSALS_KEPT) {
      const oldest: string | undefined =
        HeadRequestRefusals.refusedUntil.oldestKey();

      if (oldest === undefined) {
        break;
      }

      HeadRequestRefusals.refusedUntil.delete(oldest);
    }
  }

  public static isRefused(data: {
    monitorId: ObjectID | undefined;
    url: string;
    now?: number | undefined;
  }): boolean {
    const key: string | null = HeadRequestRefusals.keyOf(data);

    if (!key) {
      return false;
    }

    const until: number | undefined = HeadRequestRefusals.refusedUntil.get(key);

    if (until === undefined) {
      return false;
    }

    if (until <= (data.now ?? Date.now())) {
      HeadRequestRefusals.refusedUntil.delete(key);
      return false;
    }

    return true;
  }

  public static countRemembered(): number {
    return HeadRequestRefusals.refusedUntil.size;
  }

  public static clearForTests(): void {
    HeadRequestRefusals.refusedUntil.clear();
  }

  // A check with no monitor - a probe's own online check - remembers nothing.
  private static keyOf(data: {
    monitorId: ObjectID | undefined;
    url: string;
  }): string | null {
    if (!data.monitorId) {
      return null;
    }

    return crypto
      .createHash("sha256")
      .update(`${data.monitorId.toString()}\n${data.url}`)
      .digest("hex");
  }
}
