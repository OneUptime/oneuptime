import { GoogleTagManagerEnabled } from "Common/Server/EnvironmentConfig";
import CodeExampleGenerator, {
  CodeExamples,
} from "../Utils/CodeExampleGenerator";
import { ViewsPath } from "../Utils/Config";
import ResourceUtil, { ModelDocumentation } from "../Utils/Resources";
import DataTypeUtil, { DataTypeDocumentation } from "../Utils/DataTypes";
import {
  ReferencePageRenderContext,
  buildPageRenderContext,
} from "../Utils/RenderContext";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import Dictionary from "Common/Types/Dictionary";

const Resources: Array<ModelDocumentation> = ResourceUtil.getResources();
const DataTypes: Array<DataTypeDocumentation> = DataTypeUtil.getDataTypes();

export default class ServiceHandler {
  public static async executeResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const ctx: ReferencePageRenderContext = await buildPageRenderContext(req);
    const baseUrl: string = CodeExampleGenerator.getBaseUrl();
    const authExamples: CodeExamples = CodeExampleGenerator.generate({
      method: "POST",
      endpoint: "/api/monitor/get-list?skip=0&limit=10",
      body: {
        select: {
          name: true,
          monitorType: true,
        },
      },
      baseUrl: baseUrl,
    });
    const pageData: Dictionary<unknown> = {
      hostUrl: baseUrl,
      authExamples: authExamples,
    };

    return res.render(`${ViewsPath}/pages/index`, {
      page: "authentication",
      resources: Resources,
      dataTypes: DataTypes,
      pageTitle: ctx.t("pages.authentication.metaTitle"),
      enableGoogleTagManager: GoogleTagManagerEnabled,
      pageDescription: ctx.t("pages.authentication.metaDescription"),
      pageData: pageData,
      ...ctx,
    });
  }
}
