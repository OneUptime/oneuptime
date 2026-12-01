// Config reads these at require time. No NODE_OS_INCLUDE: every node's pods are tailed.
process.env.ONEUPTIME_URL = "http://test.invalid";
process.env.ONEUPTIME_API_KEY = "test-key";
process.env.CLUSTER_NAME = "test-cluster";
process.env.LOG_LEVEL = "error";

const assert = require("node:assert/strict");
const test = require("node:test");
const PodLogsOptOutModule = require("../build/dist/PodLogsOptOut");
const PodWatcherModule = require("../build/dist/PodWatcher");

const POD_LOGS_ANNOTATION = PodLogsOptOutModule.POD_LOGS_ANNOTATION;
const isPodLogsOptedOut = PodLogsOptOutModule.isPodLogsOptedOut;
const PodWatcher = PodWatcherModule.PodWatcher;

/*
 * A pod that sends its own logs over OTLP opts out of pod log collection
 * with oneuptime.com/pod-logs: "false", which the OneUptime Helm chart sets
 * on OneUptime's own pods while they export their telemetry. The node
 * collector honours it in filter/pod-logs-opt-out
 * (tests/pod-logs-opt-out_test.yaml in the chart); in api log mode the
 * tailer must skip the same pods, or each of their lines arrives twice.
 */

const makePod = (uid, annotations) => {
  return {
    metadata: {
      name: `pod-${uid}`,
      namespace: "default",
      uid,
      ...(annotations ? { annotations } : {}),
    },
    spec: { nodeName: "node-1", containers: [{ name: "app" }] },
    // No container has started, so no stream is opened in these tests.
    status: {},
  };
};

const makeWatcher = () => {
  const fakeKubeConfig = { makeApiClient: () => ({}) };
  return new PodWatcher(fakeKubeConfig, {});
};

test("the annotation is the one the node collector reads", () => {
  assert.equal(POD_LOGS_ANNOTATION, "oneuptime.com/pod-logs");
});

test('a pod opts out only with the annotation set to "false"', () => {
  assert.equal(
    isPodLogsOptedOut(makePod("u1", { "oneuptime.com/pod-logs": "false" })),
    true,
  );

  assert.equal(isPodLogsOptedOut(makePod("u2")), false);
  assert.equal(isPodLogsOptedOut(makePod("u3", {})), false);
  assert.equal(
    isPodLogsOptedOut(makePod("u4", { "oneuptime.com/pod-logs": "true" })),
    false,
  );
  assert.equal(
    isPodLogsOptedOut(makePod("u5", { "oneuptime.com/pod-logs": "" })),
    false,
  );
  // Exactly "false", as the node collector's condition compares it.
  assert.equal(
    isPodLogsOptedOut(makePod("u6", { "oneuptime.com/pod-logs": "False" })),
    false,
  );
  // Another annotation with "false" is not this one.
  assert.equal(
    isPodLogsOptedOut(makePod("u7", { "example.com/pod-logs": "false" })),
    false,
  );
});

test("the watcher tails a pod without the annotation, and never one with it", () => {
  const watcher = makeWatcher();

  watcher["handleAddOrUpdate"](makePod("kept"));
  watcher["handleAddOrUpdate"](
    makePod("skipped", { "oneuptime.com/pod-logs": "false" }),
  );

  assert.equal(watcher["pods"].has("kept"), true);
  assert.equal(watcher["pods"].has("skipped"), false);
});

test("a pod being tailed that gains the annotation has its streams stopped", () => {
  const watcher = makeWatcher();
  let stops = 0;
  const fakeStream = {
    stop: () => {
      stops++;
    },
  };

  watcher["handleAddOrUpdate"](makePod("u1"));
  watcher["pods"].get("u1").streams.set("default/u1/app", fakeStream);

  watcher["handleAddOrUpdate"](
    makePod("u1", { "oneuptime.com/pod-logs": "false" }),
  );

  assert.equal(stops, 1);
  assert.equal(watcher["pods"].has("u1"), false);
  assert.equal(watcher.activeStreamCount(), 0);

  // Taking the annotation off again tails the pod again.
  watcher["handleAddOrUpdate"](makePod("u1", { "oneuptime.com/pod-logs": "" }));
  assert.equal(watcher["pods"].has("u1"), true);
});
