import { afterEach, describe, expect, jest, test } from "@jest/globals";
import SCIMMiddleware from "../../../Server/Identity/Middleware/SCIMAuthorization";
import RehashOnUse from "Common/Server/Utils/EncryptionSecretRotation/RehashOnUse";
import PresentedKey from "Common/Server/Utils/PresentedKey/PresentedKey";
import ProjectSCIM from "Common/Models/DatabaseModels/ProjectSCIM";
import ObjectID from "Common/Types/ObjectID";
import Query from "Common/Server/Types/Database/Query";

/*
 * A SCIM bearer token while ENCRYPTION_SECRET is rotated (#12875).
 *
 * A token is kept only as its hash, keyed by ENCRYPTION_SECRET
 * (PresentedKey.toStoredHash), so a rotation cannot hash it again. While
 * ENCRYPTION_SECRET_PREVIOUS is set, a token not found by the current
 * secret's hash is looked up by the previous one's, and its connection
 * keeps the current secret's hash of it from then on (RehashOnUse); a token
 * found by the current secret's hash is taken off the list of those not
 * hashed again yet. With no rotation under way nothing of this runs, and a
 * value shaped like a stored hash is never looked up under either secret.
 */

const SCIM_ID: string = "11111111-1111-4111-8111-111111111111";
const TOKEN: string = "the-identity-provider-secret";
const PREVIOUS_SECRET: ObjectID = new ObjectID("the-old-encryption-secret");

// A connection's service holding one row, whose token hash is `storedHash`.
function serviceHolding(storedHash: string): {
  service: Parameters<typeof SCIMMiddleware.findConnection>[0]["service"];
  lookedUpBy: Array<string>;
} {
  const lookedUpBy: Array<string> = [];

  return {
    lookedUpBy,
    service: {
      findOneBy: async (findBy: {
        query: Query<ProjectSCIM>;
      }): Promise<ProjectSCIM | null> => {
        const presented: string = String(
          (findBy.query as Record<string, unknown>)["bearerToken"],
        );

        lookedUpBy.push(presented);

        if (presented !== storedHash) {
          return null;
        }

        const row: ProjectSCIM = new ProjectSCIM();
        row.id = new ObjectID(SCIM_ID);
        return row;
      },
      mayHoldPresentedKeysAsWritten: async (): Promise<boolean> => {
        return false;
      },
      getModel: (): { tableName: string | null } => {
        return { tableName: "ProjectSCIM" };
      },
    } as never,
  };
}

async function find(
  service: Parameters<typeof SCIMMiddleware.findConnection>[0]["service"],
  bearerToken: string = TOKEN,
): Promise<ProjectSCIM | null> {
  return await SCIMMiddleware.findConnection<ProjectSCIM>({
    service,
    scimId: SCIM_ID,
    accessToken: null,
    bearerToken,
    select: { _id: true },
  });
}

describe("a SCIM bearer token while ENCRYPTION_SECRET is rotated", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("hashed with the previous secret, is found, and its connection keeps the current secret's hash of it", async () => {
    jest
      .spyOn(RehashOnUse, "getPreviousSecret")
      .mockReturnValue(PREVIOUS_SECRET);
    const replaceHash: ReturnType<typeof jest.spyOn> = jest
      .spyOn(RehashOnUse, "replaceHash")
      .mockResolvedValue(undefined as never);

    const previousHash: string = PresentedKey.toStoredHashUnder(
      TOKEN,
      PREVIOUS_SECRET,
    );
    const { service, lookedUpBy } = serviceHolding(previousHash);

    expect((await find(service))?.id?.toString()).toBe(SCIM_ID);
    expect(lookedUpBy).toEqual([
      PresentedKey.toStoredHash(TOKEN),
      previousHash,
    ]);
    expect(replaceHash).toHaveBeenCalledTimes(1);
    expect(replaceHash).toHaveBeenCalledWith({
      tableName: "ProjectSCIM",
      columnName: "bearerToken",
      recordId: SCIM_ID,
      previousHash,
      currentHash: PresentedKey.toStoredHash(TOKEN),
    });
  });

  test("hashed with the current secret, is found by it alone, and taken off the list", async () => {
    jest
      .spyOn(RehashOnUse, "getPreviousSecret")
      .mockReturnValue(PREVIOUS_SECRET);
    const markPresented: ReturnType<typeof jest.spyOn> = jest
      .spyOn(RehashOnUse, "markPresented")
      .mockResolvedValue(undefined as never);
    const replaceHash: ReturnType<typeof jest.spyOn> = jest.spyOn(
      RehashOnUse,
      "replaceHash",
    );

    const { service, lookedUpBy } = serviceHolding(
      PresentedKey.toStoredHash(TOKEN),
    );

    expect((await find(service))?.id?.toString()).toBe(SCIM_ID);
    expect(lookedUpBy).toEqual([PresentedKey.toStoredHash(TOKEN)]);
    expect(markPresented).toHaveBeenCalledWith({
      tableName: "ProjectSCIM",
      columnName: "bearerToken",
      recordId: SCIM_ID,
    });
    expect(replaceHash).not.toHaveBeenCalled();
  });

  test("a wrong token is found under neither secret", async () => {
    jest
      .spyOn(RehashOnUse, "getPreviousSecret")
      .mockReturnValue(PREVIOUS_SECRET);
    const replaceHash: ReturnType<typeof jest.spyOn> = jest.spyOn(
      RehashOnUse,
      "replaceHash",
    );

    const { service } = serviceHolding(
      PresentedKey.toStoredHashUnder(TOKEN, PREVIOUS_SECRET),
    );

    expect(await find(service, "a-wrong-token")).toBeNull();
    expect(replaceHash).not.toHaveBeenCalled();
  });

  test("a value shaped like a stored hash is never looked up under the previous secret", async () => {
    jest
      .spyOn(RehashOnUse, "getPreviousSecret")
      .mockReturnValue(PREVIOUS_SECRET);

    const storedHash: string = PresentedKey.toStoredHashUnder(
      TOKEN,
      PREVIOUS_SECRET,
    );
    const { service, lookedUpBy } = serviceHolding(storedHash);

    expect(await find(service, storedHash)).toBeNull();
    expect(lookedUpBy).toEqual([PresentedKey.toStoredHash(storedHash)]);
  });

  test("with no rotation under way, a token is looked up under the current secret only", async () => {
    jest.spyOn(RehashOnUse, "getPreviousSecret").mockReturnValue(null);
    const replaceHash: ReturnType<typeof jest.spyOn> = jest.spyOn(
      RehashOnUse,
      "replaceHash",
    );

    const { service, lookedUpBy } = serviceHolding(
      PresentedKey.toStoredHashUnder(TOKEN, PREVIOUS_SECRET),
    );

    expect(await find(service)).toBeNull();
    expect(lookedUpBy).toEqual([PresentedKey.toStoredHash(TOKEN)]);
    expect(replaceHash).not.toHaveBeenCalled();
  });
});
