import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import { useInRouterContext, useLocation } from "react-router-dom";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import EmailLogsTable from "./EmailLogsTable";
import SmsLogsTable from "./SmsLogsTable";
import CallLogsTable from "./CallLogsTable";
import PushLogsTable from "./PushLogsTable";
import WorkspaceLogsTable from "./WorkspaceLogsTable";
import WhatsAppLogsTable from "./WhatsAppLogsTable";
import TelegramLogsTable from "./TelegramLogsTable";
import WebhookLogsTable from "./WebhookLogsTable";
import {
  DEFAULT_NOTIFICATION_LOGS_TAB,
  NOTIFICATION_LOGS_TAB_NAMES,
  NOTIFICATION_LOGS_TAB_QUERY_PARAM,
  NotificationLogsTab,
  getNotificationLogsTabByName,
  readNotificationLogsTab,
} from "./NotificationLogsTabQuery";
import Query from "Common/Types/BaseDatabase/Query";
import BaseModel from "Common/Types/Workflow/Components/BaseModel";
import Navigation from "Common/UI/Utils/Navigation";

export interface NotificationLogsTabsProps {
  singularName?: string; // e.g., "incident", "alert", "scheduled maintenance", "status page" - optional for global logs
  query?: Query<BaseModel>; // query object to filter logs - optional for global logs
}

interface NotificationLogsTabsContentProps extends NotificationLogsTabsProps {
  searchFromRouter?: string | undefined;
}

const NotificationLogsTabsContent: FunctionComponent<
  NotificationLogsTabsContentProps
> = (props: NotificationLogsTabsContentProps): ReactElement => {
  const commonProps: {
    query: Query<BaseModel>;
    singularName?: string;
  } = {
    ...(props.singularName && { singularName: props.singularName }),
    query: props.query || {},
  };

  /*
   * The tab the address asks for (?tab=sms: NotificationLogsTabQuery), as
   * the verify dialog's link to what became of a code opens it (#7374).
   */
  const rawTab: string | null =
    props.searchFromRouter !== undefined
      ? new URLSearchParams(props.searchFromRouter).get(
          NOTIFICATION_LOGS_TAB_QUERY_PARAM,
        )
      : Navigation.getQueryStringByName(NOTIFICATION_LOGS_TAB_QUERY_PARAM);

  const requestedTab: NotificationLogsTab =
    readNotificationLogsTab(rawTab) || DEFAULT_NOTIFICATION_LOGS_TAB;

  const [externalTab, setExternalTab] = useState<
    NotificationLogsTab | undefined
  >(undefined);
  const lastSearchRef: React.MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(props.searchFromRouter);

  useEffect(() => {
    if (props.searchFromRouter !== lastSearchRef.current) {
      lastSearchRef.current = props.searchFromRouter;
      setExternalTab(requestedTab);
    }
  }, [props.searchFromRouter, requestedTab]);

  useEffect(() => {
    if (typeof window === "undefined") {
      return undefined;
    }

    const handlePopState: () => void = (): void => {
      const nextTab: NotificationLogsTab =
        readNotificationLogsTab(
          Navigation.getQueryStringByName(NOTIFICATION_LOGS_TAB_QUERY_PARAM),
        ) || DEFAULT_NOTIFICATION_LOGS_TAB;

      setExternalTab(nextTab);
    };

    window.addEventListener("popstate", handlePopState);

    return () => {
      window.removeEventListener("popstate", handlePopState);
    };
  }, []);

  return (
    <div>
      <Tabs
        label="Notification Logs"
        initialTabName={NOTIFICATION_LOGS_TAB_NAMES[requestedTab]}
        selectedTabName={
          externalTab ? NOTIFICATION_LOGS_TAB_NAMES[externalTab] : undefined
        }
        tabs={[
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.Email],
            children: <EmailLogsTable {...commonProps} />,
          },
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.SMS],
            children: <SmsLogsTable {...commonProps} />,
          },
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.WhatsApp],
            children: <WhatsAppLogsTable {...commonProps} />,
          },
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.Telegram],
            children: <TelegramLogsTable {...commonProps} />,
          },
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.Webhook],
            children: <WebhookLogsTable {...commonProps} />,
          },
          /*
           * A phone call and a push notification, by keys that name their
           * meaning (#11418): the bare "Call" is a function call in Chinese
           * (调用), Korean (호출) and Russian (Вызов), and the bare "Push" a
           * payment in Arabic (الدفع). English reads "Call" and "Push".
           */
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.Call],
            children: <CallLogsTable {...commonProps} />,
          },
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.Push],
            children: <PushLogsTable {...commonProps} />,
          },
          {
            name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.Workspace],
            children: <WorkspaceLogsTable {...commonProps} />,
          },
        ]}
        onTabChange={(tab: Tab): void => {
          const opened: NotificationLogsTab | null =
            getNotificationLogsTabByName(tab.name);

          if (!opened) {
            return;
          }

          setExternalTab(opened);

          Navigation.setQueryString({
            [NOTIFICATION_LOGS_TAB_QUERY_PARAM]:
              opened === DEFAULT_NOTIFICATION_LOGS_TAB ? null : opened,
          });
        }}
      />
    </div>
  );
};

const NotificationLogsTabsWithRouter: FunctionComponent<
  NotificationLogsTabsProps
> = (props: NotificationLogsTabsProps): ReactElement => {
  const location: { search: string } = useLocation();

  return (
    <NotificationLogsTabsContent
      {...props}
      searchFromRouter={location.search}
    />
  );
};

const NotificationLogsTabs: FunctionComponent<NotificationLogsTabsProps> = (
  props: NotificationLogsTabsProps,
): ReactElement => {
  const isInRouter: boolean = useInRouterContext();

  if (isInRouter) {
    return <NotificationLogsTabsWithRouter {...props} />;
  }

  return <NotificationLogsTabsContent {...props} />;
};

export default NotificationLogsTabs;
