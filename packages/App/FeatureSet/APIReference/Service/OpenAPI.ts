import {
  Host,
  HttpProtocol,
  GoogleTagManagerEnabled,
} from "Common/Server/EnvironmentConfig";
import { ViewsPath } from "../Utils/Config";
import ResourceUtil, { ModelDocumentation } from "../Utils/Resources";
import DataTypeUtil, { DataTypeDocumentation } from "../Utils/DataTypes";
import {
  ReferencePageRenderContext,
  buildPageRenderContext,
} from "../Utils/RenderContext";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { OPENAPI_SPEC_GROUPS } from "Common/Utils/ApiResourceCategories";

const Resources: Array<ModelDocumentation> = ResourceUtil.getResources();
const DataTypes: Array<DataTypeDocumentation> = DataTypeUtil.getDataTypes();

export default class ServiceHandler {
  public static async executeResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const ctx: ReferencePageRenderContext = await buildPageRenderContext(req);
    const pageData: Dictionary<unknown> = {
      hostUrl: new URL(HttpProtocol, Host).toString(),
      specGroups: OPENAPI_SPEC_GROUPS,
    };

    return res.render(`${ViewsPath}/pages/index`, {
      page: "openapi",
      resources: Resources,
      dataTypes: DataTypes,
      pageTitle: ctx.t("pages.openapi.metaTitle"),
      enableGoogleTagManager: GoogleTagManagerEnabled,
      pageDescription: ctx.t("pages.openapi.metaDescription"),
      pageData: pageData,
      ...ctx,
    });
  }
}
