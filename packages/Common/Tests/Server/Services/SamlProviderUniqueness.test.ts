import DashboardOIDC from "../../../Models/DatabaseModels/DashboardOidc";
import DashboardSSO from "../../../Models/DatabaseModels/DashboardSso";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FormOIDC from "../../../Models/DatabaseModels/FormOidc";
import FormSSO from "../../../Models/DatabaseModels/FormSso";
import GlobalSSO from "../../../Models/DatabaseModels/GlobalSso";
import ProjectOIDC from "../../../Models/DatabaseModels/ProjectOidc";
import ProjectSSO from "../../../Models/DatabaseModels/ProjectSso";
import StatusPageOIDC from "../../../Models/DatabaseModels/StatusPageOidc";
import StatusPageSSO from "../../../Models/DatabaseModels/StatusPageSso";
import DashboardSsoService from "../../../Server/Services/DashboardSsoService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import FormSsoService from "../../../Server/Services/FormSsoService";
import ProjectSsoService from "../../../Server/Services/ProjectSsoService";
import StatusPageSsoService from "../../../Server/Services/StatusPageSsoService";
import URL from "../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { getUniqueColumnsBy } from "../../../Types/Database/UniqueColumnBy";
import BadDataException from "../../../Types/Exception/BadDataException";
import { getErrorDetails } from "../../../Types/Exception/BadDataExceptionWithDetails";
import NameTakenException, {
  NAME_TAKEN_REFUSAL_CODE,
  REFUSAL_CODE_FIELD,
  TAKEN_BY_ID_FIELD,
} from "../../../Types/Exception/NameTakenException";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import DigestMethod from "../../../Types/SSO/DigestMethod";
import SignatureMethod from "../../../Types/SSO/SignatureMethod";
import UserType from "../../../Types/UserType";
import { getJestSpyOn } from "../../Spy";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "../TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import { everyServerProductIsOn } from "../TestingUtils/ServerProductsOn";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

// Refusals below are deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * SEVERAL SAML PROVIDERS CAN SHARE ONE IDENTITY PROVIDER (#5578).
 *
 * Tenant-wide SAML identity providers (Microsoft Entra ID, Keycloak, ADFS,
 * JumpCloud) give every application in the tenant the same Sign On URL.
 * Each OneUptime SAML provider already has its own Entity ID and Reply URL
 * scoped to its own parent and provider ID, so signOnURL never needs to be
 * unique, and a status page's, dashboard's or form's provider name only
 * needs to be unique on its own parent (matching its OIDC counterpart), not
 * across the whole project.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "55780000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("55780000-0000-4000-8000-000000000002");

const PARENT_A_ID: ObjectID = new ObjectID(
  "55780000-0000-4000-8000-0000000000a1",
);
const PARENT_B_ID: ObjectID = new ObjectID(
  "55780000-0000-4000-8000-0000000000b2",
);

const EXISTING_ID: string = "55780000-0000-4000-8000-000000000101";
const SECOND_ID: string = "55780000-0000-4000-8000-000000000102";

// A tenant-wide Entra ID Sign On URL shared across SAML applications.
const SHARED_SIGN_ON_URL: string =
  "https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/saml2";
const OTHER_SIGN_ON_URL: string =
  "https://login.microsoftonline.com/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee/saml2";
const ISSUER_URL: string =
  "https://sts.windows.net/11111111-2222-3333-4444-555555555555/";
const PUBLIC_CERTIFICATE: string =
  "-----BEGIN CERTIFICATE-----\nMIIDXTCCAkWgAwIBAgIJAKL0UG+mRKU\n-----END CERTIFICATE-----";

interface CheckableService {
  checkUniqueColumnBy: (createBy: {
    data: BaseModel;
    props: DatabaseCommonInteractionProps;
  }) => Promise<unknown>;
  updateOneById: (updateById: {
    id: ObjectID;
    data: Record<string, unknown>;
    props: DatabaseCommonInteractionProps;
  }) => Promise<number>;
  onUpdatePermitted: (updateBy: unknown) => Promise<void>;
  onUpdateSuccess: (onUpdate: unknown, ids: unknown) => Promise<unknown>;
}

