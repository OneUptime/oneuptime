import "./Helpers/TestSupport";
import assert from "assert";
import http from "http";
import { AddressInfo } from "net";
import { after, before, describe, test } from "node:test";
import {
  AUTOSCALING_API_VERSION,
  AWS_JSON_ACCEPT,
  AWS_QUERY_ACCEPT,
  AwsClient,
  EC2_API_VERSION,
  ELASTIC_BEANSTALK_API_VERSION,
  RDS_API_VERSION,
  STS_API_VERSION,
} from "../Executors/Cloud/AwsApi";
import {
  AwsAssumedRole,
  AwsCallerIdentity,
  AwsCredentials,
  assumeAwsWriteRole,
  buildAwsSessionPolicy,
  getAwsCallerIdentity,
} from "../Executors/Cloud/AwsCredentials";
import { AwsSignedRequest, signAwsRequest } from "../Executors/Cloud/AwsSigV4";
import { CloudApiError } from "../Executors/Cloud/CloudChange";
import {
  CloudHttpRequest,
  CloudHttpResponse,
  CloudSender,
  MAX_CLOUD_RESPONSE_BYTES,
  fetchTransport,
} from "../Executors/Cloud/CloudHttp";
import { XmlElement } from "../Executors/Cloud/CloudXml";
import {
  AWS_ACCOUNT,
  AWS_TASK_ACCESS_KEY,
  AWS_TASK_CALLER_ARN,
  AWS_TASK_SECRET,
  AWS_TASK_TOKEN,
  AWS_WRITE_ROLE_ARN,
  AwsCall,
  FakeAnswer,
  FakeAws,
  FakeCloud,
  awsJsonError,
  awsQueryAnswerInJson,
  awsQueryError,
  ec2Error,
  jsonReply,
  reply,
  stsCallerIdentityXml,
  xmlReply,
} from "./Helpers/FakeCloud";

/*
 * The AWS client's three protocols through the agent's real request and
 * parse path (AwsClient, getAwsCallerIdentity, assumeAwsWriteRole), against
 * FakeAws, which answers in the format a call asks for as AWS does: a Query
 * service answers a call whose Accept asks for JSON in JSON (STS does),
 * EC2 answers in XML whatever is asked. Issue #12699: the agent asked
 * every service for JSON, so STS answered its caller identity in JSON,
 * which the Query path (XML only) could not read, and the AWS Cloud AI
 * agent could neither say who it was nor make a change.
 *
 * What each call asks for (Accept, signed with its other headers), what it
 * reads, how an error in each protocol's own format reads, and, through
 * the real fetch transport against a local server, what goes on the wire.
 */

const CLOCK_MS: number = Date.parse("2026-12-04T10:00:00.000Z");

// The ECS task role's credentials, which FakeAws knows.
const CREDENTIALS: AwsCredentials = {
  accessKeyId: AWS_TASK_ACCESS_KEY,
  secretAccessKey: AWS_TASK_SECRET,
  sessionToken: AWS_TASK_TOKEN,
  expiresAtMs: null,
  source: "the ECS task role",
};

const FORM_CONTENT_TYPE: string =
  "application/x-www-form-urlencoded; charset=utf-8";

interface FakeAwsSetup {
  aws: FakeAws;
  cloud: FakeCloud;
  send: CloudSender;
}

// A FakeAws on its own, and the sender the agent's client sends through to it.
function fakeAws(): FakeAwsSetup {
  const cloud: FakeCloud = new FakeCloud();
  const aws: FakeAws = new FakeAws(cloud, { nowMs: CLOCK_MS });

  return {
    aws,
    cloud,
    send: (
      request: Omit<CloudHttpRequest, "timeoutInMs" | "maxResponseBytes">,
    ): Promise<CloudHttpResponse> => {
      return cloud.transport({
        ...request,
        timeoutInMs: 5_000,
        maxResponseBytes: MAX_CLOUD_RESPONSE_BYTES,
      });
    },
  };
}

function awsClient(send: CloudSender): AwsClient {
  return new AwsClient({
    send,
    credentials: CREDENTIALS,
    nowMs: (): number => {
      return CLOCK_MS;
    },
    userAgent: "OneUptime test",
    identityName: "the ECS task role",
    describeMissingPermission: (permission: string): string => {
      return `The agent's role lacks ${permission}.`;
    },
  });
}

function callerIdentity(
  send: CloudSender,
  region: string | null = "us-east-1",
): Promise<AwsCallerIdentity> {
  return getAwsCallerIdentity({
    send,
    credentials: CREDENTIALS,
    region,
    nowMs: (): number => {
      return CLOCK_MS;
    },
    userAgent: "OneUptime test",
  });
}

// The headers a request's SigV4 Authorization header signed.
function signedHeadersOf(call: AwsCall): Array<string> {
  const match: RegExpMatchArray | null = (
    call.request.headers["Authorization"] || ""
  ).match(/SignedHeaders=([a-z0-9;-]+),/);

  return match ? (match[1] || "").split(";") : [];
}

// How many headers of this name a request carries, whatever their case.
function countHeaders(headers: Record<string, string>, name: string): number {
  return Object.keys(headers).filter((key: string): boolean => {
    return key.toLowerCase() === name;
  }).length;
}

