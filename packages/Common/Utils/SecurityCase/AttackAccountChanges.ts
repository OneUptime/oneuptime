import { SecurityCaseEventSnapshot } from "../../Types/SecurityCase/SecurityCaseEventEvidence";
import {
  SecurityCaseMatchedDetectionJson,
  SecurityCaseMatchesJson,
} from "../../Types/SecurityCase/SecurityCaseMatches";
import { readAwsPolicyDocument } from "./AwsTrustPolicy";

/*
 * WHAT AN ATTACK CHANGED ON ACCOUNTS (#10603), read from the events of a
 * case: the identity products' own records of access being given - a role,
 * a group, an app, a second factor, a key - and of accounts being made.
 * Each event names the account and what it gave it, so the Fix step "Undo
 * what changed on the account" can ask the product whether each is still
 * there (Server/Utils/SecurityCase/StepChecks/FixAccountChangesStepCheck).
 *
 *   Okta System Log         group.user_membership.add, user.account.
 *                           privilege.grant, user.mfa.factor.activate,
 *                           application.user_membership.add,
 *                           system.api_token.create, user.lifecycle.create
 *   Microsoft Entra ID      Add member to role, Add member to group, Add
 *   (its audit log)         app role assignment to user, User or Admin
 *                           registered security info, Add service principal
 *                           credentials, Update application - Certificates
 *                           and secrets management, Add user
 *   Google Workspace        GRANT_ADMIN_PRIVILEGE, ASSIGN_ROLE,
 *                           ADD_GROUP_MEMBER, CREATE_USER (admin), authorize
 *                           (token), 2sv_enroll (user accounts)
 *   AWS CloudTrail (IAM)    CreateAccessKey, AttachUserPolicy, PutUserPolicy,
 *                           AddUserToGroup, CreateLoginProfile,
 *                           EnableMFADevice, CreateUser - each with the AWS
 *                           account it was made in, and the cloud
 *                           connection that read it, to read it back
 *                           through (#10900) - and a role's: CreateRole (a
 *                           backdoor role), UpdateAssumeRolePolicy (a role
 *                           made to trust someone else, with the trust
 *                           policy it set), AttachRolePolicy and
 *                           PutRolePolicy (a role given more power),
 *                           each with the role as its subject (#11038); an
 *                           inline policy's call (PutUserPolicy,
 *                           PutRolePolicy) with the document it set
 *                           (#11377); each document with the CloudTrail
 *                           event that set it, to read one cut short whole
 *                           again (#11551)
 *
 * Only what succeeded: a refused change gave nothing. Pure, so each event's
 * reading is pinned on its own; the products' read-back is the server's.
 */

// The product an account change was made in, as it names itself.
export enum AccountChangeProvider {
  Okta = "Okta",
  EntraId = "Microsoft Entra ID",
  GoogleWorkspace = "Google Workspace",
  Aws = "AWS",
}

// What the change gave.
export enum AccountChangeKind {
  // An admin role or privilege: Okta's admin roles, Entra ID's directory roles, Google's admin roles.
  AdminRole = "AdminRole",
  // A policy put on the account itself: an IAM user's managed policy attached, or inline policy written (#10900).
  Policy = "Policy",
  // A group the account was put in.
  Group = "Group",
  // An app: assigned in Okta, an app role in Entra ID, access to the account's data in Google Workspace.
  App = "App",
  // A second factor: an Okta factor, Entra ID security info, Google 2-Step Verification, an IAM MFA device.
  MfaDevice = "MfaDevice",
  // A key: an Okta API token, an Entra ID app's secret or certificate, an IAM access key.
  Key = "Key",
  // A password to sign in with that the attack set: an IAM user's console password, its login profile (#10900).
  Password = "Password",
  // An account the attack made - or, an IAM role's change, the role it made (#11038).
  Account = "Account",
  // Who may assume an IAM role: its trust policy, which the attack set (UpdateAssumeRolePolicy, #11038).
  Trust = "Trust",
}

export const ACCOUNT_CHANGE_KINDS: ReadonlyArray<AccountChangeKind> = [
  AccountChangeKind.AdminRole,
  AccountChangeKind.Policy,
  AccountChangeKind.Group,
  AccountChangeKind.App,
  AccountChangeKind.MfaDevice,
  AccountChangeKind.Key,
  AccountChangeKind.Password,
  AccountChangeKind.Account,
  AccountChangeKind.Trust,
];

/*
 * What a change was made to: an account - a user - or an IAM role, which an
 * attack uses to keep its access just as often (#11038). A user and a role
 * of the same name are two things.
 */
