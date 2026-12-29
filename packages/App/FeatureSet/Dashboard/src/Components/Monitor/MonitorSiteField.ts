import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import Field from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/Types/Translator";

/*
 * THE NETWORK SITE A MONITOR IS AT, AS A FORM ASKS IT (OneUptime issue
 * #22009).
 *
 * A shop is not only its router: the server under the counter, the till and
 * the shop's website are watched by monitors of their own. A monitor of any
 * type can be put at a site (Monitor.siteId), and its status then counts
 * toward the site's health beside the site's devices. Create Monitor asks
 * it folded under More fields - most monitors are at no site - and the
 * monitor's Details card lets it be changed or cleared; both draw this one
 * field.
 *
 * Called Network Site wherever a monitor is the subject: a "Site" beside a
 * website monitor's address reads as the website.
 */

/*
 * The site a "Create Monitor" link puts the new monitor at: the one on a
 * site's Monitors page (Components/NetworkSite/SiteMonitors).
 */
export const MONITOR_SITE_QUERY_PARAM: string = "siteId";

// In English: the form draws them in the reader's language.
export const MONITOR_SITE_FIELD_TITLE: string = translationKey("Network Site");

export const MONITOR_SITE_FIELD_DESCRIPTION: string = translationKey(
  "Where this monitor is. Its status counts toward the health of the site, as the devices there do.",
);

export const MONITOR_SITE_FIELD_PLACEHOLDER: string =
  translationKey("At no site");

/*
 * Whether the reader may see which site a monitor is at: the monitor's
 * column, and the sites themselves. Asked before the field or the site's
 * name is drawn - a relation the reader cannot read fails the whole read of
 * the monitor.
 */
export function canReadMonitorSite(): boolean {
  return (
    PermissionGate.canReadColumn(new Monitor(), "site") &&
    PermissionGate.check(new NetworkSite(), ModelAction.Read).isAllowed
  );
}

export function getMonitorSiteFormField(options: {
  stepId?: string | undefined;
  collapsibleSection?: Field<Monitor>["collapsibleSection"];
}): Field<Monitor> {
  return {
    field: {
      site: true,
    },
    ...(options.stepId ? { stepId: options.stepId } : {}),
    title: MONITOR_SITE_FIELD_TITLE,
    description: MONITOR_SITE_FIELD_DESCRIPTION,
    fieldType: FormFieldSchemaType.Dropdown,
    dropdownModal: {
      type: NetworkSite,
      labelField: "name",
      valueField: "_id",
    },
    required: false,
    placeholder: MONITOR_SITE_FIELD_PLACEHOLDER,
    ...(options.collapsibleSection
      ? { collapsibleSection: options.collapsibleSection }
      : {}),
  };
}
