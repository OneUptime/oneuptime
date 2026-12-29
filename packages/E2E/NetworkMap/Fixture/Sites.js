/*
 * The fixture's network: a retailer's stores in five regions and a data
 * center, and what the server answers of them. Shared by everything this
 * fixture draws, so the Network Map page, its cards and the Network Map
 * widget show the same sites (issue #22003).
 *
 * Every answer is worked out from the stores below the way the server does
 * (rust/crates/ou-domain-core/src/network_inventory/site_hierarchy): a
 * region counts the stores in it by how they are, a store with no status
 * yet among them but never as down.
 *
 * ?sites= picks the project:
 *
 *   all (default)  every region
 *   region         the Great Lakes stores alone, a project whose sites are
 *                  in a few neighboring states
 *   healthy        the same stores with nothing wrong, and two of them new:
 *                  no device in them has been polled yet
 */
export const PROJECT_ID = "10000000-0000-4000-8000-0000000022a3";

const siteId = (number) => {
  return `5e000000-0000-4000-8000-${String(number).padStart(12, "0")}`;
};

/*
 * The statuses a project starts with. "Degraded" is neither operational nor
 * offline: isOfflineState is what tells it from an outage.
 */
export const STATUSES = {
  operational: {
    id: "57000000-0000-4000-8000-000000000001",
    name: "Operational",
    color: "#2ab57d",
    priority: 1,
    isOperationalState: true,
    isOfflineState: false,
  },
  degraded: {
    id: "57000000-0000-4000-8000-000000000002",
    name: "Degraded",
    color: "#ffbf53",
    priority: 2,
    isOperationalState: false,
    isOfflineState: false,
  },
  offline: {
    id: "57000000-0000-4000-8000-000000000003",
    name: "Offline",
    color: "#fd625e",
    priority: 3,
    isOperationalState: false,
    isOfflineState: true,
  },
};

const store = (number, name, latitude, longitude, health) => {
  return {
    id: siteId(number),
    name,
    siteType: "Store",
    isUnitLevel: true,
    latitude,
    longitude,
    // "operational", "degraded", "offline", or null: nothing polled yet.
    health,
    devices: 3,
    children: [],
  };
};

const region = (number, name, children) => {
  return {
    id: siteId(number),
    name,
    siteType: "Region",
    isUnitLevel: false,
    latitude: null,
    longitude: null,
    devices: 0,
    children,
  };
};

const greatLakes = (isHealthy) => {
  return region(100, "Great Lakes", [
    // Three stores of one city, which share a marker: two up, one new.
    store(101, "Chicago Loop", 41.8837, -87.6325, "operational"),
    store(102, "Chicago River North", 41.8924, -87.6341, "operational"),
    store(103, "Chicago West Loop", 41.8826, -87.649, null),
    store(104, "Milwaukee Third Ward", 43.0325, -87.9075, "operational"),
    store(105, "Grand Rapids", 42.9634, -85.6681, null),
    store(
      106,
      "Ann Arbor",
      42.2808,
      -83.743,
      isHealthy ? "operational" : "degraded",
    ),
    store(107, "Detroit Midtown", 42.3541, -83.0656, "operational"),
    store(108, "Toledo", 41.6528, -83.5379, "operational"),
    store(
      109,
      "Cleveland Flats",
      41.4954,
      -81.7017,
      isHealthy ? "operational" : "offline",
    ),
    store(110, "Akron", 41.0814, -81.519, "operational"),
    store(111, "Columbus Short North", 39.9784, -83.0036, "operational"),
    store(112, "Indianapolis", 39.7684, -86.1581, "operational"),
  ]);
};