export enum AccountChangeSubject {
  Account = "Account",
  Role = "Role",
}

/*
 * The CloudTrail event that set a policy document (#11551): its id
 * (CloudTrail's eventID), and the Region it is recorded in (awsRegion) -
 * IAM's are us-east-1's, and the Region of their own partition in
 * GovCloud and China. "" for what the event does not name.
 */
export interface AccountChangePolicyEvent {
  eventId: string;
  region: string;
}

export interface AccountChange {
  provider: AccountChangeProvider;
  kind: AccountChangeKind;
  // What `account` names: an account, or an IAM role (#11038).
  subject: AccountChangeSubject;
  /*
   * The account it was made to, as the product names it: a sign-in name, a
   * mail address - or, for an Entra ID app's key, the app; for an IAM
   * role's change, the role's name.
   */
  account: string;
  // The product's own id of the account, when the event names it.
  accountId: string;
  // What it gave: its id in the product, when the event names one, and its name.
  objectId: string;
  objectName: string;
  // A second id the read-back needs: an app role's id (Entra ID).
  detailId: string;
  // An Entra ID key's owner: an app registration ("Application") or its service principal.
  ownerType: string;
  /*
   * The cloud account the change was made in, for a product that has
   * several: the AWS account's 12-digit id (CloudTrail's
   * recipientAccountId). "" for the others.
   */
  cloudAccountId: string;
  /*
   * The project's cloud connection whose read brought the event in, when
   * one did (Cloud audit logs): the connection that reaches that account.
   */
  cloudConnectionId: string;
  /*
   * The policy documents the case's events set on what the change names,
   * oldest first, each once, as CloudTrail recorded them - the last is the
   * one the attack left: a role's trust policy (UpdateAssumeRolePolicy's
   * policyDocument, #11038), or an inline policy of a role or a user
   * (PutRolePolicy's, PutUserPolicy's, #11377). What the read-back holds
   * the document IAM has now to. [] for every other change.
   */
  policyDocuments: Array<string>;
  /*
   * The CloudTrail event that set each of policyDocuments, index for index
   * (#11551): what a document cut short at OneUptime's 1,000 characters is
   * read whole again by, from the account's CloudTrail event history. Left
   * out of a change with no documents.
   */
  policyDocumentEvents?: Array<AccountChangePolicyEvent> | undefined;
  // The event that says so: its name in the product, its id and when it happened.
  eventName: string;
  eventUid: string;
  time: string;
}

// The most changes one case's step reads back: each is a product's API call or two.
export const ACCOUNT_CHANGES_MAX: number = 20;

// A document whose event named neither its id nor its Region.
const NO_POLICY_EVENT: AccountChangePolicyEvent = { eventId: "", region: "" };

// The product an event came from, by its vendor and product.
const OKTA_PRODUCT: string = "Okta System Log";
const ENTRA_ID_PRODUCT: string = "Microsoft Entra ID";
const GOOGLE_WORKSPACE_PRODUCT: string = "Google Workspace";

// Okta's placeholder for an object with no natural name.
const OKTA_PLACEHOLDER: string = "unknown";

function attribute(event: SecurityCaseEventSnapshot, key: string): string {
  const value: string | undefined = event.attributes[key];

  return typeof value === "string" ? value.trim() : "";
}

// A modified property's value, as Entra ID writes it: "\"Global Administrator\"".
export function readEntraPropertyValue(value: string): string {
  let text: string = value.trim();

  // A list of one ("[\"...\"]") is its value.
  if (text.startsWith("[") && text.endsWith("]")) {
    text = text.slice(1, -1).trim();
  }

  return text.split('"').join("").trim();
}

// The indexed objects of a flattened list: "target.0.id" - { id }, by index.
function readIndexed(
  event: SecurityCaseEventSnapshot,
  prefix: string,
): Array<Record<string, string>> {
  const items: Map<number, Record<string, string>> = new Map();
  const start: string = `${prefix}.`;

  for (const key of Object.keys(event.attributes)) {
    if (!key.startsWith(start)) {
      continue;
    }

    const rest: string = key.slice(start.length);
    const dot: number = rest.indexOf(".");

    if (dot <= 0) {
      continue;
    }

    const index: number = Number(rest.slice(0, dot));

    if (!Number.isInteger(index) || index < 0 || index > 50) {
      continue;
    }

    const field: string = rest.slice(dot + 1);
    const item: Record<string, string> = items.get(index) || {};

    item[field] = attribute(event, key);
    items.set(index, item);
  }

  return Array.from(items.entries())
    .sort(
      (
        left: [number, Record<string, string>],
        right: [number, Record<string, string>],
      ): number => {
        return left[0] - right[0];
      },
    )
    .map((entry: [number, Record<string, string>]): Record<string, string> => {
      return entry[1];
    });
}

