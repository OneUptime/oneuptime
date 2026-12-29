/*
 * What a site's own pages read (issue #22009): its Overview, and the page of
 * the monitors at it. As the server answers them, from the stores of
 * Sites.js, so the map, the site's page and its list of monitors say the same
 * of a store.
 */
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkSiteStatusTimeline from "Common/Models/DatabaseModels/NetworkSiteStatusTimeline";
import NetworkSiteType from "Common/Models/DatabaseModels/NetworkSiteType";
import NotEqualOrNull from "Common/Types/BaseDatabase/NotEqualOrNull";
import Search from "Common/Types/BaseDatabase/Search";
import Color from "Common/Types/Color";
import ObjectID from "Common/Types/ObjectID";
import { PROJECT_ID, STATUSES, healthOf, siteOf } from "./Sites";

const NOW = Date.now();

const minutesAgo = (minutes) => {
  return new Date(NOW - minutes * 60 * 1000);
};

const DAY = 24 * 60;

// When what is wrong now began.
const SINCE_MINUTES = 47;

// What a check writes on the status it sets.
const causeOf = (criteria, finding) => {
  return `**Created because the following criteria was met**:

**Criteria Name**: ${criteria}

**Filter Conditions Met**: ${finding}`;
};

const WHAT_WAS_FOUND = {
  offline: causeOf(
    "Check if offline",
    "The server did not answer the last 4 pings.",
  ),
  degraded: causeOf(
    "Check if slow",
    "Response time is 6,240 ms, which is more than 3,000 ms.",
  ),
};

export const statusModel = (health) => {
  const status = new MonitorStatus();
  status._id = STATUSES[health].id;
  status.name = STATUSES[health].name;
  status.color = new Color(STATUSES[health].color);
  status.priority = STATUSES[health].priority;
  status.isOperationalState = STATUSES[health].isOperationalState;
  status.isOfflineState = STATUSES[health].isOfflineState;
  return status;
};

export const everyStatus = () => {
  return Object.keys(STATUSES).map(statusModel);
};

// A site as its pages read it, whichever of its columns they select.
export const siteModel = (estate, id) => {
  const found = siteOf(estate, id);

  if (!found) {
    return null;
  }

  const { site, parent } = found;
  const health = healthOf(site);
  const model = new NetworkSite();
  model._id = site.id;
  model.projectId = new ObjectID(PROJECT_ID);
  model.name = site.name;
  model.networkSiteType = new NetworkSiteType();
  model.networkSiteType.name = site.siteType;
  model.createdAt = minutesAgo(90 * DAY);

  if (parent) {
    model.parentSite = new NetworkSite();
    model.parentSite._id = parent.id;
    model.parentSite.name = parent.name;
  }

  if (site.latitude !== null) {
    model.latitude = site.latitude;
    model.longitude = site.longitude;
  }

  if (health) {
    model.currentMonitorStatus = statusModel(health);
    model.lastRollupAt = minutesAgo(1);
  }

  return model;
};

const DEVICES = ["Router", "Switch", "Access point"];

export const devicesAtSite = (estate, id) => {
  const { site } = siteOf(estate, id);

  return DEVICES.slice(0, site.devices).map((kind, index) => {
    const device = new NetworkDevice();
    device._id = `dd000000-0000-4000-8000-${site.id.slice(-9)}${String(index + 1).padStart(3, "0")}`;
    device.name = `${site.name} ${kind}`;
    device.hostname = `10.40.${Number(site.id.slice(-3))}.${index + 1}`;
    device.isPollingEnabled = true;
    device.pollingIntervalInMinutes = 5;
    device.probeId = new ObjectID("9b000000-0000-4000-8000-000000000001");

    if (site.health) {
      device.isReachable = site.health !== "offline";
      device.lastPolledAt = minutesAgo(2);
      device.lastSeenAt = minutesAgo(site.health === "offline" ? 47 : 2);
    }

    return device;
  });
};

// Healthy since it was added; when it is not now, since SINCE_MINUTES.
export const statusTimelineOfSite = (estate, id) => {
  const { site } = siteOf(estate, id);
  const health = healthOf(site);
  const row = (rowHealth, startsAt, endsAt) => {
    const event = new NetworkSiteStatusTimeline();
    event.startsAt = startsAt;
    event.endsAt = endsAt;
    event.monitorStatus = statusModel(rowHealth);
    return event;
  };

  if (!health) {
    return [];
  }

  return health === "operational"
    ? [row(health, minutesAgo(90 * DAY), undefined)]
    : [
        row(health, minutesAgo(SINCE_MINUTES), undefined),
        row("operational", minutesAgo(90 * DAY), minutesAgo(SINCE_MINUTES)),
      ];
};

const everySite = (sites) => {
  return sites.flatMap((site) => {
    return [site, ...everySite(site.children)];
  });
};

/*
 * The monitors a query names: at a site, at any site but one (what Add
 * Monitors offers), or by a word of their name.
 */
export const monitorModels = (estate, query) => {
  const { siteId, name } = query || {};

  return everySite(estate)
    .filter((site) => {
      return siteId instanceof NotEqualOrNull
        ? site.id !== String(siteId.value)
        : !siteId || site.id === String(siteId);
    })
    .flatMap((site) => {
      return site.monitors.map((monitor) => {
        const model = new Monitor();
        model._id = monitor.id;
        model.projectId = new ObjectID(PROJECT_ID);
        model.name = monitor.name;
        model.monitorType = monitor.type;
        model.currentMonitorStatus = statusModel(monitor.health);
        model.currentMonitorStatusId = new ObjectID(
          STATUSES[monitor.health].id,
        );
        model.disableActiveMonitoring = false;
        model.isArchived = false;
        model.labels = [];
        model.createdAt = minutesAgo(60 * DAY);
        return model;
      });
    })
    .filter((monitor) => {
      return (
        !(name instanceof Search) ||
        monitor.name.toLowerCase().includes(String(name.value).toLowerCase())
      );
    })
    .sort((a, b) => {
      return a.name.localeCompare(b.name);
    });
};

// What set the status of the monitors that are not operational, and when.
export const openStatusEvents = (estate) => {
  return everySite(estate)
    .flatMap((site) => {
      return site.monitors;
    })
    .filter((monitor) => {
      return Boolean(WHAT_WAS_FOUND[monitor.health]);
    })
    .map((monitor) => {
      const event = new MonitorStatusTimeline();
      event.monitorId = new ObjectID(monitor.id);
      event.startsAt = minutesAgo(SINCE_MINUTES);
      event.rootCause = WHAT_WAS_FOUND[monitor.health];
      return event;
    });
};

// POST /monitor/list-telemetry: when each was last checked, and how fast it answered.
export const listTelemetryAnswer = (monitorIds) => {
  return {
    monitors: monitorIds.map((monitorId, index) => {
      return {
        monitorId,
        lastCheckedAt: minutesAgo(1).toISOString(),
        responseTimeInMs: 18 + index * 7,
      };
    }),
  };
};
