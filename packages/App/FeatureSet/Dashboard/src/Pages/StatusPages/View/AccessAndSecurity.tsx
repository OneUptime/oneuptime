import PageComponentProps from "../../PageComponentProps";
import {
  STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES,
  STATUS_PAGE_ACCESS_SECURITY_TAB_QUERY_PARAM,
  StatusPageAccessSecurityTab,
  readStatusPageAccessSecurityTab,
} from "../../../Components/StatusPage/StatusPageViewTabs";
import StatusPageAccess from "./AuthenticationSettings";
import StatusPagePrivateUsers from "./PrivateUser";
import StatusPageSCIM from "./SCIM";
import StatusPageSingleSignOn from "./SingleSignOn";
import { STATUS_PAGE_SINGLE_SIGN_ON_PROTOCOL_QUERY_PARAM } from "Common/Types/StatusPage/StatusPageSingleSignOnProtocol";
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
 * Status page -> Advanced -> Access & Security: one tabbed page combining
 * Access (who can see the page), Private Users, Single Sign-On (SAML & OIDC),
 * and SCIM. Every old route (/authentication-settings, /private-users, /sso,
 * /oidc, /scim, /access) forwards to its tab here so bookmarks, emails and
 * internal links keep working seamlessly.
 */

export const STATUS_PAGE_ACCESS_SECURITY_TABS_TEST_ID: string =
  "status-page-access-security-tabs";

const getTabByName: (
  name: string,
) => StatusPageAccessSecurityTab | undefined = (
  name: string,
): StatusPageAccessSecurityTab | undefined => {
  return (
    Object.keys(
      STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES,
    ) as Array<StatusPageAccessSecurityTab>
  ).find((tab: StatusPageAccessSecurityTab): boolean => {
    return STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[tab] === name;
  });
};

interface ContentProps extends PageComponentProps {
  searchFromRouter?: string | undefined;
}

const StatusPageAccessAndSecurityContent: FunctionComponent<ContentProps> = (
  props: ContentProps,
): ReactElement => {
  const rawTab: string | null =
    props.searchFromRouter !== undefined
      ? new URLSearchParams(props.searchFromRouter).get(
          STATUS_PAGE_ACCESS_SECURITY_TAB_QUERY_PARAM,
        )
      : Navigation.getQueryStringByName(
          STATUS_PAGE_ACCESS_SECURITY_TAB_QUERY_PARAM,
        );
  const urlTab: StatusPageAccessSecurityTab =
    readStatusPageAccessSecurityTab(rawTab);

  const [externalTab, setExternalTab] = useState<
    StatusPageAccessSecurityTab | undefined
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
      name: STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[
        StatusPageAccessSecurityTab.Access
      ],
      children: (
        <StatusPageAccess key={StatusPageAccessSecurityTab.Access} {...props} />
      ),
    },
    {
      name: STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[
        StatusPageAccessSecurityTab.PrivateUsers
      ],
      children: (
        <StatusPagePrivateUsers
          key={StatusPageAccessSecurityTab.PrivateUsers}
          {...props}
        />
      ),
    },
    {
      name: STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[
        StatusPageAccessSecurityTab.SingleSignOn
      ],
      children: (
        <StatusPageSingleSignOn
          key={StatusPageAccessSecurityTab.SingleSignOn}
          {...props}
        />
      ),
    },
    {
      name: STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[
        StatusPageAccessSecurityTab.Scim
      ],
      children: (
        <StatusPageSCIM key={StatusPageAccessSecurityTab.Scim} {...props} />
      ),
    },
  ];

  return (
    <div data-testid={STATUS_PAGE_ACCESS_SECURITY_TABS_TEST_ID}>
      <Tabs
        label="Access & Security"
        tabs={tabs}
        initialTabName={STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[urlTab]}
        selectedTabName={
          externalTab
            ? STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES[externalTab]
            : undefined
        }
        onTabChange={(tab: Tab): void => {
          const nextTab: StatusPageAccessSecurityTab | undefined = getTabByName(
            tab.name,
          );

          if (!nextTab) {
            return;
          }

          Navigation.setQueryString({
            [STATUS_PAGE_ACCESS_SECURITY_TAB_QUERY_PARAM]:
              nextTab === StatusPageAccessSecurityTab.Access ? null : nextTab,
            ...(nextTab !== StatusPageAccessSecurityTab.SingleSignOn
              ? { [STATUS_PAGE_SINGLE_SIGN_ON_PROTOCOL_QUERY_PARAM]: null }
              : {}),
          });
        }}
      />
    </div>
  );
};

const StatusPageAccessAndSecurityWithRouter: FunctionComponent<
  PageComponentProps
> = (props: PageComponentProps): ReactElement => {
  const location: { search: string } = useLocation();

  return (
    <StatusPageAccessAndSecurityContent
      {...props}
      searchFromRouter={location.search}
    />
  );
};

const StatusPageAccessAndSecurity: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const isInRouter: boolean = useInRouterContext();

  if (isInRouter) {
    return <StatusPageAccessAndSecurityWithRouter {...props} />;
  }

  return <StatusPageAccessAndSecurityContent {...props} />;
};

export default StatusPageAccessAndSecurity;
