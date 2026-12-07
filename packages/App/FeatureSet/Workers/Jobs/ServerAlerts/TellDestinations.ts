import {
  ServerAlertDestinationDelivery,
  ServerAlertDestinationOutcome,
} from "Common/Server/Utils/ServerAlerts/ServerAlertDestinationSender";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import { FindingAlertMessage } from "Common/Types/ServerSending/FindingAlerts";
import ServerAlertDestinationEvents, {
  ServerAlertDestinationEvent,
  ServerAlertDestinationLinks,
} from "Common/Types/ServerSending/ServerAlertDestinationEvents";
import ServerAlertDestinationsUtil, {
  ServerAlertDestination,
  ServerAlertDestinationOpen,
  ServerAlertDestinationState,
} from "Common/Types/ServerSending/ServerAlertDestinations";
import {
  ServerAlertMessage,
  ServerAlertSubject,
} from "Common/Types/ServerSending/ServerAlerts";

/*
 * THE ALERT DESTINATIONS, AS ONE CHANNEL OF THE SERVER-ALERTS JOB (#12789).
 *
 * The job decides what to tell once - a subject's message, or a message of
 * the findings OneUptime Health opened, keeps open or cleared - and sends
 * it through each channel master admins chose; ServerAlertChannel.
 * Destinations is one of them. Through it the message goes to every alert
 * destination that may carry it (ServerAlertDestinationsUtil.canCarry):
 * never a project on this server about what stops it paging. The channel
 * took the message when one destination did; each that did not is logged
 * with why, and a resolve it did not take is tried again on the next look.
 *
 * What each destination has open is kept with what the job tells, under
 * serverAlertState's SERVER_ALERT_DESTINATIONS_STATE_KEY.
 */

export type SendToDestination = (
  delivery: ServerAlertDestinationDelivery,
) => Promise<ServerAlertDestinationOutcome>;

export type ResolvePendingAtDestination = (data: {
  destination: ServerAlertDestination;
  open: Record<string, ServerAlertDestinationOpen>;
  server: string;
  links: ServerAlertDestinationLinks;
  now: Date;
}) => Promise<Record<string, ServerAlertDestinationOpen>>;

/*
 * The state as text, its keys in order: PostgreSQL keeps a JSON column's
 * keys in an order of its own, so what was read is compared by its
 * content, never by how it was written.
 */
const toCanonicalText: (value: unknown) => string = (
  value: unknown,
): string => {
  const sorted: (one: unknown) => unknown = (one: unknown): unknown => {
    if (Array.isArray(one)) {
      return one.map(sorted);
    }

    if (one && typeof one === "object") {
      const object: Record<string, unknown> = one as Record<string, unknown>;

      return Object.keys(object)
        .sort()
        .reduce(
          (
            result: Record<string, unknown>,
            key: string,
          ): Record<string, unknown> => {
            if (object[key] !== undefined) {
              result[key] = sorted(object[key]);
            }

            return result;
          },
          {},
        );
    }

    return one;
  };

  return JSON.stringify(sorted(value ?? {}));
};

export default class TellDestinations {
  private readonly destinations: Array<ServerAlertDestination>;
  private readonly send: SendToDestination;
  private readonly resolvePendingAt: ResolvePendingAtDestination;
  private readonly server: string;
  private readonly links: ServerAlertDestinationLinks;
  private readonly now: Date;
  private readonly stored: string;
  private state: ServerAlertDestinationState;

  public constructor(data: {
    destinations: Array<ServerAlertDestination>;
    // What serverAlertState keeps under SERVER_ALERT_DESTINATIONS_STATE_KEY.
    storedState: unknown;
    send: SendToDestination;
    resolvePending: ResolvePendingAtDestination;
    server: string;
    links: ServerAlertDestinationLinks;
    now: Date;
  }) {
    this.destinations = data.destinations;
    this.send = data.send;
    this.resolvePendingAt = data.resolvePending;
    this.server = data.server;
    this.links = data.links;
    this.now = data.now;
    this.state = ServerAlertDestinationsUtil.readState({
      value: data.storedState,
      destinations: data.destinations,
    });
    this.stored = toCanonicalText(data.storedState);
  }

  // Whether what the destinations have open changed: the job writes it then.
  public get hasStateChanged(): boolean {
    return toCanonicalText(this.state) !== this.stored;
  }

  // Whether any destination has anything open.
  public hasOpen(): boolean {
    return Object.keys(this.state).length > 0;
  }

  public toJSON(): JSONObject {
    return JSON.parse(JSON.stringify(this.state)) as JSONObject;
  }

  // Each resolve a destination did not take, tried again.
  public async resolvePending(): Promise<void> {
    for (const destination of this.destinations) {
      const open: Record<string, ServerAlertDestinationOpen> | undefined =
        this.state[destination.id];

      if (
        !open ||
        !Object.values(open).some(
          (one: ServerAlertDestinationOpen): boolean => {
            return one.isResolvePending === true;
          },
        )
      ) {
        continue;
      }

      try {
        this.keep(
          destination,
          await this.resolvePendingAt({
            destination: destination,
            open: open,
            server: this.server,
            links: this.links,
            now: this.now,
          }),
        );
      } catch (err) {
        logger.warn(
          `Could not resolve again what the alert destination ${destination.name} has open.`,
        );
        logger.warn(err);
      }
    }
  }

  // A subject's message: one event.
  public async tellSubject(data: {
    message: ServerAlertMessage;
    text: { title: string; body: string };
  }): Promise<boolean> {
    return await this.tell({
      subject: data.message.subject,
      title: data.text.title,
      events: [
        ServerAlertDestinationEvents.fromSubjectMessage({
          message: data.message,
          text: data.text,
          server: this.server,
          links: this.links,
          now: this.now,
        }),
      ],
    });
  }

  // A message of the findings: an event a finding.
  public async tellFindings(data: {
    message: FindingAlertMessage;
    text: { title: string; body: string };
  }): Promise<boolean> {
    return await this.tell({
      subject: ServerAlertSubject.HealthFindings,
      title: data.text.title,
      events: ServerAlertDestinationEvents.fromFindingMessage({
        message: data.message,
        server: this.server,
        links: this.links,
        now: this.now,
      }),
    });
  }

  private async tell(data: {
    subject: ServerAlertSubject;
    title: string;
    events: Array<ServerAlertDestinationEvent>;
  }): Promise<boolean> {
    let took: boolean = false;

    for (const destination of this.destinations) {
      if (!ServerAlertDestinationsUtil.canCarry(destination, data.subject)) {
        continue;
      }

      try {
        const outcome: ServerAlertDestinationOutcome = await this.send({
          destination: destination,
          events: data.events,
          title: data.title,
          links: this.links,
          open: this.state[destination.id] || {},
          now: this.now,
        });

        this.keep(destination, outcome.open);

        if (outcome.took) {
          took = true;
        } else {
          logger.warn(
            `The alert destination ${destination.name} did not take a message about ${data.subject}: ${outcome.said || "no reason was given."}`,
          );
        }
      } catch (err) {
        logger.warn(
          `Could not send the alert destination ${destination.name} a message about ${data.subject}.`,
        );
        logger.warn(err);
      }
    }

    return took;
  }

  private keep(
    destination: ServerAlertDestination,
    open: Record<string, ServerAlertDestinationOpen>,
  ): void {
    const state: ServerAlertDestinationState = { ...this.state };

    if (Object.keys(open).length > 0) {
      state[destination.id] = open;
    } else {
      delete state[destination.id];
    }

    this.state = state;
  }
}
