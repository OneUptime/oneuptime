import Domain from "./Domain";
import Form from "./Form";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * A form's own domain: report.acme.com answering with the form, over HTTPS,
 * as status.acme.com answers with a status page (StatusPageDomain) and
 * dashboard.acme.com with a dashboard (DashboardDomain). The three have the
 * same columns, and their certificates go through the same steps
 * (FormDomainService, CustomDomainOrders, GreenlockUtil).
 *
 * One form per domain, at the domain's root, and one thing per name on the
 * whole installation: a name a status page, a dashboard or another form
 * already has is refused (CustomDomainConflicts), since a visit to the name
 * can only lead to one of them. The domain shows the form it was added to
 * and nothing else (Types/Form/FormCustomDomain): the form is found by the
 * domain the request came to, never by a key the request names.
 *
 * Who may add, change or remove a form's domains is who may change where
 * the form is shared: the project's owners and admins, Edit Form (which
 * resets the form's link), or the Form Domain permissions given on purpose -
 * not a member tier, as for the form itself. Everyone who can read forms can
 * read their domains: a domain is the form's link, and a link is meant to be
 * passed around.
 *
 * The form, the domain and the subdomain are fixed once the domain is
 * added: a different subdomain, or another form, is another domain - add it
 * and delete this one. Deleting the form deletes its domains.
 */

const CREATE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.EditForm,
  Permission.CreateFormDomain,
];

const READ_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.IncidentViewer,
  Permission.ScheduledMaintenanceAdmin,
  Permission.ScheduledMaintenanceMember,
  Permission.ScheduledMaintenanceViewer,
  Permission.ReadForm,
  Permission.ReadFormDomain,
];

const UPDATE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.EditForm,
  Permission.EditFormDomain,
];

const DELETE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.EditForm,
  Permission.DeleteFormDomain,
];

