/*
 * HTTP STATUS CODES AS RANGES, BOTH ENDS INCLUDED: [[401, 401]], [[400, 499]].
 *
 * How a step tells a probe the error statuses its criteria take as healthy
 * (MonitorStep.healthyErrorStatusCodes, #12305): "anything below 500 is up"
 * is a hundred codes, and one range.
 */
export type StatusCodeRange = [number, number];

export default class StatusCodeRanges {
  // The codes, as the fewest ranges that hold exactly them.
  public static fromCodes(
    codes: ReadonlyArray<number>,
  ): Array<StatusCodeRange> {
    const sorted: Array<number> = Array.from(
      new Set(
        codes.filter((code: number): boolean => {
          return Number.isInteger(code);
        }),
      ),
    ).sort((a: number, b: number): number => {
      return a - b;
    });

    const ranges: Array<StatusCodeRange> = [];

    for (const code of sorted) {
      const last: StatusCodeRange | undefined = ranges[ranges.length - 1];

      if (last && code === last[1] + 1) {
        last[1] = code;
      } else {
        ranges.push([code, code]);
      }
    }

    return ranges;
  }

  public static includes(
    ranges: ReadonlyArray<StatusCodeRange> | undefined | null,
    code: number | undefined | null,
  ): boolean {
    if (!ranges || typeof code !== "number") {
      return false;
    }

    return ranges.some((range: StatusCodeRange): boolean => {
      return code >= range[0] && code <= range[1];
    });
  }

  /*
   * Ranges read from JSON: each a pair of whole numbers, the first no
   * greater than the second. Anything else is not ranges - undefined - and
   * one pair that is not a range makes none of them read: a probe handed
   * them then retries as it would without them.
   */
  public static read(value: unknown): Array<StatusCodeRange> | undefined {
    if (!Array.isArray(value)) {
      return undefined;
    }

    const ranges: Array<StatusCodeRange> = [];

    for (const range of value) {
      if (
        !Array.isArray(range) ||
        range.length !== 2 ||
        !Number.isInteger(range[0]) ||
        !Number.isInteger(range[1]) ||
        (range[0] as number) > (range[1] as number)
      ) {
        return undefined;
      }

      ranges.push([range[0] as number, range[1] as number]);
    }

    return ranges;
  }
}
