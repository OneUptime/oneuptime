import loadedWhenDrawn from "./LoadedWhenDrawn";

/*
 * The baseline alerts a dialog offers once a cluster, host, database or
 * cloud account is connected (FleetBaselineAlertsPanelBody), loaded the
 * first time a dialog draws them (#12704). Every infrastructure list page
 * holds such a dialog, and the offer is built from every monitor type's
 * alert templates, so they reach a page only once its dialog opens.
 */
const FleetBaselineAlertsPanel: typeof import("./FleetBaselineAlertsPanelBody").default =
  loadedWhenDrawn({
    load: () => {
      return import("./FleetBaselineAlertsPanelBody");
    },
  });

export default FleetBaselineAlertsPanel;
