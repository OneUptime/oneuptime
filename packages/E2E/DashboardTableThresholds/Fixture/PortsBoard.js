/*
 * The fixture's second dashboard ("Firewall ports", Past 1 Hour): numbers
 * said in words and colors (issues #16498 and #22006), shared, as Boards.js
 * is, by the dashboard inside OneUptime (AppFixture.js) and the public one
 * (PublicFixture.js).
 *
 * The Value widgets are the interfaces the customer described, each drawn
 * from its utilisation: green up to 80, yellow from there up to 95, orange
 * up to 100, DOWN in red at 101, UNKNOWN when nothing comes in. An edge two
 * ranges share is the first one's: 80% is green.
 *
 *   wan1, wan2, dmz, guest  42%, 88%, 101 and no data, one mapping for all
 *   uplink     follows the monitor: 63%, while the monitor is operational
 *   battery    a Data Source Value: 1 says "On battery" beside the 1
 *   throughput, latency  a metric and a Data Source chart that follow it
 *   ports      a metric table by interface: the same words in a column
 *   links      a Data Source table with settings: `site` hidden and what it
 *              sorts by, `interface` named Port and first, `value` as a
 *              percent with one decimal and the same words
 *   saved      a Data Source table saved before columns had settings
 *   fresh      one added now: the same query, without its own time
 *
 * The monitor's status is steered by ?monitor=down|up|unread, and by
 * setMonitor() on the page's record. With ?names=long one device of the
 * Data Source tables has a name no column has the room for.
 */
import ObjectID from "Common/Types/ObjectID";
import DashboardChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardChartComponent";
import DashboardDataSourceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardDataSourceValueComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceValueComponent";
import DashboardTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardTableComponent";
import DashboardValueComponentUtil from "Common/Utils/Dashboard/Components/DashboardValueComponent";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";

export const PORTS_DASHBOARD_ID = "db000000-0000-4000-8000-000000022006";

export const MONITOR_ID = "a0000000-0000-4000-8000-000000022006";

export const PORT_WIDGETS = {
  wan1: "c0000000-0000-4000-8000-000022006a01",
  wan2: "c0000000-0000-4000-8000-000022006a02",
  dmz: "c0000000-0000-4000-8000-000022006a03",
  guest: "c0000000-0000-4000-8000-000022006a04",
  uplink: "c0000000-0000-4000-8000-000022006a05",
  battery: "c0000000-0000-4000-8000-000022006a06",
  throughput: "c0000000-0000-4000-8000-000022006a07",
  latency: "c0000000-0000-4000-8000-000022006a08",
  ports: "c0000000-0000-4000-8000-000022006a09",
  links: "c0000000-0000-4000-8000-000022006a10",
  saved: "c0000000-0000-4000-8000-000022006a11",
  fresh: "c0000000-0000-4000-8000-000022006a12",
};

const UTILIZATION = "firewall.interface.utilization";

export const PORT_METRIC_TYPES = [
  [UTILIZATION, "%"],
  [`${UTILIZATION}.wan1`, "%"],
  [`${UTILIZATION}.wan2`, "%"],
  [`${UTILIZATION}.dmz`, "%"],
  [`${UTILIZATION}.guest`, "%"],
  [`${UTILIZATION}.uplink`, "%"],
];

// What each interface reads now; null for one that sends nothing.
export const PORT_READINGS = {
  wan1: 42.4,
  wan2: 88.2,
  dmz: 101,
  guest: null,
  uplink: 63.1,
};

const GREEN = "#22c55e";
const YELLOW = "#eab308";
const ORANGE = "#f97316";
const RED = "#ef4444";
const GRAY = "#6b7280";

export const UTILIZATION_MAPPINGS = {
  mappings: [
    { match: "Range", from: 0, to: 80, color: GREEN },
    { match: "Range", from: 80, to: 95, color: YELLOW },
    { match: "Range", from: 95, to: 100, color: ORANGE },
    { match: "Value", value: "101", text: "DOWN", color: RED },
    { match: "NoData", text: "UNKNOWN", color: GRAY },
  ],
};

const QUERIES = {
  links: "max by (device, interface, site) (firewall_interface_utilization)",
  battery: "max(ups_on_battery)",
  latency: "max by (device) (firewall_latency_ms)",
};

const place = (component, data) => {
  component.componentId = new ObjectID(data.id);
  component.topInDashboardUnits = data.top;
  component.leftInDashboardUnits = data.left;
  component.widthInDashboardUnits = data.width;
  component.heightInDashboardUnits = data.height;
  component.arguments = data.arguments;
  return component;
};

const metricQuery = (metricName) => {
  return {
    metricAliasData: { metricVariable: "a" },
    metricQueryData: {
      filterData: { metricName, aggegationType: "Avg" },
    },
  };
};

