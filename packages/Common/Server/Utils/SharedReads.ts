import { AsyncLocalStorage } from "async_hooks";

/*
 * READS A PASS MAKES ONCE, HOWEVER MANY OF ITS MESSAGES NEED THEM.
 *
 * An on-call level pages its people one after another
 * (OnCallDutyPolicyEscalationRuleService.pageRule), and each person's rules
 * that wait for nothing send there and then. Each email names what the
 * incident or alert affects (LinkedAffectedResources) - the same for
 * everybody the level pages - and each read it for itself: a level paging
 * ten people with an email rule each read the same lists ten times, on the
 * path a page is timed on (notification.time_to_send, #12332).
 *
 * So the level pages inside share(), and such a read is made through
 * once(key, read): the first message that needs it reads it, and every later
 * one in the pass is handed the same answer - one still being read too, so
 * messages composed at the same moment wait for the one read. So are the
 * run a page is part of, the record it is about, the project's Twilio
 * settings and each person's language (UserNotificationRuleService,
 * #12333); a direct page's people are paged in one pass too, and a rule's
 * delivery is a pass of its own when no level's holds it. Outside share(),
 * once() reads every time it is called, as before.
 *
 * What the pass shares:
 *
 *   - Only what every message that asks for it would read alike, under a
 *     key naming what was read and for whom: the record and its project,
 *     the run - or the person, for what their own messages read of them.
 *   - One answer, handed to every reader as it is: a reader copies it before
 *     changing it.
 *   - Not a failure. A read that fails is forgotten, so the next message
 *     reads again: one failed read costs the messages waiting on it at that
 *     moment, as it always did, not the rest of the pass.
 *   - For as long as the pass runs - the seconds a level takes to page its
 *     people - so what changes while it pages reaches the messages of the
 *     next pass, never later. Open it around a short pass only.
 *
 * share() inside share() is the same pass: the inner one's reads are the
 * outer one's.
 */

type ReadsOfAPass = Map<string, Promise<unknown>>;

const readsOfThePass: AsyncLocalStorage<ReadsOfAPass> =
  new AsyncLocalStorage<ReadsOfAPass>();

export default class SharedReads {
  // Runs `pass`, its reads made through once() shared by all of it.
  public static share<T>(pass: () => Promise<T>): Promise<T> {
    if (readsOfThePass.getStore()) {
      return pass();
    }

    return readsOfThePass.run(new Map<string, Promise<unknown>>(), pass);
  }

  /*
   * `read`'s answer: inside share(), the answer the pass already has under
   * `key`, or read now and kept for the rest of the pass; outside, read now.
   */
  public static once<T>(key: string, read: () => Promise<T>): Promise<T> {
    const reads: ReadsOfAPass | undefined = readsOfThePass.getStore();

    if (!reads) {
      return read();
    }

    const kept: Promise<unknown> | undefined = reads.get(key);

    if (kept) {
      return kept as Promise<T>;
    }

    /*
     * Through a wrapper, so a `read` that throws at once still gives a
     * promise to keep and to forget.
     */
    const reading: Promise<T> = (async (): Promise<T> => {
      return await read();
    })();

    reads.set(key, reading);

    reading.catch((): void => {
      // Forgotten, unless a later read has taken its place already.
      if (reads.get(key) === reading) {
        reads.delete(key);
      }
    });

    return reading;
  }

  // Whether the caller is inside share().
  public static isSharing(): boolean {
    return Boolean(readsOfThePass.getStore());
  }
}