function isProduct(event: SecurityCaseEventSnapshot, product: string): boolean {
  return event.productName.trim().toLowerCase() === product.toLowerCase();
}

function change(
  event: SecurityCaseEventSnapshot,
  data: Pick<AccountChange, "provider" | "kind" | "account" | "eventName"> &
    Partial<AccountChange>,
): AccountChange | null {
  const account: string = data.account.trim();

  if (!account) {
    return null;
  }

  // Each document with the event that set it, an empty one left out with its event.
  const documents: Array<{ policy: string; event: AccountChangePolicyEvent }> =
    (data.policyDocuments || [])
      .map(
        (
          policy: string,
          index: number,
        ): { policy: string; event: AccountChangePolicyEvent } => {
          return {
            policy,
            event: data.policyDocumentEvents?.[index] || NO_POLICY_EVENT,
          };
        },
      )
      .filter((document: { policy: string }): boolean => {
        return Boolean(document.policy.trim());
      });

  return {
    provider: data.provider,
    kind: data.kind,
    subject: data.subject || AccountChangeSubject.Account,
    account,
    accountId: (data.accountId || "").trim(),
    objectId: (data.objectId || "").trim(),
    objectName: (data.objectName || "").trim(),
    detailId: (data.detailId || "").trim(),
    ownerType: (data.ownerType || "").trim(),
    cloudAccountId: (data.cloudAccountId || "").trim(),
    cloudConnectionId: (data.cloudConnectionId || "").trim(),
    policyDocuments: documents.map((document: { policy: string }): string => {
      return document.policy;
    }),
    ...(documents.length > 0
      ? {
          policyDocumentEvents: documents.map(
            (document: {
              event: AccountChangePolicyEvent;
            }): AccountChangePolicyEvent => {
              return document.event;
            },
          ),
        }
      : {}),
    eventName: data.eventName,
    eventUid: event.eventUid,
    time: event.time,
  };
}

// ---------- Okta ----------

interface OktaTarget {
  id: string;
  type: string;
  alternateId: string;
  displayName: string;
}

function oktaTargets(event: SecurityCaseEventSnapshot): Array<OktaTarget> {
  return readIndexed(event, "target").map(
    (item: Record<string, string>): OktaTarget => {
      return {
        id: item["id"] || "",
        type: (item["type"] || "").toLowerCase(),
        alternateId:
          (item["alternateId"] || "").toLowerCase() === OKTA_PLACEHOLDER
            ? ""
            : item["alternateId"] || "",
        displayName: item["displayName"] || "",
      };
    },
  );
}

function oktaName(target: OktaTarget | undefined): string {
  return target ? target.alternateId || target.displayName : "";
}

export function readOktaAccountChange(
  event: SecurityCaseEventSnapshot,
): AccountChange | null {
  const eventType: string = attribute(event, "eventType").toLowerCase();
  const result: string = attribute(event, "outcome.result").toUpperCase();

  if (!eventType || (result && result !== "SUCCESS" && result !== "ALLOW")) {
    return null;
  }

  const targets: Array<OktaTarget> = oktaTargets(event);
  const user: OktaTarget | undefined = targets.find(
    (target: OktaTarget): boolean => {
      return target.type === "user";
    },
  );
  const other: OktaTarget | undefined = targets.find(
    (target: OktaTarget): boolean => {
      return target.type !== "user";
    },
  );
  const account: string = oktaName(user) || event.targetUser;
  const base: Pick<AccountChange, "provider" | "account" | "eventName"> & {
    accountId: string;
  } = {
    provider: AccountChangeProvider.Okta,
    account,
    accountId: user?.id || "",
    eventName: eventType,
  };

  switch (eventType) {
    case "group.user_membership.add":
      return change(event, {
        ...base,
        kind: AccountChangeKind.Group,
        objectId: other?.id || "",
        objectName: other?.displayName || other?.alternateId || "",
      });

    case "user.account.privilege.grant":
      return change(event, {
        ...base,
        kind: AccountChangeKind.AdminRole,
        objectName: attribute(event, "debugContext.debugData.privilegeGranted"),
      });

    case "user.mfa.factor.activate":
      return change(event, {
        ...base,
        kind: AccountChangeKind.MfaDevice,
        objectId: other?.id || "",
        objectName:
          other?.displayName ||
          attribute(event, "debugContext.debugData.factor") ||
          attribute(event, "debugContext.debugData.authenticatorType"),
      });

    case "application.user_membership.add":
      return change(event, {
        ...base,
        kind: AccountChangeKind.App,
        objectId: other?.id || "",
        objectName: other?.displayName || other?.alternateId || "",
      });

    // An API token acts with the rights of the admin who made it: theirs is the change.
    case "system.api_token.create":
      return change(event, {
        ...base,
        account: event.principalUser || account,
        accountId: attribute(event, "actor.id"),
        kind: AccountChangeKind.Key,
        objectId: other?.id || "",
        objectName: other?.displayName || "",
      });

    case "user.lifecycle.create":
      return change(event, { ...base, kind: AccountChangeKind.Account });

    default:
      return null;
  }
}

