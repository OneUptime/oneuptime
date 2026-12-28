import { getProductOfPath } from "../../Utils/ProjectProducts/ProductOfRoute";
import OneUptimeDate from "Common/Types/Date";
import ProductKey from "Common/Types/Product/ProductKey";
import { TELEMETRY_INGESTION_PRODUCTS } from "Common/Types/Product/ServerProducts";
import {
  ServerImpactArea,
  ServerImpactSince,
} from "Common/Types/ServerSending/ProjectServerImpact";
import Navigation from "Common/UI/Utils/Navigation";
import { useServerImpact } from "Common/UI/Utils/ServerImpact";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHEN THIS SERVER IS BEHIND ON WHAT A PAGE SHOWS (#12798).
 *
 * A quiet line at the top of the pages it is about, for every member of
 * the project, only while it lasts (GET /project-server-impact):
 *
 *   - telemetry stored late, on Logs, Metrics, Traces, Profiles and
 *     Exceptions - the products that show only what telemetry brings;
 *   - notifications sent late, on Incidents, Alerts and On-Call;
 *   - monitors checked late, on Monitors.
 *
 * Members filed "OneUptime is broken" while their logs stopped arriving,
 * and debugged their own collector; now they read that the server is
 * behind, since when, and that its admin knows. Never which datastore or
 * queue: that is the admin's, on OneUptime Health. Never on OneUptime
 * Cloud, and nothing anywhere else, nor while it is not so.
 */

export const SERVER_IMPACT_COPY: Readonly<Record<ServerImpactArea, string>> = {
  [ServerImpactArea.Telemetry]: translationKey(
    "OneUptime is behind on storing telemetry since {{time}}. New logs, traces and metrics may appear late. Your server's admin has been told.",
  ),
  [ServerImpactArea.Notifications]: translationKey(
    "OneUptime is behind on sending notifications since {{time}}. Pages and notifications may arrive late. Your server's admin has been told.",
  ),
  [ServerImpactArea.Monitors]: translationKey(
    "OneUptime is checking monitors late since {{time}}. Their status may change later than it should. Your server's admin has been told.",
  ),
};

// What these products' pages show, and so the delay they are told of.
const NOTIFYING_PRODUCTS: ReadonlyArray<ProductKey> = [
  ProductKey.Incidents,
  ProductKey.Alerts,
  ProductKey.OnCall,
];

// What a page of the Dashboard, by its address, is told of: null for most.
export const getServerImpactAreaOfPath: (
  pathname: string,
) => ServerImpactArea | null = (pathname: string): ServerImpactArea | null => {
  const product: ProductKey | null = getProductOfPath(pathname);

  if (!product) {
    return null;
  }

  if (TELEMETRY_INGESTION_PRODUCTS.includes(product)) {
    return ServerImpactArea.Telemetry;
  }

  if (NOTIFYING_PRODUCTS.includes(product)) {
    return ServerImpactArea.Notifications;
  }

  return product === ProductKey.Monitors ? ServerImpactArea.Monitors : null;
};

const ServerImpactBanner: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const area: ServerImpactArea | null = getServerImpactAreaOfPath(
    Navigation.getCurrentPath().toString(),
  );
  const since: ServerImpactSince | null = useServerImpact(area);

  if (!area || !since) {
    return <></>;
  }

  return (
    <div
      role="status"
      data-testid="server-impact-alert"
      data-area={area}
      className="border-b border-amber-200 bg-amber-50 px-6 py-2 text-center text-sm text-amber-900"
    >
      {translator.translateTemplate(SERVER_IMPACT_COPY[area], {
        time: OneUptimeDate.getDateAsLocalFormattedString(since.since),
      })}
    </div>
  );
};

export default ServerImpactBanner;
