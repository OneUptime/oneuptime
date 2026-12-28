import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  HOST_METRIC_DESCRIPTIONS,
  HostMetric,
} from "../../FeatureSet/Dashboard/src/Components/MetricDescriptions/HostMetricDescriptions";

/*
 * Every metric on the Host pages carries a small (i) that explains it: the
 * overview's tiles, charts, Filesystems columns (HostFilesystemsTable, the
 * product's table the overview draws them in) and cached process count;
 * a process's tiles and charts; a Windows service's and a systemd unit's
 * tiles and timeline; and the metric columns of the three lists.
 *
 * The App suite runs in plain Node with no renderer and App/tsconfig.json
 * excludes FeatureSet/Dashboard, so these pin the wiring by reading the
 * sources (the render tests live in Common/Tests/App/Dashboard/Host*).
 * Comments are stripped and whitespace squashed first, so a Prettier reflow
 * or a rationale comment cannot make a test pass or fail.
 */

const HOST_VIEW_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Pages",
  "Host",
  "View",
);

const IMPORT_LINE: string =
  'import { HOST_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/HostMetricDescriptions";';
const TOOLTIP_IMPORT: string =
  'import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";';
// A title's (i) after its last word (WordsWithInfoTooltip, #8044).
const WORDS_WITH_INFO_IMPORT: string =
  'import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";';
// A chart card's title, in the reader's words, with its (i).
const CHART_TITLE_WITH_INFO: string =
  '<WordsWithInfoTooltip className="min-w-0 text-xs font-medium text-gray-500 uppercase tracking-wider" text={translator.translateText(params.title) || params.title} label={params.title} description={params.description} />';
const REFERENCE_PATTERN: RegExp = /HOST_METRIC_DESCRIPTIONS\.([A-Za-z]+)/g;
const TITLE_ATTRIBUTE: RegExp = /title="([^"]+)"/;
/*
 * A tile's title, as the page hands it: English (title="CPU"), which the
 * tile draws in the reader's words (GoldenMetricTile).
 */
const TRANSLATED_TITLE_ATTRIBUTE: RegExp = /title="([^"]+)"/;
const TITLE_PROPERTY: RegExp = /title: "([^"]+)"/;
const DESCRIPTION_ATTRIBUTE: RegExp =
  /description=\{HOST_METRIC_DESCRIPTIONS\.([A-Za-z]+)\}/;
const DESCRIPTION_PROPERTY: RegExp =
  /description: HOST_METRIC_DESCRIPTIONS\.([A-Za-z]+),/;
const HEADER_TOOLTIP_PROPERTY: RegExp =
  /headerTooltip: HOST_METRIC_DESCRIPTIONS\.([A-Za-z]+),/;
const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT: RegExp = /(^|[^:])\/\/[^\n]*/g;
const WHITESPACE_RUN: RegExp = /\s+/g;

function squash(text: string): string {
  return text.replace(WHITESPACE_RUN, " ");
}

function stripComments(text: string): string {
  return text.replace(BLOCK_COMMENT, " ").replace(LINE_COMMENT, "$1");
}

function readRaw(file: string): string {
  return fs.readFileSync(path.join(HOST_VIEW_DIR, file), "utf8");
}

function readCode(file: string): string {
  return squash(stripComments(readRaw(file)));
}

// The overview's Filesystems, drawn by the product's table (Components/Host).
const FILESYSTEMS_FILE: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
  "Host",
  "HostFilesystemsTable.tsx",
);
// The shared storage bar's Used, then Free and Size (#9647), in column order.
const FILESYSTEMS_KEYS: Array<HostMetric> = [
  "filesystemUtilization",
  "filesystemFree",
  "filesystemSize",
];

function readFilesystemsCode(): string {
  return squash(stripComments(fs.readFileSync(FILESYSTEMS_FILE, "utf8")));
}

function between(source: string, from: string, to: string): string {
  const start: number = source.indexOf(from);

  if (start < 0) {
    throw new Error(`Expected the source to contain "${from}".`);
  }

  const end: number = source.indexOf(to, start + from.length);

  if (end < 0) {
    throw new Error(`Expected "${to}" after "${from}".`);
  }

  return source.slice(start, end + to.length);
}

function countOf(source: string, needle: string): number {
  return source.split(needle).length - 1;
}

/*
 * Each self-closing JSX element `<Tag ... />`. None of the props these pages
 * pass to a tile contains "/>", so the first one closes the element.
 */
