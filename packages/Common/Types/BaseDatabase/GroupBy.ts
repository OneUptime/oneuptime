import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { JSONObject } from "../../Types/JSON";

type GroupBy<Entity = AnalyticsBaseModel | BaseModel | JSONObject> = {
  [P in keyof Entity]?: true;
};

export default GroupBy;
