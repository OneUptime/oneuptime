import fs from "fs";
import path from "path";
import vm from "vm";
import ts from "typescript";
import ScheduledMaintenanceStartUtil, {
  ScheduledMaintenancePhaseOfState,
} from "../../Utils/ScheduledMaintenanceStart";
import { seededRandom } from "../Helpers/SeededRandom";
import { describe, expect, test } from "@jest/globals";

/*
 * THE MOBILE APP'S COPY OF THE SCHEDULED MAINTENANCE PHASE RULE SAYS WHAT
 * THE SERVER'S SAYS, CASE FOR CASE.
 *
 * The app is built without Common's runtime code, so it keeps its own copy
 * of the phase rule (MobileApp/src/utils/scheduledMaintenancePhase.ts).
 * This suite compiles the app's module and runs it next to
 * Common/Utils/ScheduledMaintenanceStart over custom-state cases and
 * thousands of generated state lists. Any answer that differs fails here.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../..");
const MOBILE_UTILS: string = path.join(
  REPOSITORY_ROOT,
  "packages/MobileApp/src/utils",
);

interface MobileMaintenanceState {
  _id: string;
  order?: number | string | null | undefined;
  createdAt?: string | null | undefined;
  isScheduledState?: boolean | undefined;
  isOngoingState?: boolean | undefined;
  isEndedState?: boolean | undefined;
  isResolvedState?: boolean | undefined;
}

interface MobileMaintenanceRules {
  getScheduledState: (
    states: Array<MobileMaintenanceState>,
  ) => MobileMaintenanceState | undefined;
  getOngoingState: (
    states: Array<MobileMaintenanceState>,
  ) => MobileMaintenanceState | undefined;
  getEndedState: (
    states: Array<MobileMaintenanceState>,
  ) => MobileMaintenanceState | undefined;
  getCompletedState: (
    states: Array<MobileMaintenanceState>,
  ) => MobileMaintenanceState | undefined;
  hasScheduledMaintenanceStarted: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => boolean;
  isScheduledMaintenanceInProgress: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => boolean;
  hasScheduledMaintenanceEnded: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => boolean;
  isScheduledMaintenanceWaitingToStart: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => boolean;
  isScheduledMaintenanceComplete: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => boolean;
  getScheduledMaintenanceStatePhase: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => "not-started" | "in-progress" | "over" | null;
}

type ModuleExports = Record<string, unknown>;

function loadMobileModule(
  fileName: string,
  modules: Record<string, ModuleExports>,
): ModuleExports {
  const source: string = fs.readFileSync(
    path.join(MOBILE_UTILS, fileName),
    "utf8",
  );

  const compiled: string = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2019,
      esModuleInterop: true,
    },
    fileName: fileName,
  }).outputText;

  const moduleObject: { exports: ModuleExports } = { exports: {} };

  vm.runInNewContext(compiled, {
    module: moduleObject,
    exports: moduleObject.exports,
    require: (specifier: string): ModuleExports => {
      const required: ModuleExports | undefined = modules[specifier];

      if (!required) {
        throw new Error(
          `The app's ${fileName} imports ${specifier}, which this suite does not provide.`,
        );
      }

      return required;
    },
  });

  return moduleObject.exports;
}

const resolvedStateModule: ModuleExports = loadMobileModule(
  "resolvedState.ts",
  {},
);
const phaseModule: ModuleExports = loadMobileModule(
  "scheduledMaintenancePhase.ts",
  { "./resolvedState": resolvedStateModule },
);

const MOBILE: MobileMaintenanceRules =
  phaseModule as unknown as MobileMaintenanceRules;

const SERVER: MobileMaintenanceRules = {
  getScheduledState: (states: Array<MobileMaintenanceState>) => {
    return (
      ScheduledMaintenanceStartUtil.getScheduledState({ states }) || undefined
    );
  },
  getOngoingState: (states: Array<MobileMaintenanceState>) => {
    return (
      ScheduledMaintenanceStartUtil.getOngoingState({ states }) || undefined
    );
  },
  getEndedState: (states: Array<MobileMaintenanceState>) => {
    return ScheduledMaintenanceStartUtil.getEndedState({ states }) || undefined;
  },
  getCompletedState: (states: Array<MobileMaintenanceState>) => {
    return (
      ScheduledMaintenanceStartUtil.getCompletedState({ states }) || undefined
    );
  },
  hasScheduledMaintenanceStarted: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => {
    return ScheduledMaintenanceStartUtil.hasStarted({ states, state });
  },
  isScheduledMaintenanceInProgress: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => {
    return ScheduledMaintenanceStartUtil.isInProgress({ states, state });
  },
  hasScheduledMaintenanceEnded: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => {
    return ScheduledMaintenanceStartUtil.hasEnded({ states, state });
  },
  isScheduledMaintenanceWaitingToStart: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => {
    return ScheduledMaintenanceStartUtil.isWaitingToStart({ states, state });
  },
  isScheduledMaintenanceComplete: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => {
    return ScheduledMaintenanceStartUtil.isComplete({ states, state });
  },
  getScheduledMaintenanceStatePhase: (
    states: Array<MobileMaintenanceState>,
    state: MobileMaintenanceState | { _id: string } | null | undefined,
  ) => {
    const phase: ScheduledMaintenancePhaseOfState | null =
      ScheduledMaintenanceStartUtil.getPhase({ states, state });
    return phase;
  },
};

interface StateAnswers {
  started: boolean;
  inProgress: boolean;
  ended: boolean;
  waiting: boolean;
  complete: boolean;
  phase: "not-started" | "in-progress" | "over" | null;
}

interface ListAnswers {
  scheduledId: string | null;
  ongoingId: string | null;
  endedId: string | null;
  completedId: string | null;
  byQuery: Record<string, StateAnswers>;
}

function ask(
  rules: MobileMaintenanceRules,
  states: Array<MobileMaintenanceState>,
): ListAnswers {
  const queries: Array<
    [string, MobileMaintenanceState | { _id: string } | null | undefined]
  > = [
    ["null", null],
    ["undefined", undefined],
    ["foreign", { _id: "foreign-state-id" }],
  ];

  for (const state of states) {
    queries.push([`full:${state._id}`, state]);
    queries.push([`id:${state._id}`, { _id: state._id }]);
    queries.push([
      `idUpper:${state._id}`,
      { _id: ` ${state._id.toUpperCase()} ` },
    ]);
  }

  const byQuery: Record<string, StateAnswers> = {};

  for (const [label, target] of queries) {
    byQuery[label] = {
      started: rules.hasScheduledMaintenanceStarted(states, target),
      inProgress: rules.isScheduledMaintenanceInProgress(states, target),
      ended: rules.hasScheduledMaintenanceEnded(states, target),
      waiting: rules.isScheduledMaintenanceWaitingToStart(states, target),
      complete: rules.isScheduledMaintenanceComplete(states, target),
      phase: rules.getScheduledMaintenanceStatePhase(states, target),
    };
  }

  return {
    scheduledId: rules.getScheduledState(states)?._id ?? null,
    ongoingId: rules.getOngoingState(states)?._id ?? null,
    endedId: rules.getEndedState(states)?._id ?? null,
    completedId: rules.getCompletedState(states)?._id ?? null,
    byQuery,
  };
}

const ORDERS: Array<number | string | null | undefined> = [
  null,
  undefined,
  1,
  2,
  3,
  4,
  5,
  6,
  0,
  -1,
  "3",
  " ",
  2.5,
];

const FLAGS: Array<Partial<MobileMaintenanceState>> = [
  {},
  {},
  { isScheduledState: true },
  { isOngoingState: true },
  { isEndedState: true },
  { isResolvedState: true },
  { isScheduledState: true, isOngoingState: true },
  { isEndedState: true, isResolvedState: true },
];

const IDS: Array<string> = [
  "0193c0de-5a7e-4eee-8fff-00000000d0a1",
  "0193c0de-5a7e-4eee-8fff-00000000d0a2",
  "0193c0de-5a7e-4eee-8fff-00000000d0a3",
  "0193c0de-5a7e-4eee-8fff-00000000d0a4",
  "0193c0de-5a7e-4eee-8fff-00000000d0a5",
  "0193c0de-5a7e-4eee-8fff-00000000d0a6",
  "0193c0de-5a7e-4eee-8fff-00000000d0a7",
];

describe("the mobile app's scheduled maintenance phase rule matches the server's", () => {
  test("agrees on custom states before Scheduled, between Scheduled and Ongoing, between Ongoing and Ended, between Ended and Completed, and after Completed", () => {
    const states: Array<MobileMaintenanceState> = [
      { _id: "draft", order: 0 },
      { _id: "scheduled", order: 1, isScheduledState: true },
      { _id: "confirmed", order: 2 },
      { _id: "ongoing", order: 3, isOngoingState: true },
      { _id: "verifying", order: 4 },
      { _id: "ended", order: 5, isEndedState: true },
      { _id: "reviewing", order: 6 },
      { _id: "completed", order: 7, isResolvedState: true },
      { _id: "archived", order: 8 },
    ];

    expect(ask(MOBILE, states)).toEqual(ask(SERVER, states));
  });

  test("agrees across 2,000 generated state lists of 1 to 7 states with ties, missing places, and mixed flags", () => {
    const rand: () => number = seededRandom(20261202);

    const pick: <T>(items: Array<T>) => T = <T>(items: Array<T>): T => {
      return items[Math.floor(rand() * items.length)]!;
    };

    for (let trial: number = 0; trial < 2000; trial++) {
      const length: number = 1 + Math.floor(rand() * 7);
      const states: Array<MobileMaintenanceState> = [];

      for (let i: number = 0; i < length; i++) {
        states.push({
          _id: IDS[i]!,
          order: pick(ORDERS),
          ...pick(FLAGS),
        });
      }

      expect(ask(MOBILE, states)).toEqual(ask(SERVER, states));
    }
  });
});