interface ScopedSamlKind {
  label: string;
  singularName: string;
  parentIdColumn: "statusPageId" | "dashboardId" | "formId";
  parentRelationColumn: "statusPage" | "dashboard" | "form";
  makeModel: () => BaseModel;
  service: DatabaseService<BaseModel>;
}

const SCOPED_SAML_KINDS: Array<ScopedSamlKind> = [
  {
    label: "StatusPageSSO",
    singularName: "Status Page SSO",
    parentIdColumn: "statusPageId",
    parentRelationColumn: "statusPage",
    makeModel: (): BaseModel => {
      return new StatusPageSSO();
    },
    service: StatusPageSsoService as unknown as DatabaseService<BaseModel>,
  },
  {
    label: "DashboardSSO",
    singularName: "Dashboard SSO",
    parentIdColumn: "dashboardId",
    parentRelationColumn: "dashboard",
    makeModel: (): BaseModel => {
      return new DashboardSSO();
    },
    service: DashboardSsoService as unknown as DatabaseService<BaseModel>,
  },
  {
    label: "FormSSO",
    singularName: "Form SSO",
    parentIdColumn: "formId",
    parentRelationColumn: "form",
    makeModel: (): BaseModel => {
      return new FormSSO();
    },
    service: FormSsoService as unknown as DatabaseService<BaseModel>,
  },
];

function ownerProps(): DatabaseCommonInteractionProps {
  const permissions: Array<UserPermission> = [
    Permission.CurrentUser,
    Permission.ProjectUser,
    Permission.ProjectMember,
    Permission.ProjectAdmin,
    Permission.ProjectOwner,
  ].map((permission: Permission): UserPermission => {
    return {
      _type: "UserPermission",
      permission: permission,
      labelIds: [],
      isBlockPermission: false,
      scope: PermissionScope.All,
    };
  });

  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT_ID,
    _type: "UserTenantAccessPermission",
    permissions: permissions,
  };

  return {
    userId: USER_ID,
    userType: UserType.User,
    tenantId: PROJECT_ID,
    ...ON_HIGHEST_PLAN,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantPermission,
    },
  };
}

function asCheckable(service: DatabaseService<BaseModel>): CheckableService {
  return service as unknown as CheckableService;
}

function letUpdateLand(service: DatabaseService<BaseModel>): void {
  const checkable: CheckableService = asCheckable(service);

  getJestSpyOn(checkable, "onUpdatePermitted").mockResolvedValue(
    undefined as never,
  );
  getJestSpyOn(checkable, "onUpdateSuccess").mockImplementation(
    async (onUpdate: unknown): Promise<unknown> => {
      return onUpdate;
    },
  );
}

function buildScopedProvider(
  kind: ScopedSamlKind,
  data: {
    name: string;
    signOnURL: string;
    parentId?: ObjectID | undefined;
    parentRelationId?: ObjectID | undefined;
  },
): BaseModel {
  const provider: BaseModel = kind.makeModel();
  const fields: Record<string, unknown> = provider as unknown as Record<
    string,
    unknown
  >;

  fields["projectId"] = PROJECT_ID;
  fields["name"] = data.name;
  fields["description"] = `Sign in with ${data.name}`;
  fields["signatureMethod"] = SignatureMethod.SHA256;
  fields["digestMethod"] = DigestMethod.SHA256;
  fields["signOnURL"] = URL.fromString(data.signOnURL);
  fields["issuerURL"] = ISSUER_URL;
  fields["publicCertificate"] = PUBLIC_CERTIFICATE;

  if (data.parentId) {
    fields[kind.parentIdColumn] = data.parentId;
  }

  if (data.parentRelationId) {
    fields[kind.parentRelationColumn] = {
      _id: data.parentRelationId.toString(),
    };
  }

  return provider;
}