const port = (name, title, data) => {
  return place(DashboardValueComponentUtil.getDefaultComponent(), {
    id: PORT_WIDGETS[name],
    top: data.top,
    left: data.left,
    width: 3,
    height: 2,
    arguments: {
      title,
      metricQueryConfig: metricQuery(`${UTILIZATION}.${name}`),
      ...data.arguments,
    },
  });
};

const query = (id, text) => {
  return { id, dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID, query: text };
};

export const buildPortsConfig = () => {
  const mapped = { valueMappings: UTILIZATION_MAPPINGS };

  return {
    _type: "DashboardViewConfig",
    components: [
      port("wan1", "WAN 1", { top: 0, left: 0, arguments: mapped }),
      port("wan2", "WAN 2", { top: 0, left: 3, arguments: mapped }),
      port("dmz", "DMZ", { top: 0, left: 6, arguments: mapped }),
      port("guest", "Guest Wi-Fi", { top: 0, left: 9, arguments: mapped }),
      port("uplink", "Core uplink", {
        top: 2,
        left: 0,
        arguments: { statusMonitorId: MONITOR_ID },
      }),
      place(DashboardDataSourceValueComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.battery,
        top: 2,
        left: 3,
        width: 3,
        height: 2,
        arguments: {
          title: "Power supply",
          query: query("battery", QUERIES.battery),
          valueMappings: {
            mappings: [
              { match: "Value", value: "0", text: "On mains", color: GREEN },
              { match: "Value", value: "1", text: "On battery", color: ORANGE },
            ],
            isValueShown: true,
          },
        },
      }),
      place(DashboardChartComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.throughput,
        top: 2,
        left: 6,
        width: 6,
        height: 3,
        arguments: {
          chartTitle: "Core uplink, in use",
          chartType: "Line",
          metricQueryConfigs: [metricQuery(`${UTILIZATION}.uplink`)],
          statusMonitorId: MONITOR_ID,
        },
      }),
      place(DashboardDataSourceChartComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.latency,
        top: 5,
        left: 6,
        width: 6,
        height: 3,
        arguments: {
          chartTitle: "Latency to the core",
          chartType: "Line",
          unit: "ms",
          queries: [query("latency", QUERIES.latency)],
          statusMonitorId: MONITOR_ID,
        },
      }),
      place(DashboardTableComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.ports,
        top: 4,
        left: 0,
        width: 6,
        height: 4,
        arguments: {
          tableTitle: "Interfaces",
          groupByAttributes: [{ key: "interface", header: "Interface" }],
          columns: [
            {
              id: "inUse",
              variable: "a",
              header: "In use",
              kind: "Metric",
              showAsColumn: true,
              metricName: UTILIZATION,
              aggregation: "Max",
              decimals: 1,
              valueMappings: UTILIZATION_MAPPINGS,
            },
          ],
          maxRows: 25,
        },
      }),
      place(DashboardDataSourceTableComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.links,
        top: 8,
        left: 0,
        width: 6,
        height: 4,
        arguments: {
          tableTitle: "Links by site",
          query: query("links", QUERIES.links),
          columns: [
            { key: "interface", header: "Port" },
            { key: "device" },
            { key: "site", isHidden: true },
            {
              key: "value",
              header: "In use",
              unit: "%",
              decimals: 1,
              valueMappings: UTILIZATION_MAPPINGS,
            },
            { key: "timestamp", isHidden: true },
          ],
          sort: "site:asc",
        },
      }),
      place(DashboardDataSourceTableComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.saved,
        top: 8,
        left: 6,
        width: 6,
        height: 4,
        arguments: {
          tableTitle: "Saved before",
          query: query("saved", QUERIES.links),
        },
      }),
      place(DashboardDataSourceTableComponentUtil.getDefaultComponent(), {
        id: PORT_WIDGETS.fresh,
        top: 12,
        left: 0,
        width: 6,
        height: 4,
        arguments: {
          tableTitle: "Added now",
          query: query("fresh", QUERIES.links),
          columns: [],
        },
      }),
    ],
    heightInDashboardUnits: 16,
    timeRange: "Past 1 Hour",
  };
};

/*
 * The board as the server sends it to a visitor of the public page: a hidden
 * column, a sort that goes by one, and which monitor a widget follows are not
 * in it.
 */
export const buildPublicPortsConfig = () => {
  const config = buildPortsConfig();

  for (const component of config.components) {
    const { columns, sort, statusMonitorId } = component.arguments;

    if (statusMonitorId) {
      component.arguments.statusMonitorId = "followed";
    }

    if (String(component.componentId) !== PORT_WIDGETS.links) {
      continue;
    }

    const hidden = columns.filter((column) => {
      return column.isHidden;
    });

    component.arguments.columns = columns.filter((column) => {
      return !column.isHidden;
    });

    if (
      hidden.some((column) => {
        return sort.startsWith(`${column.key}:`);
      })
    ) {
      delete component.arguments.sort;
    }
  }

  return config;
};

const MINUTE = 60 * 1000;

