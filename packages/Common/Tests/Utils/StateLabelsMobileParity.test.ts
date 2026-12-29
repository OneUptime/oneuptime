import fs from "fs";
import path from "path";
import vm from "vm";
import ts from "typescript";
import {
  EVENT_STATE_KINDS,
  EventStateKind,
} from "../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateKinds";
import { getStatesToOffer } from "../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateMoves";
import { RecordLabels } from "../../Utils/StateLabels";
import { seededRandom } from "../Helpers/SeededRandom";
import { describe, expect, test } from "@jest/globals";

/*
 * THE MOBILE APP OFFERS A RECORD THE STATES THE DASHBOARD OFFERS IT, CASE FOR
 * CASE.
 *
 * The dashboard asks Common which states a record may move into
 * (Common/Utils/StateMove) and which are for its labels
 * (Common/Utils/StateLabels), and leaves out the archived ones
 * (EventStateMoves' getStatesToOffer). The app is built without Common's
 * runtime code, so it keeps its own copy of all three
 * (MobileApp/src/utils/offeredStates). A copy drifts, and then a phone offers
 * a step the web page leaves out, or one the server refuses: it offered every
 * earlier state, and Reopen, which no server ever took (#22076). This suite
 * compiles the app's file as it is and asks both the same questions, over
 * thousands of generated projects: states in and out of their places, with
 * labels and without, archived or built in, ids in either case, labels not
 * read, a record in any of the states or in none of them.
 */

const MOBILE_UTILS: string = path.join(
  path.resolve(__dirname, "../../../.."),
  "packages/MobileApp/src/utils",
);

interface State {
  _id: string;
  order?: number | string | null;
  isArchived?: boolean;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
  onlyForLabels?: Array<{ _id: string }> | null;
}

interface MobileRule {
  getOfferedStates: (data: {
    states: Array<State>;
    labelIds: Array<string> | null | undefined;
    currentStateId: string | null | undefined;
  }) => Array<State>;
}

type ModuleExports = Record<string, unknown>;

function loadMobileModule(
  fileName: string,
  modules: Record<string, ModuleExports>,
): ModuleExports {
  const compiled: string = ts.transpileModule(
    fs.readFileSync(path.join(MOBILE_UTILS, fileName), "utf8"),
    {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2019,
        esModuleInterop: true,
      },
      fileName: fileName,
    },
  ).outputText;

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

const MOBILE: MobileRule = loadMobileModule("offeredStates.ts", {
  "./resolvedState": loadMobileModule("resolvedState.ts", {}),
}) as unknown as MobileRule;

interface Question {
  states: Array<State>;
  labelIds: Array<string> | null | undefined;
  currentStateId: string | null | undefined;
}

function idsOf(states: Array<State>): Array<string> {
  return states.map((state: State): string => {
    return state._id;
  });
}

interface Answers {
  dashboard: Array<string>;
  mobile: Array<string>;
}

function askBoth(
  question: Question,
  kind: EventStateKind = EventStateKind.Alert,
): Answers {
  return {
    dashboard: idsOf(
      getStatesToOffer({
        definition: EVENT_STATE_KINDS[kind],
        // The dashboard's type has a place as a number; its rule reads any.
        states: question.states as Array<State & { order?: number | null }>,
        currentStateId: question.currentStateId,
        labels: question.labelIds as RecordLabels,
      }),
    ),
    mobile: idsOf(MOBILE.getOfferedStates(question)),
  };
}

const LABELS: Array<string> = ["label-a", "label-b", "label-c", "label-d"];

