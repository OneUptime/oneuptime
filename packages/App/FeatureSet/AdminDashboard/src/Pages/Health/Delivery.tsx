import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import NotificationDeliveryLedgerUtil, {
  NOTIFICATION_DELIVERY_CHANNEL_NAMES,
  NotificationDeliveryAnswer,
  NotificationDeliveryChannelSummary,
  NotificationDeliveryCounts,
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryReasonSummary,
  NotificationDeliveryWindow,
} from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import {
  parseServerMessagingChannelStatusAnswer,
  SERVER_MESSAGING_CHANNEL_STATUS_ROUTE,
  ServerMessagingChannelStatus,
  ServerMessagingChannelStatusAnswer,
} from "Common/Types/ServerSending/ServerMessagingChannelStatus";
import {
  ServerChannelStatus,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import EmptyFigure from "Common/UI/Components/EmptyFigure/EmptyFigure";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Table from "Common/UI/Components/Table/Table";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import Column from "Common/UI/Components/Table/Types/Column";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ServerSendingStatusLoader from "Common/UI/Utils/ServerSending";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * ONEUPTIME HEALTH > DELIVERY (#12948), on every edition.
 *
 * Whether pages go out, across every project: each channel's success in
 * the last hour and the last 24 hours, how many messages were sent, failed
 * or never arrived, and how many projects a failure reached - on the
 * server's own settings and on a project's own (its Twilio account, its
 * SMTP server, its Slack) apart. Then why they failed: each provider's
 * code, what it means and its provider's page. Counted in Valkey as each
 * message is sent (GET /api/admin/health/delivery), so it needs no
 * OpenTelemetry exporter. Never a phone number, an address or a name: the
 * counts hold none.
 *
 * Beside each channel the server sends through itself, where its settings
 * stand, as Settings and Admin Health say it: read from GET
 * /global-config/sending-status (email, SMS, calls, push) and GET
 * /global-config/messaging-channel-status (WhatsApp, Telegram), the
 * records the server keeps of its channels (#12936, #12951).
 */

export const DELIVERY_API_ROUTE: string = "/admin/health/delivery";

// The server's own channels, and the record each one's state is read from.
type ServerChannelStates = Partial<
  Record<NotificationDeliveryLedgerChannel, ServerSendingState>
>;

// What a server channel's state is called.
export const SERVER_CHANNEL_STATE_WORDS: Record<ServerSendingState, string> = {
  [ServerSendingState.NotSetUp]: "Not set up",
  [ServerSendingState.Untested]: "Untested",
  [ServerSendingState.Working]: "Working",
  [ServerSendingState.Failing]: "Failing",
};

// What each kind of settings is called.
export const DELIVERY_CONFIG_WORDS: Record<
  NotificationDeliveryLedgerConfig,
  string
> = {
  [NotificationDeliveryLedgerConfig.Server]: "Server settings",
  [NotificationDeliveryLedgerConfig.Project]: "Project's own settings",
};

// A success rate as the reader writes a percent: "97.5%", or null with nothing sent.
export const formatDeliverySuccess: (
  window: NotificationDeliveryWindow,
) => string | null = (window: NotificationDeliveryWindow): string | null => {
  if (window.successPercent === null) {
    return null;
  }

  return formatReaderFigure(window.successPercent, {
    decimals: 1,
    dropTrailingZeros: true,
    isPercent: true,
  });
};

// Whether a channel sent anything, or failed to, in the last 24 hours.
const hasAnyCount: (counts: NotificationDeliveryCounts) => boolean = (
  counts: NotificationDeliveryCounts,
): boolean => {
  return Object.values(counts).some((count: number): boolean => {
    return count > 0;
  });
};

/*
 * The channels the page lists: those with messages in the last 24 hours,
 * and a server channel whose settings fail though nothing was sent.
 */
export const getDeliveryChannelRows: (
  answer: NotificationDeliveryAnswer,
  states: ServerChannelStates,
) => Array<NotificationDeliveryChannelSummary> = (
  answer: NotificationDeliveryAnswer,
  states: ServerChannelStates,
): Array<NotificationDeliveryChannelSummary> => {
  return answer.channels.filter(
    (channel: NotificationDeliveryChannelSummary): boolean => {
      return (
        hasAnyCount(channel.lastDay.counts) ||
        states[channel.channel] === ServerSendingState.Failing
      );
    },
  );
};

// The server's own channels' states, from the records the server keeps of them.
export const toServerChannelStates: (data: {
  sending: ServerSendingStatusAnswer | null;
  messaging: ServerMessagingChannelStatusAnswer | null;
}) => ServerChannelStates = (data: {
  sending: ServerSendingStatusAnswer | null;
  messaging: ServerMessagingChannelStatusAnswer | null;
}): ServerChannelStates => {
  const states: ServerChannelStates = {};
  const values: Array<string> = Object.values(
    NotificationDeliveryLedgerChannel,
  );

  for (const status of [
    ...(data.sending?.channels || []),
    ...(data.messaging?.channels || []),
  ] as Array<ServerChannelStatus | ServerMessagingChannelStatus>) {
    // The records name a channel as the counts do: "email", "sms", "whatsapp".
    if (values.includes(status.channel)) {
      states[status.channel as unknown as NotificationDeliveryLedgerChannel] =
        status.state;
    }
  }

  return states;
};

/*
 * Where a code's provider explains it: OneUptime's own guide by its path,
 * a provider's page by its address. Null for anything else.
 */
export const toReasonLink: (
  url: string | null | undefined,
) => Route | URL | null = (
  url: string | null | undefined,
): Route | URL | null => {
  if (!url) {
    return null;
  }

  if (url.startsWith("/")) {
    return new Route(url);
  }

  return url.startsWith("https://") ? URL.fromString(url) : null;
};

// WhatsApp's and Telegram's state, which the server's sending status leaves out.
const readMessagingChannelStates: () => Promise<ServerMessagingChannelStatusAnswer | null> =
  async (): Promise<ServerMessagingChannelStatusAnswer | null> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.fetch<JSONObject>({
          method: HTTPMethod.GET,
          url: URL.fromURL(APP_API_URL).addRoute(
            new Route(SERVER_MESSAGING_CHANNEL_STATUS_ROUTE),
          ),
        });

      if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
        return null;
      }

      return parseServerMessagingChannelStatusAnswer(response.data);
    } catch {
      // The counts are the page: a state that cannot be read is not drawn.
      return null;
    }
  };

