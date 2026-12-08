import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import Alert from "../../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../../../Models/DatabaseModels/IncidentEpisode";
import WorkspaceProjectAuthToken from "../../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import AlertEpisodeService from "../../../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../../../Server/Services/AlertService";
import IncidentEpisodeService from "../../../../../Server/Services/IncidentEpisodeService";
import IncidentInternalNoteService from "../../../../../Server/Services/IncidentInternalNoteService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import WorkspaceProjectAuthTokenService from "../../../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../../../Server/Services/WorkspaceUserAuthTokenService";
import MatrixUtil from "../../../../../Server/Utils/Workspace/Matrix/Matrix";
import MatrixActions, {
  MatrixAppserviceEvent,
  MatrixTransactionOutcome,
} from "../../../../../Server/Utils/Workspace/Matrix/MatrixActions";
import MatrixConnection from "../../../../../Server/Utils/Workspace/Matrix/MatrixConnection";
import WorkspaceActionAuthorization from "../../../../../Server/Utils/Workspace/WorkspaceActionAuthorization";
import WorkspaceMemberActions from "../../../../../Server/Utils/Workspace/WorkspaceMemberActions";
import WorkspaceProductRefusal from "../../../../../Server/Utils/Workspace/WorkspaceProductRefusal";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../../Types/ObjectID";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";

