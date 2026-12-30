import { FormType } from "../../Components/Forms/Types/FormType";
import { APP_API_URL } from "../../Config";
import API from "../API/API";
import DatabaseModelAPI from "../ModelAPI/ModelAPI";
import GroupBy from "../../../Types/BaseDatabase/GroupBy";
import BaseListResult from "../../../Types/BaseDatabase/ListResult";
import RequestOptions from "../API/RequestOptions";
import Select from "../../../Types/BaseDatabase/Select";
import Sort from "../../../Types/BaseDatabase/Sort";
import Navigation from "../Navigation";
import ProjectUtil from "../Project";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnswerReader from "../../../Types/API/AnswerReader";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Project from "../../../Models/DatabaseModels/Project";
import AggregateBy from "../../../Types/BaseDatabase/AggregateBy";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationIntervalUtil from "../../../Types/BaseDatabase/AggregationIntervalUtil";
import Query from "../../../Types/BaseDatabase/Query";

export type ListResult<TAnalyticsBaseModel extends AnalyticsBaseModel> =
  BaseListResult<TAnalyticsBaseModel>;

export interface AnalyticsCountOptions {
  /*
   * Count exactly the rows getList returns for the same query, or fail: no
   * shortcut that rounds the window, and no count cut short by the server's
   * time limit (which answers 408 instead). For a total shown beside a list.
   */
  exact?: boolean | undefined;
}

export default class ModelAPI {
  /**
   * The API client used for analytics model requests: the authenticated
   * dashboard client.
   */
  protected static getApiClient(): typeof API {
    return API;
  }

  /*
   * The client for ONE request: a client the caller routed this request
   * through (RequestOptions.apiClient) wins; otherwise this class's client.
   */
  protected static getApiClientForRequest(
    requestOptions?: RequestOptions | undefined,
  ): typeof API {
    return requestOptions?.apiClient || this.getApiClient();
  }

  public static async create<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(data: {
    model: TAnalyticsBaseModel;
    modelType: { new (): TAnalyticsBaseModel };
    requestOptions?: RequestOptions | undefined;
  }): Promise<
    HTTPResponse<
      JSONObject | JSONArray | TAnalyticsBaseModel | Array<TAnalyticsBaseModel>
    >
  > {
    const { model, modelType, requestOptions } = data;

    return await ModelAPI.createOrUpdate({
      model,
      modelType,
      formType: FormType.Create,
      miscDataProps: {},
      requestOptions,
    });
  }

  public static async update<TAnalyticsBaseModel extends AnalyticsBaseModel>(
    model: TAnalyticsBaseModel,
    modelType: { new (): TAnalyticsBaseModel },
  ): Promise<
    HTTPResponse<
      JSONObject | JSONArray | TAnalyticsBaseModel | Array<TAnalyticsBaseModel>
    >
  > {
    return await ModelAPI.createOrUpdate({
      model,
      modelType,
      formType: FormType.Update,
    });
  }

  public static async updateById<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(args: {
    modelType: { new (): TAnalyticsBaseModel };
    id: ObjectID;
    data: JSONObject;
    apiUrlOverride?: URL;
    requestOptions?: RequestOptions;
  }): Promise<
    HTTPResponse<
      JSONObject | JSONArray | TAnalyticsBaseModel | Array<TAnalyticsBaseModel>
    >
  > {
    const { modelType, id, data, apiUrlOverride, requestOptions } = args;

    const model: AnalyticsBaseModel = new modelType();
    let apiUrl: URL | null = apiUrlOverride || null;

    if (!apiUrl) {
      const apiPath: Route | undefined = model.crudApiPath;
      if (!apiPath) {
        throw new BadDataException(
          "This model does not support create or update operations.",
        );
      }

      apiUrl = URL.fromURL(APP_API_URL).addRoute(apiPath);
    }

    apiUrl = apiUrl.addRoute(`/${id.toString()}`);

    const result:
      | HTTPErrorResponse
      | HTTPResponse<
          | JSONObject
          | JSONArray
          | TAnalyticsBaseModel
          | Array<TAnalyticsBaseModel>
        > = await this.getApiClientForRequest(requestOptions).fetch<
      JSONObject | JSONArray | TAnalyticsBaseModel | Array<TAnalyticsBaseModel>
    >({
      method: HTTPMethod.PUT,
      url: apiUrl,
      data: {
        data: data,
      },
      headers: this.getCommonHeaders(requestOptions),
    });

    if (result.isSuccess()) {
      return result;
    }

    this.checkStatusCode(result);

    throw result;
  }

