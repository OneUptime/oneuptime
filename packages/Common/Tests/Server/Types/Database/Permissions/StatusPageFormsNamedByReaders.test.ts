import { RecordIdsFinder } from "../../../../../Server/Types/Database/Permissions/CreatePermission";
import ModelPermission from "../../../../../Server/Types/Database/Permissions/Index";
import RelationListPermission, {
  CheckedRelationList,
} from "../../../../../Server/Types/Database/Permissions/RelationListPermission";
import Query from "../../../../../Server/Types/Database/Query";
import { UnreadableReferenceException } from "../../../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Form from "../../../../../Models/DatabaseModels/Form";
import StatusPage from "../../../../../Models/DatabaseModels/StatusPage";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../../../Types/Database/AccessControl/PermissionScope";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../../../Types/Permission";
import UserType from "../../../../../Types/UserType";
import { ON_HIGHEST_PLAN } from "../../../TestingUtils/RequestPlan";
import { escapeRegExp } from "../../../../../Utils/RegExpEscape";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

// Every refusal below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../../../Server/Utils/Logger");

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * A STATUS PAGE SHOWS ONLY FORMS ITS EDITOR MAY READ (#13478).
 *
 * A status page names the forms it shows (StatusPage.forms). A form it
 * names takes requests from the page's visitors - and, when it asks its
 * visitors to sign in, from whoever may sign in to the page - each one an
 * incident, an alert or a maintenance event that may page someone. The
 * Status Page Admin and Member tiers may write that list, and may read no
 * form; the Dashboard's picker offers an editor only the forms they may
 * read. A create or an update is held to the same
 * (RelationListPermission.isHeldToTableRead): a caller who may not read
 * forms names none, and is answered as if the form were not there. Keeping
 * a form the page shows already, or taking one off, names nothing new.
 */

const projectId: ObjectID = new ObjectID(
  "0193c0de-eeee-4aaa-8bbb-000000000001",
);

const FORM_A: string = "0193c0de-eeee-4aaa-8bbb-0000000000a1";
const FORM_B: string = "0193c0de-eeee-4aaa-8bbb-0000000000a2";

const row: (
  permission: Permission,
  data?: { isBlock?: boolean },
) => UserPermission = (
  permission: Permission,
  data?: { isBlock?: boolean },
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: [],
    isBlockPermission: Boolean(data?.isBlock),
    scope: PermissionScope.All,
  };
};

const member: (
  permissions: Array<Permission | UserPermission>,
) => DatabaseCommonInteractionProps = (
  permissions: Array<Permission | UserPermission>,
): DatabaseCommonInteractionProps => {
  return {
    userId: ObjectID.generate(),
    userType: UserType.User,
    tenantId: projectId,
    userTeamIds: [ObjectID.generate()],
    ...ON_HIGHEST_PLAN,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: [projectId],
      globalPermissions: [Permission.Public, Permission.User],
    },
    userTenantAccessPermission: {
      [projectId.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: projectId,
        permissions: permissions.map(
          (permission: Permission | UserPermission): UserPermission => {
            return typeof permission === "string"
              ? row(permission)
              : permission;
          },
        ),
      },
    },
  };
};

interface LookupCall {
  modelType: { new (): BaseModel };
  ids: Array<string>;
  query: Query<BaseModel>;
  props: DatabaseCommonInteractionProps;
}

const check: (data: {
  data: Record<string, unknown>;
  props: DatabaseCommonInteractionProps;
  heldIdsByColumn?: Record<string, Array<Array<string>>>;
  calls?: Array<LookupCall>;
}) => Promise<unknown> = async (data: {
  data: Record<string, unknown>;
  props: DatabaseCommonInteractionProps;
  heldIdsByColumn?: Record<string, Array<Array<string>>>;
  calls?: Array<LookupCall>;
}): Promise<unknown> => {
  // Every form named is in the project and readable by whoever may read forms.
  const finder: RecordIdsFinder = async (
    call: LookupCall,
  ): Promise<Array<string>> => {
    data.calls?.push(call);
    return call.ids;
  };

  try {
    await ModelPermission.checkNamedListsPermission({
      modelType: StatusPage,
      data: data.data,
      props: data.props,
      heldIdsByColumn: data.heldIdsByColumn,
      findReadableIds: finder,
      findIdsInProject: finder,
      referencesCheckedInProject: true,
    });
  } catch (error) {
    return error;
  }

  return undefined;
};

