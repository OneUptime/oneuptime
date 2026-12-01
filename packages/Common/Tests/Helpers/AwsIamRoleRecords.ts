import { JSONObject } from "../../Types/JSON";
import NormalizedSecurityEvent from "../../Types/SecurityEvent/NormalizedSecurityEvent";
import {
  SecurityCaseEventSnapshot,
  buildSecurityCaseEventSnapshot,
} from "../../Types/SecurityCase/SecurityCaseEventEvidence";
import CloudTrailLogParser from "../../Utils/SecurityEvent/LogParsers/CloudTrailLogParser";

/*
 * AN ATTACK'S IAM ROLE CHANGES AS AWS RECORDS AND ANSWERS THEM (#11038),
 * from AWS's own documentation, for the tests of the step "Undo what
 * changed on the account":
 *
 *   - CloudTrail: the CloudTrail User Guide's CreateRole record ("CloudTrail
 *     log file examples", IAM log examples), word for word. AWS documents no
 *     record of the other three calls, so each is that record's envelope
 *     with the call's name and the IAM API Reference's own sample request
 *     as its requestParameters - CloudTrail writes a call's parameters
 *     there, named in camelCase, and records no responseElements for these
 *     three (they answer nothing but a request id).
 *   - IAM's Query API: the IAM API Reference's sample responses of GetRole,
 *     ListAttachedRolePolicies and ListRolePolicies, word for word, and
 *     answers of the same shape for the roles a test sets up - a trust
 *     policy URL-encoded, as GetRole's reference says it is written.
 *   - An inline policy's document (#11377): the IAM API Reference's
 *     PutUserPolicy sample request in the same envelope, and its
 *     GetRolePolicy and GetUserPolicy sample responses, word for word -
 *     each reference says the document comes back URL-encoded (RFC 3986),
 *     as the answers a test sets up write it, though its sample shows it
 *     plain.
 *   - CloudTrail's event history (#11551): the AWS CLI Reference's
 *     lookup-events example output, word for word, and LookupEvents'
 *     answers in the API Reference's response syntax for the records a
 *     test sets up - each record whole, as a JSON string.
 *
 * AWS's pages write a run of tabs and spaces after a policy's "Version",
 * kept here as they have it.
 */

export const AWS_DOCS_GAP: string = "\t\t \t \t ";

// ---------- CloudTrail ----------

// The CloudTrail User Guide's CreateRole record: Saanvi made TestRole, trusting EC2.
export const CREATE_ROLE_RECORD: JSONObject = {
  eventVersion: "1.08",
  userIdentity: {
    type: "IAMUser",
    principalId: "AIDA6ON6E4XEGITEXAMPLE",
    arn: "arn:aws:iam::777777777777:user/Saanvi",
    accountId: "777777777777",
    accessKeyId: "AKIAIOSFODNN7EXAMPLE",
    userName: "Saanvi",
    sessionContext: {
      sessionIssuer: {},
      webIdFederationData: {},
      attributes: {
        creationDate: "2023-07-19T21:11:57Z",
        mfaAuthenticated: "false",
      },
    },
  },
  eventTime: "2023-07-19T21:29:12Z",
  eventSource: "iam.amazonaws.com",
  eventName: "CreateRole",
  awsRegion: "us-east-1",
  sourceIPAddress: "192.0.2.0",
  userAgent:
    "aws-cli/2.13.5 Python/3.11.4 Linux/4.14.255-314-253.539.amzn2.x86_64 exec-env/CloudShell exe/x86_64.amzn.2 prompt/off command/iam.create-role",
  requestParameters: {
    roleName: "TestRole",
    description: "Allows EC2 instances to call AWS services on your behalf.",
    assumeRolePolicyDocument: `{"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":[{"Effect":"Allow","Action":["sts:AssumeRole"],"Principal":{"Service":["ec2.amazonaws.com"]}}]}`,
  },
  responseElements: {
    role: {
      assumeRolePolicyDocument: "{{policy-statement}}",
      arn: "arn:aws:iam::777777777777:role/TestRole",
      roleId: "AROA6ON6E4XEFFEXAMPLE",
      createDate: "Jul 19, 2023 9:29:12 PM",
      roleName: "TestRole",
      path: "/",
    },
  },
  requestID: "ff38f36e-ebd3-425b-9939-EXAMPLE1bbe",
  eventID: "9da77cd0-493f-4c89-8852-EXAMPLEa887c",
  readOnly: false,
  eventType: "AwsApiCall",
  managementEvent: true,
  recipientAccountId: "777777777777",
  eventCategory: "Management",
  tlsDetails: {
    tlsVersion: "TLSv1.2",
    cipherSuite: "ECDHE-RSA-AES128-GCM-SHA256",
    clientProvidedHostHeader: "iam.amazonaws.com",
  },
  sessionCredentialFromConsole: "true",
};

