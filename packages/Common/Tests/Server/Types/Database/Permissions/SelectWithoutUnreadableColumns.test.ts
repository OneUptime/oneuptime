import BaseAPI from "../../../../../Server/API/BaseAPI";
import SelectPermission from "../../../../../Server/Types/Database/Permissions/SelectPermission";
import { ExpressRequest } from "../../../../../Server/Utils/Express";
import Project from "../../../../../Models/DatabaseModels/Project";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../../Types/ObjectID";
import Permission from "../../../../../Types/Permission";
import { describe, expect, it, jest } from "@jest/globals";

/*
 * A READ THAT ASKS FOR ONLY WHAT ITS CALLER MAY READ (#12183).
 *
 * The API refuses a whole read for the first selected column its caller may
 * not read, naming it. The MCP server's tools select every column of a
 * table, so a member whose role could not read three of them made four
 * requests a call, each a whole read, before it got its answer. A read that
 * says readableColumnsOnly has those columns left out of its select instead
 * (SelectPermission.withoutUnreadableColumns), and the usual check then
 * passes it: one request. A column the table does not have is kept, and
 * refused as before.
 */

// The refusals below are asserted on; @CaptureSpan would log each stack.
jest.mock("../../../../../Server/Utils/Logger");

const projectId: ObjectID = ObjectID.generate();

function propsWith(
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps {
  return {
    userId: ObjectID.generate(),
    tenantId: projectId,
    userTenantAccessPermission: {
      [projectId.toString()]: {
        projectId: projectId,
        permissions: permissions.map((permission: Permission) => {
          return {
            permission: permission,
            labelIds: [],
            isBlockPermission: false,
            _type: "UserPermission" as const,
          };
        }),
        _type: "UserTenantAccessPermission",
      },
    },
  };
}

// Three columns of a project no member's role reads, and two it does.
const SELECT: Record<string, boolean> = {
  _id: true,
  name: true,
  incidentCounter: true,
  isBlocked: true,
  seatLimit: true,
};

describe("SelectPermission.withoutUnreadableColumns", () => {
  it("leaves out the columns the caller may not read, so the read passes the select check", () => {
    const member: DatabaseCommonInteractionProps = propsWith([
      Permission.ProjectMember,
    ]);

    // As asked, the read is refused for the first of them.
    expect(() => {
      SelectPermission.checkSelectPermission(
        Project,
        { ...SELECT } as never,
        member,
      );
    }).toThrow("You do not have permissions to select on - incidentCounter.");

    const readable: Record<string, unknown> =
      SelectPermission.withoutUnreadableColumns(
        Project,
        { ...SELECT } as never,
        member,
      ) as Record<string, unknown>;

    expect(readable).toEqual({ _id: true, name: true });
    expect(() => {
      SelectPermission.checkSelectPermission(
        Project,
        readable as never,
        member,
      );
    }).not.toThrow();
  });

  it("keeps every column the caller may read, and does not change the select it was handed", () => {
    const select: Record<string, boolean> = { _id: true, name: true };

    expect(
      SelectPermission.withoutUnreadableColumns(
        Project,
        select as never,
        propsWith([Permission.ProjectMember]),
      ),
    ).toEqual({ _id: true, name: true });

    const asked: Record<string, boolean> = { ...SELECT };

    SelectPermission.withoutUnreadableColumns(
      Project,
      asked as never,
      propsWith([Permission.ProjectMember]),
    );

    expect(asked).toEqual(SELECT);
  });

  it("leaves the select whole where the check is not made with these props: a master admin's or root read, and a read across projects", () => {
    const member: DatabaseCommonInteractionProps = propsWith([
      Permission.ProjectMember,
    ]);
    const unchecked: Array<DatabaseCommonInteractionProps> = [
      { ...member, isMasterAdmin: true },
      { ...member, isRoot: true },
      // Checked in each project, with that project's permissions.
      { ...member, tenantId: undefined },
      { ...member, isMultiTenantRequest: true },
    ];

    for (const props of unchecked) {
      expect(
        SelectPermission.withoutUnreadableColumns(
          Project,
          { ...SELECT } as never,
          props,
        ),
      ).toEqual(SELECT);
    }
  });

  it("keeps a column the table does not have, which the select check still refuses", () => {
    const readable: Record<string, unknown> =
      SelectPermission.withoutUnreadableColumns(
        Project,
        { _id: true, notAColumnOfProject: true } as never,
        propsWith([Permission.ProjectMember]),
      ) as Record<string, unknown>;

    expect(readable).toEqual({ _id: true, notAColumnOfProject: true });
    expect(() => {
      SelectPermission.checkSelectPermission(
        Project,
        readable as never,
        propsWith([Permission.ProjectMember]),
      );
    }).toThrow('Cannot select on "notAColumnOfProject"');
  });
});

describe("BaseAPI.readsOnlyReadableColumns", () => {
  const request: (data: {
    body?: Record<string, unknown>;
    query?: Record<string, unknown>;
  }) => ExpressRequest = (data: {
    body?: Record<string, unknown>;
    query?: Record<string, unknown>;
  }): ExpressRequest => {
    return {
      body: data.body || {},
      query: data.query || {},
    } as unknown as ExpressRequest;
  };

  it("is asked for in the body or the query string", () => {
    expect(
      BaseAPI.readsOnlyReadableColumns(
        request({ body: { readableColumnsOnly: true } }),
      ),
    ).toBe(true);
    expect(
      BaseAPI.readsOnlyReadableColumns(
        request({ query: { readableColumnsOnly: "true" } }),
      ),
    ).toBe(true);
  });

  it("is not, unless asked: a read is refused for a column it may not read, as before", () => {
    expect(BaseAPI.readsOnlyReadableColumns(request({}))).toBe(false);
    expect(
      BaseAPI.readsOnlyReadableColumns(
        request({ body: { readableColumnsOnly: false } }),
      ),
    ).toBe(false);
    expect(
      BaseAPI.readsOnlyReadableColumns(
        request({ body: { readableColumnsOnly: "yes" } }),
      ),
    ).toBe(false);
  });
});