// ---------- Microsoft Entra ID ----------

interface EntraTarget {
  id: string;
  type: string;
  name: string;
  properties: Record<string, string>;
}

function entraTargets(event: SecurityCaseEventSnapshot): Array<EntraTarget> {
  return readIndexed(event, "targetResources").map(
    (item: Record<string, string>): EntraTarget => {
      const properties: Record<string, string> = {};

      for (let index: number = 0; index < 50; index++) {
        const name: string | undefined =
          item[`modifiedProperties.${index}.displayName`];

        if (name === undefined) {
          continue;
        }

        properties[name] = readEntraPropertyValue(
          item[`modifiedProperties.${index}.newValue`] || "",
        );
      }

      return {
        id: item["id"] || "",
        type: (item["type"] || "").toLowerCase(),
        name: item["userPrincipalName"] || item["displayName"] || "",
        properties,
      };
    },
  );
}

// The audits an Entra ID change is recorded as, by their name, lowercase.
export const ENTRA_ID_ACCOUNT_CHANGE_ACTIVITIES: Record<
  string,
  AccountChangeKind
> = {
  "add member to role": AccountChangeKind.AdminRole,
  "add member to group": AccountChangeKind.Group,
  "add app role assignment to user": AccountChangeKind.App,
  "user registered security info": AccountChangeKind.MfaDevice,
  "admin registered security info": AccountChangeKind.MfaDevice,
  "add service principal credentials": AccountChangeKind.Key,
  "update application – certificates and secrets management":
    AccountChangeKind.Key,
  "update application - certificates and secrets management":
    AccountChangeKind.Key,
  "add user": AccountChangeKind.Account,
};

// A key's id in Entra ID's KeyDescription: "[KeyIdentifier=..., KeyType=...]".
export function readEntraKeyIdentifier(description: string): string {
  const match: RegExpMatchArray | null = description.match(
    /KeyIdentifier=([0-9a-fA-F-]{36})/,
  );

  return match ? match[1]!.toLowerCase() : "";
}

function findProperty(targets: Array<EntraTarget>, name: string): string {
  for (const target of targets) {
    const value: string | undefined = target.properties[name];

    if (value) {
      return value;
    }
  }

  return "";
}