// The account the recorded calls were made in.
export const RECORDED_ACCOUNT: string = "777777777777";

/*
 * Another IAM call, recorded as CloudTrail records CreateRole: its name,
 * its parameters, an event id of its own, and no response elements - a
 * role's call, or a user's (#11377), in the same envelope.
 */
export function recordedRoleCall(data: {
  eventName: string;
  requestParameters: JSONObject;
  eventID: string;
  eventTime?: string | undefined;
  errorCode?: string | undefined;
}): JSONObject {
  return {
    ...CREATE_ROLE_RECORD,
    eventName: data.eventName,
    eventTime: data.eventTime || CREATE_ROLE_RECORD["eventTime"],
    userAgent: `aws-cli/2.13.5 Python/3.11.4 Linux/4.14.255-314-253.539.amzn2.x86_64 exec-env/CloudShell exe/x86_64.amzn.2 prompt/off command/iam.${data.eventName}`,
    requestParameters: data.requestParameters,
    responseElements: null,
    eventID: data.eventID,
    ...(data.errorCode
      ? {
          errorCode: data.errorCode,
          errorMessage: `User: arn:aws:iam::777777777777:user/Saanvi is not authorized to perform: iam:${data.eventName}`,
        }
      : {}),
  };
}

// The IAM API Reference's UpdateAssumeRolePolicy sample request: EC2 may assume S3AccessForEC2Instances.
export const UPDATE_ASSUME_ROLE_POLICY_RECORD: JSONObject = recordedRoleCall({
  eventName: "UpdateAssumeRolePolicy",
  requestParameters: {
    policyDocument: `{"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":[{"Effect":"Allow",\n"Principal":{"Service":["ec2.amazonaws.com"]},"Action":["sts:AssumeRole"]}]}`,
    roleName: "S3AccessForEC2Instances",
  },
  eventID: "3b1e5c2d-6f0a-4b8e-9c7d-EXAMPLE30a11",
});

// The IAM API Reference's AttachRolePolicy sample request: ReadOnlyAccess on ReadOnlyRole.
export const ATTACH_ROLE_POLICY_RECORD: JSONObject = recordedRoleCall({
  eventName: "AttachRolePolicy",
  requestParameters: {
    policyArn: "arn:aws:iam::aws:policy/ReadOnlyAccess",
    roleName: "ReadOnlyRole",
  },
  eventID: "5d2f7a91-0b3c-4e6d-8a1f-EXAMPLE30a12",
});

// The IAM API Reference's PutRolePolicy sample request: S3AccessPolicy, s3:* on everything, in S3Access.
export const PUT_ROLE_POLICY_RECORD: JSONObject = recordedRoleCall({
  eventName: "PutRolePolicy",
  requestParameters: {
    roleName: "S3Access",
    policyName: "S3AccessPolicy",
    policyDocument: `{"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":{"Effect":"Allow","Action":"s3:*","Resource":"*"}}`,
  },
  eventID: "8e4a6c13-2d5f-4f70-b9e2-EXAMPLE30a13",
});

