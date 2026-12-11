import DatabaseService from "./DatabaseService";
import EnterpriseLicenseActivity from "../../Models/DatabaseModels/EnterpriseLicenseActivity";

/*
 * What enterprise licenses' customers were sent, and what they did on their
 * license pages (#13779). Written by the license server alone
 * (ee/Server/LicenseServer/CustomerAccess), read by OneUptime's master
 * admins in the Admin Dashboard.
 */
export class Service extends DatabaseService<EnterpriseLicenseActivity> {
  public constructor() {
    super(EnterpriseLicenseActivity);
  }
}

export default new Service();
