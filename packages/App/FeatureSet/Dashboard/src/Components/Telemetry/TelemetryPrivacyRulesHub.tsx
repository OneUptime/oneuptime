import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import AppLink from "../AppLink/AppLink";
import PageComponentProps from "../../Pages/PageComponentProps";
import LogsSettingsScrubRules from "../../Pages/Logs/Settings/ScrubRules";
import TracesSettingsScrubRules from "../../Pages/Traces/Settings/ScrubRules";
import MetricsSettingsPipelineRules from "../../Pages/Metrics/Settings/PipelineRules";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";

/*
 * UNIFIED TELEMETRY PRIVACY & SCRUBBING RULES HUB (#11684).
 *
 * Brings Log Scrub Rules, Trace Scrub Rules, and Metric Scrub & Drop Rules
 * together in one place under Project Settings > Telemetry & APM > Privacy &
 * Scrubbing, linked directly from Data Security > In Your Telemetry and every
 * "Scrub It" / "Drop This Metric" confirmation.
 */

export type TelemetryPrivacyTab = "logs" | "traces" | "metrics";

export const TELEMETRY_PRIVACY_TAB_QUERY_PARAM: string = "tab";

export function parseTelemetryPrivacyTab(
  raw: string | null | undefined,
): TelemetryPrivacyTab {
  const normalized: string = (raw || "").trim().toLowerCase();

  if (normalized === "traces" || normalized === "trace") {
    return "traces";
  }

  if (normalized === "metrics" || normalized === "metric") {
    return "metrics";
  }

  return "logs";
}

interface PrivacyTabOption {
  id: TelemetryPrivacyTab;
  label: string;
  icon: IconProp;
}

const PRIVACY_TABS: ReadonlyArray<PrivacyTabOption> = [
  {
    id: "logs",
    label: translationKey("Log Scrub Rules"),
    icon: IconProp.Logs,
  },
  {
    id: "traces",
    label: translationKey("Trace Scrub Rules"),
    icon: IconProp.Activity,
  },
  {
    id: "metrics",
    label: translationKey("Metric Scrub & Drop Rules"),
    icon: IconProp.ChartBar,
  },
];

export interface TelemetryPrivacyRulesHubProps extends PageComponentProps {
  initialTab?: TelemetryPrivacyTab | undefined;
}

const TelemetryPrivacyRulesHub: FunctionComponent<
  TelemetryPrivacyRulesHubProps
> = (props: TelemetryPrivacyRulesHubProps): ReactElement => {
  const translator: Translator = useTranslator();

  const [activeTab, setActiveTab] = useState<TelemetryPrivacyTab>(() => {
    if (props.initialTab) {
      return props.initialTab;
    }

    return parseTelemetryPrivacyTab(
      Navigation.getQueryStringByName(TELEMETRY_PRIVACY_TAB_QUERY_PARAM),
    );
  });

  useEffect(() => {
    if (props.initialTab) {
      setActiveTab(props.initialTab);
    }
  }, [props.initialTab]);

  const handleSelectTab: (tab: TelemetryPrivacyTab) => void = useCallback(
    (tab: TelemetryPrivacyTab): void => {
      setActiveTab(tab);
      Navigation.setQueryString({
        [TELEMETRY_PRIVACY_TAB_QUERY_PARAM]: tab,
      });
    },
    [],
  );

  const dataSecurityTelemetryRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.DATA_SECURITY_TELEMETRY] as Route,
  );

  return (
    <div className="space-y-4" data-testid="telemetry-privacy-rules-hub">
      <div className="rounded-xl border border-gray-200 bg-white px-5 py-4 shadow-sm">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="min-w-0">
            <h1 className="text-base font-semibold text-gray-900">
              {translator.translateText("Telemetry Privacy & Scrubbing Rules")}
            </h1>
            <p className="mt-1 text-sm text-gray-500">
              {translator.translateText(
                "Manage PII scrubbing and drop rules across logs, traces, and metrics in one place. Rules created from Data Security appear here automatically.",
              )}
            </p>
          </div>
          <AppLink
            to={dataSecurityTelemetryRoute}
            dataTestId="telemetry-privacy-open-data-security"
            className="inline-flex flex-none items-center gap-1.5 rounded-md border border-gray-200 bg-white px-3 py-1.5 text-xs font-medium text-indigo-700 shadow-sm hover:border-indigo-300 hover:bg-indigo-50"
          >
            <Icon icon={IconProp.ShieldCheck} className="h-3.5 w-3.5" />
            <span>
              {translator.translateText("View Data Security findings")}
            </span>
          </AppLink>
        </div>

        <div
          className="mt-4 -mb-4 flex gap-1 overflow-x-auto border-t border-gray-100 pt-1"
          role="tablist"
          aria-label={translator.translateText(
            "Telemetry Privacy & Scrubbing Rules",
          )}
          data-testid="telemetry-privacy-tabs"
        >
          {PRIVACY_TABS.map((tab: PrivacyTabOption): ReactElement => {
            const isActive: boolean = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={isActive}
                data-testid={`telemetry-privacy-tab-${tab.id}`}
                onClick={() => {
                  handleSelectTab(tab.id);
                }}
                className={`inline-flex flex-none items-center gap-1.5 border-b-2 px-3 py-2.5 text-sm font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                  isActive
                    ? "border-indigo-500 text-indigo-700"
                    : "border-transparent text-gray-600 hover:border-gray-300 hover:text-gray-900"
                }`}
              >
                <Icon icon={tab.icon} className="h-4 w-4" />
                <span>{translator.translateText(tab.label)}</span>
              </button>
            );
          })}
        </div>
      </div>

      <div role="tabpanel" data-testid={`telemetry-privacy-panel-${activeTab}`}>
        {activeTab === "logs" && <LogsSettingsScrubRules {...props} />}
        {activeTab === "traces" && <TracesSettingsScrubRules {...props} />}
        {activeTab === "metrics" && <MetricsSettingsPipelineRules {...props} />}
      </div>
    </div>
  );
};

export default TelemetryPrivacyRulesHub;