// The IAM API Reference's PutUserPolicy sample request: IAMReadAccess, IAM's reads, on Bob (#11377).
export const PUT_USER_POLICY_RECORD: JSONObject = recordedRoleCall({
  eventName: "PutUserPolicy",
  requestParameters: {
    userName: "Bob",
    policyName: "IAMReadAccess",
    policyDocument: `{"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":{"Effect":"Allow","Action":["iam:Get*", "iam:List*", "iam:Generate*"],"Resource":"*"}}`,
  },
  eventID: "4c1d9e27-7a3b-4d58-a6f0-EXAMPLE30a14",
});

/*
 * An inline policy the attack wrote (#11377): PutRolePolicy or
 * PutUserPolicy in the same envelope, naming the role or the user, the
 * policy, and the document it set as the caller sent it.
 */
export function attackInlinePolicyRecord(data: {
  eventName: "PutRolePolicy" | "PutUserPolicy";
  // The role's name, or the user's.
  subject: string;
  policyName: string;
  policyDocument: string;
  eventID: string;
  eventTime?: string | undefined;
}): JSONObject {
  return recordedRoleCall({
    eventName: data.eventName,
    requestParameters: {
      ...(data.eventName === "PutRolePolicy"
        ? { roleName: data.subject }
        : { userName: data.subject }),
      policyName: data.policyName,
      policyDocument: data.policyDocument,
    },
    eventID: data.eventID,
    eventTime: data.eventTime,
  });
}

/*
 * A record as a case keeps it: read by OneUptime's own CloudTrail parser,
 * as Cloud audit logs and "Your logs" read one, then snapshot as the case's
 * detections keep their events.
 */
export function readRecordedEvent(
  record: JSONObject,
): SecurityCaseEventSnapshot {
  const events: Array<NormalizedSecurityEvent> = CloudTrailLogParser.parse({
    body: JSON.stringify(record),
    attributes: {},
    time: new Date("2026-11-17T21:00:00.000Z"),
  });

  if (events.length !== 1) {
    throw new Error(
      `CloudTrail's parser read ${events.length} events of the record`,
    );
  }

  return buildSecurityCaseEventSnapshot({
    event: events[0] as unknown as { [column: string]: unknown },
  });
}

// ---------- IAM's Query API ----------

// The IAM API Reference's GetRole sample response, word for word.
export const GET_ROLE_SAMPLE_RESPONSE: string = `<GetRoleResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
<GetRoleResult>
  <Role>
    <Path>/application_abc/component_xyz/</Path>
    <Arn>arn:aws:iam::123456789012:role/application_abc/component_xyz/S3Access</Arn>
    <RoleName>S3Access</RoleName>
    <AssumeRolePolicyDocument>
      {"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":[{"Effect":"Allow",
      "Principal":{"Service":["ec2.amazonaws.com"]},"Action":["sts:AssumeRole"]}]}
    </AssumeRolePolicyDocument>
    <CreateDate>2012-05-08T23:34:01Z</CreateDate>
    <RoleId>AROADBQP57FF2AEXAMPLE</RoleId>
    <RoleLastUsed>
      <LastUsedDate>2019-11-20T17:09:20Z</LastUsedDate>
      <Region>us-east-1</Region>
    </RoleLastUsed>
  </Role>
</GetRoleResult>
<ResponseMetadata>
  <RequestId>df37e965-9967-11e1-a4c3-270EXAMPLE04</RequestId>
</ResponseMetadata>
</GetRoleResponse>`;

// The IAM API Reference's ListAttachedRolePolicies sample response, word for word.
export const LIST_ATTACHED_ROLE_POLICIES_SAMPLE_RESPONSE: string = `<ListAttachedRolePoliciesResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
  <ListAttachedRolePoliciesResult>
    <AttachedPolicies>
      <member>
        <PolicyName>ReadOnlyAccess</PolicyName>
        <PolicyArn>arn:aws:iam::aws:policy/ReadOnlyAccess</PolicyArn>
      </member>
    </AttachedPolicies>
    <IsTruncated>false</IsTruncated>
  </ListAttachedRolePoliciesResult>
  <ResponseMetadata>
    <RequestId>9a3b490d-3ea5-11e4-9d0d-6f969EXAMPLE</RequestId>
  </ResponseMetadata>
</ListAttachedRolePoliciesResponse>`;

