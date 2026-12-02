import WorkspaceProjectAuthToken, {
  SlackMiscData,
} from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceUserAuthToken from "Common/Models/DatabaseModels/WorkspaceUserAuthToken";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject } from "Common/Types/JSON";
import {
  MEMBER_ONBOARDING_COMPLETE_ROUTE,
  MEMBER_ONBOARDING_CONFIG_ROUTE,
  MEMBER_ONBOARDING_DEFER_ROUTE,
  MEMBER_ONBOARDING_ROUTE,
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingConfigUpdate,
  MemberOnboardingUserState,
  parseMemberOnboardingAnswer,
  parseMemberOnboardingConfig,
  parseMemberOnboardingUserState,
} from "Common/Types/MemberOnboarding/MemberOnboarding";
import ObjectID from "Common/Types/ObjectID";
import {
  CONNECT_START_PAGE_QUERY_PARAM,
  ConnectProvider,
  ConnectStartPage,
} from "Common/Types/Workspace/ConnectCallback";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import {
  APP_API_URL,
  MicrosoftTeamsAppClientId,
  SlackAppClientId,
} from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import {
  MicrosoftTeamsOrganizationShown,
  readMicrosoftTeamsOrganization,
} from "../../MicrosoftTeams/MicrosoftTeamsOrganization";

/*
 * API client for Guided Member Onboarding (/member-onboarding/*) and the
 * member's chat workspace links (Slack & Microsoft Teams) used in Step 2.
 */

export type MemberOnboardingWorkspaceType =
  | WorkspaceType.Slack
  | WorkspaceType.MicrosoftTeams;

export interface MemberWorkspaceConnection {
  workspaceType: MemberOnboardingWorkspaceType;
  isProjectConnected: boolean;
  isUserConnected: boolean;
  workspaceName: string | null;
  isAppConfigured: boolean;
}

const LAST_OAUTH_PROVIDER_STORAGE_KEY: string =
  "oneuptime:member-onboarding:last-oauth-provider";

const routeUrl: (route: string) => URL = (route: string): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(route);
};

export const rememberLastOnboardingOAuthProvider: (
  provider: ConnectProvider.Slack | ConnectProvider.MicrosoftTeams,
) => void = (
  provider: ConnectProvider.Slack | ConnectProvider.MicrosoftTeams,
): void => {
  try {
    if (typeof window !== "undefined" && window.sessionStorage) {
      window.sessionStorage.setItem(LAST_OAUTH_PROVIDER_STORAGE_KEY, provider);
    }
  } catch {
    // Private browsing or blocked storage: ignore.
  }
};

export const consumeLastOnboardingOAuthProvider: () =>
  | ConnectProvider.Slack
  | ConnectProvider.MicrosoftTeams
  | null = ():
  | ConnectProvider.Slack
  | ConnectProvider.MicrosoftTeams
  | null => {
  try {
    if (typeof window === "undefined" || !window.sessionStorage) {
      return null;
    }

    const stored: string | null = window.sessionStorage.getItem(
      LAST_OAUTH_PROVIDER_STORAGE_KEY,
    );

    if (stored) {
      window.sessionStorage.removeItem(LAST_OAUTH_PROVIDER_STORAGE_KEY);
    }

    if (
      stored === ConnectProvider.Slack ||
      stored === ConnectProvider.MicrosoftTeams
    ) {
      return stored;
    }
  } catch {
    // Ignore storage read errors.
  }

  return null;
};

