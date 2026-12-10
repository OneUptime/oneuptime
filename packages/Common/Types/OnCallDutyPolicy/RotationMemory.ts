import StartAndEndTime from "../Time/StartAndEndTime";
import OldestKeyMap from "../../Utils/OldestKeyMap";
import moment from "moment-timezone";

/*
 * WHERE A LAYER'S ROTATION HAS GOT TO, AND WHAT ITS RESTRICTION TIMES LEAVE
 * OF A TURN, REMEMBERED (#13532).
 *
 * Whose turn it is in a layer with restriction times is only known by
 * walking the rotation from the layer's start, one turn at a time: a turn
 * its restriction times leave no time in does not pass to the next person
 * (#2413). That walk made the cost of every expansion grow with the layer's
 * age, and the shift reminders' sweep did it for every schedule every five
 * minutes, holding the event loop for seconds on a handful of schedules.
 *
 * Two memories make an expansion cost the window it is asked for:
 *
 *   - checkpoints: the walk's state at a turn it reached - the turn's start
 *     and hand-off, whose turn it is, and how many turns were walked to get
 *     there. The walk depends on nothing but the layer, so a later walk of
 *     the same layer goes on from the latest state it would have passed
 *     through itself, and ends exactly where a walk from the layer's start
 *     ends: the same person, the same turn, and the same iteration cap, as
 *     the count of turns walked is remembered with the state.
 *   - cuts: what the restriction times leave of one turn, by the turn's
 *     exact start and end. Two sweeps five minutes apart expand the same
 *     turns but for the first and the last.
 *
 * Both are found by everything the engine reads to make them (LayerUtil
 * builds the keys): the layer's start, hand-off, rotation and number of
 * people, its restriction times as they are written, the schedule's time
 * zone, and the clock the process reckons by (getClockKey) - so a layer
 * edited, or a process whose zone changes, finds nothing of before. Both
 * are bounded, and live as long as the process does: a new version of the
 * engine starts with nothing remembered.
 *
 * Read by the server and the Dashboard, so it imports nothing that needs
 * either.
 */

/*
 * The bounds. A sweep visits its schedules in the same order every time, so
 * a memory smaller than what one sweep needs would forget each thing just
 * before it is asked for again: they are set for thousands of restricted
 * layers. Full, the memory holds about 19 MB (measured on Node 26, with
 * office hours' five windows as the restriction times: those about 4 MB,
 * the walks 6 MB, the cuts 9 MB); one customer's seven schedules (#13532)
 * need 2 restriction times, 9 walks and 36 cuts.
 */

// How many layers' walks are remembered, least recently used forgotten first.
export const MAX_REMEMBERED_ROTATIONS: number = 4096;

// How many states of one layer's walk are remembered.
export const MAX_CHECKPOINTS_PER_ROTATION: number = 8;

// How many turns' cuts are remembered, least recently used forgotten first.
export const MAX_REMEMBERED_CUTS: number = 32768;

/*
 * How many sets of restriction times (in a zone, on a clock) are told apart:
 * the walks and cuts of one that is forgotten are found by nobody again.
 */
export const MAX_REMEMBERED_RESTRICTIONS: number = 4096;

// A long walk leaves a checkpoint behind every this many turns, too.
export const CHECKPOINT_EVERY_TURNS: number = 512;

// How deep a value written into a key may be; deeper is no key at all.
const MAX_KEY_DEPTH: number = 12;

/*
 * The state of a layer's walk before its turn number `iterations` (counted
 * from 0 at the layer's start): what the walk in
 * LayerUtil.getCurrentUserIndexBasedOnHandoffTime holds at the top of its
 * loop. Instants are epoch milliseconds.
 */
export interface RotationCheckpoint {
  // How many turns the walk had taken from the layer's start.
  iterations: number;
  // The start of the next turn, and its hand-off.
  simulatedTime: number;
  simulatedHandOff: number;
  // Whose turn it is: the index into the layer's people.
  currentUserIndex: number;
  /*
   * The latest start and the latest hand-off of the turns walked before
   * this state. A walk to a moment passes through this state exactly when
   * every turn before it starts before the moment and hands off at or
   * before it, which these two decide (LayerUtil reads them).
   */
  latestPassedStart: number;
  latestPassedHandOff: number;
}

