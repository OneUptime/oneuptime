import { ViewsPath } from "../Utils/Config";
import ResourceUtil, { ModelDocumentation } from "../Utils/Resources";
import DataTypeUtil, { DataTypeDocumentation } from "../Utils/DataTypes";
import {
  ReferencePageRenderContext,
  buildPageRenderContext,
} from "../Utils/RenderContext";
import { PermissionGroup } from "Common/Types/Permission";
import PermissionDescriptions, {
  DescribedPermissionProps,
} from "Common/Types/PermissionDescriptions";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import { GoogleTagManagerEnabled } from "Common/Server/EnvironmentConfig";
import Dictionary from "Common/Types/Dictionary";

const Resources: Array<ModelDocumentation> = ResourceUtil.getResources();
const DataTypes: Array<DataTypeDocumentation> = DataTypeUtil.getDataTypes();

export default class ServiceHandler {
  public static async executeResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const ctx: ReferencePageRenderContext = await buildPageRenderContext(req);
    const pageData: Dictionary<unknown> = {};

    const tenantPermissions: Array<DescribedPermissionProps> =
      PermissionDescriptions.getAllPermissionProps().filter(
        (i: DescribedPermissionProps) => {
          return i.isAssignableToTenant;
        },
      );

    const permissionGroups: Array<{
      group: string;
      permissions: Array<DescribedPermissionProps>;
    }> = [];

    for (const group of Object.values(PermissionGroup)) {
      const groupPermissions: Array<DescribedPermissionProps> =
        tenantPermissions.filter((p: DescribedPermissionProps) => {
          return p.group === group;
        });

      if (groupPermissions.length > 0) {
        permissionGroups.push({
          group: group,
          permissions: groupPermissions,
        });
      }
    }

    pageData["permissionGroups"] = permissionGroups;

    return res.render(`${ViewsPath}/pages/index`, {
      page: "permissions",
      resources: Resources,
      dataTypes: DataTypes,
      pageTitle: ctx.t("pages.permissions.metaTitle"),
      enableGoogleTagManager: GoogleTagManagerEnabled,
      pageDescription: ctx.t("pages.permissions.metaDescription"),
      pageData: pageData,
      ...ctx,
    });
  }
}
