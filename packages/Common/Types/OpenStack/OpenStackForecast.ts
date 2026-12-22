import {
  GrowthForecast,
  GrowthSample,
  getLinearGrowthForecast,
} from "../Capacity/GrowthForecast";

/*
 * WHEN SOMETHING FILLS UP, AT ITS RECENT GROWTH.
 *
 * One straight line through what was used, against what there is: what the Growth Forecast tile
 * says on a part's page, what the Capacity page lists soonest first, and what Capacity Forecast
 * Under N Days alerts on. Pure, so the server and the pages read the same answer.
 */

export interface OpenStackGrowthSample {
  time: number;
  used: number;
}

/*
 * Full, in so many days, not growing, or not enough history: the forecast OneUptime makes of
 * whatever fills (Capacity/GrowthForecast).
 */
export type OpenStackForecast = GrowthForecast;

const FORECAST_MINIMUM_SAMPLES: number = 3;
const FORECAST_MINIMUM_HOURS: number = 6;

/*
 * A straight line through what was used, against what there is: the same least-squares
 * fit as the Proxmox and Ceph forecasts, and the same forecast as OneUptime's own limits
 * (Capacity/GrowthForecast). Past a year out it says it is not growing, because nobody
 * plans around a line that far off.
 */
export function getOpenStackForecast(data: {
  samples: Array<OpenStackGrowthSample>;
  capacity: number | null | undefined;
  // How much history it takes to say anything: a part's page settles for six hours.
  minimumHours?: number | undefined;
}): OpenStackForecast {
  return getLinearGrowthForecast({
    samples: data.samples.map((sample: OpenStackGrowthSample): GrowthSample => {
      return { time: sample.time, value: sample.used };
    }),
    capacity: data.capacity,
    minimumSamples: FORECAST_MINIMUM_SAMPLES,
    minimumHours: data.minimumHours ?? FORECAST_MINIMUM_HOURS,
  });
}
