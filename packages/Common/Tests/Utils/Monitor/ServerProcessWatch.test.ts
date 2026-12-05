import ServerProcessWatch, {
  MAX_WATCHED_VALUES_PER_KIND,
  ProcessPresence,
} from "../../../Utils/Monitor/ServerProcessWatch";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import {
  ServerProcess,
  WatchedProcesses,
} from "../../../Types/Monitor/ServerMonitor/ServerMonitorResponse";
import { describe, expect, test } from "@jest/globals";

/*
 * What a server monitor's agent is told to look for among every process, and
 * what a report then says of a process (#12655).
 */

interface CriteriaShape {
  filters: Array<CriteriaFilter>;
  recoveryFilters?: Array<CriteriaFilter> | undefined;
  isEnabled?: boolean | undefined;
}

// Monitor steps with these criteria, shaped as the stored steps are read.
function stepsWith(...steps: Array<Array<CriteriaShape>>): MonitorSteps {
  return {
    data: {
      monitorStepsInstanceArray: steps.map((criteria: Array<CriteriaShape>) => {
        return {
          data: {
            monitorCriteria: {
              data: {
                monitorCriteriaInstanceArray: criteria.map(
                  (instance: CriteriaShape) => {
                    return { data: instance };
                  },
                ),
              },
            },
          },
        };
      }),
    },
  } as unknown as MonitorSteps;
}

function filter(checkOn: CheckOn, value: string | number): CriteriaFilter {
  return { checkOn: checkOn, filterType: FilterType.IsNotExecuting, value };
}

describe("ServerProcessWatch.fromMonitorSteps", () => {
  test("names what every process filter of every criteria that is on names, once, trimmed and in lower case", () => {
    const watched: WatchedProcesses = ServerProcessWatch.fromMonitorSteps(
      stepsWith(
        [
          {
            filters: [
              filter(CheckOn.ServerProcessName, " Nginx "),
              filter(CheckOn.CPUUsagePercent, 90),
              filter(CheckOn.ServerProcessPID, 1),
            ],
            recoveryFilters: [filter(CheckOn.ServerProcessName, "nginx")],
          },
          {
            filters: [filter(CheckOn.ServerProcessName, "cron")],
            isEnabled: false,
          },
        ],
        [
          {
            filters: [
              filter(CheckOn.ServerProcessCommand, "Node Index.js"),
              filter(CheckOn.ServerProcessName, "  "),
            ],
          },
        ],
      ),
    );

    expect(watched).toEqual({
      names: ["nginx"],
      commands: ["node index.js"],
      pids: ["1"],
    });
  });

  test("names nothing for a monitor without process filters, or without steps", () => {
    const nothing: WatchedProcesses = { names: [], commands: [], pids: [] };

    expect(
      ServerProcessWatch.fromMonitorSteps(
        stepsWith([{ filters: [filter(CheckOn.IsOnline, "")] }]),
      ),
    ).toEqual(nothing);
    expect(ServerProcessWatch.fromMonitorSteps(undefined)).toEqual(nothing);
  });

  test(`names at most ${MAX_WATCHED_VALUES_PER_KIND} values of a kind`, () => {
    const names: Array<CriteriaFilter> = [];
    for (let i: number = 0; i < MAX_WATCHED_VALUES_PER_KIND + 10; i++) {
      names.push(filter(CheckOn.ServerProcessName, `worker-${i}`));
    }

    const watched: WatchedProcesses = ServerProcessWatch.fromMonitorSteps(
      stepsWith([{ filters: names }]),
    );

    expect(watched.names).toHaveLength(MAX_WATCHED_VALUES_PER_KIND);
    expect(watched.names?.[0]).toBe("worker-0");
  });
});

describe("ServerProcessWatch.findProcess", () => {
  const reported: Array<ServerProcess> = [
    { pid: 10, name: "java", command: "java -jar app.jar" },
    { pid: 20, name: "Nginx", command: "nginx: master process" },
  ];

  function find(input: {
    watched?: WatchedProcesses | undefined;
    processCount?: number | undefined;
    value: string;
  }): ProcessPresence {
    return ServerProcessWatch.findProcess({
      processes: reported,
      watched: input.watched,
      processCount: input.processCount ?? 801,
      kind: "names",
      value: ServerProcessWatch.normalize(input.value),
    }).presence;
  }

  test("a reported process with the value runs, whatever the agent looked for", () => {
    expect(find({ value: " NGINX " })).toBe(ProcessPresence.Running);
    expect(find({ watched: { names: [] }, value: "nginx" })).toBe(
      ProcessPresence.Running,
    );
  });

  test("a value the agent looked for and did not report does not run", () => {
    expect(find({ watched: { names: ["cron"] }, value: "cron" })).toBe(
      ProcessPresence.NotRunning,
    );
  });

  test("a value the agent did not look for is unknown while processes were left out", () => {
    expect(find({ watched: { names: ["nginx"] }, value: "cron" })).toBe(
      ProcessPresence.Unknown,
    );
    // No list of a kind is no value of it looked for.
    expect(find({ watched: {}, value: "cron" })).toBe(ProcessPresence.Unknown);
    // Not even how many processes ran is said.
    expect(
      ServerProcessWatch.findProcess({
        processes: reported,
        watched: { names: [] },
        processCount: undefined,
        kind: "names",
        value: "cron",
      }).presence,
    ).toBe(ProcessPresence.Unknown);
  });

  test("a report that details every process the agent found does not run a value it does not have", () => {
    expect(
      find({ watched: { names: [] }, processCount: 2, value: "cron" }),
    ).toBe(ProcessPresence.NotRunning);
  });

  test("an agent that looks for nothing is judged on what it reports, as before #12655", () => {
    expect(find({ watched: undefined, value: "cron" })).toBe(
      ProcessPresence.NotRunning,
    );
  });

  test("compares PIDs and command lines as the filters do", () => {
    expect(
      ServerProcessWatch.findProcess({
        processes: reported,
        watched: undefined,
        processCount: 801,
        kind: "pids",
        value: ServerProcessWatch.normalize(20),
      }).matches.map((process: ServerProcess) => {
        return process.name;
      }),
    ).toEqual(["Nginx"]);
    expect(
      ServerProcessWatch.findProcess({
        processes: reported,
        watched: { commands: ["java -jar app.jar"] },
        processCount: 801,
        kind: "commands",
        value: ServerProcessWatch.normalize("JAVA -jar app.jar "),
      }).presence,
    ).toBe(ProcessPresence.Running);
  });
});