  public static async createOrUpdate<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(data: {
    model: TAnalyticsBaseModel;
    modelType: { new (): TAnalyticsBaseModel };
    formType: FormType;
    miscDataProps?: JSONObject;
    requestOptions?: RequestOptions | undefined;
  }): Promise<HTTPResponse<TAnalyticsBaseModel>> {
    const { model, modelType, formType, miscDataProps, requestOptions } = data;

    let apiUrl: URL | null = requestOptions?.overrideRequestUrl || null;

    if (!apiUrl) {
      const apiPath: Route | undefined = model.crudApiPath;
      if (!apiPath) {
        throw new BadDataException(
          "This model does not support create or update operations.",
        );
      }

      apiUrl = URL.fromURL(APP_API_URL).addRoute(apiPath);
    }

    const httpMethod: HTTPMethod =
      formType === FormType.Create ? HTTPMethod.POST : HTTPMethod.PUT;

    if (httpMethod === HTTPMethod.PUT) {
      apiUrl = apiUrl.addRoute(`/${model._id}`);
    }

    const apiResult: HTTPErrorResponse | HTTPResponse<TAnalyticsBaseModel> =
      await this.getApiClientForRequest(
        requestOptions,
      ).fetch<TAnalyticsBaseModel>({
        method: httpMethod,
        url: apiUrl,
        data: {
          data: JSONFunctions.serialize(
            AnalyticsBaseModel.toJSON(model, modelType),
          ),
          miscDataProps: miscDataProps || {},
        },
        headers: {
          ...this.getCommonHeaders(requestOptions),
          ...(requestOptions?.requestHeaders || {}),
        },
      });

    if (apiResult.isSuccess() && apiResult instanceof HTTPResponse) {
      const result: HTTPResponse<TAnalyticsBaseModel> =
        apiResult as HTTPResponse<TAnalyticsBaseModel>;

      // What throws while it is read is an answer the page could not read (#8413).
      result.data = AnswerReader.read(result, (): TAnalyticsBaseModel => {
        return AnalyticsBaseModel.fromJSON(
          result.data,
          modelType,
        ) as TAnalyticsBaseModel;
      });

      return result;
    }

    this.checkStatusCode(apiResult);

    throw apiResult;
  }

  public static async aggregate<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(data: {
    modelType: { new (): TAnalyticsBaseModel };
    aggregateBy: AggregateBy<TAnalyticsBaseModel>;
    requestOptions?: RequestOptions | undefined;
  }): Promise<AggregatedResult> {
    const { modelType, aggregateBy, requestOptions } = data;

    const model: TAnalyticsBaseModel = new modelType();
    const apiPath: Route | undefined = model.crudApiPath;
    if (!apiPath) {
      throw new BadDataException(
        "This model does not support aggregate operations.",
      );
    }

    let apiUrl: URL = URL.fromURL(APP_API_URL)
      .addRoute(apiPath)
      .addRoute("/aggregate");

    if (requestOptions?.overrideRequestUrl) {
      apiUrl = requestOptions.overrideRequestUrl;
    }

    if (!apiUrl) {
      throw new BadDataException(
        "This model does not support list operations.",
      );
    }

    const headers: Dictionary<string> = this.getCommonHeaders(requestOptions);

    /*
     * Day, week, month and year buckets follow the reader's calendar: the
     * request carries their zone, so each bucket starts at their midnight
     * and lands on the day the chart names it by (issue #7277). A request
     * that names its own zone keeps it.
     */
    const aggregateByInReaderTimezone: AggregateBy<TAnalyticsBaseModel> =
      AggregationIntervalUtil.withReaderTimezone(aggregateBy);

    const result: HTTPResponse<JSONArray> | HTTPErrorResponse =
      await this.getApiClientForRequest(requestOptions).fetch<JSONArray>({
        method: HTTPMethod.POST,
        url: apiUrl,
        data: {
          aggregateBy: JSONFunctions.serialize(
            aggregateByInReaderTimezone as any,
          ),
        },
        headers,
      });

    if (result.isSuccess()) {
      const aggregatedResult: AggregatedResult = result.data as any;
      return aggregatedResult;
    }

    this.checkStatusCode(result);

    throw result;
  }