export function readEntraIdAccountChange(
  event: SecurityCaseEventSnapshot,
): AccountChange | null {
  if (
    attribute(event, "entra.log") &&
    attribute(event, "entra.log") !== "AuditLogs"
  ) {
    return null;
  }

  const activity: string = (
    attribute(event, "activityDisplayName") || event.activityName
  )
    .trim()
    .toLowerCase();
  const kind: AccountChangeKind | undefined =
    ENTRA_ID_ACCOUNT_CHANGE_ACTIVITIES[activity];
  const result: string = attribute(event, "result").toLowerCase();

  if (!kind || (result && result !== "success")) {
    return null;
  }

  const targets: Array<EntraTarget> = entraTargets(event);
  const ofType: (type: string) => EntraTarget | undefined = (
    type: string,
  ): EntraTarget | undefined => {
    return targets.find((target: EntraTarget): boolean => {
      return target.type === type;
    });
  };
  const user: EntraTarget | undefined = ofType("user");
  const base: Pick<AccountChange, "provider" | "account" | "eventName"> & {
    accountId: string;
  } = {
    provider: AccountChangeProvider.EntraId,
    account: user?.name || event.targetUser,
    accountId: user?.id || "",
    eventName: attribute(event, "activityDisplayName") || event.activityName,
  };

  switch (kind) {
    case AccountChangeKind.AdminRole: {
      const role: EntraTarget | undefined = ofType("role");

      return change(event, {
        ...base,
        kind,
        // A directory role is known by its template's id in every tenant.
        objectId:
          findProperty(targets, "Role.TemplateId") ||
          findProperty(targets, "Role.ObjectID") ||
          role?.id ||
          "",
        objectName:
          findProperty(targets, "Role.DisplayName") || role?.name || "",
      });
    }

    case AccountChangeKind.Group: {
      const group: EntraTarget | undefined = ofType("group");

      return change(event, {
        ...base,
        kind,
        objectId: group?.id || findProperty(targets, "Group.ObjectID"),
        objectName: group?.name || findProperty(targets, "Group.DisplayName"),
      });
    }

    case AccountChangeKind.App: {
      const servicePrincipal: EntraTarget | undefined =
        ofType("serviceprincipal");

      return change(event, {
        ...base,
        kind,
        objectId:
          servicePrincipal?.id ||
          findProperty(targets, "ServicePrincipal.ObjectID"),
        objectName:
          servicePrincipal?.name ||
          findProperty(targets, "ServicePrincipal.DisplayName"),
        detailId: findProperty(targets, "AppRole.Id"),
      });
    }

    case AccountChangeKind.MfaDevice:
      return change(event, {
        ...base,
        kind,
        objectName: attribute(event, "resultReason"),
      });

    case AccountChangeKind.Key: {
      // The app the key was made for: its registration, or its service principal.
      const owner: EntraTarget | undefined =
        ofType("application") || ofType("serviceprincipal");

      return change(event, {
        ...base,
        kind,
        account: owner?.name || "",
        accountId: owner?.id || "",
        ownerType:
          owner?.type === "application" ? "Application" : "ServicePrincipal",
        objectId: readEntraKeyIdentifier(
          findProperty(targets, "KeyDescription"),
        ),
        objectName:
          findProperty(targets, "KeyDescription")
            .match(/DisplayName=([^\],]+)/)?.[1]
            ?.trim() || "",
      });
    }

    case AccountChangeKind.Account:
      return change(event, { ...base, kind });

    default:
      return null;
  }
}

// ---------- Google Workspace ----------

export function readGoogleWorkspaceAccountChange(
  event: SecurityCaseEventSnapshot,
): AccountChange | null {
  const application: string = attribute(event, "id.applicationName");
  const name: string = attribute(event, "event.name");
  const actor: string = attribute(event, "actor.email") || event.principalUser;
  const userEmail: string = attribute(event, "parameters.USER_EMAIL");
  const base: Pick<AccountChange, "provider" | "eventName"> = {
    provider: AccountChangeProvider.GoogleWorkspace,
    eventName: name,
  };

  if (application === "admin") {
    switch (name) {
      case "GRANT_ADMIN_PRIVILEGE":
        return change(event, {
          ...base,
          kind: AccountChangeKind.AdminRole,
          account: userEmail,
          objectId: "SUPER_ADMIN",
          objectName: "Super Admin",
        });

      case "ASSIGN_ROLE":
        return change(event, {
          ...base,
          kind: AccountChangeKind.AdminRole,
          account: userEmail,
          objectName: attribute(event, "parameters.ROLE_NAME"),
        });

      case "ADD_GROUP_MEMBER":
        return change(event, {
          ...base,
          kind: AccountChangeKind.Group,
          account: userEmail,
          objectName: attribute(event, "parameters.GROUP_EMAIL"),
        });

      case "CREATE_USER":
        return change(event, {
          ...base,
          kind: AccountChangeKind.Account,
          account: userEmail,
        });

      default:
        return null;
    }
  }

  // An app the account gave access to its data: OAuth consent.
  if (application === "token" && name === "authorize") {
    return change(event, {
      ...base,
      kind: AccountChangeKind.App,
      account: actor,
      objectId: attribute(event, "parameters.client_id"),
      objectName:
        attribute(event, "parameters.app_name") ||
        attribute(event, "parameters.client_id"),
    });
  }

  if (application === "user_accounts" && name === "2sv_enroll") {
    return change(event, {
      ...base,
      kind: AccountChangeKind.MfaDevice,
      account: attribute(event, "parameters.affected_email_address") || actor,
    });
  }

  return null;
}

// ---------- AWS CloudTrail ----------

// What each IAM call gives a user, by its name.
export const AWS_IAM_ACCOUNT_CHANGES: Record<string, AccountChangeKind> = {
  CreateAccessKey: AccountChangeKind.Key,
  CreateLoginProfile: AccountChangeKind.Password,
  AttachUserPolicy: AccountChangeKind.Policy,
  PutUserPolicy: AccountChangeKind.Policy,
  AddUserToGroup: AccountChangeKind.Group,
  EnableMFADevice: AccountChangeKind.MfaDevice,
  CreateUser: AccountChangeKind.Account,
};

