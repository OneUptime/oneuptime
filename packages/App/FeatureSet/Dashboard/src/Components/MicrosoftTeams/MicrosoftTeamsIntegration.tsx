import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
} from "react";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import CardMoreMenu from "Common/UI/Components/Card/CardMoreMenu";
import CardSections from "Common/UI/Components/Card/CardSections";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import IconProp from "Common/Types/Icon/IconProp";
import Navigation from "Common/UI/Utils/Navigation";
import URL from "Common/Types/API/URL";
import {
  APP_API_URL,
  BILLING_ENABLED,
  HOME_URL,
  MicrosoftTeamsAppClientId,
} from "Common/UI/Config";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import API from "Common/UI/Utils/API/API";
import Exception from "Common/Types/Exception/Exception";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import WorkspaceProjectAuthToken, {
  MicrosoftTeamsMiscData,
} from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import WorkspaceUserAuthToken from "Common/Models/DatabaseModels/WorkspaceUserAuthToken";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import MicrosoftTeamsIntegrationDocumentation from "./MicrosoftTeamsIntegrationDocumentation";
import Link from "Common/UI/Components/Link/Link";
import { ButtonStyleType as SharedButtonStyle } from "Common/UI/Components/Button/Button";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import TeamsAvailableModal from "./TeamsAvailableModal";
import MicrosoftTeamsChatsCard from "./MicrosoftTeamsChatsCard";
import { getMicrosoftTeamsAppLink } from "./MicrosoftTeamsAppLink";
import MicrosoftTeamsChannelsCard from "./MicrosoftTeamsChannelsCard";
import ConnectedWorkspaces from "../../Utils/Workspace/ConnectedWorkspaces";
import {
  TemplateValue,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ConnectCallbackNotice, {
  ConnectCallbackNoticeState,
  useConnectCallbackNotice,
} from "../Workspace/ConnectCallbackNotice";
import {
  CONNECT_REQUEST_QUERY_PARAM,
  CONNECT_START_PAGE_QUERY_PARAM,
  ConnectProvider,
  ConnectStartPage,
} from "Common/Types/Workspace/ConnectCallback";
import ConnectRequestNotice, {
  ConnectRequestConnecting,
  ConnectRequestState,
  useConnectRequest,
} from "../Workspace/ConnectRequestNotice";
import UninstallWorkspaceConfirm, {
  MANAGE_WORKSPACE_CONNECTION,
} from "../Workspace/UninstallWorkspaceConfirm";
import AskToConnectCard from "../Workspace/AskToConnectCard";
import WorkspaceBrokenStatus, {
  WorkspaceBrokenScope,
} from "../Workspace/WorkspaceBrokenStatus";
import { WORKSPACE_BROKEN_WORDS } from "../Workspace/WorkspaceBrokenWords";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import ConnectAnotherTeamsOrganizationConfirm, {
  CONNECT_ANOTHER_TEAMS_ORGANIZATION_MENU_ITEM,
} from "./ConnectAnotherTeamsOrganizationConfirm";
import {
  getMicrosoftTeamsOrganizationName,
  MicrosoftTeamsOrganizationShown,
  readMicrosoftTeamsOrganization,
} from "./MicrosoftTeamsOrganization";

// The full setup guide, folded at the bottom of a self-hosted install's page.
export const MICROSOFT_TEAMS_SETUP_GUIDE_TEST_ID: string =
  "microsoft-teams-setup-guide";

export const MICROSOFT_TEAMS_SETUP_GUIDE_TITLE: string = translationKey(
  "Full Microsoft Teams setup guide",
);

export const MICROSOFT_TEAMS_SETUP_GUIDE_DESCRIPTION: string = translationKey(
  "Azure app registration, Azure Bot resource, permissions and app manifest upload — every step, including the ones that are easy to miss.",
);

/*
 * What each card of the Microsoft Teams settings says. The project's cards
 * (Project Settings only) and your own are apart: consenting, installing
 * and uninstalling the app are the project's, connecting your account is
 * yours.
 */
export const TEAMS_CONSENT_COMPLETED_DESCRIPTION: string = translationKey(
  "Consent is granted for your Microsoft 365 organization, so OneUptime can post to your teams' channels.",
);

/*
 * The project's card and yours name the organization the project is
 * connected to (MicrosoftTeamsOrganization): every Microsoft sign-in for
 * the project goes there, and Microsoft stops anybody from another one on
 * its own page - "Selected user account does not exist in tenant
 * 'Contoso'" - without sending them back. By its name and domain when
 * admin consent kept them, else by its tenant id.
 */
export const TEAMS_CONSENT_COMPLETED_FOR_ORGANIZATION_DESCRIPTION: string =
  translationKey(
    "Consent is granted for the Microsoft 365 organization {{organization}}, so OneUptime can post to its teams' channels.",
  );

export const TEAMS_CONSENT_COMPLETED_FOR_TENANT_DESCRIPTION: string =
  translationKey(
    "Consent is granted for the Microsoft 365 organization with tenant ID {{tenantId}}, so OneUptime can post to its teams' channels.",
  );

/*
 * Consent asked for again (Reset Admin Consent) is pinned to the
 * organization the project is connected to: the card says which.
 */
export const TEAMS_GRANT_CONSENT_AGAIN_FOR_ORGANIZATION_DESCRIPTION: string =
  translationKey(
    "A Microsoft 365 admin of the organization {{organization}} grants the OneUptime app consent again, so it can post to its teams' channels.",
  );

export const TEAMS_GRANT_CONSENT_AGAIN_FOR_TENANT_DESCRIPTION: string =
  translationKey(
    "A Microsoft 365 admin of the organization with tenant ID {{tenantId}} grants the OneUptime app consent again, so it can post to its teams' channels.",
  );

export const TEAMS_GRANT_CONSENT_DESCRIPTION: string = translationKey(
  "A Microsoft 365 admin grants the OneUptime app consent for your whole organization, so it can post to channels.",
);

export const CONNECT_YOUR_TEAMS_ACCOUNT_IN_ORGANIZATION_DESCRIPTION: string =
  translationKey(
    "This project is connected to the Microsoft 365 organization {{organization}}. Sign in with your account there to acknowledge incidents and get messages from OneUptime as yourself, in Microsoft Teams.",
  );

export const CONNECT_YOUR_TEAMS_ACCOUNT_IN_TENANT_DESCRIPTION: string =
  translationKey(
    "This project is connected to the Microsoft 365 organization with tenant ID {{tenantId}}. Sign in with your account there to acknowledge incidents and get messages from OneUptime as yourself, in Microsoft Teams.",
  );

export const YOUR_TEAMS_ACCOUNT_CONNECTED_TITLE: string = translationKey(
  "Your Microsoft Teams account is connected",
);

export const YOUR_TEAMS_ACCOUNT_CONNECTED_DESCRIPTION: string = translationKey(
  "Buttons and commands in Microsoft Teams act as you, with your permissions in this project. Open the OneUptime app in Microsoft Teams and type “home” to see your on-call shifts and the open incidents.",
);

export const CONNECT_YOUR_TEAMS_ACCOUNT_TITLE: string = translationKey(
  "Connect your Microsoft Teams account",
);

export const CONNECT_YOUR_TEAMS_ACCOUNT_DESCRIPTION: string = translationKey(
  "Acknowledge incidents and get messages from OneUptime as yourself, in Microsoft Teams.",
);

export const OPEN_TEAMS_APP_TITLE: string = translationKey(
  "Open OneUptime in Microsoft Teams",
);

export const TEAMS_NOT_CONNECTED_TO_PROJECT_TITLE: string = translationKey(
  "Microsoft Teams is not connected to this project yet",
);

export const TEAMS_NOT_CONNECTED_TO_PROJECT_DESCRIPTION: string =
  translationKey(
    "A Project Admin connects it under Project Settings → Workspace → Microsoft Teams. Then you can connect your own Microsoft Teams account here.",
  );

// The OneUptime app in the server's Microsoft Teams (MicrosoftTeamsAppLink).
export { getMicrosoftTeamsAppLink };

export interface ComponentProps {
  onConnected: VoidFunction;
  onDisconnected: VoidFunction;
  hideProjectCards?: boolean | undefined; // hide project-level cards (e.g. on User Settings)
  /*
   * The page this is on, which Microsoft sends the browser back to: the
   * project's settings unless said otherwise.
   */
  startPage?: ConnectStartPage | undefined;
}

const MicrosoftTeamsIntegration: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [error, setError] = React.useState<ReactElement | null>(null);

  // What a connection that came back unmade says (?error=).
  const connectCallback: ConnectCallbackNoticeState = useConnectCallbackNotice({
    provider: ConnectProvider.MicrosoftTeams,
  });

  /*
   * A Connect button pressed in Microsoft Teams (?connect=), and what became
   * of the press once the account was connected (?pressed=); or the Connect
   * button of a message asking everybody to connect (?connectAccount=).
   */
  const connectRequest: ConnectRequestState = useConnectRequest({
    provider: ConnectProvider.MicrosoftTeams,
  });

  // On its way to Microsoft to sign in, for a Connect button pressed in Teams.
  const [isConnectingFromTeams, setIsConnectingFromTeams] =
    React.useState<boolean>(false);

  const [isLoading, setIsLoading] = React.useState<boolean>(true);

  const [isUserAccountConnected, setIsUserAccountConnected] =
    React.useState<boolean>(false);
  const [userAuthTokenId, setWorkspaceUserAuthTokenId] =
    React.useState<ObjectID | null>(null);
  const [projectAuthTokenId, setWorkspaceProjectAuthTokenId] =
    React.useState<ObjectID | null>(null);
  const [isProjectAccountConnected, setIsProjectAccountConnected] =
    React.useState<boolean>(false);
  const [isButtonLoading, setIsButtonLoading] = React.useState<boolean>(false);
  const [isAdminConsentCompleted, setIsAdminConsentCompleted] =
    React.useState<boolean>(false);
  const [isRefreshTeamsLoading, setIsRefreshTeamsLoading] =
    React.useState<boolean>(false);

  // Uninstalling, asked first (UninstallWorkspaceConfirm).
  const [isUninstallConfirmOpen, setIsUninstallConfirmOpen] =
    React.useState<boolean>(false);
  const [isUninstalling, setIsUninstalling] = React.useState<boolean>(false);
  const [uninstallError, setUninstallError] = React.useState<string>("");

  // The organization the project is connected to; null while it is not.
  const [organization, setOrganization] =
    React.useState<MicrosoftTeamsOrganizationShown | null>(null);

  /*
   * Since when Microsoft Teams refuses OneUptime's posts, and what it said,
   * when it does (#12939): the project's card says so, with Connect Again.
   */
  const [brokenSince, setBrokenSince] = React.useState<Date | null>(null);
  const [brokenReason, setBrokenReason] = React.useState<string | null>(null);

  /*
   * Moving the project to another organization, asked first
   * (ConnectAnotherTeamsOrganizationConfirm).
   */
  const [isConnectAnotherConfirmOpen, setIsConnectAnotherConfirmOpen] =
    React.useState<boolean>(false);
  const [isDisconnectingForAnother, setIsDisconnectingForAnother] =
    React.useState<boolean>(false);
  const [connectAnotherError, setConnectAnotherError] =
    React.useState<string>("");

  // Teams Modal state
  interface TeamItem {
    id: string;
    name: string;
  }

  const [isTeamsModalOpen, setIsTeamsModalOpen] =
    React.useState<boolean>(false);
  const [teams, setTeams] = React.useState<Array<TeamItem>>([]);
  const [isTeamsLoading, setIsTeamsLoading] = React.useState<boolean>(false);
  const [teamsError, setTeamsError] = React.useState<string>("");

  const loadTeams: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setTeamsError("");
      setIsTeamsLoading(true);

      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromURL(APP_API_URL).addRoute("/microsoft-teams/teams"),
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const data: JSONObject = response.data as JSONObject;
      const list: Array<TeamItem> = ((data["teams"] as Array<JSONObject>) || [])
        .map((t: JSONObject) => {
          return {
            id: (t["id"] as string) || "",
            name: (t["name"] as string) || "",
          };
        })
        .filter((t: TeamItem) => {
          return t.id && t.name;
        });

      setTeams(list);
    } catch (err) {
      setTeamsError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsTeamsLoading(false);
    }
  };

  const openTeamsModal: VoidFunction = (): void => {
    setIsTeamsModalOpen(true);
    // Load teams on open
    loadTeams().catch((error: Exception) => {
      setTeamsError(API.getFriendlyErrorMessage(error));
    });
  };

  useEffect(() => {
    if (isProjectAccountConnected) {
      props.onConnected();
    } else {
      props.onDisconnected();
    }
  }, [isProjectAccountConnected]);

  const loadItems: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setError(null);
      setIsLoading(true);

      // check if the project is already connected with Microsoft Teams.
      const projectAuth: ListResult<WorkspaceProjectAuthToken> =
        await ModelAPI.getList<WorkspaceProjectAuthToken>({
          modelType: WorkspaceProjectAuthToken,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            workspaceType: WorkspaceType.MicrosoftTeams,
          },
          select: {
            _id: true,
            miscData: true,
            workspaceProjectId: true,
            brokenSince: true,
            brokenReason: true,
          },
          limit: 1,
          skip: 0,
          sort: {
            createdAt: SortOrder.Descending,
          },
        });

      if (projectAuth.data.length > 0) {
        const miscData: MicrosoftTeamsMiscData = projectAuth.data[0]!
          .miscData! as MicrosoftTeamsMiscData;

        setWorkspaceProjectAuthTokenId(projectAuth.data[0]!.id);
        setBrokenSince(projectAuth.data[0]!.brokenSince || null);
        setBrokenReason(projectAuth.data[0]!.brokenReason || null);

        setOrganization(
          readMicrosoftTeamsOrganization({
            miscData: projectAuth.data[0]!.miscData,
            workspaceProjectId: projectAuth.data[0]!.workspaceProjectId,
          }),
        );

        // Check if admin consent is granted
        const adminConsentGranted: boolean =
          miscData.adminConsentGranted || false;
        setIsAdminConsentCompleted(adminConsentGranted);

        // Project is connected if there's a project auth token
        setIsProjectAccountConnected(true);
      }

      // fetch user auth token.

      const userAuth: ListResult<WorkspaceUserAuthToken> =
        await ModelAPI.getList<WorkspaceUserAuthToken>({
          modelType: WorkspaceUserAuthToken,
          query: {
            userId: UserUtil.getUserId()!,
            workspaceType: WorkspaceType.MicrosoftTeams,
          },
          select: {
            _id: true,
            miscData: true,
          },
          limit: 1,
          skip: 0,
          sort: {
            createdAt: SortOrder.Descending,
          },
        });

      if (userAuth.data.length > 0) {
        setIsUserAccountConnected(true);
        setWorkspaceUserAuthTokenId(userAuth.data[0]!.id);
      }
    } catch (error) {
      setError(
        <div>
          <ErrorInSentence
            message={API.getFriendlyErrorMessage(error as Error)}
            showWhereToLook={true}
          />
        </div>,
      );
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    /*
     * A connection that came back unmade is said above the page
     * (connectCallback), which loads as usual, its Connect button right
     * there to try again. What Microsoft said is never shown: the callback
     * sends a code, not words.
     */
    loadItems().catch((error: Exception) => {
      setError(
        <div>
          <ErrorInSentence
            message={API.getFriendlyErrorMessage(error)}
            showWhereToLook={true}
          />
        </div>,
      );
    });
  }, []);

  /*
   * Starts "sign in with Microsoft Teams" for the press a Connect button in
   * Teams stands for (`connect`), and takes the browser there. A press that
   * can no longer be used - spent, or expired - is answered by the server
   * with a 400: the page says so, its own Connect button right below.
   * Without a token (the Connect button of a message asking everybody to
   * connect) it is the sign-in the page's own Connect button starts.
   */
  type StartSignInFromTeamsFunction = (token: string | null) => Promise<void>;

  const startSignInFromTeams: StartSignInFromTeamsFunction = async (
    token: string | null,
  ): Promise<void> => {
    const signInUrl: URL = URL.fromURL(APP_API_URL)
      .addRoute("/microsoft-teams/sign-in-url")
      .addQueryParam(
        CONNECT_START_PAGE_QUERY_PARAM,
        props.startPage || ConnectStartPage.ProjectSettings,
      );

    if (token) {
      signInUrl.addQueryParam(CONNECT_REQUEST_QUERY_PARAM, token);
    }

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: signInUrl,
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      if (token && response.statusCode === 400) {
        setIsConnectingFromTeams(false);
        connectRequest.markLinkGone(isUserAccountConnected);
        return;
      }

      throw response;
    }

    const authorizationUrl: string | undefined = (response.data as JSONObject)[
      "authorizationUrl"
    ] as string | undefined;

    if (!authorizationUrl) {
      throw new Error(
        translator.translateTemplate(
          "OneUptime could not start the Microsoft Teams connection. Please try again.",
        ),
      );
    }

    Navigation.navigate(URL.fromString(authorizationUrl));
  };

  /*
   * Opened from a Connect button in Microsoft Teams: the account is connected
   * straight away - the sign-in starts on its own, carrying the press, so
   * the person presses nothing more here. Only once the page knows the
   * project is connected to Microsoft Teams; otherwise it shows as usual.
   */
  useEffect(() => {
    if (isLoading || !connectRequest.connectToken) {
      return;
    }

    const token: string = connectRequest.connectToken;
    connectRequest.takeToken();

    if (!isProjectAccountConnected || !MicrosoftTeamsAppClientId) {
      return;
    }

    setIsConnectingFromTeams(true);

    /*
     * A start that fails is said above the page, which shows as usual: its
     * own Connect button is right there to try again.
     */
    startSignInFromTeams(token).catch((error: Exception) => {
      setIsConnectingFromTeams(false);
      connectRequest.markStartFailed(API.getFriendlyErrorMessage(error));
    });
  }, [isLoading, isProjectAccountConnected]);

  /*
   * Opened from the Connect button of the message a project admin had
   * OneUptime send everybody (`?connectAccount=true`, WorkspaceAskToConnect):
   * somebody whose account is not connected yet is taken to Microsoft to
   * connect it straight away. Somebody connected already sees the page as
   * usual - it says so - and so does everybody while the project itself is
   * not connected to Microsoft Teams.
   */
  useEffect(() => {
    if (isLoading || !connectRequest.connectAccount) {
      return;
    }

    connectRequest.takeConnectAccount();

    if (
      // A Connect button's press, opened with it, signs in for that press.
      connectRequest.connectToken ||
      isUserAccountConnected ||
      !isProjectAccountConnected ||
      !MicrosoftTeamsAppClientId
    ) {
      return;
    }

    setIsConnectingFromTeams(true);

    startSignInFromTeams(null).catch((error: Exception) => {
      setIsConnectingFromTeams(false);
      connectRequest.markStartFailed(API.getFriendlyErrorMessage(error));
    });
  }, [isLoading, isProjectAccountConnected, isUserAccountConnected]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (isConnectingFromTeams) {
    return (
      <ConnectRequestConnecting provider={ConnectProvider.MicrosoftTeams} />
    );
  }

  if (error) {
    return (
      <Fragment>
        <ConnectCallbackNotice state={connectCallback} />
        <ConnectRequestNotice state={connectRequest} />
        <ErrorMessage message={error} />
      </Fragment>
    );
  }

  let cardTitle: string = "";
  let cardDescription: string = "";
  let cardButtons: Array<CardButtonSchema> = [];

  /*
   * Your own Microsoft Teams account, connected: what that lets you do, the
   * app to open - direct messages and its Home need it added for you - and
   * how to undo it. The project's own connection is the card above, on
   * Project Settings only.
   */
  if (isUserAccountConnected && isProjectAccountConnected) {
    cardTitle = YOUR_TEAMS_ACCOUNT_CONNECTED_TITLE;
    cardDescription = YOUR_TEAMS_ACCOUNT_CONNECTED_DESCRIPTION;
    cardButtons = [
      {
        title: OPEN_TEAMS_APP_TITLE,
        buttonStyle: SharedButtonStyle.NORMAL,
        icon: IconProp.ExternalLink,
        onClick: () => {
          window.open(
            getMicrosoftTeamsAppLink(MicrosoftTeamsAppClientId || ""),
            "_blank",
            "noopener,noreferrer",
          );
        },
      },
      {
        title: `Disconnect`,
        isLoading: isButtonLoading,
        buttonStyle: SharedButtonStyle.DANGER_OUTLINE,
        onClick: async () => {
          try {
            setIsButtonLoading(true);
            setError(null);
            if (userAuthTokenId) {
              await ModelAPI.deleteItem({
                modelType: WorkspaceUserAuthToken,
                id: userAuthTokenId!,
              });

              setIsUserAccountConnected(false);
              setWorkspaceUserAuthTokenId(null);
            } else {
              setError(
                <div>
                  {translator.translateText(
                    "Looks like the user auth token id is not set properly. Please try again.",
                  )}
                </div>,
              );
            }
          } catch (error) {
            setError(
              <div>
                <ErrorInSentence
                  message={API.getFriendlyErrorMessage(error as Exception)}
                  showWhereToLook={true}
                />
              </div>,
            );
          }
          setIsButtonLoading(false);
        },
        icon: IconProp.Close,
      },
    ];
  }

  /*
   * The server builds the Microsoft URL and records a single-use `state` for
   * this user and project; the callback trusts only that record. The browser
   * never chooses the project or user a connection is written to.
   */
  type NavigateToAuthorizationUrlFunction = (route: string) => Promise<void>;

  const navigateToAuthorizationUrl: NavigateToAuthorizationUrlFunction = async (
    route: string,
  ): Promise<void> => {
    try {
      setError(null);

      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          // Microsoft sends the browser back to this page.
          url: URL.fromURL(APP_API_URL)
            .addRoute(route)
            .addQueryParam(
              CONNECT_START_PAGE_QUERY_PARAM,
              props.startPage || ConnectStartPage.ProjectSettings,
            ),
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const authorizationUrl: string | undefined = (
        response.data as JSONObject
      )["authorizationUrl"] as string | undefined;

      if (!authorizationUrl) {
        throw new Error(
          translator.translateTemplate(
            "OneUptime could not start the Microsoft Teams connection. Please try again.",
          ),
        );
      }

      Navigation.navigate(URL.fromString(authorizationUrl));
    } catch (error) {
      setError(
        <div>
          <ErrorInSentence
            message={API.getFriendlyErrorMessage(error as Exception)}
            showWhereToLook={true}
          />
        </div>,
      );
    }
  };

  const connectWithTeams: VoidFunction = (): void => {
    if (MicrosoftTeamsAppClientId) {
      if (!ProjectUtil.getCurrentProjectId()) {
        setError(
          <div>
            {translator.translateText(
              "Looks like you have not selected any project. Please select a project to continue.",
            )}
          </div>,
        );
        return;
      }

      if (!UserUtil.getUserId()) {
        setError(
          <div>
            {translator.translateText(
              "You are signed out. Please sign in to continue.",
            )}
          </div>,
        );
        return;
      }

      navigateToAuthorizationUrl("/microsoft-teams/sign-in-url").catch(
        (error: Exception) => {
          setError(
            <div>
              <ErrorInSentence
                message={API.getFriendlyErrorMessage(error)}
                showWhereToLook={true}
              />
            </div>,
          );
        },
      );
    } else {
      setError(
        <div>
          {translator.translateText(
            "Looks like the Microsoft Teams App Client ID is not set in the environment variables when you installed OneUptime. For more information, please check this guide to set up Microsoft Teams App properly:",
          )}{" "}
          <Link
            to={new Route("/docs/self-hosted/microsoft-teams-integration")}
            openInNewTab={true}
          >
            {translator.translateText("Microsoft Teams Integration")}
          </Link>
        </div>,
      );
    }
  };

  type GetConnectWithTeamsButtonFunction = (title: string) => CardButtonSchema;

  const getConnectWithTeamsButton: GetConnectWithTeamsButtonFunction = (
    title: string,
  ): CardButtonSchema => {
    return {
      title: title || `Connect with Microsoft Teams`,
      buttonStyle: SharedButtonStyle.PRIMARY,
      onClick: () => {
        return connectWithTeams();
      },
      icon: IconProp.MicrosoftTeams,
    };
  };

  const startAdminConsent: VoidFunction = (): void => {
    if (!ProjectUtil.getCurrentProjectId() || !UserUtil.getUserId()) {
      setError(
        <div>
          {translator.translateText("Missing project or user context.")}
        </div>,
      );
      return;
    }

    navigateToAuthorizationUrl("/microsoft-teams/admin-consent").catch(
      (error: Exception) => {
        setError(
          <div>
            <ErrorInSentence
              message={API.getFriendlyErrorMessage(error)}
              showWhereToLook={true}
            />
          </div>,
        );
      },
    );
  };

  const refreshTeams: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setIsRefreshTeamsLoading(true);
      setError(null);

      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromURL(APP_API_URL).addRoute(
            `/microsoft-teams/refresh-teams`,
          ),
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      // Reload the component to get updated teams
      await loadItems();
    } catch (error) {
      setError(
        <div>
          <ErrorInSentence
            message={API.getFriendlyErrorMessage(error as Exception)}
            showWhereToLook={true}
          />
        </div>,
      );
    } finally {
      setIsRefreshTeamsLoading(false);
    }
  };

  /*
   * The organization the project is connected to, by name - or null when
   * only its tenant id is known (MicrosoftTeamsOrganization).
   */
  const organizationName: TemplateValue | null = organization
    ? getMicrosoftTeamsOrganizationName(organization)
    : null;
  const organizationTenantId: string | null = organization?.tenantId || null;

  /*
   * The project's card, once consent is granted: which organization it is
   * granted for, so whoever reads it can tell whether it is theirs.
   */
  const consentCompletedDescription: string = organizationName
    ? translator.translateTemplate(
        TEAMS_CONSENT_COMPLETED_FOR_ORGANIZATION_DESCRIPTION,
        { organization: organizationName },
      )
    : organizationTenantId
      ? translator.translateTemplate(
          TEAMS_CONSENT_COMPLETED_FOR_TENANT_DESCRIPTION,
          { tenantId: organizationTenantId },
        )
      : TEAMS_CONSENT_COMPLETED_DESCRIPTION;

  /*
   * The project's card while consent is asked for: for any organization
   * when the project is not connected yet; for the one it is connected to
   * when consent is asked for again (Reset Admin Consent), where Microsoft
   * takes only an admin of that organization.
   */
  const grantConsentDescription: string = !isProjectAccountConnected
    ? TEAMS_GRANT_CONSENT_DESCRIPTION
    : organizationName
      ? translator.translateTemplate(
          TEAMS_GRANT_CONSENT_AGAIN_FOR_ORGANIZATION_DESCRIPTION,
          { organization: organizationName },
        )
      : organizationTenantId
        ? translator.translateTemplate(
            TEAMS_GRANT_CONSENT_AGAIN_FOR_TENANT_DESCRIPTION,
            { tenantId: organizationTenantId },
          )
        : TEAMS_GRANT_CONSENT_DESCRIPTION;

  /*
   * The project is connected, you are not: connect your own account, in
   * the organization the project is connected to - the one Microsoft signs
   * you in to, and stops you at if your account is not in it.
   */
  if (!isUserAccountConnected && isProjectAccountConnected) {
    cardTitle = CONNECT_YOUR_TEAMS_ACCOUNT_TITLE;
    cardDescription = organizationName
      ? translator.translateTemplate(
          CONNECT_YOUR_TEAMS_ACCOUNT_IN_ORGANIZATION_DESCRIPTION,
          { organization: organizationName },
        )
      : organizationTenantId
        ? translator.translateTemplate(
            CONNECT_YOUR_TEAMS_ACCOUNT_IN_TENANT_DESCRIPTION,
            { tenantId: organizationTenantId },
          )
        : CONNECT_YOUR_TEAMS_ACCOUNT_DESCRIPTION;
    cardButtons = [
      // connect with Teams button.
      getConnectWithTeamsButton(
        translationKey("Connect my account with Microsoft Teams"),
      ),
    ];
  }

  // Why the project's connection cannot be removed: the page lost its id.
  const getMissingConnectionMessage: () => string = (): string => {
    return (
      translator.translateText(
        "Looks like the project auth token id is not set properly. Please try again.",
      ) || ""
    );
  };

  /*
   * Deletes the project's Microsoft Teams connection, and draws the page as
   * a project that is not connected. Throws when it was not deleted, for
   * the dialog that asked to say so.
   */
  type RemoveProjectConnectionFunction = (
    connectionId: ObjectID,
  ) => Promise<void>;

  const removeProjectConnection: RemoveProjectConnectionFunction = async (
    connectionId: ObjectID,
  ): Promise<void> => {
    await ModelAPI.deleteItem({
      modelType: WorkspaceProjectAuthToken,
      id: connectionId,
    });

    setIsProjectAccountConnected(false);
    setIsAdminConsentCompleted(false); // Reset admin consent when project is disconnected
    setWorkspaceProjectAuthTokenId(null);
    setOrganization(null);
    setBrokenSince(null);
    setBrokenReason(null);
    /*
     * Disconnecting unlinks every member's Microsoft Teams account too
     * (WorkspaceProjectAuthTokenService), yours included.
     */
    setIsUserAccountConnected(false);
    setWorkspaceUserAuthTokenId(null);

    /*
     * Every Workspace menu in the project lists only connected
     * workspaces: ask again, so they stop listing this one.
     */
    ConnectedWorkspaces.refresh().catch(() => {
      // A failed request leaves the menus as they were.
    });
  };

  /*
   * Uninstalls the app from the project's Microsoft 365 organization, once
   * asked (UninstallWorkspaceConfirm) - whether or not your own account is
   * connected, so an admin never has to disconnect themselves first. A
   * failure is said in the dialog, which stays open to try again.
   */
  const uninstallFromTeams: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setIsUninstalling(true);
      setUninstallError("");

      if (!projectAuthTokenId) {
        setUninstallError(getMissingConnectionMessage());
        return;
      }

      await removeProjectConnection(projectAuthTokenId);

      setIsUninstallConfirmOpen(false);
    } catch (error) {
      setUninstallError(API.getFriendlyErrorMessage(error as Exception));
    } finally {
      setIsUninstalling(false);
    }
  };

  /*
   * Moves the project to another Microsoft 365 organization, once asked
   * (ConnectAnotherTeamsOrganizationConfirm). A project is connected to one
   * organization and consent for it is pinned there, so the connection goes
   * first; then consent starts again, for any organization, and Microsoft
   * asks an admin of the other one. A failure to disconnect is said in the
   * dialog, which stays open to try again; one to start consent is said on
   * the page, where Grant Admin Consent is then the button to try again.
   */
  const connectAnotherOrganization: PromiseVoidFunction =
    async (): Promise<void> => {
      if (!projectAuthTokenId) {
        setConnectAnotherError(getMissingConnectionMessage());
        return;
      }

      try {
        setIsDisconnectingForAnother(true);
        setConnectAnotherError("");

        await removeProjectConnection(projectAuthTokenId);
      } catch (error) {
        setConnectAnotherError(API.getFriendlyErrorMessage(error as Exception));
        setIsDisconnectingForAnother(false);
        return;
      }

      setIsDisconnectingForAnother(false);
      setIsConnectAnotherConfirmOpen(false);
      startAdminConsent();
    };

  /*
   * The ⋯ of the project's card once consent is granted: its teams,
   * granting consent again (after the app asks for a new permission),
   * moving the project to another organization and uninstalling. None is a
   * step anybody comes to the page for - as buttons, they pressed the
   * card's title into a column a word wide - so the card asks nothing of
   * you, and the Connect button under it stays the page's one main action.
   */
  const projectCardActions: Array<ReactElement> = [
    <CardMoreMenu
      key="microsoft-teams-project-actions"
      ariaLabel={translator.translateTemplate(MANAGE_WORKSPACE_CONNECTION, {
        workspace: "Microsoft Teams",
      })}
      isAriaLabelTranslated={true}
      dataTestId="microsoft-teams-project-actions"
    >
      {[
        <MoreMenuItem
          key="view-teams"
          text="View Teams"
          icon={IconProp.Team}
          dataTestId="microsoft-teams-view-teams"
          onClick={() => {
            openTeamsModal();
          }}
        />,
        ...(isAdminConsentCompleted
          ? [
              <MoreMenuItem
                key="reset-admin-consent"
                text="Reset Admin Consent"
                icon={IconProp.Refresh}
                dataTestId="microsoft-teams-reset-admin-consent"
                onClick={() => {
                  setIsAdminConsentCompleted(false);
                }}
              />,
            ]
          : []),
        ...(isProjectAccountConnected
          ? [
              <MoreMenuItem
                key="connect-another-organization"
                text={CONNECT_ANOTHER_TEAMS_ORGANIZATION_MENU_ITEM}
                icon={IconProp.BuildingOffice}
                dataTestId="microsoft-teams-connect-another-organization"
                onClick={() => {
                  setConnectAnotherError("");
                  setIsConnectAnotherConfirmOpen(true);
                }}
              />,
              <MoreMenuItem
                key="uninstall"
                text="Uninstall OneUptime from Microsoft Teams"
                icon={IconProp.Trash}
                isDestructive={true}
                dataTestId="microsoft-teams-uninstall"
                onClick={() => {
                  setUninstallError("");
                  setIsUninstallConfirmOpen(true);
                }}
              />,
            ]
          : []),
      ]}
    </CardMoreMenu>,
  ];

  // if admin consent is completed but no team is selected yet
  if (
    isAdminConsentCompleted &&
    !isProjectAccountConnected &&
    !isUserAccountConnected
  ) {
    cardTitle = translationKey("Admin Consent Granted - Connect Your Account");
    cardDescription = translationKey(
      "Admin consent has been granted for the OneUptime Microsoft Teams app. Now connect your account to select a team and complete the setup.",
    );
    cardButtons = [
      getConnectWithTeamsButton(translationKey("Connect with Microsoft Teams")),
    ];
  }

  if (!isProjectAccountConnected && !isAdminConsentCompleted) {
    cardTitle = translationKey("Connect with Microsoft Teams");
    cardDescription = translationKey(
      "Connect your account with Microsoft Teams to make the most out of OneUptime.",
    );
    cardButtons = [
      getConnectWithTeamsButton(translationKey("Connect with Microsoft Teams")),
    ];
  }

  if (!MicrosoftTeamsAppClientId) {
    return (
      <Fragment>
        <ConnectCallbackNotice state={connectCallback} />
        <MicrosoftTeamsIntegrationDocumentation />
      </Fragment>
    );
  }

  return (
    <Fragment>
      <ConnectCallbackNotice state={connectCallback} />
      <ConnectRequestNotice state={connectRequest} />

      {/*
       * The project's connection: consent, its teams, uninstalling. Your
       * own settings leave it to Project Settings.
       */}
      {!props.hideProjectCards && (
        <div data-testid="microsoft-teams-project-connection">
          <Card
            title={
              isAdminConsentCompleted
                ? "Admin Consent Completed"
                : "Grant Admin Consent"
            }
            description={
              isAdminConsentCompleted
                ? consentCompletedDescription
                : grantConsentDescription
            }
            buttons={
              isAdminConsentCompleted
                ? brokenSince
                  ? [
                      /*
                       * Microsoft Teams refuses OneUptime's posts (#12939):
                       * consent granted again connects it again, and
                       * clears it.
                       */
                      {
                        title: WORKSPACE_BROKEN_WORDS.connectAgain,
                        buttonStyle: SharedButtonStyle.PRIMARY,
                        icon: IconProp.MicrosoftTeams,
                        onClick: () => {
                          return startAdminConsent();
                        },
                      },
                      ...projectCardActions,
                    ]
                  : projectCardActions
                : [
                    {
                      title: "Grant Admin Consent",
                      buttonStyle: SharedButtonStyle.PRIMARY,
                      icon: IconProp.ShieldCheck,
                      onClick: () => {
                        return startAdminConsent();
                      },
                    },
                    /*
                     * Consent asked for again for a connected project: its
                     * ⋯ stays, so it can still be moved to another
                     * organization or uninstalled.
                     */
                    ...(isProjectAccountConnected ? projectCardActions : []),
                  ]
            }
          >
            {isProjectAccountConnected && brokenSince ? (
              <WorkspaceBrokenStatus
                scope={WorkspaceBrokenScope.Connection}
                workspaceType={WorkspaceType.MicrosoftTeams}
                brokenSince={brokenSince}
                brokenReason={brokenReason}
              />
            ) : undefined}
          </Card>
        </div>
      )}

      {isAdminConsentCompleted && (
        <div
          data-testid="microsoft-teams-your-account"
          className={props.hideProjectCards ? "" : "mt-6"}
        >
          <Card
            title={cardTitle}
            description={cardDescription}
            buttons={cardButtons}
          />
        </div>
      )}

      {/*
       * Your own settings, before the project is connected: consenting and
       * installing are for the project's settings, not a personal page.
       */}
      {!isAdminConsentCompleted && props.hideProjectCards && (
        <div data-testid="microsoft-teams-your-account">
          <Card
            title={TEAMS_NOT_CONNECTED_TO_PROJECT_TITLE}
            description={TEAMS_NOT_CONNECTED_TO_PROJECT_DESCRIPTION}
          />
        </div>
      )}

      {isAdminConsentCompleted &&
        isProjectAccountConnected &&
        !props.hideProjectCards && (
          <div className="mt-6">
            <AskToConnectCard workspaceType={WorkspaceType.MicrosoftTeams} />
          </div>
        )}

      {isAdminConsentCompleted &&
        isProjectAccountConnected &&
        !props.hideProjectCards && (
          <div className="mt-6">
            <MicrosoftTeamsChannelsCard />
          </div>
        )}

      {isAdminConsentCompleted &&
        isProjectAccountConnected &&
        !props.hideProjectCards && (
          <div className="mt-6">
            <MicrosoftTeamsChatsCard />
          </div>
        )}

      {/*
       * Gated on either connection, not just the per-user one. The manifest is a
       * property of the deployment, not of whoever happens to be signed in, and
       * gating it on isUserAccountConnected alone hid the one required install
       * step from projects that were otherwise fully working — the Channels and
       * Chats cards above need only isProjectAccountConnected, so a deployment
       * could browse and create channels while never being shown the package it
       * has to upload before any of it can post.
       *
       * As the state is wired today isAdminConsentCompleted already implies
       * isProjectAccountConnected (both are set from the same project-auth
       * fetch), so the isUserAccountConnected arm is currently unreachable. It
       * stays as a guard: the point of this gate is that the card must never be
       * narrower than the cards it sits beside.
       */}
      {isAdminConsentCompleted &&
        (isProjectAccountConnected || isUserAccountConnected) &&
        // Uploading the package is an admin's: Project Settings only.
        !props.hideProjectCards &&
        !BILLING_ENABLED && (
          <div className="mt-6">
            <Card
              title="Action Required: Install This Deployment's App on Microsoft Teams"
              description="Microsoft Teams will only accept notifications from the app package built for this deployment. Download the manifest zip below and upload it to Teams."
              buttons={[
                {
                  title: "Download App Manifest Zip",
                  buttonStyle: SharedButtonStyle.PRIMARY,
                  icon: IconProp.Download,
                  onClick: () => {
                    window.open(
                      `${HOME_URL.toString()}api/microsoft-teams/app-manifest-zip`,
                      "_blank",
                      "noopener,noreferrer",
                    );
                  },
                },
              ]}
            >
              <MarkdownViewer
                text={`
##### Installation Steps:

> [!WARNING]
> **Do not skip this because a "OneUptime" app is already in your tenant.**
> Only the package downloaded from this page carries this deployment's bot id (\`${MicrosoftTeamsAppClientId}\`). The OneUptime app in the Microsoft Teams store points at OneUptime Cloud's bot, so Teams will accept it, show it in **Manage team → Apps**, and then refuse every message this deployment sends with *"The bot is not part of the conversation roster."* If a OneUptime app is already installed and you did not upload it from this page, remove it first.

1. **Download the zip file** using the button above
2. **Upload to Microsoft Teams:**
   - Go to Microsoft Teams → Apps → Manage your apps
   - Click "Upload an app" → "Upload a custom app"
   - Select the downloaded zip file
3. **Install the app:**
   - Find "OneUptime" in your apps
   - Click "Add" to install it for yourself
   - Grant the necessary permissions
4. **Add OneUptime to every team you want notifications in — this step is required.**
   - In Microsoft Teams, click the "..." next to the **team name** (not the channel)
   - Choose **Manage team → Apps → More apps**, find OneUptime and click **Add**
   - Installing OneUptime for yourself or adding it to a chat does **not** let it post to that team's channels
   - For a **private** channel, also open the channel → "..." → **Manage channel → Apps → Add an app**. A team install does not cover private channels
   - Microsoft Teams does not allow bots in **shared** channels, so those cannot receive notifications
5. Once the app is added to the team, you can create workspace notification rules in OneUptime to send messages to its channels.

The zip file contains the app manifest and required icons for Teams installation.
              `}
              />
            </Card>
          </div>
        )}

      {isAdminConsentCompleted &&
        isUserAccountConnected &&
        BILLING_ENABLED &&
        !props.hideProjectCards && (
          <div className="mt-6">
            <Card
              title="Install OneUptime App from Microsoft Teams Store"
              description="Install the OneUptime app directly from the Microsoft Teams App Store to enable notifications and integrations."
              buttons={[
                {
                  title: "Open Teams Store",
                  buttonStyle: SharedButtonStyle.PRIMARY,
                  icon: IconProp.ExternalLink,
                  onClick: () => {
                    window.open(
                      getMicrosoftTeamsAppLink(MicrosoftTeamsAppClientId || ""),
                      "_blank",
                      "noopener,noreferrer",
                    );
                  },
                },
                {
                  title: "Download App Manifest for Sideloading",
                  buttonStyle: SharedButtonStyle.NORMAL,
                  icon: IconProp.Download,
                  onClick: () => {
                    window.open(
                      `${HOME_URL.toString()}api/microsoft-teams/app-manifest-zip`,
                      "_blank",
                      "noopener,noreferrer",
                    );
                  },
                },
              ]}
            >
              <MarkdownViewer
                text={`
##### Installation Steps:

1. **Click the button above** to open the OneUptime app in the Microsoft Teams Store
2. **Install the app:**
   - Click "Add" to install it for yourself
   - Grant the necessary permissions
3. **Add OneUptime to every team you want notifications in — this step is required.**
   - Use **"Add to a team"** in the store dialog, or in Microsoft Teams click the "..." next to the **team name** (not the channel) and choose **Manage team → Apps → More apps**
   - Installing OneUptime for yourself or adding it to a chat does **not** let it post to that team's channels
   - For a **private** channel, also open the channel → "..." → **Manage channel → Apps → Add an app**. A team install does not cover private channels
   - Microsoft Teams does not allow bots in **shared** channels, so those cannot receive notifications
4. Once the app is added to the team, you can create workspace notification rules in OneUptime to send messages to its channels.

##### Alternative Installation:

You can also search for "OneUptime" in the Microsoft Teams App Store and install it from there.

##### Manual Sideloading (Advanced):

If you prefer to manually sideload the app:
1. Download the app manifest using the "Download App Manifest for Sideloading" button above
2. Go to Microsoft Teams → Apps → Manage your apps
3. Click "Upload an app" → "Upload a custom app"
4. Select the downloaded zip file and follow the installation prompts
              `}
              />
            </Card>
          </div>
        )}

      {/*
       * The full setup guide used to render only when MICROSOFT_TEAMS_APP_CLIENT_ID
       * was unset — so the moment a deployment was configured, the Azure Bot steps
       * and the "upload this deployment's manifest" step became unreachable from
       * the product. That is exactly when an admin goes looking for them, because
       * that is when things start failing. Keep it here, collapsed, for self-hosted.
       *
       * Folded the way a page's More settings is, and one card the way it is:
       * the guide's card is a section of the fold (CardSections), not a card
       * inside a card.
       */}
      {!BILLING_ENABLED && !props.hideProjectCards && (
        <div className="mb-5" data-testid={MICROSOFT_TEAMS_SETUP_GUIDE_TEST_ID}>
          <FoldedSection
            title={MICROSOFT_TEAMS_SETUP_GUIDE_TITLE}
            icon={IconProp.Book}
            description={MICROSOFT_TEAMS_SETUP_GUIDE_DESCRIPTION}
            summary={MICROSOFT_TEAMS_SETUP_GUIDE_DESCRIPTION}
            defaultCollapsed={true}
            isElevated={true}
            isBodyFlush={true}
          >
            <CardSections>
              <MicrosoftTeamsIntegrationDocumentation isFolded={true} />
            </CardSections>
          </FoldedSection>
        </div>
      )}

      {isConnectAnotherConfirmOpen && isProjectAccountConnected ? (
        <ConnectAnotherTeamsOrganizationConfirm
          isDisconnecting={isDisconnectingForAnother}
          error={connectAnotherError}
          onClose={() => {
            setIsConnectAnotherConfirmOpen(false);
            setConnectAnotherError("");
          }}
          onConfirm={() => {
            connectAnotherOrganization().catch((error: Exception) => {
              setConnectAnotherError(API.getFriendlyErrorMessage(error));
            });
          }}
        />
      ) : null}

      {isUninstallConfirmOpen && isProjectAccountConnected ? (
        <UninstallWorkspaceConfirm
          workspaceName="Microsoft Teams"
          isUninstalling={isUninstalling}
          error={uninstallError}
          onClose={() => {
            setIsUninstallConfirmOpen(false);
            setUninstallError("");
          }}
          onConfirm={() => {
            uninstallFromTeams().catch((error: Exception) => {
              setUninstallError(API.getFriendlyErrorMessage(error));
            });
          }}
        />
      ) : null}

      {isTeamsModalOpen && (
        <TeamsAvailableModal
          isOpen={isTeamsModalOpen}
          onClose={() => {
            return setIsTeamsModalOpen(false);
          }}
          onRefresh={async () => {
            await refreshTeams();
            await loadTeams();
          }}
          isRefreshing={isRefreshTeamsLoading}
          teams={teams}
          isLoading={isTeamsLoading}
          error={teamsError}
          isAdminConsentCompleted={isAdminConsentCompleted}
        />
      )}
    </Fragment>
  );
};

export default MicrosoftTeamsIntegration;
