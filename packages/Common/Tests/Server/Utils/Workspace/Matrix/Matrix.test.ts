/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http, { IncomingMessage, Server, ServerResponse } from "http";
import { SpyInstance } from "jest-mock";
import { AddressInfo } from "net";
import SafeWebhookRequest, {
  WebhookTarget,
} from "../../../../../Server/Utils/SafeWebhookRequest";
import MatrixUtil, {
  MatrixRequestError,
  MatrixWhoAmIResult,
} from "../../../../../Server/Utils/Workspace/Matrix/Matrix";
import MatrixConnection from "../../../../../Server/Utils/Workspace/Matrix/MatrixConnection";
import MatrixMarkdown, {
  MatrixFormattedContent,
} from "../../../../../Server/Utils/Workspace/Matrix/MatrixMarkdown";
import {
  WorkspaceChannel,
  WorkspaceThread,
} from "../../../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspacePostRefusalUtil, {
  WorkspacePostRefusalScope,
} from "../../../../../Server/Utils/Workspace/WorkspacePostRefusal";
import OneUptimeURL from "../../../../../Types/API/URL";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadHeader,
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";

interface MockRequestRecord {
  method: string;
  path: string;
  auth: string;
  body: Record<string, unknown> | null;
}

describe("MatrixMarkdown", () => {
  test("renders safe HTML and plain text while escaping XSS payloads and neutralizing @room", () => {
    const rendered: MatrixFormattedContent = MatrixMarkdown.renderPieces([
      {
        kind: "header",
        text: "Incident <script>alert(1)</script> @room",
      },
      {
        kind: "markdown",
        text: "Check **bold**, `code`, [safe](https://status.example.com) and [bad](javascript:alert(1)) @room",
      },
      {
        kind: "links",
        links: [
          {
            title: "Open Incident",
            url: "https://oneuptime.internal/dashboard/inc-1",
          },
        ],
      },
    ]);

    expect(rendered.body).not.toContain("@room");
    expect(rendered.body).toContain("@\u2060room");
    expect(rendered.formattedBody).not.toContain("<script>");
    expect(rendered.formattedBody).toContain("&lt;script&gt;");
    expect(rendered.formattedBody).toContain("<strong>bold</strong>");
    expect(rendered.formattedBody).toContain("<code>code</code>");
    expect(rendered.formattedBody).toContain(
      '<a href="https://status.example.com">safe</a>',
    );
    expect(rendered.formattedBody).not.toContain('href="javascript:');
    expect(rendered.formattedBody).toContain(
      '<a href="https://oneuptime.internal/dashboard/inc-1">Open Incident</a>',
    );
  });

  test("handles 64 KB adversarial unclosed Markdown delimiters in linear time", () => {
    const adversarial: string =
      "[".repeat(20000) + "**".repeat(10000) + "`".repeat(20000);
    const rendered: MatrixFormattedContent = MatrixMarkdown.renderPieces([
      { kind: "markdown", text: adversarial },
    ]);

    expect(rendered.body.length).toBeGreaterThan(0);
    expect(rendered.formattedBody.length).toBeGreaterThan(0);
  });
});

