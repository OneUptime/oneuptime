import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import CardMoreMenu from "Common/UI/Components/Card/CardMoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import URL from "Common/Types/API/URL";
import Route from "Common/Types/API/Route";
import { APP_API_URL } from "Common/UI/Config";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import ObjectID from "Common/Types/ObjectID";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/UI/Utils/API/API";
import Exception from "Common/Types/Exception/Exception";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import WorkspaceProjectAuthToken, {
  MatrixMiscData,
} from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceUserAuthToken from "Common/Models/DatabaseModels/WorkspaceUserAuthToken";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import Navigation from "Common/UI/Utils/Navigation";
import ConnectedWorkspaces from "../../Utils/Workspace/ConnectedWorkspaces";
import ConnectCallbackNotice, {
  ConnectCallbackNoticeState,
  useConnectCallbackNotice,
} from "../Workspace/ConnectCallbackNotice";
import {
  CONNECT_ACCOUNT_QUERY_PARAM,
  CONNECT_ACCOUNT_QUERY_VALUE,
  CONNECT_START_PAGE_QUERY_PARAM,
  ConnectProvider,
  ConnectStartPage,
} from "Common/Types/Workspace/ConnectCallback";
import UninstallWorkspaceConfirm, {
  MANAGE_WORKSPACE_CONNECTION,
} from "../Workspace/UninstallWorkspaceConfirm";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import WorkspaceBrokenStatus, {
  WorkspaceBrokenScope,
} from "../Workspace/WorkspaceBrokenStatus";
import { WORKSPACE_BROKEN_WORDS } from "../Workspace/WorkspaceBrokenWords";

export const CONNECT_WITH_MATRIX_TITLE: string = translationKey(
  "Connect with Matrix",
);

export const CONNECT_WITH_MATRIX_DESCRIPTION: string = translationKey(
  "Post incidents, alerts and scheduled maintenance to your Matrix rooms (Element, Tchap, BwMessenger, Synapse), auto-create incident war rooms, and let responders act with bot commands.",
);

export const MATRIX_CONNECTED_TITLE: string = translationKey(
  "OneUptime is connected to Matrix",
);

export const MATRIX_CONNECTED_DESCRIPTION: string = translationKey(
  "It posts as {{bot}} on {{server}}: what your notification rules send, and a room for each incident with responders invited. Each member links their Matrix user ID to run commands as themselves.",
);

export const MATRIX_SETUP_GUIDE: string = translationKey("Set-up guide");

export const MATRIX_CONNECT_FORM_DESCRIPTION: string = translationKey(
  "Enter your Matrix homeserver URL and bot access token. Optional Appservice and web client settings are folded under More fields.",
);

export const YOUR_MATRIX_ACCOUNT_CONNECTED_TITLE: string = translationKey(
  "Your Matrix account is connected",
);

export const YOUR_MATRIX_ACCOUNT_CONNECTED_DESCRIPTION: string = translationKey(
  "Commands like !ack, !resolve and !note in Matrix rooms run as you with your project permissions, and OneUptime can invite you to new incident rooms.",
);

export const CONNECT_YOUR_MATRIX_ACCOUNT_TITLE: string = translationKey(
  "Connect your Matrix account",
);

export const CONNECT_YOUR_MATRIX_ACCOUNT_DESCRIPTION: string = translationKey(
  "OneUptime sends your Matrix account a direct message with a verification link. Open it in this browser to finish connecting.",
);

export const MATRIX_LINK_SENT_DESCRIPTION: string = translationKey(
  "OneUptime sent a link to {{userId}} in Matrix. Open it in this browser to finish connecting. It works once, for 15 minutes.",
);

export const SEND_MATRIX_LINK_TITLE: string = translationKey(
  "Send a link to your Matrix account",
);

export const MATRIX_NOT_CONNECTED_TO_PROJECT_TITLE: string = translationKey(
  "Matrix is not connected to this project yet",
);

export const MATRIX_NOT_CONNECTED_TO_PROJECT_DESCRIPTION: string =
  translationKey(
    "A Project Admin connects it under Project Settings → Workspace → Matrix. Then you can connect your own Matrix account here.",
  );

export const MATRIX_DOCS_ROUTE: Route = new Route(
  "/docs/workspace-connections/matrix",
);

