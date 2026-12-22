import { JSONObject } from "../JSON";

/*
 * HOW MANY NETWORK DEVICES A BEHIND PROBE NEEDS TO POLL AT ONCE (OneUptime
 * issue #11880).
 *
 * A probe behind on its network devices was told to raise
 * PROBE_NETWORK_DEVICE_POLL_CONCURRENCY, never to what. Five copies of one
 * probe polled 25 devices at once each, and their 5-minute devices waited 26
 * minutes past their poll time: the copies needed six times as many at once,
 * and doubling the setting would have left every device late. Asked how to
 * tell, the customer had only the word Behind.
 *
 * OneUptime knows three things about a behind probe:
 *   - how many polls its devices ask for a minute: a device polled every 5
 *     minutes asks for a fifth of a poll a minute
 *     (NetworkDeviceService.getDevicePollDemand);
 *   - how many devices it polled a minute while behind: the devices it
 *     claimed, counted a minute at a time in Valkey (ProbeDevicePollRate) -
 *     a behind probe polls all it may at once, so what it claims is what it
 *     can poll;
 *   - how many each copy may poll at once: every copy says so on /alive
 *     (ProbeReplicaDiagnostics), from 18.3.0.
 *
 * A probe polls in proportion to how many it may poll at once, so to keep up
 * its copies need (due / polled) times as many in all, and a quarter more,
 * for the devices that come due together and the copy that restarts. That
 * total is shared out among the copies it runs, rounded up to a multiple of
 * 5. More than MAX_POLLS_AT_ONCE_PER_COPY on one copy is more copies instead:
 * every poll pings its device, and walks it over SNMP when it has
 * credentials, and one pod's CPU goes only so far, even with the polls that
 * start together sharing one fping (#12650).
 *
 * It says nothing (Unknown) when it cannot tell: fewer than
 * MIN_MINUTES_COUNTED whole minutes counted since the probe fell behind,
 * fewer than one poll a minute either way, a probe whose copies do not poll
 * all they may at once (something else holds it back, and more at once would
 * not help), or a gap too wide to be a probe that is merely small. A probe
 * whose copies do not say how many they may poll at once (before 18.3.0) is
 * told how far it falls short, not what to set.
 */

// The probe's setting for how many devices each copy may poll at once.
export const PROBE_DEVICE_POLL_CONCURRENCY_SETTING: string =
  "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY";

// A quarter more than the sum: devices come due together, copies restart.
export const DEVICE_POLL_CAPACITY_HEADROOM: number = 1.25;

// Beyond this on one copy, more copies: one pod's CPU goes only so far.
export const MAX_POLLS_AT_ONCE_PER_COPY: number = 250;

// What to set is rounded up to a multiple of this.
export const POLLS_AT_ONCE_STEP: number = 5;

// The whole minutes counted, since the probe fell behind, at most and least.
export const MINUTES_COUNTED: number = 10;
export const MIN_MINUTES_COUNTED: number = 3;

/*
 * Devices asking for a hundred times what the probe polls is not a probe
 * that is merely small: one stuck, or OneUptime not handing it work.
 */
export const MAX_SHORTFALL: number = 100;

export enum ProbeDevicePollCapacityVerdict {
  // Not known well enough to say.
  Unknown = "Unknown",
  // It polls its devices faster than they ask: it is catching up.
  CatchingUp = "CatchingUp",
  // It polls them slower than they ask: it needs to poll more at once.
  NeedsMore = "NeedsMore",
}

export interface ProbeDevicePollCapacity {
  verdict: ProbeDevicePollCapacityVerdict;
  // The devices the probe polls.
  deviceCount: number;
  // The polls its devices ask for a minute, each polled on time.
  pollsDuePerMinute: number;
  // The devices it polled a minute while behind.
  pollsPerMinute: number;
  /*
   * What to set: on how many copies, and how many devices each may poll at
   * once. Null when the copies did not say how many they may poll at once.
   */
  suggestedCopies: number | null;
  suggestedPollsAtOnceEach: number | null;
}

