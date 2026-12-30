/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */
import Incident from "../../../Models/DatabaseModels/Incident";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import {
  PostmortemDocumentJoinAnswer,
  PostmortemDocumentUpdateAnswer,
} from "../../../Types/Realtime/PostmortemDocumentMessages";
import type { PostmortemDocumentChannel } from "../../../UI/Utils/Realtime";
import {
  base64ToBytes,
  bytesToBase64,
  getDocumentFragment,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";
import type { Socket } from "socket.io-client";
import * as Y from "yjs";

/*
 * THE DASHBOARD'S LIVE UPDATES, FROM THE RUST REALTIME SERVER (#14022).
 *
 * The page's own client - UI/Utils/Realtime, connecting with the options of
 * UI/Utils/RealtimeConnectionOptions - signed in, joins the room of a
 * project's incidents made and hears an incident made through the Rust
 * database layer: over a WebSocket, as the Dashboard connects, and over
 * long-polling, as it connects where WebSockets are blocked. It also opens
 * an incident's postmortem, keeps an edit there, and a page opening the
 * postmortem after it is handed the edit.
 *
 * The Rust crate ou-realtime runs this file (its tests/dashboard_client.rs):
 * it starts the server, signs a member of a project in, and says where the
 * server is, who is signed in, and in which project. The server makes an
 * incident of that project for each POST to /test/incidents. Without such a
 * server, the suite is skipped.
 *
 * The suite runs in Common's jsdom, with packages resolved as Node resolves
 * them (the docblock at the top): socket.io's transports are then Node's,
 * which open real connections.
 */

const PORT: string = process.env["OU_RUST_REALTIME_PORT"] || "";
const PROJECT: string = process.env["OU_RUST_REALTIME_PROJECT"] || "";

// How long a page waits for an answer, and how often an incident is made.
const ANSWER_TIMEOUT_MS: number = 10_000;
const MAKE_EVERY_MS: number = 250;
const MOST_INCIDENTS_MADE: number = 40;

/*
 * The browser sends the session's cookie with each of the page's requests;
 * socket.io's Node transports are handed it as a header. The options are
 * otherwise the Dashboard's own.
 */
jest.mock("socket.io-client", () => {
  const actual: typeof import("socket.io-client") = jest.requireActual(
    "socket.io-client",
  ) as typeof import("socket.io-client");

  const connect: (
    uri: string,
    options: Record<string, unknown>,
  ) => ReturnType<typeof actual.io> = (
    uri: string,
    options: Record<string, unknown>,
  ): ReturnType<typeof actual.io> => {
    return actual.io(uri, {
      ...options,
      extraHeaders: {
        cookie: `user-token=${process.env["OU_RUST_REALTIME_TOKEN"] || ""}`,
      },
    });
  };

  return { __esModule: true, ...actual, default: connect, io: connect };
});

type RealtimeClass = typeof import("../../../UI/Utils/Realtime").default;

/*
 * A page's Realtime, connecting to `host`: a fresh copy each time, as
 * Realtime keeps its connection in static fields and reads its host as it
 * loads.
 */
type OpenPageFunction = (host: string) => Promise<RealtimeClass>;

const openPage: OpenPageFunction = async (
  host: string,
): Promise<RealtimeClass> => {
  jest.resetModules();
  process.env["HOST"] = host;
  process.env["HTTP_PROTOCOL"] = "http";
  const { default: Realtime } = await import("../../../UI/Utils/Realtime");
  return Realtime;
};

type SocketOfFunction = (realtime: RealtimeClass | null) => Socket | null;

const socketOf: SocketOfFunction = (
  realtime: RealtimeClass | null,
): Socket | null => {
  return (realtime as unknown as { socket?: Socket } | null)?.socket || null;
};

type SleepFunction = (ms: number) => Promise<void>;

const sleep: SleepFunction = async (ms: number): Promise<void> => {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
};

// Has the server make an incident of the project: its id.
type MakeIncidentFunction = () => Promise<string>;

const makeIncident: MakeIncidentFunction = async (): Promise<string> => {
  return await new Promise<string>(
    (resolve: (id: string) => void, reject: (error: Error) => void): void => {
      const request: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: Number(PORT),
          path: "/test/incidents",
          method: "POST",
        },
        (answer: http.IncomingMessage): void => {
          let body: string = "";
          answer.setEncoding("utf8");
          answer.on("data", (chunk: string) => {
            body += chunk;
          });
          answer.on("end", () => {
            if (answer.statusCode === 200) {
              resolve(body);
            } else {
              reject(new Error(`no incident made: ${body}`));
            }
          });
        },
      );
      request.on("error", reject);
      request.end();
    },
  );
};

