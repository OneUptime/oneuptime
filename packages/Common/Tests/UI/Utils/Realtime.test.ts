import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseType from "../../../Types/BaseDatabase/DatabaseType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import EventName from "../../../Types/Realtime/EventName";
import ListenToModelEventJSON from "../../../Types/Realtime/ListenToModelEventJSON";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import RealtimeUtil from "../../../Utils/Realtime";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Contract under test - the dashboard's realtime subscriptions surviving an
 * expired session.
 *
 * The server authorizes each subscription with the access-token cookie the
 * browser sent in the socket HANDSHAKE, and that cookie is never re-read for
 * the life of the connection. The access token lives 15 minutes; a dashboard
 * tab lives all day. So after 15 minutes every NEW subscription (switching
 * project re-subscribes the header counters; opening live logs; the AI chat)
 * was refused, silently, and refreshing the HTTP session did not help because
 * the socket still carried the old handshake.
 *
 * The client now keeps every subscription it holds, re-sends all of them on
 * every (re)connect, and answers the server's AuthenticationRequired by
 * refreshing the session and reconnecting - once per burst, never in a loop.
 */

type Listener = (...args: Array<unknown>) => void;

interface EmittedEvent {
  event: string;
  data: unknown;
  whileConnected: boolean;
}

// socket.io's acknowledgement under timeout(): an error, or the server's answer.
type Answer = (error: Error | null, answer?: unknown) => void;

// A join sent with an acknowledgement, waiting for the test to answer it.
interface WaitingJoin {
  event: string;
  data: unknown;
  answer: Answer;
}

/*
 * The room a join or a leave names, as the server names it from the request
 * (Server/Utils/Realtime); null for any other event.
 */
const roomNamedBy: (event: string, data: unknown) => string | null = (
  event: string,
  data: unknown,
): string | null => {
  const request: ListenToModelEventJSON = data as ListenToModelEventJSON;

  if (
    event === EventName.ListenToProjectUsage ||
    event === EventName.StopListenToProjectUsage
  ) {
    return RealtimeUtil.getProjectUsageRoomId(request.tenantId);
  }

  if (
    event === EventName.ListenToModalEvent ||
    event === EventName.StopListenToModelEvent
  ) {
    return request.modelId
      ? RealtimeUtil.getRecordRoomId(
          request.tenantId,
          request.modelName,
          request.modelId,
        )
      : RealtimeUtil.getRoomId(
          request.tenantId,
          request.modelName,
          request.eventType,
        );
  }

  return null;
};

/*
 * Just enough of a socket.io-client Socket. Like the real one it only says it
 * is connected once the server has accepted the connection, which the test
 * decides with acceptConnection().
 */
class FakeSocket {
  public connected: boolean = false;
  public emitted: Array<EmittedEvent> = [];
  public connectCalls: number = 0;
  public disconnectCalls: number = 0;
  private listeners: Map<string, Array<Listener>> = new Map();
  /*
   * The rooms the server holds this connection in, as the joins and leaves
   * it was sent say (#12410). The server lets go of them all with the
   * connection.
   */
  private roomsOnServer: Set<string> = new Set();

  public on(event: string, listener: Listener): FakeSocket {
    const existing: Array<Listener> = this.listeners.get(event) || [];
    existing.push(listener);
    this.listeners.set(event, existing);
    return this;
  }

  public off(event?: string, listener?: Listener): FakeSocket {
    if (!event) {
      this.listeners.clear();
      return this;
    }

    if (!listener) {
      this.listeners.delete(event);
      return this;
    }

    this.listeners.set(
      event,
      (this.listeners.get(event) || []).filter((existing: Listener) => {
        return existing !== listener;
      }),
    );
    return this;
  }

  /*
   * The joins the page asked the server to answer (#12589), oldest first. A
   * test answers them (answerJoins), or lets the time run out.
   */
  public waitingJoins: Array<WaitingJoin> = [];

  /*
   * socket.io's timeout(ms).emit(event, data, answer): the answer is called
   * with the server's reply, or with an error once `ms` passes without one.
   */
  public timeout(ms: number): {
    emit: (event: string, data: unknown, answer: Answer) => FakeSocket;
  } {
    return {
      emit: (event: string, data: unknown, answer: Answer): FakeSocket => {
        let settled: boolean = false;
        const settle: Answer = (error: Error | null, reply?: unknown): void => {
          if (settled) {
            return;
          }
          settled = true;
          answer(error, reply);
        };
        const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
          settle(new Error("operation has timed out"));
        }, ms);
        (timer as { unref?: () => void }).unref?.();

        this.waitingJoins.push({ event: event, data: data, answer: settle });
        return this.emit(event, data);
      },
    };
  }

  // Test side: the server answers every join waiting, with this outcome.
  public answerJoins(outcome: string): void {
    const waiting: Array<WaitingJoin> = this.waitingJoins;
    this.waitingJoins = [];

    for (const join of waiting) {
      join.answer(null, { outcome: outcome });
    }
  }

  public emit(event: string, data: unknown): FakeSocket {
    this.emitted.push({
      event: event,
      data: data,
      whileConnected: this.connected,
    });

    const room: string | null = this.connected
      ? roomNamedBy(event, data)
      : null;

    if (
      room &&
      (event === EventName.ListenToModalEvent ||
        event === EventName.ListenToProjectUsage)
    ) {
      this.roomsOnServer.add(room);
    } else if (room) {
      this.roomsOnServer.delete(room);
    }

    return this;
  }

  public connect(): FakeSocket {
    this.connectCalls++;
    return this;
  }

  public disconnect(): FakeSocket {
    this.disconnectCalls++;
    this.connected = false;
    this.roomsOnServer.clear();
    return this;
  }

  // Test side: the rooms the server holds the connection in, by name.
  public serverRooms(): Array<string> {
    return Array.from(this.roomsOnServer).sort();
  }

  // Test side: each leave the page asked for, in order.
  public leaveRequests(): Array<{ event: string; data: unknown }> {
    return this.emitted
      .filter((emitted: EmittedEvent) => {
        return (
          emitted.event === EventName.StopListenToModelEvent ||
          emitted.event === EventName.StopListenToProjectUsage
        );
      })
      .map((emitted: EmittedEvent) => {
        return { event: emitted.event, data: emitted.data };
      });
  }

  // Test side: the server accepted a (re)connection.
  public acceptConnection(): void {
    this.connected = true;
    this.deliver("connect");
  }

  // Test side: the server sent an event to this socket.
  public deliver(event: string, payload?: unknown): void {
    for (const listener of [...(this.listeners.get(event) || [])]) {
      listener(payload);
    }
  }

  public listenerCount(event: string): number {
    return (this.listeners.get(event) || []).length;
  }

  public listenRequests(): Array<ListenToModelEventJSON> {
    return this.emitted
      .filter((emitted: EmittedEvent) => {
        return emitted.event === EventName.ListenToModalEvent;
      })
      .map((emitted: EmittedEvent) => {
        return emitted.data as ListenToModelEventJSON;
      });
  }

  public clearEmitted(): void {
    this.emitted = [];
  }
}

