import SharedReads from "../../../Server/Utils/SharedReads";

/*
 * WHICH SHAREDREADS PASS A CALL RAN IN, AND WHETHER THAT PASS NAMED ITS
 * PERSON.
 *
 * A notification told to several people runs inside one pass that names
 * them all (SharedReads.newPass), so what each person's notification reads
 * of them is read once for everybody (#12334, #12603). A suite that mocks
 * the calls a loop makes for each person - the seeding of their setting,
 * sendUserNotification - hands see() the person each call is for, from
 * inside the call, and then reads what was seen:
 *
 *   - whether the call ran in a pass at all;
 *   - which pass, numbered from 1 in the order the passes were first seen,
 *     so calls made in one pass share its number;
 *   - whether that pass names the person: a read made through it for
 *     everybody handed them their part;
 *   - and whom each pass named, as its read for everybody asked for them.
 */

export interface CallSeen {
  // What the call was, as the suite called it: "send", "seed".
  what: string;
  // The person it was for, lower-cased.
  userId: string;
  // The pass it ran in, numbered from 1 as first seen; null outside one.
  pass: number | null;
  // Whether that pass names the person.
  isNamed: boolean;
}

const PASS_KEY: string = "PassesSeen:pass";
const NAMED_KEY: string = "PassesSeen:named";

export default class PassesSeen {
  public readonly calls: Array<CallSeen> = [];

  // Whom each pass named, by its number, sorted.
  private readonly named: Map<number, Array<string>> = new Map<
    number,
    Array<string>
  >();

  private passesSeen: number = 0;

  public async see(
    what: string,
    userId: { toString: () => string },
  ): Promise<void> {
    const id: string = userId.toString().toLowerCase();

    if (!SharedReads.isSharing()) {
      this.calls.push({ what: what, userId: id, pass: null, isNamed: false });
      return;
    }

    // The first call in a pass numbers it; every later one is handed it.
    const pass: number = await SharedReads.once<number>(
      PASS_KEY,
      async (): Promise<number> => {
        this.passesSeen++;
        return this.passesSeen;
      },
    );

    const isNamed: boolean = await SharedReads.forPerson<boolean>({
      key: NAMED_KEY,
      userId: id,
      readForPeople: async (
        userIds: Array<string>,
      ): Promise<Map<string, boolean>> => {
        const named: Array<string> = this.named.get(pass) || [];

        for (const person of userIds) {
          named.push(person.toLowerCase());
        }

        this.named.set(pass, named.sort());

        return new Map<string, boolean>(
          userIds.map((person: string): [string, boolean] => {
            return [person.toLowerCase(), true];
          }),
        );
      },
      readForOne: async (): Promise<boolean> => {
        return false;
      },
      nobody: false,
    });

    this.calls.push({ what: what, userId: id, pass: pass, isNamed: isNamed });
  }

  // The passes the calls ran in, each once, in the order first seen.
  public passes(): Array<number | null> {
    return Array.from(
      new Set<number | null>(
        this.calls.map((call: CallSeen): number | null => {
          return call.pass;
        }),
      ),
    );
  }

  // Whom a pass named, lower-cased and sorted: empty for one never read.
  public namedBy(pass: number): Array<string> {
    return this.named.get(pass) || [];
  }

  // The people the calls were for, lower-cased, each once, sorted.
  public people(what?: string | undefined): Array<string> {
    return Array.from(
      new Set<string>(
        this.calls
          .filter((call: CallSeen): boolean => {
            return what === undefined || call.what === what;
          })
          .map((call: CallSeen): string => {
            return call.userId;
          }),
      ),
    ).sort();
  }

  /*
   * Whether every call ran in a pass that named its person, the same pass
   * or not: what loops that each tell their own people together do.
   */
  public isEachNamedByItsPass(): boolean {
    return (
      this.calls.length > 0 &&
      this.calls.every((call: CallSeen): boolean => {
        return call.pass !== null && call.isNamed;
      })
    );
  }

  /*
   * Whether every call ran in the one same pass, and that pass named the
   * person of each: what a loop that tells its people together does.
   */
  public isOnePassNamingEveryone(): boolean {
    return (
      this.calls.length > 0 &&
      this.passes().length === 1 &&
      this.calls.every((call: CallSeen): boolean => {
        return call.pass === 1 && call.isNamed;
      })
    );
  }
}

// The ids of `people` as PassesSeen reports them: lower-cased and sorted.
export function idsAsSeen(
  people: Array<{ toString: () => string }>,
): Array<string> {
  return people
    .map((person: { toString: () => string }): string => {
      return person.toString().toLowerCase();
    })
    .sort();
}