// What a refusal names: the list's title and the form, each as written.
const refusedFor: (id: string) => RegExp = (id: string): RegExp => {
  return new RegExp(
    `references records that are not in this project: Forms "${escapeRegExp(
      id,
    )}"`,
  );
};

describe("the forms a status page shows", () => {
  test("are a list held to the caller's read of forms, which hold no credentials", () => {
    const forms: CheckedRelationList | undefined =
      RelationListPermission.getCheckedLists(StatusPage).find(
        (list: CheckedRelationList): boolean => {
          return list.column === "forms";
        },
      );

    expect(forms).toBeDefined();
    expect(forms!.listedModelType).toBe(Form);
    expect(forms!.title).toBe("Forms");

    expect(RelationListPermission.isReadPerRecord(Form)).toBe(false);
    expect(RelationListPermission.isHeldToTableRead(Form)).toBe(true);
    expect(RelationListPermission.isCredentialSetting(Form)).toBe(false);
  });

  test.each([
    ["a Status Page Admin", [Permission.StatusPageAdmin]],
    ["a Status Page Member", [Permission.StatusPageMember]],
    [
      "a custom role that edits status pages",
      [Permission.EditProjectStatusPage],
    ],
  ] as Array<[string, Array<Permission>]>)(
    "are refused to %s, who may read no form, and nothing is looked up",
    async (_who: string, permissions: Array<Permission>) => {
      const calls: Array<LookupCall> = [];

      const refusal: unknown = await check({
        data: { forms: [{ _id: FORM_A }] },
        props: member(permissions),
        calls: calls,
      });

      expect(refusal).toBeInstanceOf(UnreadableReferenceException);
      expect((refusal as Error).message).toMatch(refusedFor(FORM_A));
      expect(calls).toEqual([]);
    },
  );

  test.each([
    ["a Project Member", [Permission.ProjectMember]],
    ["a Project Admin", [Permission.ProjectAdmin]],
    [
      "a Status Page Member who may read forms",
      [Permission.StatusPageMember, Permission.ReadForm],
    ],
    [
      "a Status Page Admin who reads forms as an Incident Viewer",
      [Permission.StatusPageAdmin, Permission.IncidentViewer],
    ],
  ] as Array<[string, Array<Permission>]>)(
    "are named by %s",
    async (_who: string, permissions: Array<Permission>) => {
      expect(
        await check({
          data: { forms: [{ _id: FORM_A }, { _id: FORM_B }] },
          props: member(permissions),
        }),
      ).toBeUndefined();
    },
  );

  test("a page keeps the forms it shows already for an editor who may not read forms, and only a new one is refused", async () => {
    const editor: DatabaseCommonInteractionProps = member([
      Permission.StatusPageMember,
    ]);

    // Taking one off, or keeping what the page shows, names nothing new.
    for (const forms of [[], [{ _id: FORM_A }]]) {
      expect(
        await check({
          data: { forms: forms },
          props: editor,
          heldIdsByColumn: { forms: [[FORM_A]] },
        }),
      ).toBeUndefined();
    }

    const refusal: unknown = await check({
      data: { forms: [{ _id: FORM_A }, { _id: FORM_B }] },
      props: editor,
      heldIdsByColumn: { forms: [[FORM_A]] },
    });

    expect(refusal).toBeInstanceOf(UnreadableReferenceException);
    expect((refusal as Error).message).toMatch(refusedFor(FORM_B));
    expect((refusal as Error).message).not.toContain(FORM_A);
  });

  test("a block with no labels on reading forms takes every form away", async () => {
    expect(
      await check({
        data: { forms: [{ _id: FORM_A }] },
        props: member([
          Permission.ProjectMember,
          row(Permission.ReadForm, { isBlock: true }),
        ]),
      }),
    ).toBeInstanceOf(UnreadableReferenceException);
  });
});