interface RememberedCheckpoint extends RotationCheckpoint {
  // When it was last remembered or used, on RotationMemory's own count.
  usedAt: number;
}

// The value of `key`, moved to the most recently used end of `map`.
function readAndKeep<K, V>(map: OldestKeyMap<K, V>, key: K): V | undefined {
  const value: V | undefined = map.get(key);

  if (value !== undefined) {
    map.delete(key);
    map.set(key, value);
  }

  return value;
}

// Sets `key`, forgetting the least recently used entries beyond `max`.
function keepAtMost<K, V>(
  map: OldestKeyMap<K, V>,
  key: K,
  value: V,
  max: number,
): void {
  map.delete(key);
  map.set(key, value);

  while (map.size > max) {
    const oldest: K | undefined = map.oldestKey();

    if (oldest === undefined) {
      return;
    }

    map.delete(oldest);
  }
}

export default class RotationMemory {
  private static enabled: boolean = true;

  // Restriction times in a zone on a clock (their key) -> a number of their own.
  private static restrictionIds: OldestKeyMap<string, number> =
    new OldestKeyMap<string, number>();

  /*
   * Never handed out twice: a number whose restriction times were forgotten
   * is never another's, so what was remembered under it is found by nobody.
   */
  private static nextRestrictionId: number = 1;

  private static checkpoints: OldestKeyMap<
    string,
    Array<RememberedCheckpoint>
  > = new OldestKeyMap<string, Array<RememberedCheckpoint>>();

  // "<restriction id>|<start>|<end>" -> the cut, as [start, end, start, end, ...].
  private static cuts: OldestKeyMap<string, ReadonlyArray<number>> =
    new OldestKeyMap<string, ReadonlyArray<number>>();

  private static uses: number = 0;

  // Whether the engine remembers and takes its shortcuts: on unless a test turns it off.
  public static isEnabled(): boolean {
    return RotationMemory.enabled;
  }

  /*
   * Off, the engine walks every rotation from the layer's start and works out
   * every turn, as it did before #13532 - what the tests compare the memory
   * with - and neither reads nor adds to what is remembered. Turned on again,
   * it finds what it remembered before: all of it still holds, as what is
   * remembered depends on nothing but its key.
   */
  public static setEnabled(enabled: boolean): void {
    RotationMemory.enabled = enabled;
  }

  public static clear(): void {
    RotationMemory.restrictionIds.clear();
    RotationMemory.checkpoints.clear();
    RotationMemory.cuts.clear();
  }

  // How much is remembered, for tests and for a look at a running process.
  public static getSizes(): {
    rotations: number;
    checkpoints: number;
    cuts: number;
    restrictions: number;
  } {
    let checkpoints: number = 0;

    for (const list of RotationMemory.checkpoints.values()) {
      checkpoints += list.length;
    }

    return {
      rotations: RotationMemory.checkpoints.size,
      checkpoints: checkpoints,
      cuts: RotationMemory.cuts.size,
      restrictions: RotationMemory.restrictionIds.size,
    };
  }

  /*
   * THE CLOCK THE PROCESS RECKONS BY, AS A KEY.
   *
   * The engine reckons some steps on the process's own clock (a whole number
   * of days between two instants, a step of seconds) and some through
   * moment's settings (the first day of a week): the process's zone, which
   * Node reads again whenever TZ is set and a browser whenever its machine's
   * zone changes; moment's default zone, which tests set; and moment's
   * locale. Null when the zone cannot be read: nothing is remembered then.
   */
  public static getClockKey(): string | null {
    let zone: string | undefined;

    try {
      zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    } catch {
      return null;
    }

    if (typeof zone !== "string" || !zone) {
      return null;
    }

    const momentDefaultZone: unknown = (
      moment as unknown as { defaultZone?: { name?: unknown } | null }
    ).defaultZone;

    const defaultZoneName: string =
      momentDefaultZone && typeof momentDefaultZone === "object"
        ? String((momentDefaultZone as { name?: unknown }).name)
        : "";

    const localeData: moment.Locale = moment.localeData();

    return [
      zone,
      defaultZoneName,
      moment.locale(),
      String(localeData.firstDayOfWeek()),
      String(localeData.firstDayOfYear()),
      // The zones' rules moment reckons by, should other rules be loaded.
      String(moment.tz.dataVersion),
    ].join("/");
  }