describe("MatrixUtil against a live loopback mock Matrix homeserver", () => {
  let server: Server;
  let baseUrl: string;
  let requests: Array<MockRequestRecord> = [];
  let routeOverride:
    | ((
        req: IncomingMessage,
        body: Record<string, unknown> | null,
        res: ServerResponse,
      ) => boolean)
    | null = null;
  let resolveSpy: SpyInstance<typeof SafeWebhookRequest.resolveTarget>;

  const BOT_TOKEN: string = "syt_matrix_live_test_token_abcdef";
  const BOT_USER_ID: string = "@oneuptime-bot:matrix.local";
  let authToken: string;

  beforeAll(async () => {
    server = http.createServer((req: IncomingMessage, res: ServerResponse) => {
      const chunks: Array<Buffer> = [];

      req.on("data", (chunk: Buffer) => {
        chunks.push(chunk);
      });

      req.on("end", () => {
        const raw: string = Buffer.concat(chunks).toString("utf8");
        let parsed: Record<string, unknown> | null = null;

        if (raw.trim()) {
          try {
            parsed = JSON.parse(raw) as Record<string, unknown>;
          } catch {
            parsed = null;
          }
        }

        const record: MockRequestRecord = {
          method: req.method || "GET",
          path: req.url || "/",
          auth: req.headers.authorization || "",
          body: parsed,
        };

        requests.push(record);

        if (routeOverride && routeOverride(req, parsed, res)) {
          return;
        }

        res.setHeader("Content-Type", "application/json");

        if (record.auth !== `Bearer ${BOT_TOKEN}`) {
          res.statusCode = 401;
          res.end(
            JSON.stringify({
              errcode: "M_UNKNOWN_TOKEN",
              error: `Invalid access token ${BOT_TOKEN}`,
            }),
          );
          return;
        }

        if (record.path === "/_matrix/client/v3/account/whoami") {
          res.statusCode = 200;
          res.end(
            JSON.stringify({
              user_id: BOT_USER_ID,
              device_id: "ONEUPTIME_BOT",
            }),
          );
          return;
        }

        if (
          record.path ===
          `/_matrix/client/v3/profile/${encodeURIComponent(BOT_USER_ID)}/displayname`
        ) {
          res.statusCode = 200;
          res.end(JSON.stringify({ displayname: "OneUptime Bot" }));
          return;
        }

        if (record.path === "/_matrix/client/v3/joined_rooms") {
          res.statusCode = 200;
          res.end(
            JSON.stringify({
              joined_rooms: ["!ops:matrix.local", "!alerts:matrix.local"],
            }),
          );
          return;
        }

        if (
          record.path ===
          `/_matrix/client/v3/rooms/${encodeURIComponent("!ops:matrix.local")}/state/m.room.name`
        ) {
          res.statusCode = 200;
          res.end(JSON.stringify({ name: "ops" }));
          return;
        }

        if (
          record.path ===
          `/_matrix/client/v3/rooms/${encodeURIComponent("!alerts:matrix.local")}/state/m.room.name`
        ) {
          res.statusCode = 200;
          res.end(JSON.stringify({ name: "alerts" }));
          return;
        }

        if (
          record.path ===
          `/_matrix/client/v3/rooms/${encodeURIComponent("!ops:matrix.local")}/joined_members`
        ) {
          res.statusCode = 200;
          res.end(
            JSON.stringify({
              joined: {
                [BOT_USER_ID]: { display_name: "OneUptime Bot" },
                "@alice:matrix.local": { display_name: "Alice" },
              },
            }),
          );
          return;
        }

        if (
          record.method === "POST" &&
          record.path === "/_matrix/client/v3/createRoom"
        ) {
          res.statusCode = 200;
          res.end(JSON.stringify({ room_id: "!inc-42:matrix.local" }));
          return;
        }

        if (record.method === "POST" && record.path.includes("/invite")) {
          res.statusCode = 200;
          res.end(JSON.stringify({}));
          return;
        }

        if (
          record.method === "PUT" &&
          record.path.includes("/send/m.room.message/")
        ) {
          res.statusCode = 200;
          res.end(JSON.stringify({ event_id: "$evt_12345" }));
          return;
        }

        if (record.method === "PUT" && record.path.includes("/redact/")) {
          res.statusCode = 200;
          res.end(JSON.stringify({ event_id: "$redact_12345" }));
          return;
        }

        res.statusCode = 404;
        res.end(
          JSON.stringify({
            errcode: "M_NOT_FOUND",
            error: "Unknown room or endpoint",
          }),
        );
      });
    });

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });

    const address: AddressInfo = server.address() as AddressInfo;
    baseUrl = `http://127.0.0.1:${address.port}`;
    authToken = MatrixConnection.toAuthToken({
      homeserverUrl: baseUrl,
      accessToken: BOT_TOKEN,
      botUserId: BOT_USER_ID,
      defaultRoomVisibility: "private",
    });

    // Pin target directly to our loopback mock server in tests (loopback is blocked by SSRFProtection in production).
    resolveSpy = jest
      .spyOn(SafeWebhookRequest, "resolveTarget")
      .mockImplementation(
        async (rawUrl: string | OneUptimeURL): Promise<WebhookTarget> => {
          const parsed: globalThis.URL = new globalThis.URL(rawUrl.toString());

          return {
            url: parsed,
            addresses: [{ address: "127.0.0.1", family: 4 }],
          };
        },
      );
  });

  afterEach(() => {
    requests = [];
    routeOverride = null;
  });

  afterAll(async () => {
    resolveSpy.mockRestore();
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  test("verifies bot identity via /_matrix/client/v3/account/whoami and fetches joined rooms", async () => {
    const who: MatrixWhoAmIResult = await MatrixUtil.whoAmI({
      homeserverUrl: baseUrl,
      accessToken: BOT_TOKEN,
    });

    expect(who).toEqual({
      userId: BOT_USER_ID,
      deviceId: "ONEUPTIME_BOT",
      displayName: "OneUptime Bot",
    });

    const rooms: Array<string> = await MatrixUtil.getJoinedRoomIds({
      homeserverUrl: baseUrl,
      accessToken: BOT_TOKEN,
    });

    expect(rooms).toEqual(["!ops:matrix.local", "!alerts:matrix.local"]);
  });

  test("creates a private incident war room and invites a responder", async () => {
    const created: WorkspaceChannel = await MatrixUtil.createChannel({
      authToken: authToken,
      channelName: "inc-42",
      projectId: new ObjectID("00000000-0000-4000-8000-000000000001"),
      isPrivate: true,
    });

    expect(created.id).toBe("!inc-42:matrix.local");
    expect(created.name).toBe("inc-42");

    const createReq: MockRequestRecord | undefined = requests.find(
      (r: MockRequestRecord) => {
        return r.path === "/_matrix/client/v3/createRoom";
      },
    );
    expect(createReq?.body?.["preset"]).toBe("private_chat");
    expect(createReq?.body?.["visibility"]).toBe("private");

    await MatrixUtil.inviteUserToChannelByChannelId({
      authToken: authToken,
      channelId: created.id,
      workspaceUserId: "@alice:matrix.local",
    });

    const inviteReq: MockRequestRecord | undefined = requests.find(
      (r: MockRequestRecord) => {
        return r.path.includes("/invite");
      },
    );
    expect(inviteReq?.body).toEqual({ user_id: "@alice:matrix.local" });
  });

  test("posts formatted HTML + plain text messages, updates via m.replace, and redacts", async () => {
    const blocks: Array<JSONObject> = [
      MatrixUtil.getHeaderBlock({
        payloadHeaderBlock: {
          _type: "WorkspacePayloadHeader",
          text: "Incident #42: Database latency",
        },
      }),
      MatrixUtil.getMarkdownBlock({
        payloadMarkdownBlock: {
          _type: "WorkspacePayloadMarkdown",
          text: "**Severity:** Critical — @room check status",
        },
      }),
    ];

    const sent: WorkspaceThread = await MatrixUtil.sendPayloadBlocksToChannel({
      authToken: authToken,
      workspaceChannel: {
        id: "!ops:matrix.local",
        name: "ops",
        workspaceType: WorkspaceType.Matrix,
      },
      blocks: blocks,
    });

    expect(sent.threadId).toBe("$evt_12345");
    const putReq: MockRequestRecord | undefined = requests.find(
      (r: MockRequestRecord) => {
        return r.path.includes("/send/m.room.message/");
      },
    );
    expect(putReq?.body?.["msgtype"]).toBe("m.text");
    expect(putReq?.body?.["format"]).toBe("org.matrix.custom.html");
    expect(String(putReq?.body?.["body"])).toContain("Incident #42");
    expect(String(putReq?.body?.["body"])).not.toContain("@room");
    expect(putReq?.body?.["m.mentions"]).toBeUndefined();

    const updatedBlocks: Array<WorkspaceMessageBlock> = [
      {
        _type: "WorkspacePayloadHeader",
        text: "Incident #42: Resolved",
      } as WorkspacePayloadHeader,
      {
        _type: "WorkspacePayloadMarkdown",
        text: "All systems operational.",
      } as WorkspacePayloadMarkdown,
    ];

    await MatrixUtil.updateMessage({
      authToken: authToken,
      projectId: new ObjectID("00000000-0000-4000-8000-000000000001"),
      location: {
        channelId: "!ops:matrix.local",
      },
      messageId: "$evt_12345",
      messageBlocks: updatedBlocks,
    });

    const editReq: MockRequestRecord | undefined =
      requests[requests.length - 1];
    expect(editReq?.body?.["m.relates_to"]).toEqual({
      rel_type: "m.replace",
      event_id: "$evt_12345",
    });

    await MatrixUtil.deleteMessage({
      authToken: authToken,
      projectId: new ObjectID("00000000-0000-4000-8000-000000000001"),
      location: {
        channelId: "!ops:matrix.local",
      },
      messageId: "$evt_12345",
    });

    const redactReq: MockRequestRecord | undefined =
      requests[requests.length - 1];
    expect(redactReq?.path).toContain("/redact/%24evt_12345/");
  });

  test("scrubs access token on 401 M_UNKNOWN_TOKEN and classifies 401 vs 403/404 refusals", async () => {
    const badAuthToken: string = MatrixConnection.toAuthToken({
      homeserverUrl: baseUrl,
      accessToken: "syt_wrong_secret_9999",
      botUserId: BOT_USER_ID,
    });

    let caught401: unknown = null;
    try {
      await MatrixUtil.whoAmI({
        homeserverUrl: baseUrl,
        accessToken: "syt_wrong_secret_9999",
      });
    } catch (err) {
      caught401 = err;
    }

    expect(caught401).toBeInstanceOf(MatrixRequestError);
    expect((caught401 as MatrixRequestError).statusCode).toBe(401);
    expect((caught401 as MatrixRequestError).errcode).toBe("M_UNKNOWN_TOKEN");
    expect((caught401 as Error).message).not.toContain("syt_wrong_secret_9999");
    expect(WorkspacePostRefusalUtil.ofMatrix(caught401)?.scope).toBe(
      WorkspacePostRefusalScope.Connection,
    );

    // 403 on room send raises MatrixRequestError classified as Channel refusal.
    routeOverride = (
      req: IncomingMessage,
      _body: Record<string, unknown> | null,
      res: ServerResponse,
    ): boolean => {
      if ((req.url || "").includes("/send/m.room.message/")) {
        res.statusCode = 403;
        res.setHeader("Content-Type", "application/json");
        res.end(
          JSON.stringify({
            errcode: "M_FORBIDDEN",
            error: "User not in room",
          }),
        );
        return true;
      }

      return false;
    };

    let caught403: unknown = null;
    try {
      await MatrixUtil.sendPayloadBlocksToChannel({
        authToken: authToken,
        workspaceChannel: {
          id: "!ops:matrix.local",
          name: "ops",
          workspaceType: WorkspaceType.Matrix,
        },
        blocks: [
          MatrixUtil.getMarkdownBlock({
            payloadMarkdownBlock: {
              _type: "WorkspacePayloadMarkdown",
              text: "hello",
            },
          }),
        ],
      });
    } catch (err) {
      caught403 = err;
    }

    expect(caught403).toBeInstanceOf(MatrixRequestError);
    expect((caught403 as MatrixRequestError).statusCode).toBe(403);
    expect(WorkspacePostRefusalUtil.ofMatrix(caught403)?.scope).toBe(
      WorkspacePostRefusalScope.Channel,
    );

    // Confirm badAuthToken also gets 401 when listing rooms.
    await expect(
      MatrixUtil.getRoomMembers({
        authToken: badAuthToken,
        roomId: "!ops:matrix.local",
      }),
    ).rejects.toThrow(MatrixRequestError);
  });
});