function generateQuestion(random: () => number): Question {
  const chance: (share: number) => boolean = (share: number): boolean => {
    return random() < share;
  };
  const spell: (id: string) => string = (id: string): string => {
    return chance(0.2) ? id.toUpperCase() : id;
  };
  const someLabels: (share: number) => Array<string> = (
    share: number,
  ): Array<string> => {
    return LABELS.filter((): boolean => {
      return chance(share);
    }).map(spell);
  };

  const states: Array<State> = Array.from(
    { length: Math.floor(random() * 8) },
    (_value: unknown, index: number): State => {
      const state: State = { _id: `state-${index}` };

      // Two states may share a place, and a few have none.
      if (chance(0.95)) {
        const place: number = Math.floor(random() * 10);
        state.order = chance(0.05) ? null : chance(0.1) ? `${place}` : place;
      }

      if (chance(0.15)) {
        state.isArchived = true;
      }

      if (chance(0.15)) {
        state.isCreatedState = true;
      }

      if (chance(0.15)) {
        state.isAcknowledgedState = true;
      }

      if (chance(0.15)) {
        state.isResolvedState = chance(0.7);
      }

      if (chance(0.7)) {
        state.onlyForLabels = chance(0.1)
          ? null
          : someLabels(0.35).map((id: string): { _id: string } => {
              return { _id: id };
            });
      }

      return state;
    },
  );

  const current: State | undefined =
    states[Math.floor(random() * (states.length + 1))];

  return {
    states: states,
    labelIds: chance(0.1) ? (chance(0.5) ? null : undefined) : someLabels(0.3),
    currentStateId: current
      ? spell(current._id)
      : chance(0.5)
        ? null
        : chance(0.5)
          ? ""
          : "a-deleted-state",
  };
}

describe("the states the mobile app offers a record", () => {
  test("are the dashboard's, in every generated project, for every kind of record", () => {
    const random: () => number = seededRandom(13775);
    const kinds: Array<EventStateKind> = Object.values(EventStateKind);
    let offered: number = 0;
    let leftOut: number = 0;
    let withNothingToOffer: number = 0;

    for (let index: number = 0; index < 5000; index++) {
      const question: Question = generateQuestion(random);
      const answers: Answers = askBoth(question, kinds[index % kinds.length]);

      if (answers.dashboard.join() !== answers.mobile.join()) {
        throw new Error(
          `The two disagree on ${JSON.stringify(question)}: the dashboard offers ${JSON.stringify(answers.dashboard)}, the app ${JSON.stringify(answers.mobile)}.`,
        );
      }

      offered += answers.dashboard.length;
      leftOut += question.states.length - answers.dashboard.length;
      withNothingToOffer +=
        question.states.length > 0 && answers.dashboard.length === 0 ? 1 : 0;
    }

    // The cases are ones where the rules have something to say, either way.
    expect(offered).toBeGreaterThan(2000);
    expect(leftOut).toBeGreaterThan(2000);
    expect(withNothingToOffer).toBeGreaterThan(500);
  });

  test("and in the issues' own cases", () => {
    const states: Array<State> = [
      { _id: "created", order: 1, isCreatedState: true },
      { _id: "acknowledged", order: 2, isAcknowledgedState: true },
      { _id: "csr", order: 3, onlyForLabels: [{ _id: "label-a" }] },
      { _id: "resolved", order: 4, isResolvedState: true },
    ];

    // A step of a certificate's renewal, on a certificate and on a full disk.
    expect(
      askBoth({ states, labelIds: ["label-a"], currentStateId: "created" }),
    ).toEqual({
      dashboard: ["acknowledged", "csr", "resolved"],
      mobile: ["acknowledged", "csr", "resolved"],
    });
    expect(
      askBoth({ states, labelIds: ["label-b"], currentStateId: "created" }),
    ).toEqual({
      dashboard: ["acknowledged", "resolved"],
      mobile: ["acknowledged", "resolved"],
    });

    // Never back up the list, so a resolved record is offered nothing.
    expect(
      askBoth({ states, labelIds: [], currentStateId: "acknowledged" }),
    ).toEqual({ dashboard: ["resolved"], mobile: ["resolved"] });
    expect(
      askBoth({ states, labelIds: [], currentStateId: "resolved" }),
    ).toEqual({ dashboard: [], mobile: [] });
  });
});