  /*
   * A VALUE AS A KEY: two values get the same key only when they are the
   * same data - the same dates to the millisecond, the same text, the same
   * shape. Null for anything that is not plain data (an instance of a class
   * other than Date, a function, a value nested too deep): such a value is
   * never remembered, rather than guessed at.
   */
  public static keyOf(value: unknown, depth: number = 0): string | null {
    if (depth > MAX_KEY_DEPTH) {
      return null;
    }

    if (value === undefined) {
      return "u";
    }

    if (value === null) {
      return "n";
    }

    if (value instanceof Date) {
      return `d${value.getTime()}`;
    }

    switch (typeof value) {
      case "string":
        return `s${JSON.stringify(value)}`;
      case "number":
        return `#${Object.is(value, -0) ? "-0" : String(value)}`;
      case "boolean":
        return value ? "t" : "f";
      case "object":
        break;
      default:
        return null;
    }

    if (Array.isArray(value)) {
      const items: Array<string> = [];

      for (let index: number = 0; index < value.length; index++) {
        if (!(index in value)) {
          // A hole reads as undefined, but is kept apart from one.
          items.push("_");
          continue;
        }

        const item: string | null = RotationMemory.keyOf(
          value[index],
          depth + 1,
        );

        if (item === null) {
          return null;
        }

        items.push(item);
      }

      return `[${items.join(",")}]`;
    }

    const prototype: unknown = Object.getPrototypeOf(value);

    if (prototype !== Object.prototype && prototype !== null) {
      return null;
    }

    const entries: Array<string> = [];

    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      const item: string | null = RotationMemory.keyOf(
        (value as Record<string, unknown>)[key],
        depth + 1,
      );

      if (item === null) {
        return null;
      }

      entries.push(`${JSON.stringify(key)}:${item}`);
    }

