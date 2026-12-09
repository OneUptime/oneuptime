import crypto from "crypto";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeInternalNote from "../../../../Models/DatabaseModels/AlertEpisodeInternalNote";
import AlertInternalNote from "../../../../Models/DatabaseModels/AlertInternalNote";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeInternalNote from "../../../../Models/DatabaseModels/IncidentEpisodeInternalNote";
import IncidentInternalNote from "../../../../Models/DatabaseModels/IncidentInternalNote";
import WorkspaceProjectAuthToken from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceUserAuthToken from "../../../../Models/DatabaseModels/WorkspaceUserAuthToken";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import ProductKey from "../../../../Types/Product/ProductKey";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import OldestKeyMap from "../../../../Utils/OldestKeyMap";
import AlertEpisodeInternalNoteService from "../../../Services/AlertEpisodeInternalNoteService";
import AlertEpisodeService from "../../../Services/AlertEpisodeService";
import AlertInternalNoteService from "../../../Services/AlertInternalNoteService";
import AlertService from "../../../Services/AlertService";
import IncidentEpisodeInternalNoteService from "../../../Services/IncidentEpisodeInternalNoteService";
import IncidentEpisodeService from "../../../Services/IncidentEpisodeService";
import IncidentInternalNoteService from "../../../Services/IncidentInternalNoteService";
import IncidentService from "../../../Services/IncidentService";
import WorkspaceProjectAuthTokenService from "../../../Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../Services/WorkspaceUserAuthTokenService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import logger, { LogAttributes } from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceActionAuthorization from "../WorkspaceActionAuthorization";
import WorkspaceMemberActions, {
  WorkspaceEvent,
  WorkspaceEventType,
} from "../WorkspaceMemberActions";
import WorkspaceProductRefusal from "../WorkspaceProductRefusal";
import MatrixUtil from "./Matrix";
import MatrixConnection, { MatrixConnectionData } from "./MatrixConnection";

/*
 * INBOUND MATRIX APPSERVICE TRANSACTION HANDLER.
 *
 * Matrix homeservers (Synapse, Dendrite, Conduit) push room events to an
 * Application Service via `PUT /_matrix/app/v1/transactions/<txnId>` with the
 * shared `hs_token` in `Authorization: Bearer <hs_token>` (or `?access_token=`).
 *
 * Supported responder commands in an incident, alert, or episode war room:
 *   - `!ack` or `!acknowledge` (or reaction `👀` / `👍`) -> Acknowledge record
 *   - `!resolve` (or reaction `✅`)                     -> Resolve record
 *   - `!note <text>`                                    -> Add internal note
 *   - `!help`                                           -> Show command help
 *
 * Security invariants:
 *   1. `hs_token` is verified in constant time against the project's encrypted
 *      stored `appserviceHsToken`.
 *   2. Events sent by the OneUptime bot itself are ignored (prevents loops).
 *   3. Transaction IDs are deduplicated in a bounded OldestKeyMap so homeserver
 *      retries are idempotent.
 *   4. Only OneUptime project members whose Matrix user ID is linked in
 *      `WorkspaceUserAuthToken` can mutate records, using their own RBAC props.
 */

export type MatrixCommand =
  | { kind: "ack" }
  | { kind: "resolve" }
  | { kind: "note"; text: string }
  | { kind: "help" };

export interface MatrixAppserviceEvent {
  type: string;
  room_id?: string | undefined;
  sender?: string | undefined;
  event_id?: string | undefined;
  content?: JSONObject | undefined;
}

export interface MatrixTransactionOutcome {
  processedEvents: number;
  executedCommands: number;
  duplicate: boolean;
}

const MAX_REMEMBERED_TRANSACTIONS: number = 2000;
const MAX_NOTE_LENGTH: number = 4000;
const WHITESPACE_PATTERN: RegExp = /\s/;
const ACK_REACTION_KEYS: ReadonlyArray<string> = ["👀", "👍", "👍️"];
const RESOLVE_REACTION_KEYS: ReadonlyArray<string> = ["✅", "✔️", "✔"];

const PRODUCT_OF_EVENT: Record<WorkspaceEventType, ProductKey> = {
  [WorkspaceEventType.Incident]: ProductKey.Incidents,
  [WorkspaceEventType.IncidentEpisode]: ProductKey.Incidents,
  [WorkspaceEventType.Alert]: ProductKey.Alerts,
  [WorkspaceEventType.AlertEpisode]: ProductKey.Alerts,
  [WorkspaceEventType.ScheduledMaintenance]: ProductKey.ScheduledMaintenance,
};

