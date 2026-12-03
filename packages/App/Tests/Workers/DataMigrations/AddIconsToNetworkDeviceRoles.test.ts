import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import NetworkDeviceRoleService from "Common/Server/Services/NetworkDeviceRoleService";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import logger from "Common/Server/Utils/Logger";
import AddIconsToNetworkDeviceRoles from "../../../FeatureSet/Workers/DataMigrations/AddIconsToNetworkDeviceRoles";
import DataMigrationsIndex from "../../../FeatureSet/Workers/DataMigrations/Index";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";

/*
 * Device role icons (#12555) arrive with a column every existing role has
 * empty. This migration gives each the icon a new role with its name would
 * start with - or the built-in role's, for a default renamed past
 * recognition - and leaves alone what it cannot place and anything somebody
 * already picked. It runs once, over every project's roles, before anyone
 * has opened the role page: a wrong guess here is a wrong picture on real
 * maps, and a crash is every migration behind it stuck.
 */

jest.mock("Common/Server/Services/NetworkDeviceRoleService", () => {
  return {
    __esModule: true,
    default: { findBy: jest.fn(), updateOneBy: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const roleService: { findBy: jest.Mock; updateOneBy: jest.Mock } =
  NetworkDeviceRoleService as unknown as {
    findBy: jest.Mock;
    updateOneBy: jest.Mock;
  };

const mockedLogger: { error: jest.Mock } = logger as unknown as {
  error: jest.Mock;
};

function makeRole(data: {
  key: string;
  name: string;
  topologyIcon?: string | undefined;
}): NetworkDeviceRole {
  const role: NetworkDeviceRole = new NetworkDeviceRole(ObjectID.generate());
  role.key = data.key;
  role.name = data.name;
  if (data.topologyIcon !== undefined) {
    role.topologyIcon = data.topologyIcon;
  }
  return role;
}

// Answers each successive read with the next page, and nothing after.
function answerPages(pages: Array<Array<NetworkDeviceRole>>): void {
  let call: number = 0;
  roleService.findBy.mockImplementation(
    (): Promise<Array<NetworkDeviceRole>> => {
      const page: Array<NetworkDeviceRole> = pages[call] || [];
      call++;
      return Promise.resolve(page);
    },
  );
}

// The icon written for each role id, as the updates were sent.
function writtenIcons(): Map<string, string> {
  const written: Map<string, string> = new Map<string, string>();
  for (const call of roleService.updateOneBy.mock.calls) {
    const args: JSONObject = call[0] as JSONObject;
    const query: JSONObject = args["query"] as JSONObject;
    const data: JSONObject = args["data"] as JSONObject;
    written.set(
      (query["_id"] as ObjectID).toString(),
      data["topologyIcon"] as string,
    );
  }
  return written;
}

describe("AddIconsToNetworkDeviceRoles", () => {
  const migration: AddIconsToNetworkDeviceRoles =
    new AddIconsToNetworkDeviceRoles();

  beforeEach(() => {
    jest.clearAllMocks();
    answerPages([]);
    roleService.updateOneBy.mockResolvedValue(1 as never);
  });

  test("is named for what it does, and registered to run", () => {
    expect(migration.name).toBe("AddIconsToNetworkDeviceRoles");
    expect(
      (DataMigrationsIndex as Array<DataMigrationBase>).filter(
        (candidate: DataMigrationBase): boolean => {
          return candidate instanceof AddIconsToNetworkDeviceRoles;
        },
      ),
    ).toHaveLength(1);
  });

  /*
   * After the migration that gives the projects made before roles were a
   * table their roles: those roles get their icons here too. And before the
   * two slots that are kept last.
   */
  test("runs after the roles are backfilled, and before the two kept last", () => {
    const names: Array<string> = (
      DataMigrationsIndex as Array<DataMigrationBase>
    ).map((candidate: DataMigrationBase): string => {
      return candidate.name;
    });
    const position: number = names.indexOf("AddIconsToNetworkDeviceRoles");

    expect(names.indexOf("BackfillNetworkDeviceRoles")).toBeGreaterThan(-1);
    expect(position).toBeGreaterThan(
      names.indexOf("BackfillNetworkDeviceRoles"),
    );
    expect(position).toBeLessThan(names.length - 2);
  });

  describe("what it gives each role", () => {
    test("the built-in roles get their own icons, and Host none", async () => {
      const router: NetworkDeviceRole = makeRole({
        key: "router",
        name: "Router",
      });
      const accessPoint: NetworkDeviceRole = makeRole({
        key: "wirelessAccessPoint",
        name: "Wireless AP",
      });
      const phone: NetworkDeviceRole = makeRole({
        key: "phone",
        name: "IP phone",
      });
      const host: NetworkDeviceRole = makeRole({ key: "host", name: "Host" });
      answerPages([[router, accessPoint, phone, host]]);

      await migration.migrate();

      const written: Map<string, string> = writtenIcons();
      expect(written.get(router.id!.toString())).toBe("router");
      expect(written.get(accessPoint.id!.toString())).toBe(
        "wireless-access-point",
      );
      expect(written.get(phone.id!.toString())).toBe("ip-phone");
      expect(written.has(host.id!.toString())).toBe(false);
      expect(roleService.updateOneBy).toHaveBeenCalledTimes(3);
    });

    test("a role a project added gets the icon its name suggests", async () => {
      const kiosk: NetworkDeviceRole = makeRole({
        key: "kiosk",
        name: "Self-Service Kiosk",
      });
      const ups: NetworkDeviceRole = makeRole({ key: "ups", name: "UPS" });
      const till: NetworkDeviceRole = makeRole({
        key: "pos-terminal",
        name: "PoS Terminal",
      });
      answerPages([[kiosk, ups, till]]);

      await migration.migrate();

      const written: Map<string, string> = writtenIcons();
      expect(written.get(kiosk.id!.toString())).toBe("kiosk");
      expect(written.get(ups.id!.toString())).toBe("ups");
      expect(written.get(till.id!.toString())).toBe("pos-terminal");
    });

    test("a built-in role renamed to a name that says nothing keeps the built-in icon", async () => {
      const renamed: NetworkDeviceRole = makeRole({
        key: "loadBalancer",
        name: "F5 BIG-IP",
      });
      answerPages([[renamed]]);

      await migration.migrate();

      expect(writtenIcons().get(renamed.id!.toString())).toBe("load-balancer");
    });

    test("a role whose name and key suggest nothing is left without one", async () => {
      const unknown: NetworkDeviceRole = makeRole({
        key: "edge-box",
        name: "Edge Box",
      });
      answerPages([[unknown]]);

      await migration.migrate();

      expect(roleService.updateOneBy).not.toHaveBeenCalled();
    });

    // Read in the query, but checked again: a role that has one keeps it.
    test("a role that already has an icon is not written", async () => {
      const picked: NetworkDeviceRole = makeRole({
        key: "kiosk",
        name: "Kiosk",
        topologyIcon: "display",
      });
      answerPages([[picked]]);

      await migration.migrate();

      expect(roleService.updateOneBy).not.toHaveBeenCalled();
    });
  });

  describe("how it writes", () => {
    test("each write is held to the role still having no icon, and runs as root", async () => {
      const kiosk: NetworkDeviceRole = makeRole({
        key: "kiosk",
        name: "Kiosk",
      });
      answerPages([[kiosk]]);

      await migration.migrate();

      expect(roleService.updateOneBy).toHaveBeenCalledTimes(1);
      const args: JSONObject = roleService.updateOneBy.mock
        .calls[0]![0] as JSONObject;
      const query: JSONObject = args["query"] as JSONObject;

      expect((query["_id"] as ObjectID).toString()).toBe(kiosk.id!.toString());
      expect(query).toHaveProperty("topologyIcon");
      expect(query["topologyIcon"]).not.toBeUndefined();
      expect(query["topologyIcon"]).not.toBeNull();
      expect(args["data"]).toEqual({ topologyIcon: "kiosk" });
      expect((args["props"] as JSONObject)["isRoot"]).toBe(true);
    });

    test("a write that fails is logged, and the rest are still written", async () => {
      const first: NetworkDeviceRole = makeRole({
        key: "kiosk",
        name: "Kiosk",
      });
      const second: NetworkDeviceRole = makeRole({ key: "ups", name: "UPS" });
      answerPages([[first, second]]);
      roleService.updateOneBy
        .mockRejectedValueOnce(new Error("deadlock") as never)
        .mockResolvedValueOnce(1 as never);

      await expect(migration.migrate()).resolves.toBeUndefined();

      expect(roleService.updateOneBy).toHaveBeenCalledTimes(2);
      expect(mockedLogger.error).toHaveBeenCalled();
      expect(String(mockedLogger.error.mock.calls[0]![0])).toContain(
        first.id!.toString(),
      );
    });

    // So the runner tries again, rather than marking a run that read nothing done.
    test("a read that fails fails the run", async () => {
      roleService.findBy.mockRejectedValueOnce(
        new Error("connection lost") as never,
      );

      await expect(migration.migrate()).rejects.toThrow("connection lost");
    });
  });

  describe("how it reads", () => {
    test("reads only the roles without an icon, as root, in id order", async () => {
      await migration.migrate();

      expect(roleService.findBy).toHaveBeenCalledTimes(1);
      const args: JSONObject = roleService.findBy.mock
        .calls[0]![0] as JSONObject;
      const query: JSONObject = args["query"] as JSONObject;

      expect(query).toHaveProperty("topologyIcon");
      expect(query).not.toHaveProperty("_id");
      expect(args["sort"]).toEqual({ _id: "ASC" });
      expect(args["skip"]).toBe(0);
      expect(args["limit"]).toBe(LIMIT_MAX);
      expect((args["props"] as JSONObject)["isRoot"]).toBe(true);
      expect(args["select"]).toMatchObject({
        _id: true,
        key: true,
        name: true,
        topologyIcon: true,
      });
    });

    test("stops after a page shorter than a full one", async () => {
      answerPages([[makeRole({ key: "kiosk", name: "Kiosk" })]]);

      await migration.migrate();

      expect(roleService.findBy).toHaveBeenCalledTimes(1);
    });

    /*
     * A full page is followed by the next, read from after its last role:
     * the roles it filled have left the query, and those it left empty are
     * not read again.
     */
    test("after a full page, reads on from its last role", async () => {
      const fullPage: Array<NetworkDeviceRole> = [];
      for (let index: number = 0; index < LIMIT_MAX; index++) {
        fullPage.push(makeRole({ key: `edge-${index}`, name: "Edge Box" }));
      }
      const last: NetworkDeviceRole = fullPage[fullPage.length - 1]!;
      answerPages([fullPage, [makeRole({ key: "kiosk", name: "Kiosk" })]]);

      await migration.migrate();

      expect(roleService.findBy).toHaveBeenCalledTimes(2);
      const secondQuery: JSONObject = (
        roleService.findBy.mock.calls[1]![0] as JSONObject
      )["query"] as JSONObject;
      expect(secondQuery).toHaveProperty("_id");
      expect(JSON.stringify(secondQuery["_id"])).toContain(last.id!.toString());
      expect(roleService.updateOneBy).toHaveBeenCalledTimes(1);
    });

    test("an empty project list reads once and writes nothing", async () => {
      await migration.migrate();

      expect(roleService.findBy).toHaveBeenCalledTimes(1);
      expect(roleService.updateOneBy).not.toHaveBeenCalled();
    });
  });

  test("rollback changes nothing", async () => {
    await expect(migration.rollback()).resolves.toBeUndefined();
    expect(roleService.updateOneBy).not.toHaveBeenCalled();
  });
});
