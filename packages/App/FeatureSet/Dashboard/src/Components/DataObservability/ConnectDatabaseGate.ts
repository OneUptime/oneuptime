import DataAsset from "Common/Models/DatabaseModels/DataAsset";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHO MAY CONNECT A DATABASE TO DATA OBSERVABILITY: whoever may add data
 * assets, which is whom the server lets in (DATA_OBSERVABILITY_CONNECT).
 * For everybody else the buttons that open the form are locked and say
 * what is missing, where the form used to be refused once it was filled in.
 */

export const CONNECT_DATABASE_LOCK_SENTENCE: string = translationKey(
  "You do not have permission to connect databases.",
);

export function getConnectDatabaseGate(): PermissionGateResult {
  return PermissionGate.check(new DataAsset(), ModelAction.Create, {
    sentence: CONNECT_DATABASE_LOCK_SENTENCE,
  });
}

// A card's own Connect a Database: none while permissions are on their way.
export function getConnectDatabaseButtons(
  button: CardButtonSchema,
): Array<CardButtonSchema> {
  const gated: CardButtonSchema | null = PermissionGate.gateCardButton(
    button,
    new DataAsset(),
    ModelAction.Create,
    { sentence: CONNECT_DATABASE_LOCK_SENTENCE },
  );

  return gated ? [gated] : [];
}