/*
 * Stands between the page and the server as a network that blocks
 * WebSockets does: requests pass, upgrades do not.
 */
type BlockWebSocketsFunction = (port: number) => Promise<http.Server>;

const blockWebSockets: BlockWebSocketsFunction = async (
  port: number,
): Promise<http.Server> => {
  const proxy: http.Server = http.createServer(
    (incoming: http.IncomingMessage, outgoing: http.ServerResponse): void => {
      const forwarded: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: port,
          path: incoming.url,
          method: incoming.method,
          headers: incoming.headers,
        },
        (answer: http.IncomingMessage): void => {
          outgoing.writeHead(answer.statusCode || 502, answer.headers);
          answer.pipe(outgoing);
        },
      );
      forwarded.on("error", () => {
        outgoing.destroy();
      });
      incoming.pipe(forwarded);
    },
  );

  proxy.on("upgrade", (_request: http.IncomingMessage, socket: unknown) => {
    (socket as { destroy: () => void }).destroy();
  });

  await new Promise<void>((resolve: () => void) => {
    proxy.listen(0, "127.0.0.1", resolve);
  });

  return proxy;
};

/*
 * A page listens to the project's incidents made while the server makes
 * them, until it hears one: the transport it heard it over.
 */
type HearAnIncidentMadeFunction = (Realtime: RealtimeClass) => Promise<string>;

const hearAnIncidentMade: HearAnIncidentMadeFunction = async (
  Realtime: RealtimeClass,
): Promise<string> => {
  const heard: Array<string> = [];
  const made: Array<string> = [];

  const stopListening: () => void = Realtime.listenToModelEvent(
    {
      modelType: Incident,
      eventType: ModelEventType.Create,
      tenantId: new ObjectID(PROJECT),
    },
    (modelId: ObjectID): void => {
      heard.push(modelId.toString());
    },
  );

  const isHeard: () => boolean = (): boolean => {
    return made.some((id: string) => {
      return heard.includes(id);
    });
  };

  for (let i: number = 0; i < MOST_INCIDENTS_MADE && !isHeard(); i++) {
    made.push(await makeIncident());
    await sleep(MAKE_EVERY_MS);
  }

  stopListening();
  expect(isHeard()).toBe(true);

  // What it heard was made: nothing else.
  for (const id of heard) {
    expect(made).toContain(id);
  }

  const socket: Socket | null = socketOf(Realtime);
  return socket?.io.engine.transport.name || "";
};

// Opens the incident's postmortem on the page holding `document`: the join's answer.
type OpenPostmortemFunction = (data: {
  Realtime: RealtimeClass;
  incidentId: string;
  document: Y.Doc;
}) => Promise<{
  answer: PostmortemDocumentJoinAnswer;
  channel: PostmortemDocumentChannel;
}>;

