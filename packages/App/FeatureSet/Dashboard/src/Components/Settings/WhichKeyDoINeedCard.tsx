import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export type CredentialHubKind =
  | "api-key"
  | "ingestion-key"
  | "mcp-server"
  | "probe"
  | "runner";

export interface ComponentProps {
  currentCredential: CredentialHubKind;
}

interface CredentialEntry {
  kind: CredentialHubKind;
  title: string;
  description: string;
  icon: IconProp;
  page: PageMap;
}

const CREDENTIAL_ENTRIES: ReadonlyArray<CredentialEntry> = [
  {
    kind: "api-key",
    title: translationKey("Project API Keys"),
    description: translationKey(
      "Automate OneUptime through the REST API, CLI, or Terraform using the ApiKey header.",
    ),
    icon: IconProp.Key,
    page: PageMap.SETTINGS_APIKEYS,
  },
  {
    kind: "ingestion-key",
    title: translationKey("Ingestion Keys"),
    description: translationKey(
      "Send OpenTelemetry logs, traces, metrics, profiles, and browser RUM telemetry.",
    ),
    icon: IconProp.CloudArrowUp,
    page: PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS,
  },
  {
    kind: "mcp-server",
    title: translationKey("MCP Server"),
    description: translationKey(
      "Connect AI assistants such as Claude or Cursor via OAuth or a project API key.",
    ),
    icon: IconProp.Terminal,
    page: PageMap.SETTINGS_MCP_SERVER,
  },
  {
    kind: "probe",
    title: translationKey("Probes"),
    description: translationKey(
      "Authenticate self-hosted monitoring probes that run checks from your network.",
    ),
    icon: IconProp.Signal,
    page: PageMap.MONITORS_SETTINGS_PROBES,
  },
  {
    kind: "runner",
    title: translationKey("Runners"),
    description: translationKey(
      "Authenticate self-hosted runbook and workflow runners inside your infrastructure.",
    ),
    icon: IconProp.Server,
    page: PageMap.RUNBOOKS_RUNNERS,
  },
];

/*
 * Credentials & Keys directory (#11686): helps administrators tell Project API
 * Keys, Telemetry Ingestion Keys, MCP Server connections, Probes, and Runners
 * apart and jump directly to the right credential page.
 */
const WhichKeyDoINeedCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <Card
      title="Which Key Do I Need?"
      description="Choose the right credential type for your integration, or jump to manage another key type."
      bodyClassName="mt-4"
    >
      <div
        data-testid="which-key-do-i-need-card"
        className="divide-y divide-gray-100 rounded-lg border border-gray-200 dark:divide-gray-800 dark:border-gray-800"
      >
        {CREDENTIAL_ENTRIES.map((entry: CredentialEntry): ReactElement => {
          const isCurrent: boolean = entry.kind === props.currentCredential;
          const targetRoute: Route = RouteUtil.populateRouteParams(
            RouteMap[entry.page] as Route,
          );

          return (
            <div
              key={entry.kind}
              className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
            >
              <div className="flex min-w-0 items-start gap-3">
                <span className="mt-0.5 inline-flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-md bg-gray-100 text-gray-600 dark:bg-gray-800 dark:text-gray-300">
                  <Icon icon={entry.icon} className="h-4 w-4" />
                </span>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-sm font-medium text-gray-900 dark:text-gray-100">
                      {translator.translateText(entry.title)}
                    </span>
                    {isCurrent ? (
                      <Pill
                        text="Current"
                        tone={PillTone.Neutral}
                        isDotHidden={true}
                      />
                    ) : (
                      <></>
                    )}
                  </div>
                  <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
                    {translator.translateText(entry.description)}
                  </p>
                </div>
              </div>
              {!isCurrent ? (
                <Link
                  to={targetRoute}
                  className="flex-shrink-0 text-sm font-medium text-indigo-600 hover:text-indigo-800 hover:underline dark:text-indigo-400 dark:hover:text-indigo-300"
                >
                  {translator.translateText("Open")}
                </Link>
              ) : (
                <></>
              )}
            </div>
          );
        })}
      </div>
    </Card>
  );
};

export default WhichKeyDoINeedCard;