function buildScopedStoredRow(
  kind: ScopedSamlKind,
  data: {
    id: string;
    parentId: ObjectID;
    name: string;
    signOnURL: string;
  },
): StoredRow {
  return {
    _id: data.id,
    projectId: PROJECT_ID.toString(),
    [kind.parentIdColumn]: data.parentId.toString(),
    name: data.name,
    description: `Sign in with ${data.name}`,
    signatureMethod: SignatureMethod.SHA256,
    digestMethod: DigestMethod.SHA256,
    signOnURL: data.signOnURL,
    issuerURL: ISSUER_URL,
    publicCertificate: PUBLIC_CERTIFICATE,
    isEnabled: true,
    createdAt: new Date(Date.UTC(2026, 11, 1)),
    version: 1,
  };
}

function buildProjectSsoRow(data: {
  id: string;
  name: string;
  signOnURL: string;
}): StoredRow {
  return {
    _id: data.id,
    projectId: PROJECT_ID.toString(),
    name: data.name,
    description: `Sign in with ${data.name}`,
    signatureMethod: SignatureMethod.SHA256,
    digestMethod: DigestMethod.SHA256,
    signOnURL: data.signOnURL,
    issuerURL: ISSUER_URL,
    publicCertificate: PUBLIC_CERTIFICATE,
    isEnabled: true,
    createdAt: new Date(Date.UTC(2026, 11, 1)),
    version: 1,
  };
}

async function refusalOf(promise: Promise<unknown>): Promise<unknown> {
  try {
    await promise;
  } catch (error) {
    return error;
  }

  throw new Error("Expected the write to be refused.");
}

