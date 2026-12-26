import { ProductAccessLabelRef } from "./UnifiedProductAccess";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "Common/Models/DatabaseModels/Label";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";

/*
 * Consistent Label serialization and optimistic reference building for the
 * Product Access Matrix across Teams, API Keys, and Custom Roles (#20358).
 *
 * ModelAPI.updateById sends raw JSON (unlike ModelAPI.create, which runs
 * BaseModel.toJSON). Serializing Label instances here ensures both create and
 * update send the same typed wire shape ({ _type: "Label", _id: ... }).
 */

export const serializeLabelIdsForUpdate: (
  labelIds: ReadonlyArray<string>,
) => Array<JSONObject> = (
  labelIds: ReadonlyArray<string>,
): Array<JSONObject> => {
  const uniqueIds: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  for (const rawId of labelIds) {
    const id: string = rawId.trim();

    if (!id || seen.has(id)) {
      continue;
    }

    seen.add(id);
    uniqueIds.push(id);
  }

  return uniqueIds.map((id: string): JSONObject => {
    const label: Label = new Label();
    label.id = new ObjectID(id);
    return JSONFunctions.serialize(BaseModel.toJSON(label, Label));
  });
};

export const buildProductAccessLabelRefs: (
  labelIds: ReadonlyArray<string>,
  knownLabels?: ReadonlyArray<ProductAccessLabelRef> | undefined,
) => Array<ProductAccessLabelRef> = (
  labelIds: ReadonlyArray<string>,
  knownLabels?: ReadonlyArray<ProductAccessLabelRef> | undefined,
): Array<ProductAccessLabelRef> => {
  const byId: Map<string, ProductAccessLabelRef> = new Map();

  for (const label of knownLabels || []) {
    if (label.id) {
      byId.set(label.id, label);
    }
  }

  const result: Array<ProductAccessLabelRef> = [];
  const seen: Set<string> = new Set<string>();

  for (const rawId of labelIds) {
    const id: string = rawId.trim();

    if (!id || seen.has(id)) {
      continue;
    }

    seen.add(id);
    const known: ProductAccessLabelRef | undefined = byId.get(id);
    result.push(
      known
        ? {
            id: known.id,
            ...(known.name !== undefined ? { name: known.name } : {}),
            ...(known.color !== undefined ? { color: known.color } : {}),
          }
        : { id: id },
    );
  }

  return result;
};
