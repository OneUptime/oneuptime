import {
  COLUMNS_THAT_MIRROR_THE_TABLE,
  LISTS_READ_BEFORE_SSO_SIGN_IN,
  ModelLists,
  findListsOffTheAllowlist,
  findPublicColumnsOffTheAllowlist,
  getAllModelLists,
  getListsBefore11653,
  getListsNaming,
} from "./UnAuthorizedSsoUserReads";
import Dictionary from "../../../Types/Dictionary";
import Permission from "../../../Types/Permission";
import { describe, expect, test } from "@jest/globals";

/*
 * A SESSION THAT HAS NOT SIGNED IN WITH THE SSO ITS PROJECT REQUIRES READS
 * NOTHING OF THE PROJECT BUT WHAT SENDS IT TO SIGN IN (#11653).
 *
 * Such a session holds Permission.UnAuthorizedSsoUser alone in that
 * project, across projects, so every list that names the marker is read
 * by it. Every such list is on a short allowlist, with the reason
 * (UnAuthorizedSsoUserReads), and this sweeps every model - Postgres and
 * analytics - so a list that names it anywhere else, by a copy from a
 * neighbouring column, fails here before it reaches anyone.
 */

const models: Array<ModelLists> = getAllModelLists();

const listsOf: (model: string) => Dictionary<Array<Permission>> = (
  model: string,
): Dictionary<Array<Permission>> => {
  const found: ModelLists | undefined = models.find((item: ModelLists) => {
    return item.model === model;
  });

  if (!found) {
    throw new Error(`No model ${model}.`);
  }

  return found.lists;
};

describe("every list that names the SSO marker is read before the SSO sign-in, and is on the allowlist (#11653)", () => {
  test("no list off the allowlist names it, in any model", () => {
    expect(findListsOffTheAllowlist(models)).toEqual([]);
  });

  test("the lists that name it are exactly the allowlist: the project in the project list, and its sign-in rules", () => {
    expect(getListsNaming(models, Permission.UnAuthorizedSsoUser)).toEqual(
      Object.keys(LISTS_READ_BEFORE_SSO_SIGN_IN).sort(),
    );
  });

  test("each entry says why such a session reads it", () => {
    for (const [key, reason] of Object.entries(LISTS_READ_BEFORE_SSO_SIGN_IN)) {
      expect({ key, hasReason: reason.trim().length > 20 }).toEqual({
        key,
        hasReason: true,
      });
    }
  });

  test("it is read only, never created, changed or deleted with", () => {
    const writes: Array<string> = getListsNaming(
      models,
      Permission.UnAuthorizedSsoUser,
    ).filter((key: string): boolean => {
      return !key.endsWith(" read");
    });

    expect(writes).toEqual([]);
  });

  test("the metadata columns it reads are mirrors of the table's list, not lists of their own", () => {
    const project: Dictionary<Array<Permission>> = listsOf("Project");

    for (const column of COLUMNS_THAT_MIRROR_THE_TABLE) {
      expect({ column, read: project[`Project.${column} read`] }).toEqual({
        column,
        read: project["Project table read"],
      });
    }

    for (const timestampColumn of ["createdAt", "updatedAt", "deletedAt"]) {
      expect(project[`Project.${timestampColumn} read`]).not.toContain(
        Permission.UnAuthorizedSsoUser,
      );
      expect(project[`Project.${timestampColumn} read`]).toContain(
        Permission.ProjectApiKey,
      );
    }
  });

  test("no column of a table such a session may open is read through Public, beside the allowlist", () => {
    expect(findPublicColumnsOffTheAllowlist(models)).toEqual([]);
  });

  test("the SSO providers' tables and PromoCode name it no more: the SSO page reads its providers as root", () => {
    for (const model of ["ProjectSSO", "ProjectOIDC", "PromoCode"]) {
      expect({
        model,
        lists: getListsNaming(
          models.filter((item: ModelLists) => {
            return item.model === model;
          }),
          Permission.UnAuthorizedSsoUser,
        ),
      }).toEqual({ model, lists: [] });
    }
  });
});