// The project's top level, by ?sites=.
export const estateOf = (sites) => {
  if (sites === "region" || sites === "healthy") {
    return [greatLakes(sites === "healthy")];
  }

  return [
    {
      id: siteId(1),
      name: "Ashburn data center",
      siteType: "Data Center",
      isUnitLevel: false,
      latitude: 39.0438,
      longitude: -77.4874,
      health: "operational",
      devices: 24,
      children: [],
    },
    // Where the Netherlands and Belgium stores are: one of four is slow.
    region(200, "Benelux", [
      store(201, "Amsterdam De Pijp", 52.3547, 4.8926, "operational"),
      store(202, "Rotterdam Centraal", 51.9244, 4.4777, "operational"),
      store(203, "Utrecht Oudegracht", 52.0894, 5.1214, "degraded"),
      store(204, "Antwerpen Meir", 51.2181, 4.4095, "operational"),
    ]),
    greatLakes(false),
    // One store more than last month: it has never been polled.
    region(300, "Northeast", [
      store(301, "Boston Back Bay", 42.3503, -71.081, "operational"),
      store(302, "Cambridge", 42.3736, -71.1097, "operational"),
      store(303, "New York SoHo", 40.7233, -74.003, "operational"),
      store(304, "Brooklyn Heights", 40.696, -73.9936, "operational"),
      store(305, "Philadelphia", 39.9526, -75.1652, "operational"),
      store(306, "Albany", 42.6526, -73.7562, null),
    ]),
    // Down with their one carrier.
    region(400, "Pacific Northwest", [
      store(401, "Seattle Capitol Hill", 47.6253, -122.3222, "offline"),
      store(402, "Tacoma", 47.2529, -122.4443, "offline"),
      store(403, "Portland Pearl District", 45.5267, -122.6819, "operational"),
    ]),
    // Opening next month: nothing in it reports yet.
    region(500, "Southeast", [
      store(501, "Atlanta Midtown", 33.7834, -84.3831, null),
      store(502, "Charlotte South End", 35.2121, -80.8597, null),
      store(503, "Miami Brickell", 25.7617, -80.1918, null),
    ]),
  ];
};

// A site and everything in it, itself first.
const withDescendants = (site) => {
  return [site, ...site.children.flatMap(withDescendants)];
};

const descendantsOf = (site) => {
  return withDescendants(site).slice(1);
};

const WORST_FIRST = ["offline", "degraded", "operational"];

// The worst health of some sites; null when none of them has a status.
const worstOf = (sites) => {
  return (
    WORST_FIRST.find((health) => {
      return sites.some((site) => {
        return site.health === health;
      });
    }) || null
  );
};

// A site's own status: a store's, or the worst of the ones in a region.
const healthOf = (site) => {
  return site.children.length > 0
    ? worstOf(descendantsOf(site))
    : site.health || null;
};

const unitStatsOf = (site) => {
  const units = withDescendants(site).filter((candidate) => {
    return candidate.isUnitLevel;
  });
  const countOf = (health) => {
    return units.filter((unit) => {
      return unit.health === health;
    }).length;
  };

  return {
    totalUnits: units.length,
    operationalUnits: countOf("operational"),
    degradedUnits: countOf("degraded"),
    offlineUnits: countOf("offline"),
  };
};

const deviceStatsOf = (site) => {
  const stats = { total: 0, down: 0, degraded: 0, healthy: 0, unknown: 0 };

  for (const candidate of withDescendants(site)) {
    const devices = candidate.devices;
    stats.total += devices;

    if (candidate.health === "offline") {
      stats.down += devices;
    } else if (candidate.health === "degraded") {
      stats.degraded += 1;
      stats.healthy += devices - 1;
    } else if (candidate.health === "operational") {
      stats.healthy += devices;
    } else {
      stats.unknown += devices;
    }
  }

  return stats;
};

const breadcrumbEntryOf = (site) => {
  return {
    id: site.id,
    name: site.name,
    siteType: site.siteType,
    isUnitLevel: site.isUnitLevel,
  };
};

// The sites above a site and the site itself, root first; null: not here.
const pathTo = (sites, id) => {
  for (const site of sites) {
    if (site.id === id) {
      return [site];
    }

    const below = pathTo(site.children, id);

    if (below) {
      return [site, ...below];
    }
  }

  return null;
};