function elements(code: string, tag: string): Array<string> {
  const found: Array<string> = [];
  let from: number = code.indexOf(`<${tag} `);

  while (from >= 0) {
    const end: number = code.indexOf("/>", from);

    expect(end).toBeGreaterThan(from);
    found.push(code.slice(from, end + 2));
    from = code.indexOf(`<${tag} `, end);
  }

  return found;
}

// Each `renderChartCard({ ... })` call, up to its closing `})`.
function chartCardCalls(code: string): Array<string> {
  const found: Array<string> = [];
  let from: number = code.indexOf("renderChartCard({");

  while (from >= 0) {
    const end: number = code.indexOf("})", from);

    expect(end).toBeGreaterThan(from);
    found.push(code.slice(from, end + 2));
    from = code.indexOf("renderChartCard({", end);
  }

  return found;
}

function titleAndKey(
  element: string,
  titlePattern: RegExp,
  keyPattern: RegExp,
): [string, string] {
  const title: RegExpMatchArray | null = element.match(titlePattern);
  const key: RegExpMatchArray | null = element.match(keyPattern);

  return [title ? title[1]! : "(no title)", key ? key[1]! : "(no description)"];
}

/*
 * An (i) is a <button>; a button inside another button or a link is invalid
 * HTML and steals the outer control's click. Walk the source and make sure
 * no InfoTooltip opens while a <button>, <Link> or <a> is still open.
 */
function tooltipsNestedInInteractive(code: string): number {
  const token: RegExp = /<(\/?)(button|Link|a|InfoTooltip)\b([^>]*?)(\/?)>/g;
  let open: number = 0;
  let nested: number = 0;
  let match: RegExpExecArray | null = token.exec(code);

  while (match) {
    const closing: boolean = match[1] === "/";
    const name: string = match[2]!;
    const selfClosing: boolean = match[4] === "/";

    if (name === "InfoTooltip") {
      if (open > 0) {
        nested++;
      }
    } else if (closing) {
      open--;
    } else if (!selfClosing) {
      open++;
    }

    match = token.exec(code);
  }

  return nested;
}

// The Hosts list lives one level up, in Pages/Host/Hosts.tsx.
const HOSTS_LIST_FILE: string = path.join("..", "Hosts.tsx");
const HOSTS_LIST_IMPORT: string =
  'import { HOST_METRIC_DESCRIPTIONS } from "../../Components/MetricDescriptions/HostMetricDescriptions";';
const HOSTS_LIST_KEYS: Array<HostMetric> = [
  "hostListStatus",
  "hostListCpu",
  "hostListMemory",
  "hostListDisk",
];

const PAGES: Array<string> = [
  "Overview.tsx",
  "ProcessView.tsx",
  "ServiceView.tsx",
  "SystemdUnitView.tsx",
  "Processes.tsx",
  "Services.tsx",
  "SystemdUnits.tsx",
];

const KEYS_BY_PAGE: Record<string, Array<HostMetric>> = {
  "Overview.tsx": [
    "hostHealth",
    "cpu",
    "memory",
    "filesystem",
    "loadAverage",
    "processes",
    "battery",
    "temperature",
    "availabilityChart",
    "cpuChart",
    "memoryChart",
    "diskSpaceChart",
    "networkChart",
    "batteryChart",
    "temperatureChart",
    "booted",
    "processCountCached",
  ],
  "ProcessView.tsx": [
    "processCpu",
    "processMemoryRss",
    "processVirtualMemory",
    "processThreads",
    "processCpuChart",
    "processMemoryRssChart",
    "processDiskIoChart",
  ],
  "ServiceView.tsx": [
    "serviceCurrentStatus",
    "serviceAvailability",
    "serviceStartupMode",
    "serviceStateChanges",
    "serviceStatusTimeline",
  ],
  "SystemdUnitView.tsx": [
    "unitCurrentState",
    "unitAvailability",
    "unitType",
    "unitStateChanges",
    "unitStateTimeline",
  ],
  "Processes.tsx": ["processListCpu", "processListMemory"],
  "Services.tsx": ["serviceListStartup", "serviceListStatus"],
  "SystemdUnits.tsx": ["unitListType", "unitListState"],
};

