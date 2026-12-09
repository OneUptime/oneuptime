import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/ExternalMcpServer";
import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import CreateLimit from "../Types/Database/CreateLimit";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import ProjectCountLimit from "../Utils/Database/ProjectCountLimit";
import logger from "../Utils/Logger";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ExternalMcpServerConnection, {
  EXTERNAL_MCP_SERVER_CONNECTION_SELECT,
} from "../Utils/AI/Mcp/ExternalMcpServerConnection";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import ExternalMcpServerAuthType, {
  isExternalMcpServerAuthType,
} from "../../Types/AI/ExternalMcpServer/ExternalMcpServerAuthType";
import {
  ExternalMcpServerSignIn,
  getExternalMcpServerSignInProblem,
  getExternalMcpServerToolCallTimeoutProblem,
  getExternalMcpServerUrlProblem,
  readExternalMcpServerHeaders,
} from "../../Types/AI/ExternalMcpServer/ExternalMcpServerSettingsCheck";
import {
  ExtractedMcpRunnerProxyConfig,
  MCP_RUNNER_PROXY_METADATA_KEY,
  extractMcpRunnerProxyConfig,
} from "../../Types/AI/ExternalMcpServer/McpRunnerProxy";
import { MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT } from "../../Types/AI/ExternalMcpServer/ExternalMcpServerLimits";
import {
  ExternalMcpServerAllowance,
  isExternalMcpServerAllowed,
} from "../../Types/AI/ExternalMcpServer/ExternalMcpServerAllowance";
import {
  ExternalMcpServerTool,
  readExternalMcpServerTools,
} from "../../Types/AI/ExternalMcpServer/ExternalMcpServerTool";
import {
  ExternalMcpToolMarkFingerprint,
  getExternalMcpToolReadOnlyStatus,
  isExternalMcpToolReadOnly,
} from "../../Types/AI/ExternalMcpServer/ExternalMcpToolReadOnlyMark";

/*
 * External MCP servers: checked when saved, so a server that stores is one
 * OneUptime can try to connect to - an address with a host, and the
 * sign-in its Authentication asks for. Whether it answers is "Test
 * connection"'s to say (ExternalMcpServerAPI), and every run's.
 *
 * Secrets are write-only: an edit form cannot show them, so on an update a
 * secret left out or left empty keeps the stored one, and a value replaces
 * it. Changing Authentication removes the secrets the old one used, so a
 * token never stays behind a server that no longer sends it.
 *
 * A project has at most MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT servers,
 * decided with the INSERT under the project's lock (getCreateLimit), as
 * every count limit is.
 */

export const EXTERNAL_MCP_SERVER_LIMIT_NAME: string = "external-mcp-servers";

export const EXTERNAL_MCP_SERVER_COUNT_STATEMENT: string =
  'SELECT COUNT(*)::int AS "count" FROM "ExternalMcpServer" WHERE "projectId" = $1 AND "deletedAt" IS NULL';

export const EXTERNAL_MCP_SERVER_LIMIT_MESSAGE: string = `A project can have at most ${MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT} MCP servers. Remove one you no longer use first.`;

export interface ExternalMcpToolReadOnlyMarkRecord
  extends ExternalMcpToolMarkFingerprint {
  toolName?: string | undefined;
}

// The columns that hold a secret, written and never read back.
const SECRET_COLUMNS: Array<string> = [
  "bearerToken",
  "headers",
  "oauthClientSecret",
];

// The settings of OAuth client credentials that are not secret.
const OAUTH_SETTING_COLUMNS: Array<string> = [
  "oauthTokenUrl",
  "oauthClientId",
  "oauthScope",
  "oauthAudience",
];

// What a write may change about how OneUptime reaches the server.
const CONNECTION_COLUMNS: Array<string> = [
  "url",
  "authType",
  ...SECRET_COLUMNS,
  ...OAUTH_SETTING_COLUMNS,
];

// The columns each Authentication uses; the others are cleared when it is chosen.
const COLUMNS_OF_AUTH_TYPE: Record<ExternalMcpServerAuthType, Array<string>> = {
  [ExternalMcpServerAuthType.None]: [],
  [ExternalMcpServerAuthType.BearerToken]: ["bearerToken"],
  [ExternalMcpServerAuthType.Headers]: ["headers"],
  [ExternalMcpServerAuthType.OAuthClientCredentials]: [
    "oauthClientSecret",
    ...OAUTH_SETTING_COLUMNS,
  ],
};

const ALL_AUTH_COLUMNS: Array<string> = [
  ...SECRET_COLUMNS,
  ...OAUTH_SETTING_COLUMNS,
];