describe("MatrixActions", () => {
  const spies: Array<SpyInstance<(...args: Array<any>) => any>> = [];

  const PROJECT_ID: ObjectID = new ObjectID(
    "00000000-0000-4000-8000-000000000101",
  );
  const USER_ID: ObjectID = new ObjectID(
    "00000000-0000-4000-8000-000000000202",
  );
  const INCIDENT_ID: ObjectID = new ObjectID(
    "00000000-0000-4000-8000-000000000303",
  );
  const ROOM_ID: string = "!inc42:matrix.internal.gov";
  const BOT_USER_ID: string = "@oneuptime-bot:matrix.internal.gov";
  const RESPONDER_ID: string = "@alice:matrix.internal.gov";
  const HS_TOKEN: string = "hs_secret_appservice_token_abcdef123456";

  const AUTH_TOKEN: string = MatrixConnection.toAuthToken({
    homeserverUrl: "https://matrix.internal.gov",
    accessToken: "syt_bot_secret_token_123456",
    botUserId: BOT_USER_ID,
    appserviceHsToken: HS_TOKEN,
  });

  afterEach(() => {
    for (const spy of spies) {
      spy.mockRestore();
    }
    spies.length = 0;
    MatrixActions.resetSeenTransactionsForTest();
  });

  test("parses !ack, !acknowledge, !resolve, !note, !help and emoji reactions", () => {
    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "!ack" },
      }),
    ).toEqual({ kind: "ack" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "  !acknowledge  " },
      }),
    ).toEqual({ kind: "ack" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "!resolve" },
      }),
    ).toEqual({ kind: "resolve" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: {
          msgtype: "m.text",
          body: "!note Rolling back deployment v42",
        },
      }),
    ).toEqual({ kind: "note", text: "Rolling back deployment v42" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "!help" },
      }),
    ).toEqual({ kind: "help" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.reaction",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { "m.relates_to": { key: "👀" } },
      }),
    ).toEqual({ kind: "ack" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.reaction",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { "m.relates_to": { key: "✅" } },
      }),
    ).toEqual({ kind: "resolve" });

    expect(
      MatrixActions.parseCommandFromEvent({
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "just chatting normally" },
      }),
    ).toBeNull();
  });

  test("verifies Appservice hs_token with constant-time equality", () => {
    expect(
      MatrixActions.verifyHsToken({
        providedToken: HS_TOKEN,
        expectedToken: HS_TOKEN,
      }).ok,
    ).toBe(true);

    const wrong: ReturnType<typeof MatrixActions.verifyHsToken> =
      MatrixActions.verifyHsToken({
        providedToken: "wrong_token",
        expectedToken: HS_TOKEN,
      });
    expect(wrong.ok).toBe(false);
    expect(wrong.statusCode).toBe(401);
    expect(wrong.errcode).toBe("M_UNKNOWN_TOKEN");

    const missing: ReturnType<typeof MatrixActions.verifyHsToken> =
      MatrixActions.verifyHsToken({
        providedToken: undefined,
        expectedToken: HS_TOKEN,
      });
    expect(missing.ok).toBe(false);
    expect(missing.statusCode).toBe(401);
    expect(missing.errcode).toBe("M_MISSING_TOKEN");

    const disabled: ReturnType<typeof MatrixActions.verifyHsToken> =
      MatrixActions.verifyHsToken({
        providedToken: HS_TOKEN,
        expectedToken: undefined,
      });
    expect(disabled.ok).toBe(false);
    expect(disabled.statusCode).toBe(403);
    expect(disabled.errcode).toBe("M_FORBIDDEN");
  });

  test("executes !ack, !note, and ✅ reaction as linked user, deduplicates txnId, and ignores bot self-events", async () => {
    const projectAuth: WorkspaceProjectAuthToken =
      new WorkspaceProjectAuthToken();
    projectAuth.authToken = AUTH_TOKEN;
    projectAuth.projectId = PROJECT_ID;
    projectAuth.workspaceType = WorkspaceType.Matrix;

    const incident: Incident = new Incident();
    incident._id = INCIDENT_ID.toString();
    incident.projectId = PROJECT_ID;

    spies.push(
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue(projectAuth),
    );
    spies.push(
      jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(incident),
    );
    spies.push(jest.spyOn(AlertService, "findOneBy").mockResolvedValue(null));
    spies.push(
      jest.spyOn(IncidentEpisodeService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(
      jest.spyOn(AlertEpisodeService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(
      jest.spyOn(WorkspaceProductRefusal, "getRefusal").mockResolvedValue(null),
    );
    spies.push(
      jest
        .spyOn(WorkspaceUserAuthTokenService, "findOneBy")
        .mockResolvedValue({ userId: USER_ID } as never),
    );
    spies.push(
      jest
        .spyOn(WorkspaceActionAuthorization, "getProjectMemberProps")
        .mockResolvedValue({
          userId: USER_ID,
          tenantId: PROJECT_ID,
        } as DatabaseCommonInteractionProps),
    );

    const ackSpy: SpyInstance<typeof WorkspaceMemberActions.acknowledge> = jest
      .spyOn(WorkspaceMemberActions, "acknowledge")
      .mockResolvedValue(undefined);
    const noteSpy: SpyInstance<typeof IncidentInternalNoteService.create> = jest
      .spyOn(IncidentInternalNoteService, "create")
      .mockResolvedValue({} as never);
    const resolveSpy: SpyInstance<typeof WorkspaceMemberActions.resolve> = jest
      .spyOn(WorkspaceMemberActions, "resolve")
      .mockResolvedValue(undefined);
    const sendReplySpy: SpyInstance<
      typeof MatrixUtil.sendPayloadBlocksToChannel
    > = jest.spyOn(MatrixUtil, "sendPayloadBlocksToChannel").mockResolvedValue({
      threadId: "$reply_1",
      channel: {
        id: ROOM_ID,
        name: ROOM_ID,
        workspaceType: WorkspaceType.Matrix,
      },
    });
    spies.push(ackSpy, noteSpy, resolveSpy, sendReplySpy);

    const events: Array<MatrixAppserviceEvent> = [
      // Self-message from bot must be ignored to prevent loops.
      {
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: BOT_USER_ID,
        content: { msgtype: "m.text", body: "!resolve" },
      },
      {
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "!ack" },
      },
      {
        type: "m.room.message",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { msgtype: "m.text", body: "!note Restarted DB pool" },
      },
      {
        type: "m.reaction",
        room_id: ROOM_ID,
        sender: RESPONDER_ID,
        content: { "m.relates_to": { key: "✅" } },
      },
    ];

    const first: MatrixTransactionOutcome =
      await MatrixActions.handleTransaction({
        projectId: PROJECT_ID,
        txnId: "txn-matrix-unique-1",
        providedHsToken: HS_TOKEN,
        events: events,
      });

    expect(first.processedEvents).toBe(4);
    expect(first.executedCommands).toBe(3);
    expect(first.duplicate).toBe(false);
    expect(ackSpy).toHaveBeenCalledTimes(1);
    expect(noteSpy).toHaveBeenCalledTimes(1);
    expect(resolveSpy).toHaveBeenCalledTimes(1);
    expect(sendReplySpy).toHaveBeenCalledTimes(3);

    // Duplicate transaction ID must be ignored without re-running actions.
    const dup: MatrixTransactionOutcome = await MatrixActions.handleTransaction(
      {
        projectId: PROJECT_ID,
        txnId: "txn-matrix-unique-1",
        providedHsToken: HS_TOKEN,
        events: events,
      },
    );

    expect(dup.duplicate).toBe(true);
    expect(dup.executedCommands).toBe(0);
    expect(ackSpy).toHaveBeenCalledTimes(1);
  });

  test("rejects transaction when hs_token does not match", async () => {
    const projectAuth: WorkspaceProjectAuthToken =
      new WorkspaceProjectAuthToken();
    projectAuth.authToken = AUTH_TOKEN;
    projectAuth.projectId = PROJECT_ID;
    projectAuth.workspaceType = WorkspaceType.Matrix;

    spies.push(
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue(projectAuth),
    );

    await expect(
      MatrixActions.handleTransaction({
        projectId: PROJECT_ID,
        txnId: "txn-bad-token",
        providedHsToken: "wrong_token",
        events: [],
      }),
    ).rejects.toThrow("Invalid Appservice hs_token.");
  });

  test("refuses command when sender has not linked their Matrix account", async () => {
    const projectAuth: WorkspaceProjectAuthToken =
      new WorkspaceProjectAuthToken();
    projectAuth.authToken = AUTH_TOKEN;
    projectAuth.projectId = PROJECT_ID;
    projectAuth.workspaceType = WorkspaceType.Matrix;

    const alert: Alert = new Alert();
    alert._id = new ObjectID("00000000-0000-4000-8000-000000000404").toString();
    alert.projectId = PROJECT_ID;

    spies.push(
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue(projectAuth),
    );
    spies.push(
      jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(jest.spyOn(AlertService, "findOneBy").mockResolvedValue(alert));
    spies.push(
      jest.spyOn(IncidentEpisodeService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(
      jest.spyOn(AlertEpisodeService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(
      jest.spyOn(WorkspaceProductRefusal, "getRefusal").mockResolvedValue(null),
    );
    spies.push(
      jest
        .spyOn(WorkspaceUserAuthTokenService, "findOneBy")
        .mockResolvedValue(null),
    );
    const ackSpy: SpyInstance<typeof WorkspaceMemberActions.acknowledge> = jest
      .spyOn(WorkspaceMemberActions, "acknowledge")
      .mockResolvedValue(undefined);
    const sendReplySpy: SpyInstance<
      typeof MatrixUtil.sendPayloadBlocksToChannel
    > = jest.spyOn(MatrixUtil, "sendPayloadBlocksToChannel").mockResolvedValue({
      threadId: "$reply_unlinked",
      channel: {
        id: ROOM_ID,
        name: ROOM_ID,
        workspaceType: WorkspaceType.Matrix,
      },
    });
    spies.push(ackSpy, sendReplySpy);

    await MatrixActions.handleTransaction({
      projectId: PROJECT_ID,
      txnId: "txn-unlinked-1",
      providedHsToken: HS_TOKEN,
      events: [
        {
          type: "m.room.message",
          room_id: ROOM_ID,
          sender: "@stranger:matrix.internal.gov",
          content: { msgtype: "m.text", body: "!ack" },
        },
      ],
    });

    expect(ackSpy).not.toHaveBeenCalled();
    expect(sendReplySpy).toHaveBeenCalledTimes(1);
  });

  test("refuses command when target product is turned off on the server", async () => {
    const projectAuth: WorkspaceProjectAuthToken =
      new WorkspaceProjectAuthToken();
    projectAuth.authToken = AUTH_TOKEN;
    projectAuth.projectId = PROJECT_ID;
    projectAuth.workspaceType = WorkspaceType.Matrix;

    const ep: IncidentEpisode = new IncidentEpisode();
    ep._id = new ObjectID("00000000-0000-4000-8000-000000000505").toString();
    ep.projectId = PROJECT_ID;

    spies.push(
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue(projectAuth),
    );
    spies.push(
      jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(jest.spyOn(AlertService, "findOneBy").mockResolvedValue(null));
    spies.push(
      jest.spyOn(IncidentEpisodeService, "findOneBy").mockResolvedValue(ep),
    );
    spies.push(
      jest.spyOn(AlertEpisodeService, "findOneBy").mockResolvedValue(null),
    );
    spies.push(
      jest
        .spyOn(WorkspaceProductRefusal, "getRefusal")
        .mockResolvedValue("Incidents is turned off on this server."),
    );
    const sendReplySpy: SpyInstance<
      typeof MatrixUtil.sendPayloadBlocksToChannel
    > = jest.spyOn(MatrixUtil, "sendPayloadBlocksToChannel").mockResolvedValue({
      threadId: "$reply_off",
      channel: {
        id: ROOM_ID,
        name: ROOM_ID,
        workspaceType: WorkspaceType.Matrix,
      },
    });
    const ackSpy: SpyInstance<typeof WorkspaceMemberActions.acknowledge> = jest
      .spyOn(WorkspaceMemberActions, "acknowledge")
      .mockResolvedValue(undefined);
    spies.push(sendReplySpy, ackSpy);

    await MatrixActions.handleTransaction({
      projectId: PROJECT_ID,
      txnId: "txn-product-off-1",
      providedHsToken: HS_TOKEN,
      events: [
        {
          type: "m.room.message",
          room_id: ROOM_ID,
          sender: RESPONDER_ID,
          content: { msgtype: "m.text", body: "!ack" },
        },
      ],
    });

    expect(ackSpy).not.toHaveBeenCalled();
    expect(sendReplySpy).toHaveBeenCalledTimes(1);
  });
});