const levelOf = (estate, id) => {
  const path = id ? pathTo(estate, id) || [] : [];
  const site = path[path.length - 1] || null;

  return { path, site, children: site ? site.children : estate };
};

const UPTIME_OF = {
  operational: 99.98,
  degraded: 99.41,
  offline: 97.63,
};

// POST /network-site/children.
export const childrenAnswer = (estate, id) => {
  const { path, site, children } = levelOf(estate, id);
  const attached = estate.reduce((total, child) => {
    return total + deviceStatsOf(child).total;
  }, 0);

  return {
    breadcrumb: path.map(breadcrumbEntryOf),
    children: children.map((child) => {
      const health = healthOf(child);
      const deviceStats = deviceStatsOf(child);

      return {
        ...breadcrumbEntryOf(child),
        currentMonitorStatus: health ? STATUSES[health] : undefined,
        childSiteCount: child.children.length,
        deviceCount: deviceStats.total,
        deviceStats,
        unitStats: unitStatsOf(child),
        uptimePercent: health ? UPTIME_OF[health] : null,
        dailyUptimePercent: health === "offline" ? 61.2 : null,
        isUnderMaintenance: false,
      };
    }),
    links: [],
    ownDeviceStats: site
      ? deviceStatsOf({ ...site, children: [] })
      : { total: 0, down: 0, degraded: 0, healthy: 0, unknown: 0 },
    deviceScope: { attachedDeviceCount: attached, unattachedDeviceCount: 2 },
    childrenTruncated: false,
    descendantCountsTruncated: false,
  };
};

const isLocated = (site) => {
  return site.latitude !== null && site.longitude !== null;
};

const markerOf = (site, path) => {
  const located = descendantsOf(site).filter(isLocated);
  const isDerivedLocation = !isLocated(site);
  const average = (key) => {
    return (
      located.reduce((sum, candidate) => {
        return sum + candidate[key];
      }, 0) / located.length
    );
  };
  const health = healthOf(site);

  return {
    ...breadcrumbEntryOf(site),
    latitude: isDerivedLocation ? average("latitude") : site.latitude,
    longitude: isDerivedLocation ? average("longitude") : site.longitude,
    statusPriority: health ? STATUSES[health].priority : 0,
    isOperational: health ? health === "operational" : null,
    isOffline: health ? health === "offline" : null,
    parentBreadcrumb: path
      .map((ancestor) => {
        return ancestor.name;
      })
      .join(" / "),
    isContainer: site.children.length > 0,
    isDerivedLocation,
    locatedDescendantCount: located.length,
    unlocatedDescendantCount: 0,
    ...unitStatsOf(site),
    childSiteCount: site.children.length,
  };
};

// POST /network-site/map.
export const mapAnswer = (estate, id, mode) => {
  const { path, children } = levelOf(estate, id);
  const walk = (sites, above) => {
    return sites.flatMap((site) => {
      return [
        ...(isLocated(site) ? [{ ...markerOf(site, above) }] : []),
        ...walk(site.children, [...above, site]),
      ];
    });
  };

  return {
    mode,
    sites:
      mode === "all"
        ? walk(children, path)
        : children.map((child) => {
            return markerOf(child, path);
          }),
    links: [],
    unplacedSites: [],
    isTruncated: false,
  };
};

// Every site of the project as a row, by name, as the widget's list reads it.
export const siteRows = (estate) => {
  return estate
    .flatMap(withDescendants)
    .map((site) => {
      const health = healthOf(site);

      return {
        _id: site.id,
        name: site.name,
        networkSiteType: { name: site.siteType },
        latitude: site.latitude,
        longitude: site.longitude,
        currentMonitorStatus: health ? STATUSES[health] : undefined,
      };
    })
    .sort((a, b) => {
      return a.name.localeCompare(b.name);
    });
};