let mockSocket: FakeSocket = new FakeSocket();
let mockSocketsCreated: number = 0;
// What each socket was opened with: its URL, then its options.
let mockSocketArguments: Array<Array<unknown>> = [];

jest.mock("socket.io-client", () => {
  return {
    __esModule: true,
    default: (...args: Array<unknown>): FakeSocket => {
      mockSocketsCreated++;
      mockSocketArguments.push(args);
      return mockSocket;
    },
  };
});

type RealtimeClass = typeof import("../../../UI/Utils/Realtime").default;
type APIClass = typeof import("../../../UI/Utils/API/API").default;

interface LoadedModules {
  Realtime: RealtimeClass;
  refreshSession: jest.Mock<Promise<boolean>, []>;
}

/*
 * Realtime keeps its socket and registry in static fields, so every test loads
 * a fresh copy of it (and of BaseAPI, whose refreshSession it calls).
 */
type LoadModulesFunction = () => Promise<LoadedModules>;

const loadModules: LoadModulesFunction = async (): Promise<LoadedModules> => {
  const { default: Realtime } = await import("../../../UI/Utils/Realtime");
  const { default: API } = await import("../../../UI/Utils/API/API");

  const refreshSession: jest.Mock<Promise<boolean>, []> = jest.fn<
    Promise<boolean>,
    []
  >();

  refreshSession.mockResolvedValue(true);

  jest
    .spyOn(API as APIClass, "refreshSession")
    .mockImplementation(refreshSession);

  return { Realtime, refreshSession };
};

// Lets the recovery's awaited refresh run to completion under fake timers.
type FlushMicrotasksFunction = () => Promise<void>;

const flushMicrotasks: FlushMicrotasksFunction = async (): Promise<void> => {
  for (let i: number = 0; i < 10; i++) {
    await Promise.resolve();
  }
};

// Lets the recovery's awaited refresh (a resolved mock) run to completion.
type FlushFunction = () => Promise<void>;

const flush: FlushFunction = async (): Promise<void> => {
  for (let i: number = 0; i < 5; i++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }
};

const TENANT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const OTHER_TENANT_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const MODEL_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

/*
 * Realtime only reads a model type's table name, the name the server knows
 * it by, so a class with a table name stands in for the real (and heavy)
 * models. Each class is named as a minified build leaves it, "e": a read of
 * a class's own name would ask for, and listen in, the wrong room (#12419).
 */
type StandInFunction = <Model>(tableName: string) => { new (): Model };

const standIn: StandInFunction = <Model>(
  tableName: string,
): { new (): Model } => {
  const modelType: { new (): { tableName: string } } = class {
    public tableName: string = tableName;
  };

  Object.defineProperty(modelType, "name", { value: "e" });

  return modelType as unknown as { new (): Model };
};

const Incident: { new (): BaseModel } = standIn<BaseModel>("Incident");
const Alert: { new (): BaseModel } = standIn<BaseModel>("Alert");
const Log: { new (): AnalyticsBaseModel } = standIn<AnalyticsBaseModel>("Log");

type RequestForFunction = (
  modelName: string,
  eventType: ModelEventType,
  tenantId?: ObjectID,
  modelType?: DatabaseType,
) => ListenToModelEventJSON;

const requestFor: RequestForFunction = (
  modelName: string,
  eventType: ModelEventType,
  tenantId: ObjectID = TENANT_ID,
  modelType: DatabaseType = DatabaseType.Database,
): ListenToModelEventJSON => {
  return {
    eventType: eventType,
    modelType: modelType,
    modelName: modelName,
    tenantId: tenantId.toString(),
  };
};