export interface ComponentProps {
  onConnected: VoidFunction;
  onDisconnected: VoidFunction;
  hideProjectCards?: boolean | undefined;
  startPage?: ConnectStartPage | undefined;
}

const ADVANCED_SECTION: FormFieldCollapsibleSection<JSONObject> =
  getAdvancedFormSection<JSONObject>({
    id: "matrix-advanced-options",
    description: translationKey(
      "Optional room visibility, web client link target, and Appservice HS token for inbound bot commands.",
    ),
  });

const MatrixIntegration: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const connectCallback: ConnectCallbackNoticeState = useConnectCallbackNotice({
    provider: ConnectProvider.Matrix,
  });

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const [projectAuthTokenId, setProjectAuthTokenId] = useState<ObjectID | null>(
    null,
  );
  const [miscData, setMiscData] = useState<MatrixMiscData | null>(null);
  const [brokenSince, setBrokenSince] = useState<Date | null>(null);
  const [brokenReason, setBrokenReason] = useState<string | null>(null);
  const [userAuthTokenId, setUserAuthTokenId] = useState<ObjectID | null>(null);

  const [isConnectFormOpen, setIsConnectFormOpen] = useState<boolean>(false);
  const [isTestFormOpen, setIsTestFormOpen] = useState<boolean>(false);
  const [isConnecting, setIsConnecting] = useState<boolean>(false);
  const [connectError, setConnectError] = useState<string>("");
  const [testSuccessMessage, setTestSuccessMessage] = useState<string>("");

  const [sentToUserId, setSentToUserId] = useState<string | null>(null);
  const [isUserIdFormOpen, setIsUserIdFormOpen] = useState<boolean>(false);
  const [isSendingLink, setIsSendingLink] = useState<boolean>(false);
  const [sendLinkError, setSendLinkError] = useState<string>("");
  const [isDisconnectingAccount, setIsDisconnectingAccount] =
    useState<boolean>(false);

  const [isUninstallConfirmOpen, setIsUninstallConfirmOpen] =
    useState<boolean>(false);
  const [isUninstalling, setIsUninstalling] = useState<boolean>(false);
  const [uninstallError, setUninstallError] = useState<string>("");

  const isProjectConnected: boolean = Boolean(projectAuthTokenId);
  const isUserConnected: boolean = Boolean(userAuthTokenId);

  useEffect(() => {
    if (isProjectConnected) {
      props.onConnected();
    } else {
      props.onDisconnected();
    }
  }, [isProjectConnected]);

  const loadItems: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setError("");
      setIsLoading(true);

      const projectAuth: ListResult<WorkspaceProjectAuthToken> =
        await ModelAPI.getList<WorkspaceProjectAuthToken>({
          modelType: WorkspaceProjectAuthToken,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            workspaceType: WorkspaceType.Matrix,
          },
          select: {
            _id: true,
            miscData: true,
            brokenSince: true,
            brokenReason: true,
          },
          limit: 1,
          skip: 0,
          sort: {
            createdAt: SortOrder.Descending,
          },
        });

      const connection: WorkspaceProjectAuthToken | undefined =
        projectAuth.data[0];

      setProjectAuthTokenId(connection?.id || null);
      setMiscData((connection?.miscData as MatrixMiscData | undefined) || null);
      setBrokenSince(connection?.brokenSince || null);
      setBrokenReason(connection?.brokenReason || null);

      const userAuth: ListResult<WorkspaceUserAuthToken> =
        await ModelAPI.getList<WorkspaceUserAuthToken>({
          modelType: WorkspaceUserAuthToken,
          query: {
            userId: UserUtil.getUserId()!,
            workspaceType: WorkspaceType.Matrix,
          },
          select: {
            _id: true,
          },
          limit: 1,
          skip: 0,
          sort: {
            createdAt: SortOrder.Descending,
          },
        });

      setUserAuthTokenId(userAuth.data[0]?.id || null);
    } catch (err) {
      setError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    loadItems().catch((err: Exception) => {
      setError(API.getFriendlyErrorMessage(err));
    });
  }, []);

  useEffect(() => {
    if (isLoading || !isProjectConnected || isUserConnected) {
      return;
    }

    if (
      Navigation.getQueryStringByName(CONNECT_ACCOUNT_QUERY_PARAM) ===
      CONNECT_ACCOUNT_QUERY_VALUE
    ) {
      setIsUserIdFormOpen(true);
    }
  }, [isLoading, isProjectConnected, isUserConnected]);

  type PostFunction = (
    route: string,
    data: JSONObject,
    query?: Record<string, string> | undefined,
  ) => Promise<JSONObject>;

  const post: PostFunction = async (
    route: string,
    data: JSONObject,
    query?: Record<string, string> | undefined,
  ): Promise<JSONObject> => {
    const url: URL = URL.fromURL(APP_API_URL).addRoute(route);

    for (const [name, value] of Object.entries(query || {})) {
      url.addQueryParam(name, value);
    }

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: url,
        data: data,
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    return (response.data || {}) as JSONObject;
  };

  const submitTestForm: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    setConnectError("");
    setTestSuccessMessage("");
    setIsConnecting(true);

    try {
      const answer: JSONObject = await post("/matrix/test", {
        homeserverUrl: String(values["homeserverUrl"] || "").trim(),
        accessToken: String(values["accessToken"] || "").trim(),
      });

      const botUserId: string = String(answer["botUserId"] || "");
      const roomCount: number = Number(answer["roomCount"] || 0);

      setIsTestFormOpen(false);
      setTestSuccessMessage(
        translator.translateTemplate(
          translationKey(
            "Connection succeeded as {{bot}} ({{rooms}} joined rooms).",
          ),
          {
            bot: botUserId,
            rooms: String(roomCount),
          },
        ),
      );
    } catch (err) {
      setConnectError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsConnecting(false);
    }
  };

  const submitConnectForm: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    setConnectError("");
    setTestSuccessMessage("");
    setIsConnecting(true);

    try {
      await post("/matrix/connect", {
        homeserverUrl: String(values["homeserverUrl"] || "").trim(),
        accessToken: String(values["accessToken"] || "").trim(),
        defaultRoomVisibility:
          String(values["defaultRoomVisibility"] || "private").trim() ||
          "private",
        webClientUrl: String(values["webClientUrl"] || "").trim(),
        appserviceHsToken: String(values["appserviceHsToken"] || "").trim(),
      });

      setIsConnectFormOpen(false);
      await ConnectedWorkspaces.refresh();
      await loadItems();
    } catch (err) {
      setConnectError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsConnecting(false);
    }
  };

  const sendLink: (matrixUserId: string) => Promise<void> = async (
    matrixUserId: string,
  ): Promise<void> => {
    setSendLinkError("");
    setIsSendingLink(true);

    try {
      const query: Record<string, string> | undefined = props.startPage
        ? { [CONNECT_START_PAGE_QUERY_PARAM]: props.startPage }
        : undefined;

      const answer: JSONObject = await post(
        "/matrix/sign-in-link",
        { matrixUserId: matrixUserId },
        query,
      );

      setSentToUserId(String(answer["matrixUserId"] || matrixUserId));
      setIsUserIdFormOpen(false);
    } catch (err) {
      setSendLinkError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsSendingLink(false);
    }
  };

  const disconnectAccount: PromiseVoidFunction = async (): Promise<void> => {
    if (!userAuthTokenId) {
      return;
    }

    setIsDisconnectingAccount(true);
    setSendLinkError("");

    try {
      await ModelAPI.deleteItem<WorkspaceUserAuthToken>({
        modelType: WorkspaceUserAuthToken,
        id: userAuthTokenId,
      });

      setSentToUserId(null);
      await loadItems();
    } catch (err) {
      setSendLinkError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsDisconnectingAccount(false);
    }
  };

  const uninstall: PromiseVoidFunction = async (): Promise<void> => {
    if (!projectAuthTokenId) {
      return;
    }

    setUninstallError("");
    setIsUninstalling(true);

    try {
      await ModelAPI.deleteItem<WorkspaceProjectAuthToken>({
        modelType: WorkspaceProjectAuthToken,
        id: projectAuthTokenId,
      });

      setIsUninstallConfirmOpen(false);
      setSentToUserId(null);
      await ConnectedWorkspaces.refresh();
      await loadItems();
    } catch (err) {
      setUninstallError(API.getFriendlyErrorMessage(err as Exception));
    } finally {
      setIsUninstalling(false);
    }
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return (
      <ErrorMessage
        message={error}
        onRefreshClick={() => {
          loadItems().catch((err: Exception) => {
            setError(API.getFriendlyErrorMessage(err));
          });
        }}
      />
    );
  }

  const projectId: string = ProjectUtil.getCurrentProjectId()?.toString() || "";
  const appserviceEndpoint: string = `${APP_API_URL.toString()}/matrix/appservice/${projectId}`;

  if (!isProjectConnected && props.hideProjectCards) {
    return (
      <Fragment>
        <ConnectCallbackNotice state={connectCallback} />
        <Card
          title={MATRIX_NOT_CONNECTED_TO_PROJECT_TITLE}
          description={MATRIX_NOT_CONNECTED_TO_PROJECT_DESCRIPTION}
        />
      </Fragment>
    );
  }

  const accountTitle: string = isUserConnected
    ? YOUR_MATRIX_ACCOUNT_CONNECTED_TITLE
    : CONNECT_YOUR_MATRIX_ACCOUNT_TITLE;

  const accountDescription: string = isUserConnected
    ? YOUR_MATRIX_ACCOUNT_CONNECTED_DESCRIPTION
    : sentToUserId
      ? translator.translateTemplate(MATRIX_LINK_SENT_DESCRIPTION, {
          userId: sentToUserId,
        })
      : CONNECT_YOUR_MATRIX_ACCOUNT_DESCRIPTION;

  const accountButtons: Array<CardButtonSchema> = isUserConnected
    ? [
        {
          title: "Disconnect Matrix Account",
          buttonStyle: ButtonStyleType.DANGER_OUTLINE,
          icon: IconProp.Close,
          isLoading: isDisconnectingAccount,
          onClick: () => {
            disconnectAccount().catch((err: Exception) => {
              setSendLinkError(API.getFriendlyErrorMessage(err));
            });
          },
        },
      ]
    : [
        {
          title: sentToUserId
            ? "Send link again"
            : "Connect your Matrix account",
          buttonStyle: ButtonStyleType.PRIMARY,
          icon: IconProp.Matrix,
          isLoading: isSendingLink,
          onClick: () => {
            setSendLinkError("");
            setIsUserIdFormOpen(true);
          },
        },
      ];

  return (
    <Fragment>
      <ConnectCallbackNotice state={connectCallback} />

      {testSuccessMessage ? (
        <div className="mb-4">
          <Alert
            type={AlertType.SUCCESS}
            title={testSuccessMessage}
            onClose={() => {
              setTestSuccessMessage("");
            }}
          />
        </div>
      ) : (
        <></>
      )}

      {!props.hideProjectCards && !isProjectConnected && (
        <div data-testid="matrix-connect-project">
          <Card
            title={CONNECT_WITH_MATRIX_TITLE}
            description={CONNECT_WITH_MATRIX_DESCRIPTION}
            buttons={[
              {
                title: "Test connection",
                buttonStyle: ButtonStyleType.NORMAL,
                icon: IconProp.Play,
                onClick: () => {
                  setConnectError("");
                  setIsTestFormOpen(true);
                },
              },
              {
                title: "Connect Matrix",
                buttonStyle: ButtonStyleType.PRIMARY,
                icon: IconProp.Matrix,
                onClick: () => {
                  setConnectError("");
                  setIsConnectFormOpen(true);
                },
              },
              {
                title: MATRIX_SETUP_GUIDE,
                buttonStyle: ButtonStyleType.NORMAL,
                icon: IconProp.Book,
                onClick: () => {
                  Navigation.navigate(MATRIX_DOCS_ROUTE, {
                    openInNewTab: true,
                  });
                },
              },
            ]}
          />
        </div>
      )}

      {!props.hideProjectCards && isProjectConnected && (
        <div data-testid="matrix-project-connected">
          <Card
            title={MATRIX_CONNECTED_TITLE}
            description={translator.translateTemplate(
              MATRIX_CONNECTED_DESCRIPTION,
              {
                bot: miscData?.botUserId || "",
                server: miscData?.homeserverUrl || "",
              },
            )}
            buttons={[
              {
                title: brokenSince
                  ? WORKSPACE_BROKEN_WORDS.connectAgain
                  : "Reconnect Matrix",
                buttonStyle: brokenSince
                  ? ButtonStyleType.PRIMARY
                  : ButtonStyleType.NORMAL,
                icon: IconProp.Matrix,
                onClick: () => {
                  setConnectError("");
                  setIsConnectFormOpen(true);
                },
              },
            ]}
            rightElement={
              <CardMoreMenu
                key="matrix-project-actions"
                ariaLabel={translator.translateTemplate(
                  MANAGE_WORKSPACE_CONNECTION,
                  { workspace: "Matrix" },
                )}
                isAriaLabelTranslated={true}
                dataTestId="matrix-project-actions"
              >
                {[
                  <MoreMenuItem
                    key="test-connection"
                    text="Test connection"
                    icon={IconProp.Play}
                    onClick={() => {
                      setConnectError("");
                      setIsTestFormOpen(true);
                    }}
                  />,
                  <MoreMenuItem
                    key="setup-guide"
                    text={MATRIX_SETUP_GUIDE}
                    icon={IconProp.Book}
                    onClick={() => {
                      Navigation.navigate(MATRIX_DOCS_ROUTE, {
                        openInNewTab: true,
                      });
                    }}
                  />,
                  <MoreMenuItem
                    key="uninstall"
                    text="Disconnect Matrix"
                    icon={IconProp.Trash}
                    isDestructive={true}
                    dataTestId="matrix-uninstall"
                    onClick={() => {
                      setUninstallError("");
                      setIsUninstallConfirmOpen(true);
                    }}
                  />,
                ]}
              </CardMoreMenu>
            }
          >
            {brokenSince || miscData?.appserviceConfigured ? (
              <>
                {brokenSince ? (
                  <WorkspaceBrokenStatus
                    scope={WorkspaceBrokenScope.Connection}
                    workspaceType={WorkspaceType.Matrix}
                    brokenSince={brokenSince}
                    brokenReason={brokenReason}
                  />
                ) : (
                  <></>
                )}
                {miscData?.appserviceConfigured ? (
                  <div className="mt-4 rounded-md border border-gray-200 bg-gray-50 p-3 text-xs text-gray-600">
                    <div className="font-medium text-gray-800">
                      {translator.translateText("Appservice transaction URL")}
                    </div>
                    <div className="mt-1 break-all font-mono">
                      {appserviceEndpoint}
                    </div>
                  </div>
                ) : (
                  <></>
                )}
              </>
            ) : (
              <></>
            )}
          </Card>
        </div>
      )}

      {isProjectConnected && (
        <div
          data-testid="matrix-your-account"
          className={!props.hideProjectCards ? "mt-6" : ""}
        >
          <Card
            title={accountTitle}
            description={accountDescription}
            buttons={accountButtons}
          />
          {sendLinkError && !isUserIdFormOpen ? (
            <div className="mt-3">
              <ErrorMessage message={sendLinkError} />
            </div>
          ) : (
            <></>
          )}
        </div>
      )}

      {isTestFormOpen ? (
        <BasicFormModal<JSONObject>
          title="Test Matrix connection"
          description="Verify your homeserver URL and bot access token with /account/whoami without saving."
          name="Settings > Matrix > Test"
          isLoading={isConnecting}
          error={connectError || undefined}
          submitButtonText="Test connection"
          onClose={() => {
            setIsTestFormOpen(false);
            setConnectError("");
          }}
          onSubmit={(values: JSONObject) => {
            submitTestForm(values).catch((err: Exception) => {
              setConnectError(API.getFriendlyErrorMessage(err));
            });
          }}
          formProps={{
            id: "test-matrix-form",
            ...(miscData?.homeserverUrl
              ? { initialValues: { homeserverUrl: miscData.homeserverUrl } }
              : {}),
            fields: [
              {
                field: { homeserverUrl: true },
                title: "Homeserver URL",
                description:
                  "The base URL of your Matrix homeserver, for example https://matrix.internal.gov.",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "https://matrix.internal.gov",
              },
              {
                field: { accessToken: true },
                title: "Bot access token",
                description:
                  "Access token for your dedicated OneUptime Matrix bot user.",
                fieldType: FormFieldSchemaType.Password,
                required: true,
              },
            ],
          }}
        />
      ) : (
        <></>
      )}

      {isConnectFormOpen ? (
        <BasicFormModal<JSONObject>
          title={CONNECT_WITH_MATRIX_TITLE}
          description={MATRIX_CONNECT_FORM_DESCRIPTION}
          name="Settings > Matrix > Connect"
          isLoading={isConnecting}
          error={connectError || undefined}
          submitButtonText="Connect"
          onClose={() => {
            setIsConnectFormOpen(false);
            setConnectError("");
          }}
          onSubmit={(values: JSONObject) => {
            submitConnectForm(values).catch((err: Exception) => {
              setConnectError(API.getFriendlyErrorMessage(err));
            });
          }}
          formProps={{
            id: "connect-matrix-form",
            initialValues: {
              homeserverUrl: miscData?.homeserverUrl || "",
              defaultRoomVisibility:
                miscData?.defaultRoomVisibility || "private",
              webClientUrl: miscData?.webClientUrl || "",
            },
            fields: [
              {
                field: { homeserverUrl: true },
                title: "Homeserver URL",
                description:
                  "The base URL of your Matrix homeserver, for example https://matrix.internal.gov.",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "https://matrix.internal.gov",
              },
              {
                field: { accessToken: true },
                title: "Bot access token",
                description:
                  "Access token for your dedicated OneUptime Matrix bot user. Stored encrypted at rest.",
                fieldType: FormFieldSchemaType.Password,
                required: true,
              },
              {
                field: { defaultRoomVisibility: true },
                title: "Default room visibility",
                description:
                  "Visibility of rooms OneUptime creates automatically for incidents and alerts.",
                fieldType: FormFieldSchemaType.Dropdown,
                required: false,
                collapsibleSection: ADVANCED_SECTION,
                dropdownOptions: [
                  {
                    label: "Private (invite-only)",
                    value: "private",
                  },
                  {
                    label: "Public",
                    value: "public",
                  },
                ],
              },
              {
                field: { webClientUrl: true },
                title: "Web client URL",
                description:
                  "Optional Element, Tchap, or BwMessenger web URL for Open in Matrix links. Defaults to matrix.to.",
                fieldType: FormFieldSchemaType.Text,
                required: false,
                placeholder: "https://element.internal.gov",
                collapsibleSection: ADVANCED_SECTION,
              },
              {
                field: { appserviceHsToken: true },
                title: "Appservice HS token",
                description:
                  "Optional homeserver token (hs_token) from your Synapse or Dendrite Appservice registration to enable !ack, !resolve, and !note commands.",
                fieldType: FormFieldSchemaType.Password,
                required: false,
                collapsibleSection: ADVANCED_SECTION,
              },
            ],
          }}
        />
      ) : (
        <></>
      )}

      {isUserIdFormOpen ? (
        <BasicFormModal<JSONObject>
          title={SEND_MATRIX_LINK_TITLE}
          description={CONNECT_YOUR_MATRIX_ACCOUNT_DESCRIPTION}
          name="Settings > Matrix > Send Link"
          isLoading={isSendingLink}
          error={sendLinkError || undefined}
          submitButtonText="Send link"
          onClose={() => {
            setIsUserIdFormOpen(false);
            setSendLinkError("");
          }}
          onSubmit={(values: JSONObject) => {
            sendLink(String(values["matrixUserId"] || "").trim()).catch(
              (err: Exception) => {
                setSendLinkError(API.getFriendlyErrorMessage(err));
              },
            );
          }}
          formProps={{
            id: "send-matrix-link-form",
            fields: [
              {
                field: { matrixUserId: true },
                title: "Matrix user ID",
                description:
                  "Your full Matrix user ID, for example @alice:matrix.internal.gov.",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "@alice:matrix.internal.gov",
              },
            ],
          }}
        />
      ) : (
        <></>
      )}

      {isUninstallConfirmOpen && isProjectConnected ? (
        <UninstallWorkspaceConfirm
          workspaceName="Matrix"
          isUninstalling={isUninstalling}
          error={uninstallError}
          onClose={() => {
            setIsUninstallConfirmOpen(false);
            setUninstallError("");
          }}
          onConfirm={() => {
            uninstall().catch((err: Exception) => {
              setUninstallError(API.getFriendlyErrorMessage(err));
            });
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default MatrixIntegration;
