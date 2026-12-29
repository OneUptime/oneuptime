import { describe, expect, test } from "@jest/globals";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import SubscriberNotificationTemplateVariables, {
  SubscriberNotificationTemplateDynamicVariable,
} from "Common/Types/StatusPage/SubscriberNotificationTemplateVariables";
import { getSubscriberNotificationTemplateVariablesDocumentation } from "../../FeatureSet/Dashboard/src/Utils/SubscriberNotificationTemplateVariables";
import { getDefaultSubscriberNotificationTemplate } from "../../FeatureSet/Dashboard/src/Utils/SubscriberNotificationTemplateDefaults";

/*
 * Three things describe the variables of a custom subscriber notification
 * template, and they must agree:
 *   - SubscriberNotificationTemplateVariables, which the workers are tested
 *     against (each worker must pass every variable it lists);
 *   - the variable reference the template form shows the author;
 *   - the starter templates the form pre-fills.
 * A variable the reference shows but the list lacks is one no worker is held
 * to, so it renders empty; a starter that uses an unlisted variable ships an
 * empty placeholder to subscribers on day one.
 *
 * The uptime report is rendered through Handlebars with a structured `report`
 * object and loop-scoped `this.*` fields, so its reference is richer than a
 * flat list and is left out of the exact comparison.
 *
 * Some variables come in families listed by prefix rather than by name - an
 * incident's {{incident.customFields.<key>}}, one per custom field of the
 * project. The reference documents a family as one row with its key left
 * open (`{{incident.customFields.<key>}}`), and a starter may use any member
 * of a family the event offers. A family's older prefix (the custom fields'
 * {{customFields.<key>}}) is still filled, but never documented.
 */

const FLAT_EVENTS: Array<StatusPageSubscriberNotificationEventType> =
  Object.values(StatusPageSubscriberNotificationEventType).filter(
    (event: StatusPageSubscriberNotificationEventType): boolean => {
      return (
        event !== StatusPageSubscriberNotificationEventType.SubscriberReport
      );
    },
  );

function listed(
  event: StatusPageSubscriberNotificationEventType,
): Array<string> {
  return [
    ...SubscriberNotificationTemplateVariables.getVariableNamesForEventType(
      event,
    ),
  ].sort();
}

function documented(
  event: StatusPageSubscriberNotificationEventType,
): Array<string> {
  const markdown: string =
    getSubscriberNotificationTemplateVariablesDocumentation(event);

  return Array.from(
    new Set(
      Array.from(
        markdown.matchAll(/^\|\s*`\{\{([\w.]+)\}\}`\s*\|/gm),
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ),
    ),
  ).sort();
}

// The families the reference documents, as "prefix<placeholder>".
function documentedFamilies(
  event: StatusPageSubscriberNotificationEventType,
): Array<string> {
  const markdown: string =
    getSubscriberNotificationTemplateVariablesDocumentation(event);

  return Array.from(
    new Set(
      Array.from(
        markdown.matchAll(/^\|\s*`\{\{([\w.]+<\w+>)\}\}`\s*\|/gm),
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ),
    ),
  ).sort();
}

function listedFamilies(
  event: StatusPageSubscriberNotificationEventType,
): Array<string> {
  return SubscriberNotificationTemplateVariables.getDynamicVariablesForEventType(
    event,
  )
    .map((family: SubscriberNotificationTemplateDynamicVariable): string => {
      return `${family.prefix}${family.placeholder}`;
    })
    .sort();
}

function usedByStarters(
  event: StatusPageSubscriberNotificationEventType,
): Array<string> {
  const used: Set<string> = new Set<string>();

  for (const method of Object.values(StatusPageSubscriberNotificationMethod)) {
    const starter: ReturnType<typeof getDefaultSubscriberNotificationTemplate> =
      getDefaultSubscriberNotificationTemplate(event, method);

    if (!starter) {
      continue;
    }

    for (const match of `${starter.subject || ""}\n${starter.body}`.matchAll(
      /\{\{\s*([\w.]+)\s*\}\}/g,
    )) {
      used.add(match[1]!);
    }
  }

  return Array.from(used).sort();
}

