// UX rule: Docs/ux/README.md#a-records-overview
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
);

function readChangeStateSource(component: string): string {
  return fs
    .readFileSync(
      path.join(DASHBOARD_SRC, component, "ChangeState.tsx"),
      "utf8",
    )
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

/*
 * The state buttons of the five headers - which states get one, in which
 * order, in which look - are one rule (EventStateMoves.getStateButtons) in
 * one wording (getEventHeaderStateActions). Each header kept a copy of both,
 * and every copy went from Acknowledge straight to Resolve, past the states
 * the project had put in between (#16340). The rule and the words have tests
 * of their own (EventStateMoves here, EventHeaderStateActions in Common);
 * this holds every header to them.
 */
describe("event detail action configuration", () => {
  test.each([
    { component: "Incident", states: "incidentStates" },
    { component: "Alert", states: "alertStates" },
    { component: "IncidentEpisode", states: "incidentStates" },
    { component: "AlertEpisode", states: "alertStates" },
    {
      component: "ScheduledMaintenance",
      states: "scheduledMaintenanceStates",
    },
  ])(
    "$component takes its state buttons from the one rule, and draws none of its own",
    ({ component, states }: { component: string; states: string }) => {
      const source: string = readChangeStateSource(component);

      expect(source).toContain(
        `const actions: Array<EventStateAction> = getEventHeaderStateActions({ kind: EventStateKind.${component}, states: ${states}, currentStateId: `,
      );
      expect(source).toContain("actions={actions}");
      expect(source).toContain("onActionClick={openModalForState}");
      expect(source).toContain("onStateSelect={openModalForState}");
      // No button pushed onto the rule's, and no look or id picked here.
      expect(source).not.toContain("actions.push(");
      expect(source).not.toContain("buttonStyle:");
      expect(source).not.toMatch(
        /"(incident|alert|episode|sm)-(acknowledge|resolve|mark-ongoing|mark-complete|next-state)-btn"/,
      );
    },
  );

  test.each(["Incident", "Alert", "IncidentEpisode", "AlertEpisode"])(
    "%s's keys press the buttons its header shows, while the reader may change the state",
    (component: string) => {
      const source: string = readChangeStateSource(component);

      expect(source).toContain(
        "stateActions: canChangeState ? actions : [], onStateAction: openModalForState,",
      );
    },
  );

  test.each(["IncidentEpisode", "AlertEpisode"])(
    "%s header is the shared status panel, not the legacy stepper",
    (component: string) => {
      const source: string = readChangeStateSource(component);

      expect(source).toContain("<EventStatusPanel");
      expect(source).toContain("onActionClick={openModalForState}");
      expect(source).toContain("onStateSelect={openModalForState}");
      expect(source).not.toContain("ProgressButtons");
      expect(source).not.toContain("PageLoader");
      expect(source).not.toContain("-ml-3");

      /*
       * Acknowledge and resolve get their own modal wording and submit
       * label. The title is worded here and drawn as given (#8633).
       */
      expect(source).toContain(
        'modalTitle = translator.translateText("Acknowledge Episode") as string',
      );
      expect(source).toContain(
        'modalSubmitButtonText = translationKey("Acknowledge")',
      );
      expect(source).toContain(
        'modalTitle = translator.translateText("Resolve Episode") as string',
      );
      expect(source).toContain(
        'modalSubmitButtonText = translationKey("Resolve")',
      );
      expect(source).toContain("submitButtonText={modalSubmitButtonText}");
      expect(source).not.toContain('submitButtonText="Save"');
    },
  );
});