// A CloudApiError with exactly this message, and what it says about the identity.
function assertCloudApiError(
  err: unknown,
  expected: {
    status: number;
    code: string | null;
    message: string;
    isAccessDenied: boolean;
  },
): true {
  assert.ok(err instanceof CloudApiError, String(err));
  assert.strictEqual(err.message, expected.message);
  assert.strictEqual(err.status, expected.status);
  assert.strictEqual(err.code, expected.code);
  assert.strictEqual(err.isAccessDenied, expected.isAccessDenied);
  return true;
}

// ---- What each protocol asks to be answered in -------------------------------------------

interface QueryCase {
  service: string;
  action: string;
  version: string;
  answer: string;
}

// One call of each Query service the agent's changes use, with an answer in its own XML.
const QUERY_CASES: ReadonlyArray<QueryCase> = [
  {
    service: "sts",
    action: "GetCallerIdentity",
    version: STS_API_VERSION,
    answer: stsCallerIdentityXml(AWS_TASK_CALLER_ARN, AWS_ACCOUNT),
  },
  {
    service: "autoscaling",
    action: "DescribeAutoScalingGroups",
    version: AUTOSCALING_API_VERSION,
    answer: `<DescribeAutoScalingGroupsResponse xmlns="http://autoscaling.amazonaws.com/doc/2011-01-01/"><DescribeAutoScalingGroupsResult><AutoScalingGroups><member><AutoScalingGroupName>web-asg</AutoScalingGroupName></member></AutoScalingGroups></DescribeAutoScalingGroupsResult><ResponseMetadata><RequestId>req-1</RequestId></ResponseMetadata></DescribeAutoScalingGroupsResponse>`,
  },
  {
    service: "rds",
    action: "DescribeDBInstances",
    version: RDS_API_VERSION,
    answer: `<DescribeDBInstancesResponse xmlns="http://rds.amazonaws.com/doc/2014-10-31/"><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>orders</DBInstanceIdentifier></DBInstance></DBInstances></DescribeDBInstancesResult><ResponseMetadata><RequestId>req-1</RequestId></ResponseMetadata></DescribeDBInstancesResponse>`,
  },
  {
    service: "elasticbeanstalk",
    action: "DescribeEnvironments",
    version: ELASTIC_BEANSTALK_API_VERSION,
    answer: `<DescribeEnvironmentsResponse xmlns="http://elasticbeanstalk.amazonaws.com/docs/2010-12-01/"><DescribeEnvironmentsResult><Environments><member><EnvironmentName>web-prod</EnvironmentName></member></Environments></DescribeEnvironmentsResult><ResponseMetadata><RequestId>req-1</RequestId></ResponseMetadata></DescribeEnvironmentsResponse>`,
  },
  {
    service: "ec2",
    action: "DescribeInstances",
    version: EC2_API_VERSION,
    answer: `<?xml version="1.0" encoding="UTF-8"?>\n<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>req-1</requestId><reservationSet><item><instancesSet><item><instanceId>i-0abc</instanceId></item></instancesSet></item></reservationSet></DescribeInstancesResponse>`,
  },
];

