import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import {
  normalizeSessionReplayFrustrationSettings,
  SessionReplayCustomSignal,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import { readRumClientKind } from "Common/Types/Rum/RumClientKind";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type RumApplication for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * A RUM application's monthly budget as the catalog reads it: a finite number
 * above 0, or null for none. The column is numeric, but JSON off the wire is
 * not type checked, so a numeric string counts too ("10" is a budget of 10);
 * blank, 0, a negative, NaN and anything that is not a number are no budget.
 */
function readSessionReplayMonthlyBudgetInGB(value: unknown): number | null {
  let budgetInGB: number | null = null;

  if (typeof value === "number") {
    budgetInGB = value;
  } else if (typeof value === "string" && value.trim().length > 0) {
    budgetInGB = Number(value);
  }

  if (budgetInGB === null || !Number.isFinite(budgetInGB) || budgetInGB <= 0) {
    return null;
  }

  return budgetInGB;
}

/*
 * A RUM application is offered the recommendations for its kind of app
 * (`clientType`, #9589): a browser app the Web Vitals, a mobile app its
 * crash, ANR, cold start, frozen frame and stopped-reporting monitors. Its
 * session replay storage budget alerts wait for their series: the budget
 * sweep only writes them for an application that has session replay on and
 * has recorded at least one replay, and the monthly series only while it
 * has a monthly budget (see `getRumAlertTemplates`). These four columns are
 * that, and each is readable by exactly the roles that can read `name` — a
 * context column a viewer cannot read would fail `ModelAPI.getItem` for
 * them, and the page would show an error instead of any recommendation.
 *
 * The project's own switch (`Project.isSessionReplayAllowed`), which the
 * sweep also requires, is not read: context columns are this row's own. A
 * project that turns replay off simply stops the series, which resolves
 * any open budget alert.
 *
 * Its own signals that are switched on (`sessionReplayFrustrationSignals`,
 * readable by the same roles) are each offered an alert too, once it
 * records (issue #6518). A signal saved before signals had ids has none
 * until the page saves the settings again, and is not offered until then.
 */
const rumApplicationRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.RumApplication,
    modelType: RumApplication,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: [
      "clientType",
      "isSessionReplayEnabled",
      "sessionReplayLastChunkReceivedAt",
      "sessionReplayMonthlyBudgetInGB",
      "sessionReplayFrustrationSignals",
    ],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      const record: Record<string, unknown> = model as unknown as Record<
        string,
        unknown
      >;

      const isSessionReplayEnabled: unknown = record["isSessionReplayEnabled"];
      const lastChunkReceivedAt: unknown =
        record["sessionReplayLastChunkReceivedAt"];

      return {
        // Null until ingest has said; the browser set is offered meanwhile.
        rumClientKind: readRumClientKind(record["clientType"]),
        // Anything but a boolean is "not known", which withholds.
        sessionReplayEnabled:
          typeof isSessionReplayEnabled === "boolean"
            ? isSessionReplayEnabled
            : null,
        /*
         * The API hands a Date column back as a Date or as its JSON string,
         * depending on the path; either means a replay was accepted.
         * Anything else — null, undefined, an empty string — means never.
         */
        sessionReplayHasRecorded:
          lastChunkReceivedAt instanceof Date ||
          (typeof lastChunkReceivedAt === "string" &&
            lastChunkReceivedAt.trim().length > 0),
        sessionReplayMonthlyBudgetInGB: readSessionReplayMonthlyBudgetInGB(
          record["sessionReplayMonthlyBudgetInGB"],
        ),
        customSignals: normalizeSessionReplayFrustrationSettings(
          record["sessionReplayFrustrationSignals"],
        )
          .customSignals.filter(
            (signal: SessionReplayCustomSignal): boolean => {
              return signal.isEnabled && signal.id.length > 0;
            },
          )
          .map(
            (
              signal: SessionReplayCustomSignal,
            ): { id: string; name: string } => {
              return { id: signal.id, name: signal.name };
            },
          ),
      };
    },
    /*
     * Only the states where the application uses session replay and still
     * misses some of the budget alerts get a note. An application that never
     * used replay hears nothing about it, and one offered everything needs no
     * explanation.
     */
    describeContext: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      const isEnabled: boolean = context.sessionReplayEnabled === true;
      const hasRecorded: boolean = context.sessionReplayHasRecorded === true;
      const hasBudget: boolean =
        readSessionReplayMonthlyBudgetInGB(
          context.sessionReplayMonthlyBudgetInGB,
        ) !== null;

      if (isEnabled && hasRecorded && !hasBudget) {
        return translateTemplate(
          "Of the session replay storage budget alerts, only the two for the project's shared daily limit are offered: this application has no monthly budget. Set a Monthly budget (GB) on its Replay Policy page and the monthly-budget alerts appear here too.",
        );
      }

      if (context.sessionReplayEnabled === false && hasRecorded) {
        return translateTemplate(
          "Session replay is off for this application, so its storage budget alerts are not offered. Turn it back on under Replay Policy and they appear here.",
        );
      }

      /*
       * Switching replay on is not enough on its own here: the series only
       * exists once the application has recorded.
       */
      if (context.sessionReplayEnabled === false && hasBudget) {
        return translateTemplate(
          "Session replay is off for this application, so its storage budget alerts are not offered. Turn it on under Replay Policy and they appear here once it records its first replay.",
        );
      }

      if (isEnabled && !hasRecorded && hasBudget) {
        return translateTemplate(
          "The session replay budget alerts appear here once this application records its first replay.",
        );
      }

      /*
       * Its own signals are counted from recorded sessions only, so their
       * alerts wait for the same: replay on, and a first replay recorded.
       */
      if (
        (context.customSignals ?? []).length > 0 &&
        !(isEnabled && hasRecorded)
      ) {
        return translateTemplate(
          "Alerts on this application's own signals appear here once session replay is on for it and it records its first replay.",
        );
      }

      return undefined;
    },
  });

export default rumApplicationRecommendationResource;