const LABEL_OF_EVENT: Record<WorkspaceEventType, string> = {
  [WorkspaceEventType.Incident]: "incident",
  [WorkspaceEventType.IncidentEpisode]: "incident episode",
  [WorkspaceEventType.Alert]: "alert",
  [WorkspaceEventType.AlertEpisode]: "alert episode",
  [WorkspaceEventType.ScheduledMaintenance]: "scheduled maintenance event",
};

function timingSafeTokenEquals(provided: string, expected: string): boolean {
  const providedBuf: Buffer = Buffer.from(provided, "utf8");
  const expectedBuf: Buffer = Buffer.from(expected, "utf8");

  if (providedBuf.length !== expectedBuf.length) {
    return false;
  }

  return crypto.timingSafeEqual(providedBuf, expectedBuf);
}

export default class MatrixActions {
  private static readonly seenTransactions: OldestKeyMap<string, number> =
    new OldestKeyMap<string, number>();

  public static resetSeenTransactionsForTest(): void {
    MatrixActions.seenTransactions.clear();
  }

  public static parseCommandFromEvent(
    event: MatrixAppserviceEvent,
  ): MatrixCommand | null {
    if (!event || typeof event !== "object" || !event.content) {
      return null;
    }

    if (event.type === "m.room.message") {
      const msgtype: unknown = event.content["msgtype"];
      const rawBody: unknown = event.content["body"];

      if (msgtype !== "m.text" || typeof rawBody !== "string") {
        return null;
      }

      const trimmed: string = rawBody.trim();

      if (!trimmed.startsWith("!")) {
        return null;
      }

      const spaceIndex: number = trimmed.search(WHITESPACE_PATTERN);
      const verb: string = (
        spaceIndex === -1 ? trimmed : trimmed.substring(0, spaceIndex)
      ).toLowerCase();
      const rest: string =
        spaceIndex === -1 ? "" : trimmed.substring(spaceIndex + 1).trim();

      if (verb === "!ack" || verb === "!acknowledge") {
        return { kind: "ack" };
      }

      if (verb === "!resolve") {
        return { kind: "resolve" };
      }

      if (verb === "!note") {
        return { kind: "note", text: rest };
      }

      if (verb === "!help") {
        return { kind: "help" };
      }

      return null;
    }

    if (event.type === "m.reaction") {
      const relatesTo: unknown = event.content["m.relates_to"];

      if (
        !relatesTo ||
        typeof relatesTo !== "object" ||
        Array.isArray(relatesTo)
      ) {
        return null;
      }

      const key: unknown = (relatesTo as JSONObject)["key"];

      if (typeof key !== "string") {
        return null;
      }

      const normalizedKey: string = key.trim();

      if (ACK_REACTION_KEYS.includes(normalizedKey)) {
        return { kind: "ack" };
      }

      if (RESOLVE_REACTION_KEYS.includes(normalizedKey)) {
        return { kind: "resolve" };
      }
    }

    return null;
  }

  public static verifyHsToken(data: {
    providedToken: string | undefined;
    expectedToken: string | undefined;
  }): { ok: boolean; statusCode: number; errcode: string; message: string } {
    if (!data.expectedToken) {
      return {
        ok: false,
        statusCode: 403,
        errcode: "M_FORBIDDEN",
        message: "Matrix Appservice commands are not enabled for this project.",
      };
    }

    const provided: string = (data.providedToken || "").trim();

    if (!provided) {
      return {
        ok: false,
        statusCode: 401,
        errcode: "M_MISSING_TOKEN",
        message: "Missing Appservice hs_token.",
      };
    }

    if (!timingSafeTokenEquals(provided, data.expectedToken)) {
      return {
        ok: false,
        statusCode: 401,
        errcode: "M_UNKNOWN_TOKEN",
        message: "Invalid Appservice hs_token.",
      };
    }

    return { ok: true, statusCode: 200, errcode: "", message: "" };
  }

