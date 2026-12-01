import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../PageComponentProps";
import AuditLogsTable from "../../Components/AuditLogs/AuditLogsTable";
import {
  getRecordIdOfAuditLogsPage,
  RECORD_HISTORY_QUERY_PARAM,
} from "../../Components/AuditLogs/RecordHistoryPages";
import AuditLogsSettings from "./AuditLogsSettings";
import AuditLogExport from "./AuditLogExport";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Link from "Common/UI/Components/Link/Link";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import Navigation from "Common/UI/Utils/Navigation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";

export type AuditLogsTabId = "logs" | "settings" | "export";

export interface ComponentProps extends PageComponentProps {
  initialTab?: AuditLogsTabId | undefined;
}

const TAB_NAME_BY_ID: Record<AuditLogsTabId, string> = {
  logs: translationKey("Audit Logs"),
  settings: translationKey("Settings"),
  export: translationKey("Export"),
};

const TAB_PAGE_BY_NAME: Record<string, PageMap> = {
  [TAB_NAME_BY_ID.logs]: PageMap.SETTINGS_AUDIT_LOGS,
  [TAB_NAME_BY_ID.settings]: PageMap.SETTINGS_AUDIT_LOGS_SETTINGS,
  [TAB_NAME_BY_ID.export]: PageMap.SETTINGS_AUDIT_LOGS_EXPORT,
};

/*
 * The project's audit log, its retention settings, and its export streams in
 * one tabbed page. All three legacy URLs (/settings/audit-logs,
 * /settings/audit-logs/settings, /settings/audit-logs/export) remain valid
 * deep links into their respective tabs.
 *
 * Also supports one record's history (#10290) via ?recordId=<id> on the
 * Audit Logs tab.
 */
const SettingsAuditLogs: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const activeTab: AuditLogsTabId = props.initialTab || "logs";

  const recordId: ObjectID | null = getRecordIdOfAuditLogsPage(
    Navigation.getQueryStringByName(RECORD_HISTORY_QUERY_PARAM),
  );

  const logsTabContent: ReactElement = !recordId ? (
    <AuditLogsTable
      title="Audit Logs"
      description="Every change made to the resources in this project, and every time its members sign in or out."
    />
  ) : (
    <div className="space-y-3">
      <p data-testid="audit-logs-one-record" className="text-sm text-gray-600">
        {translator.translateText("Only the changes to one record are shown.")}{" "}
        <Link
          to={RouteUtil.getPageRoute(PageMap.SETTINGS_AUDIT_LOGS)}
          dataTestId="audit-logs-show-every-change"
          className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
        >
          {translator.translateText("Show every change")}
        </Link>
      </p>
      <AuditLogsTable
        title="Record History"
        description="Who changed this record, what they changed and when."
        rootResourceId={recordId}
      />
    </div>
  );

  const tabs: Array<Tab> = [
    {
      name: TAB_NAME_BY_ID.logs,
      children: logsTabContent,
    },
    {
      name: TAB_NAME_BY_ID.settings,
      children: (
        <AuditLogsSettings
          {...props}
          pageRoute={RouteMap[PageMap.SETTINGS_AUDIT_LOGS_SETTINGS] as Route}
        />
      ),
    },
    {
      name: TAB_NAME_BY_ID.export,
      children: (
        <AuditLogExport
          {...props}
          pageRoute={RouteMap[PageMap.SETTINGS_AUDIT_LOGS_EXPORT] as Route}
        />
      ),
    },
  ];

  return (
    <Tabs
      label="Audit Logs"
      tabs={tabs}
      urlParamKey={false}
      initialTabName={TAB_NAME_BY_ID[activeTab]}
      selectedTabName={TAB_NAME_BY_ID[activeTab]}
      onTabChange={(tab: Tab): void => {
        const targetPage: PageMap | undefined = TAB_PAGE_BY_NAME[tab.name];
        if (!targetPage) {
          return;
        }
        const targetRoute: Route = RouteUtil.populateRouteParams(
          RouteMap[targetPage] as Route,
        );
        if (!Navigation.isOnThisPage(targetRoute)) {
          Navigation.navigate(targetRoute);
        }
      }}
    />
  );
};

export default SettingsAuditLogs;
