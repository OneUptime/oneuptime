import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Query from "../../../Types/BaseDatabase/Query";
import Select from "../../../Types/BaseDatabase/Select";
import Sort from "../../../Types/BaseDatabase/Sort";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import ModelAPI, { ListResult } from "../../Utils/ModelAPI/ModelAPI";

/*
 * WHETHER A FEED HAS CHANGED, IN A FEW BYTES (#12431).
 *
 * A live feed - an open incident's, alert's or episode's - looked for news
 * every 20 seconds by reading its whole window again: every row, with both
 * of its markdown bodies (AI reports, check evidence, long notes), tens of KB
 * an item, when nothing had happened. It asks this instead (useFeedItems'
 * getChangeMarker), and reads the window only when the answer is new.
 *
 * The answer is the feed's row count and its newest row - the last created,
 * whatever time it was posted for - read under the same query the window is
 * read with, so its event type filter too: one id and a number. A row added
 * moves both, a row taken away moves the count; the window is read again
 * either way. Feed rows are not edited from the dashboard or the API.
 */
export const getFeedChangeMarker: <TFeedModel extends BaseModel>(data: {
  modelType: { new (): TFeedModel };
  // The query the feed's window is read with.
  query: Query<TFeedModel>;
}) => Promise<string> = async <TFeedModel extends BaseModel>(data: {
  modelType: { new (): TFeedModel };
  query: Query<TFeedModel>;
}): Promise<string> => {
  const result: ListResult<TFeedModel> = await ModelAPI.getList<TFeedModel>({
    modelType: data.modelType,
    query: data.query,
    select: { _id: true } as Select<TFeedModel>,
    // Rows created together are told apart by their id, the same each time.
    sort: {
      createdAt: SortOrder.Descending,
      _id: SortOrder.Descending,
    } as Sort<TFeedModel>,
    skip: 0,
    limit: 1,
  });

  const newest: TFeedModel | undefined = result.data[0];

  return `${result.count}|${newest?.id?.toString() || ""}`;
};

export default getFeedChangeMarker;
