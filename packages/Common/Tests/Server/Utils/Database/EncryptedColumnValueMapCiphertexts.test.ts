import EncryptedColumnValue from "../../../../Server/Utils/Database/EncryptedColumnValue";
import Encryption from "../../../../Server/Utils/Encryption";
import SaltedAES from "../../../../Server/Utils/SaltedAES";
import NetworkDeviceDiscoveryScan from "../../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import { isEncryptedValue } from "../../../../Types/Database/EncryptedValue";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import { JSONObject } from "../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * EVERY CIPHERTEXT A STORED VALUE HOLDS, MAPPED (#12875).
 *
 * The ENCRYPTION_SECRET rotation (EncryptionSecretRotation) reads each value
 * as Postgres stores it and encrypts each ciphertext in it again: a text
 * column's one ciphertext (or the one a HashedString envelope wraps, #3807),
 * the secret fields of a JSON column's entries, and the values of a JSON
 * column encrypted whole. Everything else in the value - text stored before
 * its column was encrypted, a JSON entry's other fields - is kept as it is,
 * so a value is only ever changed where a ciphertext was.
 */

const OLD_KEY: Buffer = SaltedAES.passphraseOf("the-old-key");
const NEW_KEY: Buffer = SaltedAES.passphraseOf("the-new-key");

// What the rotation does with each ciphertext: read with the old key, written with the new one.
async function reencrypt(ciphertext: string): Promise<string> {
  return SaltedAES.encrypt(
    SaltedAES.decryptStrict(ciphertext, OLD_KEY) || "",
    NEW_KEY,
  );
}

function readsWithNewKey(value: unknown): string | null {
  return typeof value === "string"
    ? SaltedAES.decryptStrict(value, NEW_KEY)
    : null;
}

const TEXT_COLUMN: TableColumnMetadata = {
  type: TableColumnType.VeryLongText,
  encrypted: true,
};

const JSON_COLUMN: TableColumnMetadata = {
  type: TableColumnType.JSON,
  encrypted: true,
};

const SNMP_CONFIGS_COLUMN: TableColumnMetadata =
  new NetworkDeviceDiscoveryScan().getTableColumnMetadata("snmpConfigs");

describe("EncryptedColumnValue.mapCiphertexts", () => {
  test("maps a text column's ciphertext", async () => {
    const stored: string = SaltedAES.encrypt("smtp-password", OLD_KEY);

    const mapped: unknown = await EncryptedColumnValue.mapCiphertexts(
      TEXT_COLUMN,
      stored,
      reencrypt,
    );

    expect(isEncryptedValue(mapped)).toBe(true);
    expect(mapped).not.toBe(stored);
    expect(readsWithNewKey(mapped)).toBe("smtp-password");
  });

  test("keeps text stored before its column was encrypted, and never maps it", async () => {
    const seen: Array<string> = [];
    const map: (ciphertext: string) => Promise<string> = async (
      ciphertext: string,
    ): Promise<string> => {
      seen.push(ciphertext);
      return ciphertext;
    };

    for (const stored of ["written before the column was encrypted", ""]) {
      expect(
        await EncryptedColumnValue.mapCiphertexts(TEXT_COLUMN, stored, map),
      ).toBe(stored);
    }

    expect(seen).toEqual([]);
  });

  test("maps the ciphertext a HashedString envelope wraps, and keeps the envelope", async () => {
    const ciphertext: string = SaltedAES.encrypt("a webhook secret", OLD_KEY);
    const stored: string = JSON.stringify({
      _type: "HashedString",
      value: ciphertext,
    });

    const mapped: unknown = await EncryptedColumnValue.mapCiphertexts(
      TEXT_COLUMN,
      stored,
      reencrypt,
    );

    const envelope: JSONObject = JSON.parse(mapped as string) as JSONObject;

    expect(envelope["_type"]).toBe("HashedString");
    expect(readsWithNewKey(envelope["value"])).toBe("a webhook secret");
    expect(
      EncryptedColumnValue.unwrapHashedStringEnvelope(mapped as string),
    ).toBe(envelope["value"]);
  });

  test("maps only the secret fields of each entry of a JSON column, and keeps every other field", async () => {
    const stored: Array<JSONObject> = [
      {
        id: "core",
        snmpVersion: "V3",
        snmpV3Username: "monitoring",
        snmpV3AuthKey: SaltedAES.encrypt("an auth passphrase", OLD_KEY),
        snmpV3PrivKey: SaltedAES.encrypt("a privacy passphrase", OLD_KEY),
      },
      {
        id: "access",
        snmpVersion: "V2c",
        snmpCommunityString: SaltedAES.encrypt("s3cr3t-community", OLD_KEY),
      },
      { id: "printers", snmpVersion: "V2c", snmpCommunityString: "" },
    ];

    const mapped: Array<JSONObject> =
      (await EncryptedColumnValue.mapCiphertexts(
        SNMP_CONFIGS_COLUMN,
        stored,
        reencrypt,
      )) as Array<JSONObject>;

    expect(mapped).toHaveLength(3);
    expect(readsWithNewKey(mapped[0]!["snmpV3AuthKey"])).toBe(
      "an auth passphrase",
    );
    expect(readsWithNewKey(mapped[0]!["snmpV3PrivKey"])).toBe(
      "a privacy passphrase",
    );
    expect(mapped[0]!["snmpV3Username"]).toBe("monitoring");
    expect(readsWithNewKey(mapped[1]!["snmpCommunityString"])).toBe(
      "s3cr3t-community",
    );
    expect(mapped[2]).toEqual(stored[2]);
  });

  test("maps each value of a JSON column encrypted whole: an object's, a list's", async () => {
    const asObject: unknown = await EncryptedColumnValue.mapCiphertexts(
      JSON_COLUMN,
      {
        token: SaltedAES.encrypt("a token", OLD_KEY),
        note: "stored before it was encrypted",
      },
      reencrypt,
    );

    expect(readsWithNewKey((asObject as JSONObject)["token"])).toBe("a token");
    expect((asObject as JSONObject)["note"]).toBe(
      "stored before it was encrypted",
    );

    const asList: unknown = await EncryptedColumnValue.mapCiphertexts(
      JSON_COLUMN,
      [SaltedAES.encrypt("one", OLD_KEY), SaltedAES.encrypt("two", OLD_KEY)],
      reencrypt,
    );

    expect((asList as Array<unknown>).map(readsWithNewKey)).toEqual([
      "one",
      "two",
    ]);

    // A JSON column holding one ciphertext, as a JSON string.
    expect(
      readsWithNewKey(
        await EncryptedColumnValue.mapCiphertexts(
          JSON_COLUMN,
          SaltedAES.encrypt("whole", OLD_KEY),
          reencrypt,
        ),
      ),
    ).toBe("whole");
  });

  test("keeps no value at all as it is", async () => {
    for (const stored of [null, undefined, 42, true]) {
      expect(
        await EncryptedColumnValue.mapCiphertexts(
          JSON_COLUMN,
          stored,
          reencrypt,
        ),
      ).toBe(stored);
    }
  });

  test("a value mapped with a function that returns each ciphertext reads as before, unchanged", async () => {
    const ciphertext: string = await Encryption.encrypt("unchanged");

    expect(
      await EncryptedColumnValue.mapCiphertexts(
        TEXT_COLUMN,
        ciphertext,
        async (value: string): Promise<string> => {
          return value;
        },
      ),
    ).toBe(ciphertext);
  });
});