  public static async getList<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(data: {
    modelType: { new (): TAnalyticsBaseModel };
    query: Query<TAnalyticsBaseModel>;
    groupBy?: GroupBy<TAnalyticsBaseModel> | undefined;
    limit: number;
    skip: number;
    select?: Select<TAnalyticsBaseModel> | undefined;
    sort: Sort<TAnalyticsBaseModel>;
    requestOptions?: RequestOptions | undefined;
  }): Promise<ListResult<TAnalyticsBaseModel>> {
    const {
      modelType,
      query,
      limit,
      skip,
      select,
      sort,
      requestOptions,
      groupBy,
    } = data;

    const model: TAnalyticsBaseModel = new modelType();
    const apiPath: Route | undefined = model.crudApiPath;
    if (!apiPath) {
      throw new BadDataException(
        "This model does not support list operations.",
      );
    }

    let apiUrl: URL = URL.fromURL(APP_API_URL)
      .addRoute(apiPath)
      .addRoute("/get-list");

    if (requestOptions?.overrideRequestUrl) {
      apiUrl = requestOptions.overrideRequestUrl;
    }

    if (!apiUrl) {
      throw new BadDataException(
        "This model does not support list operations.",
      );
    }

    const headers: Dictionary<string> = this.getCommonHeaders(requestOptions);

    const result: HTTPResponse<JSONArray> | HTTPErrorResponse =
      await this.getApiClientForRequest(requestOptions).fetch<JSONArray>({
        method: HTTPMethod.POST,
        url: apiUrl,
        data: {
          ...(requestOptions?.additionalRequestBody || {}),
          query: JSONFunctions.serialize(query as JSONObject),
          select: JSONFunctions.serialize(select as JSONObject),
          sort: JSONFunctions.serialize(sort as JSONObject),
          groupBy: JSONFunctions.serialize(groupBy as JSONObject),
        },
        headers,
        params: {
          limit: limit.toString(),
          skip: skip.toString(),
        },
      });

    if (result.isSuccess()) {
      /*
       * The answer's rows, as models: an answer that holds none, or a row
       * that will not read, is an answer the page could not read
       * (AnswerReader, #8413), never "json is not iterable".
       */
      const list: Array<TAnalyticsBaseModel> = AnswerReader.read(
        result,
        (): Array<TAnalyticsBaseModel> => {
          return AnalyticsBaseModel.fromJSONArray(
            AnswerReader.getRows(result) as Array<JSONObject>,
            modelType,
          );
        },
      );

      return {
        data: list,
        count: result.count,
        skip: result.skip,
        limit: result.limit,
        hasMore: result.hasMore,
      };
    }

    this.checkStatusCode(result);

    throw result;
  }

  public static async count<TAnalyticsBaseModel extends AnalyticsBaseModel>(
    modelType: { new (): TAnalyticsBaseModel },
    query: Query<TAnalyticsBaseModel>,
    requestOptions?: RequestOptions | undefined,
    countOptions?: AnalyticsCountOptions | undefined,
  ): Promise<number> {
    const model: TAnalyticsBaseModel = new modelType();
    const apiPath: Route | undefined = model.crudApiPath;
    if (!apiPath) {
      throw new BadDataException(
        "This model does not support list operations.",
      );
    }

    let apiUrl: URL = URL.fromURL(APP_API_URL)
      .addRoute(apiPath)
      .addRoute("/count");

    if (requestOptions?.overrideRequestUrl) {
      apiUrl = requestOptions.overrideRequestUrl;
    }

    if (!apiUrl) {
      throw new BadDataException(
        "This model does not support count operations.",
      );
    }

    const headers: Dictionary<string> = this.getCommonHeaders(requestOptions);

    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await this.getApiClientForRequest(requestOptions).fetch<JSONObject>({
        method: HTTPMethod.POST,
        url: apiUrl,
        data: {
          query: JSONFunctions.serialize(query as JSONObject),
          // Sent only when asked for, so every other count is unchanged.
          ...(countOptions?.exact ? { exact: true } : {}),
        },
        headers,
      });

    if (result.isSuccess()) {
      // A number, or an answer the page could not read (#8413): never undefined.
      return AnswerReader.getCount(result);
    }

    this.checkStatusCode(result);

    throw result;
  }

  public static getCommonHeaders(
    requestOptions?: RequestOptions,
  ): Dictionary<string> {
    let headers: Dictionary<string> = {};

    if (!requestOptions || Object.keys(requestOptions).length === 0) {
      const project: Project | null = ProjectUtil.getCurrentProject();

      if (project && project.id) {
        headers["tenantid"] = project.id.toString();
      }
    }

    // add SSO headers.

    headers = {
      ...headers,
    };

    return headers;
  }