const openPostmortem: OpenPostmortemFunction = async (data: {
  Realtime: RealtimeClass;
  incidentId: string;
  document: Y.Doc;
}): Promise<{
  answer: PostmortemDocumentJoinAnswer;
  channel: PostmortemDocumentChannel;
}> => {
  let channel: PostmortemDocumentChannel | null = null;

  const answer: PostmortemDocumentJoinAnswer =
    await new Promise<PostmortemDocumentJoinAnswer>(
      (resolve: (answer: PostmortemDocumentJoinAnswer) => void): void => {
        channel = data.Realtime.openPostmortemDocument({
          tenantId: new ObjectID(PROJECT),
          incidentId: new ObjectID(data.incidentId),
          handlers: {
            getStateVector: (): string => {
              return bytesToBase64(Y.encodeStateVector(data.document));
            },
            onJoined: resolve,
            onEvent: (): void => {
              // Nobody else edits here.
            },
            onDisconnected: (): void => {
              // The test fails on the answers it waits for.
            },
          },
        });
      },
    );

  if (!channel) {
    throw new Error("no channel");
  }

  if (answer.isJoined) {
    Y.applyUpdate(data.document, base64ToBytes(answer.update));
  }

  return { answer: answer, channel: channel };
};

const describeWithServer: typeof describe.skip = PORT
  ? describe
  : describe.skip;

describeWithServer("the dashboard's live updates, from the Rust server", () => {
  let Realtime: RealtimeClass | null = null;
  let proxy: http.Server | null = null;

  afterEach(async () => {
    socketOf(Realtime)?.close();
    Realtime = null;

    const closing: http.Server | null = proxy;
    proxy = null;

    if (closing) {
      closing.closeAllConnections();
      await new Promise<void>((resolve: () => void) => {
        closing.close(() => {
          resolve();
        });
      });
    }
  });

  test(
    "a signed-in page hears an incident made, over a WebSocket",
    async () => {
      Realtime = await openPage(`127.0.0.1:${PORT}`);

      expect(await hearAnIncidentMade(Realtime)).toBe("websocket");
    },
    ANSWER_TIMEOUT_MS * 3,
  );

  test(
    "and over long-polling, where WebSockets are blocked",
    async () => {
      proxy = await blockWebSockets(Number(PORT));
      const port: number = (proxy.address() as AddressInfo).port;
      Realtime = await openPage(`127.0.0.1:${port}`);

      expect(await hearAnIncidentMade(Realtime)).toBe("polling");
    },
    ANSWER_TIMEOUT_MS * 3,
  );

  test(
    "a signed-in page keeps its edit of a postmortem, for whoever opens it next",
    async () => {
      Realtime = await openPage(`127.0.0.1:${PORT}`);
      const incidentId: string = await makeIncident();

      // The postmortem of an empty note: one empty paragraph.
      const page: Y.Doc = new Y.Doc();
      const opened: {
        answer: PostmortemDocumentJoinAnswer;
        channel: PostmortemDocumentChannel;
      } = await openPostmortem({
        Realtime: Realtime,
        incidentId: incidentId,
        document: page,
      });

      expect(opened.answer).toMatchObject({ isJoined: true, canEdit: true });
      expect(getDocumentFragment(page).toString()).toBe(
        "<paragraph></paragraph>",
      );

      const before: Uint8Array = Y.encodeStateVector(page);
      const paragraph: Y.XmlElement = getDocumentFragment(page).get(
        0,
      ) as Y.XmlElement;
      paragraph.insert(0, [new Y.XmlText("Written on the dashboard.")]);

      const saved: PostmortemDocumentUpdateAnswer =
        await opened.channel.sendUpdate(
          bytesToBase64(Y.encodeStateAsUpdate(page, before)),
        );

      expect(saved).toEqual({ isSaved: true });
      opened.channel.close();

      // A page opening it next is handed the edit.
      const next: Y.Doc = new Y.Doc();
      const reopened: {
        answer: PostmortemDocumentJoinAnswer;
        channel: PostmortemDocumentChannel;
      } = await openPostmortem({
        Realtime: Realtime,
        incidentId: incidentId,
        document: next,
      });

      expect(reopened.answer.isJoined).toBe(true);
      expect(getDocumentFragment(next).toString()).toBe(
        "<paragraph>Written on the dashboard.</paragraph>",
      );
      reopened.channel.close();
    },
    ANSWER_TIMEOUT_MS * 3,
  );
});
