import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { io, Socket } from "socket.io-client";
import { LogDescriptor } from "../src/generated/AnalyticsModels/Log";
import { IncidentDescriptor } from "../src/generated/DatabaseModels/Incident";
import {
  getModelRoomId,
  getProjectUsageRoomId,
  getRecordRoomId,
  JOIN_ANSWER_TIMEOUT_IN_MS,
  JoinResult,
  ModelEvent,
  REALTIME_SOCKET_PATH,
  RealtimeClient,
  RealtimeConnectionOptions,
  RealtimeEventName,
  RealtimeSocket,
  SessionEvent,
  SocketFactory,
} from "../src/runtime/Realtime";

const URL: string = "https://oneuptime.example.com";
const PROJECT_ID: string = "6EE0A2A2-0B1F-4A8E-9B51-36C4A2D1E0A1";
const OTHER_PROJECT_ID: string = "7ff1b3b3-1c2a-4b9f-8c62-47d5b3e2f1b2";
const INCIDENT_ID: string = "C0FFEE00-0000-4000-8000-000000000001";

type Listener = (...args: Array<any>) => void;

interface Emitted {
  readonly event: string;
  readonly args: Array<unknown>;
}

// A socket that sends nothing anywhere: the test plays the server.
class FakeSocket implements RealtimeSocket {
  public connected: boolean = false;
  public disconnects: number = 0;
  public readonly emitted: Array<Emitted> = [];
  private readonly listeners: Map<string, Array<Listener>> = new Map<
    string,
    Array<Listener>
  >();

  public on(event: string, listener: Listener): this {
    this.listeners.set(event, [...(this.listeners.get(event) || []), listener]);

    return this;
  }

  public off(event: string, listener: Listener): this {
    this.listeners.set(
      event,
      (this.listeners.get(event) || []).filter((held: Listener): boolean => {
        return held !== listener;
      }),
    );

    return this;
  }

  public emit(event: string, ...args: Array<unknown>): this {
    this.emitted.push({ event: event, args: args });

    return this;
  }

  public disconnect(): this {
    this.disconnects += 1;
    this.connected = false;

    return this;
  }

  // The server accepted the connection (again).
  public open(): void {
    this.connected = true;
    this.fire("connect");
  }

  // The server sent `event`.
  public fire(event: string, ...args: Array<unknown>): void {
    for (const listener of this.listeners.get(event) || []) {
      listener(...args);
    }
  }

  public listenerCount(event: string): number {
    return (this.listeners.get(event) || []).length;
  }

  // The events sent of one name.
  public sent(event: string): Array<Emitted> {
    return this.emitted.filter((emitted: Emitted): boolean => {
      return emitted.event === event;
    });
  }

  // The server answers the join sent `index`-th (of every join sent) with `reply`.
  public answerJoin(index: number, reply: unknown): void {
    const joins: Array<Emitted> = this.emitted.filter(
      (emitted: Emitted): boolean => {
        return (
          emitted.event === RealtimeEventName.ListenToModelEvent ||
          emitted.event === RealtimeEventName.ListenToProjectUsage
        );
      },
    );
    const ack: unknown = joins[index]?.args[1];

    if (typeof ack !== "function") {
      throw new Error(`No join ${index} to answer.`);
    }

    (ack as (reply: unknown) => void)(reply);
  }
}

interface Opened {
  readonly url: string;
  readonly options: RealtimeConnectionOptions;
  readonly socket: FakeSocket;
}

function fakeFactory(): { factory: SocketFactory; opened: Array<Opened> } {
  const opened: Array<Opened> = [];

  const factory: SocketFactory = (
    url: string,
    options: RealtimeConnectionOptions,
  ): RealtimeSocket => {
    const socket: FakeSocket = new FakeSocket();

    opened.push({ url: url, options: options, socket: socket });

    return socket;
  };

  return { factory: factory, opened: opened };
}

function socketOf(opened: Array<Opened>, index: number = 0): FakeSocket {
  const socket: FakeSocket | undefined = opened[index]?.socket;

  if (!socket) {
    throw new Error(`No socket ${index} was opened.`);
  }

  return socket;
}

const INCIDENT_CREATES: {
  readonly model: typeof IncidentDescriptor;
  readonly eventType: "Create";
  readonly projectId: string;
} = {
  model: IncidentDescriptor,
  eventType: "Create",
  projectId: PROJECT_ID,
};

