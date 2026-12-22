enum HostConnectionTestStatus {
  Pending = "Pending",
  Running = "Running",
  Succeeded = "Succeeded",
  Failed = "Failed",
}

// How long a test waits for its probe to pick it up before being marked Failed.
export const HOST_CONNECTION_TEST_PICKUP_TIMEOUT_IN_SECONDS: number = 90;

// How long a test may run on a probe before being marked Failed.
export const HOST_CONNECTION_TEST_RUN_TIMEOUT_IN_SECONDS: number = 120;

// Maximum Pending or Running host connection tests allowed per project at once.
export const MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT: number = 10;

export default HostConnectionTestStatus;