  @CaptureSpan()
  public static async findLinkedEventForRoom(data: {
    projectId: ObjectID;
    roomId: string;
  }): Promise<WorkspaceEvent | null> {
    const roomFilter: JSONObject = { id: data.roomId };

    const incident: Incident | null = await IncidentService.findOneBy({
      query: {
        projectId: data.projectId,
        postUpdatesToWorkspaceChannels: QueryHelper.jsonContains([roomFilter]),
      },
      select: { _id: true },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    });

    if (incident?.id) {
      return { type: WorkspaceEventType.Incident, id: incident.id };
    }

    const alert: Alert | null = await AlertService.findOneBy({
      query: {
        projectId: data.projectId,
        postUpdatesToWorkspaceChannels: QueryHelper.jsonContains([roomFilter]),
      },
      select: { _id: true },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    });

    if (alert?.id) {
      return { type: WorkspaceEventType.Alert, id: alert.id };
    }

    const incidentEpisode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneBy({
        query: {
          projectId: data.projectId,
          postUpdatesToWorkspaceChannels: QueryHelper.jsonContains([
            roomFilter,
          ]),
        },
        select: { _id: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

    if (incidentEpisode?.id) {
      return {
        type: WorkspaceEventType.IncidentEpisode,
        id: incidentEpisode.id,
      };
    }

    const alertEpisode: AlertEpisode | null =
      await AlertEpisodeService.findOneBy({
        query: {
          projectId: data.projectId,
          postUpdatesToWorkspaceChannels: QueryHelper.jsonContains([
            roomFilter,
          ]),
        },
        select: { _id: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

    if (alertEpisode?.id) {
      return { type: WorkspaceEventType.AlertEpisode, id: alertEpisode.id };
    }

    return null;
  }

  @CaptureSpan()
  public static async handleTransaction(data: {
    projectId: ObjectID;
    txnId: string;
    providedHsToken: string | undefined;
    events: Array<MatrixAppserviceEvent>;
  }): Promise<MatrixTransactionOutcome> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.Matrix,
      });

    if (!projectAuth || !projectAuth.authToken) {
      throw new NotAuthorizedException(
        "Matrix is not connected to this project.",
      );
    }

    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      projectAuth.authToken,
    );

    const tokenCheck: {
      ok: boolean;
      statusCode: number;
      errcode: string;
      message: string;
    } = MatrixActions.verifyHsToken({
      providedToken: data.providedHsToken,
      expectedToken: connection.appserviceHsToken,
    });

    if (!tokenCheck.ok) {
      throw new NotAuthorizedException(tokenCheck.message);
    }

    const dedupKey: string = `${data.projectId.toString()}:${data.txnId}`;

    if (MatrixActions.seenTransactions.has(dedupKey)) {
      return {
        processedEvents: 0,
        executedCommands: 0,
        duplicate: true,
      };
    }

    MatrixActions.recordSeenTransaction(dedupKey);

    let processedEvents: number = 0;
    let executedCommands: number = 0;

    for (const event of data.events || []) {
      processedEvents++;

      if (!event || !event.room_id || !event.sender) {
        continue;
      }

      if (event.sender === connection.botUserId) {
        continue;
      }

      if (!MatrixConnection.isMatrixRoomId(event.room_id)) {
        continue;
      }

      const command: MatrixCommand | null =
        MatrixActions.parseCommandFromEvent(event);

      if (!command) {
        continue;
      }

      executedCommands++;

      await MatrixActions.executeCommand({
        projectId: data.projectId,
        authToken: projectAuth.authToken,
        roomId: event.room_id,
        senderMatrixUserId: event.sender,
        command: command,
      });
    }

    return {
      processedEvents: processedEvents,
      executedCommands: executedCommands,
      duplicate: false,
    };
  }

  private static recordSeenTransaction(key: string): void {
    while (MatrixActions.seenTransactions.size >= MAX_REMEMBERED_TRANSACTIONS) {
      const oldest: string | undefined =
        MatrixActions.seenTransactions.oldestKey();

      if (oldest === undefined) {
        break;
      }

      MatrixActions.seenTransactions.delete(oldest);
    }

    MatrixActions.seenTransactions.set(key, Date.now());
  }

  private static async executeCommand(data: {
    projectId: ObjectID;
    authToken: string;
    roomId: string;
    senderMatrixUserId: string;
    command: MatrixCommand;
  }): Promise<void> {
    const logAttrs: LogAttributes = {
      projectId: data.projectId.toString(),
    };

    const reply: (markdown: string) => Promise<void> = async (
      markdown: string,
    ): Promise<void> => {
      try {
        await MatrixUtil.sendPayloadBlocksToChannel({
          authToken: data.authToken,
          workspaceChannel: {
            id: data.roomId,
            name: data.roomId,
            workspaceType: WorkspaceType.Matrix,
          },
          blocks: [
            MatrixUtil.getMarkdownBlock({
              payloadMarkdownBlock: {
                _type: "WorkspacePayloadMarkdown",
                text: markdown,
              },
            }),
          ],
        });
      } catch (err) {
        logger.warn(
          "Could not send Matrix command confirmation reply.",
          logAttrs,
        );
        logger.warn(err, logAttrs);
      }
    };

    if (data.command.kind === "help") {
      await reply(
        "**OneUptime Matrix commands**\n- `!ack` (or react with 👀) — Acknowledge this incident or alert\n- `!resolve` (or react with ✅) — Resolve this incident or alert\n- `!note <text>` — Add an internal note to this incident or alert",
      );
      return;
    }

    const linkedEvent: WorkspaceEvent | null =
      await MatrixActions.findLinkedEventForRoom({
        projectId: data.projectId,
        roomId: data.roomId,
      });

    if (!linkedEvent) {
      await reply(
        "This Matrix room is not linked to an active OneUptime incident or alert.",
      );
      return;
    }

    const productRefusal: string | null =
      await WorkspaceProductRefusal.getRefusal(
        PRODUCT_OF_EVENT[linkedEvent.type],
      );

    if (productRefusal) {
      await reply(mdText`${productRefusal}`.toString());
      return;
    }

    const userAuth: WorkspaceUserAuthToken | null =
      await WorkspaceUserAuthTokenService.findOneBy({
        query: {
          projectId: data.projectId,
          workspaceType: WorkspaceType.Matrix,
          workspaceUserId: data.senderMatrixUserId,
        },
        select: {
          userId: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!userAuth?.userId) {
      await reply(
        mdText`${data.senderMatrixUserId} is not linked to a OneUptime member in this project. Link your Matrix user ID in OneUptime under User Settings > Workspace > Matrix to act from Matrix.`.toString(),
      );
      return;
    }

    let memberProps: DatabaseCommonInteractionProps;

    try {
      memberProps = await WorkspaceActionAuthorization.getProjectMemberProps({
        userId: userAuth.userId,
        projectId: data.projectId,
      });
    } catch {
      await reply(
        mdText`${data.senderMatrixUserId} is no longer a member of this project, so no changes were made.`.toString(),
      );
      return;
    }

    const noun: string = LABEL_OF_EVENT[linkedEvent.type];

    try {
      if (data.command.kind === "ack") {
        await WorkspaceMemberActions.acknowledge({
          event: linkedEvent,
          props: memberProps,
        });
        await reply(
          mdText`Acknowledged this ${noun} on behalf of ${data.senderMatrixUserId}.`.toString(),
        );
        return;
      }

      if (data.command.kind === "resolve") {
        await WorkspaceMemberActions.resolve({
          event: linkedEvent,
          props: memberProps,
        });
        await reply(
          mdText`Resolved this ${noun} on behalf of ${data.senderMatrixUserId}.`.toString(),
        );
        return;
      }

      if (data.command.kind === "note") {
        const noteText: string = data.command.text.trim();

        if (!noteText) {
          await reply("Usage: `!note <text>` — please include the note text.");
          return;
        }

        if (noteText.length > MAX_NOTE_LENGTH) {
          throw new BadDataException(
            `Note text is too long (maximum ${MAX_NOTE_LENGTH} characters).`,
          );
        }

        await MatrixActions.addInternalNote({
          projectId: data.projectId,
          event: linkedEvent,
          note: noteText,
          props: memberProps,
        });

        await reply(
          mdText`Added internal note to this ${noun} on behalf of ${data.senderMatrixUserId}.`.toString(),
        );
      }
    } catch (err) {
      const errorText: string =
        err instanceof Error && err.message
          ? err.message
          : "Could not complete this action.";

      await reply(
        mdText`Could not update this ${noun}: ${errorText}`.toString(),
      );
    }
  }

  private static async addInternalNote(data: {
    projectId: ObjectID;
    event: WorkspaceEvent;
    note: string;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    if (data.event.type === WorkspaceEventType.Incident) {
      const note: IncidentInternalNote = new IncidentInternalNote();

      note.projectId = data.projectId;
      note.incidentId = data.event.id;
      note.note = data.note;

      await IncidentInternalNoteService.create({
        data: note,
        props: data.props,
      });
      return;
    }

    if (data.event.type === WorkspaceEventType.Alert) {
      const note: AlertInternalNote = new AlertInternalNote();

      note.projectId = data.projectId;
      note.alertId = data.event.id;
      note.note = data.note;

      await AlertInternalNoteService.create({
        data: note,
        props: data.props,
      });
      return;
    }

    if (data.event.type === WorkspaceEventType.IncidentEpisode) {
      const note: IncidentEpisodeInternalNote =
        new IncidentEpisodeInternalNote();

      note.projectId = data.projectId;
      note.incidentEpisodeId = data.event.id;
      note.note = data.note;

      await IncidentEpisodeInternalNoteService.create({
        data: note,
        props: data.props,
      });
      return;
    }

    if (data.event.type === WorkspaceEventType.AlertEpisode) {
      const note: AlertEpisodeInternalNote = new AlertEpisodeInternalNote();

      note.projectId = data.projectId;
      note.alertEpisodeId = data.event.id;
      note.note = data.note;

      await AlertEpisodeInternalNoteService.create({
        data: note,
        props: data.props,
      });
    }
  }
}
