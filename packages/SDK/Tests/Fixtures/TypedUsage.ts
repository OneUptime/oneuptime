import { io } from "socket.io-client";
import {
  AnalyticsModelDescriptor,
  AnyAnalyticsModelDescriptor,
  AnyDatabaseModelDescriptor,
  ANALYTICS_MODEL_DESCRIPTORS,
  DATABASE_MODEL_DESCRIPTORS,
  DatabaseModelDescriptor,
  Filter,
  Incident,
  IncidentColumn,
  IncidentDescriptor,
  IncidentRelation,
  ListResult,
  Log,
  LogColumn,
  LogDescriptor,
  ModelClient,
  ModelEvent,
  Monitor,
  MonitorDescriptor,
  OneUptimeClient,
  RealtimeClient,
  RealtimeConnectionOptions,
  RealtimeSocket,
  SocketFactory,
  User,
  UserDescriptor,
} from "../../src/index";

/*
 * How the SDK's types are meant to be used, as a program written against the
 * package would use them. GeneratedTypes.test.ts and `npm run compile`
 * compile it (nothing runs it): every line must compile but the one after
 * each @ts-expect-error, which must not.
 */

const PROJECT_ID: string = "6ee0a2a2-0b1f-4a8e-9b51-36c4a2d1e0a1";

// Every generated descriptor is its interface's.
export const incidentDescriptor: DatabaseModelDescriptor<
  Incident,
  IncidentColumn,
  IncidentRelation
> = IncidentDescriptor;
export const logDescriptor: AnalyticsModelDescriptor<Log, LogColumn> =
  LogDescriptor;
export const everyDatabaseModel: ReadonlyArray<AnyDatabaseModelDescriptor> =
  DATABASE_MODEL_DESCRIPTORS;
export const everyAnalyticsModel: ReadonlyArray<AnyAnalyticsModelDescriptor> =
  ANALYTICS_MODEL_DESCRIPTORS;

// A column's descriptor names its field's type.
export const titleType: "string" = IncidentDescriptor.columns.title.tsType;
export const declaredAtType: "Date" =
  IncidentDescriptor.columns.declaredAt.tsType;
export const descriptionIsNullable: true =
  IncidentDescriptor.columns.description.nullable;
export const timeType: "Date" = LogDescriptor.columns.time.tsType;
// @ts-expect-error A title is text.
export const wrongTitleType: "number" = IncidentDescriptor.columns.title.tsType;
export const labelsAreMany: "many-to-many" =
  IncidentDescriptor.relations.labels.type;
export const stateIsOne: "many-to-one" =
  IncidentDescriptor.relations.currentIncidentState.type;

// A record holds any of its fields, each of its type; related records are records of their models.
export const incident: Incident = {
  title: "Database down",
  declaredAt: new Date("2026-05-04T03:02:01.000Z"),
  projectId: PROJECT_ID,
  description: null,
  customFields: { owner: "payments", tier: 1 },
  currentIncidentState: { name: "Open", color: "#ff0000" },
  labels: [{ name: "database" }],
};

export const user: User = { email: "ada@oneuptime.com", password: "secret" };

export const wrongIncidents: Array<Incident> = [
  // @ts-expect-error A title is text.
  { title: 5 },
  // @ts-expect-error A title is never null.
  { title: null },
  // @ts-expect-error A date is a Date, not its text.
  { declaredAt: "2026-05-04" },
  // @ts-expect-error Labels are a list.
  { labels: { name: "database" } },
  // @ts-expect-error An incident's state is an incident state.
  { currentIncidentState: { email: "ada@oneuptime.com" } },
  // @ts-expect-error The model has no such field.
  { nope: true },
];

