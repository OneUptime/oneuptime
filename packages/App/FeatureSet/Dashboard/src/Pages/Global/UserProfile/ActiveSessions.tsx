import PageComponentProps from "../../PageComponentProps";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import EmptyState, {
  EmptyStateSize,
} from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { IDENTITY_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";

export interface ActiveSessionItem {
  id: string;
  deviceName: string | null;
  deviceType: string | null;
  deviceOS: string | null;
  deviceBrowser: string | null;
  ipAddress: string | null;
  lastActiveAt: string | null;
  createdAt: string | null;
  isCurrentSession: boolean;
}

export const ACTIVE_SESSIONS_COPY: Readonly<{
  title: string;
  description: string;
  thisDevice: string;
  revoke: string;
  signOutOthers: string;
  signOutOthersTitle: string;
  signOutOthersDescription: string;
  signOutOthersConfirm: string;
  revokeConfirmTitle: string;
  revokeConfirmDescription: string;
  revokeConfirmAction: string;
  revokeSuccess: string;
  revokeOthersNone: string;
  browserOnOs: string;
  unknownDevice: string;
  lastActive: string;
  signedIn: string;
  ipAddress: string;
  emptyTitle: string;
  emptyDescription: string;
  loadFailed: string;
}> = {
  title: translationKey("Active Sessions"),
  description: translationKey(
    "Devices and browsers currently signed in to your account. Revoke any session you do not recognize.",
  ),
  thisDevice: translationKey("This device"),
  revoke: translationKey("Revoke"),
  signOutOthers: translationKey("Sign out all other sessions"),
  signOutOthersTitle: translationKey("Sign out all other sessions?"),
  signOutOthersDescription: translationKey(
    "Every other browser and device signed in to your account will be signed out immediately. This device will stay signed in.",
  ),
  signOutOthersConfirm: translationKey("Sign out other sessions"),
  revokeConfirmTitle: translationKey("Revoke session on {{device}}?"),
  revokeConfirmDescription: translationKey(
    "This device will be signed out immediately and will need to sign in again to access your account.",
  ),
  revokeConfirmAction: translationKey("Revoke Session"),
  revokeSuccess: translationKey("Session revoked."),
  revokeOthersNone: translationKey("No other active sessions to sign out."),
  browserOnOs: translationKey("{{browser}} on {{os}}"),
  unknownDevice: translationKey("Unknown device"),
  lastActive: translationKey("Last active {{time}}"),
  signedIn: translationKey("Signed in {{time}}"),
  ipAddress: translationKey("IP {{ip}}"),
  emptyTitle: translationKey("No active sessions"),
  emptyDescription: translationKey("Your signed-in devices appear here."),
  loadFailed: translationKey("Active sessions could not be loaded."),
};

export const ACTIVE_SESSIONS_REVOKED_COUNT: PluralTemplate = {
  one: "Signed out {{count}} other session.",
  other: "Signed out {{count}} other sessions.",
};

export const parseActiveSessionsResponse: (
  data: JSONObject | undefined,
) => Array<ActiveSessionItem> = (
  data: JSONObject | undefined,
): Array<ActiveSessionItem> => {
  const rawSessions: unknown = data?.["sessions"];

  if (!Array.isArray(rawSessions)) {
    return [];
  }

  return rawSessions
    .filter((entry: unknown): entry is JSONObject => {
      return Boolean(
        entry &&
          typeof entry === "object" &&
          !Array.isArray(entry) &&
          typeof (entry as JSONObject)["id"] === "string",
      );
    })
    .map((entry: JSONObject): ActiveSessionItem => {
      return {
        id: String(entry["id"]),
        deviceName:
          typeof entry["deviceName"] === "string" && entry["deviceName"].trim()
            ? entry["deviceName"].trim()
            : null,
        deviceType:
          typeof entry["deviceType"] === "string" && entry["deviceType"].trim()
            ? entry["deviceType"].trim()
            : null,
        deviceOS:
          typeof entry["deviceOS"] === "string" && entry["deviceOS"].trim()
            ? entry["deviceOS"].trim()
            : null,
        deviceBrowser:
          typeof entry["deviceBrowser"] === "string" &&
          entry["deviceBrowser"].trim()
            ? entry["deviceBrowser"].trim()
            : null,
        ipAddress:
          typeof entry["ipAddress"] === "string" && entry["ipAddress"].trim()
            ? entry["ipAddress"].trim()
            : null,
        lastActiveAt:
          typeof entry["lastActiveAt"] === "string"
            ? entry["lastActiveAt"]
            : null,
        createdAt:
          typeof entry["createdAt"] === "string" ? entry["createdAt"] : null,
        isCurrentSession: entry["isCurrentSession"] === true,
      };
    });
};

export const getSessionDeviceLabel: (
  session: ActiveSessionItem,
  translator: Translator,
) => string = (session: ActiveSessionItem, translator: Translator): string => {
  if (session.deviceBrowser && session.deviceOS) {
    return translator.translateTemplate(ACTIVE_SESSIONS_COPY.browserOnOs, {
      browser: session.deviceBrowser,
      os: session.deviceOS,
    });
  }

  if (session.deviceName) {
    return session.deviceName;
  }

  if (session.deviceBrowser) {
    return session.deviceBrowser;
  }

  if (session.deviceOS) {
    return session.deviceOS;
  }

  return (
    translator.translateText(ACTIVE_SESSIONS_COPY.unknownDevice) ||
    ACTIVE_SESSIONS_COPY.unknownDevice
  );
};

export const getSessionDeviceIcon: (session: ActiveSessionItem) => IconProp = (
  session: ActiveSessionItem,
): IconProp => {
  const kind: string = (session.deviceType || "").toLowerCase();
  const os: string = (session.deviceOS || "").toLowerCase();

  if (
    kind.includes("mobile") ||
    kind.includes("phone") ||
    kind.includes("tablet") ||
    os === "ios" ||
    os === "ipados" ||
    os === "android"
  ) {
    return IconProp.DevicePhoneMobile;
  }

  return IconProp.ComputerDesktop;
};

const ActiveSessions: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [sessions, setSessions] = useState<Array<ActiveSessionItem>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [sessionToRevoke, setSessionToRevoke] =
    useState<ActiveSessionItem | null>(null);
  const [isRevokingOne, setIsRevokingOne] = useState<boolean>(false);
  const [showRevokeOthersModal, setShowRevokeOthersModal] =
    useState<boolean>(false);
  const [isRevokingOthers, setIsRevokingOthers] = useState<boolean>(false);

  const loadSessions: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      setIsLoading(true);
      setError("");

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromString(IDENTITY_URL.toString()).addRoute("/sessions"),
          });

        if (response instanceof HTTPErrorResponse) {
          setError(API.getFriendlyMessage(response));
          return;
        }

        setSessions(parseActiveSessionsResponse(response.data));
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      } finally {
        setIsLoading(false);
      }
    }, []);

  useEffect(() => {
    void loadSessions();
  }, [loadSessions]);

  const otherSessionCount: number = sessions.filter(
    (session: ActiveSessionItem): boolean => {
      return !session.isCurrentSession;
    },
  ).length;

  const handleRevokeSession: () => Promise<void> = async (): Promise<void> => {
    if (!sessionToRevoke) {
      return;
    }

    setIsRevokingOne(true);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(IDENTITY_URL.toString()).addRoute(
            `/sessions/${sessionToRevoke.id}/revoke`,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        Toast.error(API.getFriendlyMessage(response));
        return;
      }

      const revokedId: string = sessionToRevoke.id;
      setSessions((previous: Array<ActiveSessionItem>) => {
        return previous.filter((item: ActiveSessionItem): boolean => {
          return item.id !== revokedId;
        });
      });
      setSessionToRevoke(null);
      Toast.success(
        translator.translateText(ACTIVE_SESSIONS_COPY.revokeSuccess) ||
          ACTIVE_SESSIONS_COPY.revokeSuccess,
      );
    } catch (err) {
      Toast.error(API.getFriendlyMessage(err));
    } finally {
      setIsRevokingOne(false);
    }
  };

  const handleRevokeOtherSessions: () => Promise<void> =
    async (): Promise<void> => {
      setIsRevokingOthers(true);

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(IDENTITY_URL.toString()).addRoute(
              "/sessions/revoke-others",
            ),
          });

        if (response instanceof HTTPErrorResponse) {
          Toast.error(API.getFriendlyMessage(response));
          return;
        }

        const revokedCount: number =
          typeof response.data?.["revokedCount"] === "number"
            ? (response.data["revokedCount"] as number)
            : otherSessionCount;

        setSessions((previous: Array<ActiveSessionItem>) => {
          return previous.filter((item: ActiveSessionItem): boolean => {
            return item.isCurrentSession;
          });
        });
        setShowRevokeOthersModal(false);

        if (revokedCount > 0) {
          Toast.success(
            translator.translatePlural(
              ACTIVE_SESSIONS_REVOKED_COUNT,
              revokedCount,
            ),
          );
        } else {
          Toast.success(
            translator.translateText(ACTIVE_SESSIONS_COPY.revokeOthersNone) ||
              ACTIVE_SESSIONS_COPY.revokeOthersNone,
          );
        }
      } catch (err) {
        Toast.error(API.getFriendlyMessage(err));
      } finally {
        setIsRevokingOthers(false);
      }
    };

  return (
    <Fragment>
      <Card
        title={ACTIVE_SESSIONS_COPY.title}
        description={ACTIVE_SESSIONS_COPY.description}
        buttons={[
          ...(!isLoading && !error && otherSessionCount > 0
            ? [
                {
                  title: ACTIVE_SESSIONS_COPY.signOutOthers,
                  icon: IconProp.SignOut,
                  buttonStyle: ButtonStyleType.DANGER_OUTLINE,
                  onClick: () => {
                    setShowRevokeOthersModal(true);
                  },
                },
              ]
            : []),
        ]}
      >
        <div data-testid="active-sessions-card">
          {isLoading ? (
            <div data-testid="active-sessions-skeleton">
              <CardListSkeleton count={3} lines={2} />
            </div>
          ) : error ? (
            <ErrorMessage
              message={error}
              whatFailed={
                translator.translateText(ACTIVE_SESSIONS_COPY.loadFailed) ||
                ACTIVE_SESSIONS_COPY.loadFailed
              }
              onRefreshClick={() => {
                void loadSessions();
              }}
            />
          ) : sessions.length === 0 ? (
            <EmptyState
              id="active-sessions-empty"
              title={ACTIVE_SESSIONS_COPY.emptyTitle}
              description={ACTIVE_SESSIONS_COPY.emptyDescription}
              icon={IconProp.ComputerDesktop}
              size={EmptyStateSize.Card}
            />
          ) : (
            <ul
              className="divide-y divide-gray-200 rounded-md border border-gray-200"
              data-testid="active-sessions-list"
            >
              {sessions.map((session: ActiveSessionItem): ReactElement => {
                const deviceLabel: string = getSessionDeviceLabel(
                  session,
                  translator,
                );
                const lastActiveDate: Date | null = session.lastActiveAt
                  ? OneUptimeDate.fromString(session.lastActiveAt)
                  : null;
                const createdDate: Date | null = session.createdAt
                  ? OneUptimeDate.fromString(session.createdAt)
                  : null;

                return (
                  <li
                    key={session.id}
                    data-testid={`active-session-row-${session.id}`}
                    className="flex flex-col gap-3 px-4 py-3.5 sm:flex-row sm:items-center sm:justify-between"
                  >
                    <div className="flex min-w-0 items-start gap-3">
                      <div className="mt-0.5 flex h-9 w-9 flex-shrink-0 items-center justify-center rounded-lg border border-gray-200 bg-gray-50 text-gray-600">
                        <Icon
                          icon={getSessionDeviceIcon(session)}
                          className="h-5 w-5"
                        />
                      </div>
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span
                            className="text-sm font-medium text-gray-900"
                            data-testid="active-session-device"
                          >
                            {deviceLabel}
                          </span>
                          {session.isCurrentSession ? (
                            <Pill
                              text={ACTIVE_SESSIONS_COPY.thisDevice}
                              tone={PillTone.Success}
                              size={PillSize.Small}
                              dataTestId="active-session-current-pill"
                            />
                          ) : (
                            <></>
                          )}
                        </div>
                        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-500">
                          {session.ipAddress ? (
                            <span
                              dir="ltr"
                              className="font-mono"
                              data-testid="active-session-ip"
                            >
                              {translator.translateTemplate(
                                ACTIVE_SESSIONS_COPY.ipAddress,
                                { ip: session.ipAddress },
                              )}
                            </span>
                          ) : (
                            <></>
                          )}
                          {lastActiveDate ? (
                            <Tooltip
                              text={OneUptimeDate.getDateAsLocalFormattedString(
                                lastActiveDate,
                              )}
                            >
                              <span data-testid="active-session-last-active">
                                {translator.translateTemplate(
                                  ACTIVE_SESSIONS_COPY.lastActive,
                                  {
                                    time: OneUptimeDate.fromNow(lastActiveDate),
                                  },
                                )}
                              </span>
                            </Tooltip>
                          ) : (
                            <></>
                          )}
                          {createdDate ? (
                            <Tooltip
                              text={OneUptimeDate.getDateAsLocalFormattedString(
                                createdDate,
                              )}
                            >
                              <span data-testid="active-session-created">
                                {translator.translateTemplate(
                                  ACTIVE_SESSIONS_COPY.signedIn,
                                  {
                                    time: OneUptimeDate.fromNow(createdDate),
                                  },
                                )}
                              </span>
                            </Tooltip>
                          ) : (
                            <></>
                          )}
                        </div>
                      </div>
                    </div>

                    {!session.isCurrentSession ? (
                      <div className="flex flex-shrink-0 items-center sm:justify-end">
                        <Button
                          title={ACTIVE_SESSIONS_COPY.revoke}
                          buttonStyle={ButtonStyleType.DANGER_OUTLINE}
                          buttonSize={ButtonSize.Small}
                          dataTestId={`active-session-revoke-${session.id}`}
                          onClick={() => {
                            setSessionToRevoke(session);
                          }}
                        />
                      </div>
                    ) : (
                      <></>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </Card>

      {sessionToRevoke ? (
        <ConfirmModal
          title={translator.translateTemplate(
            ACTIVE_SESSIONS_COPY.revokeConfirmTitle,
            { device: getSessionDeviceLabel(sessionToRevoke, translator) },
          )}
          isTitleTranslated={true}
          description={ACTIVE_SESSIONS_COPY.revokeConfirmDescription}
          submitButtonText={ACTIVE_SESSIONS_COPY.revokeConfirmAction}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={isRevokingOne}
          onClose={() => {
            if (!isRevokingOne) {
              setSessionToRevoke(null);
            }
          }}
          onSubmit={() => {
            void handleRevokeSession();
          }}
        />
      ) : (
        <></>
      )}

      {showRevokeOthersModal ? (
        <ConfirmModal
          title={ACTIVE_SESSIONS_COPY.signOutOthersTitle}
          description={ACTIVE_SESSIONS_COPY.signOutOthersDescription}
          submitButtonText={ACTIVE_SESSIONS_COPY.signOutOthersConfirm}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={isRevokingOthers}
          onClose={() => {
            if (!isRevokingOthers) {
              setShowRevokeOthersModal(false);
            }
          }}
          onSubmit={() => {
            void handleRevokeOtherSessions();
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default ActiveSessions;