function readTrimmed(value: unknown): unknown {
  return typeof value === "string" ? value.trim() : value;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * A write's settings, read as the checks read them: texts trimmed, the
   * headers as an object (a form or an API client may send it as JSON
   * text), and empty optional settings as nothing. The headers are checked
   * as they were sent (getSettingsProblem), then stored trimmed
   * (storeHeadersTrimmed).
   */
  public static readWrite(data: Record<string, unknown>): void {
    for (const column of [
      "name",
      "url",
      "bearerToken",
      "oauthClientSecret",
      ...OAUTH_SETTING_COLUMNS,
    ]) {
      if (data[column] !== undefined && data[column] !== null) {
        data[column] = readTrimmed(data[column]);
      }
    }

    if (typeof data["headers"] === "string") {
      try {
        data["headers"] = JSON.parse(data["headers"] as string);
      } catch {
        throw new BadDataException(
          "Headers must be a JSON object of header names and values.",
        );
      }
    }

    for (const column of ["oauthScope", "oauthAudience"]) {
      if (data[column] === "") {
        data[column] = null;
      }
    }

    Service.readToolCallTimeoutWrite(data);
  }

  /*
   * Normalizes an incoming toolCallTimeoutInSeconds write: blank string clears
   * the override (null), a numeric string is parsed to a number if it is a
   * whole integer; invalid values are left intact for getToolCallTimeoutProblem
   * to refuse with an actionable message.
   */
  public static readToolCallTimeoutWrite(data: Record<string, unknown>): void {
    const raw: unknown = data["toolCallTimeoutInSeconds"];

    if (raw === undefined || raw === null) {
      return;
    }

    if (typeof raw === "string") {
      const trimmed: string = raw.trim();

      if (!trimmed) {
        data["toolCallTimeoutInSeconds"] = null;
        return;
      }

      let allDigits: boolean = true;

      for (let index: number = 0; index < trimmed.length; index++) {
        const code: number = trimmed.charCodeAt(index);

        if (code < 48 || code > 57) {
          allDigits = false;
          break;
        }
      }

      if (allDigits) {
        const parsed: number = Number(trimmed);

        if (Number.isSafeInteger(parsed)) {
          data["toolCallTimeoutInSeconds"] = parsed;
        }
      }
    }
  }

  // The checked headers, each name and value trimmed, as they are stored.
  public static storeHeadersTrimmed(data: Record<string, unknown>): void {
    if (data["headers"] !== undefined && data["headers"] !== null) {
      const extractedProxy: ExtractedMcpRunnerProxyConfig =
        extractMcpRunnerProxyConfig({
          server: { headers: data["headers"] },
        });
      const trimmedHeaders: JSONObject = readExternalMcpServerHeaders(
        data["headers"],
      ) as JSONObject;

      if (extractedProxy.kind === "valid") {
        trimmedHeaders[MCP_RUNNER_PROXY_METADATA_KEY] =
          extractedProxy.config as unknown as JSONObject;
      }

      data["headers"] = trimmedHeaders;
    }
  }

  // Why the address or the sign-in cannot be saved, or null.
  public static getSettingsProblem(data: {
    settings: Record<string, unknown>;
  }): string | null {
    const urlProblem: string | null = getExternalMcpServerUrlProblem(
      data.settings["url"],
    );

    if (urlProblem) {
      return urlProblem;
    }

    if (
      data.settings["authType"] !== undefined &&
      data.settings["authType"] !== null &&
      !isExternalMcpServerAuthType(data.settings["authType"])
    ) {
      return "Authentication must be None, BearerToken, Headers or OAuthClientCredentials.";
    }

    const proxyCheck: ExtractedMcpRunnerProxyConfig =
      extractMcpRunnerProxyConfig({
        server: { headers: data.settings["headers"] },
      });

    if (proxyCheck.kind === "invalid") {
      return proxyCheck.error;
    }

    const timeoutProblem: string | null =
      getExternalMcpServerToolCallTimeoutProblem(
        data.settings["toolCallTimeoutInSeconds"],
      );

    if (timeoutProblem) {
      return timeoutProblem;
    }

    return getExternalMcpServerSignInProblem({
      signIn: data.settings as ExternalMcpServerSignIn,
      isEdit: false,
    });
  }

  /*
   * The write with the columns of the other Authentications cleared: a
   * server keeps only the secrets the sign-in it uses needs.
   */
  public static clearOtherSignIns(data: Record<string, unknown>): void {
    const authType: unknown = data["authType"];

    if (!isExternalMcpServerAuthType(authType)) {
      return;
    }

    const kept: Array<string> = COLUMNS_OF_AUTH_TYPE[authType];
    const preservedProxy: ExtractedMcpRunnerProxyConfig =
      extractMcpRunnerProxyConfig({
        server: { headers: data["headers"] },
      });

    for (const column of ALL_AUTH_COLUMNS) {
      if (!kept.includes(column)) {
        if (column === "headers" && preservedProxy.kind === "valid") {
          data["headers"] = {
            [MCP_RUNNER_PROXY_METADATA_KEY]:
              preservedProxy.config as unknown as JSONObject,
          };
          continue;
        }

        data[column] = null;
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    const data: Record<string, unknown> = createBy.data as unknown as Record<
      string,
      unknown
    >;

    if (data["authType"] === undefined || data["authType"] === null) {
      data["authType"] = ExternalMcpServerAuthType.None;
    }

    Service.readWrite(data);

    const problem: string | null = Service.getSettingsProblem({
      settings: data,
    });

    if (problem) {
      throw new BadDataException(problem);
    }

    Service.storeHeadersTrimmed(data);
    Service.clearOtherSignIns(data);

    // Told before anything else is prepared; decided again with the INSERT.
    const projectId: ObjectID | undefined = createBy.data.projectId;

    if (projectId) {
      const count: PositiveNumber = await this.countBy({
        query: { projectId: projectId },
        props: { isRoot: true },
      });

      if (count.toNumber() >= MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT) {
        throw new BadDataException(EXTERNAL_MCP_SERVER_LIMIT_MESSAGE);
      }
    }

    return { createBy, carryForward: null };
  }

  protected override async getCreateLimit(
    createBy: CreateBy<Model>,
  ): Promise<CreateLimit | null> {
    const projectId: ObjectID | undefined = createBy.data.projectId;

    if (!projectId) {
      return null;
    }

    return ProjectCountLimit.getCreateLimit({
      limitName: EXTERNAL_MCP_SERVER_LIMIT_NAME,
      projectId: projectId,
      allowed: MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT,
      statement: EXTERNAL_MCP_SERVER_COUNT_STATEMENT,
      parameters: [projectId.toString()],
      refusal: EXTERNAL_MCP_SERVER_LIMIT_MESSAGE,
    });
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    const data: Record<string, unknown> = (updateBy.data || {}) as Record<
      string,
      unknown
    >;

    /*
     * A secret left empty keeps the stored one: an edit form never holds
     * it, so an empty field means "unchanged", never "remove".
     */
    for (const column of SECRET_COLUMNS) {
      const value: unknown = data[column];

      if (
        value === "" ||
        value === null ||
        (column === "headers" &&
          value &&
          typeof value === "object" &&
          !Array.isArray(value) &&
          Object.keys(value).length === 0)
      ) {
        delete data[column];
      }
    }

    if (data["toolCallTimeoutInSeconds"] !== undefined) {
      Service.readToolCallTimeoutWrite(data);

      const timeoutProblem: string | null =
        getExternalMcpServerToolCallTimeoutProblem(
          data["toolCallTimeoutInSeconds"],
        );

      if (timeoutProblem) {
        throw new BadDataException(timeoutProblem);
      }
    }

    const touchesConnection: boolean = CONNECTION_COLUMNS.some(
      (column: string): boolean => {
        return data[column] !== undefined;
      },
    );

    if (!touchesConnection) {
      return { updateBy, carryForward: null };
    }

    Service.readWrite(data);

    // The servers the update writes, and the update held to them.
    const servers: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        url: true,
        authType: true,
        bearerToken: true,
        headers: true,
        oauthTokenUrl: true,
        oauthClientId: true,
        oauthClientSecret: true,
        oauthScope: true,
        oauthAudience: true,
      },
    );

    for (const server of servers) {
      // The server as it will be: what is stored, then what the update sends.
      const merged: Record<string, unknown> = {};

      for (const column of CONNECTION_COLUMNS) {
        merged[column] =
          data[column] !== undefined
            ? data[column]
            : (server as unknown as Record<string, unknown>)[column];
      }

      const problem: string | null = Service.getSettingsProblem({
        settings: merged,
      });

      if (problem) {
        throw new BadDataException(problem);
      }
    }

    Service.storeHeadersTrimmed(data);
    Service.clearOtherSignIns(data);

    return { updateBy, carryForward: null };
  }

  /*
   * The servers of a project a run may use: on, the project's own, and
   * allowed by the rules that matched (ExternalMcpServerAllowance) - with
   * their secrets, read as OneUptime, for the run's connections alone.
   */
  @CaptureSpan()
  public async findServersForRun(data: {
    projectId: ObjectID;
    allowance: ExternalMcpServerAllowance;
    includeTools?: boolean | undefined;
  }): Promise<Array<Model>> {
    if (
      !data.allowance.isEveryServer &&
      data.allowance.serverIds.length === 0
    ) {
      return [];
    }

    const servers: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        isEnabled: true,
        ...(data.allowance.isEveryServer
          ? {}
          : {
              _id: QueryHelper.any(
                data.allowance.serverIds.filter((id: string): boolean => {
                  return ObjectID.isValidUUID(id);
                }),
              ),
            }),
      },
      select: data.includeTools
        ? { ...EXTERNAL_MCP_SERVER_CONNECTION_SELECT, tools: true }
        : EXTERNAL_MCP_SERVER_CONNECTION_SELECT,
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

    // The query named them; the allowance is asked again, and the project.
    return servers.filter((server: Model): boolean => {
      return (
        server.projectId?.toString() === data.projectId.toString() &&
        isExternalMcpServerAllowed(data.allowance, server.id)
      );
    });
  }

  /*
   * Whether any server a fix may use could make the fix: one that is on,
   * allowed, and offers a tool that may change something - or whose tools
   * OneUptime has not read yet (the fix reads them). A tool a Project Admin
   * marked read-only (#11081, #11356) counts as one that reads while its
   * stored fingerprint still matches the mark. A project whose servers only
   * read starts no fix through them: there would be nothing to fix with.
   */
  @CaptureSpan()
  public async hasServersThatMayFix(data: {
    projectId: ObjectID;
    allowance: ExternalMcpServerAllowance;
    readMarks?: (
      serverId: ObjectID,
    ) => Promise<Array<ExternalMcpToolReadOnlyMarkRecord>>;
  }): Promise<boolean> {
    if (
      !data.allowance.isEveryServer &&
      data.allowance.serverIds.length === 0
    ) {
      return false;
    }

    const servers: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        isEnabled: true,
      },
      select: { _id: true, projectId: true, tools: true },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

    for (const server of servers) {
      if (
        server.projectId?.toString() !== data.projectId.toString() ||
        !isExternalMcpServerAllowed(data.allowance, server.id)
      ) {
        continue;
      }

      // Never read: the fix reads the tools, and may find one.
      if (!Array.isArray(server.tools)) {
        return true;
      }

      const candidateChangeTools: Array<ExternalMcpServerTool> =
        readExternalMcpServerTools(server.tools).filter(
          (tool: ExternalMcpServerTool): boolean => {
            return !tool.readsOnly;
          },
        );

      if (candidateChangeTools.length === 0) {
        continue;
      }

      /*
       * A tool the server marks as changing something, or one stored without
       * a fingerprint, cannot be held read-only by any mark.
       */
      if (
        candidateChangeTools.some((tool: ExternalMcpServerTool): boolean => {
          return Boolean(tool.serverMarksAsChange || !tool.fingerprint);
        })
      ) {
        return true;
      }

      if (!data.readMarks || !server.id) {
        return true;
      }

      let marks: Array<ExternalMcpToolReadOnlyMarkRecord> = [];

      try {
        marks = await data.readMarks(server.id);
      } catch (error) {
        logger.error(
          `External MCP server ${server.id.toString()}: could not read read-only marks while checking whether a fix may use it; treating none of its tools as marked: ${error}`,
        );
        marks = [];
      }

      const marksByTool: Map<
        string,
        Array<ExternalMcpToolMarkFingerprint>
      > = new Map<string, Array<ExternalMcpToolMarkFingerprint>>();

      for (const mark of marks) {
        if (!mark.toolName) {
          continue;
        }

        const forTool: Array<ExternalMcpToolMarkFingerprint> =
          marksByTool.get(mark.toolName) || [];
        forTool.push(mark);
        marksByTool.set(mark.toolName, forTool);
      }

      const hasToolThatMayChange: boolean = candidateChangeTools.some(
        (tool: ExternalMcpServerTool): boolean => {
          return !isExternalMcpToolReadOnly(
            getExternalMcpToolReadOnlyStatus({
              tool,
              marks: marksByTool.get(tool.name),
            }),
          );
        },
      );

      if (hasToolThatMayChange) {
        return true;
      }
    }

    return false;
  }

  // A connection to one stored server (see ExternalMcpServerConnection).
  public getConnection(server: Model): ExternalMcpServerConnection {
    return ExternalMcpServerConnection.fromServer(server);
  }
}

export default new Service();
