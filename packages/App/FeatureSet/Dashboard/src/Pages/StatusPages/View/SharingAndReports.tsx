import PageComponentProps from "../../PageComponentProps";
import {
  STATUS_PAGE_SHARING_REPORTS_TAB_NAMES,
  STATUS_PAGE_SHARING_REPORTS_TAB_QUERY_PARAM,
  StatusPageSharingReportsTab,
  readStatusPageSharingReportsTab,
} from "../../../Components/StatusPage/StatusPageViewTabs";
import StatusPageEmbeddedStatus from "./EmbeddedStatus";
import StatusPageMcp from "./Mcp";
import StatusPageReports from "./Reports";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import { useInRouterContext, useLocation } from "react-router-dom";

/*
 * Status page -> Advanced -> Sharing & Reports: one tabbed page combining
 * scheduled email Reports, Embedded Status badge, and MCP server access.
 * Old routes (/reports, /embedded, /mcp, /advanced-options) open their tab
 * directly so bookmarks and links keep working.
 */

export const STATUS_PAGE_SHARING_REPORTS_TABS_TEST_ID: string =
  "status-page-sharing-reports-tabs";

const getTabByName: (
  name: string,
) => StatusPageSharingReportsTab | undefined = (
  name: string,
): StatusPageSharingReportsTab | undefined => {
  return (
    Object.keys(
      STATUS_PAGE_SHARING_REPORTS_TAB_NAMES,
    ) as Array<StatusPageSharingReportsTab>
  ).find((tab: StatusPageSharingReportsTab): boolean => {
    return STATUS_PAGE_SHARING_REPORTS_TAB_NAMES[tab] === name;
  });
};

interface ContentProps extends PageComponentProps {
  searchFromRouter?: string | undefined;
}

const StatusPageSharingAndReportsContent: FunctionComponent<ContentProps> = (
  props: ContentProps,
): ReactElement => {
  const rawTab: string | null =
    props.searchFromRouter !== undefined
      ? new URLSearchParams(props.searchFromRouter).get(
          STATUS_PAGE_SHARING_REPORTS_TAB_QUERY_PARAM,
        )
      : Navigation.getQueryStringByName(
          STATUS_PAGE_SHARING_REPORTS_TAB_QUERY_PARAM,
        );
  const urlTab: StatusPageSharingReportsTab =
    readStatusPageSharingReportsTab(rawTab);

  const [externalTab, setExternalTab] = useState<
    StatusPageSharingReportsTab | undefined
  >(undefined);
  const lastSearchRef: React.MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(props.searchFromRouter);

  useEffect(() => {
    if (props.searchFromRouter !== lastSearchRef.current) {
      lastSearchRef.current = props.searchFromRouter;
      setExternalTab(urlTab);
    }
  }, [props.searchFromRouter, urlTab]);

  const tabs: Array<Tab> = [
    {
      name: STATUS_PAGE_SHARING_REPORTS_TAB_NAMES[
        StatusPageSharingReportsTab.Reports
      ],
      children: (
        <StatusPageReports
          key={StatusPageSharingReportsTab.Reports}
          {...props}
        />
      ),
    },
    {
      name: STATUS_PAGE_SHARING_REPORTS_TAB_NAMES[
        StatusPageSharingReportsTab.Embedded
      ],
      children: (
        <StatusPageEmbeddedStatus
          key={StatusPageSharingReportsTab.Embedded}
          {...props}
        />
      ),
    },
    {
      name: STATUS_PAGE_SHARING_REPORTS_TAB_NAMES[
        StatusPageSharingReportsTab.Mcp
      ],
      children: (
        <StatusPageMcp key={StatusPageSharingReportsTab.Mcp} {...props} />
      ),
    },
  ];

  return (
    <div data-testid={STATUS_PAGE_SHARING_REPORTS_TABS_TEST_ID}>
      <Tabs
        label="Sharing & Reports"
        tabs={tabs}
        initialTabName={STATUS_PAGE_SHARING_REPORTS_TAB_NAMES[urlTab]}
        selectedTabName={
          externalTab
            ? STATUS_PAGE_SHARING_REPORTS_TAB_NAMES[externalTab]
            : undefined
        }
        onTabChange={(tab: Tab): void => {
          const nextTab: StatusPageSharingReportsTab | undefined = getTabByName(
            tab.name,
          );

          if (!nextTab) {
            return;
          }

          Navigation.setQueryString({
            [STATUS_PAGE_SHARING_REPORTS_TAB_QUERY_PARAM]:
              nextTab === StatusPageSharingReportsTab.Reports ? null : nextTab,
          });
        }}
      />
    </div>
  );
};

const StatusPageSharingAndReportsWithRouter: FunctionComponent<
  PageComponentProps
> = (props: PageComponentProps): ReactElement => {
  const location: { search: string } = useLocation();

  return (
    <StatusPageSharingAndReportsContent
      {...props}
      searchFromRouter={location.search}
    />
  );
};

const StatusPageSharingAndReports: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const isInRouter: boolean = useInRouterContext();

  if (isInRouter) {
    return <StatusPageSharingAndReportsWithRouter {...props} />;
  }

  return <StatusPageSharingAndReportsContent {...props} />;
};

export default StatusPageSharingAndReports;
