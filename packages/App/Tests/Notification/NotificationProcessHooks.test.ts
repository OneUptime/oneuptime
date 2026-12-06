import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import NotificationProcessHooks from "../../FeatureSet/Notification/ProcessHooks";
import MailService from "../../FeatureSet/Notification/Services/MailService";
import { CarriedLogo } from "Common/Server/Utils/Mail/EmailCarriedLogos";
import StatusPageCarriedLogo from "Common/Server/Utils/StatusPage/StatusPageCarriedLogo";
import HelpAndSupportServerSettings from "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import ServerEmailLogRecorder from "Common/Server/Utils/ServerSending/ServerEmailLogRecorder";
import ServerEmailLogWriter from "Common/Server/Utils/ServerSending/ServerEmailLogWriter";
import ProjectSendingOutcomes, {
  ProjectSenderType,
  ProjectSendingRecord,
} from "Common/Server/Utils/ProjectSending/ProjectSendingOutcomes";
import ProjectSendingStatus from "Common/Server/Utils/ProjectSending/ProjectSendingStatus";
import ObjectID from "Common/Types/ObjectID";
import { ProjectSendingPart } from "Common/Types/ProjectSending/ProjectSendingHealth";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import WorkspaceAppHealthStatus from "Common/Server/Utils/Workspace/WorkspaceAppHealthStatus";
import WorkspaceAppOutcomes, {
  WorkspaceAppOutcome,
} from "Common/Server/Utils/Workspace/WorkspaceAppOutcomes";

/*
 * WHAT THE NOTIFICATION SERVICE INSTALLS IN ITS PROCESS BESIDES ITS ROUTES
 * (Notification/ProcessHooks, #12135).
 *
 * Its feature set's init starts them, and so does a worker, which runs the
 * background jobs without that feature set (APP_ROLE=worker): its jobs send
 * push notifications in its own process (PushNotificationService), and how
 * they went reaches ServerSendingStatus - which the Admin Dashboard and the
 * sign-in pages read - only through the recorder a hook registers. Without
 * the hooks, a worker's pushes would be sent and never written down.
 */

// MailService's readers, which it keeps to itself.
type MailServiceReaders = {
  statusPageLogoReader:
    | ((address: string) => Promise<CarriedLogo | null>)
    | null;
  serverSupportEmailReader: (() => Promise<string | null>) | null;
};

function mailServiceReaders(): MailServiceReaders {
  return MailService as unknown as MailServiceReaders;
}

function forgetEveryHook(): void {
  MailService.carryStatusPageLogosWith(null);
  MailService.nameServerSupportAddressWith(null);
  ServerSendingOutcomes.register(null);
  ProjectSendingOutcomes.register(null);
  ServerEmailLogRecorder.register(null);
  WorkspaceAppOutcomes.register(null);
}

beforeEach(() => {
  forgetEveryHook();
});

afterEach(() => {
  forgetEveryHook();
  jest.restoreAllMocks();
});