// The IAM API Reference's ListRolePolicies sample response, word for word.
export const LIST_ROLE_POLICIES_SAMPLE_RESPONSE: string = `<ListRolePoliciesResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
<ListRolePoliciesResult>
  <PolicyNames>
    <member>CloudwatchPutMetricPolicy</member>
    <member>S3AccessPolicy</member>
  </PolicyNames>
  <IsTruncated>false</IsTruncated>
</ListRolePoliciesResult>
<ResponseMetadata>
  <RequestId>8c7e1816-99f0-11e1-a4c3-27EXAMPLE804</RequestId>
</ResponseMetadata>
</ListRolePoliciesResponse>`;

// A role, answered as GetRole's sample answers: its trust policy URL-encoded, as GetRole writes it.
export function getRoleResponse(data: {
  accountId: string;
  roleName: string;
  roleId: string;
  trustPolicy: JSONObject | string;
}): string {
  const policy: string =
    typeof data.trustPolicy === "string"
      ? data.trustPolicy
      : JSON.stringify(data.trustPolicy);

  return `<GetRoleResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
<GetRoleResult>
  <Role>
    <Path>/</Path>
    <Arn>arn:aws:iam::${data.accountId}:role/${data.roleName}</Arn>
    <RoleName>${data.roleName}</RoleName>
    <AssumeRolePolicyDocument>${encodeURIComponent(policy)}</AssumeRolePolicyDocument>
    <CreateDate>2023-07-19T21:29:12Z</CreateDate>
    <RoleId>${data.roleId}</RoleId>
    <RoleLastUsed/>
  </Role>
</GetRoleResult>
<ResponseMetadata>
  <RequestId>df37e965-9967-11e1-a4c3-270EXAMPLE04</RequestId>
</ResponseMetadata>
</GetRoleResponse>`;
}

// The IAM API Reference's GetRolePolicy sample response, word for word: S3Access's S3AccessPolicy (#11377).
export const GET_ROLE_POLICY_SAMPLE_RESPONSE: string = `<GetRolePolicyResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
<GetRolePolicyResult>
  <PolicyName>S3AccessPolicy</PolicyName>
  <RoleName>S3Access</RoleName>
  <PolicyDocument>
  {"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":[{"Effect":"Allow","Action":["s3:*"],"Resource":["*"]}]}
  </PolicyDocument>
</GetRolePolicyResult>
<ResponseMetadata>
  <RequestId>7e7cd8bc-99ef-11e1-a4c3-27EXAMPLE804</RequestId>
</ResponseMetadata>
</GetRolePolicyResponse>`;

// The IAM API Reference's GetUserPolicy sample response, word for word: Bob's AllAccessPolicy (#11377).
export const GET_USER_POLICY_SAMPLE_RESPONSE: string = `<GetUserPolicyResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
 <GetUserPolicyResult>
    <UserName>Bob</UserName>
    <PolicyName>AllAccessPolicy</PolicyName>
    <PolicyDocument>
    {"Version":"2012-10-17",${AWS_DOCS_GAP}"Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}
    </PolicyDocument>
 </GetUserPolicyResult>
 <ResponseMetadata>
    <RequestId>7a62c49f-347e-4fc4-9331-6e8eEXAMPLE</RequestId>
 </ResponseMetadata>
</GetUserPolicyResponse>`;

/*
 * An inline policy's document, answered as GetRolePolicy and GetUserPolicy
 * answer (#11377): URL-encoded, as both references say it is written.
 */
export function getInlinePolicyResponse(data: {
  action: "GetRolePolicy" | "GetUserPolicy";
  // The role's name, or the user's.
  subject: string;
  policyName: string;
  document: JSONObject | string;
}): string {
  const document: string =
    typeof data.document === "string"
      ? data.document
      : JSON.stringify(data.document);
  const subject: string =
    data.action === "GetRolePolicy"
      ? `<RoleName>${data.subject}</RoleName>`
      : `<UserName>${data.subject}</UserName>`;

  return `<${data.action}Response xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
<${data.action}Result>
  <PolicyName>${data.policyName}</PolicyName>
  ${subject}
  <PolicyDocument>${encodeURIComponent(document)}</PolicyDocument>
</${data.action}Result>
<ResponseMetadata>
  <RequestId>7e7cd8bc-99ef-11e1-a4c3-27EXAMPLE804</RequestId>
</ResponseMetadata>
</${data.action}Response>`;
}

