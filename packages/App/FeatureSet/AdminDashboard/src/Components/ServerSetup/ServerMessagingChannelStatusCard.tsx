import {
  formatServerSetupTime,
  ServerSetupStatusIcon,
} from "./ServerSetupChecklist";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  parseServerMessagingChannelStatusAnswer,
  SERVER_MESSAGING_CHANNEL_NAMES,
  SERVER_MESSAGING_CHANNEL_STATUS_ROUTE,
  SERVER_MESSAGING_CHANNEL_STATUS_WORDS,
  ServerMessagingChannelStatus,
  ServerMessagingChannelStatusAnswer,
} from "Common/Types/ServerSending/ServerMessagingChannelStatus";
import {
  ServerExtendedSendingChannel,
  ServerSendingState,
} from "Common/Types/ServerSending/ServerSendingStatus";
import {
  SERVER_SETUP_CHECKED_WORDS,
  ServerSetupCheckTier,
} from "Common/Types/ServerSetup/ServerSetupChecklist";
import { SERVER_SETUP_CREDENTIALS_WORDS } from "Common/Types/ServerSetup/ServerSetupCredentialsWords";
import Card from "Common/UI/Components/Card/Card";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHETHER WHATSAPP OR TELEGRAM WORKS, ON ITS OWN SETTINGS PAGE (#12951).
 *
 * The page where an admin mends the channel said nothing of whether its
 * messages go out, while Admin Health said "Telegram notifications are
 * failing". This card says it where the settings are, as a Server setup
 * row says it (ServerSetupStatusIcon, then the words): working, and when a
 * message was last accepted; set up and not tried yet; failing since when,
 * and what WhatsApp or Telegram last answered; or not set up. Read from
 * GET /global-config/messaging-channel-status (master admins only), once
 * when the page opens, and again whenever its page changes `reloadKey`:
 * after a test message, and on the Telegram page after its bot's settings
 * are saved.
 */

// What the card says of a channel: its status line, and the smaller lines under it.
export interface ServerMessagingChannelStatusLines {
  isFinished: boolean;
  isFailing: boolean;
  status: { template: string; values: Record<string, string> };
  checked: Array<{ template: string; values: Record<string, string> }>;
}

// What the card says of where the channel stands.
const getChannelStateLines: (
  status: ServerMessagingChannelStatus,
) => ServerMessagingChannelStatusLines = (
  status: ServerMessagingChannelStatus,
): ServerMessagingChannelStatusLines => {
  const channel: string = SERVER_MESSAGING_CHANNEL_NAMES[status.channel];

  // Refused when the credentials were checked (#12949): when that was.
  if (
    status.state === ServerSendingState.Failing &&
    status.isCredentialsRefused &&
    status.credentialsCheckedAt
  ) {
    return {
      isFinished: false,
      isFailing: true,
      status: {
        template: SERVER_SETUP_CREDENTIALS_WORDS.refused,
        values: {
          sentThrough: channel,
          time: formatServerSetupTime(status.credentialsCheckedAt),
        },
      },
      checked: status.lastFailure
        ? [
            {
              template: SERVER_SETUP_CHECKED_WORDS.providerSaid,
              values: { sentThrough: channel, reason: status.lastFailure },
            },
          ]
        : [],
    };
  }

  switch (status.state) {
    case ServerSendingState.Failing:
      return {
        isFinished: false,
        isFailing: true,
        status: status.failingSince
          ? {
              template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.failing,
              values: {
                channel: channel,
                time: formatServerSetupTime(status.failingSince),
              },
            }
          : {
              template:
                SERVER_MESSAGING_CHANNEL_STATUS_WORDS.failingWithoutTime,
              values: { channel: channel },
            },
        checked: status.lastFailure
          ? [
              {
                template: SERVER_SETUP_CHECKED_WORDS.providerSaid,
                values: { sentThrough: channel, reason: status.lastFailure },
              },
            ]
          : [],
      };
    case ServerSendingState.Working:
      return {
        isFinished: true,
        isFailing: false,
        status: {
          template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.working,
          values: { channel: channel },
        },
        checked: status.lastWorkedAt
          ? [
              {
                template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.acceptedOn,
                values: {
                  channel: channel,
                  time: formatServerSetupTime(status.lastWorkedAt),
                },
              },
            ]
          : [],
      };
    case ServerSendingState.Untested:
      return {
        isFinished: false,
        isFailing: false,
        status: {
          template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.untested,
          values: {},
        },
        checked: [],
      };
    default:
      return {
        isFinished: false,
        isFailing: false,
        status: {
          template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.notSetUp,
          values: { channel: channel },
        },
        checked: [],
      };
  }
};

export const getServerMessagingChannelStatusLines: (
  status: ServerMessagingChannelStatus,
) => ServerMessagingChannelStatusLines = (
  status: ServerMessagingChannelStatus,
): ServerMessagingChannelStatusLines => {
  const channel: string = SERVER_MESSAGING_CHANNEL_NAMES[status.channel];
  const lines: ServerMessagingChannelStatusLines = getChannelStateLines(status);

  /*
   * When the credentials were last checked, without sending (#12949):
   * taken, or why the check could not tell. A refusal is the status line.
   */
  if (
    status.credentialsCheckedAt &&
    !status.isCredentialsRefused &&
    status.state !== ServerSendingState.NotSetUp
  ) {
    const time: string = formatServerSetupTime(status.credentialsCheckedAt);

    lines.checked.push(
      status.credentialsUnchecked
        ? {
            template: SERVER_SETUP_CREDENTIALS_WORDS.unchecked,
            values: { time: time, reason: status.credentialsUnchecked },
          }
        : {
            template: SERVER_SETUP_CREDENTIALS_WORDS.accepted,
            values: { sentThrough: channel, time: time },
          },
    );
  }

  return lines;
};

// The answer, from the server.
const readAnswer: () => Promise<ServerMessagingChannelStatusAnswer> =
  async (): Promise<ServerMessagingChannelStatusAnswer> => {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.fetch<JSONObject>({
        method: HTTPMethod.GET,
        url: URL.fromURL(APP_API_URL).addRoute(
          new Route(SERVER_MESSAGING_CHANNEL_STATUS_ROUTE),
        ),
      });

    if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
      throw response;
    }

    const answer: ServerMessagingChannelStatusAnswer | null =
      parseServerMessagingChannelStatusAnswer(response.data);

    if (!answer) {
      throw new Error("The server did not say where the channel stands.");
    }

    return answer;
  };

