import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ARCHIVED_COLUMN } from "../../Utils/ArchivableValues";
import PermissionGate, { PermissionGateOptions } from "./PermissionGate";

/*
 * A RECORD'S ARCHIVE SWITCH, ASKED FOR ONLY BY A READER WHO MAY READ IT
 * (#10921, #11561).
 *
 * A read that names records - the services a page of telemetry names, what
 * a scope or a filter holds, what a search offers - reads their archive
 * switch only to mark the archived ones, which counts for nothing beside
 * naming them. The server refuses a whole read that selects one column its
 * reader may not read (SelectPermission), so a switch asked of every reader
 * would leave a reader who may not read it with none of the records named.
 *
 * So the switch is asked for only where the table has one and the reader
 * may read it (PermissionGate.canReadColumn, the one rule every select
 * follows), decided as each read goes out: the permission snapshot lands
 * after the modules load, so a select constant cannot know. Until it lands
 * the switch is not asked for (canReadColumn fails closed), and the records
 * are named, unmarked.
 */

type ModelType = { new (): BaseModel };

export default class ArchiveSwitchSelect {
  // Whether a read of `modelType`'s records asks for their archive switch.
  public static isReadable(
    modelType: ModelType | undefined | null,
    options?: PermissionGateOptions | undefined,
  ): boolean {
    if (!modelType) {
      return false;
    }

    try {
      const model: BaseModel = new modelType();

      return (
        model.hasColumn(ARCHIVED_COLUMN) &&
        PermissionGate.canReadColumn(model, ARCHIVED_COLUMN, options)
      );
    } catch {
      // A class that cannot be built for inspection is read without it.
      return false;
    }
  }

  // What a read of `modelType`'s records adds to its select: the switch, or nothing.
  public static getSelect(
    modelType: ModelType | undefined | null,
    options?: PermissionGateOptions | undefined,
  ): Record<string, true> {
    return ArchiveSwitchSelect.isReadable(modelType, options)
      ? { [ARCHIVED_COLUMN]: true }
      : {};
  }
}
