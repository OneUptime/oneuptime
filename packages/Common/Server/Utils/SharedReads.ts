import logger from "./Logger";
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
 * A pass may also know everybody its messages go to. A notification is told
 * to the owners of its record one after another (OwnerNotificationDelivery),
 * and each owner's messages read what is theirs - their setting for the
 * event, their verified emails and numbers, their chat accounts - with a
 * read per owner and channel: 30 owners with every channel on read 30 times
 * as much as one (#12334). Their pass names them all (newPass), and such a
 * read is made through forPerson(): read once for everybody the pass names,
 * and each handed their part. So are the people every other notification
 * told to several at once tells one after another - an SLA breach's owners,
 * a security case's people, a cost report's readers (#12603) - and whether
 * each has a setting for the event yet, read as each is seeded one.
 *
 * What the pass shares:
 *
 *   - Only what every message that asks for it would read alike, under a
 *     key naming what was read and for whom: the record and its project,
 *     the run - or, through forPerson(), what each person's messages read
 *     of them, each handed exactly what a read of their own answers.
 *   - One answer, handed to every reader as it is: a reader copies it before
 *     changing it.
 *   - Not a failure. A read that fails is forgotten, so the next message
 *     reads again: one failed read costs the messages waiting on it at that
 *     moment, as it always did, not the rest of the pass. A read for
 *     everybody that fails leaves each to read their own, as before.
 *   - Not what the pass itself changes. A person whose rows the pass writes
 *     - the setting a notification seeds for them as it tells them - reads
 *     their own for it from then on (forgetPerson), so they are handed what
 *     was written, not what was read for everybody before it.
 *   - For as long as the pass runs - the seconds a level takes to page its
 *     people, or a notification to reach its owners - so what changes while
 *     it runs reaches the messages of the next pass, never later. Open it
 *     around a short pass only.
 *
 * A pass inside a pass is the same pass: the inner one's reads are the outer
 * one's, and the people it names the outer one's.
 */

interface Pass {
  reads: Map<string, Promise<unknown>>;
  /*
   * Everybody the pass's messages go to, as lower-cased ids, each once, in
   * the order they were named: empty for a pass that names nobody.
   */
  people: ReadonlyArray<string>;
  peopleNamed: ReadonlySet<string>;
  // By key, the people who read their own for it: the pass wrote theirs.
  readingTheirOwn: Map<string, Set<string>>;
}

const passes: AsyncLocalStorage<Pass> = new AsyncLocalStorage<Pass>();

/*
 * How many people one read for everybody is made for at most: a pass that
 * names more reads them in parts of this many, one read each.
 */
export const PEOPLE_PER_READ: number = 500;

/*
 * A pass to enter as often as it is needed: every run() of it is the same
 * pass, its reads every other run's. For work handed out piece by piece - a
 * notification told to its owners one after another - where no one call
 * holds it all. A person given without an id is nobody it names.
 */
export class SharedReadsPass {
  private readonly pass: Pass;

  public constructor(
    people: ReadonlyArray<{ toString: () => string } | null | undefined> = [],
  ) {
    const named: Set<string> = new Set<string>();

    for (const person of people) {
      const id: string = person ? person.toString().toLowerCase() : "";

      if (id) {
        named.add(id);
      }
    }

    this.pass = {
      reads: new Map<string, Promise<unknown>>(),
      people: Array.from(named),
      peopleNamed: named,
      readingTheirOwn: new Map<string, Set<string>>(),
    };
  }

  // Runs `work` in this pass: inside another pass, in that one.
  public run<T>(work: () => Promise<T>): Promise<T> {
    if (passes.getStore()) {
      return work();
    }

    return passes.run(this.pass, work);
  }
}

export default class SharedReads {
  // Runs `pass`, its reads made through once() shared by all of it.
  public static share<T>(pass: () => Promise<T>): Promise<T> {
    return new SharedReadsPass().run(pass);
  }

  /*
   * A pass that names everybody its messages go to (`people`), to enter
   * with run(): what forPerson() reads in it is read for all of them at
   * once.
   */
  public static newPass(data: {
    people: ReadonlyArray<{ toString: () => string } | null | undefined>;
  }): SharedReadsPass {
    return new SharedReadsPass(data.people);
  }

  /*
   * `read`'s answer: inside share(), the answer the pass already has under
   * `key`, or read now and kept for the rest of the pass; outside, read now.
   */
  public static once<T>(key: string, read: () => Promise<T>): Promise<T> {
    const pass: Pass | undefined = passes.getStore();

    if (!pass) {
      return read();
    }

    const reads: Map<string, Promise<unknown>> = pass.reads;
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

  /*
   * One person's part of a read made for everybody the pass names. Inside a
   * pass that names `userId`, `readForPeople` is read once for all of them -
   * PEOPLE_PER_READ at a time - and kept under `key`, and each is handed
   * their part: `nobody` when it holds nothing of theirs. `readForPeople`
   * answers with a part for each person, keyed by their id, holding what
   * `readForOne` would answer for them.
   *
   * Everywhere else - outside a pass, in a pass that names nobody, for a
   * person the pass does not name, for one whose rows of `key` the pass
   * wrote (forgetPerson) - each reads their own (`readForOne`), as before.
   * So does everybody in the pass when `readForPeople` cannot read all of
   * them - it answers undefined (its rows ran up to its limit) or fails -
   * and it is not tried again in that pass.
   */
  public static async forPerson<T>(data: {
    key: string;
    userId: { toString: () => string };
    readForPeople: (
      userIds: Array<string>,
    ) => Promise<Map<string, T> | undefined>;
    readForOne: () => Promise<T>;
    nobody: T;
  }): Promise<T> {
    const pass: Pass | undefined = passes.getStore();
    const userId: string = data.userId.toString().toLowerCase();

    if (
      !pass ||
      !pass.peopleNamed.has(userId) ||
      pass.readingTheirOwn.get(data.key)?.has(userId)
    ) {
      return await data.readForOne();
    }

    const people: ReadonlyArray<string> = pass.people;

    const everybodys: Map<string, T> | undefined = await SharedReads.once(
      data.key,
      async (): Promise<Map<string, T> | undefined> => {
        try {
          const all: Map<string, T> = new Map<string, T>();

          for (
            let start: number = 0;
            start < people.length;
            start += PEOPLE_PER_READ
          ) {
            const part: Map<string, T> | undefined = await data.readForPeople(
              people.slice(start, start + PEOPLE_PER_READ),
            );

            if (!part) {
              return undefined;
            }

            for (const [person, value] of part) {
              all.set(person.toLowerCase(), value);
            }
          }

          return all;
        } catch (error) {
          logger.warn(
            `Could not read ${data.key} for ${people.length} people at once, so each reads their own: ${error}`,
          );

          return undefined;
        }
      },
    );

    if (!everybodys) {
      return await data.readForOne();
    }

    return everybodys.has(userId) ? (everybodys.get(userId) as T) : data.nobody;
  }

  /*
   * The pass wrote rows of `userId` that `key` reads - a setting it seeded
   * for them - or may have: what it read of them for everybody is no longer
   * so, and they read their own for `key` from now on, read or not yet.
   * Outside a pass, nothing to forget.
   */
  public static forgetPerson(data: {
    key: string;
    userId: { toString: () => string };
  }): void {
    const pass: Pass | undefined = passes.getStore();
    const userId: string = data.userId.toString().toLowerCase();

    if (!pass || !userId) {
      return;
    }

    const readingTheirOwn: Set<string> =
      pass.readingTheirOwn.get(data.key) || new Set<string>();

    readingTheirOwn.add(userId);
    pass.readingTheirOwn.set(data.key, readingTheirOwn);
  }

  /*
   * Rows read for everybody, as each person's part for forPerson(): the
   * rows naming them (`personOf`), in the order read, by lower-cased id. A
   * row naming nobody is nobody's.
   */
  public static byPerson<TRow>(
    rows: Array<TRow>,
    personOf: (row: TRow) => unknown,
  ): Map<string, Array<TRow>> {
    const rowsOfPeople: Map<string, Array<TRow>> = new Map<
      string,
      Array<TRow>
    >();

    for (const row of rows) {
      const person: unknown = personOf(row);
      const id: string = person ? String(person).toLowerCase() : "";

      if (!id) {
        continue;
      }

      const theirs: Array<TRow> | undefined = rowsOfPeople.get(id);

      if (theirs) {
        theirs.push(row);
      } else {
        rowsOfPeople.set(id, [row]);
      }
    }

    return rowsOfPeople;
  }

  // Whether the caller is inside a pass.
  public static isSharing(): boolean {
    return Boolean(passes.getStore());
  }
}