export interface ComponentProps {
  channel: ServerExtendedSendingChannel;
  // Changed after a test message: the card reads again.
  reloadKey?: number | undefined;
}

const ServerMessagingChannelStatusCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [status, setStatus] = useState<ServerMessagingChannelStatus | null>(
    null,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const channel: string = SERVER_MESSAGING_CHANNEL_NAMES[props.channel];
  const testId: string = `server-messaging-channel-status-${props.channel}`;

  useEffect(() => {
    let isCurrent: boolean = true;

    setIsLoading(true);
    setError("");

    readAnswer()
      .then((answer: ServerMessagingChannelStatusAnswer): void => {
        if (!isCurrent) {
          return;
        }

        setStatus(
          answer.channels.find((entry: ServerMessagingChannelStatus) => {
            return entry.channel === props.channel;
          }) || null,
        );
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      })
      .finally((): void => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [props.channel, props.reloadKey]);

  const lines: ServerMessagingChannelStatusLines | null = status
    ? getServerMessagingChannelStatusLines(status)
    : null;

  return (
    <div data-testid={testId}>
      <Card
        title={translator.translateText(
          SERVER_MESSAGING_CHANNEL_STATUS_WORDS.title,
        )}
        description={translator.translateTemplate(
          SERVER_MESSAGING_CHANNEL_STATUS_WORDS.description,
          { channel: channel },
        )}
      >
        {isLoading && !lines ? (
          <InlineValueSkeleton widthClassName="w-80" />
        ) : error ? (
          <p className="text-sm text-red-700" data-testid={`${testId}-error`}>
            <ErrorSentence
              template={SERVER_MESSAGING_CHANNEL_STATUS_WORDS.loadError}
              values={{ channel: channel }}
              error={error}
            />
          </p>
        ) : lines ? (
          <div className="flex items-start gap-3">
            <ServerSetupStatusIcon
              row={{
                // Set up and not tried yet is worth a look; not set up is a choice.
                tier:
                  status?.state === ServerSendingState.Untested
                    ? ServerSetupCheckTier.Recommended
                    : ServerSetupCheckTier.Optional,
                isFinished: lines.isFinished,
                isFailing: lines.isFailing,
              }}
              dataTestId={`${testId}-icon`}
            />
            <div className="min-w-0" data-testid={`${testId}-status`}>
              <p className="text-sm text-gray-700 text-pretty">
                {translator.translateTemplate(
                  lines.status.template,
                  lines.status.values,
                )}
              </p>
              {lines.checked.map(
                (
                  sentence: {
                    template: string;
                    values: Record<string, string>;
                  },
                  index: number,
                ): ReactElement => {
                  return (
                    <p
                      key={index}
                      className="mt-1 break-words text-xs text-gray-500"
                    >
                      {translator.translateTemplate(
                        sentence.template,
                        sentence.values,
                      )}
                    </p>
                  );
                },
              )}
            </div>
          </div>
        ) : (
          <></>
        )}
      </Card>
    </div>
  );
};

export default ServerMessagingChannelStatusCard;
