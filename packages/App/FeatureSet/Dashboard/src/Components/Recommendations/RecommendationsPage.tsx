import loadedWhenDrawn from "./LoadedWhenDrawn";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import React from "react";

/*
 * A resource's Recommendations tab (RecommendationsPageBody), loaded when it
 * is first drawn (#12704). It reads the resource as the catalog needs it and
 * lists the catalog's alerts for it, and both bring alert templates: every
 * monitor type's, for the list. The routes that hold the tab hold every
 * other page of the resource, its list and its overview among them, so the
 * tab's code reaches a browser only when someone opens it.
 */
const RecommendationsPage: typeof import("./RecommendationsPageBody").default =
  loadedWhenDrawn({
    load: () => {
      return import("./RecommendationsPageBody");
    },
    fallback: <PageSkeleton />,
  });

export default RecommendationsPage;
