import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageFooterLink from "Common/Models/DatabaseModels/StatusPageFooterLink";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageHeaderLink from "Common/Models/DatabaseModels/StatusPageHeaderLink";
import StatusPageHistoryChartBarColorRule from "Common/Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import StatusPageMonitorGroupRule from "Common/Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageMonitorRule from "Common/Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSubscriberNotificationTemplateStatusPage from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplateStatusPage";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import ObjectID from "Common/Types/ObjectID";
import {
  DuplicatePart,
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

// A badge that is on is served at a link with a token of its page.
function giveBadgeToken(copy: StatusPage): void {
  if (copy.enableEmbeddedOverallStatus) {
    copy.embeddedOverallStatusToken = ObjectID.generate().toString();
  }
}

/*
 * The resources a rule of the page added. The copy's rules add them there by
 * themselves; each then gets the name, place and looks it has here.
 */
function getResourcesOfRules(
  ruleColumn: string,
  idColumn: string,
): DuplicatePart {
  return {
    modelType: StatusPageResource,
    recordColumn: "statusPageId",
    query: { [ruleColumn]: new NotNull() },
    addedByItself: { knownBy: [ruleColumn, idColumn] },
  };
}

const StatusPageDuplicatePlan: DuplicatePlan<StatusPage> = {
  modelType: StatusPage,
  description: translationKey(
    "The copy has this page's resources and settings. Owners, domains, password, SSO, private users, subscribers and announcements stay with the original.",
  ),
  fields: [
    getCopyNameField<StatusPage>(translationKey("New Status Page Name")),
  ],
  leftOut: [
    // Nobody can read it. Until the copy is given one, it lets nobody in.
    "masterPassword",
    // The key to the original's badge: the copy gets its own.
    "embeddedOverallStatusToken",
  ],
  parts: [
    { modelType: StatusPageGroup, recordColumn: "statusPageId" },
    /*
     * Those somebody picked come before the rules: a rule leaves alone what
     * is on the page already.
     */
    {
      modelType: StatusPageResource,
      recordColumn: "statusPageId",
      query: {
        statusPageMonitorRuleId: new IsNull(),
        statusPageMonitorGroupRuleId: new IsNull(),
      },
    },
    { modelType: StatusPageMonitorRule, recordColumn: "statusPageId" },
    { modelType: StatusPageMonitorGroupRule, recordColumn: "statusPageId" },
    getResourcesOfRules("statusPageMonitorRuleId", "monitorId"),
    getResourcesOfRules("statusPageMonitorGroupRuleId", "monitorGroupId"),
    { modelType: StatusPageHeaderLink, recordColumn: "statusPageId" },
    { modelType: StatusPageFooterLink, recordColumn: "statusPageId" },
    {
      modelType: StatusPageHistoryChartBarColorRule,
      recordColumn: "statusPageId",
    },
    {
      modelType: StatusPageSubscriberNotificationTemplateStatusPage,
      recordColumn: "statusPageId",
    },
  ],
  prepareCopy: giveBadgeToken,
};

export default StatusPageDuplicatePlan;