describe("Realtime (UI) subscriptions", () => {
  let Realtime: RealtimeClass;
  let refreshSession: jest.Mock<Promise<boolean>, []>;

  beforeEach(async () => {
    jest.resetModules();
    mockSocket = new FakeSocket();
    mockSocketsCreated = 0;
    mockSocketArguments = [];

    const loaded: LoadedModules = await loadModules();
    Realtime = loaded.Realtime;
    refreshSession = loaded.refreshSession;
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  describe("subscribing", () => {
    test("asks the server for the room right away when the socket is connected, and delivers the room's events", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const received: Array<string> = [];

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        (modelId: ObjectID) => {
          received.push(modelId.toString());
        },
      );

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);

      mockSocket.deliver(
        RealtimeUtil.getRoomId(TENANT_ID, "Incident", ModelEventType.Create),
        { modelId: MODEL_ID },
      );

      expect(received).toEqual([MODEL_ID]);
    });

    test("a subscription made before the socket connects is sent once, on connect, and never while disconnected", () => {
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      /*
       * socket.io-client buffers what is emitted while disconnected and sends
       * it on connect, right before 'connect' fires. Emitting here as well as
       * re-sending on 'connect' would ask the server twice.
       */
      expect(mockSocket.emitted).toEqual([]);

      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);
      expect(mockSocketsCreated).toBe(1);
    });

    test("a subscription without a tenant is a no-op, as before", () => {
      const stop: () => void = Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: undefined as unknown as ObjectID,
        },
        () => {},
      );

      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([]);
      expect(() => {
        stop();
      }).not.toThrow();
    });

    test("a model is asked for and heard by its table's name, which the server names its rooms by, not by its class's (#12419)", () => {
      // The class is Log; its table, and so its rooms, LogItemV3.
      const LogItemV3: { new (): AnalyticsBaseModel } =
        standIn<AnalyticsBaseModel>("LogItemV3");
      Object.defineProperty(LogItemV3, "name", { value: "Log" });

      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToAnalyticsModelEvent(
        {
          modelType: LogItemV3,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      expect(mockSocket.listenRequests()).toEqual([
        requestFor(
          "LogItemV3",
          ModelEventType.Create,
          TENANT_ID,
          DatabaseType.AnalyticsDatabase,
        ),
      ]);
      expect(
        mockSocket.listenerCount(
          RealtimeUtil.getRoomId(TENANT_ID, "LogItemV3", ModelEventType.Create),
        ),
      ).toBe(1);
      expect(
        mockSocket.listenerCount(
          RealtimeUtil.getRoomId(TENANT_ID, "Log", ModelEventType.Create),
        ),
      ).toBe(0);
    });
  });

  /*
   * Every listener used to send a join, even when the socket was in the room
   * already, and each join cost the server a full decision of who may hear
   * it. The server now answers a join with its outcome when asked, and the
   * page asks for a room once while that answer is Joined (#12589).
   */
  describe("asking the server for a room once, however many parts listen there (#12589)", () => {
    const listen: (tenantId?: ObjectID) => () => void = (
      tenantId: ObjectID = TENANT_ID,
    ): (() => void) => {
      return Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: tenantId,
        },
        () => {},
      );
    };

    const connected: () => void = (): void => {
      Realtime.init();
      mockSocket.acceptConnection();
    };

    test("two listeners to one room ask once, and once it is answered Joined, a third asks nothing", () => {
      connected();
      const received: Array<string> = [];
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        (modelId: ObjectID) => {
          received.push(modelId.toString());
        },
      );
      listen();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);

      mockSocket.answerJoins("Joined");
      listen();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);

      // Each listener still hears the room.
      mockSocket.deliver(
        RealtimeUtil.getRoomId(TENANT_ID, "Incident", ModelEventType.Create),
        { modelId: MODEL_ID },
      );
      expect(received).toEqual([MODEL_ID]);
      expect(
        mockSocket.listenerCount(
          RealtimeUtil.getRoomId(TENANT_ID, "Incident", ModelEventType.Create),
        ),
      ).toBe(3);
    });

    test.each([
      "NotAuthorized",
      "Failed",
      "SsoRequired",
      "AuthenticationRequired",
      "InvalidRequest",
    ])(
      "a join answered %s is asked for again by the next listener",
      (outcome: string) => {
        connected();
        listen();
        mockSocket.answerJoins(outcome);
        listen();

        expect(mockSocket.listenRequests()).toEqual([
          requestFor("Incident", ModelEventType.Create),
          requestFor("Incident", ModelEventType.Create),
        ]);
      },
    );

    test("a server that answers nothing (an older release): once JOIN_ANSWER_TIMEOUT_IN_MS passes, the next listener asks again", () => {
      jest.useFakeTimers();
      connected();
      listen();
      listen();

      expect(mockSocket.listenRequests().length).toBe(1);

      jest.advanceTimersByTime(Realtime.JOIN_ANSWER_TIMEOUT_IN_MS);
      listen();

      expect(mockSocket.listenRequests().length).toBe(2);
    });

    test("a reconnect asks for every room again, once, and an answer from the connection before says nothing about the new one", () => {
      connected();
      listen();
      listen();
      const joinOfTheOldConnection: WaitingJoin = mockSocket.waitingJoins[0]!;
      mockSocket.clearEmitted();

      mockSocket.disconnect();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);

      // Joined, but on the old connection: the new one's join still decides.
      joinOfTheOldConnection.answer(null, { outcome: "Joined" });
      mockSocket.answerJoins("Failed");
      listen();

      expect(mockSocket.listenRequests().length).toBe(2);
    });

    test("a room left is asked for again by its next listener", () => {
      jest.useFakeTimers();
      connected();
      const stop: () => void = listen();
      mockSocket.answerJoins("Joined");

      stop();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);
      expect(mockSocket.leaveRequests().length).toBe(1);

      listen();

      expect(mockSocket.listenRequests().length).toBe(2);
    });

    test("the server says the socket left a project's rooms: their next listener asks again, and another project's does not", () => {
      connected();
      listen(TENANT_ID);
      listen(OTHER_TENANT_ID);
      mockSocket.answerJoins("Joined");
      mockSocket.clearEmitted();

      mockSocket.deliver(EventName.ProjectRoomsLeft, {
        tenantId: TENANT_ID.toString().toUpperCase(),
      });
      listen(TENANT_ID);
      listen(OTHER_TENANT_ID);

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create, TENANT_ID),
      ]);
    });

    test("a project that requires an SSO sign-in: its rooms are asked for again", () => {
      connected();
      listen(TENANT_ID);
      mockSocket.answerJoins("Joined");
      mockSocket.clearEmitted();

      mockSocket.deliver(EventName.SsoAuthorizationRequired, {
        tenantId: TENANT_ID.toString(),
      });
      listen(TENANT_ID);

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create, TENANT_ID),
      ]);
    });

    test("an ended session (the socket left every room): every room is asked for again", () => {
      connected();
      listen(TENANT_ID);
      mockSocket.answerJoins("Joined");
      mockSocket.clearEmitted();

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      listen(TENANT_ID);

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create, TENANT_ID),
      ]);
    });

    test("a project's usage room is asked for once too", () => {
      connected();
      Realtime.listenToProjectUsage(TENANT_ID, () => {});
      Realtime.listenToProjectUsage(TENANT_ID, () => {});
      mockSocket.answerJoins("Joined");
      Realtime.listenToProjectUsage(TENANT_ID, () => {});

      expect(
        mockSocket.emitted.filter((emitted: EmittedEvent): boolean => {
          return emitted.event === EventName.ListenToProjectUsage;
        }).length,
      ).toBe(1);
    });
  });

  /*
   * A page that shows one record (a task's conversation in Code) asks for
   * that record alone: the server sends every change of it to the record's
   * own room, and nothing of the model's other records.
   */
  describe("one record", () => {
    const RECORD_ID: ObjectID = new ObjectID(MODEL_ID);

    test("asks for the record's own room and hears every change of the record there - and nothing of the model's room", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const received: Array<string> = [];

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Update,
          tenantId: TENANT_ID,
          modelId: RECORD_ID,
        },
        (modelId: ObjectID) => {
          received.push(modelId.toString());
        },
      );

      expect(mockSocket.listenRequests()).toEqual([
        {
          ...requestFor("Incident", ModelEventType.Update),
          modelId: MODEL_ID,
        },
      ]);

      const recordRoom: string = RealtimeUtil.getRecordRoomId(
        TENANT_ID,
        "Incident",
        MODEL_ID,
      );

      // The room's name is the server's, whatever kind of change was asked for.
      expect(recordRoom).toBe(
        RealtimeUtil.getRoomId(
          TENANT_ID,
          "Incident",
          ModelEventType.Create,
          MODEL_ID,
        ),
      );

      mockSocket.deliver(
        RealtimeUtil.getRoomId(TENANT_ID, "Incident", ModelEventType.Update),
        { modelId: "cccccccc-cccc-4ccc-8ccc-cccccccccccc" },
      );
      mockSocket.deliver(recordRoom, { modelId: MODEL_ID });

      expect(received).toEqual([MODEL_ID]);
    });

    test("a record named in capitals is heard in its room, which names it as records are written", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let heard: number = 0;

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Update,
          tenantId: TENANT_ID,
          modelId: new ObjectID(MODEL_ID.toUpperCase()),
        },
        () => {
          heard++;
        },
      );

      mockSocket.deliver(
        RealtimeUtil.getRoomId(
          TENANT_ID,
          "Incident",
          ModelEventType.Create,
          MODEL_ID,
        ),
        { modelId: MODEL_ID },
      );

      expect(heard).toBe(1);
    });

    test("is asked for again on every reconnect, record and all, beside the model-wide subscriptions", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Update,
          tenantId: TENANT_ID,
          modelId: RECORD_ID,
        },
        () => {},
      );
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Update,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        {
          ...requestFor("Incident", ModelEventType.Update),
          modelId: MODEL_ID,
        },
        requestFor("Incident", ModelEventType.Update),
      ]);
    });

    test("stopping it removes its handler from the record's room only", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const recordRoom: string = RealtimeUtil.getRecordRoomId(
        TENANT_ID,
        "Incident",
        MODEL_ID,
      );

      let heard: number = 0;

      const stop: () => void = Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Update,
          tenantId: TENANT_ID,
          modelId: RECORD_ID,
        },
        () => {
          heard++;
        },
      );

      expect(mockSocket.listenerCount(recordRoom)).toBe(1);

      stop();

      expect(mockSocket.listenerCount(recordRoom)).toBe(0);
      mockSocket.deliver(recordRoom, { modelId: MODEL_ID });
      expect(heard).toBe(0);

      // And it is not asked for again.
      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();
      expect(mockSocket.listenRequests()).toEqual([]);
    });

    test("an analytics record is asked for, and listened for, the same way", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToAnalyticsModelEvent(
        {
          modelType: Log,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
          modelId: RECORD_ID,
        },
        () => {},
      );

      expect(mockSocket.listenRequests()).toEqual([
        {
          ...requestFor(
            "Log",
            ModelEventType.Create,
            TENANT_ID,
            DatabaseType.AnalyticsDatabase,
          ),
          modelId: MODEL_ID,
        },
      ]);

      // On the room the server sends the record's changes to, and no other.
      expect(
        mockSocket.listenerCount(
          RealtimeUtil.getRecordRoomId(TENANT_ID, "Log", MODEL_ID),
        ),
      ).toBe(1);
      expect(
        mockSocket.listenerCount(
          RealtimeUtil.getRoomId(TENANT_ID, "Log", ModelEventType.Create),
        ),
      ).toBe(0);
    });
  });

  describe("reconnecting", () => {
    test("every registered subscription, database and analytics, is sent again on reconnect", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );
      Realtime.listenToModelEvent(
        {
          modelType: Alert,
          eventType: ModelEventType.Update,
          tenantId: TENANT_ID,
        },
        () => {},
      );
      Realtime.listenToAnalyticsModelEvent(
        {
          modelType: Log,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      // The server forgets a socket's rooms when the connection drops.
      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
        requestFor("Alert", ModelEventType.Update),
        requestFor(
          "Log",
          ModelEventType.Create,
          TENANT_ID,
          DatabaseType.AnalyticsDatabase,
        ),
      ]);
    });

    test("identical subscriptions from two callers are one request on reconnect, and both callers still get events", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let first: number = 0;
      let second: number = 0;

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {
          first++;
        },
      );
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {
          second++;
        },
      );

      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);

      mockSocket.deliver(
        RealtimeUtil.getRoomId(TENANT_ID, "Incident", ModelEventType.Create),
        { modelId: MODEL_ID },
      );

      expect(first).toBe(1);
      expect(second).toBe(1);
    });
  });

  describe("unsubscribing", () => {
    test("a stopped subscription is not sent again on reconnect (switching project drops the old project's rooms)", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const stopOldProject: () => void = Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      stopOldProject();

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: OTHER_TENANT_ID,
        },
        () => {},
      );

      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create, OTHER_TENANT_ID),
      ]);
    });

    test("stopping one subscription removes only its own handler, not another caller's on the same room", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const roomId: string = RealtimeUtil.getRoomId(
        TENANT_ID,
        "Incident",
        ModelEventType.Create,
      );

      let stopped: number = 0;
      let kept: number = 0;

      const stop: () => void = Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {
          stopped++;
        },
      );
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {
          kept++;
        },
      );

      stop();

      expect(mockSocket.listenerCount(roomId)).toBe(1);

      mockSocket.deliver(roomId, { modelId: MODEL_ID });

      expect(stopped).toBe(0);
      expect(kept).toBe(1);

      // And the one still held is still re-sent after a reconnect.
      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);
    });

    test("stopping twice is harmless", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const stop: () => void = Realtime.listenToAnalyticsModelEvent(
        {
          modelType: Log,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      stop();

      expect(() => {
        stop();
      }).not.toThrow();

      expect(
        mockSocket.listenerCount(
          RealtimeUtil.getRoomId(TENANT_ID, "Log", ModelEventType.Create),
        ),
      ).toBe(0);
    });
  });

  /*
   * #12410: once nothing on the page listens in a room, the server is asked
   * to leave it - ROOM_LEAVE_DELAY_IN_MS later, so a page that goes and
   * comes back keeps it. Before, the socket stayed in every room it had
   * joined until the connection was replaced (the session's renewal, every
   * 15 minutes), and each event of those rooms asked the server who may
   * read it for this page's person too.
   */
  describe("leaving a room nothing listens in (#12410)", () => {
    const INCIDENTS_CREATED: string = RealtimeUtil.getRoomId(
      TENANT_ID,
      "Incident",
      ModelEventType.Create,
    );

    type ListenFunction = (
      modelType?: { new (): BaseModel },
      eventType?: ModelEventType,
      modelId?: ObjectID,
    ) => () => void;

    const listen: ListenFunction = (
      modelType: { new (): BaseModel } = Incident,
      eventType: ModelEventType = ModelEventType.Create,
      modelId?: ObjectID,
    ): (() => void) => {
      return Realtime.listenToModelEvent(
        {
          modelType: modelType,
          eventType: eventType,
          tenantId: TENANT_ID,
          ...(modelId ? { modelId: modelId } : {}),
        },
        () => {},
      );
    };

    const eventsSent: () => Array<string> = (): Array<string> => {
      return mockSocket.emitted.map((emitted: EmittedEvent) => {
        return emitted.event;
      });
    };

    beforeEach(() => {
      jest.useFakeTimers();
    });

    test("two listeners to one room: it is left once, ROOM_LEAVE_DELAY_IN_MS after the last of them stopped", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const first: () => void = listen();
      const second: () => void = listen();

      expect(mockSocket.serverRooms()).toEqual([INCIDENTS_CREATED]);

      first();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS * 3);

      // The other listener still holds it.
      expect(mockSocket.leaveRequests()).toEqual([]);
      expect(mockSocket.serverRooms()).toEqual([INCIDENTS_CREATED]);

      second();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS - 1);

      expect(mockSocket.leaveRequests()).toEqual([]);

      jest.advanceTimersByTime(1);

      expect(mockSocket.leaveRequests()).toEqual([
        {
          event: EventName.StopListenToModelEvent,
          data: requestFor("Incident", ModelEventType.Create),
        },
      ]);
      expect(mockSocket.serverRooms()).toEqual([]);

      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS * 10);

      expect(mockSocket.leaveRequests()).toHaveLength(1);
    });

    test("a page that comes back within the delay keeps its room: nothing is left, and its own delay counts from when it stops", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      // A route change between pages of the same list, a component mounted twice.
      const stop: () => void = listen();

      stop();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS - 1);

      const again: () => void = listen();

      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS * 3);

      expect(mockSocket.leaveRequests()).toEqual([]);
      expect(mockSocket.serverRooms()).toEqual([INCIDENTS_CREATED]);

      again();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);

      expect(mockSocket.leaveRequests()).toHaveLength(1);
      expect(mockSocket.serverRooms()).toEqual([]);
    });

    test("a listener stopped twice asks for one leave", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const stop: () => void = listen();

      stop();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS / 2);
      stop();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS * 3);

      expect(mockSocket.leaveRequests()).toHaveLength(1);
    });

    test("each room is left as it was joined: a record's own, an analytics model's, a project's usage room", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const record: ObjectID = new ObjectID(MODEL_ID);
      const stops: Array<() => void> = [
        listen(Incident, ModelEventType.Update, record),
        Realtime.listenToAnalyticsModelEvent(
          {
            modelType: Log,
            eventType: ModelEventType.Create,
            tenantId: TENANT_ID,
          },
          () => {},
        ),
        Realtime.listenToProjectUsage(TENANT_ID, () => {}),
      ];

      expect(mockSocket.serverRooms()).toEqual(
        [
          RealtimeUtil.getRecordRoomId(TENANT_ID, "Incident", record),
          RealtimeUtil.getRoomId(TENANT_ID, "Log", ModelEventType.Create),
          RealtimeUtil.getProjectUsageRoomId(TENANT_ID),
        ].sort(),
      );

      for (const stop of stops) {
        stop();
      }

      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);

      expect(mockSocket.leaveRequests()).toEqual([
        {
          event: EventName.StopListenToModelEvent,
          data: {
            ...requestFor("Incident", ModelEventType.Update),
            modelId: MODEL_ID,
          },
        },
        {
          event: EventName.StopListenToModelEvent,
          data: requestFor(
            "Log",
            ModelEventType.Create,
            TENANT_ID,
            DatabaseType.AnalyticsDatabase,
          ),
        },
        {
          event: EventName.StopListenToProjectUsage,
          data: { tenantId: TENANT_ID.toString() },
        },
      ]);
      expect(mockSocket.serverRooms()).toEqual([]);
    });

    test("a room listened to again after it was left is joined again, after the leave", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const stop: () => void = listen();

      stop();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);
      listen();

      expect(eventsSent()).toEqual([
        EventName.ListenToModalEvent,
        EventName.StopListenToModelEvent,
        EventName.ListenToModalEvent,
      ]);
      expect(mockSocket.serverRooms()).toEqual([INCIDENTS_CREATED]);
    });

    test("a reconnect within the delay: the new connection is in no room, so nothing is left, and the room is not joined again", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const stop: () => void = listen();

      stop();
      mockSocket.disconnect();
      mockSocket.acceptConnection();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS * 3);

      expect(eventsSent()).toEqual([EventName.ListenToModalEvent]);
      expect(mockSocket.serverRooms()).toEqual([]);
    });

    test("disconnected when the delay runs out: nothing is sent, then or once it reconnects", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const stop: () => void = listen();

      stop();
      mockSocket.disconnect();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);

      // socket.io would have kept it, and sent it once connected again.
      expect(
        mockSocket.emitted.filter((emitted: EmittedEvent) => {
          return !emitted.whileConnected;
        }),
      ).toEqual([]);

      mockSocket.acceptConnection();

      expect(eventsSent()).toEqual([EventName.ListenToModalEvent]);
      expect(mockSocket.serverRooms()).toEqual([]);
    });

    test("a listener that stops before the socket ever connects: nothing is sent for it at all", () => {
      const stop: () => void = listen();

      stop();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);
      mockSocket.acceptConnection();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);

      expect(mockSocket.emitted).toEqual([]);
    });

    /*
     * The tab of someone at work: the header listens for as long as it is
     * open, and each page they go to listens to a live list - its model's
     * creates, updates and deletes (ModelTable/UseLiveRows) - and to one
     * record. Before #12410 its socket ended in every room it had joined.
     */
    test("fifty pages in one tab: the socket is in the rooms of the page on screen and the header's - and, for ROOM_LEAVE_DELAY_IN_MS, the page before's - never more", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToProjectUsage(TENANT_ID, () => {});
      listen(Incident, ModelEventType.Create);

      const headerRooms: Array<string> = mockSocket.serverRooms();

      expect(headerRooms).toHaveLength(2);

      interface OpenPage {
        rooms: Array<string>;
        close: () => void;
      }

      const openPage: (index: number) => OpenPage = (
        index: number,
      ): OpenPage => {
        const modelType: { new (): BaseModel } =
          index % 2 === 0 ? Incident : Alert;
        const record: ObjectID = new ObjectID(
          `00000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
        );
        const stops: Array<() => void> = [
          listen(modelType, ModelEventType.Create),
          listen(modelType, ModelEventType.Update),
          listen(modelType, ModelEventType.Delete),
          listen(modelType, ModelEventType.Update, record),
        ];

        return {
          rooms: [
            ...[
              ModelEventType.Create,
              ModelEventType.Update,
              ModelEventType.Delete,
            ].map((eventType: ModelEventType): string => {
              return RealtimeUtil.getRoomId(
                TENANT_ID,
                new modelType().tableName as string,
                eventType,
              );
            }),
            RealtimeUtil.getRecordRoomId(
              TENANT_ID,
              new modelType().tableName as string,
              record,
            ),
          ],
          close: (): void => {
            for (const stop of stops) {
              stop();
            }
          },
        };
      };

      const onScreen: (page: OpenPage) => Array<string> = (
        page: OpenPage,
      ): Array<string> => {
        return Array.from(new Set([...headerRooms, ...page.rooms])).sort();
      };

      let page: OpenPage = openPage(0);
      let mostRooms: number = mockSocket.serverRooms().length;

      for (let index: number = 1; index < 50; index++) {
        // A minute on the page, then on to the next.
        jest.advanceTimersByTime(60 * 1000);

        expect(mockSocket.serverRooms()).toEqual(onScreen(page));

        page.close();
        page = openPage(index);
        mostRooms = Math.max(mostRooms, mockSocket.serverRooms().length);
      }

      jest.advanceTimersByTime(60 * 1000);

      expect(mockSocket.serverRooms()).toEqual(onScreen(page));
      expect(mostRooms).toBeLessThanOrEqual(headerRooms.length + 2 * 4);

      /*
       * What it used to end in: every room it joined - the header's, both
       * models' three, and fifty records'.
       */
      const joined: Set<string | null> = new Set(
        mockSocket.emitted
          .filter((emitted: EmittedEvent) => {
            return (
              emitted.event === EventName.ListenToModalEvent ||
              emitted.event === EventName.ListenToProjectUsage
            );
          })
          .map((emitted: EmittedEvent) => {
            return roomNamedBy(emitted.event, emitted.data);
          }),
      );

      expect(joined.size).toBe(1 + 2 * 3 + 50);

      page.close();
      jest.advanceTimersByTime(Realtime.ROOM_LEAVE_DELAY_IN_MS);

      expect(mockSocket.serverRooms()).toEqual(headerRooms);
    });
  });

  /*
   * #8626: the products menu hears that what a project uses changed, on
   * the same connection, in the project's usage room. The subscription is
   * kept and re-sent like every other, with its own join.
   */
  describe("a project's usage room", () => {
    const usageRoom: string = RealtimeUtil.getProjectUsageRoomId(TENANT_ID);

    const usageRequests: () => Array<unknown> = (): Array<unknown> => {
      return mockSocket.emitted
        .filter((emitted: EmittedEvent): boolean => {
          return emitted.event === EventName.ListenToProjectUsage;
        })
        .map((emitted: EmittedEvent): unknown => {
          return emitted.data;
        });
    };

    test("asks to join it with the project alone, and hears each change there", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let heard: number = 0;
      Realtime.listenToProjectUsage(TENANT_ID, (): void => {
        heard++;
      });

      expect(usageRequests()).toEqual([{ tenantId: TENANT_ID.toString() }]);
      // Not a model's request: no model is asked for.
      expect(mockSocket.listenRequests()).toEqual([]);

      mockSocket.deliver(usageRoom, {});
      mockSocket.deliver(usageRoom, {});
      // Another project's room is another project's.
      mockSocket.deliver(
        RealtimeUtil.getProjectUsageRoomId(OTHER_TENANT_ID),
        {},
      );

      expect(heard).toBe(2);
    });

    test("the room is named as the server names it: the project's id first, in lower case", () => {
      expect(usageRoom).toBe(
        `${TENANT_ID.toString().toLowerCase()}-ProjectUsage`,
      );
      expect(
        RealtimeUtil.getProjectUsageRoomId(TENANT_ID.toString().toUpperCase()),
      ).toBe(usageRoom);
    });

    test("asked for before the socket connects: sent once, on connect", () => {
      Realtime.init();

      Realtime.listenToProjectUsage(TENANT_ID, (): void => {});
      expect(usageRequests()).toEqual([]);

      mockSocket.acceptConnection();

      expect(usageRequests()).toEqual([{ tenantId: TENANT_ID.toString() }]);
      expect(
        mockSocket.emitted.every((emitted: EmittedEvent): boolean => {
          return emitted.whileConnected;
        }),
      ).toBe(true);
    });

    test("asked for again on every reconnect, beside the model subscriptions, and once for two listeners", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let first: number = 0;
      let second: number = 0;
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );
      Realtime.listenToProjectUsage(TENANT_ID, (): void => {
        first++;
      });
      Realtime.listenToProjectUsage(TENANT_ID, (): void => {
        second++;
      });

      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(usageRequests()).toEqual([{ tenantId: TENANT_ID.toString() }]);
      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);

      mockSocket.deliver(usageRoom, {});
      expect([first, second]).toEqual([1, 1]);
    });

    test("stopping one listener leaves the other, and a stopped one is not asked for again", () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let kept: number = 0;
      let stopped: number = 0;
      Realtime.listenToProjectUsage(TENANT_ID, (): void => {
        kept++;
      });
      const stop: () => void = Realtime.listenToProjectUsage(
        OTHER_TENANT_ID,
        (): void => {
          stopped++;
        },
      );

      stop();
      stop();

      mockSocket.deliver(
        RealtimeUtil.getProjectUsageRoomId(OTHER_TENANT_ID),
        {},
      );
      mockSocket.deliver(usageRoom, {});
      expect([kept, stopped]).toEqual([1, 0]);

      mockSocket.disconnect();
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(usageRequests()).toEqual([{ tenantId: TENANT_ID.toString() }]);
    });

    test("a refused join is answered as a model's: the session refreshed, the connection made again, the room asked for again", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToProjectUsage(TENANT_ID, (): void => {});
      mockSocket.clearEmitted();

      mockSocket.deliver(EventName.AuthenticationRequired, {
        tenantId: TENANT_ID.toString(),
      });
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);
      expect(mockSocket.connectCalls).toBe(1);

      mockSocket.acceptConnection();
      expect(usageRequests()).toEqual([{ tenantId: TENANT_ID.toString() }]);
    });
  });

  describe("the server says the handshake's session is missing or expired", () => {
    type SubscribeHeaderCountersFunction = () => void;

    // What Header.tsx does on a project switch: several rooms at once.
    const subscribeHeaderCounters: SubscribeHeaderCountersFunction =
      (): void => {
        for (const eventType of [
          ModelEventType.Create,
          ModelEventType.Update,
          ModelEventType.Delete,
        ]) {
          Realtime.listenToModelEvent(
            {
              modelType: Incident,
              eventType: eventType,
              tenantId: TENANT_ID,
            },
            () => {},
          );
        }
      };

    type RejectAllFunction = () => void;

    const rejectAll: RejectAllFunction = (): void => {
      for (const request of mockSocket.listenRequests()) {
        mockSocket.deliver(EventName.AuthenticationRequired, request);
      }
    };

    test("a burst of refusals refreshes the session once and reconnects once, then re-sends every subscription", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      subscribeHeaderCounters();

      expect(mockSocket.listenRequests()).toHaveLength(3);

      rejectAll();

      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);
      expect(mockSocket.connectCalls).toBe(1);

      // The reconnect's handshake carries the refreshed cookie.
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
        requestFor("Incident", ModelEventType.Update),
        requestFor("Incident", ModelEventType.Delete),
      ]);
    });

    test("refusals that arrive while the refresh is still in flight do not start a second one", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let finishRefresh: (refreshed: boolean) => void = (): void => {};

      refreshSession.mockImplementation((): Promise<boolean> => {
        return new Promise<boolean>((resolve: (refreshed: boolean) => void) => {
          finishRefresh = resolve;
        });
      });

      subscribeHeaderCounters();

      mockSocket.deliver(
        EventName.AuthenticationRequired,
        requestFor("Incident", ModelEventType.Create),
      );

      await flush();

      mockSocket.deliver(
        EventName.AuthenticationRequired,
        requestFor("Incident", ModelEventType.Update),
      );

      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(0);

      finishRefresh(true);
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);
      expect(mockSocket.connectCalls).toBe(1);
    });

    test("a subscription made between the recovery's disconnect and the reconnect is sent once, after the reconnect", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      subscribeHeaderCounters();
      rejectAll();
      await flush();

      expect(mockSocket.connected).toBe(false);

      mockSocket.clearEmitted();

      Realtime.listenToModelEvent(
        {
          modelType: Alert,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      expect(mockSocket.emitted).toEqual([]);

      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
        requestFor("Incident", ModelEventType.Update),
        requestFor("Incident", ModelEventType.Delete),
        requestFor("Alert", ModelEventType.Create),
      ]);
      expect(
        mockSocket.emitted.every((emitted: EmittedEvent) => {
          return emitted.whileConnected;
        }),
      ).toBe(true);
    });

    test("does not reconnect when the refresh fails (there is no new cookie to reconnect with)", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockResolvedValue(false);

      subscribeHeaderCounters();
      rejectAll();

      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(0);
      expect(mockSocket.connectCalls).toBe(0);
    });

    test("does not reconnect, and does not reject, when the refresh throws", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockRejectedValue(new Error("Network Error"));

      subscribeHeaderCounters();
      rejectAll();

      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(0);
    });

    test("a server that keeps refusing after a successful refresh is not answered with a reconnect loop", async () => {
      const startedAt: number = 1_700_000_000_000;
      let now: number = startedAt;

      jest.spyOn(Date, "now").mockImplementation((): number => {
        return now;
      });

      Realtime.init();
      mockSocket.acceptConnection();

      subscribeHeaderCounters();
      rejectAll();
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);

      /*
       * The reconnect re-sends every subscription and the server refuses them
       * all again: the refresh did not reach the socket's cookie. Inside the
       * cool-down that is not answered.
       */
      now = startedAt + 1000;
      mockSocket.clearEmitted();
      mockSocket.acceptConnection();
      rejectAll();
      await flush();

      now = startedAt + Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS - 1;
      rejectAll();
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);

      // After the cool-down, a new refusal gets one more attempt.
      now = startedAt + Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS + 1;
      rejectAll();
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(2);
      expect(mockSocket.disconnectCalls).toBe(2);
    });

    test("a failed refresh also waits out the cool-down before the next attempt", async () => {
      const startedAt: number = 1_700_000_000_000;
      let now: number = startedAt;

      jest.spyOn(Date, "now").mockImplementation((): number => {
        return now;
      });

      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockResolvedValue(false);

      subscribeHeaderCounters();
      rejectAll();
      await flush();

      now = startedAt + 5000;
      rejectAll();
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
    });
  });

  /*
   * The server ends a socket's live updates when the session it joined with
   * ends - its access token expired, or it was signed out or revoked - and
   * says so with AuthenticationRequired and an empty payload. The client
   * answers it like a refusal: refresh, reconnect, and ask for every
   * subscription again; a session that cannot be refreshed sends the person
   * to sign in (the refresh does), and nothing reconnects.
   */
  describe("the server ends the socket's session", () => {
    test("the client refreshes, reconnects and asks for every subscription again", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);
      expect(mockSocket.connectCalls).toBe(1);

      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);
    });

    test("a session that cannot be refreshed (signed out, revoked) is not reconnected", async () => {
      Realtime.init();
      mockSocket.acceptConnection();
      refreshSession.mockResolvedValue(false);

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(0);
      expect(mockSocket.connectCalls).toBe(0);
    });

    test("an end with no payload at all is answered the same way", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      mockSocket.deliver(EventName.AuthenticationRequired);
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.connectCalls).toBe(1);
    });

    test("an end inside the cool-down is not let go: the page renews when the cool-down runs out", async () => {
      jest.useFakeTimers({ now: 1_700_000_000_000 });

      Realtime.init();
      mockSocket.acceptConnection();

      // A recovery a moment ago (a refused subscription, say).
      mockSocket.deliver(
        EventName.AuthenticationRequired,
        requestFor("Incident", ModelEventType.Create),
      );
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(1);

      mockSocket.acceptConnection();
      jest.advanceTimersByTime(30_000);

      // Signed out in another tab: the server ends this socket's session once.
      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(1);

      jest.advanceTimersByTime(
        Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS - 30_000,
      );
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(2);
      expect(mockSocket.connectCalls).toBe(2);
    });

    test("a refresh that did not happen (offline) is tried again, waiting longer each time, until it works", async () => {
      jest.useFakeTimers({ now: 1_700_000_000_000 });

      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockRejectedValue(new Error("Network Error"));

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.connectCalls).toBe(0);

      // First retry after the cool-down.
      jest.advanceTimersByTime(Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS);
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(2);

      // The next one waits twice as long.
      jest.advanceTimersByTime(
        Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS * 2 - 1,
      );
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(2);

      refreshSession.mockResolvedValue(true);

      jest.advanceTimersByTime(1);
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(3);
      expect(mockSocket.disconnectCalls).toBe(1);
      expect(mockSocket.connectCalls).toBe(1);

      // Renewed: nothing more is tried.
      jest.advanceTimersByTime(Realtime.MAX_AUTHENTICATION_RETRY_DELAY_IN_MS);
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(3);
    });

    test("the wait between attempts that fail stops growing at MAX_AUTHENTICATION_RETRY_DELAY_IN_MS", async () => {
      jest.useFakeTimers({ now: 1_700_000_000_000 });

      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockResolvedValue(false);

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flushMicrotasks();

      for (let attempt: number = 0; attempt < 12; attempt++) {
        jest.advanceTimersByTime(Realtime.MAX_AUTHENTICATION_RETRY_DELAY_IN_MS);
        await flushMicrotasks();
      }

      // One attempt at the start and one per longest wait once it is reached.
      expect(refreshSession.mock.calls.length).toBeGreaterThanOrEqual(10);

      const callsBefore: number = refreshSession.mock.calls.length;

      jest.advanceTimersByTime(Realtime.MAX_AUTHENTICATION_RETRY_DELAY_IN_MS);
      await flushMicrotasks();

      expect(refreshSession.mock.calls.length).toBe(callsBefore + 1);
    });
  });

  /*
   * A minute before the access token the socket joined with expires, the
   * server asks the page to renew (SessionExpiring). The page refreshes and
   * reconnects while the old socket still hears, so its live updates carry
   * on without a break.
   */
  describe("the server says the socket's access token expires soon", () => {
    test("the page refreshes, reconnects and asks for every subscription again", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      mockSocket.deliver(EventName.SessionExpiring, {});
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.disconnectCalls).toBe(1);
      expect(mockSocket.connectCalls).toBe(1);

      mockSocket.clearEmitted();
      mockSocket.acceptConnection();

      expect(mockSocket.listenRequests()).toEqual([
        requestFor("Incident", ModelEventType.Create),
      ]);
    });

    test("a notice that arrives while a recovery is in flight starts nothing more", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      let finishRefresh: (refreshed: boolean) => void = (): void => {};

      refreshSession.mockImplementation((): Promise<boolean> => {
        return new Promise<boolean>((resolve: (refreshed: boolean) => void) => {
          finishRefresh = resolve;
        });
      });

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flush();

      mockSocket.deliver(EventName.SessionExpiring, {});
      await flush();

      finishRefresh(true);
      await flush();

      expect(refreshSession).toHaveBeenCalledTimes(1);
      expect(mockSocket.connectCalls).toBe(1);
    });

    test("a notice while a long retry wait is pending brings the attempt forward to the cool-down", async () => {
      jest.useFakeTimers({ now: 1_700_000_000_000 });

      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockResolvedValue(false);

      // Three refreshes in a row that do not happen: the next waits 4 minutes.
      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flushMicrotasks();
      jest.advanceTimersByTime(Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS);
      await flushMicrotasks();
      jest.advanceTimersByTime(
        Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS * 2,
      );
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(3);

      refreshSession.mockResolvedValue(true);

      // The token expires in a minute: waiting 4 minutes would be too late.
      mockSocket.deliver(EventName.SessionExpiring, {});
      await flushMicrotasks();

      jest.advanceTimersByTime(Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS);
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(4);
      expect(mockSocket.connectCalls).toBe(1);
    });

    test("a refusal never pushes a waiting attempt back, or brings it forward", async () => {
      jest.useFakeTimers({ now: 1_700_000_000_000 });

      Realtime.init();
      mockSocket.acceptConnection();

      refreshSession.mockResolvedValue(false);

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flushMicrotasks();

      // A retry now waits for the cool-down.
      jest.advanceTimersByTime(10_000);

      mockSocket.deliver(
        EventName.AuthenticationRequired,
        requestFor("Incident", ModelEventType.Create),
      );
      await flushMicrotasks();

      jest.advanceTimersByTime(
        Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS - 10_000,
      );
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(2);
    });

    test("a notice inside the cool-down renews when the cool-down runs out", async () => {
      jest.useFakeTimers({ now: 1_700_000_000_000 });

      Realtime.init();
      mockSocket.acceptConnection();

      mockSocket.deliver(EventName.AuthenticationRequired, {});
      await flushMicrotasks();
      mockSocket.acceptConnection();

      jest.advanceTimersByTime(10_000);

      mockSocket.deliver(EventName.SessionExpiring, {});
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(1);

      jest.advanceTimersByTime(Realtime.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS);
      await flushMicrotasks();

      expect(refreshSession).toHaveBeenCalledTimes(2);
      expect(mockSocket.connectCalls).toBe(2);
    });
  });

  /*
   * A project that requires an SSO sign-in refuses the live updates of a
   * session without one, as it refuses its API requests, and says which
   * project. Whoever listens decides what the person sees; the socket
   * itself is fine, so nothing is refreshed or reconnected.
   */
  describe("the server says a project requires an SSO sign-in", () => {
    test("listeners hear which project, and the session is left alone", async () => {
      Realtime.init();
      mockSocket.acceptConnection();

      const heard: Array<string> = [];

      Realtime.listenForSsoAuthorizationRequired((tenantId: ObjectID): void => {
        heard.push(tenantId.toString());
      });

      mockSocket.deliver(
        EventName.SsoAuthorizationRequired,
        requestFor("Incident", ModelEventType.Create),
      );
      await flush();

      expect(heard).toEqual([TENANT_ID.toString()]);
      expect(refreshSession).not.toHaveBeenCalled();
      expect(mockSocket.disconnectCalls).toBe(0);
    });

    test("a listener that stopped hears nothing more, the others still do", () => {
      Realtime.init();

      const first: Array<string> = [];
      const second: Array<string> = [];

      const stopFirst: () => void = Realtime.listenForSsoAuthorizationRequired(
        (tenantId: ObjectID): void => {
          first.push(tenantId.toString());
        },
      );
      Realtime.listenForSsoAuthorizationRequired((tenantId: ObjectID): void => {
        second.push(tenantId.toString());
      });

      stopFirst();

      mockSocket.deliver(
        EventName.SsoAuthorizationRequired,
        requestFor("Incident", ModelEventType.Create, OTHER_TENANT_ID),
      );

      expect(first).toEqual([]);
      expect(second).toEqual([OTHER_TENANT_ID.toString()]);
    });

    test("a listener that throws does not keep the others from hearing it", () => {
      Realtime.init();

      const heard: Array<string> = [];

      Realtime.listenForSsoAuthorizationRequired((): void => {
        throw new Error("a listener failed");
      });
      Realtime.listenForSsoAuthorizationRequired((tenantId: ObjectID): void => {
        heard.push(tenantId.toString());
      });

      expect(() => {
        mockSocket.deliver(
          EventName.SsoAuthorizationRequired,
          requestFor("Incident", ModelEventType.Create),
        );
      }).not.toThrow();

      expect(heard).toEqual([TENANT_ID.toString()]);
    });

    test("a refusal that names no project is ignored", () => {
      Realtime.init();

      const heard: Array<string> = [];

      Realtime.listenForSsoAuthorizationRequired((tenantId: ObjectID): void => {
        heard.push(tenantId.toString());
      });

      mockSocket.deliver(EventName.SsoAuthorizationRequired);
      mockSocket.deliver(EventName.SsoAuthorizationRequired, {});
      mockSocket.deliver(EventName.SsoAuthorizationRequired, { tenantId: 42 });
      mockSocket.deliver(EventName.SsoAuthorizationRequired, { tenantId: "" });

      expect(heard).toEqual([]);
    });
  });

  /*
   * A part that only joins the connection the app opened - a side menu's
   * count (UseLiveCount) - asks LiveConnection for it rather than importing
   * Realtime, so a page that opens none (a status page) does not load
   * socket.io. Realtime hands itself over as it opens the connection.
   */
  describe("the connection, for a part that only joins an open one", () => {
    test("is there once the app opens it, and not before", async () => {
      const { getOpenLiveConnection } = await import(
        "../../../UI/Utils/LiveConnection"
      );

      expect(getOpenLiveConnection()).toBeNull();

      Realtime.init();

      expect(getOpenLiveConnection()).toBe(Realtime);
      expect(mockSocketsCreated).toBe(1);
    });

    test("a subscription that opens the connection hands it over too", async () => {
      const { getOpenLiveConnection } = await import(
        "../../../UI/Utils/LiveConnection"
      );

      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      expect(getOpenLiveConnection()).toBe(Realtime);
    });
  });

  /*
   * How the connection opens (#12173): straight over a WebSocket - one
   * request, after which the connection stays with the App server that
   * answered it - and over long-polling, tried at once, only where a
   * WebSocket cannot open. RealtimeConnectionAcrossAppServers.test.ts opens
   * real connections with these options across three App servers.
   */
  describe("how the connection opens (#12173)", () => {
    const OPENS_WITH: JSONObject = {
      path: "/realtime/socket",
      transports: ["websocket", "polling"],
      tryAllTransports: true,
    };

    test("on the realtime route, a WebSocket first, long-polling only when a WebSocket cannot open", () => {
      Realtime.init();

      expect(mockSocketArguments).toHaveLength(1);
      expect(mockSocketArguments[0]![1]).toEqual(OPENS_WITH);
    });

    test("a subscription that opens the connection opens it the same way", () => {
      Realtime.listenToModelEvent(
        {
          modelType: Incident,
          eventType: ModelEventType.Create,
          tenantId: TENANT_ID,
        },
        () => {},
      );

      expect(mockSocketArguments).toHaveLength(1);
      expect(mockSocketArguments[0]![1]).toEqual(OPENS_WITH);
    });

    test("each connection gets options of its own, as socket.io writes into those it is given", async () => {
      const { getRealtimeConnectionOptions } = await import(
        "../../../UI/Utils/RealtimeConnectionOptions"
      );

      const first: JSONObject = getRealtimeConnectionOptions() as JSONObject;
      first["path"] = "/socket.io";
      (first["transports"] as Array<string>).push("webtransport");

      expect(getRealtimeConnectionOptions()).toEqual(OPENS_WITH);
    });
  });
});
