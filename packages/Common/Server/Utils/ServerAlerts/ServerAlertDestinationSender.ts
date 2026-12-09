import ServerAlertDestinationPost, {
  ServerAlertDestinationPostResult,
} from "./ServerAlertDestinationPost";
import {
  getServerAlertOneUptimeTarget,
  ServerAlertOneUptimeTarget,
  ServerAlertOpened,
  ServerAlertResolved,
} from "./ServerAlertOneUptimeProject";
import logger from "../Logger";
import { NotificationProviderConfig } from "../Telemetry/NotificationDeliveryMetrics";
import MicrosoftTeamsUtil from "../Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackUtil from "../Workspace/Slack/Slack";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { InstallationHealthLevel } from "../../../Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "../../../Types/JSON";
import ServerAlertDestinationEvents, {
  ServerAlertDestinationEvent,
  ServerAlertDestinationEventType,
  ServerAlertDestinationLinks,
} from "../../../Types/ServerSending/ServerAlertDestinationEvents";
import ServerAlertDestinationsUtil, {
  OPSGENIE_ALERTS_URLS,
  PAGERDUTY_EVENTS_URLS,
  ServerAlertDestination,
  ServerAlertDestinationKind,
  ServerAlertDestinationOpen,
  ServerAlertDestinationRegion,
  ServerAlertDestinationTestResult,
} from "../../../Types/ServerSending/ServerAlertDestinations";

/*
 * SENDING ONE MESSAGE TO ONE ALERT DESTINATION (#12789).
 *
 * The server-alerts job decides what to tell (ServerAlerts, FindingAlerts)
 * and hands each destination the message's events
 * (ServerAlertDestinationEvents): a webhook is posted each, signed; Slack
 * and Teams the message, as their other messages are sent; PagerDuty and
 * Opsgenie an incident a thing, resolved when it clears; a OneUptime
 * project an alert a thing, resolved when it clears.
 *
 * What a destination has open is kept by the job (`open`, by the event's
 * key), so a clear resolves what was opened, and a resolve the destination
 * did not take is tried again on the job's next look (resolvePending).
 * Nothing is thrown: what was not taken says why.
 */

export interface ServerAlertDestinationDelivery {
  destination: ServerAlertDestination;
  events: Array<ServerAlertDestinationEvent>;
  // The message's title, as the push and the email say it: Slack's and Teams' first line.
  title: string;
  links: ServerAlertDestinationLinks;
  // What it has open, by key: read, and answered changed.
  open: Record<string, ServerAlertDestinationOpen>;
  now: Date;
}

export interface ServerAlertDestinationOutcome {
  // Every event was taken.
  took: boolean;
  said: string | null;
  open: Record<string, ServerAlertDestinationOpen>;
}

interface Taken {
  took: boolean;
  said: string | null;
}

const toTaken: (
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
) => Taken = (
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
): Taken => {
  if (response instanceof HTTPErrorResponse) {
    return {
      took: false,
      said: response.message || `The receiver answered ${response.statusCode}.`,
    };
  }

  return { took: true, said: null };
};

const getErrorMessage: (error: unknown) => string = (
  error: unknown,
): string => {
  return error instanceof Error && error.message
    ? error.message
    : String(error);
};

export default class ServerAlertDestinationSender {
  public static async send(
    delivery: ServerAlertDestinationDelivery,
  ): Promise<ServerAlertDestinationOutcome> {
    const open: Record<string, ServerAlertDestinationOpen> = {
      ...delivery.open,
    };

    try {
      switch (delivery.destination.kind) {
        case ServerAlertDestinationKind.Slack:
        case ServerAlertDestinationKind.MicrosoftTeams: {
          const taken: Taken = await ServerAlertDestinationSender.sendChat({
            destination: delivery.destination,
            markdown: ServerAlertDestinationEvents.toChatMarkdown({
              title: delivery.title,
              events: delivery.events,
              healthUrl: delivery.links.healthUrl,
            }),
          });

          return { ...taken, open: open };
        }
        default: {
          let took: boolean = true;
          let said: string | null = null;

          for (const event of delivery.events) {
            const taken: Taken = await ServerAlertDestinationSender.sendEvent({
              destination: delivery.destination,
              event: event,
              open: open,
              now: delivery.now,
            });

            if (!taken.took) {
              took = false;
              said = said || taken.said;
            }
          }

          return { took: took, said: said, open: open };
        }
      }
    } catch (error) {
      logger.warn(
        `Could not send to the alert destination ${delivery.destination.id}.`,
      );
      logger.warn(error);

      return { took: false, said: getErrorMessage(error), open: open };
    }
  }