/*
 * What each IAM call gives a role, by its name (#11038): a role made - a
 * backdoor, often trusting an account outside - a trust policy set, or a
 * managed or inline policy that gives it more power.
 */
export const AWS_IAM_ROLE_CHANGES: Record<string, AccountChangeKind> = {
  CreateRole: AccountChangeKind.Account,
  UpdateAssumeRolePolicy: AccountChangeKind.Trust,
  AttachRolePolicy: AccountChangeKind.Policy,
  PutRolePolicy: AccountChangeKind.Policy,
};

/*
 * The calls that write an inline policy, a user's or a role's (#11377):
 * each sets its whole document, and rewrites a policy of its name.
 */
export const AWS_IAM_INLINE_POLICY_CALLS: ReadonlyArray<string> = [
  "PutUserPolicy",
  "PutRolePolicy",
];

// The attributes a CloudTrail event the cloud connection read carries (CloudAuditSecurityEvents).
const CLOUD_AUDIT_ACCOUNT_ATTRIBUTE: string = "oneuptime.cloud.account_id";
const CLOUD_AUDIT_CONNECTION_ATTRIBUTE: string =
  "oneuptime.cloud.connection_id";

// An AWS account's id: twelve digits.
const AWS_ACCOUNT_ID: RegExp = /^\d{12}$/;

// A managed policy's name, the end of its ARN: "AdministratorAccess" of "arn:aws:iam::aws:policy/AdministratorAccess".
export function readAwsPolicyName(policyArn: string): string {
  const name: string = policyArn.slice(policyArn.lastIndexOf("/") + 1).trim();

  return name || policyArn.trim();
}

/*
 * The AWS account an IAM call was made in: the one that received it, as
 * CloudTrail records it, or the one the connection that read it reads.
 */
function readAwsAccountId(event: SecurityCaseEventSnapshot): string {
  for (const key of [
    "recipientAccountId",
    CLOUD_AUDIT_ACCOUNT_ATTRIBUTE,
    "userIdentity.accountId",
  ]) {
    const value: string = attribute(event, key);

    if (AWS_ACCOUNT_ID.test(value)) {
      return value;
    }
  }

  return "";
}

// How OneUptime's CloudTrail parser names an event it reads: "cloudtrail:<eventID>".
const CLOUDTRAIL_EVENT_UID_PREFIX: string = "cloudtrail:";

/*
 * The CloudTrail event an IAM call is recorded as (#11551): its id, from
 * the record or the event OneUptime made of it, and the Region it is
 * recorded in - what a document it set is read whole again by.
 */
function readPolicyEvent(
  event: SecurityCaseEventSnapshot,
): AccountChangePolicyEvent {
  const uid: string = event.eventUid.trim();

  return {
    eventId:
      attribute(event, "eventID") ||
      (uid.startsWith(CLOUDTRAIL_EVENT_UID_PREFIX)
        ? uid.slice(CLOUDTRAIL_EVENT_UID_PREFIX.length).trim()
        : ""),
    region: attribute(event, "awsRegion"),
  };
}

/*
 * The document a call set, as CloudTrail recorded it, and the event it is
 * recorded as (#11551).
 */
function readPolicyDocument(
  event: SecurityCaseEventSnapshot,
): Pick<AccountChange, "policyDocuments" | "policyDocumentEvents"> {
  return {
    policyDocuments: [attribute(event, "requestParameters.policyDocument")],
    policyDocumentEvents: [readPolicyEvent(event)],
  };
}

/*
 * The document an inline policy's call set (PutRolePolicy, PutUserPolicy,
 * #11377), as CloudTrail recorded it: a call that writes a policy of a
 * name a role or a user already has rewrites it, so the read-back holds
 * the policy to what the attack wrote, never to its name alone. None for a
 * managed policy, attached by its ARN.
 */
function readInlinePolicyDocuments(
  event: SecurityCaseEventSnapshot,
  eventName: string,
): Pick<AccountChange, "policyDocuments" | "policyDocumentEvents"> {
  return AWS_IAM_INLINE_POLICY_CALLS.includes(eventName)
    ? readPolicyDocument(event)
    : { policyDocuments: [] };
}

/*
 * A change to an IAM role (#11038), by the role the call names - never the
 * caller's: a role's call always names it. What it gave, by its id in IAM
 * and its name: a role made, by the id IAM gave it (a role of the same
 * name made since is another); a managed policy by its ARN, an inline one
 * by its name, with the document it set (#11377); a trust policy, as the
 * call set it.
 */
