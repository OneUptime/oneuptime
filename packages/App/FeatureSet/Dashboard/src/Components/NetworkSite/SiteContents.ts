import {
  DeviceHealthCounts,
  deviceAttentionCount,
} from "Common/Utils/NetworkDevice/DeviceHealthStateUtil";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT A SITE'S STATUS IS MADE OF, IN WORDS (#22009): the network devices
 * and the monitors at the site and at every site below it, as the server
 * counts them - "2 devices", "1 offline of 4 monitors". Said on the site
 * cards and on the map's hover card, so a red site says what is wrong with
 * it without being opened first.
 *
 * A monitor that stands for a device counted beside it - the device's own
 * monitor - is not counted a second time.
 *
 * React-free, so its words are tested in plain Node.
 */

// How many monitors are how: a monitor that is offline counts as down.
export type MonitorHealthCounts = DeviceHealthCounts;

export interface SiteContents {
  deviceStats: DeviceHealthCounts;
  monitorStats: MonitorHealthCounts;
}

/*
 * "3 down, 1 degraded of 128 devices", and without any that need a look
 * "128 devices", so the healthy case never has to read a sentence built out
 * of zeroes. One whole sentence per combination.
 */
export function describeDevicesOfSite(
  counts: DeviceHealthCounts,
  translator: Translator,
): string {
  if (deviceAttentionCount(counts) === 0) {
    return translator.translatePlural(
      { one: "{{count}} device", other: "{{count}} devices" },
      counts.total,
    );
  }

  const values: { down: string; degraded: string } = {
    down: translator.formatNumber(counts.down),
    degraded: translator.formatNumber(counts.degraded),
  };

  if (counts.down > 0 && counts.degraded > 0) {
    return translator.translatePlural(
      {
        one: "{{down}} down, {{degraded}} degraded of {{count}} device",
        other: "{{down}} down, {{degraded}} degraded of {{count}} devices",
      },
      counts.total,
      values,
    );
  }

  if (counts.down > 0) {
    return translator.translatePlural(
      {
        one: "{{down}} down of {{count}} device",
        other: "{{down}} down of {{count}} devices",
      },
      counts.total,
      values,
    );
  }

  return translator.translatePlural(
    {
      one: "{{degraded}} degraded of {{count}} device",
      other: "{{degraded}} degraded of {{count}} devices",
    },
    counts.total,
    values,
  );
}

// The same of monitors, which are offline rather than down.
export function describeMonitorsOfSite(
  counts: MonitorHealthCounts,
  translator: Translator,
): string {
  if (deviceAttentionCount(counts) === 0) {
    return translator.translatePlural(
      { one: "{{count}} monitor", other: "{{count}} monitors" },
      counts.total,
    );
  }

  const values: { offline: string; degraded: string } = {
    offline: translator.formatNumber(counts.down),
    degraded: translator.formatNumber(counts.degraded),
  };

  if (counts.down > 0 && counts.degraded > 0) {
    return translator.translatePlural(
      {
        one: "{{offline}} offline, {{degraded}} degraded of {{count}} monitor",
        other:
          "{{offline}} offline, {{degraded}} degraded of {{count}} monitors",
      },
      counts.total,
      values,
    );
  }

  if (counts.down > 0) {
    return translator.translatePlural(
      {
        one: "{{offline}} offline of {{count}} monitor",
        other: "{{offline}} offline of {{count}} monitors",
      },
      counts.total,
      values,
    );
  }

  return translator.translatePlural(
    {
      one: "{{degraded}} degraded of {{count}} monitor",
      other: "{{degraded}} degraded of {{count}} monitors",
    },
    counts.total,
    values,
  );
}

// How such a line is drawn: in color only when something in it needs a look.
export function contentsClassName(counts: DeviceHealthCounts): string {
  if (counts.down > 0) {
    return "font-medium text-red-600";
  }
  if (counts.degraded > 0) {
    return "font-medium text-amber-700";
  }
  return "text-gray-500";
}

/**
 * What a site is made of, one phrase for each kind it has: none for a site
 * with neither, whose status comes from nothing yet.
 */
export function describeSiteContents(
  contents: SiteContents,
  translator: Translator = getGlobalTranslator(),
): Array<string> {
  return [
    ...(contents.deviceStats.total > 0
      ? [describeDevicesOfSite(contents.deviceStats, translator)]
      : []),
    ...(contents.monitorStats.total > 0
      ? [describeMonitorsOfSite(contents.monitorStats, translator)]
      : []),
  ];
}
