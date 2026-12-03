import SecurityBlockEnforcement from "../../../Models/DatabaseModels/SecurityBlockEnforcement";
import SecurityBlockEnforcementService from "../../../Server/Services/SecurityBlockEnforcementService";
import ObjectID from "../../../Types/ObjectID";
import { SecurityBlockEnforcementState } from "../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { jest } from "@jest/globals";

// One statement that confirmed many rows at once.
export interface SecurityBlockConfirmationWrite {
  ids: Array<string>;
  confirmedAt: Date;
}

/*
 * The confirmations a reconciler pass renews many rows at a time
 * (SecurityBlockEnforcementService.confirmByIds, #12366), written to rows a
 * test holds in memory by id, as the database writes them: only a row still
 * Applied, and never back in time. Returns the statements made, one entry
 * each, as they are made.
 */
export function confirmSecurityBlockRowsInMemory(
  rows: Map<string, SecurityBlockEnforcement>,
): Array<SecurityBlockConfirmationWrite> {
  const writes: Array<SecurityBlockConfirmationWrite> = [];

  jest
    .spyOn(SecurityBlockEnforcementService, "confirmByIds")
    .mockImplementation((async (args: unknown): Promise<void> => {
      const data: { ids: Array<ObjectID>; confirmedAt: Date } = args as {
        ids: Array<ObjectID>;
        confirmedAt: Date;
      };

      writes.push({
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

  return writes;
}
