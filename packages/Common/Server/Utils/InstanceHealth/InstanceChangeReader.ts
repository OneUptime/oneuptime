import InstanceChangeEventService, {
  InstanceChangeEventRead,
} from "../../Services/InstanceChangeEventService";
import UserService from "../../Services/UserService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import User from "../../../Models/DatabaseModels/User";
import {
  getInstanceChangeNames,
  INSTANCE_CHANGE_SHORTLY_BEFORE_HOURS,
  InstanceChange,
  InstanceChangeField,
  InstanceChangeKind,
} from "../../../Types/InstallationHealth/InstanceChanges";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * READING WHAT CHANGED ON THIS SERVER (#12800), for OneUptime Health's
 * History, the card above it and the support bundle: the changes of a
 * window, and of the 2 hours before it, so a finding that began at its
 * start is shown with what changed just before.
 *
 * Who saved settings is named as the server knows them now - their name,
 * else their email - and only where asked: the support bundle, which
 * leaves the server, carries their id alone.
 */

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const readFields: (value: unknown) => Array<InstanceChangeField> = (
  value: unknown,
): Array<InstanceChangeField> => {
  if (!Array.isArray(value)) {
    return [];
  }

  const fields: Array<InstanceChangeField> = [];

  for (const item of value) {
    const name: string | null = readText((item as JSONObject)?.["name"]);

    if (!name) {
      continue;
    }

    fields.push({
      name: name,
      title: readText((item as JSONObject)?.["title"]) || name,
    });
  }

  return fields;
};

const isKind: (value: string) => value is InstanceChangeKind = (
  value: string,
): value is InstanceChangeKind => {
  return Object.values(InstanceChangeKind).includes(
    value as InstanceChangeKind,
  );
};

const toChange: (data: {
  event: InstanceChangeEventRead;
  actorName: string | null;
}) => InstanceChange | null = (data: {
  event: InstanceChangeEventRead;
  actorName: string | null;
}): InstanceChange | null => {
  const event: InstanceChangeEventRead = data.event;

  if (!isKind(event.kind)) {
    return null;
  }

  const migrations: Array<string> = Array.isArray(event.metadata["migrations"])
    ? getInstanceChangeNames(event.metadata["migrations"] as Array<unknown>)
    : [];
  const migrationCount: unknown = event.metadata["migrationCount"];

  return {
    id: event.id,
    kind: event.kind,
    at: event.occurredAt.toISOString(),
    appVersion: event.appVersion,
    role: readText(event.metadata["role"]),
    hostname: readText(event.metadata["hostname"]),
    fromVersion: readText(event.metadata["fromVersion"]),
    fields: readFields(event.metadata["fields"]),
    actorUserId: event.actorUserId,
    actorName: data.actorName,
    credential: readText(event.metadata["credential"]),
    migrations: migrations,
    migrationCount:
      typeof migrationCount === "number" && Number.isFinite(migrationCount)
        ? Math.max(Math.floor(migrationCount), migrations.length)
        : migrations.length,
    summary: event.summary,
  };
};

// The names of the people who made the changes, by id: none on failure.
const readActorNames: (
  userIds: Array<string>,
) => Promise<Map<string, string>> = async (
  userIds: Array<string>,
): Promise<Map<string, string>> => {
  const names: Map<string, string> = new Map<string, string>();

  if (userIds.length === 0) {
    return names;
  }

  try {
    const users: Array<User> = await UserService.findBy({
      query: {
        _id: QueryHelper.any(
          userIds.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        ),
      },
      select: {
        _id: true,
        name: true,
        email: true,
      },
      skip: 0,
      limit: userIds.length,
      props: {
        isRoot: true,
      },
    });

    for (const user of users) {
      const name: string =
        user.name?.toString() || user.email?.toString() || "";

      if (user.id && name) {
        names.set(user.id.toString(), name);
      }
    }
  } catch (error) {
    logger.warn(
      `OneUptime Health could not name who changed the server settings: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );
  }

  return names;
};

/*
 * The changes from 2 hours before `from` to `to`, newest first: none when
 * they cannot be read - a server whose record of changes is not there yet
 * still answers what needed attention.
 */
export async function readInstanceChanges(data: {
  from: Date;
  to: Date;
  withActorNames: boolean;
}): Promise<Array<InstanceChange>> {
  let events: Array<InstanceChangeEventRead> = [];

  try {
    events = await InstanceChangeEventService.readEvents({
      from: new Date(
        data.from.getTime() -
          INSTANCE_CHANGE_SHORTLY_BEFORE_HOURS * 60 * 60 * 1000,
      ),
      to: data.to,
    });
  } catch (error) {
    logger.warn(
      `OneUptime Health could not read what changed on this server: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );
    return [];
  }

  const actorNames: Map<string, string> = data.withActorNames
    ? await readActorNames(
        Array.from(
          new Set<string>(
            events
              .map((event: InstanceChangeEventRead): string | null => {
                return event.actorUserId;
              })
              .filter((id: string | null): id is string => {
                return Boolean(id);
              }),
          ),
        ),
      )
    : new Map<string, string>();

  return events
    .map((event: InstanceChangeEventRead): InstanceChange | null => {
      return toChange({
        event: event,
        actorName: event.actorUserId
          ? actorNames.get(event.actorUserId) || null
          : null,
      });
    })
    .filter((change: InstanceChange | null): change is InstanceChange => {
      return change !== null;
    });
}