beforeEach(() => {
  stubProjectDirectory({});
  everyServerProductIsOn();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("SAML provider uniqueness metadata matches its OIDC counterpart", () => {
  test("StatusPageSSO scopes name to statusPageId and allows shared signOnURL", () => {
    expect(getUniqueColumnsBy(new StatusPageSSO())).toEqual({
      name: "statusPageId",
    });
    expect(getUniqueColumnsBy(new StatusPageSSO())).toEqual(
      getUniqueColumnsBy(new StatusPageOIDC()),
    );
  });

  test("DashboardSSO scopes name to dashboardId and allows shared signOnURL", () => {
    expect(getUniqueColumnsBy(new DashboardSSO())).toEqual({
      name: "dashboardId",
    });
    expect(getUniqueColumnsBy(new DashboardSSO())).toEqual(
      getUniqueColumnsBy(new DashboardOIDC()),
    );
  });

  test("FormSSO scopes name to formId and allows shared signOnURL", () => {
    expect(getUniqueColumnsBy(new FormSSO())).toEqual({
      name: "formId",
    });
    expect(getUniqueColumnsBy(new FormSSO())).toEqual(
      getUniqueColumnsBy(new FormOIDC()),
    );
  });

  test("ProjectSSO scopes name to projectId and allows shared signOnURL", () => {
    expect(getUniqueColumnsBy(new ProjectSSO())).toEqual({
      name: "projectId",
    });
    expect(getUniqueColumnsBy(new ProjectSSO())).toEqual(
      getUniqueColumnsBy(new ProjectOIDC()),
    );
  });

  test("GlobalSSO imposes no uniqueness constraints on name or signOnURL", () => {
    expect(getUniqueColumnsBy(new GlobalSSO())).toEqual({});
  });
});

describe.each(SCOPED_SAML_KINDS)(
  "$label: shared IdP signOnURL and per-parent name uniqueness",
  (kind: ScopedSamlKind) => {
    test("allows creating providers on two different parents in the same project with the same signOnURL and same name", async () => {
      useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Microsoft Entra ID",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
      ]);

      await expect(
        asCheckable(kind.service).checkUniqueColumnBy({
          data: buildScopedProvider(kind, {
            parentId: PARENT_B_ID,
            name: "Microsoft Entra ID",
            signOnURL: SHARED_SIGN_ON_URL,
          }),
          props: ownerProps(),
        }),
      ).resolves.toBeDefined();
    });

    test("allows creating two providers on the same parent with the same signOnURL and different names", async () => {
      useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Entra ID - Staff",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
      ]);

      await expect(
        asCheckable(kind.service).checkUniqueColumnBy({
          data: buildScopedProvider(kind, {
            parentId: PARENT_A_ID,
            name: "Entra ID - Partners",
            signOnURL: SHARED_SIGN_ON_URL,
          }),
          props: ownerProps(),
        }),
      ).resolves.toBeDefined();
    });

    test("refuses creating a second provider with the same name on the same parent (case-insensitive)", async () => {
      useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Microsoft Entra ID",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
      ]);

      const error: unknown = await refusalOf(
        asCheckable(kind.service).checkUniqueColumnBy({
          data: buildScopedProvider(kind, {
            parentId: PARENT_A_ID,
            name: "  microsoft entra id  ",
            signOnURL: OTHER_SIGN_ON_URL,
          }),
          props: ownerProps(),
        }),
      );

      expect(error).toBeInstanceOf(NameTakenException);
      expect(error).toBeInstanceOf(BadDataException);
      expect((error as Error).message).toBe(
        `${kind.singularName} with the same name already exists.`,
      );
      expect(getErrorDetails(error)).toEqual({
        [REFUSAL_CODE_FIELD]: NAME_TAKEN_REFUSAL_CODE,
        [TAKEN_BY_ID_FIELD]: EXISTING_ID,
      });
    });

    test("enforces same-parent name uniqueness when the parent is given by its relation column", async () => {
      useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Okta",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
      ]);

      // Different parent via relation -> allowed.
      await expect(
        asCheckable(kind.service).checkUniqueColumnBy({
          data: buildScopedProvider(kind, {
            parentRelationId: PARENT_B_ID,
            name: "Okta",
            signOnURL: SHARED_SIGN_ON_URL,
          }),
          props: ownerProps(),
        }),
      ).resolves.toBeDefined();

      // Same parent via relation -> refused.
      const error: unknown = await refusalOf(
        asCheckable(kind.service).checkUniqueColumnBy({
          data: buildScopedProvider(kind, {
            parentRelationId: PARENT_A_ID,
            name: "Okta",
            signOnURL: OTHER_SIGN_ON_URL,
          }),
          props: ownerProps(),
        }),
      );

      expect(error).toBeInstanceOf(NameTakenException);
      expect(getErrorDetails(error)).toEqual({
        [REFUSAL_CODE_FIELD]: NAME_TAKEN_REFUSAL_CODE,
        [TAKEN_BY_ID_FIELD]: EXISTING_ID,
      });
    });

    test("allows updating signOnURL to match another provider in the same project or on the same parent", async () => {
      const table: InMemoryTable = useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Entra ID - Staff",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
        buildScopedStoredRow(kind, {
          id: SECOND_ID,
          parentId: PARENT_B_ID,
          name: "Entra ID - Customers",
          signOnURL: OTHER_SIGN_ON_URL,
        }),
      ]);
      letUpdateLand(kind.service);

      await expect(
        asCheckable(kind.service).updateOneById({
          id: new ObjectID(SECOND_ID),
          data: {
            signOnURL: URL.fromString(SHARED_SIGN_ON_URL),
          },
          props: ownerProps(),
        }),
      ).resolves.toBe(1);

      expect(table.updates).toHaveLength(1);
    });

    test("allows renaming a provider to a name used on another parent in the same project", async () => {
      const table: InMemoryTable = useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Company SSO",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
        buildScopedStoredRow(kind, {
          id: SECOND_ID,
          parentId: PARENT_B_ID,
          name: "Legacy SSO",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
      ]);
      letUpdateLand(kind.service);

      await expect(
        asCheckable(kind.service).updateOneById({
          id: new ObjectID(SECOND_ID),
          data: {
            name: "Company SSO",
          },
          props: ownerProps(),
        }),
      ).resolves.toBe(1);

      expect(table.updates).toHaveLength(1);
    });

    test("refuses renaming a provider to a name already used on the same parent", async () => {
      const table: InMemoryTable = useInMemoryTable(kind.service, [
        buildScopedStoredRow(kind, {
          id: EXISTING_ID,
          parentId: PARENT_A_ID,
          name: "Company SSO",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
        buildScopedStoredRow(kind, {
          id: SECOND_ID,
          parentId: PARENT_A_ID,
          name: "Partner SSO",
          signOnURL: SHARED_SIGN_ON_URL,
        }),
      ]);

      const error: unknown = await refusalOf(
        asCheckable(kind.service).updateOneById({
          id: new ObjectID(SECOND_ID),
          data: {
            name: "company sso",
          },
          props: ownerProps(),
        }),
      );

      expect(error).toBeInstanceOf(NameTakenException);
      expect(getErrorDetails(error)).toEqual({
        [REFUSAL_CODE_FIELD]: NAME_TAKEN_REFUSAL_CODE,
        [TAKEN_BY_ID_FIELD]: EXISTING_ID,
      });
      expect(table.updates).toEqual([]);
    });
  },
);