  /*
   * Tries again each resolve a destination has not taken yet: what cleared
   * while PagerDuty, Opsgenie or the OneUptime did not answer.
   */
  public static async resolvePending(data: {
    destination: ServerAlertDestination;
    open: Record<string, ServerAlertDestinationOpen>;
    server: string;
    links: ServerAlertDestinationLinks;
    now: Date;
  }): Promise<Record<string, ServerAlertDestinationOpen>> {
    const open: Record<string, ServerAlertDestinationOpen> = { ...data.open };

    for (const key of Object.keys(open)) {
      if (!open[key]?.isResolvePending) {
        continue;
      }

      try {
        await ServerAlertDestinationSender.sendEvent({
          destination: data.destination,
          event: {
            event: ServerAlertDestinationEventType.Cleared,
            findingKey: key,
            level: InstallationHealthLevel.Fix,
            title: key,
            words: "",
            fix: "",
            adminUrl: data.links.healthUrl,
            guideUrl: null,
            server: data.server,
            at: data.now.toISOString(),
            openedAt: open[key]!.openedAt,
          },
          open: open,
          now: data.now,
        });
      } catch (error) {
        logger.warn(
          `Could not resolve again what the alert destination ${data.destination.id} has open.`,
        );
        logger.warn(error);
      }
    }

    return open;
  }

  /*
   * Send Test: a test event, and, where it opens something, its resolve at
   * once. The answer says whether it was taken, and what was said when not.
   */
  public static async sendTest(data: {
    destination: ServerAlertDestination;
    server: string;
    links: ServerAlertDestinationLinks;
    now: Date;
  }): Promise<ServerAlertDestinationTestResult> {
    const event: ServerAlertDestinationEvent =
      ServerAlertDestinationEvents.getTestEvent({
        server: data.server,
        links: data.links,
        now: data.now,
      });

    const outcome: ServerAlertDestinationOutcome =
      await ServerAlertDestinationSender.send({
        destination: data.destination,
        events: [event],
        title: event.title,
        links: data.links,
        open: {},
        now: data.now,
      });

    if (
      outcome.took &&
      ServerAlertDestinationsUtil.opensIncidents(data.destination)
    ) {
      const resolved: Taken = await ServerAlertDestinationSender.sendEvent({
        destination: data.destination,
        event: { ...event, event: ServerAlertDestinationEventType.Cleared },
        open: { ...outcome.open },
        now: data.now,
      }).catch((error: unknown): Taken => {
        return { took: false, said: getErrorMessage(error) };
      });

      if (!resolved.took) {
        return {
          took: true,
          said: `The test was opened, but could not be resolved: ${resolved.said || "no reason was given."}`,
        };
      }
    }

    return { took: outcome.took, said: outcome.took ? null : outcome.said };
  }

  private static async sendChat(data: {
    destination: ServerAlertDestination;
    markdown: string;
  }): Promise<Taken> {
    const url: URL = URL.fromString(data.destination.url || "");

    if (data.destination.kind === ServerAlertDestinationKind.Slack) {
      return toTaken(
        await SlackUtil.sendMessageToChannelViaIncomingWebhook({
          url: url,
          text: SlackUtil.convertMarkdownToSlackRichText(data.markdown),
          // The installation's own webhook, as its operator's notices are.
          providerConfig: NotificationProviderConfig.Global,
        }),
      );
    }

    return toTaken(
      await MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook({
        url: url,
        text: data.markdown,
        providerConfig: NotificationProviderConfig.Global,
      }),
    );
  }