// IAM's error, as its Query API writes one: NoSuchEntity once a role is gone.
export function iamErrorBody(code: string, message: string): string {
  return `<ErrorResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/"><Error><Type>Sender</Type><Code>${code}</Code><Message>${message}</Message></Error><RequestId>4f2f7d33-89e7-4d8c-a3c5-EXAMPLE1f00</RequestId></ErrorResponse>`;
}

// ---------- CloudTrail's event history (#11551) ----------

/*
 * The AWS CLI Reference's lookup-events example output, word for word: a
 * lookup of the attribute EventName, ConsoleLogin, answered with the one
 * event and its record whole, as a JSON string (CloudTrailEvent). The CLI
 * writes EventTime as a date; the API answers it in seconds since the
 * epoch (lookupEventsResponse).
 */
export const LOOKUP_EVENTS_CLI_SAMPLE_OUTPUT: JSONObject = {
  Events: [
    {
      EventId: "a1b2c3d4-5678-90ab-cdef-EXAMPLE11111",
      Username: "my-session-name",
      EventTime: "2021-11-18T09:41:02-08:00",
      CloudTrailEvent:
        '{"eventVersion":"1.02","userIdentity":{"type":"AssumedRole","principalId":"AROAJIKPFTA72SWU4L7T4:my-session-name","arn":"arn:aws:sts::123456789012:assumed-role/my-role/my-session-name","accountId":"123456789012","sessionContext":{"attributes":{"mfaAuthenticated":"false","creationDate":"2016-01-26T21:42:12Z"},"sessionIssuer":{"type":"Role","principalId":"AROAJIKPFTA72SWU4L7T4","arn":"arn:aws:iam::123456789012:role/my-role","accountId":"123456789012","userName":"my-role"}}},"eventTime":"2016-01-26T21:42:12Z","eventSource":"signin.amazonaws.com","eventName":"ConsoleLogin","awsRegion":"us-west-2","sourceIPAddress":"72.21.198.70","userAgent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_9_5) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/47.0.2526.111 Safari/537.36","requestParameters":null,"responseElements":{"ConsoleLogin":"Success"},"additionalEventData":{"MobileVersion":"No","MFAUsed":"No"},"eventID":"a1b2c3d4-5678-90ab-cdef-EXAMPLE11111","eventType":"AwsConsoleSignIn","recipientAccountId":"123456789012"}',
      EventName: "ConsoleLogin",
      Resources: [],
    },
  ],
};

/*
 * LookupEvents' answer for records the account's event history holds, as
 * the CloudTrail API Reference's response syntax writes it, in the CLI
 * sample's order: each event's id, who called, when (seconds since the
 * epoch), its record whole as a JSON string, its name, and the source,
 * access key and read-only flag the API adds.
 */
export function lookupEventsResponse(records: Array<JSONObject>): JSONObject {
  return {
    Events: records.map((record: JSONObject): JSONObject => {
      const identity: JSONObject = (record["userIdentity"] || {}) as JSONObject;

      return {
        EventId: record["eventID"] as string,
        Username: (identity["userName"] as string) || "",
        EventTime: Date.parse(record["eventTime"] as string) / 1000,
        CloudTrailEvent: JSON.stringify(record),
        EventName: record["eventName"] as string,
        Resources: [],
        EventSource: record["eventSource"] as string,
        AccessKeyId: (identity["accessKeyId"] as string) || "",
        ReadOnly: String(record["readOnly"] ?? false),
      };
    }),
  };
}

/*
 * CloudTrail's error, as its JSON protocol writes one: AccessDeniedException
 * for a role that may not look events up.
 */
export function cloudTrailErrorBody(code: string, message: string): string {
  return JSON.stringify({ __type: code, Message: message });
}