describe("what each AWS protocol asks to be answered in", () => {
  test("the formats: XML for Query, JSON for JSON and REST", () => {
    assert.strictEqual(AWS_QUERY_ACCEPT, "application/xml");
    assert.strictEqual(AWS_JSON_ACCEPT, "application/json");
  });

  for (const query of QUERY_CASES) {
    test(`Query: ${query.service}:${query.action} asks for XML in a signed Accept, and reads the XML answer`, async () => {
      const { aws, cloud, send }: FakeAwsSetup = fakeAws();

      aws.handle(`${query.service}:${query.action}`, (): FakeAnswer => {
        return xmlReply(query.answer);
      });

      const root: XmlElement = await awsClient(send).query({
        endpointPrefix: query.service,
        signingName: query.service,
        region: "us-east-1",
        action: query.action,
        version: query.version,
        params: [["Marker", "page 2"]],
        permission: `${query.service}:${query.action}`,
      });
      const call: AwsCall | undefined = aws.calls[0];

      assert.strictEqual(root.name, `${query.action}Response`);
      assert.ok(call);
      assert.strictEqual(call.protocol, "query");
      assert.strictEqual(call.accept, "application/xml");
      assert.strictEqual(
        call.request.headers["Content-Type"],
        FORM_CONTENT_TYPE,
      );
      assert.strictEqual(
        call.request.body,
        `Action=${query.action}&Version=${query.version}&Marker=page%202`,
      );
      assert.strictEqual(countHeaders(call.request.headers, "accept"), 1);
      assert.deepStrictEqual(signedHeadersOf(call), [
        "accept",
        "content-type",
        "host",
        "x-amz-date",
        "x-amz-security-token",
      ]);
      assert.deepStrictEqual(aws.signatureFailures, []);
      assert.deepStrictEqual(aws.formatMismatches(), []);
      assert.strictEqual(cloud.requests.length, 1);
    });
  }

  const jsonCases: ReadonlyArray<{
    service: string;
    target: string;
    jsonVersion: "1.0" | "1.1";
    action: string;
  }> = [
    {
      service: "ecs",
      target: "AmazonEC2ContainerServiceV20141113.DescribeServices",
      jsonVersion: "1.1",
      action: "ecs:DescribeServices",
    },
    {
      service: "application-autoscaling",
      target: "AnyScaleFrontendService.DescribeScalableTargets",
      jsonVersion: "1.1",
      action: "application-autoscaling:DescribeScalableTargets",
    },
    {
      service: "sqs",
      target: "AmazonSQS.GetQueueAttributes",
      jsonVersion: "1.0",
      action: "sqs:GetQueueAttributes",
    },
    {
      service: "apprunner",
      target: "AppRunner.DescribeService",
      jsonVersion: "1.0",
      action: "apprunner:DescribeService",
    },
  ];

  for (const json of jsonCases) {
    test(`JSON ${json.jsonVersion}: ${json.action} asks for JSON in a signed Accept, and reads the JSON answer`, async () => {
      const { aws, send }: FakeAwsSetup = fakeAws();

      aws.handle(json.action, (): FakeAnswer => {
        return jsonReply({ answered: json.action }, 200, {
          "content-type": `application/x-amz-json-${json.jsonVersion}`,
        });
      });

      const answer: Record<string, unknown> = await awsClient(send).json({
        endpointPrefix: json.service,
        signingName: json.service,
        region: "us-east-1",
        target: json.target,
        jsonVersion: json.jsonVersion,
        body: { name: "orders" },
        permission: json.action,
      });
      const call: AwsCall | undefined = aws.calls[0];

      assert.deepStrictEqual(answer, { answered: json.action });
      assert.ok(call);
      assert.strictEqual(call.protocol, "json");
      assert.strictEqual(call.accept, "application/json");
      assert.strictEqual(
        call.request.headers["Content-Type"],
        `application/x-amz-json-${json.jsonVersion}`,
      );
      assert.strictEqual(call.request.headers["X-Amz-Target"], json.target);
      assert.strictEqual(countHeaders(call.request.headers, "accept"), 1);
      assert.deepStrictEqual(signedHeadersOf(call), [
        "accept",
        "content-type",
        "host",
        "x-amz-date",
        "x-amz-security-token",
        "x-amz-target",
      ]);
      assert.deepStrictEqual(aws.signatureFailures, []);
      assert.deepStrictEqual(aws.formatMismatches(), []);
    });
  }

  test("REST (Lambda): asks for JSON in a signed Accept, with a body and without one", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("lambda:GetFunctionConcurrency", (): FakeAnswer => {
      return jsonReply({ ReservedConcurrentExecutions: 5 });
    });
    aws.handle("lambda:PutFunctionConcurrency", (): FakeAnswer => {
      return jsonReply({ ReservedConcurrentExecutions: 10 });
    });

    const client: AwsClient = awsClient(send);
    const read: Record<string, unknown> = await client.rest({
      endpointPrefix: "lambda",
      signingName: "lambda",
      region: "us-east-1",
      method: "GET",
      segments: ["2019-09-30", "functions", "checkout", "concurrency"],
      permission: "lambda:GetFunctionConcurrency",
    });
    const written: Record<string, unknown> = await client.rest({
      endpointPrefix: "lambda",
      signingName: "lambda",
      region: "us-east-1",
      method: "PUT",
      segments: ["2017-03-31", "functions", "checkout", "concurrency"],
      body: { ReservedConcurrentExecutions: 10 },
      permission: "lambda:PutFunctionConcurrency",
    });
    const [get, put]: Array<AwsCall | undefined> = aws.calls;

    assert.deepStrictEqual(read, { ReservedConcurrentExecutions: 5 });
    assert.deepStrictEqual(written, { ReservedConcurrentExecutions: 10 });
    assert.ok(get && put);
    assert.strictEqual(get.protocol, "rest");
    assert.strictEqual(get.accept, "application/json");
    assert.strictEqual(get.request.body, null);
    assert.strictEqual(countHeaders(get.request.headers, "content-type"), 0);
    assert.deepStrictEqual(signedHeadersOf(get), [
      "accept",
      "host",
      "x-amz-date",
      "x-amz-security-token",
    ]);
    assert.strictEqual(put.protocol, "rest");
    assert.strictEqual(put.accept, "application/json");
    assert.strictEqual(put.request.headers["Content-Type"], "application/json");
    assert.deepStrictEqual(signedHeadersOf(put), [
      "accept",
      "content-type",
      "host",
      "x-amz-date",
      "x-amz-security-token",
    ]);
    assert.deepStrictEqual(aws.signatureFailures, []);
    assert.deepStrictEqual(aws.formatMismatches(), []);
  });

  test("the fake answers as AWS does: a Query service answers JSON to a call that asks for it, EC2 never does", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const ec2Answer: string = (
      QUERY_CASES.find((query: QueryCase): boolean => {
        return query.service === "ec2";
      }) as QueryCase
    ).answer;

    aws.handle("ec2:DescribeInstances", (): FakeAnswer => {
      return xmlReply(ec2Answer);
    });

    // A call signed as the agent signed every call before #12699: Accept: application/json.
    const ask: (
      service: string,
      body: string,
      accept: string,
    ) => Promise<CloudHttpResponse> = (
      service: string,
      body: string,
      accept: string,
    ): Promise<CloudHttpResponse> => {
      const host: string = `${service}.us-east-1.amazonaws.com`;
      const signed: AwsSignedRequest = signAwsRequest({
        method: "POST",
        path: "/",
        query: {},
        host,
        headers: { Accept: accept, "Content-Type": FORM_CONTENT_TYPE },
        body,
        service,
        region: "us-east-1",
        date: new Date(CLOCK_MS),
        credentials: CREDENTIALS,
      });

      return send({
        method: "POST",
        url: `https://${host}/`,
        headers: signed.headers,
        body,
      });
    };
    const identity: string = "Action=GetCallerIdentity&Version=2011-06-15";
    const asJson: CloudHttpResponse = await ask(
      "sts",
      identity,
      "application/json",
    );

    // The shape aws-iam-authenticator reads from STS.
    assert.strictEqual(asJson.status, 200);
    assert.strictEqual(asJson.headers["content-type"], "application/json");
    assert.deepStrictEqual(JSON.parse(asJson.body), {
      GetCallerIdentityResponse: {
        GetCallerIdentityResult: {
          Arn: AWS_TASK_CALLER_ARN,
          UserId: "AROAEXAMPLE:agent",
          Account: AWS_ACCOUNT,
        },
        ResponseMetadata: { RequestId: "01234567-89ab-cdef-0123-456789abcdef" },
      },
    });

    const asXml: CloudHttpResponse = await ask(
      "sts",
      identity,
      "application/xml",
    );

    assert.strictEqual(asXml.headers["content-type"], "text/xml");
    assert.strictEqual(
      asXml.body,
      stsCallerIdentityXml(AWS_TASK_CALLER_ARN, AWS_ACCOUNT),
    );

    const ec2: CloudHttpResponse = await ask(
      "ec2",
      "Action=DescribeInstances&Version=2016-11-15",
      "application/json",
    );

    // EC2 answers in XML whatever is asked.
    assert.strictEqual(ec2.status, 200);
    assert.strictEqual(ec2.headers["content-type"], "text/xml");
    assert.strictEqual(ec2.body, ec2Answer);
  });

  test("a Query service's error, asked for in JSON, is STS's JSON error; a list is a list", () => {
    assert.deepStrictEqual(
      JSON.parse(
        awsQueryAnswerInJson(
          awsQueryError(
            "InvalidClientTokenId",
            "The security token included in the request is invalid.",
          ),
        ).body,
      ),
      {
        Error: {
          Type: "Sender",
          Code: "InvalidClientTokenId",
          Message: "The security token included in the request is invalid.",
        },
        RequestId: "req-1",
      },
    );
    assert.deepStrictEqual(
      JSON.parse(
        awsQueryAnswerInJson(
          xmlReply(
            "<ListResponse><Items><member>a</member><member>b</member></Items><constructor>c</constructor></ListResponse>",
          ),
        ).body,
      ),
      { ListResponse: { Items: { member: ["a", "b"] }, constructor: "c" } },
    );

    // Anything but XML is answered as it is.
    const json: CloudHttpResponse = jsonReply({ already: "json" });

    assert.strictEqual(awsQueryAnswerInJson(json), json);
  });
});

