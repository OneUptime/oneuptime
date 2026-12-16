import MasterPage from "./Components/MasterPage/MasterPage";
import PageMap from "./Utils/PageMap";
import RouteMap, { RouteUtil } from "./Utils/RouteMap";
import StatusPageUtil from "./Utils/StatusPage";
import type { ManageLinkChannels } from "./Pages/Subscribe/ManageLinkRequestPage";
import {
  executeStatusPageCustomJavaScript,
  getPermittedStatusPageCustomization,
} from "./Utils/StatusPageCustomizations";
import i18n from "./Utils/i18n";
import Route from "Common/Types/API/Route";
import { VoidFunction } from "Common/Types/FunctionTypes";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import { RouteFallbackSkeleton } from "./Components/Skeleton/PageSkeletons";
import Navigation from "Common/UI/Utils/Navigation";
import React, { useState, lazy, Suspense } from "react";
import {
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import API from "./Utils/API";
import { sayServerMessage } from "./Utils/ServerMessageWords";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import StatusPageIncidentCategory from "Common/Models/DatabaseModels/StatusPageIncidentCategory";

// The server's sign-in messages, in the reader's language (#9212).
API.setServerMessageWords(sayServerMessage);

/*
 * Lazy load each route in its own split chunk so visitors landing on the
 * public Overview do not download Subscribe forms or Account/SSO auth pages.
 */
const ForgotPassword: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/ForgotPassword").default
> = lazy(() => {
  return import("./Pages/Accounts/ForgotPassword");
});
const Login: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/Login").default
> = lazy(() => {
  return import("./Pages/Accounts/Login");
});
const Logout: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/Logout").default
> = lazy(() => {
  return import("./Pages/Accounts/Logout");
});
const ResetPassword: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/ResetPassword").default
> = lazy(() => {
  return import("./Pages/Accounts/ResetPassword");
});
const MasterPassword: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/MasterPassword").default
> = lazy(() => {
  return import("./Pages/Accounts/MasterPassword");
});
const Sso: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/SSO").default
> = lazy(() => {
  return import("./Pages/Accounts/SSO");
});
const MagicLink: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/MagicLink").default
> = lazy(() => {
  return import("./Pages/Accounts/MagicLink");
});
const MagicLinkLogin: React.LazyExoticComponent<
  typeof import("./Pages/Accounts/MagicLinkLogin").default
> = lazy(() => {
  return import("./Pages/Accounts/MagicLinkLogin");
});
const AnnouncementDetail: React.LazyExoticComponent<
  typeof import("./Pages/Announcement/Detail").default
> = lazy(() => {
  return import("./Pages/Announcement/Detail");
});
const AnnouncementList: React.LazyExoticComponent<
  typeof import("./Pages/Announcement/List").default
> = lazy(() => {
  return import("./Pages/Announcement/List");
});
const IncidentDetail: React.LazyExoticComponent<
  typeof import("./Pages/Incidents/Detail").default
> = lazy(() => {
  return import("./Pages/Incidents/Detail");
});
const IncidentList: React.LazyExoticComponent<
  typeof import("./Pages/Incidents/List").default
> = lazy(() => {
  return import("./Pages/Incidents/List");
});
const PageNotFound: React.LazyExoticComponent<
  typeof import("./Pages/NotFound/PageNotFound").default
> = lazy(() => {
  return import("./Pages/NotFound/PageNotFound");
});
const Overview: React.LazyExoticComponent<
  typeof import("./Pages/Overview/Overview").default
> = lazy(() => {
  return import("./Pages/Overview/Overview");
});
const ScheduledEventDetail: React.LazyExoticComponent<
  typeof import("./Pages/ScheduledEvent/Detail").default
> = lazy(() => {
  return import("./Pages/ScheduledEvent/Detail");
});
const ScheduledEventList: React.LazyExoticComponent<
  typeof import("./Pages/ScheduledEvent/List").default
> = lazy(() => {
  return import("./Pages/ScheduledEvent/List");
});
const Requests: React.LazyExoticComponent<
  typeof import("./Pages/Requests/Requests").default
> = lazy(() => {
  return import("./Pages/Requests/Requests");
});
const EmailSubscribe: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/EmailSubscribe").default
> = lazy(() => {
  return import("./Pages/Subscribe/EmailSubscribe");
});
const SMSSubscribe: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/SmsSubscribe").default
> = lazy(() => {
  return import("./Pages/Subscribe/SmsSubscribe");
});
const UpdateSubscription: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/UpdateSubscription").default
> = lazy(() => {
  return import("./Pages/Subscribe/UpdateSubscription");
});
const ConfirmSubscription: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/ConfirmSubscription").default
> = lazy(() => {
  return import("./Pages/Subscribe/ConfirmSubscription");
});
const Unsubscribe: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/Unsubscribe").default
> = lazy(() => {
  return import("./Pages/Subscribe/Unsubscribe");
});
const SlackSubscribe: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/SlackSubscribe").default
> = lazy(() => {
  return import("./Pages/Subscribe/SlackSubscribe");
});
const MicrosoftTeamsSubscribe: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/MicrosoftTeamsSubscribe").default
> = lazy(() => {
  return import("./Pages/Subscribe/MicrosoftTeamsSubscribe");
});
const WebhookSubscribe: React.LazyExoticComponent<
  typeof import("./Pages/Subscribe/WebhookSubscribe").default
> = lazy(() => {
  return import("./Pages/Subscribe/WebhookSubscribe");
});
const PageForbidden: React.LazyExoticComponent<
  typeof import("./Pages/Forbidden/Forbidden").default
> = lazy(() => {
  return import("./Pages/Forbidden/Forbidden");
});

// The token-free form of a token-bearing route (see RouteUtil.tokenFreeRoute).
type TokenFreeRouteFunction = (route: string) => string;

const tokenFreeRoute: TokenFreeRouteFunction = (route: string): string => {
  return RouteUtil.tokenFreeRoute(route);
};

const App: () => JSX.Element = () => {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  const isPreview: boolean = StatusPageUtil.isPreviewPage();
  const [enableEmailSubscribers, setenableEmailSubscribers] =
    useState<boolean>(true);

  const [
    allowSubscribersToChooseResources,
    setAllowSubscribersToChooseResources,
  ] = useState<boolean>(false);

  const [
    allowSubscriberToChooseEventTypes,
    setAllowSubscriberToChooseEventTypes,
  ] = useState<boolean>(false);
  const [
    allowSubscriberToChooseIncidentCategories,
    setAllowSubscriberToChooseIncidentCategories,
  ] = useState<boolean>(false);
  const [incidentCategories, setIncidentCategories] = useState<
    Array<StatusPageIncidentCategory>
  >([]);

  const [enableSMSSubscribers, setenableSMSSubscribers] =
    useState<boolean>(false);
  const [enableSlackSubscribers, setenableSlackSubscribers] =
    useState<boolean>(false);
  const [enableMicrosoftTeamsSubscribers, setenableMicrosoftTeamsSubscribers] =
    useState<boolean>(false);
  const [enableWebhookSubscribers, setenableWebhookSubscribers] =
    useState<boolean>(false);
  /*
   * The page takes only its private users as subscribers: a reader
   * subscribes by email, with the address they sign in with
   * (Common/Types/StatusPage/SubscriberRestrictions).
   */
  const [subscribeWithSignInEmail, setSubscribeWithSignInEmail] =
    useState<boolean>(false);
  const [statusPageName, setStatusPageName] = useState<string>("");
  const [statusPageLogoFileId, setStatusPageLogoFileId] = useState<string>("");
  // The logo made for the dark theme, shown instead while the page is dark.
  const [statusPageDarkThemeLogoFileId, setStatusPageDarkThemeLogoFileId] =
    useState<string>("");
  const [isPrivateStatusPage, setIsPrivateStatusPage] =
    useState<boolean>(false);

  /*
   * The channels whose Subscribe page has a Manage Existing Subscription tab,
   * for the unsubscribe page's way to a new link - and, of them, email and
   * SMS for the Confirm Subscription page's, when a link to confirm has
   * expired.
   */
  const manageLinkChannels: ManageLinkChannels = {
    enableEmailSubscribers: enableEmailSubscribers,
    enableSMSSubscribers: enableSMSSubscribers,
    enableSlackSubscribers: enableSlackSubscribers,
    enableMicrosoftTeamsSubscribers: enableMicrosoftTeamsSubscribers,
    enableWebhookSubscribers: enableWebhookSubscribers,
  };

  const [hasEnabledSSO, setHasEnabledSSO] = useState<boolean>(false);
  const [forceSSO, setForceSSO] = useState<boolean>(false);
  // Whether private users may ask for a sign-in link (StatusPageMagicLink).
  const [enableMagicLinkLogin, setEnableMagicLinkLogin] =
    useState<boolean>(false);

  const [javascript, setJavaScript] = useState<string | null>(null);
  const [allowStatusPageCustomizations, setAllowStatusPageCustomizations] =
    useState<boolean>(false);

  const onPageLoadComplete: VoidFunction = (): void => {
    executeStatusPageCustomJavaScript(javascript, {
      allowStatusPageCustomizations: allowStatusPageCustomizations,
      isPreview: isPreview,
    });
  };

  return (
    <MasterPage
      isPreview={isPreview}
      enableSMSSubscribers={enableSMSSubscribers}
      enableEmailSubscribers={enableEmailSubscribers}
      enableSlackSubscribers={enableSlackSubscribers}
      enableMicrosoftTeamsSubscribers={enableMicrosoftTeamsSubscribers}
      enableWebhookSubscribers={enableWebhookSubscribers}
      isPrivateStatusPage={isPrivateStatusPage}
      onLoadComplete={(masterpage: JSONObject) => {
        const serverAllowsStatusPageCustomizations: boolean =
          masterpage["allowStatusPageCustomizations"] === true;

        setAllowStatusPageCustomizations(serverAllowsStatusPageCustomizations);

        /*
         * The page's name as its visitors read it: its Page Title, else its
         * name, which the server sends as pageTitle (#7467). A new page has
         * no Page Title, and its tab read "Status Page".
         */
        document.title =
          (JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.pageTitle",
          ) as string | null) || i18n.t("common.statusPage");

        document
          .querySelector('meta[name="description"]')
          ?.setAttribute(
            "content",
            (JSONFunctions.getJSONValueInPath(
              masterpage || {},
              "statusPage.pageDescription",
            ) as string | null) || "",
          );

        const javascript: string | null = JSONFunctions.getJSONValueInPath(
          masterpage || {},
          "statusPage.customJavaScript",
        ) as string | null;
        setJavaScript(
          getPermittedStatusPageCustomization(javascript, {
            allowStatusPageCustomizations: serverAllowsStatusPageCustomizations,
            isPreview: isPreview,
          }),
        );

        const statusPageName: string | null = JSONFunctions.getJSONValueInPath(
          masterpage || {},
          "statusPage.pageTitle",
        ) as string | null;

        const isPrivateStatusPage: boolean = !JSONFunctions.getJSONValueInPath(
          masterpage || {},
          "statusPage.isPublicStatusPage",
        ) as boolean;

        const enableMasterPassword: boolean = Boolean(
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.enableMasterPassword",
          ) as boolean,
        );

        const enableEmailSubscribers: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.enableEmailSubscribers",
          ) as boolean;

        const enableSMSSubscribers: boolean = JSONFunctions.getJSONValueInPath(
          masterpage || {},
          "statusPage.enableSmsSubscribers",
        ) as boolean;

        const enableSlackSubscribers: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.enableSlackSubscribers",
          ) as boolean;

        const enableMicrosoftTeamsSubscribers: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.enableMicrosoftTeamsSubscribers",
          ) as boolean;

        const enableWebhookSubscribers: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.enableWebhookSubscribers",
          ) as boolean;

        const allowSubscribersToChooseResources: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.allowSubscribersToChooseResources",
          ) as boolean;

        const allowSubscribersToChooseEventTypes: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.allowSubscribersToChooseEventTypes",
          ) as boolean;

        const allowSubscribersToChooseIncidentCategories: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.allowSubscribersToChooseIncidentCategories",
          ) === true;

        setAllowSubscribersToChooseResources(allowSubscribersToChooseResources);
        setAllowSubscriberToChooseEventTypes(
          allowSubscribersToChooseEventTypes,
        );
        setAllowSubscriberToChooseIncidentCategories(
          allowSubscribersToChooseIncidentCategories,
        );
        setIncidentCategories(
          BaseModel.fromJSONArray(
            (masterpage["incidentCategories"] as JSONArray) || [],
            StatusPageIncidentCategory,
          ),
        );

        const limitSubscribersToPrivateUsers: boolean =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.limitSubscribersToPrivateUsers",
          ) === true;

        // A page that takes only its private users takes only their email.
        setSubscribeWithSignInEmail(limitSubscribersToPrivateUsers);
        setenableSMSSubscribers(
          enableSMSSubscribers && !limitSubscribersToPrivateUsers,
        );
        setenableSlackSubscribers(
          enableSlackSubscribers && !limitSubscribersToPrivateUsers,
        );
        setenableMicrosoftTeamsSubscribers(
          enableMicrosoftTeamsSubscribers && !limitSubscribersToPrivateUsers,
        );
        setenableWebhookSubscribers(
          enableWebhookSubscribers && !limitSubscribersToPrivateUsers,
        );
        setenableEmailSubscribers(enableEmailSubscribers);

        /*
         * Kept for this page alone, under its id, which the master page set
         * for this tab before it handed the page's settings over.
         */
        StatusPageUtil.setIsPrivateStatusPage(isPrivateStatusPage);
        setIsPrivateStatusPage(isPrivateStatusPage);
        StatusPageUtil.setRequiresMasterPassword(enableMasterPassword);

        /*
         * Nothing for a page with no name: each page that names it says
         * "Status Page" in the reader's language instead.
         */
        setStatusPageName(statusPageName || "");

        const fileId: string | null = JSONFunctions.getJSONValueInPath(
          masterpage || {},
          "statusPage.logoFileId",
        ) as string | null;

        setStatusPageLogoFileId(fileId || "");

        const darkThemeLogoFileId: string | null =
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.darkThemeLogoFileId",
          ) as string | null;

        setStatusPageDarkThemeLogoFileId(darkThemeLogoFileId || "");

        setHasEnabledSSO(
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "hasEnabledSSO",
          ) as boolean,
        );

        setForceSSO(
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.requireSsoForLogin",
          ) as boolean,
        );

        // Worked out by the server, by the rule it signs in with.
        setEnableMagicLinkLogin(
          JSONFunctions.getJSONValueInPath(
            masterpage || {},
            "statusPage.enableMagicLinkLogin",
          ) === true,
        );
      }}
    >
      <Suspense fallback={<RouteFallbackSkeleton />}>
        <Routes>
          {/* Live */}
          <PageRoute
            path={RouteMap[PageMap.OVERVIEW]?.toString() || ""}
            element={
              <Overview
                pageRoute={RouteMap[PageMap.OVERVIEW] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.FORBIDDEN]?.toString() || ""}
            element={
              <PageForbidden
                pageRoute={RouteMap[PageMap.FORBIDDEN] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.LOGIN]?.toString() || ""}
            element={
              <Login
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                hasEnabledSSOConfig={hasEnabledSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.MAGIC_LINK]?.toString() || ""}
            element={
              <MagicLink
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.MAGIC_LINK_LOGIN]?.toString() || "",
            )}
            element={
              <MagicLinkLogin
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.MAGIC_LINK_LOGIN]?.toString() || ""}
            element={
              <MagicLinkLogin
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.MASTER_PASSWORD]?.toString() || ""}
            element={
              <MasterPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SSO]?.toString() || ""}
            element={
              <Sso
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.RESET_PASSWORD]?.toString() || "",
            )}
            element={
              <ResetPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.RESET_PASSWORD]?.toString() || ""}
            element={
              <ResetPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.FORGOT_PASSWORD]?.toString() || ""}
            element={
              <ForgotPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SCHEDULED_EVENT_DETAIL]?.toString() || ""}
            element={
              <ScheduledEventDetail
                pageRoute={RouteMap[PageMap.SCHEDULED_EVENT_DETAIL] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SCHEDULED_EVENT_LIST]?.toString() || ""}
            element={
              <ScheduledEventList
                pageRoute={RouteMap[PageMap.SCHEDULED_EVENT_LIST] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.REQUESTS]?.toString() || ""}
            element={
              <Requests
                pageRoute={RouteMap[PageMap.REQUESTS] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.INCIDENT_DETAIL]?.toString() || ""}
            element={
              <IncidentDetail
                pageRoute={RouteMap[PageMap.INCIDENT_DETAIL] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.INCIDENT_LIST]?.toString() || ""}
            element={
              <IncidentList
                pageRoute={RouteMap[PageMap.INCIDENT_LIST] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.ANNOUNCEMENT_DETAIL]?.toString() || ""}
            element={
              <AnnouncementDetail
                pageRoute={RouteMap[PageMap.ANNOUNCEMENT_DETAIL] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.ANNOUNCEMENT_LIST]?.toString() || ""}
            element={
              <AnnouncementList
                pageRoute={RouteMap[PageMap.ANNOUNCEMENT_LIST] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SUBSCRIBE_EMAIL]?.toString() || ""}
            element={
              <EmailSubscribe
                pageRoute={RouteMap[PageMap.SUBSCRIBE_EMAIL] as Route}
                subscribeWithSignInEmail={subscribeWithSignInEmail}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SUBSCRIBE_SMS]?.toString() || ""}
            element={
              <SMSSubscribe
                pageRoute={RouteMap[PageMap.SUBSCRIBE_SMS] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          {/*
           * The subscriber's manage page, in both the form its link arrives in
           * and the token-free form SensitiveUrlToken leaves in the address
           * bar - which is also where the unsubscribe page's "manage instead"
           * link goes. The page reads the link's credential from the session,
           * not from the route.
           */}
          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.UPDATE_SUBSCRIPTION]?.toString() || "",
            )}
            element={
              <UpdateSubscription
                pageRoute={RouteMap[PageMap.UPDATE_SUBSCRIPTION] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.UPDATE_SUBSCRIPTION]?.toString() || ""}
            element={
              <UpdateSubscription
                pageRoute={RouteMap[PageMap.UPDATE_SUBSCRIPTION] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.CONFIRM_SUBSCRIPTION]?.toString() || ""}
            element={
              <ConfirmSubscription
                pageRoute={RouteMap[PageMap.CONFIRM_SUBSCRIPTION] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                signUpChannels={manageLinkChannels}
              />
            }
          />

          {/*
           * The unsubscribe page, in both the form its link arrives in and the
           * token-free form SensitiveUrlToken leaves in the address bar. Like
           * the sign-in pages it runs none of the page's custom JavaScript.
           */}
          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.UNSUBSCRIBE]?.toString() || "",
            )}
            element={
              <Unsubscribe
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                manageLinkChannels={manageLinkChannels}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.UNSUBSCRIBE]?.toString() || ""}
            element={
              <Unsubscribe
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                manageLinkChannels={manageLinkChannels}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SUBSCRIBE_SLACK]?.toString() || ""}
            element={
              <SlackSubscribe
                pageRoute={RouteMap[PageMap.SUBSCRIBE_SLACK] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SUBSCRIBE_MICROSOFT_TEAMS]?.toString() || ""}
            element={
              <MicrosoftTeamsSubscribe
                pageRoute={RouteMap[PageMap.SUBSCRIBE_MICROSOFT_TEAMS] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.SUBSCRIBE_WEBHOOKS]?.toString() || ""}
            element={
              <WebhookSubscribe
                pageRoute={RouteMap[PageMap.SUBSCRIBE_WEBHOOKS] as Route}
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          {/* Preview */}

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_OVERVIEW]?.toString() || ""}
            element={
              <Overview
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_OVERVIEW] as Route}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_SUBSCRIBE_EMAIL]?.toString() || ""}
            element={
              <EmailSubscribe
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_SUBSCRIBE_EMAIL] as Route}
                subscribeWithSignInEmail={subscribeWithSignInEmail}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.PREVIEW_UPDATE_SUBSCRIPTION]?.toString() || "",
            )}
            element={
              <UpdateSubscription
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_UPDATE_SUBSCRIPTION] as Route
                }
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_UPDATE_SUBSCRIPTION]?.toString() || ""
            }
            element={
              <UpdateSubscription
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_UPDATE_SUBSCRIPTION] as Route
                }
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_SUBSCRIBE_SMS]?.toString() || ""}
            element={
              <SMSSubscribe
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                pageRoute={RouteMap[PageMap.PREVIEW_SUBSCRIBE_SMS] as Route}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_SUBSCRIBE_SLACK]?.toString() || ""}
            element={
              <SlackSubscribe
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                pageRoute={RouteMap[PageMap.PREVIEW_SUBSCRIBE_SLACK] as Route}
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_SUBSCRIBE_MICROSOFT_TEAMS]?.toString() ||
              ""
            }
            element={
              <MicrosoftTeamsSubscribe
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_SUBSCRIBE_MICROSOFT_TEAMS] as Route
                }
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_SUBSCRIBE_WEBHOOKS]?.toString() || ""
            }
            element={
              <WebhookSubscribe
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                allowSubscribersToChooseEventTypes={
                  allowSubscriberToChooseEventTypes
                }
                allowSubscribersToChooseIncidentCategories={
                  allowSubscriberToChooseIncidentCategories
                }
                incidentCategories={incidentCategories}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_SUBSCRIBE_WEBHOOKS] as Route
                }
                allowSubscribersToChooseResources={
                  allowSubscribersToChooseResources
                }
                enableEmailSubscribers={enableEmailSubscribers}
                enableSMSSubscribers={enableSMSSubscribers}
                enableSlackSubscribers={enableSlackSubscribers}
                enableMicrosoftTeamsSubscribers={
                  enableMicrosoftTeamsSubscribers
                }
                enableWebhookSubscribers={enableWebhookSubscribers}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_LOGOUT]?.toString() || ""}
            element={<Logout />}
          />

          <PageRoute
            path={RouteMap[PageMap.LOGOUT]?.toString() || ""}
            element={<Logout />}
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_DETAIL]?.toString() || ""
            }
            element={
              <ScheduledEventDetail
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_DETAIL] as Route
                }
              />
            }
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_LIST]?.toString() || ""
            }
            element={
              <ScheduledEventList
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_LIST] as Route
                }
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_REQUESTS]?.toString() || ""}
            element={
              <Requests
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_REQUESTS] as Route}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL]?.toString() || ""}
            element={
              <IncidentDetail
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_INCIDENT_LIST]?.toString() || ""}
            element={
              <IncidentList
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_INCIDENT_LIST] as Route}
              />
            }
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_ANNOUNCEMENT_DETAIL]?.toString() || ""
            }
            element={
              <AnnouncementDetail
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_ANNOUNCEMENT_DETAIL] as Route
                }
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_ANNOUNCEMENT_LIST]?.toString() || ""}
            element={
              <AnnouncementList
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_ANNOUNCEMENT_LIST] as Route}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_FORBIDDEN]?.toString() || ""}
            element={
              <PageForbidden
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.PREVIEW_FORBIDDEN] as Route}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_LOGIN]?.toString() || ""}
            element={
              <Login
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                hasEnabledSSOConfig={hasEnabledSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_MAGIC_LINK]?.toString() || ""}
            element={
              <MagicLink
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.PREVIEW_MAGIC_LINK_LOGIN]?.toString() || "",
            )}
            element={
              <MagicLinkLogin
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_MAGIC_LINK_LOGIN]?.toString() || ""}
            element={
              <MagicLinkLogin
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
                enableMagicLinkLogin={enableMagicLinkLogin}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_MASTER_PASSWORD]?.toString() || ""}
            element={
              <MasterPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
              />
            }
          />

          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.PREVIEW_RESET_PASSWORD]?.toString() || "",
            )}
            element={
              <ResetPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_RESET_PASSWORD]?.toString() || ""}
            element={
              <ResetPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_FORGOT_PASSWORD]?.toString() || ""}
            element={
              <ForgotPassword
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_SSO]?.toString() || ""}
            element={
              <Sso
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                forceSSO={forceSSO}
              />
            }
          />

          <PageRoute
            path={
              RouteMap[PageMap.PREVIEW_CONFIRM_SUBSCRIPTION]?.toString() || ""
            }
            element={
              <ConfirmSubscription
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={
                  RouteMap[PageMap.PREVIEW_CONFIRM_SUBSCRIPTION] as Route
                }
                signUpChannels={manageLinkChannels}
              />
            }
          />

          <PageRoute
            path={tokenFreeRoute(
              RouteMap[PageMap.PREVIEW_UNSUBSCRIBE]?.toString() || "",
            )}
            element={
              <Unsubscribe
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                manageLinkChannels={manageLinkChannels}
              />
            }
          />

          <PageRoute
            path={RouteMap[PageMap.PREVIEW_UNSUBSCRIBE]?.toString() || ""}
            element={
              <Unsubscribe
                statusPageName={statusPageName}
                logoFileId={new ObjectID(statusPageLogoFileId)}
                darkThemeLogoFileId={
                  new ObjectID(statusPageDarkThemeLogoFileId)
                }
                manageLinkChannels={manageLinkChannels}
              />
            }
          />

          {/* 👇️ only match this when no other routes match */}

          <PageRoute
            path="*"
            element={
              <PageNotFound
                onLoadComplete={() => {
                  onPageLoadComplete();
                }}
                pageRoute={RouteMap[PageMap.NOT_FOUND] as Route}
              />
            }
          />
        </Routes>
      </Suspense>
    </MasterPage>
  );
};

export default App;
