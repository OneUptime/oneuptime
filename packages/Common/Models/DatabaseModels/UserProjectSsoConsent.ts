import Project from "./Project";
import ProjectOIDC from "./ProjectOidc";
import ProjectSSO from "./ProjectSso";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";

/*
 * "The owner of this account's mailbox has agreed that this single sign-on
 * provider of this project may sign them in."
 *
 * A project's SAML or OIDC identity provider is configured by that project's
 * admins, not by whoever runs this instance, so the email address it asserts
 * is only that customer's word. On a multi-tenant instance that word cannot be
 * enough to sign somebody in: an admin who controls their own IdP could assert
 * any address and receive a session for the matching account -- an account
 * whose other projects belong to other customers.
 *
 * So on the hosted service the first sign-in of an account through a provider
 * stops and emails the address instead, and one of these rows is written only
 * when the link in that email is used - or the link of an invitation email,
 * which went only to that address too, when its person picks the provider on
 * the page it opens (#9898). Nothing a project admin controls can write one:
 * not the IdP, not SCIM (which can add an existing user to a project's teams),
 * not sending an invitation. That is why this is its own table rather than an
 * inference from team membership.
 *
 * The agreement is to one provider, as it was set up then
 * (providerFingerprint). Another provider of the project, or the same one
 * pointed at another identity server, asks the mailbox again. A row from
 * before agreements named their provider names none. Soon after the upgrade the
 * ProjectSsoConsents:CarryOver job writes down which provider it is for, where
 * that can be told, and a day later it ends the others.
 *
 * It is also to be in the project, so it lasts while the person is: it goes
 * when they leave, and without an accepted membership beside it it holds for
 * one day, in which the provider's next sign-in adds somebody new to the
 * project. It ends as well when the account's password is reset by email and
 * when two-factor authentication is turned on, and it signs in nobody who has a
 * second step set up unless they passed it here too (isSecondStepPassed).
 *
 * The link in the email is a row as well, from when it is sent until it is
 * used: one that is written as deleted, so nothing takes it for an agreement,
 * and whose ID is in the link.
 *
 * Internal and root-only: there is no CRUD API.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "UserProjectSsoConsent",
  singularName: "Project SSO Consent",
  pluralName: "Project SSO Consents",
  icon: IconProp.Lock,
  tableDescription:
    "Records that a user confirmed, from their mailbox, that a project's single sign-on may sign them in.",
})
export default class UserProjectSsoConsent extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "The account that consented.",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "User ID",
    description: "ID of the account that consented.",
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "The project whose single sign-on may sign this user in.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Project ID",
    description:
      "ID of the project whose single sign-on may sign this user in.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectSsoId",
    type: TableColumnType.Entity,
    modelType: ProjectSSO,
    title: "Project SSO",
    description: "The SAML provider that may sign this user in.",
  })
  public projectSso?: ProjectSSO = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Project SSO ID",
    description:
      "ID of the SAML provider that may sign this user in. Empty for an OpenID Connect provider.",
  })
  public projectSsoId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectOidcId",
    type: TableColumnType.Entity,
    modelType: ProjectOIDC,
    title: "Project OIDC",
    description: "The OpenID Connect provider that may sign this user in.",
  })
  public projectOidc?: ProjectOIDC = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Project OIDC ID",
    description:
      "ID of the OpenID Connect provider that may sign this user in. Empty for a SAML provider.",
  })
  public projectOidcId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Fingerprint",
    description:
      "A digest of the settings that made the provider what it was when this was confirmed: its issuer, its addresses, and its certificate or client ID. Once they differ, it is confirmed again.",
  })
  public providerFingerprint?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Two Factor Auth",
    description:
      "Whether the account's second step was passed when this was confirmed. Without it, this signs in no account that has a second step set up.",
    isDefaultValueColumn: true,
    defaultValue: false,
  })
  public isSecondStepPassed?: boolean = undefined;
}