const INCIDENT_CREATE_ROOM: string = `${PROJECT_ID}-Incident-Create`;

describe("the rooms, as the server names them", () => {
  test("a model's, a record's and a project's usage", () => {
    expect(getModelRoomId(PROJECT_ID, "Incident", "Update")).toBe(
      `${PROJECT_ID}-Incident-Update`,
    );
    // A record's room is its Create room with its id, whatever the change.
    expect(getRecordRoomId(PROJECT_ID, "Incident", INCIDENT_ID)).toBe(
      `${PROJECT_ID}-Incident-Create-${INCIDENT_ID.toLowerCase()}`,
    );
    expect(getProjectUsageRoomId(PROJECT_ID)).toBe(
      `${PROJECT_ID.toLowerCase()}-ProjectUsage`,
    );
  });

  test("the events are named as Common's EventName names them", () => {
    expect(Object.keys(RealtimeEventName)).toHaveLength(12);

    for (const [key, value] of Object.entries(RealtimeEventName)) {
      expect(value).toBe(key);
    }
  });
});

describe("RealtimeClient", () => {
  beforeEach(() => {
    jest.useFakeTimers();
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  test("opens one socket, on first use, at /realtime/socket, over a WebSocket first", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: `${URL}/`,
      socketFactory: factory,
    });

    expect(opened).toHaveLength(0);

    client.listenToModelEvent(INCIDENT_CREATES, () => {});
    client.listenToProjectUsage(PROJECT_ID, () => {});

    expect(opened).toHaveLength(1);
    expect(opened[0]?.url).toBe(URL);
    expect(opened[0]?.options).toEqual({
      path: REALTIME_SOCKET_PATH,
      transports: ["websocket", "polling"],
      tryAllTransports: true,
    });
  });

  test("sends a session's access token as a Bearer header", () => {
    const { factory, opened } = fakeFactory();

    new RealtimeClient({
      url: URL,
      socketFactory: factory,
      accessToken: "session-token",
    }).listenToProjectUsage(PROJECT_ID, () => {});

    expect(opened[0]?.options.extraHeaders).toEqual({
      Authorization: "Bearer session-token",
    });
  });

  test("joins a model's room once connected, with the request ListenToModelEvent takes, and hears its changes", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    const events: Array<ModelEvent> = [];
    const joins: Array<JoinResult> = [];

    client.listenToModelEvent(
      INCIDENT_CREATES,
      (event: ModelEvent) => {
        events.push(event);
      },
      (result: JoinResult) => {
        joins.push(result);
      },
    );

    const socket: FakeSocket = socketOf(opened);

    // Not connected yet: nothing is asked.
    expect(socket.emitted).toHaveLength(0);

    socket.open();

    expect(socket.emitted).toHaveLength(1);
    expect(socket.emitted[0]?.event).toBe("ListenToModelEvent");
    expect(socket.emitted[0]?.args[0]).toEqual({
      eventType: "Create",
      modelType: "Database",
      modelName: "Incident",
      tenantId: PROJECT_ID,
    });

    socket.answerJoin(0, { outcome: "Joined" });
    expect(joins).toEqual(["Joined"]);

    socket.fire(INCIDENT_CREATE_ROOM, { modelId: "a" });
    socket.fire(INCIDENT_CREATE_ROOM, { modelId: 7 });
    socket.fire(INCIDENT_CREATE_ROOM, null);
    socket.fire(INCIDENT_CREATE_ROOM, "b");
    socket.fire(`${PROJECT_ID}-Incident-Update`, { modelId: "c" });

    expect(events).toEqual([{ modelId: "a" }]);
  });

  test("one record's every change, and a ClickHouse model's, in their rooms", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    const events: Array<string> = [];

    client.listenToModelEvent(
      { ...INCIDENT_CREATES, eventType: "Update", modelId: INCIDENT_ID },
      (event: ModelEvent) => {
        events.push(`incident ${event.modelId}`);
      },
    );
    client.listenToModelEvent(
      { model: LogDescriptor, eventType: "Create", projectId: PROJECT_ID },
      (event: ModelEvent) => {
        events.push(`log ${event.modelId}`);
      },
    );

    const socket: FakeSocket = socketOf(opened);

    socket.open();

    expect(
      socket.emitted.map((emitted: Emitted) => {
        return emitted.args[0];
      }),
    ).toEqual([
      {
        eventType: "Update",
        modelType: "Database",
        modelName: "Incident",
        tenantId: PROJECT_ID,
        modelId: INCIDENT_ID,
      },
      {
        eventType: "Create",
        modelType: "AnalyticsDatabase",
        modelName: "LogItemV3",
        tenantId: PROJECT_ID,
      },
    ]);

    socket.fire(getRecordRoomId(PROJECT_ID, "Incident", INCIDENT_ID), {
      modelId: INCIDENT_ID,
    });
    socket.fire(`${PROJECT_ID}-LogItemV3-Create`, { modelId: "log-1" });

    expect(events).toEqual([`incident ${INCIDENT_ID}`, "log log-1"]);
  });

  test("a project's usage: its room, and every change heard", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    let changes: number = 0;

    const stop: () => void = client.listenToProjectUsage(PROJECT_ID, () => {
      changes += 1;
    });
    const socket: FakeSocket = socketOf(opened);

    socket.open();
    expect(socket.sent("ListenToProjectUsage")[0]?.args[0]).toEqual({
      tenantId: PROJECT_ID,
    });

    socket.fire(getProjectUsageRoomId(PROJECT_ID), {});
    socket.fire(getProjectUsageRoomId(PROJECT_ID));
    expect(changes).toBe(2);

    stop();
    expect(socket.sent("StopListenToProjectUsage")).toEqual([
      { event: "StopListenToProjectUsage", args: [{ tenantId: PROJECT_ID }] },
    ]);
  });

  test("a subscription made while connected joins at once", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });

    client.listenToProjectUsage(PROJECT_ID, () => {});
    socketOf(opened).open();
    client.listenToModelEvent(INCIDENT_CREATES, () => {});

    expect(
      socketOf(opened).emitted.map((emitted: Emitted) => {
        return emitted.event;
      }),
    ).toEqual(["ListenToProjectUsage", "ListenToModelEvent"]);
  });

  test("asks for a room once however many listen, and leaves it with its last listener", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    const joins: Array<string> = [];
    const heard: Array<string> = [];

    const stopFirst: () => void = client.listenToModelEvent(
      INCIDENT_CREATES,
      () => {
        heard.push("first");
      },
      (result: JoinResult) => {
        joins.push(`first ${result}`);
      },
    );
    const socket: FakeSocket = socketOf(opened);

    socket.open();

    const stopSecond: () => void = client.listenToModelEvent(
      INCIDENT_CREATES,
      () => {
        heard.push("second");
      },
      (result: JoinResult) => {
        joins.push(`second ${result}`);
      },
    );

    // The second waits for the first's join.
    expect(socket.sent("ListenToModelEvent")).toHaveLength(1);

    socket.answerJoin(0, { outcome: "Joined" });
    expect(joins).toEqual(["first Joined", "second Joined"]);

    // A third, after the room is joined, hears so at once.
    const stopThird: () => void = client.listenToModelEvent(
      INCIDENT_CREATES,
      () => {
        heard.push("third");
      },
      (result: JoinResult) => {
        joins.push(`third ${result}`);
      },
    );

    expect(joins).toEqual(["first Joined", "second Joined", "third Joined"]);
    expect(socket.sent("ListenToModelEvent")).toHaveLength(1);

    socket.fire(INCIDENT_CREATE_ROOM, { modelId: "x" });
    expect(heard).toEqual(["first", "second", "third"]);

    stopFirst();
    stopFirst();
    stopThird();
    expect(socket.sent("StopListenToModelEvent")).toHaveLength(0);

    socket.fire(INCIDENT_CREATE_ROOM, { modelId: "y" });
    expect(heard).toEqual(["first", "second", "third", "second"]);

    stopSecond();
    expect(socket.sent("StopListenToModelEvent")).toEqual([
      {
        event: "StopListenToModelEvent",
        args: [
          {
            eventType: "Create",
            modelType: "Database",
            modelName: "Incident",
            tenantId: PROJECT_ID,
          },
        ],
      },
    ]);
    expect(socket.listenerCount(INCIDENT_CREATE_ROOM)).toBe(0);

    // Listening again asks again.
    client.listenToModelEvent(INCIDENT_CREATES, () => {});
    expect(socket.sent("ListenToModelEvent")).toHaveLength(2);
  });

  test("a refused join is heard, and asked again by the next listener", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    const joins: Array<JoinResult> = [];
    const onJoin: (result: JoinResult) => void = (result: JoinResult) => {
      joins.push(result);
    };

    client.listenToModelEvent(INCIDENT_CREATES, () => {}, onJoin);
    const socket: FakeSocket = socketOf(opened);

    socket.open();
    socket.answerJoin(0, { outcome: "NotAuthorized" });

    client.listenToModelEvent(INCIDENT_CREATES, () => {}, onJoin);
    socket.answerJoin(1, null);

    client.listenToModelEvent(INCIDENT_CREATES, () => {}, onJoin);
    socket.answerJoin(2, { outcome: 403 });

    expect(socket.sent("ListenToModelEvent")).toHaveLength(3);
    expect(joins).toEqual([
      "NotAuthorized",
      // An answer that names no outcome is a failure.
      "Failed",
      "Failed",
      "Failed",
      "Failed",
      "Failed",
    ]);
  });

  test("a join not answered in time is NoAnswer, and its late answer is not heard", () => {
    const { factory, opened } = fakeFactory();
    const joins: Array<JoinResult> = [];

    new RealtimeClient({
      url: URL,
      socketFactory: factory,
      joinAnswerTimeoutInMs: 500,
    }).listenToModelEvent(
      INCIDENT_CREATES,
      () => {},
      (result: JoinResult) => {
        joins.push(result);
      },
    );
    const socket: FakeSocket = socketOf(opened);

    socket.open();
    jest.advanceTimersByTime(499);
    expect(joins).toEqual([]);

    jest.advanceTimersByTime(1);
    expect(joins).toEqual(["NoAnswer"]);

    socket.answerJoin(0, { outcome: "Joined" });
    expect(joins).toEqual(["NoAnswer"]);
  });

  test("waits ten seconds for an answer when not told otherwise; an answer in time stops the wait", () => {
    const { factory, opened } = fakeFactory();
    const joins: Array<string> = [];
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });

    client.listenToModelEvent(
      INCIDENT_CREATES,
      () => {},
      (result: JoinResult) => {
        joins.push(`incident ${result}`);
      },
    );
    client.listenToProjectUsage(
      PROJECT_ID,
      () => {},
      (result: JoinResult) => {
        joins.push(`usage ${result}`);
      },
    );
    const socket: FakeSocket = socketOf(opened);

    socket.open();
    socket.answerJoin(1, { outcome: "Joined" });
    jest.advanceTimersByTime(JOIN_ANSWER_TIMEOUT_IN_MS);

    expect(JOIN_ANSWER_TIMEOUT_IN_MS).toBe(10000);
    expect(joins).toEqual(["usage Joined", "incident NoAnswer"]);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("joins every room again on a reconnect; an answer to a join from before it is not heard", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    const joins: Array<JoinResult> = [];
    const onJoin: (result: JoinResult) => void = (result: JoinResult) => {
      joins.push(result);
    };

    client.listenToModelEvent(INCIDENT_CREATES, () => {}, onJoin);
    client.listenToProjectUsage(PROJECT_ID, () => {});
    const socket: FakeSocket = socketOf(opened);

    socket.open();
    // The connection dropped before the server answered, and came back: the server forgot its rooms.
    socket.open();
    expect(socket.sent("ListenToModelEvent")).toHaveLength(2);
    expect(socket.sent("ListenToProjectUsage")).toHaveLength(2);

    // The first connection's answer comes late.
    socket.answerJoin(0, { outcome: "NotAuthorized" });
    expect(joins).toEqual([]);

    socket.answerJoin(2, { outcome: "Joined" });
    expect(joins).toEqual(["Joined"]);

    // Still joined: a new listener asks nothing.
    client.listenToModelEvent(INCIDENT_CREATES, () => {}, onJoin);
    expect(joins).toEqual(["Joined", "Joined"]);
    expect(socket.sent("ListenToModelEvent")).toHaveLength(2);

    // The first connection's waits run out unheard; the usage room's second is not answered either.
    jest.advanceTimersByTime(JOIN_ANSWER_TIMEOUT_IN_MS);
    expect(joins).toEqual(["Joined", "Joined"]);
    expect(jest.getTimerCount()).toBe(0);

    client.listenToProjectUsage(PROJECT_ID, () => {});
    expect(socket.sent("ListenToProjectUsage")).toHaveLength(3);
  });

  test("leaving while disconnected asks nothing; the reconnect joins only the rooms still listened to", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });

    const stop: () => void = client.listenToModelEvent(
      INCIDENT_CREATES,
      () => {},
    );
    client.listenToProjectUsage(PROJECT_ID, () => {});
    const socket: FakeSocket = socketOf(opened);

    stop();
    socket.open();

    expect(
      socket.emitted.map((emitted: Emitted) => {
        return emitted.event;
      }),
    ).toEqual(["ListenToProjectUsage"]);
  });

  describe("what the server says of the session", () => {
    function joinedClient(): {
      client: RealtimeClient;
      socket: FakeSocket;
      opened: Array<Opened>;
    } {
      const { factory, opened } = fakeFactory();
      const client: RealtimeClient = new RealtimeClient({
        url: URL,
        socketFactory: factory,
      });

      client.listenToModelEvent(INCIDENT_CREATES, () => {});
      client.listenToModelEvent(
        { ...INCIDENT_CREATES, projectId: OTHER_PROJECT_ID },
        () => {},
      );
      const socket: FakeSocket = socketOf(opened);

      socket.open();
      socket.answerJoin(0, { outcome: "Joined" });
      socket.answerJoin(1, { outcome: "Joined" });

      return { client: client, socket: socket, opened: opened };
    }

    // Listens to both projects' rooms again: the rooms the socket is no longer in are asked again.
    function rejoined(
      client: RealtimeClient,
      socket: FakeSocket,
    ): Array<unknown> {
      const before: number = socket.sent("ListenToModelEvent").length;

      client.listenToModelEvent(INCIDENT_CREATES, () => {});
      client.listenToModelEvent(
        { ...INCIDENT_CREATES, projectId: OTHER_PROJECT_ID },
        () => {},
      );

      return socket
        .sent("ListenToModelEvent")
        .slice(before)
        .map((emitted: Emitted) => {
          return (emitted.args[0] as Record<string, unknown>)["tenantId"];
        });
    }

    test("a session ended is heard, and every room is asked for again", () => {
      const { client, socket } = joinedClient();
      const heard: Array<SessionEvent> = [];

      client.onSessionEvent("AuthenticationRequired", (event: SessionEvent) => {
        heard.push(event);
      });
      socket.fire("AuthenticationRequired", {});

      expect(heard).toEqual([{}]);
      expect(rejoined(client, socket)).toEqual([PROJECT_ID, OTHER_PROJECT_ID]);
    });

    test("a refused request of a project is heard with it, and the rooms joined stay joined", () => {
      const { client, socket } = joinedClient();
      const heard: Array<SessionEvent> = [];

      client.onSessionEvent("AuthenticationRequired", (event: SessionEvent) => {
        heard.push(event);
      });
      socket.fire("AuthenticationRequired", {
        eventType: "Create",
        tenantId: PROJECT_ID,
      });

      expect(heard).toEqual([{ tenantId: PROJECT_ID }]);
      expect(rejoined(client, socket)).toEqual([]);
    });

    test("a project's rooms left, or its SSO sign-in needed: that project's rooms are asked for again", () => {
      const { client, socket } = joinedClient();
      const heard: Array<string> = [];

      client.onSessionEvent("ProjectRoomsLeft", (event: SessionEvent) => {
        heard.push(`left ${event.tenantId}`);
      });
      client.onSessionEvent(
        "SsoAuthorizationRequired",
        (event: SessionEvent) => {
          heard.push(`sso ${event.tenantId}`);
        },
      );

      socket.fire("ProjectRoomsLeft", { tenantId: PROJECT_ID.toLowerCase() });
      expect(rejoined(client, socket)).toEqual([PROJECT_ID]);

      socket.answerJoin(2, { outcome: "Joined" });
      socket.fire("SsoAuthorizationRequired", { tenantId: OTHER_PROJECT_ID });
      expect(rejoined(client, socket)).toEqual([OTHER_PROJECT_ID]);

      // One that names no project leaves no room.
      socket.fire("ProjectRoomsLeft", { tenantId: "" });
      socket.fire("ProjectRoomsLeft");
      expect(rejoined(client, socket)).toEqual([]);
      expect(heard).toEqual([
        `left ${PROJECT_ID.toLowerCase()}`,
        `sso ${OTHER_PROJECT_ID}`,
        "left undefined",
        "left undefined",
      ]);
    });

    test("a project's rooms are asked for again though nobody listens to the session", () => {
      const { client, socket } = joinedClient();

      socket.fire("ProjectRoomsLeft", { tenantId: OTHER_PROJECT_ID });

      expect(rejoined(client, socket)).toEqual([OTHER_PROJECT_ID]);
    });

    test("a session expiring is heard; its rooms stay joined", () => {
      const { client, socket } = joinedClient();
      const heard: Array<SessionEvent> = [];

      const stop: () => void = client.onSessionEvent(
        "SessionExpiring",
        (event: SessionEvent) => {
          heard.push(event);
        },
      );
      socket.fire("SessionExpiring", "soon");
      stop();
      socket.fire("SessionExpiring", {});

      expect(heard).toEqual([{}]);
      expect(rejoined(client, socket)).toEqual([]);
    });

    test("listening to the session opens the socket", () => {
      const { factory, opened } = fakeFactory();
      const client: RealtimeClient = new RealtimeClient({
        url: URL,
        socketFactory: factory,
      });
      const heard: Array<SessionEvent> = [];

      client.onSessionEvent("SessionExpiring", (event: SessionEvent) => {
        heard.push(event);
      });
      client.onSessionEvent("SessionExpiring", (event: SessionEvent) => {
        heard.push(event);
      });

      expect(opened).toHaveLength(1);
      socketOf(opened).fire("SessionExpiring", { tenantId: PROJECT_ID });
      expect(heard).toEqual([
        { tenantId: PROJECT_ID },
        { tenantId: PROJECT_ID },
      ]);
    });
  });

  test("close disconnects and forgets everything; the next use opens a new socket", () => {
    const { factory, opened } = fakeFactory();
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
    });
    const heard: Array<SessionEvent> = [];

    client.close();
    expect(opened).toHaveLength(0);

    const stop: () => void = client.listenToModelEvent(
      INCIDENT_CREATES,
      () => {},
    );
    client.onSessionEvent("AuthenticationRequired", (event: SessionEvent) => {
      heard.push(event);
    });
    const first: FakeSocket = socketOf(opened);

    first.open();
    client.close();

    expect(first.disconnects).toBe(1);

    // A subscription made before the close leaves nothing.
    stop();
    expect(first.sent("StopListenToModelEvent")).toHaveLength(0);

    first.fire("AuthenticationRequired", {});
    expect(heard).toEqual([]);

    client.listenToProjectUsage(PROJECT_ID, () => {});
    client.onSessionEvent("AuthenticationRequired", (event: SessionEvent) => {
      heard.push(event);
    });
    expect(opened).toHaveLength(2);

    const second: FakeSocket = socketOf(opened, 1);

    second.open();
    expect(
      second.emitted.map((emitted: Emitted) => {
        return emitted.event;
      }),
    ).toEqual(["ListenToProjectUsage"]);

    // The closed socket is no longer the client's: what it says is not heard, and it joins nothing.
    first.open();
    first.fire("AuthenticationRequired", {});
    expect(first.sent("ListenToProjectUsage")).toHaveLength(0);
    expect(heard).toEqual([]);

    second.fire("AuthenticationRequired", {});
    expect(heard).toEqual([{}]);
  });

  test("socket.io-client's io opens the socket the client asks for", () => {
    jest.useRealTimers();

    const sockets: Array<Socket> = [];
    let disconnects: number = 0;
    const factory: SocketFactory = (
      url: string,
      options: RealtimeConnectionOptions,
    ): RealtimeSocket => {
      // autoConnect off: the test asks no server.
      const socket: Socket = io(url, { ...options, autoConnect: false });
      const disconnect: () => Socket = socket.disconnect.bind(socket);

      sockets.push(socket);
      socket.disconnect = (): Socket => {
        disconnects += 1;

        return disconnect();
      };

      return socket;
    };
    const client: RealtimeClient = new RealtimeClient({
      url: URL,
      socketFactory: factory,
      accessToken: "session-token",
    });

    client.listenToProjectUsage(PROJECT_ID, () => {});

    const socket: Socket | undefined = sockets[0];

    expect(socket?.connected).toBe(false);
    expect(socket?.io.opts.path).toBe("/realtime/socket");
    expect(socket?.io.opts.transports).toEqual(["websocket", "polling"]);
    expect(socket?.io.opts.extraHeaders).toEqual({
      Authorization: "Bearer session-token",
    });

    client.close();
    expect(disconnects).toBe(1);
    expect(socket?.disconnected).toBe(true);
    expect(sockets).toHaveLength(1);
  });
});