export async function useIncidents(client: OneUptimeClient): Promise<number> {
  const incidents: ModelClient<Incident, IncidentColumn, IncidentRelation> =
    client.model(IncidentDescriptor);

  const created: Incident = await incidents.create(incident, {
    miscDataProps: { notifySubscribers: false },
  });

  const list: ListResult<Incident> = await incidents.getList({
    query: {
      projectId: PROJECT_ID,
      title: Filter.search("database"),
      declaredAt: Filter.inBetween(new Date("2026-01-01"), new Date()),
      incidentNumber: Filter.greaterThan(10),
      description: Filter.isNull(),
      rootCause: null,
      isPrivate: false,
      labels: Filter.includes(["2d8e4b4f-8a54-4b6e-b0c8-8e46b2a1c3d5"]),
      owners: Filter.ownedBy({ me: true, myTeams: true }),
      linkedTo: Filter.linkedTo({ monitors: [PROJECT_ID] }),
      filterGroups: Filter.filterGroups([
        { title: "a" },
        { incidentNumber: Filter.lessThan(3), isPrivate: true },
      ]),
    },
    select: {
      title: true,
      declaredAt: true,
      currentIncidentState: { name: true, color: true },
      labels: true,
    },
    sort: { declaredAt: "DESC" },
    groupBy: { currentIncidentStateId: true },
    limit: 50,
    skip: 100,
    countUpTo: 1000,
    isMultiTenantRequest: true,
  });

  const titles: Array<string | undefined> = list.data.map(
    (record: Incident): string | undefined => {
      return record.title;
    },
  );

  const read: Incident | null = await incidents.getItem(created._id || "", {
    select: { title: true },
    projectId: PROJECT_ID,
  });

  await incidents.update(read?._id || "", { title: "Database back" });
  await incidents.delete(read?._id || "");

  await incidents.getList({
    // @ts-expect-error The model has no such column.
    query: { nope: "x" },
  });
  await incidents.getList({
    query: {
      // @ts-expect-error A number is not searched as text.
      incidentNumber: Filter.search("10"),
      // @ts-expect-error A date is compared with a Date.
      declaredAt: Filter.greaterThan("2026-01-01"),
      // @ts-expect-error A link is through one of the model's relations.
      linkedTo: Filter.linkedTo({ notARelation: [PROJECT_ID] }),
      // @ts-expect-error A group filters the model's own columns.
      filterGroups: Filter.filterGroups([{ nope: 1 }]),
    },
    // @ts-expect-error A field is selected with true.
    select: { title: false },
    // @ts-expect-error An order is ASC or DESC.
    sort: { title: "UP" },
  });
  // @ts-expect-error A record to create is a record of the model.
  await incidents.create({ title: 1 });

  const monitors: ModelClient<
    Monitor,
    keyof typeof MonitorDescriptor.columns,
    keyof typeof MonitorDescriptor.relations
  > = client.model(MonitorDescriptor);
  const users: ModelClient<
    User,
    keyof typeof UserDescriptor.columns,
    keyof typeof UserDescriptor.relations
  > = client.model(UserDescriptor);

  return (
    titles.length +
    (await monitors.count({ query: { name: Filter.startsWith("api") } })) +
    (await users.count())
  );
}

export async function useLogs(client: OneUptimeClient): Promise<number> {
  const logs: ModelClient<Log, LogColumn, never> =
    client.analyticsModel(LogDescriptor);

  await logs.create({
    projectId: PROJECT_ID,
    time: new Date(),
    body: "started",
    attributes: { "service.name": "api" },
  });

  const list: ListResult<Log> = await logs.getList({
    query: {
      time: Filter.greaterThan(new Date()),
      severityText: Filter.includes(["ERROR", "FATAL"]),
      attributes: { "service.name": "api" },
    },
    sort: { time: "DESC" },
  });

  // @ts-expect-error A ClickHouse model's records have no owners to filter by.
  await logs.count({ query: { owners: Filter.ownedBy({ me: true }) } });

  return list.count;
}

// socket.io-client's io is a socket factory as it is.
export const socketFactory: SocketFactory = (
  url: string,
  options: RealtimeConnectionOptions,
): RealtimeSocket => {
  return io(url, options);
};

export function useRealtime(realtime: RealtimeClient): Array<() => void> {
  const changed: Array<string> = [];

  return [
    realtime.listenToModelEvent(
      { model: IncidentDescriptor, eventType: "Create", projectId: PROJECT_ID },
      (event: ModelEvent): void => {
        changed.push(event.modelId);
      },
    ),
    realtime.listenToModelEvent(
      { model: LogDescriptor, eventType: "Create", projectId: PROJECT_ID },
      (): void => {},
    ),
    realtime.listenToProjectUsage(PROJECT_ID, (): void => {}),
    realtime.onSessionEvent("ProjectRoomsLeft", (): void => {}),
    realtime.listenToModelEvent(
      {
        model: IncidentDescriptor,
        // @ts-expect-error A change is a Create, an Update or a Delete.
        eventType: "Created",
        projectId: PROJECT_ID,
      },
      (): void => {},
    ),
    // @ts-expect-error The server says nothing of that name.
    realtime.onSessionEvent("ListenToModelEvent", (): void => {}),
  ];
}