describe("NotificationProcessHooks.start", () => {
  test("before it, a process records nothing of how its sends went", () => {
    expect(ServerSendingOutcomes.isRegistered()).toBe(false);
    expect(ProjectSendingOutcomes.isRegistered()).toBe(false);
    expect(ServerEmailLogRecorder.isRegistered()).toBe(false);
    expect(WorkspaceAppOutcomes.isRegistered()).toBe(false);
    expect(mailServiceReaders().statusPageLogoReader).toBeNull();
    expect(mailServiceReaders().serverSupportEmailReader).toBeNull();
  });

  test("a push sent in the process, as a worker's job sends it, reaches ServerSendingStatus", async () => {
    const recordOutcome: jest.SpiedFunction<
      typeof ServerSendingStatus.recordOutcome
    > = jest
      .spyOn(ServerSendingStatus, "recordOutcome")
      .mockResolvedValue(undefined);

    NotificationProcessHooks.start();

    expect(ServerSendingOutcomes.isRegistered()).toBe(true);

    // What PushNotificationService says after a push went out, and after one failed.
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push);
    await ServerSendingOutcomes.recordFailed(
      ServerSendingChannel.Push,
      "The push relay cannot be reached.",
    );

    expect(
      recordOutcome.mock.calls.map(
        (call: [ServerSendingOutcome]): ServerSendingOutcome => {
          return call[0];
        },
      ),
    ).toEqual([
      { channel: ServerSendingChannel.Push, succeeded: true },
      {
        channel: ServerSendingChannel.Push,
        succeeded: false,
        reason: "The push relay cannot be reached.",
      },
    ]);
  });

  test("an outcome it cannot write down never fails the send", async () => {
    jest
      .spyOn(ServerSendingStatus, "recordOutcome")
      .mockRejectedValue(new Error("Postgres is away"));

    NotificationProcessHooks.start();

    await expect(
      ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push),
    ).resolves.toBeUndefined();
  });

  /*
   * #12937: an email or SMS a worker's job sends through a project's own
   * mail server or Twilio config is written on that config.
   */
  test("a send through a project's own mail server, in the process, reaches ProjectSendingStatus", async () => {
    const recordOutcome: jest.SpiedFunction<
      typeof ProjectSendingStatus.recordOutcome
    > = jest
      .spyOn(ProjectSendingStatus, "recordOutcome")
      .mockResolvedValue(undefined);

    NotificationProcessHooks.start();

    expect(ProjectSendingOutcomes.isRegistered()).toBe(true);

    const projectId: ObjectID = ObjectID.generate();
    const smtpConfigId: ObjectID = ObjectID.generate();

    await ProjectSendingOutcomes.recordEmailSucceeded({
      projectId: projectId,
      smtpConfigId: smtpConfigId,
    });

    expect(
      recordOutcome.mock.calls.map(
        (call: [ProjectSendingRecord]): ProjectSendingRecord => {
          return call[0];
        },
      ),
    ).toEqual([
      {
        projectId: projectId,
        senderType: ProjectSenderType.SmtpConfig,
        senderId: smtpConfigId,
        outcome: { kind: ProjectSendingPart.Email, succeeded: true },
      },
    ]);
  });

  test("a project's send it cannot write down never fails the send", async () => {
    jest
      .spyOn(ProjectSendingStatus, "recordOutcome")
      .mockRejectedValue(new Error("Postgres is away"));

    NotificationProcessHooks.start();

    await expect(
      ProjectSendingOutcomes.recordEmailSucceeded({
        projectId: ObjectID.generate(),
        smtpConfigId: ObjectID.generate(),
      }),
    ).resolves.toBeUndefined();
  });

  /*
   * #12944: Slack's requests and the Teams bot's sign-ins, in the process
   * that takes or makes them, reach WorkspaceAppHealthStatus, which OneUptime
   * Health reads for the apps the server runs with.
   */
  test("a Slack request and a Teams sign-in, in the process, reach WorkspaceAppHealthStatus", async () => {
    const recordOutcome: jest.SpiedFunction<
      typeof WorkspaceAppHealthStatus.recordOutcome
    > = jest
      .spyOn(WorkspaceAppHealthStatus, "recordOutcome")
      .mockResolvedValue(undefined);

    NotificationProcessHooks.start();

    expect(WorkspaceAppOutcomes.isRegistered()).toBe(true);

    await WorkspaceAppOutcomes.slackRequest(false);
    await WorkspaceAppOutcomes.microsoftTeamsSignedIn();

    expect(
      recordOutcome.mock.calls.map(
        (
          call: Parameters<typeof WorkspaceAppHealthStatus.recordOutcome>,
        ): WorkspaceAppOutcome => {
          return call[0];
        },
      ),
    ).toEqual([
      { kind: "slack-request", isAccepted: false },
      { kind: "microsoft-teams-sign-in", isSignedIn: true },
    ]);
  });

  test("an app's outcome it cannot write down never fails the request", async () => {
    jest
      .spyOn(WorkspaceAppHealthStatus, "recordOutcome")
      .mockRejectedValue(new Error("Postgres is away"));

    NotificationProcessHooks.start();

    await expect(
      WorkspaceAppOutcomes.slackRequest(true),
    ).resolves.toBeUndefined();
  });

  test("the server's own email log keeps its emails' rows", () => {
    const write: jest.SpiedFunction<typeof ServerEmailLogWriter.write> = jest
      .spyOn(ServerEmailLogWriter, "write")
      .mockResolvedValue(undefined);

    NotificationProcessHooks.start();

    expect(ServerEmailLogRecorder.isRegistered()).toBe(true);
    expect(
      (ServerEmailLogRecorder as unknown as { writer: unknown }).writer,
    ).toBe(write);
  });

  test("MailService reads a status page's logo from the database, by its address", async () => {
    const logo: CarriedLogo = {} as CarriedLogo;
    const readAddress: jest.SpiedFunction<
      typeof StatusPageCarriedLogo.readAddress
    > = jest
      .spyOn(StatusPageCarriedLogo, "readAddress")
      .mockResolvedValue(logo);

    NotificationProcessHooks.start();

    const reader: MailServiceReaders["statusPageLogoReader"] =
      mailServiceReaders().statusPageLogoReader;

    expect(reader).not.toBeNull();
    await expect(reader!("https://status.example.com/logo")).resolves.toBe(
      logo,
    );
    expect(readAddress).toHaveBeenCalledWith("https://status.example.com/logo");
  });

  test("MailService names the server's own support address", async () => {
    jest
      .spyOn(HelpAndSupportServerSettings, "getOwnSupportEmail")
      .mockResolvedValue("help@example.com");

    NotificationProcessHooks.start();

    const reader: MailServiceReaders["serverSupportEmailReader"] =
      mailServiceReaders().serverSupportEmailReader;

    expect(reader).not.toBeNull();
    await expect(reader!()).resolves.toBe("help@example.com");
  });

  test("started twice, as a process with both the feature set and the worker could, it changes nothing", async () => {
    const recordOutcome: jest.SpiedFunction<
      typeof ServerSendingStatus.recordOutcome
    > = jest
      .spyOn(ServerSendingStatus, "recordOutcome")
      .mockResolvedValue(undefined);

    NotificationProcessHooks.start();
    NotificationProcessHooks.start();

    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push);

    // One recorder, so one row for one push.
    expect(recordOutcome).toHaveBeenCalledTimes(1);
  });
});