// ---- STS: the caller identity and the write role's sessions ------------------------------

describe("STS (#12699)", () => {
  test("the caller identity: asked for in XML at the agent's Region, read from STS's XML answer", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const identity: AwsCallerIdentity = await callerIdentity(send, "eu-west-1");
    const call: AwsCall | undefined = aws.callsTo("sts:GetCallerIdentity")[0];

    assert.deepStrictEqual(identity, {
      account: AWS_ACCOUNT,
      arn: AWS_TASK_CALLER_ARN,
    });
    assert.ok(call);
    assert.strictEqual(
      call.url.toString(),
      "https://sts.eu-west-1.amazonaws.com/",
    );
    assert.strictEqual(call.region, "eu-west-1");
    assert.strictEqual(call.accept, "application/xml");
    assert.deepStrictEqual(call.form, {
      Action: "GetCallerIdentity",
      Version: "2011-06-15",
    });
    assert.deepStrictEqual(aws.signatureFailures, []);
  });

  test("the caller identity without a Region: the global endpoint, signed for us-east-1, asked for in XML", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    assert.strictEqual((await callerIdentity(send, null)).account, AWS_ACCOUNT);
    assert.strictEqual(
      aws.calls[0]?.url.toString(),
      "https://sts.amazonaws.com/",
    );
    assert.strictEqual(aws.calls[0]?.region, "us-east-1");
    assert.strictEqual(aws.calls[0]?.accept, "application/xml");
  });

  test("STS's JSON answer, had it come anyway, is never read: the message says what came back", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    // What STS answered the agent that asked for JSON.
    aws.handle("sts:GetCallerIdentity", (): FakeAnswer => {
      return awsQueryAnswerInJson(
        xmlReply(stsCallerIdentityXml(AWS_TASK_CALLER_ARN, AWS_ACCOUNT)),
      );
    });

    await assert.rejects(callerIdentity(send), (err: unknown): true => {
      return assertCloudApiError(err, {
        status: 200,
        code: null,
        message:
          "AWS answered sts:GetCallerIdentity, but not with XML the agent can read (it answered application/json).",
        isAccessDenied: false,
      });
    });
  });

  test("an answer the agent cannot read says only what it knows: unreadable XML, no type, too large", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const answers: Array<CloudHttpResponse> = [
      xmlReply("<GetCallerIdentityResponse><Unclosed>"),
      reply(200, "neither"),
      {
        ...xmlReply(stsCallerIdentityXml(AWS_TASK_CALLER_ARN, AWS_ACCOUNT)),
        truncated: true,
      },
    ];

    aws.handle("sts:GetCallerIdentity", (): FakeAnswer => {
      return answers.shift() as CloudHttpResponse;
    });

    for (const ending of ["", "", " (the answer is too large)"]) {
      await assert.rejects(callerIdentity(send), (err: unknown): true => {
        return assertCloudApiError(err, {
          status: 200,
          code: null,
          message: `AWS answered sts:GetCallerIdentity, but not with XML the agent can read${ending}.`,
          isAccessDenied: false,
        });
      });
    }
  });

  test("an XML answer without a 12-digit account is no identity", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("sts:GetCallerIdentity", (): FakeAnswer => {
      return xmlReply(stsCallerIdentityXml(AWS_TASK_CALLER_ARN, "12345"));
    });

    await assert.rejects(callerIdentity(send), {
      message: "STS GetCallerIdentity answered without an account.",
    });
  });

  test("AssumeRole (every change with a write role): asked for in XML, the session read from STS's XML answer", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const assumed: AwsAssumedRole = await assumeAwsWriteRole({
      send,
      base: CREDENTIALS,
      roleArn: AWS_WRITE_ROLE_ARN,
      sessionName: "oneuptime-ai-reboot-instance-0a1b2c3d",
      policy: buildAwsSessionPolicy({
        permissions: ["rds:RebootDBInstance", "rds:DescribeDBInstances"],
        writeResources: [`arn:aws:rds:us-east-1:${AWS_ACCOUNT}:db:orders`],
      }),
      region: "us-east-1",
      nowMs: (): number => {
        return CLOCK_MS;
      },
      userAgent: "OneUptime test",
    });
    const call: AwsCall | undefined = aws.callsTo("sts:AssumeRole")[0];

    assert.deepStrictEqual(assumed, {
      credentials: {
        accessKeyId: "ASIASESSION000000001",
        secretAccessKey: "session-secret-1",
        sessionToken: "session-token-1",
        expiresAtMs: CLOCK_MS + 15 * 60 * 1000,
        source: `arn:aws:sts::${AWS_ACCOUNT}:assumed-role/OneUptimeAiAgentWrite/oneuptime-ai-reboot-instance-0a1b2c3d`,
      },
      assumedRoleArn: `arn:aws:sts::${AWS_ACCOUNT}:assumed-role/OneUptimeAiAgentWrite/oneuptime-ai-reboot-instance-0a1b2c3d`,
      account: AWS_ACCOUNT,
    });
    assert.ok(call);
    assert.strictEqual(call.accept, "application/xml");
    assert.strictEqual(call.form["RoleArn"], AWS_WRITE_ROLE_ARN);
    assert.strictEqual(call.form["DurationSeconds"], "900");
    assert.deepStrictEqual(aws.signatureFailures, []);
  });

  test("AssumeRole's session in STS's JSON, had it come anyway, is never read", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("sts:AssumeRole", (): FakeAnswer => {
      return jsonReply({
        AssumeRoleResponse: {
          AssumeRoleResult: {
            Credentials: {
              AccessKeyId: "ASIAJSON",
              SecretAccessKey: "json-secret",
              SessionToken: "json-token",
              Expiration: 1796990000,
            },
          },
        },
      });
    });

    await assert.rejects(
      assumeAwsWriteRole({
        send,
        base: CREDENTIALS,
        roleArn: AWS_WRITE_ROLE_ARN,
        sessionName: "oneuptime-ai-whoami-0a1b2c3d",
        policy: buildAwsSessionPolicy({ permissions: [], writeResources: [] }),
        region: "us-east-1",
        nowMs: (): number => {
          return CLOCK_MS;
        },
        userAgent: "OneUptime test",
      }),
      {
        message:
          "AWS answered sts:AssumeRole, but not with XML the agent can read (it answered application/json).",
      },
    );
  });
});