describe("ProjectSSO: shared IdP signOnURL with project-scoped name uniqueness", () => {
  const projectSsoService: DatabaseService<BaseModel> =
    ProjectSsoService as unknown as DatabaseService<BaseModel>;

  test("allows creating two ProjectSSO providers in the same project with the same signOnURL and different names", async () => {
    useInMemoryTable(projectSsoService, [
      buildProjectSsoRow({
        id: EXISTING_ID,
        name: "Entra ID - Engineering",
        signOnURL: SHARED_SIGN_ON_URL,
      }),
    ]);

    const provider: ProjectSSO = new ProjectSSO();
    provider.projectId = PROJECT_ID;
    provider.name = "Entra ID - Support";
    provider.description = "Sign in with Entra ID - Support";
    provider.signatureMethod = SignatureMethod.SHA256;
    provider.digestMethod = DigestMethod.SHA256;
    provider.signOnURL = URL.fromString(SHARED_SIGN_ON_URL);
    provider.issuerURL = ISSUER_URL;
    provider.publicCertificate = PUBLIC_CERTIFICATE;

    await expect(
      asCheckable(projectSsoService).checkUniqueColumnBy({
        data: provider,
        props: ownerProps(),
      }),
    ).resolves.toBeDefined();
  });

  test("still refuses creating two ProjectSSO providers with the same name in the same project", async () => {
    useInMemoryTable(projectSsoService, [
      buildProjectSsoRow({
        id: EXISTING_ID,
        name: "Entra ID",
        signOnURL: SHARED_SIGN_ON_URL,
      }),
    ]);

    const provider: ProjectSSO = new ProjectSSO();
    provider.projectId = PROJECT_ID;
    provider.name = "entra id";
    provider.description = "Sign in with Entra ID";
    provider.signatureMethod = SignatureMethod.SHA256;
    provider.digestMethod = DigestMethod.SHA256;
    provider.signOnURL = URL.fromString(OTHER_SIGN_ON_URL);
    provider.issuerURL = ISSUER_URL;
    provider.publicCertificate = PUBLIC_CERTIFICATE;

    const error: unknown = await refusalOf(
      asCheckable(projectSsoService).checkUniqueColumnBy({
        data: provider,
        props: ownerProps(),
      }),
    );

    expect(error).toBeInstanceOf(NameTakenException);
    expect(getErrorDetails(error)).toEqual({
      [REFUSAL_CODE_FIELD]: NAME_TAKEN_REFUSAL_CODE,
      [TAKEN_BY_ID_FIELD]: EXISTING_ID,
    });
  });

  test("allows updating a ProjectSSO provider's signOnURL to match another provider in the same project", async () => {
    const table: InMemoryTable = useInMemoryTable(projectSsoService, [
      buildProjectSsoRow({
        id: EXISTING_ID,
        name: "Entra ID - Engineering",
        signOnURL: SHARED_SIGN_ON_URL,
      }),
      buildProjectSsoRow({
        id: SECOND_ID,
        name: "Entra ID - Support",
        signOnURL: OTHER_SIGN_ON_URL,
      }),
    ]);
    letUpdateLand(projectSsoService);

    await expect(
      asCheckable(projectSsoService).updateOneById({
        id: new ObjectID(SECOND_ID),
        data: {
          signOnURL: URL.fromString(SHARED_SIGN_ON_URL),
        },
        props: ownerProps(),
      }),
    ).resolves.toBe(1);

    expect(table.updates).toHaveLength(1);
  });
});