@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
})
@EnableDocumentation()
@CanAccessIfCanReadOn("form")
@TenantColumn("projectId")
@TableAccessControl({
  create: [...CREATE_PERMISSIONS],
  read: [...READ_PERMISSIONS],
  delete: [...DELETE_PERMISSIONS],
  update: [...UPDATE_PERMISSIONS],
})
@CrudApiEndpoint(new Route("/form-domain"))
@TableMetadata({
  tableName: "FormDomain",
  singularName: "Form Domain",
  pluralName: "Form Domains",
  icon: IconProp.Globe,
  tableDescription:
    "Your own domains a form answers on, such as report.acmeinc.com, verified and served over HTTPS.",
})
export default class FormDomain extends BaseModel {
  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "domainId",
    type: TableColumnType.Entity,
    modelType: Domain,
    title: "Domain",
    description:
      "The verified domain this one is a subdomain of (Project Settings > Advanced > Domains).",
  })
  public domain?: Domain = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Domain ID",
    description:
      "ID of the verified domain this one is a subdomain of. The domain must be verified in Project Settings > Advanced > Domains.",
    example: "d4e5f6a7-b8c9-4123-8ef4-567890abcdef",
  })
  public domainId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "formId",
    type: TableColumnType.Entity,
    modelType: Form,
    title: "Form",
    description: "The form this domain answers with.",
  })
  public form?: Form = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Form ID",
    description:
      "ID of the form this domain answers with. Fixed once the domain is added: to put the domain on another form, delete it and add it there.",
    example: "b2c3d4e5-f6a7-4901-8cde-f1234567890a",
  })
  public formId?: ObjectID = undefined;

  /*
   * Create only: the full domain is worked out when the domain is added
   * (FormDomainService.onBeforeCreate) and never again, so a subdomain
   * changed afterwards would change nothing.
   */
  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Subdomain",
    description:
      "Subdomain label for your form such as 'report'. Leave blank or enter @ to use the root domain.",
    example: "report",
  })
  public subdomain?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    type: TableColumnType.ShortText,
    title: "Full Domain",
    description:
      "Full domain of your form (like report.acmeinc.com). This is autogenerated and is derived from subdomain and domain.",
    example: "report.acmeinc.com",
  })
  public fullDomain?: string = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "c3d4e5f6-a7b8-4012-8def-234567890abc",
  })
  public createdByUserId?: ObjectID = undefined;

  /*
   * The CNAME sweeps fetch http(s)://<fullDomain>/api/form/custom-domain/
   * cname-verification/<token> (Types/Form/FormCustomDomain), and the form
   * API answers 200 only on that domain, for its own token: the domain
   * reaches this installation. Generated when the domain is added; never
   * read by anyone.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    type: TableColumnType.ShortText,
    title: "CNAME Verification Token",
    description: "CNAME Verification Token",
  })
  public cnameVerificationToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    computed: true,
    type: TableColumnType.Boolean,
    title: "CNAME Verified",
    description:
      "Whether the domain's CNAME record has been found pointing to this installation. Checked every 15 minutes, or on Check now.",
    defaultValue: false,
  })
  public isCnameVerified?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    computed: true,
    type: TableColumnType.Boolean,
    title: "SSL Ordered",
    description:
      "Whether a free SSL certificate has been ordered for the domain. Ordered on its own once the CNAME record is verified.",
    defaultValue: false,
  })
  public isSslOrdered?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    computed: true,
    type: TableColumnType.Boolean,
    title: "SSL Provisioned",
    description: "Whether the domain serves its free SSL certificate yet.",
    defaultValue: false,
  })
  public isSslProvisioned?: boolean = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [...UPDATE_PERMISSIONS],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "Custom Certificate",
    description:
      "The certificate, in PEM format, to serve the domain with instead of the free one. Used while isCustomCertificate is on.",
  })
  public customCertificate?: string = undefined;

  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    /*
     * Write-only: nobody reads the key back through the API - not a Viewer,
     * not the people who may change it. It is written with the certificate
     * and kept encrypted at rest; the ingress reads it as OneUptime to serve
     * the domain (App/API/IngressCertificates.ts, rust/crates/ou-ingress),
     * and the edit form leaves it blank, keeping the stored one (ModelForm's
     * write-only fields).
     */
    read: [],
    update: [...UPDATE_PERMISSIONS],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    title: "Custom Certificate Key",
    description:
      "The custom certificate's private key, in PEM format, without a passphrase. Used while isCustomCertificate is on. Write-only: kept encrypted and never returned by the API.",
  })
  public customCertificateKey?: string = undefined;

  // On: the domain is served with the certificate uploaded above, not ours.
  @ColumnAccessControl({
    create: [...CREATE_PERMISSIONS],
    read: [...READ_PERMISSIONS],
    update: [...UPDATE_PERMISSIONS],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: false,
    type: TableColumnType.Boolean,
    title: "Is Custom Certificate",
    description:
      "Serve the domain with the certificate you upload rather than the free SSL certificate OneUptime issues and renews.",
    defaultValue: false,
  })
  public isCustomCertificate?: boolean = undefined;

  /*
   * When the certificate its owner uploaded expires (#12972): OneUptime's,
   * read from the certificate whenever a write saves one
   * (UploadedCertificate.normalize), and by a data migration for the rows
   * saved before it was kept (AddCustomCertificateExpiresAt). Null without
   * one, or with one that cannot be read - which keeps serving all the
   * same. Setup health, the Custom Domains page, Admin Health and the
   * emails to the project's owners say when it is near.
   */
  @ColumnAccessControl({
    create: [],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    type: TableColumnType.Date,
    title: "Custom Certificate Expires At",
    description:
      "When the certificate uploaded for this domain expires. OneUptime reads it from the certificate whenever one is saved.",
    serverOwned: ServerOwned.Always,
  })
  public customCertificateExpiresAt?: Date = undefined;

  /*
   * What OneUptime last found about to stop this domain's certificate
   * working, for a cause only its project can fix, and when the project's
   * owners were emailed of it (#12983, CustomDomainCertificateNotice): kept
   * by the daily run that emails them (CustomDomainCertificateNotices), and
   * read by the project's Setup health. OneUptime's own: never read or
   * written through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    type: TableColumnType.JSON,
    title: "Certificate Notice",
    description:
      "What OneUptime last found about to stop this domain's certificate working, and when the Project Owners were emailed of it.",
    serverOwned: ServerOwned.Always,
  })
  public certificateNotice?: JSONObject = undefined;

  /*
   * When a reissue of this domain's Let's Encrypt certificate was last
   * REQUESTED from the dashboard - not when one last succeeded: the stamp
   * behind the reissue cooldown, written before the order is attempted
   * (CertificateReissueOrder). Automated renewal never writes here.
   */
  @ColumnAccessControl({
    create: [],
    read: [...READ_PERMISSIONS],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    type: TableColumnType.Date,
    title: "Certificate Reissue Requested At",
    description:
      "When a reissue of the SSL certificate for this domain was last requested. Used to rate limit how often a certificate can be reissued.",
  })
  public certificateReissueRequestedAt?: Date = undefined;
}
