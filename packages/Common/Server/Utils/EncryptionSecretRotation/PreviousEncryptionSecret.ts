import {
  EncryptionSecret,
  EncryptionSecretPrevious,
} from "../../EnvironmentConfig";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE ENCRYPTION_SECRET A ROTATION REPLACES, WHILE IT IS UNDER WAY (#12875).
 *
 * Set as ENCRYPTION_SECRET_PREVIOUS (or read from ENCRYPTION_SECRET_PREVIOUS_FILE,
 * #13039) - by npm run rotate-encryption-secret, or the Helm chart's
 * encryptionSecretRotation.previousSecret - while the
 * values it encrypted are encrypted again with ENCRYPTION_SECRET
 * (EncryptionSecretRotation), and for as long after as credentials kept only
 * as a hash of it are still to be presented (RehashOnUse). Meanwhile
 * OneUptime reads what either key encrypted (Encryption.decrypt), finds a
 * hash either key made, and writes with ENCRYPTION_SECRET only.
 *
 * One read of it for every module that asks, so none of them takes a
 * previous secret that is empty, or the same as ENCRYPTION_SECRET, for one.
 * In a module of its own, with nothing to load but the settings: the
 * password hash and the key helpers read it too.
 */
export default class PreviousEncryptionSecret {
  // ENCRYPTION_SECRET_PREVIOUS; null when unset, empty, or ENCRYPTION_SECRET itself.
  public static get(): ObjectID | null {
    const previous: string = EncryptionSecretPrevious
      ? EncryptionSecretPrevious.toString()
      : "";

    if (!previous || previous === EncryptionSecret.toString()) {
      return null;
    }

    return EncryptionSecretPrevious;
  }
}