function readAwsRoleChange(
  event: SecurityCaseEventSnapshot,
  data: { eventName: string; kind: AccountChangeKind },
): AccountChange | null {
  const policyArn: string = attribute(event, "requestParameters.policyArn");
  const base: Pick<
    AccountChange,
    | "provider"
    | "kind"
    | "subject"
    | "account"
    | "eventName"
    | "cloudAccountId"
    | "cloudConnectionId"
  > = {
    provider: AccountChangeProvider.Aws,
    kind: data.kind,
    subject: AccountChangeSubject.Role,
    account: attribute(event, "requestParameters.roleName"),
    eventName: data.eventName,
    cloudAccountId: readAwsAccountId(event),
    cloudConnectionId: attribute(event, CLOUD_AUDIT_CONNECTION_ATTRIBUTE),
  };

  switch (data.kind) {
    case AccountChangeKind.Account:
      return change(event, {
        ...base,
        accountId: attribute(event, "responseElements.role.roleId"),
      });

    case AccountChangeKind.Trust:
      return change(event, { ...base, ...readPolicyDocument(event) });

    case AccountChangeKind.Policy:
      return change(event, {
        ...base,
        ...(policyArn
          ? { objectId: policyArn, objectName: readAwsPolicyName(policyArn) }
          : {
              objectName: attribute(event, "requestParameters.policyName"),
              ...readInlinePolicyDocuments(event, data.eventName),
            }),
      });

    default:
      return null;
  }
}

export function readAwsAccountChange(
  event: SecurityCaseEventSnapshot,
): AccountChange | null {
  const eventName: string = attribute(event, "eventName");
  const roleKind: AccountChangeKind | undefined =
    AWS_IAM_ROLE_CHANGES[eventName];
  const kind: AccountChangeKind | undefined =
    AWS_IAM_ACCOUNT_CHANGES[eventName] || roleKind;

  if (
    attribute(event, "eventSource") !== "iam.amazonaws.com" ||
    !kind ||
    attribute(event, "errorCode")
  ) {
    return null;
  }

  if (roleKind) {
    return readAwsRoleChange(event, { eventName, kind: roleKind });
  }

  // The user it was made to; the caller's own user when it names none.
  const user: string =
    attribute(event, "requestParameters.userName") ||
    attribute(event, "userIdentity.userName");
  const policyArn: string = attribute(event, "requestParameters.policyArn");
  // What it gave, by its id in IAM, and its name.
  const objects: Record<AccountChangeKind, { id: string; name: string }> = {
    [AccountChangeKind.Key]: {
      id: attribute(event, "responseElements.accessKey.accessKeyId"),
      name: attribute(event, "responseElements.accessKey.accessKeyId"),
    },
    // A managed policy by its ARN; an inline one has none, only its name.
    [AccountChangeKind.Policy]: policyArn
      ? { id: policyArn, name: readAwsPolicyName(policyArn) }
      : { id: "", name: attribute(event, "requestParameters.policyName") },
    [AccountChangeKind.Group]: {
      id: "",
      name: attribute(event, "requestParameters.groupName"),
    },
    [AccountChangeKind.MfaDevice]: {
      id: attribute(event, "requestParameters.serialNumber"),
      name: attribute(event, "requestParameters.serialNumber"),
    },
    [AccountChangeKind.Password]: { id: "", name: "" },
    [AccountChangeKind.AdminRole]: { id: "", name: "" },
    [AccountChangeKind.App]: { id: "", name: "" },
    [AccountChangeKind.Account]: { id: "", name: "" },
    [AccountChangeKind.Trust]: { id: "", name: "" },
  };

  return change(event, {
    provider: AccountChangeProvider.Aws,
    kind,
    account: user,
    objectId: objects[kind].id,
    objectName: objects[kind].name,
    cloudAccountId: readAwsAccountId(event),
    cloudConnectionId: attribute(event, CLOUD_AUDIT_CONNECTION_ATTRIBUTE),
    // An inline policy's document, as the call set it (#11377).
    ...(policyArn
      ? { policyDocuments: [] }
      : readInlinePolicyDocuments(event, eventName)),
    eventName,
  });
}

// ---------- A case's events ----------

// The change an event records, or null for one that records none.
export function readAccountChange(
  event: SecurityCaseEventSnapshot,
): AccountChange | null {
  if (isProduct(event, OKTA_PRODUCT) || attribute(event, "eventType")) {
    const okta: AccountChange | null = readOktaAccountChange(event);

    if (okta) {
      return okta;
    }
  }

  if (isProduct(event, ENTRA_ID_PRODUCT)) {
    return readEntraIdAccountChange(event);
  }

  if (isProduct(event, GOOGLE_WORKSPACE_PRODUCT)) {
    return readGoogleWorkspaceAccountChange(event);
  }

  return readAwsAccountChange(event);
}

