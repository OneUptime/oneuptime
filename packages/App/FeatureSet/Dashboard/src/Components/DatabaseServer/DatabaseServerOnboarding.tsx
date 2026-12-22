import React, { ReactElement } from "react";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import Query from "Common/Types/BaseDatabase/Query";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  ResourceGuideProps,
  ResourceOnboarding,
} from "../ResourceOnboarding/AddResourceGuide";
import DatabaseDocumentationCard from "./DocumentationCard";
import PageMap from "../../Utils/PageMap";

/*
 * Connecting database engine metrics: pick the engine and an ingestion key,
 * run the Database Agent, and the guide's last step waits for a database
 * server reporting collector metrics to appear.
 */
const DATABASE_SERVER_ONBOARDING: ResourceOnboarding = {
  modelType: DatabaseServer,
  resourceType: MonitorRecommendationResourceType.DatabaseServer,
  addTitle: translationKey("Connect Database Engine Metrics"),
  addDescription: translationKey(
    "Install the OneUptime Database Agent next to a database to add its engine metrics: pick the engine, then follow the steps.",
  ),
  viewText: translationKey("View database"),
  viewPage: PageMap.DATABASE_SERVER_VIEW,
  query: {
    collectorLastSeenAt: new NotNull(),
  } as unknown as Query<BaseModel>,
  renderGuide: (props: ResourceGuideProps): ReactElement => {
    return (
      <DatabaseDocumentationCard
        title={props.title}
        description={props.description}
        isBare={props.isBare}
        inputs={props.inputs}
        lastStep={props.lastStep}
      />
    );
  },
};

export default DATABASE_SERVER_ONBOARDING;
