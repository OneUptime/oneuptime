import {
  ServerSendingFailureScope,
  ServerSendingHealthChannel,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { ServerDeliveryFailureKind } from "../../../Types/ServerSending/ServerDeliveryHealth";

/*
 * HOW THE SERVER'S OWN SENDS WENT, AS THE SENDERS TELL IT.
 *
 * The email, SMS and call senders (App/FeatureSet/Notification) tell this
 * how each message sent through the server's own settings went - never one
 * sent through a project's own mail server or Twilio account, whose failures
 * are the project's to fix, and never one refused before it reached the
 * mail service, the gateway or Twilio for a reason of the project's (a low
 * balance, SMS switched off for the project).
 *
 * The Notification service registers what writes it down when it starts
 * (ServerSendingStatus.recordOutcome), as it registers the readers of the
 * logos its emails carry. Until then, and in a test that sends without it,
 * nothing is written: this file imports nothing that reaches the database,
 * so a sender can tell it everything without a test standing in for it.
 */

/*
 * What was said of one of the server's messages after the provider took it
 * (#12936): an SMS's or a call's final status, a WhatsApp status, an Expo
 * receipt (ServerDeliveryHealth). Delivered when the outcome `succeeded`;
 * else whose the failure is.
 */
export interface ServerSendingDeliveryReport {
  // Whose a failure is: one recipient's, the account's, the sender's, or unclear.
  kind?: ServerDeliveryFailureKind | undefined;
  // The way it went: the number it was sent from, the kind of phone.
  path?: string | undefined;
  /*
   * Where it was going: the calling code of the number it was sent to
   * (#13031) - for one not delivered, only when the carriers there refused
   * it (TwilioSendFailure.isBoundToDestination).
   */
  destination?: string | undefined;
}

export interface ServerSendingOutcome {
  channel: ServerSendingHealthChannel;
  succeeded: boolean;
  // Why it failed, in the sender's words. Ignored for a send that went out.
  reason?: string | undefined;
  /*
   * Whose problem a failure is (#9217): left out, the server's, as every
   * failure of SMS and calls is. One recipient's is kept with that
   * recipient, and never says the server's sends fail.
   */
  scope?: ServerSendingFailureScope | undefined;
  /*
   * Who it was sent to: the recipient a refusal is kept with, and the one a
   * send that went out takes off the refusals.
   */
  recipient?: string | undefined;
  /*
   * Said after the provider took the message, not of the send (#12936):
   * kept apart from how sends go, and only a message delivered ends it.
   * Left out for how a send went.
   */
  delivery?: ServerSendingDeliveryReport | undefined;
}

export type ServerSendingOutcomeRecorder = (
  outcome: ServerSendingOutcome,
) => Promise<void>;

export default class ServerSendingOutcomes {
  private static recorder: ServerSendingOutcomeRecorder | null = null;

  public static register(recorder: ServerSendingOutcomeRecorder | null): void {
    ServerSendingOutcomes.recorder = recorder;
  }

  public static isRegistered(): boolean {
    return ServerSendingOutcomes.recorder !== null;
  }

  /*
   * Writes down how a send went. Never throws, and never holds the send up
   * for long: a write that fails is only a thing the server did not
   * remember, never a message that was not sent.
   */
  public static async record(outcome: ServerSendingOutcome): Promise<void> {
    const recorder: ServerSendingOutcomeRecorder | null =
      ServerSendingOutcomes.recorder;

    if (!recorder) {
      return;
    }

    try {
      await recorder(outcome);
    } catch {
      // Nothing remembered this time; the next send tells it again.
    }
  }

  public static async recordSucceeded(
    channel: ServerSendingHealthChannel,
    recipient?: string | undefined,
  ): Promise<void> {
    const outcome: ServerSendingOutcome = { channel: channel, succeeded: true };

    if (recipient) {
      outcome.recipient = recipient;
    }

    await ServerSendingOutcomes.record(outcome);
  }

  public static async recordFailed(
    channel: ServerSendingHealthChannel,
    reason: string | undefined,
    whose?: {
      scope: ServerSendingFailureScope;
      recipient?: string | undefined;
    },
  ): Promise<void> {
    const outcome: ServerSendingOutcome = {
      channel: channel,
      succeeded: false,
      reason: reason,
    };

    if (whose) {
      outcome.scope = whose.scope;

      if (whose.recipient) {
        outcome.recipient = whose.recipient;
      }
    }

    await ServerSendingOutcomes.record(outcome);
  }

  /*
   * One of the server's messages was delivered, as the provider said after
   * it took it (#12936): on its way - the number it went out from, the kind
   * of phone - where to (#13031), and to whom.
   */
  public static async recordDelivered(
    channel: ServerSendingHealthChannel,
    data: {
      path?: string | undefined;
      destination?: string | undefined;
      recipient?: string | undefined;
    } = {},
  ): Promise<void> {
    const outcome: ServerSendingOutcome = {
      channel: channel,
      succeeded: true,
      delivery: ServerSendingOutcomes.getDelivery(data),
    };

    if (data.recipient) {
      outcome.recipient = data.recipient;
    }

    await ServerSendingOutcomes.record(outcome);
  }

  /*
   * One of the server's messages was not delivered, as the provider said
   * after it took it (#12936): why, whose it is, on its way, where to when
   * the carriers there refused it (#13031), and to whom - the recipient a
   * recipient's failure is kept with, and the one the others are counted by.
   */
  public static async recordNotDelivered(
    channel: ServerSendingHealthChannel,
    reason: string,
    data: {
      kind: ServerDeliveryFailureKind;
      path?: string | undefined;
      destination?: string | undefined;
      recipient?: string | undefined;
    },
  ): Promise<void> {
    const outcome: ServerSendingOutcome = {
      channel: channel,
      succeeded: false,
      reason: reason,
      delivery: {
        kind: data.kind,
        ...ServerSendingOutcomes.getDelivery(data),
      },
    };

    if (data.recipient) {
      outcome.recipient = data.recipient;
    }

    await ServerSendingOutcomes.record(outcome);
  }

  // The way and where to of a report, each only when it says.
  private static getDelivery(data: {
    path?: string | undefined;
    destination?: string | undefined;
  }): ServerSendingDeliveryReport {
    const delivery: ServerSendingDeliveryReport = {};

    if (data.path) {
      delivery.path = data.path;
    }

    if (data.destination) {
      delivery.destination = data.destination;
    }

    return delivery;
  }
}