/*
 * A metric's points across the last hour, one a minute, oldest first: the
 * interface's reading, a little up and down around it (an average of the
 * hour is the reading itself), or by interface for the table.
 */
export const portPointsFor = (data) => {
  const points = [];
  const minutes = Math.floor((data.end - data.start) / MINUTE);
  const names = Array.isArray(data.groupByAttributeKeys)
    ? data.groupByAttributeKeys
    : [];

  if (data.metricName === UTILIZATION && names.includes("interface")) {
    for (const [name, value] of Object.entries(PORT_READINGS)) {
      points.push({
        time: data.end - MINUTE,
        value: value === null ? 0 : value,
        attributes: { interface: name },
        isMissing: value === null,
      });
    }

    return points.filter((point) => {
      return !point.isMissing;
    });
  }

  const reading = PORT_READINGS[data.metricName.slice(UTILIZATION.length + 1)];

  if (reading === null || reading === undefined) {
    return points;
  }

  // Up and down in pairs, so that they even out; an interface down is still.
  const sway = reading > 100 ? 0 : 6;

  for (let index = 0; index < minutes; index++) {
    const pair = Math.sin((Math.floor(index / 2) * Math.PI) / 5);

    points.push({
      time: data.start + index * MINUTE,
      value: reading + (index % 2 === 0 ? 1 : -1) * sway * pair,
    });
  }

  return points;
};

const LONG_DEVICE = "fw-edge-02-standby-power-supply-monitoring-eu-west-1";
const uplinkDevice =
  new URLSearchParams(window.location.search).get("names") === "long"
    ? LONG_DEVICE
    : "fw-edge-02";

// `max by (device, interface, site) (…)`, as the server shapes its answer.
const LINKS = [
  ["fw-edge-01", "wan1", "Madrid", 42.4231],
  ["fw-edge-01", "wan2", "Berlin", 88.1999],
  ["fw-core-01", "dmz", "Madrid", 101],
  ["fw-core-01", "guest", "Berlin", null],
  [uplinkDevice, "uplink", "Athens", 97.05],
];

export const portsQueryAnswer = (data) => {
  if (data.query === QUERIES.links) {
    return {
      columns: [
        { key: "device", title: "device", type: "Text" },
        { key: "interface", title: "interface", type: "Text" },
        { key: "site", title: "site", type: "Text" },
        { key: "value", title: "value", type: "Number" },
        {
          key: "timestamp",
          title: "timestamp",
          type: "Date",
          isQueryTime: true,
        },
      ],
      rows: LINKS.map(([device, name, site, value]) => {
        return {
          device,
          interface: name,
          site,
          value,
          timestamp: new Date(data.now).toISOString(),
        };
      }),
      truncated: false,
    };
  }

  const series =
    data.query === QUERIES.battery
      ? [[{}, 1, 0]]
      : [
          [{ device: "fw-edge-01" }, 18, 6],
          [{ device: "fw-core-01" }, 9, 3],
        ];
  const points = [];

  for (const [attributes, level, sway] of series) {
    for (let index = 0; index < 60; index++) {
      points.push({
        timestamp: new Date(data.now - (60 - index) * MINUTE).toISOString(),
        value: level + sway * Math.sin(index / 6),
        attributes,
      });
    }
  }

  return { data: points, truncated: false };
};

/*
 * A widget's own query, as the server answers a visitor of the public page:
 * the rows in the visitor's order, or in the widget's, and only the columns
 * that its table draws.
 */
export const publicPortsQueryAnswer = (data) => {
  const component = buildPortsConfig().components.find((candidate) => {
    return String(candidate.componentId) === data.componentId;
  });
  const settings = component && component.arguments;

  if (!settings || !(settings.query || settings.queries)) {
    return null;
  }

  const answer = portsQueryAnswer({
    query: (settings.query || settings.queries[0]).query,
    now: data.now,
  });

  if (!answer.columns) {
    return answer;
  }

  const settingOf = (key) => {
    return (settings.columns || []).find((column) => {
      return column.key === key;
    });
  };
  const columns = answer.columns.filter((column) => {
    const setting = settingOf(column.key);

    return setting
      ? !setting.isHidden
      : !settings.columns || !column.isQueryTime;
  });
  const sort = data.sort || settings.sort;
  const rows = [...answer.rows];

  if (sort) {
    const [key, direction] = sort.split(":");

    rows.sort((left, right) => {
      return (
        (left[key] < right[key] ? -1 : left[key] > right[key] ? 1 : 0) *
        (direction === "desc" ? -1 : 1)
      );
    });
  }

  return {
    ...answer,
    columns,
    rows: rows.map((row) => {
      return Object.fromEntries(
        columns.map((column) => {
          return [column.key, row[column.key]];
        }),
      );
    }),
  };
};

/*
 * The status of the one monitor the widgets follow, as a read of the monitors
 * that are not operational answers it: none while it is operational.
 */
export const followedMonitorStatus = (state) => {
  return state === "down" ? { name: "Offline", color: "#e03131" } : null;
};
