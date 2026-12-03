import SecurityBlockEnforcement from "../../../Models/DatabaseModels/SecurityBlockEnforcement";
import SecurityBlockEnforcementService from "../../../Server/Services/SecurityBlockEnforcementService";
import ObjectID from "../../../Types/ObjectID";
import {
  SecurityBlockEnforcementState,
  getSecurityBlockEnforcementConfirmedAt,
} from "../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { jest } from "@jest/globals";

// One statement that confirmed many rows with no confirmation of their own at once.
export interface SecurityBlockConfirmationWrite {
  ids: Array<string>;
  confirmedAt: Date;
}

// A destination read back and found to hold its blocks (#12499): one call, as it was made.
export interface SecurityBlockDestinationConfirmationWrite {
  projectId: string;
  destinationKey: string;
  confirmedIds: Array<string>;
  confirmedAt: Date;
  // The rows whose own confirmation it cleared: Applied rows it did not find.
  clearedIds: Array<string>;
  // Whether the destination's confirmation moved: not within refreshInMs of the last.
  moved: boolean;
}

export interface SecurityBlockConfirmationsInMemory {
  // The statements of confirmByIds, one entry each, as they are made.
  rowWrites: Array<SecurityBlockConfirmationWrite>;
  // The calls of confirmDestination, one entry each, as they are made.
  destinationWrites: Array<SecurityBlockDestinationConfirmationWrite>;
  // The last of them, if any.
  lastDestinationWrite: () =>
    | SecurityBlockDestinationConfirmationWrite
    | undefined;
  // When each destination was last confirmed, by confirmationKey().
  destinations: Map<string, Date>;
  // A row's confirmation as a reader is given it: the later of its own and its destination's.
  confirmedAtOf: (row: SecurityBlockEnforcement | undefined) => Date | null;
  // The row as a reader reads it: a copy with that confirmation.
  asRead: (row: SecurityBlockEnforcement) => SecurityBlockEnforcement;
}

export function confirmationKey(
  projectId: ObjectID | string | undefined | null,
  destinationKey: string | undefined | null,
): string {
  return `${String(projectId || "").toLowerCase()}|${destinationKey || ""}`;
}

/*
 * The confirmations a reconciler pass writes (#12366, #12499), to rows a
 * test holds in memory by id, as the database writes them:
 *
 *   - confirmByIds: a row with no confirmation of its own, confirmed - only
 *     a row still Applied, and never back in time;
 *   - confirmDestination: every other Applied row of the destination has
 *     its own cleared, then the destination's confirmation moves, when it
 *     is refreshInMs or more after the one kept;
 *   - findDestinationConfirmations: a project's destinations' confirmations.
 *
 * And how a reader is given a row's confirmation (confirmedAtOf), as
 * SecurityBlockEnforcementService gives it on every read.
 */
export function confirmSecurityBlockRowsInMemory(
  rows: Map<string, SecurityBlockEnforcement>,
): SecurityBlockConfirmationsInMemory {
  const rowWrites: Array<SecurityBlockConfirmationWrite> = [];
  const destinationWrites: Array<SecurityBlockDestinationConfirmationWrite> =
    [];
  const destinations: Map<string, Date> = new Map();

  jest
    .spyOn(SecurityBlockEnforcementService, "confirmByIds")
    .mockImplementation((async (args: unknown): Promise<void> => {
      const data: { ids: Array<ObjectID>; confirmedAt: Date } = args as {
        ids: Array<ObjectID>;
        confirmedAt: Date;
      };

      rowWrites.push({
        ids: data.ids.map((id: ObjectID): string => {
          return id.toString();
        }),
        confirmedAt: data.confirmedAt,
      });

      for (const id of data.ids) {
        const row: SecurityBlockEnforcement | undefined = rows.get(
          id.toString(),
        );

        if (
          row &&
          row.state === SecurityBlockEnforcementState.Applied &&
          (!row.lastConfirmedAt ||
            new Date(row.lastConfirmedAt).getTime() <
              data.confirmedAt.getTime())
        ) {
          row.lastConfirmedAt = data.confirmedAt;
        }
      }
    }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "confirmDestination")
    .mockImplementation((async (args: unknown): Promise<void> => {
      const data: {
        projectId: ObjectID;
        destinationKey: string;
        confirmedIds: Array<ObjectID>;
        confirmedAt: Date;
        refreshInMs: number;
      } = args as {
        projectId: ObjectID;
        destinationKey: string;
        confirmedIds: Array<ObjectID>;
        confirmedAt: Date;
        refreshInMs: number;
      };
      const confirmedIds: Array<string> = data.confirmedIds.map(
        (id: ObjectID): string => {
          return id.toString();
        },
      );
      const clearedIds: Array<string> = [];

      for (const [id, row] of rows) {
        if (
          String(row.projectId || "").toLowerCase() ===
            data.projectId.toString().toLowerCase() &&
          row.destinationKey === data.destinationKey &&
          row.state === SecurityBlockEnforcementState.Applied &&
          row.lastConfirmedAt &&
          !confirmedIds.includes(id)
        ) {
          row.lastConfirmedAt = null as unknown as Date;
          clearedIds.push(id);
        }
      }

      const key: string = confirmationKey(data.projectId, data.destinationKey);
      const kept: Date | undefined = destinations.get(key);
      const moved: boolean =
        !kept ||
        kept.getTime() <= data.confirmedAt.getTime() - data.refreshInMs;

      if (moved) {
        destinations.set(key, data.confirmedAt);
      }

      destinationWrites.push({
        projectId: data.projectId.toString(),
        destinationKey: data.destinationKey,
        confirmedIds,
        confirmedAt: data.confirmedAt,
        clearedIds,
        moved,
      });
    }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "findDestinationConfirmations")
    .mockImplementation((async (
      projectId: unknown,
    ): Promise<Map<string, Date>> => {
      const prefix: string = confirmationKey(projectId as ObjectID, "");
      const found: Map<string, Date> = new Map();

      for (const [key, confirmedAt] of destinations) {
        if (key.startsWith(prefix)) {
          found.set(key.slice(prefix.length), confirmedAt);
        }
      }

      return found;
    }) as never);

  const confirmedAtOf: (
    row: SecurityBlockEnforcement | undefined,
  ) => Date | null = (
    row: SecurityBlockEnforcement | undefined,
  ): Date | null => {
    if (!row) {
      return null;
    }

    return getSecurityBlockEnforcementConfirmedAt({
      state: row.state,
      lastConfirmedAt: row.lastConfirmedAt,
      destinationConfirmedAt: destinations.get(
        confirmationKey(row.projectId, row.destinationKey),
      ),
    });
  };

  return {
    rowWrites,
    destinationWrites,
    lastDestinationWrite: ():
      | SecurityBlockDestinationConfirmationWrite
      | undefined => {
      return destinationWrites[destinationWrites.length - 1];
    },
    destinations,
    confirmedAtOf,
    asRead: (row: SecurityBlockEnforcement): SecurityBlockEnforcement => {
      const copy: SecurityBlockEnforcement = new SecurityBlockEnforcement();
      Object.assign(copy, row);
      copy.lastConfirmedAt = (confirmedAtOf(row) ||
        undefined) as unknown as Date;
      return copy;
    },
  };
}
