import { GoogleTagManagerEnabled } from "Common/Server/EnvironmentConfig";
import { ViewsPath } from "../Utils/Config";
import CodeExampleGenerator, {
  CodeExamples,
} from "../Utils/CodeExampleGenerator";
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
const FeaturedResources: Array<ModelDocumentation> =
  ResourceUtil.getFeaturedResources();

const QUICKSTART_RESPONSE_EXAMPLE: string = JSON.stringify(
  {
    data: [
      {
        _id: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
        name: "Production API",
        monitorType: "API",
      },
      {
        _id: "f0e1d2c3-b4a5-6789-0abc-def123456789",
        name: "Marketing Website",
        monitorType: "Website",
      },
    ],
    count: 2,
    skip: 0,
    limit: 10,
  },
  null,
  2,
);

export default class ServiceHandler {
  public static async executeResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const ctx: ReferencePageRenderContext = await buildPageRenderContext(req);
    const baseUrl: string = CodeExampleGenerator.getBaseUrl();
    const quickstartExamples: CodeExamples = CodeExampleGenerator.generate({
      method: "POST",
      endpoint: "/api/monitor/get-list",
      body: {
        query: {},
        select: {
          _id: true,
          name: true,
          monitorType: true,
        },
        limit: 10,
        skip: 0,
      },
      baseUrl: baseUrl,
    });

    const pageData: Dictionary<unknown> = {
      featuredResources: FeaturedResources,
      apiBaseUrl: `${baseUrl}/api`,
      quickstartExamples: quickstartExamples,
      quickstartResponse: QUICKSTART_RESPONSE_EXAMPLE,
      resourceCount: Resources.length,
    };

    return res.render(`${ViewsPath}/pages/index`, {
      page: "introduction",
      resources: Resources,
      dataTypes: DataTypes,
      pageTitle: ctx.t("pages.introduction.metaTitle"),
      enableGoogleTagManager: GoogleTagManagerEnabled,
      pageDescription: ctx.t("pages.introduction.metaDescription"),
      pageData: pageData,
      ...ctx,
    });
  }
}
