import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { formatHealthDateTime } from "./HealthTime";
import {
  InstallationHealthState,
  readInstallationHealth,
} from "./InstallationHealthSummary";
import { ReleaseLine } from "./Versions";
import GlobalProbeStatusElement, {
  GlobalProbeStatus,
  getGlobalProbeStatus,
} from "../../Components/Probe/GlobalProbeStatus";
import Probe from "Common/Models/DatabaseModels/Probe";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { Gray500, Green, Red } from "Common/Types/BrandColors";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ComponentVersionsUtil, {
  ComponentRelease,
} from "Common/Types/InstallationHealth/ComponentVersions";
import { InstallationHealthFinding } from "Common/Types/InstallationHealth/InstallationHealth";
import InstallationFleetUtil, {
  FleetGlobalProbe,
  FleetGlobalRunner,
  FleetProbeLoad,
  InstallationFleet,
} from "Common/Types/InstallationHealth/InstallationFleet";
import { JSONObject } from "Common/Types/JSON";
import { ProbeAutoscaler } from "Common/Types/Probe/ProbeDeployment";
import {
  RunnerLiveStatus,
  getRunnerLiveStatus,
} from "Common/Types/Runner/RunnerLiveStatus";
import { PluralTemplate, translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import {
  formatFeedTimeAgo,
  getFeedClock,
} from "Common/UI/Components/Feed/FeedTime";
import Link from "Common/UI/Components/Link/Link";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * THE FLEET (#12966), first on OneUptime Health > Global Probes (#13563):
 * every global probe and global Runner in one table, on every edition
 * (Types/InstallationHealth/InstallationFleet says what each row holds, and
 * why).
 *
 * Above the table, how many of each are connected, how many probes are
 * behind, and how many run another release than this server. On each row,
 * the findings of OneUptime Health that name it, each opening the
 * overview, where it is said with its fix.
 */

export const FLEET_API_ROUTE: string = "/admin/health/fleet";

export const FLEET_COPY: {
  title: string;
  description: string;
  name: string;
  status: string;
  release: string;
  replicas: string;
  needsAttention: string;
  globalProbe: string;
  globalRunner: string;
  lastReported: string;
  autoscaler: string;
  autoscalerUpTo: string;
  monitorSlots: string;
  syntheticSlots: string;
  devicePollSlots: string;
  none: string;
  notRead: string;
  probesNotRead: string;
  runnersNotRead: string;
  loadFailed: string;
  recheck: string;
  checkedAt: string;
} = {
  title: translationKey("Fleet"),
  description: translationKey(
    "Every global probe and global Runner: whether it is connected, its release, when it was last seen, and how busy a probe's replicas are.",
  ),
  name: translationKey("Name"),
  status: translationKey("Status"),
  release: translationKey("Release"),
  replicas: translationKey("Replicas"),
  needsAttention: translationKey("Needs attention"),
  globalProbe: translationKey("Global probe"),
  globalRunner: translationKey("Global Runner"),
  // Under the status: "Last reported 2 minutes ago".
  lastReported: translationKey("Last reported {{time}}"),
  autoscaler: translationKey("Scaled by {{autoscaler}}"),
  autoscalerUpTo: translationKey("Scaled by {{autoscaler}}, up to {{max}}"),
  monitorSlots: translationKey("Checks: {{used}} of {{total}}"),
  syntheticSlots: translationKey("Browser checks: {{used}} of {{total}}"),
  devicePollSlots: translationKey("Device polls: {{used}} of {{total}}"),
  none: translationKey("No global probe or global Runner yet."),
  notRead: translationKey(
    "PostgreSQL could not be read, so these cannot be listed.",
  ),
  probesNotRead: translationKey("The global probes could not be read."),
  runnersNotRead: translationKey("The global Runners could not be read."),
  loadFailed: translationKey("The fleet could not be read."),
  recheck: translationKey("Re-check"),
  checkedAt: translationKey("Checked {{time}}"),
};

// The counts the page says, each in the plural forms of the reader's language.
export const FLEET_COUNTS: {
  probesConnected: PluralTemplate;
  probesBehind: PluralTemplate;
  runnersConnected: PluralTemplate;
  onAnotherRelease: PluralTemplate;
  replicasReporting: PluralTemplate;
  replicasInTrouble: PluralTemplate;
  resultsDropped: PluralTemplate;
} = {
  probesConnected: {
    one: "{{connected}} of {{count}} global probe connected",
    other: "{{connected}} of {{count}} global probes connected",
  },
  probesBehind: {
    one: "{{count}} behind",
    other: "{{count}} behind",
  },
  runnersConnected: {
    one: "{{connected}} of {{count}} global Runner connected",
    other: "{{connected}} of {{count}} global Runners connected",
  },
  onAnotherRelease: {
    one: "{{count}} on another release than this server",
    other: "{{count}} on another release than this server",
  },
  replicasReporting: {
    one: "{{count}} replica reporting",
    other: "{{count}} replicas reporting",
  },
  replicasInTrouble: {
    one: "{{count}} in trouble",
    other: "{{count}} in trouble",
  },
  resultsDropped: {
    one: "{{count}} result dropped",
    other: "{{count}} results dropped",
  },
};

// How each autoscaler the Helm chart runs a probe with is named.
const AUTOSCALER_NAMES: Readonly<Record<ProbeAutoscaler, string | null>> = {
  [ProbeAutoscaler.Keda]: "KEDA",
  [ProbeAutoscaler.Hpa]: "HPA",
  [ProbeAutoscaler.None]: null,
};

export type FleetState =
  | { kind: "loading" }
  | { kind: "answer"; fleet: InstallationFleet }
  | { kind: "failed"; message: string };

export const readFleet: () => Promise<FleetState> =
  async (): Promise<FleetState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(FLEET_API_ROUTE),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const fleet: InstallationFleet | null = InstallationFleetUtil.readFleet(
        response.data,
      );

      return fleet
        ? { kind: "answer", fleet: fleet }
        : { kind: "failed", message: FLEET_COPY.loadFailed };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

// The times a global probe's status is read from (GlobalProbeStatus).
type FleetProbeTime =
  | "lastAlive"
  | "checksLateSince"
  | "checksLastLateAt"
  | "checksLastLateDueAt"
  | "devicePollsLateSince"
  | "devicePollsLastLateAt"
  | "devicePollsLastLateDueAt";

const FLEET_PROBE_TIMES: ReadonlyArray<FleetProbeTime> = [
  "lastAlive",
  "checksLateSince",
  "checksLastLateAt",
  "checksLastLateDueAt",
  "devicePollsLateSince",
  "devicePollsLastLateAt",
  "devicePollsLastLateDueAt",
];

// A global probe's row as its Probe, for the status Health > Global Probes shows.
export const toProbe: (row: FleetGlobalProbe) => Probe = (
  row: FleetGlobalProbe,
): Probe => {
  const probe: Probe = new Probe();

  probe._id = row.id;
  probe.name = row.name;

  // A time the row does not have stays unset, as on a Probe that never had it.
  for (const time of FLEET_PROBE_TIMES) {
    const value: string | null = row[time];

    if (value) {
      probe[time] = OneUptimeDate.fromString(value);
    }
  }

  return probe;
};

export interface FleetSummary {
  probes: number;
  // Connected, behind or not: a probe behind still reports.
  probesConnected: number;
  probesBehind: number;
  runners: number;
  runnersConnected: number;
  // The probes and Runners on another release than this server.
  onAnotherRelease: number;
}

const isOnAnotherRelease: (
  serverVersion: string,
  version: string | null,
) => boolean = (serverVersion: string, version: string | null): boolean => {
  const release: ComponentRelease = ComponentVersionsUtil.getRelease(
    serverVersion,
    version,
  );

  return (
    release === ComponentRelease.Older || release === ComponentRelease.Newer
  );
};

// What the line above the table counts.
export const getFleetSummary: (
  fleet: InstallationFleet,
  now?: Date,
) => FleetSummary = (
  fleet: InstallationFleet,
  now: Date = OneUptimeDate.getCurrentDate(),
): FleetSummary => {
  const probes: Array<FleetGlobalProbe> = fleet.globalProbes || [];
  const runners: Array<FleetGlobalRunner> = fleet.globalRunners || [];
  const statuses: Array<GlobalProbeStatus> = probes.map(
    (row: FleetGlobalProbe): GlobalProbeStatus => {
      return getGlobalProbeStatus(toProbe(row), now);
    },
  );

  return {
    probes: probes.length,
    probesConnected: statuses.filter((status: GlobalProbeStatus): boolean => {
      return status !== GlobalProbeStatus.Disconnected;
    }).length,
    probesBehind: statuses.filter((status: GlobalProbeStatus): boolean => {
      return status === GlobalProbeStatus.Behind;
    }).length,
    runners: runners.length,
    runnersConnected: runners.filter((row: FleetGlobalRunner): boolean => {
      return getRunnerLiveStatus(row.lastAlive) === RunnerLiveStatus.Connected;
    }).length,
    onAnotherRelease: [...probes, ...runners].filter(
      (row: FleetGlobalProbe | FleetGlobalRunner): boolean => {
        return isOnAnotherRelease(fleet.serverVersion, row.version);
      },
    ).length,
  };
};

// The line above the table: how many of each are connected, are behind, run another release.
export const FleetSummaryLine: FunctionComponent<{
  fleet: InstallationFleet;
}> = (props: { fleet: InstallationFleet }): ReactElement => {
  const translator: Translator = useTranslator();
  const summary: FleetSummary = getFleetSummary(props.fleet);
  const parts: Array<{ testId: string; text: string; isMarked: boolean }> = [];

  // A list that could not be read, or has none, is not counted: never "0 of 0".
  if (summary.probes > 0) {
    parts.push({
      testId: "fleet-summary-probes",
      text: translator.translatePlural(
        FLEET_COUNTS.probesConnected,
        summary.probes,
        { connected: translator.formatNumber(summary.probesConnected) },
      ),
      isMarked: summary.probesConnected < summary.probes,
    });
  }

  if (summary.probesBehind > 0) {
    parts.push({
      testId: "fleet-summary-behind",
      text: translator.translatePlural(
        FLEET_COUNTS.probesBehind,
        summary.probesBehind,
      ),
      isMarked: true,
    });
  }

  if (summary.runners > 0) {
    parts.push({
      testId: "fleet-summary-runners",
      text: translator.translatePlural(
        FLEET_COUNTS.runnersConnected,
        summary.runners,
        { connected: translator.formatNumber(summary.runnersConnected) },
      ),
      isMarked: summary.runnersConnected < summary.runners,
    });
  }

  if (summary.onAnotherRelease > 0) {
    parts.push({
      testId: "fleet-summary-releases",
      text: translator.translatePlural(
        FLEET_COUNTS.onAnotherRelease,
        summary.onAnotherRelease,
      ),
      isMarked: true,
    });
  }

  if (parts.length === 0) {
    return <></>;
  }

  return (
    <ul
      className="flex flex-wrap gap-x-6 gap-y-1 text-sm"
      data-testid="fleet-summary"
    >
      {parts.map(
        (part: { testId: string; text: string; isMarked: boolean }) => {
          return (
            <li
              key={part.testId}
              className={
                part.isMarked
                  ? "font-medium text-amber-700"
                  : "font-medium text-gray-900"
              }
              data-testid={part.testId}
            >
              {part.text}
            </li>
          );
        },
      )}
    </ul>
  );
};

/*
 * When a probe or Runner last reported, under its status (#13563): how
 * long ago, in the reader's language ("Last reported 2 minutes ago"), the
 * moment itself, in the reader's zone and clock, on hover. Nothing for one
 * that never did: its status says Disconnected.
 */
const LastReported: FunctionComponent<{ lastAlive: string | null }> = (props: {
  lastAlive: string | null;
}): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.lastAlive) {
    return <></>;
  }

  const moment: string = formatHealthDateTime(props.lastAlive);
  const ago: string | undefined = formatFeedTimeAgo(
    new Date(props.lastAlive),
    getFeedClock({ language: translator.language }),
  );

  return (
    <p
      className="mt-1 whitespace-nowrap text-xs text-gray-500"
      data-testid="fleet-last-seen"
      title={moment}
    >
      {translator.translateTemplate(FLEET_COPY.lastReported, {
        time: ago || moment,
      })}
    </p>
  );
};

