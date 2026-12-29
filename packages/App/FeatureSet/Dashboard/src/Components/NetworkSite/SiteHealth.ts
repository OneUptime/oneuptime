import { SiteContents } from "./SiteContents";
import { SiteUnitStats } from "./SiteHierarchyTypes";
import {
  formatList,
  getGlobalTranslator,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * How the sites of a network are, and the color and the words that say so:
 * one rule for the Network Map page, its site cards and the Network Map
 * widget of a dashboard, so the same sites never read healthy on one and
 * degraded on another (#22003).
 *
 * A site with no status yet has not been checked, which says nothing is
 * wrong with it. It is counted, and the words on hover name how many there
 * are, but it never changes the color of the sites beside it that do have a
 * status.
 *
 * React-free, so its rules are tested in plain Node (SiteHealth.test.ts).
 */
export type SiteHealth = "offline" | "degraded" | "operational" | "none";

// Worst first: how words and lists give them.
export const SITE_HEALTH_WORST_FIRST: ReadonlyArray<SiteHealth> = [
  "offline",
  "degraded",
  "operational",
  "none",
];

/*
 * Never the color a project gave a status: a legend is only true when every
 * marker keeps to it.
 */
export const SITE_HEALTH_COLORS: Readonly<Record<SiteHealth, string>> = {
  offline: "#ef4444", // red-500
  degraded: "#f59e0b", // amber-500
  operational: "#10b981", // emerald-500
  none: "#9ca3af", // gray-400
};

/*
 * What is written on one of them, how many sites a marker stands for: gray-900
 * is readable on all four, and white on none, on amber least of all.
 */
export const SITE_HEALTH_TEXT_COLOR: string = "#111827";

// What a site's status says of it, whatever the project calls the status.
export interface SiteStatusFlags {
  isOperational?: boolean | null | undefined;
  // Left out by a server that does not say it yet.
  isOffline?: boolean | null | undefined;
}

export const siteHealthOf: (status: SiteStatusFlags) => SiteHealth = (
  status: SiteStatusFlags,
): SiteHealth => {
  if (status.isOperational === true) {
    return "operational";
  }
  if (status.isOperational === false) {
    // Not told apart, it is the worse of the two: an outage is never hidden.
    return status.isOffline === false ? "degraded" : "offline";
  }
  return "none";
};

// How many sites are how.
export type SiteHealthCounts = Readonly<Record<SiteHealth, number>>;

export const countSiteHealth: (
  healths: ReadonlyArray<SiteHealth>,
) => SiteHealthCounts = (
  healths: ReadonlyArray<SiteHealth>,
): SiteHealthCounts => {
  const counts: Record<SiteHealth, number> = {
    offline: 0,
    degraded: 0,
    operational: 0,
    none: 0,
  };
  for (const health of healths) {
    counts[health]++;
  }
  return counts;
};

export const countHealthOfSites: (
  sites: ReadonlyArray<{ health: SiteHealth }>,
) => SiteHealthCounts = (
  sites: ReadonlyArray<{ health: SiteHealth }>,
): SiteHealthCounts => {
  return countSiteHealth(
    sites.map((site: { health: SiteHealth }): SiteHealth => {
      return site.health;
    }),
  );
};

/**
 * How sites are together, on one marker: as bad as the worst of those that
 * have a status, and "none" only when none of them has one.
 */
export const healthOfSites: (counts: SiteHealthCounts) => SiteHealth = (
  counts: SiteHealthCounts,
): SiteHealth => {
  return (
    SITE_HEALTH_WORST_FIRST.find((health: SiteHealth): boolean => {
      return counts[health] > 0;
    }) || "none"
  );
};

// Every unit that the server counts as nothing else has no status yet.
export const unitHealthCounts: (units: SiteUnitStats) => SiteHealthCounts = (
  units: SiteUnitStats,
): SiteHealthCounts => {
  return {
    offline: units.offlineUnits,
    degraded: units.degradedUnits,
    operational: units.operationalUnits,
    none: Math.max(
      units.totalUnits -
        units.operationalUnits -
        units.degradedUnits -
        units.offlineUnits,
      0,
    ),
  };
};

/**
 * How a region is by the units in it: as bad as the worst of them, but only
 * offline once half or more of those with a status are. In a region of a
 * hundred stores one is always dark somewhere: were that enough, every
 * region would be red, and none would stand out.
 */
export const healthOfUnits: (counts: SiteHealthCounts) => SiteHealth = (
  counts: SiteHealthCounts,
): SiteHealth => {
  const worst: SiteHealth = healthOfSites(counts);
  const withStatus: number =
    counts.offline + counts.degraded + counts.operational;
  return worst === "offline" && counts.offline * 2 < withStatus
    ? "degraded"
    : worst;
};

// How one site is, in a word.
export const describeSiteHealth: (
  health: SiteHealth,
  translator?: Translator,
) => string = (
  health: SiteHealth,
  translator: Translator = getGlobalTranslator(),
): string => {
  switch (health) {
    case "offline":
      return translator.translateTemplate("Offline");
    case "degraded":
      return translator.translateTemplate("Degraded");
    case "operational":
      return translator.translateTemplate("Operational");
    default:
      return translator.translateTemplate("No status yet");
  }
};

// "1 offline", "2 with no status yet".
export const describeHealthCount: (
  health: SiteHealth,
  count: number,
  translator: Translator,
) => string = (
  health: SiteHealth,
  count: number,
  translator: Translator,
): string => {
  switch (health) {
    case "offline":
      return translator.translatePlural(
        { one: "{{count}} offline", other: "{{count}} offline" },
        count,
      );
    case "degraded":
      return translator.translatePlural(
        { one: "{{count}} degraded", other: "{{count}} degraded" },
        count,
      );
    case "operational":
      return translator.translatePlural(
        { one: "{{count}} operational", other: "{{count}} operational" },
        count,
      );
    default:
      return translator.translatePlural(
        {
          one: "{{count}} with no status yet",
          other: "{{count}} with no status yet",
        },
        count,
      );
  }
};

// The states that some of the sites are in, worst first.
const presentHealths: (counts: SiteHealthCounts) => Array<SiteHealth> = (
  counts: SiteHealthCounts,
): Array<SiteHealth> => {
  return SITE_HEALTH_WORST_FIRST.filter((health: SiteHealth): boolean => {
    return counts[health] > 0;
  });
};

/**
 * How several sites are, worst first: "1 offline", "2 operational", "1 with
 * no status yet". One word when they are all alike.
 */
export const describeSitesHealth: (
  counts: SiteHealthCounts,
  translator?: Translator,
) => Array<string> = (
  counts: SiteHealthCounts,
  translator: Translator = getGlobalTranslator(),
): Array<string> => {
  const present: Array<SiteHealth> = presentHealths(counts);
  if (present.length <= 1) {
    return [describeSiteHealth(present[0] || "none", translator)];
  }
  return present.map((health: SiteHealth): string => {
    return describeHealthCount(health, counts[health], translator);
  });
};

/**
 * How the units of a region are. A healthy one says how many are up, any
 * other how many of all are down, and then what else there is to know: "4 of
 * 69 units offline", "1 degraded", "2 with no status yet".
 */
export const describeUnitsHealth: (
  counts: SiteHealthCounts,
  translator?: Translator,
) => Array<string> = (
  counts: SiteHealthCounts,
  translator: Translator = getGlobalTranslator(),
): Array<string> => {
  const total: number =
    counts.offline + counts.degraded + counts.operational + counts.none;
  const [worst, ...others]: Array<SiteHealth> = presentHealths(counts);

  let lead: string;
  switch (worst) {
    case "offline":
      lead = translator.translatePlural(
        {
          one: "{{offline}} of {{count}} unit offline",
          other: "{{offline}} of {{count}} units offline",
        },
        total,
        { offline: translator.formatNumber(counts.offline) },
      );
      break;
    case "degraded":
      lead = translator.translatePlural(
        {
          one: "{{degraded}} of {{count}} unit degraded",
          other: "{{degraded}} of {{count}} units degraded",
        },
        total,
        { degraded: translator.formatNumber(counts.degraded) },
      );
      break;
    case "operational":
      lead = translator.translatePlural(
        {
          one: "{{count}} unit operational",
          other: "{{count}} units operational",
        },
        counts.operational,
      );
      break;
    default:
      return [describeSiteHealth("none", translator)];
  }

  return [
    lead,
    ...others
      .filter((health: SiteHealth): boolean => {
        // The rest of them, which the first count leaves over.
        return health !== "operational";
      })
      .map((health: SiteHealth): string => {
        return describeHealthCount(health, counts[health], translator);
      }),
  ];
};

// A site as a marker that stands for several, or their list, names it.
export interface NamedSiteHealth {
  name: string;
  health: SiteHealth;
}

// Worst first, and by name among those that are alike.
export const compareSiteHealth: (
  a: NamedSiteHealth,
  b: NamedSiteHealth,
) => number = (a: NamedSiteHealth, b: NamedSiteHealth): number => {
  return (
    SITE_HEALTH_WORST_FIRST.indexOf(a.health) -
      SITE_HEALTH_WORST_FIRST.indexOf(b.health) || a.name.localeCompare(b.name)
  );
};

/*
 * A site as the card and the list of the marker it is on give it
 * (SiteMarkerCard, SiteMarkerList).
 */
export interface MarkedSite extends NamedSiteHealth {
  id: string;
  // Its status, in the reader's words.
  status: string;
  // What tells it from another of its name: its type, or what it is in.
  detail: string;
  // The devices and monitors that make up its status, where they are known.
  contents?: SiteContents | undefined;
}

// A marker names this many of its sites; its list names every one.
export const MARKER_SITES_NAMED: number = 5;

/**
 * What a marker that stands for several sites says: how many there are, how
 * they are, and the names of the first few, the ones that need a look
 * before the rest.
 */
export const describeSiteCluster: (
  sites: ReadonlyArray<NamedSiteHealth>,
  translator?: Translator,
) => Array<string> = (
  sites: ReadonlyArray<NamedSiteHealth>,
  translator: Translator = getGlobalTranslator(),
): Array<string> => {
  const names: Array<string> = [...sites]
    .sort(compareSiteHealth)
    .slice(0, MARKER_SITES_NAMED)
    .map((site: NamedSiteHealth): string => {
      return site.name;
    });
  if (sites.length > names.length) {
    names.push(
      translator.translateTemplate("+{{count}} more", {
        count: translator.formatNumber(sites.length - names.length),
      }),
    );
  }

  return [
    translator.translatePlural(
      { one: "{{count}} site", other: "{{count}} sites" },
      sites.length,
    ),
    ...describeSitesHealth(countHealthOfSites(sites), translator),
    formatList(names, translator),
  ];
};

/*
 * What a marker's color says, which is not the same of the two kinds of
 * marker there are: one stands for the sites near each other, the other for
 * a region and the units in it.
 */
export type SiteMarkerKind = "sites" | "units";

export interface SiteHealthLegendEntry {
  health: SiteHealth;
  label: string;
  meaning: Readonly<Record<SiteMarkerKind, string>>;
}

export const SITE_HEALTH_LEGEND_DESCRIPTION: Readonly<
  Record<SiteMarkerKind, string>
> = {
  sites: translationKey(
    "A site with no status yet does not change the color of a marker.",
  ),
  units: translationKey(
    "A group takes its color from the units in it, a single site from its own status. A unit with no status yet changes nothing.",
  ),
};

/*
 * In the order a reader scans for trouble: healthy first, then the two
 * degrees of "look at me", then the absence of a status. English, looked up
 * where the legend is drawn.
 */
export const SITE_HEALTH_LEGEND: ReadonlyArray<SiteHealthLegendEntry> = [
  {
    health: "operational",
    label: translationKey("Operational"),
    meaning: {
      sites: translationKey("Every site that has a status is operational."),
      units: translationKey("Every unit that has a status is operational."),
    },
  },
  {
    health: "degraded",
    label: translationKey("Degraded"),
    meaning: {
      sites: translationKey("At least one site is degraded, none is offline."),
      units: translationKey(
        "Some units are offline or degraded, but fewer than half are offline.",
      ),
    },
  },
  {
    health: "offline",
    label: translationKey("Offline"),
    meaning: {
      sites: translationKey("At least one site is offline."),
      units: translationKey(
        "At least half of the units that have a status are offline.",
      ),
    },
  },
  {
    health: "none",
    label: translationKey("No status"),
    meaning: {
      sites: translationKey("No site has a status yet."),
      units: translationKey("No unit has a status yet."),
    },
  },
];
