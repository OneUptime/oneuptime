/*
 * WHEN SOMETHING FILLS UP, AT ITS RECENT GROWTH (#12799).
 *
 * The one forecast OneUptime makes of whatever fills: how many days until
 * what is used reaches what there is, at the rate it grows.
 *
 *   - A customer's OpenStack cloud, Proxmox storage and Ceph pools grow at
 *     the slope of a straight line through what was used, by least
 *     squares, over the hours or days their pages read
 *     (getLinearGrowthForecast).
 *   - OneUptime's own limits, on OneUptime Health > Capacity, grow at the
 *     median of their changes from one day to the next over the last two
 *     weeks, which one burst of telemetry or one cleanup cannot swing
 *     (getMedianDailyChange). ClickHouse's disks also by what each day of
 *     telemetry takes and how long it stays (ClickhouseGrowth).
 *
 * Past a year out it says it is not growing: nobody plans around a line
 * that far off. Pure, so the server and the pages read the same answer.
 */

export interface GrowthSample {
  // Milliseconds since 1970.
  time: number;
  value: number;
}

export type GrowthForecast =
  // At capacity already.
  | { state: "full" }
  | { state: "days"; days: number }
  // Flat or shrinking, or so slow it would take more than a year.
  | { state: "not-growing" }
  // Too little of it to tell, which is what a new server says.
  | { state: "not-enough-history" };

export const GROWTH_FORECAST_MAXIMUM_DAYS: number = 365;

export const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// The samples that are numbers, oldest first.
export function sortGrowthSamples(
  samples: Array<GrowthSample>,
): Array<GrowthSample> {
  return samples
    .filter((sample: GrowthSample): boolean => {
      return Number.isFinite(sample.time) && Number.isFinite(sample.value);
    })
    .sort((first: GrowthSample, second: GrowthSample): number => {
      return first.time - second.time;
    });
}

/*
 * The slope of the least-squares line through the samples, per
 * millisecond: 0 when they all share one time, null for fewer than two.
 */
export function getLeastSquaresSlope(
  samples: Array<GrowthSample>,
): number | null {
  if (samples.length < 2) {
    return null;
  }

  let timeSum: number = 0;
  let valueSum: number = 0;

  for (const sample of samples) {
    timeSum += sample.time;
    valueSum += sample.value;
  }

  const meanTime: number = timeSum / samples.length;
  const meanValue: number = valueSum / samples.length;
  let covariance: number = 0;
  let variance: number = 0;

  for (const sample of samples) {
    covariance += (sample.time - meanTime) * (sample.value - meanValue);
    variance += (sample.time - meanTime) * (sample.time - meanTime);
  }

  return variance > 0 ? covariance / variance : 0;
}

/*
 * The days from `current` to `capacity` at `perDay`: full once there, not
 * growing when it does not grow or would take longer than `maximumDays`,
 * and not enough history when the rate or the capacity is unknown.
 */
export function getGrowthForecastAtRate(data: {
  current: number;
  capacity: number | null | undefined;
  perDay: number | null;
  maximumDays?: number | undefined;
}): GrowthForecast {
  const capacity: number | null | undefined = data.capacity;

  if (
    capacity === null ||
    capacity === undefined ||
    Number.isNaN(capacity) ||
    capacity <= 0 ||
    !Number.isFinite(data.current)
  ) {
    return { state: "not-enough-history" };
  }

  if (data.current >= capacity) {
    return { state: "full" };
  }

  if (data.perDay === null || !Number.isFinite(data.perDay)) {
    return { state: "not-enough-history" };
  }

  if (data.perDay <= 0) {
    return { state: "not-growing" };
  }

  const days: number = (capacity - data.current) / data.perDay;

  return days > (data.maximumDays ?? GROWTH_FORECAST_MAXIMUM_DAYS)
    ? { state: "not-growing" }
    : { state: "days", days: days };
}

/*
 * A straight line through what was used, against what there is: the
 * OpenStack, Proxmox and Ceph forecasts. It takes `minimumSamples`, over
 * at least `minimumHours`, to say anything.
 */
export function getLinearGrowthForecast(data: {
  samples: Array<GrowthSample>;
  capacity: number | null | undefined;
  minimumSamples?: number | undefined;
  minimumHours?: number | undefined;
  maximumDays?: number | undefined;
}): GrowthForecast {
  const capacity: number | null | undefined = data.capacity;

  if (capacity === null || capacity === undefined || capacity <= 0) {
    return { state: "not-enough-history" };
  }

  const samples: Array<GrowthSample> = sortGrowthSamples(data.samples);
  const newest: GrowthSample | undefined = samples[samples.length - 1];

  if (newest && newest.value >= capacity) {
    return { state: "full" };
  }

  if (
    !newest ||
    samples.length < (data.minimumSamples ?? 3) ||
    newest.time - samples[0]!.time < (data.minimumHours ?? 0) * 60 * 60 * 1000
  ) {
    return { state: "not-enough-history" };
  }

  return getGrowthForecastAtRate({
    current: newest.value,
    capacity: capacity,
    perDay: (getLeastSquaresSlope(samples) ?? 0) * DAY_IN_MS,
    maximumDays: data.maximumDays,
  });
}

/*
 * How much a value changes from one day to the next: each day (UTC) read
 * as its last sample, over the `days` before `now`, and the median of the
 * changes between days that follow one another. Null for fewer than
 * `minimumChanges` of them.
 */
export function getMedianDailyChange(data: {
  samples: Array<GrowthSample>;
  now: number;
  days?: number | undefined;
  minimumChanges?: number | undefined;
}): number | null {
  const from: number = data.now - (data.days ?? 14) * DAY_IN_MS;
  const lastOfDay: Map<number, number> = new Map();

  for (const sample of sortGrowthSamples(data.samples)) {
    if (sample.time < from || sample.time > data.now) {
      continue;
    }

    lastOfDay.set(Math.floor(sample.time / DAY_IN_MS), sample.value);
  }

  const days: Array<number> = Array.from(lastOfDay.keys()).sort(
    (first: number, second: number): number => {
      return first - second;
    },
  );
  const changes: Array<number> = [];

  for (let index: number = 1; index < days.length; index++) {
    const day: number = days[index]!;
    const before: number = days[index - 1]!;

    if (day - before === 1) {
      changes.push(lastOfDay.get(day)! - lastOfDay.get(before)!);
    }
  }

  if (changes.length === 0 || changes.length < (data.minimumChanges ?? 2)) {
    return null;
  }

  changes.sort((first: number, second: number): number => {
    return first - second;
  });

  const middle: number = Math.floor(changes.length / 2);

  return changes.length % 2 === 1
    ? changes[middle]!
    : (changes[middle - 1]! + changes[middle]!) / 2;
}

// When a forecast says it fills: now for full, null when it does not.
export function getGrowthForecastDate(
  forecast: GrowthForecast,
  now: Date,
): Date | null {
  if (forecast.state === "full") {
    return now;
  }

  if (forecast.state === "days") {
    return new Date(now.getTime() + forecast.days * DAY_IN_MS);
  }

  return null;
}
