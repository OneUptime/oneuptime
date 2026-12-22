import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { fetchProjectTelemetryIngestionBudgetStatus } from "../TelemetryIngestionBudget/ProjectTelemetryIngestionBudget";
import Route from "Common/Types/API/Route";
import { Green, Yellow } from "Common/Types/BrandColors";
import IconProp from "Common/Types/Icon/IconProp";
import {
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetStatus,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Pill from "Common/UI/Components/Pill/Pill";
import { formatTelemetryIngestionBudgetBytes } from "Common/UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetWords";
import { getTelemetryUsageSignalTitle } from "Common/UI/Components/TelemetryUsage/TelemetryUsageWords";
import Navigation from "Common/UI/Utils/Navigation";
import {
  formatList,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Billing-page guardrails card (Project Settings > Billing and Invoices >
 * Billing): surfaces active daily telemetry ingestion caps, explains the
 * automatic spend alerts sent to project owners and finance contacts,
 * clarifies that prepaid Auto Recharge does not cap metered telemetry, and
 * links directly to Signal Budgets and Ingestion Key limits.
 */

export const TELEMETRY_SPENDING_GUARDRAILS_CARD_TITLE: string = translationKey(
  "Telemetry Spending Controls & Alerts",
);

export const TELEMETRY_SPENDING_GUARDRAILS_CARD_DESCRIPTION: string =
  translationKey(
    "Cap daily telemetry ingestion to avoid unexpected bills, and see how automatic spend alerts protect this project.",
  );

export interface DailyBudgetCapSummary {
  hasAnyCap: boolean;
  summaryText: string;
}

export const summarizeActiveDailyBudgets: (
  status: TelemetryIngestionBudgetStatus | null,
  translator: Translator,
) => DailyBudgetCapSummary = (
  status: TelemetryIngestionBudgetStatus | null,
  translator: Translator,
): DailyBudgetCapSummary => {
  if (!status) {
    return {
      hasAnyCap: false,
      summaryText:
        translator.translateText("No daily ingestion cap configured.") ||
        "No daily ingestion cap configured.",
    };
  }

  const entries: Array<string> = [];

  if (
    status.projectTotal &&
    status.projectTotal.dailyBudgetBytes !== null &&
    status.projectTotal.dailyBudgetBytes > 0
  ) {
    entries.push(
      translator.translateTemplate("All signals: {{limit}} per day", {
        limit: formatTelemetryIngestionBudgetBytes(
          status.projectTotal.dailyBudgetBytes,
          translator,
        ),
      }),
    );
  }

  for (const signalStatus of status.project.signals) {
    const signal: TelemetryIngestionBudgetSignalStatus = signalStatus;
    if (signal.dailyBudgetBytes !== null && signal.dailyBudgetBytes > 0) {
      entries.push(
        translator.translateTemplate("{{signal}}: {{limit}} per day", {
          signal: getTelemetryUsageSignalTitle(signal.signal, translator),
          limit: formatTelemetryIngestionBudgetBytes(
            signal.dailyBudgetBytes,
            translator,
          ),
        }),
      );
    }
  }

  if (entries.length === 0) {
    return {
      hasAnyCap: false,
      summaryText:
        translator.translateText(
          "No daily ingestion cap configured. Set a daily GB cap per signal or per ingestion key to limit metered spend.",
        ) ||
        "No daily ingestion cap configured. Set a daily GB cap per signal or per ingestion key to limit metered spend.",
    };
  }

  return {
    hasAnyCap: true,
    summaryText: formatList(entries, translator),
  };
};

const TelemetrySpendingGuardrailsCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [budgetStatus, setBudgetStatus] =
    useState<TelemetryIngestionBudgetStatus | null>(null);
  const [hasLoadedBudgets, setHasLoadedBudgets] = useState<boolean>(false);

  useEffect(() => {
    let isCancelled: boolean = false;

    fetchProjectTelemetryIngestionBudgetStatus()
      .then((status: TelemetryIngestionBudgetStatus): void => {
        if (!isCancelled) {
          setBudgetStatus(status);
          setHasLoadedBudgets(true);
        }
      })
      .catch((): void => {
        if (!isCancelled) {
          setBudgetStatus(null);
          setHasLoadedBudgets(true);
        }
      });

    return () => {
      isCancelled = true;
    };
  }, []);

  const capSummary: DailyBudgetCapSummary = summarizeActiveDailyBudgets(
    budgetStatus,
    translator,
  );

  return (
    <div data-testid="telemetry-spending-guardrails-card">
      <Card
        title={TELEMETRY_SPENDING_GUARDRAILS_CARD_TITLE}
        description={TELEMETRY_SPENDING_GUARDRAILS_CARD_DESCRIPTION}
        buttons={[
          {
            title: "Manage Usage & Budgets",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.ChartBar,
            onClick: () => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.SETTINGS_USAGE_HISTORY] as Route,
                ),
              );
            },
          },
          {
            title: "Ingestion Key Limits",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Key,
            onClick: () => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS] as Route,
                ),
              );
            },
          },
        ]}
      >
        <div className="divide-y divide-gray-100">
          <div className="flex flex-wrap items-start justify-between gap-3 py-3 first:pt-0 last:pb-0">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium text-gray-900">
                {translator.translateText("Daily Ingestion Caps")}
              </div>
              <p className="mt-1 text-sm text-gray-500">
                {hasLoadedBudgets
                  ? capSummary.summaryText
                  : translator.translateText(
                      "Checking configured daily ingestion caps...",
                    )}
              </p>
            </div>
            {hasLoadedBudgets ? (
              <Pill
                text={capSummary.hasAnyCap ? "Active" : "No cap set"}
                color={capSummary.hasAnyCap ? Green : Yellow}
              />
            ) : (
              <></>
            )}
          </div>

          <div className="flex flex-wrap items-start justify-between gap-3 py-3 first:pt-0 last:pb-0">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium text-gray-900">
                {translator.translateText("Automatic Spend Alerts")}
              </div>
              <p className="mt-1 text-sm text-gray-500">
                {translator.translateText(
                  "Project owners and finance contacts are automatically emailed if monthly telemetry spend crosses key milestones or spikes more than 3x your recent daily average.",
                )}
              </p>
            </div>
            <Pill text="Enabled" color={Green} />
          </div>

          <div className="py-3 first:pt-0 last:pb-0">
            <div className="text-sm font-medium text-gray-900">
              {translator.translateText("Metered Billing vs. Auto Recharge")}
            </div>
            <p className="mt-1 text-sm text-gray-500">
              {translator.translateText(
                "Auto Recharge in Notification Settings and AI Credits applies only to prepaid SMS, call and AI balances. Metered telemetry and active monitors are billed on your monthly invoice — use Signal Budgets or Ingestion Key limits to cap telemetry volume.",
              )}
            </p>
          </div>
        </div>
      </Card>
    </div>
  );
};

export default TelemetrySpendingGuardrailsCard;
