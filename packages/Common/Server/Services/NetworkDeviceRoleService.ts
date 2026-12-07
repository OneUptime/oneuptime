import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/NetworkDeviceRole";
import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import ObjectID from "../../Types/ObjectID";
import BadDataException from "../../Types/Exception/BadDataException";
import {
  NETWORK_DEVICE_ROLE_ICONS,
  NetworkDeviceRoleIcon,
  parseNetworkDeviceRoleIcon,
} from "../../Types/NetworkDevice/NetworkDeviceRoleIcon";
import { buildUniqueDeviceRoleKey } from "../../Utils/NetworkDevice/DeviceRoleKeyUtil";

/**
 * A role's icon as it is stored (#12555): one of the keys the map can draw,
 * written as the key itself, so an API client's "Kiosk" is stored as "kiosk".
 * An empty value is no icon. Anything else is refused: stored, it would draw
 * nothing, and the picker would show no icon chosen for a role that has one.
 *
 * Changes `data` in place, and only when the write names the icon at all - an
 * update that leaves it out leaves it as it was.
 */
export function normalizeRoleIconInWrite(data: Record<string, unknown>): void {
  if (!Object.prototype.hasOwnProperty.call(data, "topologyIcon")) {
    return;
  }
  const value: unknown = data["topologyIcon"];

  if (value === undefined) {
    return;
  }

  if (value === null || (typeof value === "string" && value.trim() === "")) {
    data["topologyIcon"] = null;
    return;
  }

  const icon: NetworkDeviceRoleIcon | undefined =
    parseNetworkDeviceRoleIcon(value);

  if (!icon) {
    // Said back as sent, cut to a column's length, so the refusal stays a line.
    const sent: string = String(value);
    const shown: string = sent.length > 100 ? `${sent.slice(0, 100)}…` : sent;
    throw new BadDataException(
      `"${shown}" is not a device role icon. Use one of: ${NETWORK_DEVICE_ROLE_ICONS.join(", ")}.`,
    );
  }

  data["topologyIcon"] = icon;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Every role gets its stable key here, and only here.
   *
   * The key is not a form field - an operator names a role, they do not name
   * its identifier - and it must never change afterwards, because it is what
   * the SNMP classifier's answer and every stored topology payload match
   * against. Deriving it at create time is therefore the whole of its
   * lifecycle: the column's ColumnAccessControl grants create and update to
   * nobody, so the API cannot set or move it either.
   *
   * The seeders pass an explicit key so the eleven built-in roles keep the
   * exact identifiers the classifier emits ("wirelessAccessPoint" from
   * "Wireless AP", which no derivation would produce). Anything else derives
   * one from the name, de-duplicated against the keys the project already
   * holds.
   */
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    normalizeRoleIconInWrite(
      createBy.data as unknown as Record<string, unknown>,
    );

    if (!createBy.data.key) {
      const projectId: ObjectID | undefined =
        createBy.data.projectId || createBy.props.tenantId || undefined;

      if (!projectId) {
        throw new BadDataException(
          "Project ID is required to create a network device role.",
        );
      }

      createBy.data.key = buildUniqueDeviceRoleKey(
        createBy.data.name || "",
        await this.getKeysInProject(projectId),
      );
    }

    return {
      createBy: createBy,
      carryForward: undefined,
    };
  }

  // An icon is checked on an edit as on a create (normalizeRoleIconInWrite).
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    normalizeRoleIconInWrite(
      updateBy.data as unknown as Record<string, unknown>,
    );

    return {
      updateBy: updateBy,
      carryForward: null,
    };
  }

  /**
   * Every role key already in use in this project, for uniqueness checks.
   *
   * Read as root: a member who may create a role must get a key that does not
   * collide with one they are not allowed to see, and a partial view of the
   * project's keys would hand them a duplicate the database then rejects.
   */
  public async getKeysInProject(projectId: ObjectID): Promise<Set<string>> {
    const existing: Array<Model> = await this.findBy({
      query: {
        projectId: projectId,
      },
      select: {
        key: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    const keys: Set<string> = new Set<string>();

    for (const role of existing) {
      if (role.key) {
        keys.add(role.key);
      }
    }

    return keys;
  }
}

export default new Service();