describe("Project API Key stands beside Project User, and only reads (#11653)", () => {
  test("every read list that names it names Project User too: a key reads what every member reads, where a list says so", () => {
    const alone: Array<string> = getListsNaming(
      models,
      Permission.ProjectApiKey,
    ).filter((key: string): boolean => {
      const model: ModelLists | undefined = models.find((item: ModelLists) => {
        return item.lists[key] !== undefined;
      });

      return !model?.lists[key]?.includes(Permission.ProjectUser);
    });

    expect(alone).toEqual([]);
  });

  test("it never stands on a create, update or delete list", () => {
    expect(
      getListsNaming(models, Permission.ProjectApiKey).filter(
        (key: string): boolean => {
          return !key.endsWith(" read");
        },
      ),
    ).toEqual([]);
  });

  test("it stands where the SSO marker stood for everyone: Project's settings, the SSO providers' tables and PromoCode", () => {
    const models11653: Set<string> = new Set(
      getListsNaming(models, Permission.ProjectApiKey).map(
        (key: string): string => {
          return key.split(/[. ]/)[0]!;
        },
      ),
    );

    expect([...models11653].sort()).toEqual([
      "Project",
      "ProjectOIDC",
      "ProjectSSO",
      "PromoCode",
    ]);
  });
});

describe("the guard, held to the lists as they were before #11653", () => {
  const before: Array<ModelLists> = getListsBefore11653(models);

  test("it finds every list that named the marker for everyone - Trusted Proxies, the risk-case threshold, the incident defaults, the billing record - and none of the allowlist", () => {
    const findings: Array<string> = findListsOffTheAllowlist(before);
    const found: Array<string> = findings.map((finding: string): string => {
      return finding.split(" names ")[0]!;
    });

    expect(found).toEqual(
      expect.arrayContaining([
        "Project.securityTrustedProxies read",
        "Project.securityTrustPrivateAddresses read",
        "Project.securityRiskCaseThreshold read",
        "Project.defaultPagingLadder read",
        "Project.paymentProviderPlanId read",
        "Project.smsOrCallCurrentBalanceInUSDCents read",
        "Project.enableAi read",
        "ProjectSSO table read",
        "ProjectSSO.signOnURL read",
        "ProjectOIDC table read",
        "PromoCode.resellerLicenseId read",
      ]),
    );

    for (const allowed of Object.keys(LISTS_READ_BEFORE_SSO_SIGN_IN)) {
      expect(found).not.toContain(allowed);
    }

    // Each list, once: more than a hundred of Project's columns alone.
    expect(new Set(found).size).toBe(found.length);
    expect(
      found.filter((key: string): boolean => {
        return key.startsWith("Project.");
      }).length,
    ).toBeGreaterThan(140);
  });

  test("it says what to do instead", () => {
    const finding: string | undefined = findListsOffTheAllowlist(before).find(
      (item: string): boolean => {
        return item.startsWith("Project.securityTrustedProxies read");
      },
    );

    expect(finding).toContain("Permission.ProjectUser");
    expect(finding).toContain("Permission.ProjectApiKey");
    expect(finding).toContain("LISTS_READ_BEFORE_SSO_SIGN_IN");
  });

  test("a column the marker is put back on is found, by its name", () => {
    const planted: Array<ModelLists> = models.map(
      (model: ModelLists): ModelLists => {
        if (model.model !== "Project") {
          return model;
        }

        return {
          ...model,
          lists: {
            ...model.lists,
            "Project.securityTrustedProxies read": [
              ...(model.lists["Project.securityTrustedProxies read"] || []),
              Permission.UnAuthorizedSsoUser,
            ],
          },
        };
      },
    );

    expect(
      findListsOffTheAllowlist(planted).map((finding: string): string => {
        return finding.split(" names ")[0]!;
      }),
    ).toEqual(["Project.securityTrustedProxies read"]);
  });

  test("a Public column on the project's table is found too: the column check lets everyone past the gate read it", () => {
    const planted: Array<ModelLists> = models.map(
      (model: ModelLists): ModelLists => {
        if (model.model !== "Project") {
          return model;
        }

        return {
          ...model,
          lists: {
            ...model.lists,
            "Project.securityTrustedProxies read": [
              ...(model.lists["Project.securityTrustedProxies read"] || []),
              Permission.Public,
            ],
          },
        };
      },
    );

    expect(findPublicColumnsOffTheAllowlist(planted)).toEqual([
      expect.stringContaining("Project.securityTrustedProxies read"),
    ]);
  });
});
