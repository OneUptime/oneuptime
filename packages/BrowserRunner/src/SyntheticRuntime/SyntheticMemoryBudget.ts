/*
 * HOW MANY SYNTHETIC CHECKS A PROBE RUNS AT ONCE, AND HOW MUCH MEMORY EACH
 * MAY TAKE, FITTED TO THE PROBE'S OWN MEMORY LIMIT (#12132).
 *
 * A synthetic check runs a browser beside the probe's Node.js process, and
 * the watchdog stops it when its processes hold more than
 * PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES (ProcessTreeMemory).
 * Up to PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY of them run at once. At the
 * defaults, 4 checks of up to 1.5 GiB, that is 6 GiB: far more than a probe
 * limited to 768 MiB (docker-compose.low-ram.yml before #12132) or to 1 or
 * 2 GiB (the Helm chart's small and medium profiles) has. There the kernel
 * runs out of the container's memory long before the watchdog stops a
 * check, and kills one of its processes - on Kubernetes the whole
 * container, and with it every monitor of the probe until it restarts.
 *
 * So on a probe with a memory limit, a setting that is not set is fitted to
 * it. The probe keeps PROBE_OWN_MEMORY_BYTES for itself; a check may take
 * what is left, 1.5 GiB at most; and as many run at once as fit that way, 4
 * at most and 1 at least. A setting that is set is kept, with a warning when
 * it does not fit. Without a limit the defaults hold, as they always did.
 */

const MEBIBYTE: number = 1024 * 1024;
const GIBIBYTE: number = 1024 * MEBIBYTE;

// What a probe without a memory limit runs, and the most a fit gives.
export const DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY: number = 4;
export const DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: number =
  1536 * 1024 * 1024;

// A setting below these is read as unset, as the probe always read it.
export const MIN_SYNTHETIC_MONITOR_MAX_CONCURRENCY: number = 1;
export const MIN_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: number =
  64 * 1024 * 1024;

/*
 * What the probe keeps of its memory limit for itself. The Docker Compose
 * guide measured probe-1 at 173 to 196 MiB, at rest and checking 100
 * Website monitors every minute; this leaves room above that.
 */
export const PROBE_OWN_MEMORY_BYTES: number = 384 * 1024 * 1024;

/*
 * What a check holds, measured by proportional set size as the watchdog
 * measures it (Playwright's Chromium 1243 and Firefox 1543, one check at a
 * time): Chromium 594 to 613 MiB for a page with a heading, 765 MiB for
 * one with a form, a canvas and a table of 3,000 rows; Firefox 748 and 905
 * MiB. A check held to less than this fails for want of memory on most
 * sites, so the probe says so.
 */
export const ORDINARY_CHECK_BYTES: number = 1024 * 1024 * 1024;

export const CONCURRENCY_SETTING: string =
  "PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY";
export const PER_CHECK_SETTING: string =
  "PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES";

export interface SyntheticMemoryBudget {
  // How many checks run at once.
  readonly concurrency: number;
  // The most memory one check may hold before the watchdog stops it.
  readonly perCheckBytes: number;
  // The probe's memory limit, or null when it has none.
  readonly memoryLimitBytes: number | null;
  /*
   * What the probe says about these at startup, or null when there is
   * nothing to say: how it fitted them, or why they may not hold.
   */
  readonly note: string | null;
  readonly noteIsWarning: boolean;
}

export default class SyntheticMemoryBudgetFitter {
  /**
   * A setting as the probe reads it: a whole number of at least `minimum`,
   * or null when it is unset, empty, not a number or below the minimum -
   * every value NumberUtil.parseNumberWithDefault replaces with its default.
   */
  public static readSetting(
    value: string | undefined,
    minimum: number,
  ): number | null {
    if (value === undefined || value === null || value === "") {
      return null;
    }

    const parsed: number = Number.parseInt(value, 10);

    if (!Number.isFinite(parsed) || parsed < minimum) {
      return null;
    }

    return parsed;
  }