/*
 * One change of each account and thing, whichever event said it first: a
 * user of one name in two AWS accounts is two accounts, and a user and a
 * role of one name are two things (#11038).
 */
function getChangeKey(item: AccountChange): string {
  return [
    item.provider,
    item.kind,
    item.cloudAccountId,
    item.subject,
    (item.accountId || item.account).toLowerCase(),
    (item.objectId || item.objectName).toLowerCase(),
  ].join("|");
}

function byTime(left: { time: string }, right: { time: string }): number {
  return (Date.parse(left.time) || 0) - (Date.parse(right.time) || 0);
}

// One write of a policy document: when, what, and the event that says so.
interface PolicyWrite {
  time: string;
  policy: string;
  event: AccountChangePolicyEvent;
}

/*
 * What tells one write of a document from another: a whole document by
 * its text - the same document written twice is one - and one CloudTrail
 * cut short by its event too (#11551), since two writes can share their
 * first 1,000 characters and differ after them: kept as one, the earlier
 * would be lost, and a policy put back to it read as undone. One event
 * read twice - a detection's, and kept on the case - is one write either
 * way.
 */
function getPolicyWriteKey(write: PolicyWrite): string {
  return readAwsPolicyDocument(write.policy)
    ? write.policy
    : `${write.event.eventId}\n${write.policy}`;
}

/*
 * The changes a case's events record, oldest first, each once: the events
 * its detections matched and the ones kept on it. At most
 * ACCOUNT_CHANGES_MAX. A role's trust policy, set more than once, is one
 * change that keeps every policy the events set, oldest first, each once
 * (#11038): the attack may have let in one account, then another, and a
 * policy left out could be the one still letting it in. An inline policy
 * written more than once keeps every document the same way (#11377). The
 * case's events are few enough to keep them all. A document CloudTrail cut
 * short is one write of its own, with its event (#11551): two of them
 * alike in their first 1,000 characters may be two documents.
 */
export function getAttackAccountChanges(data: {
  matches: SecurityCaseMatchesJson | null;
  keptEvents?: Array<SecurityCaseEventSnapshot> | undefined;
}): Array<AccountChange> {
  const events: Array<SecurityCaseEventSnapshot> = [
    ...(data.matches?.detections || []).flatMap(
      (detection: SecurityCaseMatchedDetectionJson) => {
        return detection.events;
      },
    ),
    ...(data.keptEvents || []),
  ];
  const changes: Map<string, AccountChange> = new Map();
  // Each change's policy documents, as each event set one, by the change's key.
  const policyDocuments: Map<string, Array<PolicyWrite>> = new Map();

  for (const event of events) {
    const found: AccountChange | null = readAccountChange(event);

    if (!found) {
      continue;
    }

    const key: string = getChangeKey(found);
    const known: AccountChange | undefined = changes.get(key);

    found.policyDocuments.forEach((policy: string, index: number): void => {
      policyDocuments.set(key, [
        ...(policyDocuments.get(key) || []),
        {
          time: found.time,
          policy,
          event: found.policyDocumentEvents?.[index] || NO_POLICY_EVENT,
        },
      ]);
    });

    if (!known || Date.parse(found.time) < Date.parse(known.time)) {
      changes.set(key, found);
    }
  }

  return Array.from(changes.entries())
    .map(([key, item]: [string, AccountChange]): AccountChange => {
      const policies: Array<PolicyWrite> | undefined = policyDocuments.get(key);

      if (!policies) {
        return item;
      }

      // Each once, where it was set last: the last is what the attack left.
      const ordered: Array<PolicyWrite> = [];

      for (const entry of [...policies].sort(byTime)) {
        const entryKey: string = getPolicyWriteKey(entry);
        const seen: number = ordered.findIndex(
          (write: PolicyWrite): boolean => {
            return getPolicyWriteKey(write) === entryKey;
          },
        );

        if (seen >= 0) {
          ordered.splice(seen, 1);
        }

        ordered.push(entry);
      }

      return {
        ...item,
        policyDocuments: ordered.map((write: PolicyWrite): string => {
          return write.policy;
        }),
        policyDocumentEvents: ordered.map(
          (write: PolicyWrite): AccountChangePolicyEvent => {
            return write.event;
          },
        ),
      };
    })
    .sort(byTime)
    .slice(0, ACCOUNT_CHANGES_MAX);
}