    return `{${entries.join(",")}}`;
  }

  /*
   * The number restriction times are known by in the other keys: one for
   * each key (keyOf of the restriction times, their zone and the clock).
   */
  public static getRestrictionId(restrictionKey: string): number {
    const known: number | undefined = readAndKeep(
      RotationMemory.restrictionIds,
      restrictionKey,
    );

    if (known !== undefined) {
      return known;
    }

    const id: number = RotationMemory.nextRestrictionId++;

    keepAtMost(
      RotationMemory.restrictionIds,
      restrictionKey,
      id,
      MAX_REMEMBERED_RESTRICTIONS,
    );

    return id;
  }

  /*
   * The state with the most turns walked of the layer's walk `rotationKey`
   * that `isReached` says a walk passes through, or null. The states a walk
   * passes through are those up to some turn, so the first found from the
   * latest down is the latest it passes through.
   */
  public static findCheckpoint(
    rotationKey: string,
    isReached: (checkpoint: RotationCheckpoint) => boolean,
  ): RotationCheckpoint | null {
    const list: Array<RememberedCheckpoint> | undefined = readAndKeep(
      RotationMemory.checkpoints,
      rotationKey,
    );

    if (!list) {
      return null;
    }

    // Sorted by iterations, ascending.
    for (let index: number = list.length - 1; index >= 0; index--) {
      const checkpoint: RememberedCheckpoint = list[index]!;

      if (isReached(checkpoint)) {
        checkpoint.usedAt = ++RotationMemory.uses;

        return {
          iterations: checkpoint.iterations,
          simulatedTime: checkpoint.simulatedTime,
          simulatedHandOff: checkpoint.simulatedHandOff,
          currentUserIndex: checkpoint.currentUserIndex,
          latestPassedStart: checkpoint.latestPassedStart,
          latestPassedHandOff: checkpoint.latestPassedHandOff,
        };
      }
    }

    return null;
  }

  /*
   * Remembers a state of the walk `rotationKey`. A state holding anything
   * but whole, finite numbers (a walk that met an invalid date) is not
   * remembered: whether a walk passes through it could not be told.
   */
  public static rememberCheckpoint(
    rotationKey: string,
    checkpoint: RotationCheckpoint,
  ): void {
    if (
      !Number.isSafeInteger(checkpoint.iterations) ||
      checkpoint.iterations < 1 ||
      !Number.isSafeInteger(checkpoint.currentUserIndex) ||
      !Number.isFinite(checkpoint.simulatedTime) ||
      !Number.isFinite(checkpoint.simulatedHandOff) ||
      !Number.isFinite(checkpoint.latestPassedStart) ||
      !Number.isFinite(checkpoint.latestPassedHandOff)
    ) {
      return;
    }

    const list: Array<RememberedCheckpoint> =
      readAndKeep(RotationMemory.checkpoints, rotationKey) || [];

    const usedAt: number = ++RotationMemory.uses;

    const same: RememberedCheckpoint | undefined = list.find(
      (known: RememberedCheckpoint): boolean => {
        return known.iterations === checkpoint.iterations;
      },
    );

    if (same) {
      // The walk is the same every time: the same turn is the same state.
      same.usedAt = usedAt;
    } else {
      list.push({
        iterations: checkpoint.iterations,
        simulatedTime: checkpoint.simulatedTime,
        simulatedHandOff: checkpoint.simulatedHandOff,
        currentUserIndex: checkpoint.currentUserIndex,
        latestPassedStart: checkpoint.latestPassedStart,
        latestPassedHandOff: checkpoint.latestPassedHandOff,
        usedAt: usedAt,
      });

      list.sort((a: RememberedCheckpoint, b: RememberedCheckpoint): number => {
        return a.iterations - b.iterations;
      });

      while (list.length > MAX_CHECKPOINTS_PER_ROTATION) {
        let leastRecent: number = 0;

        for (let index: number = 1; index < list.length; index++) {
          if (list[index]!.usedAt < list[leastRecent]!.usedAt) {
            leastRecent = index;
          }
        }

        list.splice(leastRecent, 1);
      }
    }

    keepAtMost(
      RotationMemory.checkpoints,
      rotationKey,
      list,
      MAX_REMEMBERED_ROTATIONS,
    );
  }

  /*
   * What the restriction times `restrictionId` leave of the turn [start,
   * end) (epoch milliseconds), as new objects of their own, or null when it
   * is not remembered.
   */
  public static getCut(
    restrictionId: number,
    start: number,
    end: number,
  ): Array<StartAndEndTime> | null {
    if (!Number.isFinite(start) || !Number.isFinite(end)) {
      return null;
    }

    const cut: ReadonlyArray<number> | undefined = readAndKeep(
      RotationMemory.cuts,
      `${restrictionId}|${start}|${end}`,
    );

    if (!cut) {
      return null;
    }

    const times: Array<StartAndEndTime> = [];

    for (let index: number = 0; index + 1 < cut.length; index += 2) {
      times.push({
        startTime: new Date(cut[index]!),
        endTime: new Date(cut[index + 1]!),
      });
    }

    return times;
  }

  /*
   * Remembers a cut. One of a turn that is no instants, or that holds
   * anything but dates, is not remembered: what is handed back must be what
   * was cut, exactly.
   */
  public static rememberCut(
    restrictionId: number,
    start: number,
    end: number,
    times: Array<StartAndEndTime>,
  ): void {
    if (!Number.isFinite(start) || !Number.isFinite(end)) {
      return;
    }

    const cut: Array<number> = [];

    for (const time of times) {
      if (
        !(time.startTime instanceof Date) ||
        !(time.endTime instanceof Date)
      ) {
        return;
      }

      cut.push(time.startTime.getTime(), time.endTime.getTime());
    }

    keepAtMost(
      RotationMemory.cuts,
      `${restrictionId}|${start}|${end}`,
      cut,
      MAX_REMEMBERED_CUTS,
    );
  }
}