const loadSingleWorkspaceConnection: (data: {
  projectId: ObjectID;
  userId: ObjectID;
  workspaceType: MemberOnboardingWorkspaceType;
}) => Promise<MemberWorkspaceConnection> = async (data: {
  projectId: ObjectID;
  userId: ObjectID;
  workspaceType: MemberOnboardingWorkspaceType;
}): Promise<MemberWorkspaceConnection> => {
  const isAppConfigured: boolean =
    data.workspaceType === WorkspaceType.Slack
      ? Boolean(SlackAppClientId)
      : Boolean(MicrosoftTeamsAppClientId);

  try {
    const [projectAuth, userAuth]: [
      ListResult<WorkspaceProjectAuthToken>,
      ListResult<WorkspaceUserAuthToken>,
    ] = await Promise.all([
      ModelAPI.getList<WorkspaceProjectAuthToken>({
        modelType: WorkspaceProjectAuthToken,
        query: {
          projectId: data.projectId,
          workspaceType: data.workspaceType,
        },
        select: {
          _id: true,
          miscData: true,
          workspaceProjectId: true,
        },
        limit: 1,
        skip: 0,
        sort: {
          createdAt: SortOrder.Descending,
        },
      }),
      ModelAPI.getList<WorkspaceUserAuthToken>({
        modelType: WorkspaceUserAuthToken,
        query: {
          userId: data.userId,
          workspaceType: data.workspaceType,
        },
        select: {
          _id: true,
        },
        limit: 1,
        skip: 0,
        sort: {
          createdAt: SortOrder.Descending,
        },
      }),
    ]);

    const projectToken: WorkspaceProjectAuthToken | undefined =
      projectAuth.data[0];

    if (!projectToken) {
      return {
        workspaceType: data.workspaceType,
        isProjectConnected: false,
        isUserConnected: false,
        workspaceName: null,
        isAppConfigured: isAppConfigured,
      };
    }

    let workspaceName: string | null = null;

    if (data.workspaceType === WorkspaceType.Slack) {
      const slackMisc: SlackMiscData | undefined = projectToken.miscData as
        | SlackMiscData
        | undefined;
      workspaceName =
        (slackMisc?.isEnterpriseInstall
          ? slackMisc.enterpriseName || slackMisc.teamName
          : slackMisc?.teamName) || null;
    } else {
      const org: MicrosoftTeamsOrganizationShown =
        readMicrosoftTeamsOrganization({
          miscData: projectToken.miscData,
          workspaceProjectId: projectToken.workspaceProjectId,
        });
      workspaceName = org.name || org.domain || null;
    }

    return {
      workspaceType: data.workspaceType,
      isProjectConnected: true,
      isUserConnected: userAuth.data.length > 0,
      workspaceName: workspaceName,
      isAppConfigured: isAppConfigured,
    };
  } catch {
    return {
      workspaceType: data.workspaceType,
      isProjectConnected: false,
      isUserConnected: false,
      workspaceName: null,
      isAppConfigured: isAppConfigured,
    };
  }
};

export default class MemberOnboardingApi {
  public static async getAnswer(): Promise<MemberOnboardingAnswer> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: routeUrl(MEMBER_ONBOARDING_ROUTE),
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const parsed: MemberOnboardingAnswer | null = parseMemberOnboardingAnswer(
      response.data,
    );

    if (!parsed) {
      throw new Error("Could not read member onboarding settings.");
    }

    return parsed;
  }

  public static async updateConfig(
    update: MemberOnboardingConfigUpdate,
  ): Promise<MemberOnboardingConfig> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: routeUrl(MEMBER_ONBOARDING_CONFIG_ROUTE),
        data: update as unknown as JSONObject,
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const raw: JSONObject = response.data || {};
    return parseMemberOnboardingConfig(raw["config"] ?? raw);
  }

  public static async markCompleted(): Promise<MemberOnboardingUserState> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: routeUrl(MEMBER_ONBOARDING_COMPLETE_ROUTE),
        data: {},
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const raw: JSONObject = response.data || {};
    return parseMemberOnboardingUserState(raw["userState"] ?? raw);
  }

  public static async markDeferred(): Promise<MemberOnboardingUserState> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: routeUrl(MEMBER_ONBOARDING_DEFER_ROUTE),
        data: {},
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const raw: JSONObject = response.data || {};
    return parseMemberOnboardingUserState(raw["userState"] ?? raw);
  }

  public static async loadWorkspaceConnections(): Promise<
    Array<MemberWorkspaceConnection>
  > {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    const userId: ObjectID | null = UserUtil.getUserId();

    if (!projectId || !userId) {
      return [];
    }

    const [slack, teams]: [
      MemberWorkspaceConnection,
      MemberWorkspaceConnection,
    ] = await Promise.all([
      loadSingleWorkspaceConnection({
        projectId: projectId,
        userId: userId,
        workspaceType: WorkspaceType.Slack,
      }),
      loadSingleWorkspaceConnection({
        projectId: projectId,
        userId: userId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      }),
    ]);

    return [slack, teams].filter(
      (connection: MemberWorkspaceConnection): boolean => {
        return connection.isProjectConnected;
      },
    );
  }

  public static async startWorkspaceSignIn(
    workspaceType: MemberOnboardingWorkspaceType,
  ): Promise<void> {
    const route: string =
      workspaceType === WorkspaceType.Slack
        ? "/slack/sign-in-url"
        : "/microsoft-teams/sign-in-url";

    const provider: ConnectProvider.Slack | ConnectProvider.MicrosoftTeams =
      workspaceType === WorkspaceType.Slack
        ? ConnectProvider.Slack
        : ConnectProvider.MicrosoftTeams;

    rememberLastOnboardingOAuthProvider(provider);

    const url: URL = URL.fromURL(APP_API_URL)
      .addRoute(route)
      .addQueryParam(
        CONNECT_START_PAGE_QUERY_PARAM,
        ConnectStartPage.MemberOnboarding,
      );

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: url,
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const authorizationUrl: string | undefined = (response.data as JSONObject)[
      "authorizationUrl"
    ] as string | undefined;

    if (!authorizationUrl) {
      throw new Error(
        workspaceType === WorkspaceType.Slack
          ? "OneUptime could not start the Slack connection. Please try again."
          : "OneUptime could not start the Microsoft Teams connection. Please try again.",
      );
    }

    Navigation.navigate(URL.fromString(authorizationUrl));
  }
}