  public static async getItem<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(data: {
    modelType: { new (): TAnalyticsBaseModel };
    id: ObjectID;
    select: Select<TAnalyticsBaseModel>;
    requestOptions?: RequestOptions | undefined;
  }): Promise<TAnalyticsBaseModel | null> {
    const { modelType, id, select, requestOptions } = data;

    const apiPath: Route | undefined = new modelType().crudApiPath;
    if (!apiPath) {
      throw new BadDataException("This model does not support get operations.");
    }

    let apiUrl: URL = URL.fromURL(APP_API_URL)
      .addRoute(apiPath)
      .addRoute("/" + id.toString())
      .addRoute("/get-item");

    if (requestOptions?.overrideRequestUrl) {
      apiUrl = requestOptions.overrideRequestUrl;
    }

    if (!apiUrl) {
      throw new BadDataException("This model does not support get operations.");
    }

    try {
      return await this.post<TAnalyticsBaseModel>(
        modelType,
        apiUrl,
        select,
        requestOptions,
      );
    } catch (error) {
      /*
       * The API's get-item route answers 404 for a row that does not exist
       * or that the caller may not read: no row, which callers of getItem
       * handle as null - the rule the database models' ModelAPI.getItem
       * follows, a route of the caller's own (overrideRequestUrl) raising its
       * failures.
       */
      if (
        !requestOptions?.overrideRequestUrl &&
        DatabaseModelAPI.isNotFound(error)
      ) {
        return null;
      }

      throw error;
    }
  }

  public static async post<TAnalyticsBaseModel extends AnalyticsBaseModel>(
    modelType: { new (): TAnalyticsBaseModel },
    apiUrl: URL,
    select?: Select<TAnalyticsBaseModel> | undefined,
    requestOptions?: RequestOptions | undefined,
  ): Promise<TAnalyticsBaseModel | null> {
    const result: HTTPResponse<TAnalyticsBaseModel> | HTTPErrorResponse =
      await this.getApiClientForRequest(
        requestOptions,
      ).fetch<TAnalyticsBaseModel>({
        method: HTTPMethod.POST,
        url: apiUrl,
        data: {
          select: JSONFunctions.serialize(select as JSONObject) || {},
        },
        headers: this.getCommonHeaders(requestOptions),
      });

    if (result.isSuccess()) {
      /*
       * The record, as a model: a page of text answering 200 read as a
       * record with no fields, and a value that will not read threw its own
       * words; both are an answer the page could not read now (#8413).
       */
      return AnswerReader.read(result, (): TAnalyticsBaseModel => {
        return AnalyticsBaseModel.fromJSON(
          AnswerReader.getRecord(result),
          modelType,
        ) as TAnalyticsBaseModel;
      });
    }

    this.checkStatusCode(result);

    throw result;
  }

  public static async deleteItem<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(data: {
    modelType: { new (): TAnalyticsBaseModel };
    id: ObjectID;
    requestOptions?: RequestOptions | undefined;
  }): Promise<void> {
    const { modelType, id, requestOptions } = data;

    const apiPath: Route | undefined = new modelType().crudApiPath;
    if (!apiPath) {
      throw new BadDataException(
        "This model does not support delete operations.",
      );
    }

    const apiUrl: URL = URL.fromURL(APP_API_URL)
      .addRoute(apiPath)
      .addRoute("/" + id.toString());

    if (!apiUrl) {
      throw new BadDataException(
        "This model does not support delete operations.",
      );
    }

    const result: HTTPResponse<TAnalyticsBaseModel> | HTTPErrorResponse =
      await this.getApiClientForRequest(
        requestOptions,
      ).fetch<TAnalyticsBaseModel>({
        method: HTTPMethod.DELETE,
        url: apiUrl,
        headers: this.getCommonHeaders(requestOptions),
      });

    if (result.isSuccess()) {
      return;
    }

    this.checkStatusCode(result);

    throw result;
  }

  private static checkStatusCode<
    TAnalyticsBaseModel extends AnalyticsBaseModel,
  >(
    result:
      | HTTPResponse<
          | TAnalyticsBaseModel
          | JSONObject
          | JSONArray
          | Array<TAnalyticsBaseModel>
        >
      | HTTPErrorResponse,
  ): void {
    if (result.statusCode === 406) {
      const project: Project | null = ProjectUtil.getCurrentProject();

      if (project && project.id) {
        Navigation.navigate(new Route(`/dashboard/${project._id}/sso`));
      }
    }
  }
}
