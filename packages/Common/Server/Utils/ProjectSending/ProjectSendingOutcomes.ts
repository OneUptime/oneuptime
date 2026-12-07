import TwilioConfig from "../../../Types/CallAndSMS/TwilioConfig";
import ObjectID from "../../../Types/ObjectID";
import ProjectSendingHealthUtil, {
  ProjectSendingOutcome,
  ProjectSendingPart,
} from "../../../Types/ProjectSending/ProjectSendingHealth";
import ProjectTwilioFailureUtil, {
  ProjectTwilioFailure,
} from "../../../Types/ProjectSending/ProjectTwilioFailure";
import { ServerSendingFailureScope } from "../../../Types/ServerSending/ServerSendingStatus";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

/*
 * HOW THE SENDS THROUGH A PROJECT'S OWN SENDERS WENT, AS THE SENDERS TELL IT
 * (#12937).
 *
 * The SMS, call and email senders (App/FeatureSet/Notification) tell this
 * how each message sent through a project's own Twilio config or mail
 * server went - the other half of ServerSendingOutcomes, which hears of the
 * server's own settings only. A message refused before it reached Twilio or
 * the mail server, for a reason of the project's (a balance, a switch, a
 * config missing its numbers), tells nothing: the config was not tried.
 *
 * The Notification service registers what writes it down when it starts
 * (ProjectSendingStatus.recordOutcome), as it does ServerSendingOutcomes'.
 * Until then, and in a test that sends without it, nothing is written:
 * this file imports nothing that reaches the database.
 */

// Which of a project's senders a send went through.
export enum ProjectSenderType {
  TwilioConfig = "twilio-config",
  SmtpConfig = "smtp-config",
}

export interface ProjectSendingRecord {
  projectId: ObjectID;
  senderType: ProjectSenderType;
  // The config's id: a ProjectCallSMSConfig's or a ProjectSmtpConfig's.
  senderId: ObjectID;
  outcome: ProjectSendingOutcome;
}

export type ProjectSendingRecorder = (
  record: ProjectSendingRecord,
) => Promise<void>;

export default class ProjectSendingOutcomes {
  private static recorder: ProjectSendingRecorder | null = null;

  public static register(recorder: ProjectSendingRecorder | null): void {
    ProjectSendingOutcomes.recorder = recorder;
  }

  public static isRegistered(): boolean {
    return ProjectSendingOutcomes.recorder !== null;
  }

  /*
   * Writes down how a send went. Never throws: a write that fails is only
   * a thing the project's config did not remember, never a message that
   * was not sent.
   */
  public static async record(record: ProjectSendingRecord): Promise<void> {
    const recorder: ProjectSendingRecorder | null =
      ProjectSendingOutcomes.recorder;

    if (!recorder) {
      return;
    }

    try {
      await recorder(record);
    } catch {
      // Nothing remembered this time; the next send tells it again.
    }
  }

  /*
   * An SMS or a call that went out through a project's Twilio config.
   * Nothing for the server's own account (no config, or one that is not a
   * project's) or a send that belongs to no project.
   */
  public static async recordTwilioSucceeded(data: {
    projectId: ObjectID | undefined;
    config: TwilioConfig | undefined;
    kind: TwilioMessageKind;
  }): Promise<void> {
    if (!data.projectId || !data.config?.projectCallSmsConfigId) {
      return;
    }

    await ProjectSendingOutcomes.record({
      projectId: data.projectId,
      senderType: ProjectSenderType.TwilioConfig,
      senderId: data.config.projectCallSmsConfigId,
      outcome: {
        kind: ProjectSendingHealthUtil.getTwilioPart(data.kind),
        succeeded: true,
      },
    });
  }

  /*
   * An SMS or a call Twilio refused, or that never reached it, through a
   * project's Twilio config: whose problem it is, from what Twilio said
   * (ProjectTwilioFailure).
   */
  public static async recordTwilioFailed(data: {
    projectId: ObjectID | undefined;
    config: TwilioConfig | undefined;
    kind: TwilioMessageKind;
    error: unknown;
    // What the log row says of it: Twilio's words.
    reason: string | undefined;
  }): Promise<void> {
    if (!data.projectId || !data.config?.projectCallSmsConfigId) {
      return;
    }

    const failure: ProjectTwilioFailure = ProjectTwilioFailureUtil.classify(
      data.error,
    );

    await ProjectSendingOutcomes.record({
      projectId: data.projectId,
      senderType: ProjectSenderType.TwilioConfig,
      senderId: data.config.projectCallSmsConfigId,
      outcome: {
        kind: ProjectSendingHealthUtil.getTwilioPart(data.kind),
        succeeded: false,
        reason: data.reason,
        errorCode: failure.errorCode,
        scope: failure.scope,
        isAccountWide: failure.isAccountWide,
      },
    });
  }

  // An email that went out through a project's mail server.
  public static async recordEmailSucceeded(data: {
    projectId: ObjectID | undefined;
    smtpConfigId: ObjectID | undefined;
  }): Promise<void> {
    if (!data.projectId || !data.smtpConfigId) {
      return;
    }

    await ProjectSendingOutcomes.record({
      projectId: data.projectId,
      senderType: ProjectSenderType.SmtpConfig,
      senderId: data.smtpConfigId,
      outcome: {
        kind: ProjectSendingPart.Email,
        succeeded: true,
      },
    });
  }

  /*
   * An email a project's mail server refused, or that never reached it:
   * whose problem it is as the sender worked it out from what the mail
   * service said (Types/Email/EmailSendFailure).
   */
  public static async recordEmailFailed(data: {
    projectId: ObjectID | undefined;
    smtpConfigId: ObjectID | undefined;
    reason: string | undefined;
    scope: ServerSendingFailureScope;
  }): Promise<void> {
    if (!data.projectId || !data.smtpConfigId) {
      return;
    }

    await ProjectSendingOutcomes.record({
      projectId: data.projectId,
      senderType: ProjectSenderType.SmtpConfig,
      senderId: data.smtpConfigId,
      outcome: {
        kind: ProjectSendingPart.Email,
        succeeded: false,
        reason: data.reason,
        scope: data.scope,
      },
    });
  }
}
