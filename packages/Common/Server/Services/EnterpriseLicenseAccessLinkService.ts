import DatabaseService from "./DatabaseService";
import EnterpriseLicenseAccessLink from "../../Models/DatabaseModels/EnterpriseLicenseAccessLink";

/*
 * The links to enterprise licenses' pages (#13779). Made, read and revoked
 * by the license server alone (ee/Server/LicenseServer/CustomerAccess), and
 * read and revoked by OneUptime's master admins in the Admin Dashboard.
 */
export class Service extends DatabaseService<EnterpriseLicenseAccessLink> {
  public constructor() {
    super(EnterpriseLicenseAccessLink);
  }
}

export default new Service();
