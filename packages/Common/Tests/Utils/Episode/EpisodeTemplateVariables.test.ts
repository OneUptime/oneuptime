import { describe, expect, test } from "@jest/globals";
import path from "path";
import { readRustModuleSource } from "../../Helpers/RustSource";
import {
  ALERT_EPISODE_TEMPLATE_DYNAMIC_VARIABLES,
  ALERT_EPISODE_TEMPLATE_STATIC_VARIABLES,
  ALERT_EPISODE_TEMPLATE_VARIABLE_GROUPS,
  INCIDENT_EPISODE_TEMPLATE_DYNAMIC_VARIABLES,
  INCIDENT_EPISODE_TEMPLATE_STATIC_VARIABLES,
  INCIDENT_EPISODE_TEMPLATE_VARIABLE_GROUPS,
} from "../../../Utils/Episode/EpisodeTemplateVariables";
import {
  TemplateVariable,
  TemplateVariableGroup,
} from "../../../Types/Template/TemplateVariable";

/*
 * An incident or alert grouping rule's episode title and description
 * templates offer these variables under their fields. The grouping engines
 * fill them: four from the first incident (or alert) when the episode is
 * created, and the count again whenever one joins or leaves - every other
 * {{...}} is cleared. So a variable offered but not filled would vanish from
 * every episode title, and one filled but not offered is one nobody finds.
 * This reads the services that fill them.
 */

const PG_INCIDENTS_PATH: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-domain-incidents/src/pg/incidents",
);

function namesOf(variables: ReadonlyArray<TemplateVariable>): Array<string> {
  return variables.map((variable: TemplateVariable): string => {
    return variable.name;
  });
}

describe.each([
  [
    "incident",
    [
      "incidentCount",
      "incidentDescription",
      "incidentSeverity",
      "incidentTitle",
      "monitorName",
    ],
    INCIDENT_EPISODE_TEMPLATE_STATIC_VARIABLES,
    INCIDENT_EPISODE_TEMPLATE_DYNAMIC_VARIABLES,
    INCIDENT_EPISODE_TEMPLATE_VARIABLE_GROUPS,
  ],
  [
    "alert",
    [
      "alertCount",
      "alertDescription",
      "alertSeverity",
      "alertTitle",
      "monitorName",
    ],
    ALERT_EPISODE_TEMPLATE_STATIC_VARIABLES,
    ALERT_EPISODE_TEMPLATE_DYNAMIC_VARIABLES,
    ALERT_EPISODE_TEMPLATE_VARIABLE_GROUPS,
  ],
])(
  "the %s episode template variables",
  (
    kind: string,
    expectedNames: Array<string>,
    staticVariables: ReadonlyArray<TemplateVariable>,
    dynamicVariables: ReadonlyArray<TemplateVariable>,
    groups: ReadonlyArray<TemplateVariableGroup>,
  ) => {
    test("list every static and dynamic template variable expected for episodes", () => {
      expect(
        [...namesOf(staticVariables), ...namesOf(dynamicVariables)].sort(),
      ).toEqual(expectedNames);
    });

    test("the count variable matches the episode count column maintained in Rust Postgres", () => {
      const countColumn: string = `${kind}Count`;
      const pgIncidents: string = readRustModuleSource(PG_INCIDENTS_PATH);

      expect(namesOf(dynamicVariables)).toEqual([countColumn]);
      expect(pgIncidents).toContain(`count: "${countColumn}"`);
    });

    test("are grouped by when they are filled: the first one's, then the count", () => {
      expect(groups).toHaveLength(2);
      expect(groups[0]!.title).toBe(`From the first ${kind}`);
      expect(groups[0]!.variables).toBe(staticVariables);
      expect(groups[1]!.title).toBe(`Updated as ${kind}s join`);
      expect(groups[1]!.variables).toBe(dynamicVariables);
    });

    test("each says what it holds, with nothing a translation would trip on", () => {
      for (const group of groups) {
        for (const variable of group.variables) {
          expect(variable.description.trim().length).toBeGreaterThan(0);
          expect(variable.description).not.toContain("{{");
        }
      }
    });
  },
);