  /*
   * One event to a destination that is sent each: a webhook's post, a
   * PagerDuty or Opsgenie incident, a OneUptime alert. `open` is changed
   * in place.
   */
  private static async sendEvent(data: {
    destination: ServerAlertDestination;
    event: ServerAlertDestinationEvent;
    open: Record<string, ServerAlertDestinationOpen>;
    now: Date;
  }): Promise<Taken> {
    const destination: ServerAlertDestination = data.destination;
    const event: ServerAlertDestinationEvent = data.event;
    const isOpening: boolean = ServerAlertDestinationEvents.isOpening(event);
    const key: string = event.findingKey;

    switch (destination.kind) {
      case ServerAlertDestinationKind.Webhook: {
        const posted: ServerAlertDestinationPostResult =
          await ServerAlertDestinationPost.send({
            url: destination.url || "",
            body: ServerAlertDestinationEvents.toWebhookPayload(event),
            secret: destination.secret,
            eventType: ServerAlertDestinationEvents.getWebhookEventType(event),
          });

        return { took: posted.took, said: posted.said };
      }
      case ServerAlertDestinationKind.PagerDuty: {
        const posted: ServerAlertDestinationPostResult =
          await ServerAlertDestinationPost.send({
            url: PAGERDUTY_EVENTS_URLS[
              destination.region || ServerAlertDestinationRegion.US
            ],
            body: ServerAlertDestinationEvents.toPagerDuty({
              event: event,
              routingKey: destination.key || "",
              resolve: !isOpening,
            }),
          });

        ServerAlertDestinationSender.keepOpen({
          open: data.open,
          key: key,
          isOpening: isOpening,
          took: posted.took,
          now: data.now,
        });

        return { took: posted.took, said: posted.said };
      }
      case ServerAlertDestinationKind.Opsgenie: {
        const alertsUrl: string =
          OPSGENIE_ALERTS_URLS[
            destination.region || ServerAlertDestinationRegion.US
          ];
        const posted: ServerAlertDestinationPostResult =
          await ServerAlertDestinationPost.send({
            url: isOpening
              ? alertsUrl
              : `${alertsUrl}/${encodeURIComponent(
                  ServerAlertDestinationEvents.getOpsgenieAlias(event),
                )}/close?identifierType=alias`,
            body: isOpening
              ? ServerAlertDestinationEvents.toOpsgenieCreate(event)
              : ServerAlertDestinationEvents.toOpsgenieClose(event),
            headers: { Authorization: `GenieKey ${destination.key || ""}` },
          });

        ServerAlertDestinationSender.keepOpen({
          open: data.open,
          key: key,
          isOpening: isOpening,
          took: posted.took,
          now: data.now,
        });

        return { took: posted.took, said: posted.said };
      }
      case ServerAlertDestinationKind.RemoteOneUptime:
      case ServerAlertDestinationKind.ProjectOnThisServer: {
        const target: ServerAlertOneUptimeTarget | null =
          getServerAlertOneUptimeTarget(destination);

        if (!target) {
          return { took: false, said: null };
        }

        const opened: ServerAlertDestinationOpen | undefined = data.open[key];

        if (isOpening) {
          /*
           * Open already: a reminder, or an event told twice, opens no
           * second alert. One whose resolve was not taken yet stays open:
           * the thing opened again before it went through.
           */
          if (opened?.alertId) {
            data.open[key] = {
              openedAt: opened.openedAt,
              alertId: opened.alertId,
            };
            return { took: true, said: null };
          }

          const result: ServerAlertOpened = await target.open(event);

          if (result.alertId) {
            data.open[key] = {
              openedAt: data.now.toISOString(),
              alertId: result.alertId,
            };
          }

          return { took: Boolean(result.alertId), said: result.said };
        }

        // Nothing was opened here: nothing to resolve.
        if (!opened?.alertId) {
          delete data.open[key];
          return { took: true, said: null };
        }

        const resolved: ServerAlertResolved = await target.resolve(
          opened.alertId,
        );

        if (resolved.took) {
          delete data.open[key];
        } else {
          data.open[key] = { ...opened, isResolvePending: true };
        }

        return { took: resolved.took, said: resolved.said };
      }
      default:
        return { took: false, said: null };
    }
  }

  // What PagerDuty or Opsgenie has open: opened, resolved, or its resolve to try again.
  private static keepOpen(data: {
    open: Record<string, ServerAlertDestinationOpen>;
    key: string;
    isOpening: boolean;
    took: boolean;
    now: Date;
  }): void {
    const opened: ServerAlertDestinationOpen | undefined = data.open[data.key];

    if (data.isOpening) {
      /*
       * Opened, or opened again before a resolve not taken went through:
       * the same key triggers the same incident, which stays open.
       */
      if (data.took) {
        data.open[data.key] = {
          openedAt: opened?.openedAt || data.now.toISOString(),
        };
      }

      return;
    }

    if (data.took) {
      delete data.open[data.key];
    } else if (opened) {
      data.open[data.key] = { ...opened, isResolvePending: true };
    }
  }
}
