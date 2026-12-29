import { useIsProductUsed } from "../../Utils/ProjectProducts/ProductsInResources";
import { canReadMonitorSite } from "./MonitorSiteField";
import ProductKey from "Common/Types/Product/ProductKey";

/*
 * WHERE A MONITOR'S NETWORK SITE IS OFFERED (OneUptime issue #22009).
 *
 * Most projects have no network sites, and a filter, a column, two bulk
 * actions and a form field that lead nowhere would only be in their way. So
 * the pages of the monitors offer the site where the project uses Network -
 * it has a site or a device, and has not hidden the product - and the reader
 * may see sites.
 *
 * What is set is drawn whatever this says: a monitor that is at a site names
 * it, a filter by site keeps its chip, and "Create Monitor" on a site's page
 * has the field. While the store has no answer yet this is false, so nothing
 * appears and vanishes again.
 */
const useIsMonitorSiteOffered: () => boolean = (): boolean => {
  const isNetworkUsed: boolean = useIsProductUsed(ProductKey.Network);

  return isNetworkUsed && canReadMonitorSite();
};

export default useIsMonitorSiteOffered;
