import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";

/*
 * A column compared with a person's keys (#13027), to follow the column:
 * ` = {key}` for one, ` IN ({keys})` for several.
 *
 * One is every install that is not part way through an ENCRYPTION_SECRET
 * rotation, and reads as it always did. During one, the person's sessions
 * and product analytics rows from before it carry the key
 * ENCRYPTION_SECRET_PREVIOUS made (SessionReplayIdentity.buildUserKeys), and
 * an erasure also matches the keys it found the person under
 * (ProcessSessionErasureRequests). Either way an equality or a set, which
 * the bloom filter of identifiedUserKey prunes by.
 *
 * The keys are one-way HMACs of the reference, never the reference itself.
 * Throws on none: a comparison with nothing would match nothing, or - left
 * out - everyone.
 */
export function matchUserKeys(identifiedUserKeys: Array<string>): Statement {
  if (identifiedUserKeys.length === 0) {
    throw new Error("A comparison with a person's keys needs at least one key");
  }

  if (identifiedUserKeys.length === 1) {
    return SQL` = ${{
      type: TableColumnType.Text,
      value: identifiedUserKeys[0] as string,
    }}`;
  }

  return SQL` IN (${{
    type: TableColumnType.Text,
    value: new Includes(identifiedUserKeys),
  }})`;
}