describe("subscriber template variables agree across the list, the reference and the starters", () => {
  test.each(FLAT_EVENTS)(
    "the template form documents exactly the variables %s offers",
    (event: StatusPageSubscriberNotificationEventType) => {
      expect(documented(event)).toEqual(listed(event));
    },
  );

  test.each(FLAT_EVENTS)(
    "the template form documents exactly the variable families %s offers",
    (event: StatusPageSubscriberNotificationEventType) => {
      expect(documentedFamilies(event)).toEqual(listedFamilies(event));
    },
  );

  test.each(FLAT_EVENTS)(
    "the %s starters only use offered variables",
    (event: StatusPageSubscriberNotificationEventType) => {
      for (const variable of usedByStarters(event)) {
        expect({
          variable,
          offered: SubscriberNotificationTemplateVariables.isVariableOffered(
            event,
            variable,
          ),
        }).toEqual({ variable, offered: true });
      }
    },
  );

  test("the incident events document their custom fields, labels and pages", () => {
    for (const event of [
      StatusPageSubscriberNotificationEventType.SubscriberIncidentCreated,
      StatusPageSubscriberNotificationEventType.SubscriberIncidentStateChanged,
      StatusPageSubscriberNotificationEventType.SubscriberIncidentNoteCreated,
      StatusPageSubscriberNotificationEventType.SubscriberIncidentNoteUpdated,
      StatusPageSubscriberNotificationEventType.SubscriberIncidentPostmortemPublished,
    ]) {
      expect(documentedFamilies(event)).toEqual([
        "incident.customFields.<key>",
      ]);
      expect(documented(event)).toEqual(
        expect.arrayContaining(["incidentLabels", "affectedStatusPages"]),
      );
    }

    expect(
      documentedFamilies(
        StatusPageSubscriberNotificationEventType.SubscriberEpisodeCreated,
      ),
    ).toEqual([]);
  });

  /*
   * "This custom fields.key template should be prefixed with incident." The
   * reference shows the custom fields the way a note template writes them,
   * and never the older name that templates saved before still hold.
   */
  test.each(FLAT_EVENTS)(
    "the %s reference never shows the older {{customFields.<key>}}",
    (event: StatusPageSubscriberNotificationEventType) => {
      const markdown: string =
        getSubscriberNotificationTemplateVariablesDocumentation(event);

      expect(markdown).not.toMatch(/\{\{customFields\./);

      for (const family of SubscriberNotificationTemplateVariables.getDynamicVariablesForEventType(
        event,
      )) {
        for (const legacyPrefix of family.legacyPrefixes || []) {
          expect(markdown).not.toContain(`{{${legacyPrefix}`);
        }
      }
    },
  );

  /*
   * The yellow Internal data box left the template forms; its one-line
   * "Internal: ..." notes in this reference went with it.
   */
  test.each(FLAT_EVENTS)(
    "the %s reference describes every variable plainly, with no Internal note",
    (event: StatusPageSubscriberNotificationEventType) => {
      expect(
        getSubscriberNotificationTemplateVariablesDocumentation(event),
      ).not.toMatch(/Internal:/);
    },
  );

  test("the parser finds variables, so the comparison cannot pass on empty input", () => {
    expect(
      documented(
        StatusPageSubscriberNotificationEventType.SubscriberScheduledMaintenanceNoteCreated,
      ),
    ).toEqual(
      expect.arrayContaining([
        "scheduledMaintenanceDescription",
        "scheduledMaintenanceState",
        "postedAt",
        "note",
        "resourcesAffected",
      ]),
    );
    expect(
      usedByStarters(
        StatusPageSubscriberNotificationEventType.SubscriberIncidentNoteCreated,
      ),
    ).toEqual(
      expect.arrayContaining(["incidentTitle", "statusPageName", "note"]),
    );
  });

  /*
   * Every one, and not only those that start with "report.": the link that
   * stops the report alone (manageSubscriptionUrl, #12474) and the one that
   * ends the subscription are as much the template's to place.
   */
  test("the report reference covers every variable the list offers", () => {
    const reference: string =
      getSubscriberNotificationTemplateVariablesDocumentation(
        StatusPageSubscriberNotificationEventType.SubscriberReport,
      );
    const offered: Array<string> = listed(
      StatusPageSubscriberNotificationEventType.SubscriberReport,
    );

    expect(offered).toEqual(
      expect.arrayContaining(["manageSubscriptionUrl", "unsubscribeUrl"]),
    );

    for (const variable of offered) {
      expect(reference).toContain(`{{${variable}}}`);
    }
  });

  /*
   * The starter report template leads to stopping the report before it leads
   * to stopping everything, and shows neither link in a test report, which
   * goes to a team member who holds no subscription.
   */
  test("the starter report template links to both, inside the condition a test report leaves out", () => {
    const used: Array<string> = usedByStarters(
      StatusPageSubscriberNotificationEventType.SubscriberReport,
    );

    expect(used).toEqual(
      expect.arrayContaining(["manageSubscriptionUrl", "unsubscribeUrl"]),
    );

    const starter: string = getDefaultSubscriberNotificationTemplate(
      StatusPageSubscriberNotificationEventType.SubscriberReport,
      StatusPageSubscriberNotificationMethod.Email,
    )!.body;
    const links: string = starter.slice(
      starter.indexOf("{{#if unsubscribeUrl}}"),
      starter.lastIndexOf("{{/if}}"),
    );

    expect(links).toContain('href="{{manageSubscriptionUrl}}"');
    expect(links).toContain('href="{{unsubscribeUrl}}"');
    expect(links.indexOf("{{manageSubscriptionUrl}}")).toBeLessThan(
      links.indexOf('href="{{unsubscribeUrl}}"'),
    );
    expect(starter.match(/\{\{manageSubscriptionUrl\}\}/g)).toHaveLength(1);
  });
});