  public static fit(data: {
    // The probe's memory limit in bytes, or null when it has none.
    memoryLimitBytes: number | null;
    // PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY, as the environment has it.
    concurrency: string | undefined;
    // PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES, likewise.
    perCheckBytes: string | undefined;
  }): SyntheticMemoryBudget {
    const setConcurrency: number | null = this.readSetting(
      data.concurrency,
      MIN_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
    );
    const setPerCheckBytes: number | null = this.readSetting(
      data.perCheckBytes,
      MIN_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
    );
    const limit: number | null = data.memoryLimitBytes;

    if (limit === null) {
      return {
        concurrency:
          setConcurrency ?? DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
        perCheckBytes:
          setPerCheckBytes ??
          DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
        memoryLimitBytes: null,
        note: null,
        noteIsWarning: false,
      };
    }

    const room: number = Math.max(limit - PROBE_OWN_MEMORY_BYTES, 0);

    /*
     * Each check gets an equal share of the room: all of it when it runs
     * alone, a share of it when the number at once is set. Whole MiB, so
     * the log reads cleanly.
     */
    const perCheckBytes: number =
      setPerCheckBytes ??
      Math.min(
        Math.max(
          Math.floor(room / (setConcurrency ?? 1) / MEBIBYTE) * MEBIBYTE,
          MIN_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
        ),
        DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
      );
    const concurrency: number =
      setConcurrency ??
      Math.min(
        Math.max(
          Math.floor(room / perCheckBytes),
          MIN_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
        ),
        DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
      );

    const budget: Omit<SyntheticMemoryBudget, "note" | "noteIsWarning"> = {
      concurrency,
      perCheckBytes,
      memoryLimitBytes: limit,
    };
    const setSettings: Array<string> = [];

    if (setConcurrency !== null) {
      setSettings.push(CONCURRENCY_SETTING);
    }

    if (setPerCheckBytes !== null) {
      setSettings.push(PER_CHECK_SETTING);
    }

    const together: number = concurrency * perCheckBytes;

    if (setSettings.length > 0 && together > room) {
      return {
        ...budget,
        note: `Synthetic monitors: ${
          concurrency === 1
            ? `a check may take up to ${this.format(perCheckBytes)}, more than the ${this.format(room)} this probe's memory limit of ${this.format(limit)} leaves it`
            : `${this.checksAtOnce(concurrency)} of up to ${this.format(perCheckBytes)} each come to ${this.format(together)}, more than the ${this.format(room)} this probe's memory limit of ${this.format(limit)} leaves them`
        } after the ${this.format(PROBE_OWN_MEMORY_BYTES)} the probe keeps for itself. When ${concurrency === 1 ? "it takes" : "they take"} that much, the kernel stops one of the probe's processes, or all of them, instead of the probe stopping a check. Empty ${setSettings.join(" and ")} to have the probe fit ${setSettings.length === 1 ? "it" : "them"} to its memory limit, or give the probe more memory.`,
        noteIsWarning: true,
      };
    }

    if (setPerCheckBytes === null && perCheckBytes < ORDINARY_CHECK_BYTES) {
      return {
        ...budget,
        note: `Synthetic monitors: a check is held to ${this.format(perCheckBytes)} to fit ${this.checksAtOnce(concurrency)} in this probe's memory limit of ${this.format(limit)}, and a browser usually takes 600 to 900 MiB, so most checks will stop at that limit and fail. Give the probe at least ${this.format(this.memoryForChecks(concurrency))} of memory${setConcurrency !== null && concurrency > 1 ? `, or lower ${CONCURRENCY_SETTING}` : ""}.`,
        noteIsWarning: true,
      };
    }

    if (setSettings.length > 0) {
      return { ...budget, note: null, noteIsWarning: false };
    }

    return {
      ...budget,
      note: `Synthetic monitors: ${this.checksAtOnce(concurrency)}, each held to ${this.format(perCheckBytes)}, to fit this probe's memory limit of ${this.format(limit)} with ${this.format(PROBE_OWN_MEMORY_BYTES)} for the probe itself.${concurrency < DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY ? " Give the probe more memory to run more at once." : ""}`,
      noteIsWarning: false,
    };
  }

  /*
   * The least memory a probe needs to run this many checks at once at the
   * default ceiling, rounded up to whole GiB: 2 GiB for one.
   */
  public static memoryForChecks(concurrency: number): number {
    return (
      Math.ceil(
        (PROBE_OWN_MEMORY_BYTES +
          concurrency * DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES) /
          GIBIBYTE,
      ) * GIBIBYTE
    );
  }

  /*
   * What the probe says to do when its synthetic lane is full (#12515).
   * Under a memory limit, more checks at once would each have less memory,
   * and most would fail at it: the probe needs more memory, or more
   * replicas. Without a limit it can also run more at once, and keep more
   * waiting.
   */
  public static laneFullAdvice(memoryLimitBytes: number | null): string {
    if (memoryLimitBytes !== null) {
      return `Give the probe more memory than its limit of ${this.format(memoryLimitBytes)}, or scale probe replicas: under a memory limit, more checks at once would each have less memory.`;
    }

    return `Scale probe replicas or raise ${CONCURRENCY_SETTING} / PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE.`;
  }

  // "1.5 GiB", "2 GiB", "384 MiB".
  public static format(bytes: number): string {
    if (bytes >= GIBIBYTE) {
      return `${Math.round((bytes / GIBIBYTE) * 10) / 10} GiB`;
    }

    return `${Math.round(bytes / MEBIBYTE)} MiB`;
  }

  private static checksAtOnce(concurrency: number): string {
    return concurrency === 1
      ? "1 check at a time"
      : `${concurrency} checks at a time`;
  }
}
