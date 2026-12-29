import fs from "fs";
import path from "path";
import vm from "vm";
import ts from "typescript";
import StateLabelsUtil, { RecordLabels } from "../../Utils/StateLabels";
import { seededRandom } from "../Helpers/SeededRandom";
import { describe, expect, test } from "@jest/globals";

/*
 * THE MOBILE APP'S COPY OF THE RULE SAYS WHAT COMMON'S SAYS, CASE FOR CASE.
 *
 * The app is built without Common's runtime code, so it keeps its own copy of
 * which states a record is offered (MobileApp/src/utils/offeredStates). A
 * copy drifts, and then a phone offers a step the web page leaves out. This
 * suite compiles the app's file as it is and asks both the same questions,
 * over thousands of generated projects: states with labels and without,
 * built in or not, ids in either case, labels not read, a record in any of
 * the states. The app leaves out archived states too, which the dashboard
 * does beside this rule (EventStateMoves): the cases hold none, and the
 * app's own suite (offeredStates.test.ts) says what it does with them.
 */

const MOBILE_UTILS: string = path.join(
  path.resolve(__dirname, "../../../.."),
  "packages/MobileApp/src/utils",
);

interface State {
  _id: string;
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

function askBoth(question: Question): {
  common: Array<string>;
  mobile: Array<string>;
} {
  return {
    common: idsOf(
      StateLabelsUtil.getStatesOfferedOn<State>({
        states: question.states,
        labels: question.labelIds as RecordLabels,
        currentStateId: question.currentStateId,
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
    currentStateId: current ? spell(current._id) : chance(0.5) ? null : "",
  };
}

describe("the mobile app's copy of which states a record is offered", () => {
  test("says what Common says of every generated project", () => {
    const random: () => number = seededRandom(13775);
    let leftOut: number = 0;

    for (let index: number = 0; index < 5000; index++) {
      const question: Question = generateQuestion(random);
      const answers: { common: Array<string>; mobile: Array<string> } =
        askBoth(question);

      if (answers.common.join() !== answers.mobile.join()) {
        throw new Error(
          `The two copies disagree on ${JSON.stringify(question)}: Common offers ${JSON.stringify(answers.common)}, the app ${JSON.stringify(answers.mobile)}.`,
        );
      }

      leftOut += question.states.length - answers.common.length;
    }

    // The cases are ones where the rule has something to say.
    expect(leftOut).toBeGreaterThan(2000);
  });

  test("and of the issue's own case", () => {
    const states: Array<State> = [
      { _id: "created", isCreatedState: true },
      { _id: "csr", onlyForLabels: [{ _id: "label-a" }] },
      { _id: "resolved", isResolvedState: true },
    ];

    expect(
      askBoth({ states, labelIds: ["label-b"], currentStateId: "created" }),
    ).toEqual({
      common: ["created", "resolved"],
      mobile: ["created", "resolved"],
    });
    expect(
      askBoth({ states, labelIds: ["label-a"], currentStateId: "created" }),
    ).toEqual({
      common: ["created", "csr", "resolved"],
      mobile: ["created", "csr", "resolved"],
    });
  });
});