// One copy of the probe, as it said on /alive.
export interface ProbeDevicePollCopy {
  // How many devices it may poll at once.
  pollsAtOnce: number;
  // Whether it polls all it may and more devices wait.
  isSaturated: boolean;
}

export interface ProbeDevicePollCapacityInput {
  deviceCount: number;
  pollsDuePerMinute: number;
  // Null when fewer than MIN_MINUTES_COUNTED whole minutes were counted.
  pollsPerMinute: number | null;
  // Its copies that said how many they may poll at once; none before 18.3.0.
  copies: Array<ProbeDevicePollCopy>;
}

export const UNKNOWN_DEVICE_POLL_CAPACITY: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.Unknown,
  deviceCount: 0,
  pollsDuePerMinute: 0,
  pollsPerMinute: 0,
  suggestedCopies: null,
  suggestedPollsAtOnceEach: null,
};

function isPositiveFinite(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

function roundUpToStep(value: number): number {
  return Math.ceil(value / POLLS_AT_ONCE_STEP) * POLLS_AT_ONCE_STEP;
}

export default class ProbeDevicePollCapacityUtil {
  public static assess(
    input: ProbeDevicePollCapacityInput,
  ): ProbeDevicePollCapacity {
    const pollsDuePerMinute: number = input.pollsDuePerMinute;
    const pollsPerMinute: number | null = input.pollsPerMinute;

    if (
      !isPositiveFinite(pollsPerMinute) ||
      !isPositiveFinite(pollsDuePerMinute) ||
      pollsPerMinute < 1 ||
      pollsDuePerMinute < 1 ||
      pollsDuePerMinute / pollsPerMinute > MAX_SHORTFALL
    ) {
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }

    const copies: Array<ProbeDevicePollCopy> = input.copies.filter(
      (copy: ProbeDevicePollCopy): boolean => {
        return isPositiveFinite(copy.pollsAtOnce);
      },
    );

    /*
     * Copies that said how many they may poll at once, and none of them
     * polls all it may: something other than how many at once holds the
     * probe back, and more at once would not help.
     */
    if (
      copies.length > 0 &&
      !copies.some((copy: ProbeDevicePollCopy): boolean => {
        return copy.isSaturated;
      })
    ) {
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }

    const known: ProbeDevicePollCapacity = {
      verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
      deviceCount: Math.max(0, Math.floor(input.deviceCount || 0)),
      pollsDuePerMinute: pollsDuePerMinute,
      pollsPerMinute: pollsPerMinute,
      suggestedCopies: null,
      suggestedPollsAtOnceEach: null,
    };

    if (pollsPerMinute >= pollsDuePerMinute) {
      return { ...known, verdict: ProbeDevicePollCapacityVerdict.CatchingUp };
    }

    if (copies.length === 0) {
      return known;
    }

    const pollsAtOnce: number = copies.reduce(
      (total: number, copy: ProbeDevicePollCopy): number => {
        return total + copy.pollsAtOnce;
      },
      0,
    );

    const pollsAtOnceNeeded: number = Math.ceil(
      (pollsAtOnce * pollsDuePerMinute * DEVICE_POLL_CAPACITY_HEADROOM) /
        pollsPerMinute,
    );

    const suggestedCopies: number = Math.max(
      copies.length,
      Math.ceil(pollsAtOnceNeeded / MAX_POLLS_AT_ONCE_PER_COPY),
    );

    return {
      ...known,
      suggestedCopies: suggestedCopies,
      suggestedPollsAtOnceEach: Math.min(
        MAX_POLLS_AT_ONCE_PER_COPY,
        roundUpToStep(pollsAtOnceNeeded / suggestedCopies),
      ),
    };
  }

  /*
   * A figure said with "about": whole below a hundred, two significant
   * digits above - 1,317 devices a minute is about 1,300.
   */
  public static roughly(value: number): number {
    if (!Number.isFinite(value) || value <= 0) {
      return 0;
    }

    if (value < 100) {
      return Math.max(1, Math.round(value));
    }

    const scale: number = Math.pow(10, Math.floor(Math.log10(value)) - 1);

    return Math.round(value / scale) * scale;
  }

  /*
   * What a notice says of it, in English, as the probe's page says it:
   * nothing when it is not known.
   */
  public static describe(capacity: ProbeDevicePollCapacity): string {
    if (capacity.verdict === ProbeDevicePollCapacityVerdict.Unknown) {
      return "";
    }

    const polls: number = ProbeDevicePollCapacityUtil.roughly(
      capacity.pollsPerMinute,
    );
    const due: string = ProbeDevicePollCapacityUtil.roughly(
      capacity.pollsDuePerMinute,
    ).toLocaleString("en-US");
    const devices: string = `${polls.toLocaleString("en-US")} ${polls === 1 ? "device" : "devices"}`;

    if (capacity.verdict === ProbeDevicePollCapacityVerdict.CatchingUp) {
      return `It polls about ${devices} a minute, more than the ${due} it needs to poll each as often as set, so it is catching up.`;
    }

    const facts: string = `It polls about ${devices} a minute; to poll each as often as set, it needs to poll about ${due}.`;

    if (
      capacity.suggestedCopies === null ||
      capacity.suggestedPollsAtOnceEach === null
    ) {
      return facts;
    }

    const setting: string = PROBE_DEVICE_POLL_CONCURRENCY_SETTING;
    const value: number = capacity.suggestedPollsAtOnceEach;

    return capacity.suggestedCopies === 1
      ? `${facts} To keep up, set ${setting} to ${value} on the probe and restart it.`
      : `${facts} To keep up, run ${capacity.suggestedCopies} copies of the probe with ${setting} set to ${value} on each.`;
  }

  public static toJSON(capacity: ProbeDevicePollCapacity): JSONObject {
    return {
      verdict: capacity.verdict,
      deviceCount: capacity.deviceCount,
      pollsDuePerMinute: capacity.pollsDuePerMinute,
      pollsPerMinute: capacity.pollsPerMinute,
      suggestedCopies: capacity.suggestedCopies,
      suggestedPollsAtOnceEach: capacity.suggestedPollsAtOnceEach,
    };
  }

  // What the server sent, or Unknown for anything it would not have.
  public static fromJSON(json: unknown): ProbeDevicePollCapacity {
    if (!json || typeof json !== "object" || Array.isArray(json)) {
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }

    const value: JSONObject = json as JSONObject;
    const verdict: unknown = value["verdict"];

    if (
      verdict !== ProbeDevicePollCapacityVerdict.CatchingUp &&
      verdict !== ProbeDevicePollCapacityVerdict.NeedsMore
    ) {
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }

    const pollsDuePerMinute: unknown = value["pollsDuePerMinute"];
    const pollsPerMinute: unknown = value["pollsPerMinute"];

    if (
      !isPositiveFinite(pollsDuePerMinute) ||
      !isPositiveFinite(pollsPerMinute)
    ) {
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }

    const suggestedCopies: unknown = value["suggestedCopies"];
    const suggestedPollsAtOnceEach: unknown = value["suggestedPollsAtOnceEach"];
    const hasSuggestion: boolean =
      verdict === ProbeDevicePollCapacityVerdict.NeedsMore &&
      isPositiveFinite(suggestedCopies) &&
      Number.isInteger(suggestedCopies) &&
      isPositiveFinite(suggestedPollsAtOnceEach) &&
      Number.isInteger(suggestedPollsAtOnceEach);

    const deviceCount: unknown = value["deviceCount"];

    return {
      verdict: verdict as ProbeDevicePollCapacityVerdict,
      deviceCount:
        typeof deviceCount === "number" && Number.isFinite(deviceCount)
          ? Math.max(0, Math.floor(deviceCount))
          : 0,
      pollsDuePerMinute: pollsDuePerMinute,
      pollsPerMinute: pollsPerMinute,
      suggestedCopies: hasSuggestion ? (suggestedCopies as number) : null,
      suggestedPollsAtOnceEach: hasSuggestion
        ? (suggestedPollsAtOnceEach as number)
        : null,
    };
  }
}