// The findings of OneUptime Health that name a row, each opening the overview.
const NeedsAttention: FunctionComponent<{
  findings: Array<InstallationHealthFinding>;
}> = (props: { findings: Array<InstallationHealthFinding> }): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.findings.length === 0) {
    return <TableEmptyValue />;
  }

  return (
    <ul className="space-y-1" data-testid="fleet-findings">
      {props.findings.map((finding: InstallationHealthFinding) => {
        return (
          <li key={finding.id}>
            <Link
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.HEALTH] as Route,
              )}
              className="text-indigo-600 hover:underline"
            >
              {translator.translateTemplate(finding.title)}
            </Link>
          </li>
        );
      })}
    </ul>
  );
};

// How many of a probe's replicas report, how many are in trouble, and what scales them.
const ProbeReplicas: FunctionComponent<{ probe: FleetGlobalProbe }> = (props: {
  probe: FleetGlobalProbe;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const probe: FleetGlobalProbe = props.probe;
  const autoscaler: string | null = probe.autoscaler
    ? AUTOSCALER_NAMES[probe.autoscaler]
    : null;

  if (probe.replicaCount === 0 && !autoscaler) {
    return <></>;
  }

  return (
    <div className="space-y-0.5" data-testid="fleet-replicas">
      <p className="whitespace-nowrap text-gray-900">
        {translator.translatePlural(
          FLEET_COUNTS.replicasReporting,
          probe.replicaCount,
        )}
      </p>
      {probe.unhealthyReplicaCount > 0 ? (
        <p className="whitespace-nowrap text-amber-700">
          {translator.translatePlural(
            FLEET_COUNTS.replicasInTrouble,
            probe.unhealthyReplicaCount,
          )}
        </p>
      ) : (
        <></>
      )}
      {autoscaler ? (
        <p className="whitespace-nowrap text-xs text-gray-600">
          {probe.maxReplicas
            ? translator.translateTemplate(FLEET_COPY.autoscalerUpTo, {
                autoscaler: autoscaler,
                max: translator.formatNumber(probe.maxReplicas),
              })
            : translator.translateTemplate(FLEET_COPY.autoscaler, {
                autoscaler: autoscaler,
              })}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

interface SlotLine {
  words: string;
  used: number;
  total: number;
}

// Each kind of slot a probe's replicas have; none for a kind they have none of.
const getSlotLines: (load: FleetProbeLoad) => Array<SlotLine> = (
  load: FleetProbeLoad,
): Array<SlotLine> => {
  return [
    {
      words: FLEET_COPY.monitorSlots,
      used: load.monitorSlotsUsed,
      total: load.monitorSlotsTotal,
    },
    {
      words: FLEET_COPY.syntheticSlots,
      used: load.syntheticSlotsUsed,
      total: load.syntheticSlotsTotal,
    },
    {
      words: FLEET_COPY.devicePollSlots,
      used: load.devicePollSlotsUsed,
      total: load.devicePollSlotsTotal,
    },
  ].filter((slot: SlotLine): boolean => {
    return slot.total > 0;
  });
};

// Whether there is anything to say of how busy a probe's replicas are.
const hasLoad: (load: FleetProbeLoad | null) => boolean = (
  load: FleetProbeLoad | null,
): boolean => {
  return Boolean(
    load && (getSlotLines(load).length > 0 || load.resultsDropped > 0),
  );
};

// How busy a probe's replicas are: each kind of slot they have, and the results they dropped.
const ProbeLoad: FunctionComponent<{ load: FleetProbeLoad | null }> = (props: {
  load: FleetProbeLoad | null;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const load: FleetProbeLoad | null = props.load;

  if (!load || !hasLoad(load)) {
    return <></>;
  }

  const slots: Array<SlotLine> = getSlotLines(load);

  return (
    <div className="space-y-0.5" data-testid="fleet-load">
      {slots.map((slot: SlotLine) => {
        return (
          <p
            key={slot.words}
            className={`whitespace-nowrap ${
              slot.used >= slot.total ? "text-amber-700" : "text-gray-900"
            }`}
          >
            {translator.translateTemplate(slot.words, {
              used: translator.formatNumber(slot.used),
              total: translator.formatNumber(slot.total),
            })}
          </p>
        );
      })}
      {load.resultsDropped > 0 ? (
        <p className="whitespace-nowrap text-red-700">
          {translator.translatePlural(
            FLEET_COUNTS.resultsDropped,
            load.resultsDropped,
          )}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

// A global Runner's status, in the words Settings > Global Runners shows it in.
const RunnerStatus: FunctionComponent<{ lastAlive: string | null }> = (props: {
  lastAlive: string | null;
}): ReactElement => {
  const { t } = useTranslation();
  const status: RunnerLiveStatus = getRunnerLiveStatus(props.lastAlive);

  return (
    <Statusbubble
      text={
        status === RunnerLiveStatus.Connected
          ? t("common.connected")
          : status === RunnerLiveStatus.NeverConnected
            ? t("pages.settings.globalRunners.neverConnected")
            : t("common.disconnected")
      }
      // Already in the reader's language.
      isUserContent={true}
      // Grey for a Runner nobody has started yet: it has not failed at anything.
      color={
        status === RunnerLiveStatus.Connected
          ? Green
          : status === RunnerLiveStatus.NeverConnected
            ? Gray500
            : Red
      }
      shouldAnimate={status === RunnerLiveStatus.Connected}
    />
  );
};

/*
 * A probe's replicas, then how busy they are, in one cell (#13563); the
 * dash when it has neither.
 */
const ProbeReplicasAndLoad: FunctionComponent<{
  probe: FleetGlobalProbe;
}> = (props: { probe: FleetGlobalProbe }): ReactElement => {
  const probe: FleetGlobalProbe = props.probe;
  const hasReplicas: boolean =
    probe.replicaCount > 0 ||
    Boolean(probe.autoscaler && AUTOSCALER_NAMES[probe.autoscaler]);

  if (!hasReplicas && !hasLoad(probe.load)) {
    return <TableEmptyValue />;
  }

  return (
    <div className="space-y-2">
      <ProbeReplicas probe={probe} />
      <ProbeLoad load={probe.load} />
    </div>
  );
};

// One global probe or global Runner, as a row of the table.
interface FleetRow {
  id: string;
  name: string;
  kind: string;
  status: ReactElement;
  release: ReactElement;
  lastAlive: string | null;
  replicas: ReactElement;
}

export const FleetTable: FunctionComponent<{
  fleet: InstallationFleet;
  findings: Array<InstallationHealthFinding>;
}> = (props: {
  fleet: InstallationFleet;
  findings: Array<InstallationHealthFinding>;
}): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * Its columns as wide as a person makes them (Common's
   * Table/ColumnResize), as the project's Fleet console's.
   */
  const columns: ResizableColumns = useResizableColumns({
    tableKey: "admin-health-fleet-table",
    columns: [
      { id: "name", cellNumber: 1 },
      { id: "status", cellNumber: 2 },
      { id: "release", cellNumber: 3 },
      { id: "replicas", cellNumber: 4 },
      { id: "needsAttention", cellNumber: 5 },
    ],
  });
  const fleet: InstallationFleet = props.fleet;
  const probeFix: string = ComponentVersionsUtil.getGlobalProbeReleaseFix(
    fleet.installKind,
  );
  // The standalone quickstart updates its global-runner with its own steps (#13059).
  const runnerFix: string = ComponentVersionsUtil.getGlobalRunnerReleaseFix(
    fleet.installKind,
  );

  if (!fleet.globalProbes && !fleet.globalRunners) {
    return (
      <p className="text-sm text-gray-600" data-testid="fleet-not-read">
        {translator.translateTemplate(FLEET_COPY.notRead)}
      </p>
    );
  }

  const rows: Array<FleetRow> = [
    ...(fleet.globalProbes || []).map((probe: FleetGlobalProbe): FleetRow => {
      return {
        id: probe.id,
        name: probe.name,
        kind: FLEET_COPY.globalProbe,
        status: <GlobalProbeStatusElement probe={toProbe(probe)} />,
        release: (
          <ReleaseLine
            serverVersion={fleet.serverVersion}
            version={probe.version}
            fix={probeFix}
            testId="fleet-release"
          />
        ),
        lastAlive: probe.lastAlive,
        replicas: <ProbeReplicasAndLoad probe={probe} />,
      };
    }),
    ...(fleet.globalRunners || []).map(
      (runner: FleetGlobalRunner): FleetRow => {
        return {
          id: runner.id,
          name: runner.name,
          kind: FLEET_COPY.globalRunner,
          status: <RunnerStatus lastAlive={runner.lastAlive} />,
          release: (
            <ReleaseLine
              serverVersion={fleet.serverVersion}
              version={runner.version}
              fix={runnerFix}
              testId="fleet-release"
            />
          ),
          lastAlive: runner.lastAlive,
          replicas: <TableEmptyValue />,
        };
      },
    ),
  ];

  // A list that could not be read is said, never left out as if empty.
  const unread: Array<string> = [
    ...(fleet.globalProbes ? [] : [FLEET_COPY.probesNotRead]),
    ...(fleet.globalRunners ? [] : [FLEET_COPY.runnersNotRead]),
  ];
  const unreadLines: ReactElement = (
    <>
      {unread.map((words: string) => {
        return (
          <p
            key={words}
            className="text-sm text-amber-700"
            data-testid="fleet-part-not-read"
          >
            {translator.translateTemplate(words)}
          </p>
        );
      })}
    </>
  );

  if (rows.length === 0) {
    return unread.length > 0 ? (
      unreadLines
    ) : (
      <p className="text-sm text-gray-600" data-testid="fleet-none">
        {translator.translateTemplate(FLEET_COPY.none)}
      </p>
    );
  }

  const headers: Array<{ id: string; title: string; kind: ColumnWidthKind }> = [
    { id: "name", title: FLEET_COPY.name, kind: ColumnWidthKind.Name },
    { id: "status", title: FLEET_COPY.status, kind: ColumnWidthKind.Whole },
    { id: "release", title: FLEET_COPY.release, kind: ColumnWidthKind.Prose },
    {
      id: "replicas",
      title: FLEET_COPY.replicas,
      kind: ColumnWidthKind.Text,
    },
    {
      id: "needsAttention",
      title: FLEET_COPY.needsAttention,
      kind: ColumnWidthKind.Prose,
    },
  ];

  return (
    <div className="space-y-2">
      {unreadLines}
      <div className="overflow-x-auto">
        {columns.styles}
        <table
          className={`${columns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-sm`}
          data-testid="fleet-table"
          {...columns.tableAttributes}
        >
          <thead>
            <tr>
              {headers.map(
                (header: {
                  id: string;
                  title: string;
                  kind: ColumnWidthKind;
                }) => {
                  const title: string = translator.translateTemplate(
                    header.title,
                  );

                  return (
                    <ResizableHeaderCell
                      key={header.id}
                      scope="col"
                      className="px-3 py-2 text-left text-xs font-medium uppercase tracking-wide text-gray-500"
                      resize={columns.getResize(header.id, title, header.kind)}
                    >
                      <span>{title}</span>
                    </ResizableHeaderCell>
                  );
                },
              )}
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-100">
            {rows.map((row: FleetRow) => {
              return (
                <tr
                  key={row.id}
                  className="align-top"
                  data-testid={`fleet-row-${row.id}`}
                >
                  <td className="px-3 py-2">
                    <p className="whitespace-nowrap font-medium text-gray-900">
                      {row.name}
                    </p>
                    <p className="whitespace-nowrap text-xs text-gray-500">
                      {translator.translateTemplate(row.kind)}
                    </p>
                  </td>
                  <td className="px-3 py-2">
                    {row.status}
                    <LastReported lastAlive={row.lastAlive} />
                  </td>
                  <td className="px-3 py-2">{row.release}</td>
                  <td className="px-3 py-2">{row.replicas}</td>
                  <td className="px-3 py-2">
                    <NeedsAttention
                      findings={InstallationFleetUtil.getFindingsOf(
                        row.id,
                        props.findings,
                      )}
                    />
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
};

export const FleetCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<FleetState>({ kind: "loading" });
  const [findings, setFindings] = useState<Array<InstallationHealthFinding>>(
    [],
  );
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card reads the fleet again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readFleet()
      .then((next: FleetState): void => {
        if (isCurrent) {
          setState(next);
          setIsRechecking(false);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
          setIsRechecking(false);
        }
      });

    /*
     * The findings that name a row, as the overview reads them; none when
     * they cannot be read, so the rows still say what they read.
     */
    readInstallationHealth()
      .then((health: InstallationHealthState): void => {
        if (isCurrent) {
          setFindings(health.kind === "answer" ? health.answer.findings : []);
        }
      })
      .catch((): void => {
        if (isCurrent) {
          setFindings([]);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const handleRecheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  return (
    <Card
      title={FLEET_COPY.title}
      description={FLEET_COPY.description}
      buttons={[
        {
          title: FLEET_COPY.recheck,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.OUTLINE,
          isLoading: isRechecking,
          disabled: state.kind === "loading" || isRechecking,
          onClick: handleRecheck,
        },
      ]}
    >
      <div data-testid="fleet">
        {state.kind === "loading" ? (
          <div data-testid="fleet-skeleton">
            <TableSkeleton rows={3} />
          </div>
        ) : state.kind === "failed" ? (
          <ErrorMessage
            message={state.message}
            whatFailed={translator.translateTemplate(FLEET_COPY.loadFailed)}
            onRefreshClick={handleRecheck}
          />
        ) : (
          <div className="space-y-4">
            <FleetSummaryLine fleet={state.fleet} />
            <FleetTable fleet={state.fleet} findings={findings} />
            <p className="text-xs text-gray-500" data-testid="fleet-checked-at">
              {translator.translateTemplate(FLEET_COPY.checkedAt, {
                time: formatHealthDateTime(state.fleet.checkedAt),
              })}
            </p>
          </div>
        )}
      </div>
    </Card>
  );
};