describe("every Host description is shown, once, on the page it describes", () => {
  test.each(PAGES)("%s imports the Host descriptions", (page: string) => {
    expect(readRaw(page)).toContain(IMPORT_LINE);
  });

  test.each(PAGES)(
    "%s references exactly its own keys, in page order",
    (page: string) => {
      const code: string = readCode(page);
      const referenced: Array<string> = Array.from(
        code.matchAll(REFERENCE_PATTERN),
      ).map((match: RegExpMatchArray): string => {
        return match[1]!;
      });

      expect(referenced).toEqual(KEYS_BY_PAGE[page]);
    },
  );

  test("the overview's Filesystems table references exactly its own keys, in column order", () => {
    const referenced: Array<string> = Array.from(
      readFilesystemsCode().matchAll(REFERENCE_PATTERN),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(referenced).toEqual(FILESYSTEMS_KEYS);
  });

  test("the pages between them reference every key of the record", () => {
    const all: Array<string> = [
      ...Object.values(KEYS_BY_PAGE).flat(),
      ...HOSTS_LIST_KEYS,
      ...FILESYSTEMS_KEYS,
    ];

    expect([...all].sort()).toEqual(
      Object.keys(HOST_METRIC_DESCRIPTIONS).sort(),
    );
    expect(new Set(all).size).toBe(all.length);
  });

  test.each(PAGES)(
    "%s never nests an (i) inside a button or a link",
    (page: string) => {
      expect(tooltipsNestedInInteractive(readCode(page))).toBe(0);
    },
  );

  test("the nesting check itself catches a nested (i)", () => {
    expect(
      tooltipsNestedInInteractive(
        '<Link to={r}><span>CPU</span><InfoTooltip label="CPU" text={t} /></Link>',
      ),
    ).toBe(1);
    expect(
      tooltipsNestedInInteractive(
        '<button type="button">CPU</button><InfoTooltip label="CPU" text={t} />',
      ),
    ).toBe(0);
  });
});

describe("Host overview", () => {
  const code: string = readCode("Overview.tsx");

  test("uses the shared GoldenMetricTile, not a local copy", () => {
    expect(code).toContain(
      'import GoldenMetricTile, { GoldenMetricTileTone, tileColorClasses, } from "../../../Components/Infrastructure/GoldenMetricTile";',
    );
    expect(code).not.toContain("const MetricTile");
    expect(code).not.toContain("<MetricTile ");
    expect(code).not.toContain("interface MetricTileProps");
  });

  test("every tile carries the description for its own title", () => {
    const tiles: Array<[string, string]> = elements(
      code,
      "GoldenMetricTile",
    ).map((tile: string): [string, string] => {
      return titleAndKey(
        tile,
        TRANSLATED_TITLE_ATTRIBUTE,
        DESCRIPTION_ATTRIBUTE,
      );
    });

    expect(tiles).toEqual([
      ["CPU", "cpu"],
      ["Memory", "memory"],
      ["Filesystem", "filesystem"],
      ["Load avg (1m)", "loadAverage"],
      ["Processes", "processes"],
      ["Battery", "battery"],
      ["Temperature", "temperature"],
    ]);
  });

  test("the hero's health pill carries its (i)", () => {
    // The shared pill (ResourceHealthPill), which opens why when it is not Healthy.
    const pill: string = between(
      code,
      "<ResourceHealthPill",
      "text={HOST_METRIC_DESCRIPTIONS.hostHealth}",
    );

    expect(pill).toContain('testId="host-hero-health"');
    /*
     * Its dialog answers "what failed?": a failed systemd unit's row there
     * adds systemd's result, exit status and lines (isDetailed, #10129).
     */
    expect(pill).toContain("items={getAttentionItems(host, true)}");
    expect(pill).toContain('<InfoTooltip label="Host Health"');
  });

  test("the Needs attention card lists the same rows, without the pill's dialog's detail", () => {
    expect(code).toContain(
      '<NeedsAttentionCard testId="host-needs-attention" items={getAttentionItems(host)}',
    );
  });

  test("the Details card says when the host booted, with its caption", () => {
    // A Details fact is named by its model field (#5535's one Details card).
    const field: string = between(
      code,
      "field: { bootedAt: true, },",
      "fieldType:",
    );

    expect(field).toContain('title: "Booted"');
    expect(field).toContain("description: HOST_METRIC_DESCRIPTIONS.booted,");
  });

  test("every chart card passes the description for its own title", () => {
    const charts: Array<[string, string]> = chartCardCalls(code).map(
      (call: string): [string, string] => {
        return titleAndKey(call, TITLE_PROPERTY, DESCRIPTION_PROPERTY);
      },
    );

    expect(charts).toEqual([
      ["Availability", "availabilityChart"],
      ["CPU", "cpuChart"],
      ["Memory", "memoryChart"],
      ["Disk space", "diskSpaceChart"],
      ["Network", "networkChart"],
      ["Battery", "batteryChart"],
      ["Temperature", "temperatureChart"],
    ]);
  });

  test("renderChartCard draws the (i) in the skeleton AND the loaded card", () => {
    const definition: string = between(
      code,
      "const renderChartCard:",
      "const renderCharts:",
    );
    const skeleton: string = between(
      definition,
      "if (!chartWindow) {",
      "animate-pulse",
    );
    const loaded: string = definition.slice(
      definition.indexOf("const xAxis: ChartXAxis"),
    );

    expect(definition).toContain("description?: string;");
    expect(countOf(skeleton, CHART_TITLE_WITH_INFO)).toBe(1);
    expect(countOf(loaded, CHART_TITLE_WITH_INFO)).toBe(1);
    expect(definition).not.toContain("<InfoTooltip");
  });

  test("the loaded chart header keeps the uptime badge after the (i)", () => {
    const definition: string = between(
      code,
      "const xAxis: ChartXAxis",
      "<LineChartElement",
    );

    expect(definition.indexOf(CHART_TITLE_WITH_INFO)).toBeGreaterThanOrEqual(0);
    expect(definition.indexOf(CHART_TITLE_WITH_INFO)).toBeLessThan(
      definition.indexOf("{params.headerExtra ?? null}"),
    );
  });

  test("the Filesystems table explains its three metric columns", () => {
    /*
     * Drawn by the product's table (HostFilesystemsTable): a column's (i)
     * is its headerTooltip, which the table's header cell draws beside the
     * column's name - and a phone's card beside the field's.
     */
    const table: string = readFilesystemsCode();
    const used: string = between(table, 'title: "Used",', "getElement:");
    const free: string = between(
      table,
      'title: "Free (storage space)",',
      "getElement:",
    );
    const size: string = between(table, 'title: "Size",', "getElement:");

    expect(used).toMatch(HEADER_TOOLTIP_PROPERTY);
    expect(used).toContain(
      "headerTooltip: HOST_METRIC_DESCRIPTIONS.filesystemUtilization,",
    );
    expect(free).toContain(
      "headerTooltip: HOST_METRIC_DESCRIPTIONS.filesystemFree,",
    );
    expect(size).toContain(
      "headerTooltip: HOST_METRIC_DESCRIPTIONS.filesystemSize,",
    );
    // Mount, Type and Device are names, not metrics.
    expect(countOf(table, "headerTooltip:")).toBe(3);

    // The overview draws the table, and no table of its own.
    expect(code).toContain("<HostFilesystemsTable");
    expect(code).not.toContain("<thead");
  });

  test("the cached process count carries its caption", () => {
    const field: string = between(
      code,
      "field: { processCount: true, },",
      "fieldType: FieldType.Element,",
    );

    expect(field).toContain('title: "Process Count (cached)"');
    expect(field).toContain(
      "description: HOST_METRIC_DESCRIPTIONS.processCountCached,",
    );
  });

  test("the cached process count is written in the reader's digits", () => {
    const element: string = between(
      code,
      "field: { processCount: true, },",
      "field: { agentVersion: true, },",
    );

    expect(element).toContain(
      "translator.formatNumber(Number(item.processCount))",
    );
    expect(element).toContain("<EmptyValue />");
  });

  test("imports the (i) it draws", () => {
    expect(readRaw("Overview.tsx")).toContain(TOOLTIP_IMPORT);
    expect(readRaw("Overview.tsx")).toContain(WORDS_WITH_INFO_IMPORT);
  });
});

describe("Host process view", () => {
  const code: string = readCode("ProcessView.tsx");

  test("uses the shared GoldenMetricTile, not a local copy", () => {
    expect(code).not.toContain("const MetricTile");
    expect(code).not.toContain("<MetricTile ");
    expect(code).toContain("tileColorClasses[params.iconColor]");
  });

  test("every tile carries the description for its own title", () => {
    const tiles: Array<[string, string]> = elements(
      code,
      "GoldenMetricTile",
    ).map((tile: string): [string, string] => {
      return titleAndKey(tile, TITLE_ATTRIBUTE, DESCRIPTION_ATTRIBUTE);
    });

    expect(tiles).toEqual([
      ["CPU", "processCpu"],
      ["Memory (RSS)", "processMemoryRss"],
      ["Virtual Memory", "processVirtualMemory"],
      ["Threads", "processThreads"],
    ]);
  });

  test("every chart card passes the description for its own title", () => {
    const charts: Array<[string, string]> = chartCardCalls(code).map(
      (call: string): [string, string] => {
        return titleAndKey(call, TITLE_PROPERTY, DESCRIPTION_PROPERTY);
      },
    );

    expect(charts).toEqual([
      ["CPU", "processCpuChart"],
      ["Memory (RSS)", "processMemoryRssChart"],
      ["Disk I/O", "processDiskIoChart"],
    ]);
  });

  test("renderChartCard draws the (i) in the skeleton AND the loaded card", () => {
    const definition: string = between(
      code,
      "const renderChartCard:",
      "const renderCharts:",
    );

    expect(definition).toContain("description?: string;");
    expect(countOf(definition, CHART_TITLE_WITH_INFO)).toBe(2);
    expect(definition).not.toContain("<InfoTooltip");
    expect(definition.indexOf(CHART_TITLE_WITH_INFO)).toBeLessThan(
      definition.indexOf("animate-pulse"),
    );
  });
});

describe.each([
  [
    "ServiceView.tsx",
    [
      ["Current Status", "serviceCurrentStatus"],
      ["Availability", "serviceAvailability"],
      ["Startup Mode", "serviceStartupMode"],
      ["State Changes", "serviceStateChanges"],
    ],
    "Status timeline",
    "serviceStatusTimeline",
  ],
  [
    "SystemdUnitView.tsx",
    [
      ["Current State", "unitCurrentState"],
      ["Availability", "unitAvailability"],
      ["Unit Type", "unitType"],
      ["State Changes", "unitStateChanges"],
    ],
    "State timeline",
    "unitStateTimeline",
  ],
])(
  "%s",
  (
    page: string,
    expectedTiles: Array<Array<string>>,
    timeline: string,
    timelineKey: string,
  ) => {
    const code: string = readCode(page);

    test("StatTile takes a description and draws the (i) beside its title", () => {
      // StatTile is followed by the page's StatusPill / StatePill.
      const tile: string = between(
        code,
        "interface StatTileProps {",
        "Pill: FunctionComponent",
      );

      expect(tile).toContain("description?: string | undefined;");
      // The (i) after the title's last word (WordsWithInfoTooltip, #8044).
      expect(tile).toContain(
        '<WordsWithInfoTooltip className="min-w-0 text-xs font-medium text-gray-500 uppercase tracking-wider" text={translator.translateText(props.title) || props.title} label={props.title} description={props.description} />',
      );
      expect(tile).not.toContain("<InfoTooltip");
    });

    test("every tile carries the description for its own title", () => {
      const tiles: Array<[string, string]> = elements(code, "StatTile").map(
        (tile: string): [string, string] => {
          return titleAndKey(tile, TITLE_ATTRIBUTE, DESCRIPTION_ATTRIBUTE);
        },
      );

      expect(tiles).toEqual(expectedTiles);
    });

    test("the timeline heading (the chart has no card title) carries its (i)", () => {
      const heading: string = between(
        code,
        '<h2 className="min-w-0 text-sm font-semibold text-gray-900"> <WordsWithInfoTooltip',
        "</h2>",
      );

      // The heading's words, then its (i) after the last of them (#8044).
      expect(heading).toContain(
        `text={ translator.translateText("${timeline}") || "${timeline}" }`,
      );
      expect(heading).toContain(`label="${timeline}"`);
      expect(heading).toContain(
        `description={HOST_METRIC_DESCRIPTIONS.${timelineKey}}`,
      );
    });

    test("imports the (i) it draws", () => {
      expect(readRaw(page)).toContain(WORDS_WITH_INFO_IMPORT);
    });
  },
);

describe.each([
  [
    "Processes.tsx",
    [
      ["CPU", "processListCpu"],
      ["Memory", "processListMemory"],
    ],
  ],
  [
    "Services.tsx",
    [
      ["Startup", "serviceListStartup"],
      ["Status", "serviceListStatus"],
    ],
  ],
  [
    "SystemdUnits.tsx",
    [
      ["Type", "unitListType"],
      ["State", "unitListState"],
    ],
  ],
])("%s list columns", (page: string, expected: Array<Array<string>>) => {
  const code: string = readCode(page);
  const columns: string = between(
    code,
    "const tableColumns:",
    "const actionButtons:",
  );

  test("each metric column carries a header tooltip for its own title", () => {
    const withTooltip: Array<[string, string]> = columns
      .split("{ title: ")
      .slice(1)
      .map((column: string): string => {
        return `title: ${column}`;
      })
      .filter((column: string): boolean => {
        return column.includes("headerTooltip:");
      })
      .map((column: string): [string, string] => {
        return titleAndKey(column, TITLE_PROPERTY, HEADER_TOOLTIP_PROPERTY);
      });

    expect(withTooltip).toEqual(expected);
  });

  test("name columns and the actions column get no tooltip", () => {
    expect(countOf(columns, "headerTooltip:")).toBe(expected.length);
  });

  test("header tooltips go through the shared Table, not a hand-drawn (i)", () => {
    expect(code).not.toContain("<InfoTooltip");
  });
});

describe("Hosts list (Pages/Host/Hosts.tsx)", () => {
  const code: string = readCode(HOSTS_LIST_FILE);
  const columns: string = between(code, "columns={[", "onViewPage=");

  // Each `{ field: {...}, title: "...", ... }` column, split on its field.
  function column(title: string): string {
    const found: Array<string> = columns
      .split("{ field: {")
      .slice(1)
      .filter((block: string): boolean => {
        return block.includes(`title: "${title}",`);
      });

    expect(found).toHaveLength(1);
    return found[0]!;
  }

  test("imports the Host descriptions by its own relative path", () => {
    expect(readRaw(HOSTS_LIST_FILE)).toContain(HOSTS_LIST_IMPORT);
  });

  test("references exactly the Hosts list keys", () => {
    const referenced: Array<string> = Array.from(
      code.matchAll(REFERENCE_PATTERN),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(referenced).toEqual(HOSTS_LIST_KEYS);
  });

  test.each([
    ["Status", "hostListStatus"],
    ["CPU", "hostListCpu"],
    ["Memory", "hostListMemory"],
    ["Disk", "hostListDisk"],
  ])(
    "the %s column carries its header tooltip",
    (title: string, key: string) => {
      expect(column(title)).toContain(
        `headerTooltip: HOST_METRIC_DESCRIPTIONS.${key},`,
      );
    },
  );

  test("the Status, CPU, Memory and Disk cells read what the host last reported", () => {
    const selectMore: string = between(code, "selectMoreFields={{", "}}");

    expect(column("Status")).toContain(
      "<HostStatusCell host={item} now={now} />",
    );
    expect(column("CPU")).toContain(
      '<HostUsageCell host={item} kind="cpu" now={now} />',
    );
    expect(column("Memory")).toContain(
      '<HostUsageCell host={item} kind="memory" now={now} />',
    );
    expect(column("Disk")).toContain(
      '<HostUsageCell host={item} kind="disk" now={now} />',
    );
    // The readings the descriptions describe, and what they are a share of.
    for (const field of [
      "cpuCores",
      "totalMemoryBytes",
      "latestCpuPercent",
      "latestMemoryPercent",
      "latestSwapPercent",
      "latestDiskPercent",
      "latestDiskMountpoint",
      "latestInodesPercent",
      "latestInodesMountpoint",
      "latestLoadAverage15m",
      "failedSystemdUnitCount",
      "failedSystemdUnits",
      "readingsUpdatedAt",
      "lastSeenAt",
      "createdAt",
      "collectorRegisteredAt",
    ]) {
      expect(selectMore).toContain(`${field}: true,`);
    }
  });

  test("name, network, collector and ownership columns stay plain", () => {
    for (const title of [
      "Name",
      "IP Address",
      "Collector",
      "Last Seen",
      "Labels",
      "Owners",
    ]) {
      expect({
        title,
        tooltip: column(title).includes("headerTooltip"),
      }).toEqual({ title, tooltip: false });
    }
    expect(countOf(columns, "headerTooltip:")).toBe(4);
  });

  test("the header tooltip goes through ModelTable, not a hand-drawn (i)", () => {
    expect(code).not.toContain("<InfoTooltip");
    expect(tooltipsNestedInInteractive(code)).toBe(0);
  });
});
