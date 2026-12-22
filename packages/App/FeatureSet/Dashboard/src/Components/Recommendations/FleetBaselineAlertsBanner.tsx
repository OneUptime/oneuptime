import loadedWhenDrawn from "./LoadedWhenDrawn";

/*
 * The banner above a list of hosts, Kubernetes clusters, Docker or Podman
 * hosts, vCenters, databases or cloud resources that offers the fleet's
 * baseline alerts (FleetBaselineAlertsBannerBody). It is loaded when the
 * list draws it (#12704). It is built from the type's alert templates,
 * which it loads then (#12734), and it draws nothing until it has read the
 * project's alerts, so the list draws without waiting for it.
 */
const FleetBaselineAlertsBanner: typeof import("./FleetBaselineAlertsBannerBody").default =
  loadedWhenDrawn({
    load: () => {
      return import("./FleetBaselineAlertsBannerBody");
    },
  });

export default FleetBaselineAlertsBanner;
