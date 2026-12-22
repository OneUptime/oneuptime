import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import SloOverviewActionLink from "./SloOverviewActionLink";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import ServiceLevelObjectiveBurnRateRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import StatusBadge, {
  StatusBadgeType,
} from "Common/UI/Components/StatusBadge/StatusBadge";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  sloId: ObjectID;
  rules: Array<ServiceLevelObjectiveBurnRateRule>;
  error: string;
}

export interface SloPagingChainSummary {
  enabledRuleCount: number;
  alertingRuleCount: number;
  opensAlert: boolean;
  declaresIncident: boolean;
  onCallPolicyNames: Array<string>;
}

export const SLO_PAGING_CHAIN_CARD_TEST_ID: string = "slo-paging-chain-card";
export const SLO_PAGING_CHAIN_BREAK_TEST_ID: string = "slo-paging-chain-break";
export const SLO_PAGING_CHAIN_POLICIES_TEST_ID: string =
  "slo-paging-chain-policies";

export const summarizeSloPagingChain: (
  rules: Array<ServiceLevelObjectiveBurnRateRule>,
) => SloPagingChainSummary = (
  rules: Array<ServiceLevelObjectiveBurnRateRule>,
): SloPagingChainSummary => {
  const enabledRules: Array<ServiceLevelObjectiveBurnRateRule> = rules.filter(
    (rule: ServiceLevelObjectiveBurnRateRule): boolean => {
      return rule.isEnabled === true;
    },
  );

  let alertingRuleCount: number = 0;
  let opensAlert: boolean = false;
  let declaresIncident: boolean = false;
  const seenPolicyKeys: Set<string> = new Set<string>();
  const onCallPolicyNames: Array<string> = [];

  const recordPolicies: (
    policies: Array<OnCallDutyPolicy> | undefined,
  ) => void = (policies: Array<OnCallDutyPolicy> | undefined): void => {
    for (const policy of policies || []) {
      const name: string = (policy.name || "").trim();
      const key: string = policy._id?.toString() || name;

      if (!name || !key || seenPolicyKeys.has(key)) {
        continue;
      }

      seenPolicyKeys.add(key);
      onCallPolicyNames.push(name);
    }
  };

  for (const rule of enabledRules) {
    const ruleCreatesAlert: boolean = rule.shouldCreateAlert === true;
    const ruleCreatesIncident: boolean = rule.shouldCreateIncident === true;

    if (ruleCreatesAlert || ruleCreatesIncident) {
      alertingRuleCount += 1;
    }

    if (ruleCreatesAlert) {
      opensAlert = true;
      recordPolicies(rule.onCallDutyPolicies);
    }

    if (ruleCreatesIncident) {
      declaresIncident = true;
      recordPolicies(rule.incidentOnCallDutyPolicies);
    }
  }

  return {
    enabledRuleCount: enabledRules.length,
    alertingRuleCount: alertingRuleCount,
    opensAlert: opensAlert,
    declaresIncident: declaresIncident,
    onCallPolicyNames: onCallPolicyNames,
  };
};

/*
 * Notification-chain summary on SLO Overview (#11676): shows at a glance
 * what opens (alerts, incidents, or both), which on-call policies get paged,
 * and flags any break in the chain before an outage happens.
 */
const SloPagingChainCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const rulesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.SLO_VIEW_BURN_RATE_RULES] as Route,
    { modelId: props.sloId },
  );

  const summary: SloPagingChainSummary = summarizeSloPagingChain(props.rules);

  const getOutcomeSummary: () => string = (): string => {
    if (summary.opensAlert && summary.declaresIncident) {
      return (
        translator.translateText(
          "Enabled burn rate rules raise alerts and declare incidents.",
        ) || ""
      );
    }

    if (summary.declaresIncident) {
      return (
        translator.translateText(
          "Enabled burn rate rules declare incidents.",
        ) || ""
      );
    }

    return (
      translator.translateText("Enabled burn rate rules raise alerts.") || ""
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (props.error) {
      return (
        <FieldError message={props.error} className="text-sm" announce="none" />
      );
    }

    if (summary.enabledRuleCount === 0 || summary.alertingRuleCount === 0) {
      return (
        <div
          data-testid={SLO_PAGING_CHAIN_BREAK_TEST_ID}
          className="flex flex-col gap-3"
        >
          <div className="flex items-start gap-2.5 text-sm text-amber-800">
            <Icon
              icon={IconProp.Alert}
              className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-600"
            />
            <p className="min-w-0">
              {summary.enabledRuleCount === 0
                ? translator.translateText(
                    "No burn rate rules are enabled, so burning through the error budget will not alert or page anyone.",
                  )
                : translator.translateText(
                    "None of your enabled burn rate rules open an alert or declare an incident.",
                  )}
            </p>
          </div>
          <div>
            <SloOverviewActionLink
              variant="secondary"
              title="Configure burn rate rules"
              icon={IconProp.Fire}
              to={rulesRoute}
            />
          </div>
        </div>
      );
    }

    return (
      <div className="flex flex-col gap-3">
        <p className="text-sm text-gray-700">{getOutcomeSummary()}</p>

        {summary.onCallPolicyNames.length > 0 ? (
          <div
            data-testid={SLO_PAGING_CHAIN_POLICIES_TEST_ID}
            className="flex flex-col gap-1.5"
          >
            <p className="text-xs font-medium text-gray-500">
              {translator.translateText("On-call policies paged")}
            </p>
            <div className="flex flex-wrap items-center gap-1.5">
              {summary.onCallPolicyNames.map(
                (policyName: string): ReactElement => {
                  return (
                    <StatusBadge
                      key={policyName}
                      text={policyName}
                      type={StatusBadgeType.Success}
                      isUserContent={true}
                    />
                  );
                },
              )}
            </div>
          </div>
        ) : (
          <div
            data-testid={SLO_PAGING_CHAIN_BREAK_TEST_ID}
            className="flex flex-col gap-2.5 rounded-md border border-amber-200 bg-amber-50 p-3"
          >
            <div className="flex items-start gap-2 text-xs text-amber-800">
              <Icon
                icon={IconProp.Alert}
                className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-600"
              />
              <p className="min-w-0">
                {translator.translateText(
                  "No on-call policy is attached to your burn rate rules — alerts will open without paging anyone.",
                )}
              </p>
            </div>
            <div>
              <SloOverviewActionLink
                variant="secondary"
                title="Attach an on-call policy"
                icon={IconProp.Call}
                to={rulesRoute}
              />
            </div>
          </div>
        )}
      </div>
    );
  };

  return (
    <Card
      title="When this burns fast"
      description="Real-time paging chain when burn rate rules fire."
      headerLayout="stacked"
      rightElement={<SloOverviewActionLink title="Manage" to={rulesRoute} />}
    >
      <div data-testid={SLO_PAGING_CHAIN_CARD_TEST_ID}>{getBody()}</div>
    </Card>
  );
};

export default SloPagingChainCard;