// ---- How an error reads, in each protocol's own format -----------------------------------

describe("an AWS error, read from each protocol's own format", () => {
  test("STS (Query, XML): credentials AWS did not accept are no missing permission, in one sentence", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("sts:GetCallerIdentity", (): FakeAnswer => {
      return awsQueryError(
        "InvalidClientTokenId",
        "The security token included in the request is invalid.",
        403,
      );
    });

    await assert.rejects(callerIdentity(send), (err: unknown): true => {
      return assertCloudApiError(err, {
        status: 403,
        code: "InvalidClientTokenId",
        message:
          "AWS refused sts:GetCallerIdentity (HTTP 403 InvalidClientTokenId): The security token included in the request is invalid. AWS did not accept the credentials of the ECS task role: they may have expired, or the agent's clock may be off.",
        isAccessDenied: false,
      });
    });
    assert.strictEqual(aws.calls[0]?.accept, "application/xml");
  });

  test("STS (Query, XML): an expired session token and a signature AWS did not match read as the credentials too", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const errors: Array<CloudHttpResponse> = [
      awsQueryError(
        "ExpiredToken",
        "The security token included in the request is expired",
        400,
      ),
      awsQueryError(
        "SignatureDoesNotMatch",
        "The request signature we calculated does not match the signature you provided. Check your AWS Secret Access Key and signing method. Consult the service documentation for details.",
        403,
      ),
    ];

    aws.handle("sts:GetCallerIdentity", (): FakeAnswer => {
      return errors.shift() as CloudHttpResponse;
    });

    await assert.rejects(callerIdentity(send), (err: unknown): true => {
      return assertCloudApiError(err, {
        status: 400,
        code: "ExpiredToken",
        message:
          "AWS refused sts:GetCallerIdentity (HTTP 400 ExpiredToken): The security token included in the request is expired. AWS did not accept the credentials of the ECS task role: they may have expired, or the agent's clock may be off.",
        isAccessDenied: false,
      });
    });
    await assert.rejects(callerIdentity(send), (err: unknown): true => {
      return assertCloudApiError(err, {
        status: 403,
        code: "SignatureDoesNotMatch",
        message:
          "AWS refused sts:GetCallerIdentity (HTTP 403 SignatureDoesNotMatch): The request signature we calculated does not match the signature you provided. Check your AWS Secret Access Key and signing method. Consult the service documentation for details. AWS did not accept the credentials of the ECS task role: they may have expired, or the agent's clock may be off.",
        isAccessDenied: false,
      });
    });
  });

  test("STS (Query, XML): AssumeRole refused names who may not assume what", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("sts:AssumeRole", (): FakeAnswer => {
      return awsQueryError(
        "AccessDenied",
        `User: ${AWS_TASK_CALLER_ARN} is not authorized to perform: sts:AssumeRole on resource: ${AWS_WRITE_ROLE_ARN}`,
        403,
      );
    });

    await assert.rejects(
      assumeAwsWriteRole({
        send,
        base: CREDENTIALS,
        roleArn: AWS_WRITE_ROLE_ARN,
        sessionName: "oneuptime-ai-whoami-0a1b2c3d",
        policy: buildAwsSessionPolicy({ permissions: [], writeResources: [] }),
        region: "us-east-1",
        nowMs: (): number => {
          return CLOCK_MS;
        },
        userAgent: "OneUptime test",
      }),
      (err: unknown): true => {
        return assertCloudApiError(err, {
          status: 403,
          code: "AccessDenied",
          message: `AWS refused sts:AssumeRole (HTTP 403 AccessDenied): User: ${AWS_TASK_CALLER_ARN} is not authorized to perform: sts:AssumeRole on resource: ${AWS_WRITE_ROLE_ARN}. The agent's own identity (the ECS task role) may not assume ${AWS_WRITE_ROLE_ARN}: the write role's trust policy must name the agent's task role, and the task role needs sts:AssumeRole on the write role (the setup command sets up both).`,
          isAccessDenied: true,
        });
      },
    );
  });

  test("EC2 (EC2 Query, XML in Response/Errors): a missing permission is named", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("ec2:StartInstances", (): FakeAnswer => {
      return ec2Error(
        "UnauthorizedOperation",
        "You are not authorized to perform this operation.",
        403,
      );
    });

    await assert.rejects(
      awsClient(send).query({
        endpointPrefix: "ec2",
        signingName: "ec2",
        region: "us-east-1",
        action: "StartInstances",
        version: EC2_API_VERSION,
        params: [["InstanceId.1", "i-0abc"]],
        permission: "ec2:StartInstances",
      }),
      (err: unknown): true => {
        return assertCloudApiError(err, {
          status: 403,
          code: "UnauthorizedOperation",
          message:
            "AWS refused ec2:StartInstances (HTTP 403 UnauthorizedOperation): You are not authorized to perform this operation. The agent's role lacks ec2:StartInstances.",
          isAccessDenied: true,
        });
      },
    );
  });

  test("RDS and Auto Scaling (Query, XML): a resource that is not there and a throttle are neither credentials nor permission", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();

    aws.handle("rds:DescribeDBInstances", (): FakeAnswer => {
      return awsQueryError(
        "DBInstanceNotFound",
        "DBInstance orders not found.",
        404,
      );
    });
    aws.handle("autoscaling:SetDesiredCapacity", (): FakeAnswer => {
      return awsQueryError("Throttling", "Rate exceeded", 400);
    });

    const client: AwsClient = awsClient(send);

    await assert.rejects(
      client.query({
        endpointPrefix: "rds",
        signingName: "rds",
        region: "us-east-1",
        action: "DescribeDBInstances",
        version: RDS_API_VERSION,
        params: [["DBInstanceIdentifier", "orders"]],
        permission: "rds:DescribeDBInstances",
      }),
      (err: unknown): true => {
        return assertCloudApiError(err, {
          status: 404,
          code: "DBInstanceNotFound",
          message:
            "AWS refused rds:DescribeDBInstances (HTTP 404 DBInstanceNotFound): DBInstance orders not found.",
          isAccessDenied: false,
        });
      },
    );
    await assert.rejects(
      client.query({
        endpointPrefix: "autoscaling",
        signingName: "autoscaling",
        region: "us-east-1",
        action: "SetDesiredCapacity",
        version: AUTOSCALING_API_VERSION,
        params: [["AutoScalingGroupName", "web-asg"]],
        permission: "autoscaling:SetDesiredCapacity",
      }),
      (err: unknown): true => {
        return assertCloudApiError(err, {
          status: 400,
          code: "Throttling",
          message:
            "AWS refused autoscaling:SetDesiredCapacity (HTTP 400 Throttling): Rate exceeded.",
          isAccessDenied: false,
        });
      },
    );
    assert.deepStrictEqual(aws.formatMismatches(), []);
  });

  test("a session policy's denial of a Query call is written in XML, as AWS writes it, and read", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const assumed: AwsAssumedRole = await assumeAwsWriteRole({
      send,
      base: CREDENTIALS,
      roleArn: AWS_WRITE_ROLE_ARN,
      sessionName: "oneuptime-ai-reboot-instance-0a1b2c3d",
      // Reads only: the reboot is not allowed.
      policy: buildAwsSessionPolicy({
        permissions: ["rds:DescribeDBInstances"],
        writeResources: [],
      }),
      region: "us-east-1",
      nowMs: (): number => {
        return CLOCK_MS;
      },
      userAgent: "OneUptime test",
    });
    const session: AwsClient = new AwsClient({
      send,
      credentials: assumed.credentials,
      nowMs: (): number => {
        return CLOCK_MS;
      },
      userAgent: "OneUptime test",
      identityName: assumed.assumedRoleArn,
      describeMissingPermission: (permission: string): string => {
        return `The write role lacks ${permission}.`;
      },
    });

    await assert.rejects(
      session.query({
        endpointPrefix: "rds",
        signingName: "rds",
        region: "us-east-1",
        action: "RebootDBInstance",
        version: RDS_API_VERSION,
        params: [["DBInstanceIdentifier", "orders"]],
        permission: "rds:RebootDBInstance",
      }),
      (err: unknown): true => {
        return assertCloudApiError(err, {
          status: 403,
          code: "AccessDenied",
          message:
            "AWS refused rds:RebootDBInstance (HTTP 403 AccessDenied): User: session is not authorized to perform: rds:RebootDBInstance because no session policy allows the rds:RebootDBInstance action. The write role lacks rds:RebootDBInstance.",
          isAccessDenied: true,
        });
      },
    );
    assert.deepStrictEqual(aws.policyDenials, ["rds:RebootDBInstance"]);
    assert.deepStrictEqual(aws.formatMismatches(), []);
  });

  test("JSON protocols keep their own errors (__type) and say what came back when it is not JSON", async () => {
    const { aws, send }: FakeAwsSetup = fakeAws();
    const answers: Array<CloudHttpResponse> = [
      awsJsonError(
        "com.amazonaws.ecs#ClientException",
        "The service is draining.",
      ),
      reply(200, "<html><body>Proxy error</body></html>", {
        "Content-Type": "text/html; charset=utf-8",
      }),
    ];

    aws.handle("ecs:UpdateService", (): FakeAnswer => {
      return answers.shift() as CloudHttpResponse;
    });

    const update: () => Promise<Record<string, unknown>> = (): Promise<
      Record<string, unknown>
    > => {
      return awsClient(send).json({
        endpointPrefix: "ecs",
        signingName: "ecs",
        region: "us-east-1",
        target: "AmazonEC2ContainerServiceV20141113.UpdateService",
        jsonVersion: "1.1",
        body: { cluster: "prod", service: "web" },
        permission: "ecs:UpdateService",
      });
    };

    await assert.rejects(update(), (err: unknown): true => {
      return assertCloudApiError(err, {
        status: 400,
        code: "ClientException",
        message:
          "AWS refused ecs:UpdateService (HTTP 400 ClientException): The service is draining.",
        isAccessDenied: false,
      });
    });
    await assert.rejects(update(), (err: unknown): true => {
      return assertCloudApiError(err, {
        status: 200,
        code: null,
        message:
          "AWS answered ecs:UpdateService, but not with JSON the agent can read (it answered text/html).",
        isAccessDenied: false,
      });
    });
  });
});