// A window's success, and its counts under it.
const DeliveryWindowCell: FunctionComponent<{
  window: NotificationDeliveryWindow;
}> = (props: { window: NotificationDeliveryWindow }): ReactElement => {
  const translator: Translator = useTranslator();
  const success: string | null = formatDeliverySuccess(props.window);
  const counts: NotificationDeliveryCounts = props.window.counts;

  if (!hasAnyCount(counts)) {
    return <TableEmptyValue />;
  }

  return (
    <div className="min-w-0">
      <p className="text-sm font-medium text-gray-900">
        {success === null ? (
          <TableEmptyValue />
        ) : (
          translator.translateTemplate("{{success}} succeeded", {
            success: success,
          })
        )}
      </p>
      <p className="text-xs text-gray-500">
        {translator.translateTemplate(
          "{{sent}} sent, {{failed}} failed, {{undelivered}} not delivered",
          {
            sent: translator.formatNumber(counts.sent),
            failed: translator.formatNumber(counts.failed),
            undelivered: translator.formatNumber(counts.undelivered),
          },
        )}
      </p>
      {counts.notSent > 0 ? (
        <p className="text-xs text-gray-500">
          {translator.translateTemplate("{{count}} not sent on purpose", {
            count: translator.formatNumber(counts.notSent),
          })}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

/*
 * A failure's code: a link to its provider's page, and what it means, as
 * the server said them (NotificationDeliveryReason).
 */
export const DeliveryReasonCell: FunctionComponent<{
  reason: NotificationDeliveryReasonSummary;
}> = (props: { reason: NotificationDeliveryReasonSummary }): ReactElement => {
  const translator: Translator = useTranslator();
  const label: string = props.reason.label || props.reason.reason;

  if (!label) {
    return (
      <div className="min-w-0" data-testid="admin-health-delivery-reason">
        <p className="text-sm text-gray-900">
          {translator.translateText("No error code")}
        </p>
        <p className="text-xs text-gray-600">
          {translator.translateText(
            "The provider gave no code, or the message failed before it was sent: the app and worker logs say why.",
          )}
        </p>
      </div>
    );
  }

  const meaning: string | null = props.reason.meaning || null;
  const url: Route | URL | null = toReasonLink(props.reason.url);

  return (
    <div
      className="flex min-w-0 flex-col gap-0.5"
      data-testid="admin-health-delivery-reason"
    >
      {url ? (
        <Link
          to={url}
          openInNewTab={true}
          title={translator.translateTemplate("What {{code}} means", {
            code: label,
          })}
          isTitleTranslated={true}
          className="inline-flex w-fit items-center gap-1 text-sm font-medium text-indigo-700 hover:text-indigo-800 hover:underline focus:outline-none focus-visible:underline"
          dataTestId="admin-health-delivery-reason-link"
        >
          <span dir="ltr">{label}</span>
          <Icon
            icon={IconProp.ExternalLink}
            className="h-3.5 w-3.5 flex-shrink-0"
          />
        </Link>
      ) : (
        <span dir="ltr" className="text-sm text-gray-900">
          {label}
        </span>
      )}
      {meaning ? (
        <span
          className="text-xs text-gray-600"
          data-testid="admin-health-delivery-reason-meaning"
        >
          {translator.translateText(meaning) || meaning}
        </span>
      ) : (
        <></>
      )}
    </div>
  );
};

const DeliveryHealth: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [answer, setAnswer] = useState<NotificationDeliveryAnswer | null>(null);
  const [states, setStates] = useState<ServerChannelStates>({});
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [refreshCount, setRefreshCount] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    setIsLoading(true);

    API.get<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(DELIVERY_API_ROUTE),
    })
      .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (isCurrent) {
          setAnswer(response.data as unknown as NotificationDeliveryAnswer);
          setError("");
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      })
      .finally(() => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    Promise.all([
      ServerSendingStatusLoader.load(),
      readMessagingChannelStates(),
    ])
      .then(
        ([sending, messaging]: [
          ServerSendingStatusAnswer | null,
          ServerMessagingChannelStatusAnswer | null,
        ]): void => {
          if (isCurrent) {
            setStates(
              toServerChannelStates({ sending: sending, messaging: messaging }),
            );
          }
        },
      )
      .catch((): void => {
        // The counts are the page: states that cannot be read are not drawn.
      });

    return (): void => {
      isCurrent = false;
    };
  }, [refreshCount]);

  const refresh: () => void = (): void => {
    setRefreshCount(refreshCount + 1);
  };

  if (answer && !answer.isChecked) {
    return (
      <Card
        title="Notification delivery"
        description="How every project's notifications went in the last hour and the last 24 hours."
      >
        <Alert
          type={AlertType.WARNING}
          title={
            translator.translateText(
              "Valkey, which keeps the counts, could not be read. Check that Valkey is running, then refresh.",
            ) || ""
          }
          dataTestId="admin-health-delivery-not-checked"
        />
      </Card>
    );
  }

  const channelRows: Array<NotificationDeliveryChannelSummary> = answer
    ? getDeliveryChannelRows(answer, states)
    : [];
  const reasonRows: Array<NotificationDeliveryReasonSummary> =
    answer?.reasons || [];

  const channelColumns: Array<Column<NotificationDeliveryChannelSummary>> = [
    {
      id: "channel",
      key: "channel",
      title: "Channel",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryChannelSummary): ReactElement => {
        const state: ServerSendingState | undefined = states[row.channel];

        return (
          <div className="min-w-0">
            <p className="text-sm text-gray-900">
              {translator.translateText(
                NOTIFICATION_DELIVERY_CHANNEL_NAMES[row.channel],
              )}
            </p>
            {state ? (
              <p
                className={
                  state === ServerSendingState.Failing
                    ? "text-xs text-red-700"
                    : "text-xs text-gray-500"
                }
                data-testid="admin-health-delivery-server-state"
              >
                {translator.translateTemplate("Server settings: {{state}}", {
                  state:
                    translator.translateText(
                      SERVER_CHANNEL_STATE_WORDS[state],
                    ) || SERVER_CHANNEL_STATE_WORDS[state],
                })}
              </p>
            ) : (
              <></>
            )}
          </div>
        );
      },
    },
    {
      id: "lastHour",
      key: null,
      title: "Last Hour",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryChannelSummary): ReactElement => {
        return <DeliveryWindowCell window={row.lastHour} />;
      },
    },
    {
      id: "lastDay",
      key: null,
      title: "Last 24 Hours",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryChannelSummary): ReactElement => {
        return <DeliveryWindowCell window={row.lastDay} />;
      },
    },
    {
      id: "projects",
      key: null,
      title: "Projects Affected",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (row: NotificationDeliveryChannelSummary): ReactElement => {
        const lastDay: { server: number; project: number } =
          row.projectsAffected.lastDay;

        if (!lastDay.server && !lastDay.project) {
          return <TableEmptyValue />;
        }

        return (
          <div className="min-w-0 text-sm text-gray-900">
            {lastDay.server ? (
              <p>
                {translator.translateTemplate("On server settings: {{count}}", {
                  count: translator.formatNumber(lastDay.server),
                })}
              </p>
            ) : (
              <></>
            )}
            {lastDay.project ? (
              <p>
                {translator.translateTemplate(
                  "On their own settings: {{count}}",
                  { count: translator.formatNumber(lastDay.project) },
                )}
              </p>
            ) : (
              <></>
            )}
          </div>
        );
      },
    },
  ];

  const reasonColumns: Array<Column<NotificationDeliveryReasonSummary>> = [
    {
      id: "reason",
      key: "reason",
      title: "Reason",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryReasonSummary): ReactElement => {
        return <DeliveryReasonCell reason={row} />;
      },
    },
    {
      id: "channel",
      key: "channel",
      title: "Channel",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryReasonSummary): ReactElement => {
        return (
          <div className="min-w-0">
            <p className="text-sm text-gray-900">
              {translator.translateText(
                NOTIFICATION_DELIVERY_CHANNEL_NAMES[row.channel],
              )}
            </p>
            <p className="text-xs text-gray-500">
              {translator.translateText(DELIVERY_CONFIG_WORDS[row.config])}
            </p>
          </div>
        );
      },
    },
    {
      id: "lastHour",
      key: "lastHour",
      title: "Last Hour",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryReasonSummary): ReactElement => {
        return <span>{translator.formatNumber(row.lastHour)}</span>;
      },
    },
    {
      id: "lastDay",
      key: "lastDay",
      title: "Last 24 Hours",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: NotificationDeliveryReasonSummary): ReactElement => {
        return <span>{translator.formatNumber(row.lastDay)}</span>;
      },
    },
  ];

  const onCallLastHour: NotificationDeliveryWindow | undefined =
    answer?.onCallPages.lastHour;
  const onCallLastDay: NotificationDeliveryWindow | undefined =
    answer?.onCallPages.lastDay;

  return (
    <>
      <Card
        title="On-call pages"
        description="Every project's on-call pages together, on every channel, counted on this server as each was sent."
      >
        <div
          className="grid grid-cols-1 gap-4 sm:grid-cols-2"
          data-testid="admin-health-delivery-on-call"
        >
          {[
            { title: "Last hour", window: onCallLastHour },
            { title: "Last 24 hours", window: onCallLastDay },
          ].map(
            (entry: {
              title: string;
              window: NotificationDeliveryWindow | undefined;
            }): ReactElement => {
              const failures: number = entry.window
                ? NotificationDeliveryLedgerUtil.getFailures(
                    entry.window.counts,
                  )
                : 0;
              const success: string | null = entry.window
                ? formatDeliverySuccess(entry.window)
                : null;

              return (
                <div key={entry.title} className="min-w-0">
                  <p className="text-sm text-gray-500">
                    {translator.translateText(entry.title)}
                  </p>
                  <p className="text-lg font-semibold text-gray-900">
                    {success === null ? (
                      <EmptyFigure />
                    ) : (
                      translator.translateTemplate("{{success}} succeeded", {
                        success: success,
                      })
                    )}
                  </p>
                  <p
                    className={
                      failures > 0
                        ? "text-sm text-red-700"
                        : "text-sm text-gray-500"
                    }
                  >
                    {translator.translatePlural(
                      {
                        one: "{{count}} failed or was not delivered",
                        other: "{{count}} failed or were not delivered",
                      },
                      failures,
                    )}
                  </p>
                </div>
              );
            },
          )}
        </div>
        {answer && answer.policyRunsNotStarted.lastDay > 0 ? (
          <p
            className="mt-4 text-sm text-red-700"
            data-testid="admin-health-delivery-policy-runs"
          >
            {translator.translatePlural(
              {
                one: "{{count}} on-call policy run did not start in the last 24 hours, so it paged nobody.",
                other:
                  "{{count}} on-call policy runs did not start in the last 24 hours, so they paged nobody.",
              },
              answer.policyRunsNotStarted.lastDay,
            )}
          </p>
        ) : (
          <></>
        )}
      </Card>

      <Card
        title="Channels"
        description="How each channel's messages went, every project's together. Succeeded is the share of those handed to the provider that it took, and did not later say were not delivered."
      >
        <Table<NotificationDeliveryChannelSummary>
          id="admin-health-delivery-channels"
          columnWidthsKey="admin-health-delivery-channels"
          data={channelRows}
          columns={channelColumns}
          singularLabel="Channel"
          pluralLabel="Channels"
          currentPageNumber={1}
          totalItemsCount={channelRows.length}
          itemsOnPage={Math.max(channelRows.length, 1)}
          disablePagination={true}
          error={error}
          isLoading={isLoading}
          noItemsMessage="No notifications in the last 24 hours yet."
          onNavigateToPage={() => {
            // Every channel is on one page.
          }}
          sortBy={null}
          sortOrder={SortOrder.Ascending}
          onSortChanged={() => {
            // The server's order of the channels.
          }}
          onRefreshClick={refresh}
        />
      </Card>

      <Card
        title="Why messages failed"
        description="Codes the providers answered with in the last 24 hours, the most in the last hour first. Server settings are those under Settings; a project's own are its Twilio account, SMTP server or workspace connection."
      >
        <Table<NotificationDeliveryReasonSummary>
          id="admin-health-delivery-reasons"
          columnWidthsKey="admin-health-delivery-reasons"
          data={reasonRows}
          columns={reasonColumns}
          singularLabel="Reason"
          pluralLabel="Reasons"
          currentPageNumber={1}
          totalItemsCount={reasonRows.length}
          itemsOnPage={Math.max(reasonRows.length, 1)}
          disablePagination={true}
          error={error}
          isLoading={isLoading}
          noItemsMessage="No failed messages in the last 24 hours yet."
          onNavigateToPage={() => {
            // Every reason is on one page.
          }}
          sortBy={null}
          sortOrder={SortOrder.Ascending}
          onSortChanged={() => {
            // The server's order: the most in the last hour first.
          }}
          onRefreshClick={refresh}
        />
      </Card>
    </>
  );
};

const HealthDelivery: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Delivery"
      currentRoute={RouteMap[PageMap.HEALTH_DELIVERY] as Route}
    >
      <DeliveryHealth />
    </HealthPage>
  );
};

export default HealthDelivery;