// ---- On the wire: the real fetch transport against a local server ------------------------

/*
 * The agent's own fetch transport to a local server that hands each
 * request, as it arrived, to FakeAws at the AWS address it was signed for:
 * what fetch puts on the wire is what AWS would check the signature of
 * and choose the answer's format from.
 */
describe("on the wire, through the agent's fetch transport", () => {
  const cloud: FakeCloud = new FakeCloud();
  const aws: FakeAws = new FakeAws(cloud, { nowMs: CLOCK_MS });
  // The raw headers of each request the server received: [name, value, name, value, ...].
  const received: Array<Array<string>> = [];
  let server: http.Server;
  let base: string;

  before(async () => {
    server = http.createServer(
      (request: http.IncomingMessage, response: http.ServerResponse): void => {
        const chunks: Array<Buffer> = [];

        request.on("data", (chunk: Buffer): void => {
          chunks.push(chunk);
        });
        request.on("end", (): void => {
          const headers: Record<string, string> = {};

          received.push(request.rawHeaders);

          for (const [name, value] of Object.entries(request.headers)) {
            headers[name] = Array.isArray(value)
              ? value.join(", ")
              : value || "";
          }

          const body: string = Buffer.concat(chunks).toString("utf8");

          cloud
            .transport({
              method: (request.method || "GET") as CloudHttpRequest["method"],
              url: `https://${headers["x-test-aws-host"] || ""}${request.url || "/"}`,
              headers,
              body: body ? body : null,
              timeoutInMs: 5_000,
              maxResponseBytes: MAX_CLOUD_RESPONSE_BYTES,
            })
            .then((answer: CloudHttpResponse): void => {
              response.writeHead(answer.status, {
                "Content-Type": answer.headers["content-type"] || "text/plain",
              });
              response.end(answer.body);
            })
            .catch((err: unknown): void => {
              response.writeHead(500);
              response.end(String(err));
            });
        });
      },
    );

    await new Promise<void>((resolve: () => void): void => {
      server.listen(0, "127.0.0.1", resolve);
    });
    base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  });

  after(async () => {
    server.closeAllConnections();
    await new Promise<void>((resolve: () => void): void => {
      server.close((): void => {
        resolve();
      });
    });
  });

  // The agent's fetch transport, to the local server instead of AWS; the AWS host rides along.
  const send: CloudSender = (
    request: Omit<CloudHttpRequest, "timeoutInMs" | "maxResponseBytes">,
  ): Promise<CloudHttpResponse> => {
    const url: URL = new URL(request.url);

    return fetchTransport({
      ...request,
      url: `${base}${url.pathname}${url.search}`,
      headers: { ...request.headers, "X-Test-Aws-Host": url.host },
      timeoutInMs: 5_000,
      maxResponseBytes: MAX_CLOUD_RESPONSE_BYTES,
    });
  };

  // Every Accept header one request carried on the wire.
  const acceptsOf: (raw: Array<string> | undefined) => Array<string> = (
    raw: Array<string> | undefined,
  ): Array<string> => {
    const values: Array<string> = [];

    for (let index: number = 0; index + 1 < (raw || []).length; index += 2) {
      if ((raw?.[index] || "").toLowerCase() === "accept") {
        values.push(raw?.[index + 1] || "");
      }
    }

    return values;
  };

  test("Query asks for XML, JSON and REST for JSON: one Accept each, as signed, and each answer is read", async () => {
    aws.handle("ecs:DescribeServices", (): FakeAnswer => {
      return jsonReply({ services: [{ serviceName: "web" }], failures: [] });
    });
    aws.handle("lambda:GetFunctionConcurrency", (): FakeAnswer => {
      return jsonReply({ ReservedConcurrentExecutions: 5 });
    });

    const identity: AwsCallerIdentity = await callerIdentity(send);
    const client: AwsClient = awsClient(send);
    const services: Record<string, unknown> = await client.json({
      endpointPrefix: "ecs",
      signingName: "ecs",
      region: "us-east-1",
      target: "AmazonEC2ContainerServiceV20141113.DescribeServices",
      jsonVersion: "1.1",
      body: { cluster: "prod", services: ["web"] },
      permission: "ecs:DescribeServices",
    });
    const concurrency: Record<string, unknown> = await client.rest({
      endpointPrefix: "lambda",
      signingName: "lambda",
      region: "us-east-1",
      method: "GET",
      segments: ["2019-09-30", "functions", "checkout", "concurrency"],
      permission: "lambda:GetFunctionConcurrency",
    });

    assert.deepStrictEqual(identity, {
      account: AWS_ACCOUNT,
      arn: AWS_TASK_CALLER_ARN,
    });
    assert.deepStrictEqual(services, {
      services: [{ serviceName: "web" }],
      failures: [],
    });
    assert.deepStrictEqual(concurrency, { ReservedConcurrentExecutions: 5 });
    assert.deepStrictEqual(aws.actions(), [
      "sts:GetCallerIdentity",
      "ecs:DescribeServices",
      "lambda:GetFunctionConcurrency",
    ]);
    // What fetch put on the wire: the Accept each call set, once, unchanged.
    assert.deepStrictEqual(acceptsOf(received[0]), ["application/xml"]);
    assert.deepStrictEqual(acceptsOf(received[1]), ["application/json"]);
    assert.deepStrictEqual(acceptsOf(received[2]), ["application/json"]);
    // ...and the signature over it verifies, as AWS would check it.
    assert.deepStrictEqual(aws.signatureFailures, []);
    assert.deepStrictEqual(aws.formatMismatches(), []);
  });
});
