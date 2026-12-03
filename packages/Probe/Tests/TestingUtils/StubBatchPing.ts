import SubnetScanner from "../../Utils/Discovery/SubnetScanner";
import { jest } from "@jest/globals";

/*
 * Keeps a test that drives the real SubnetScanner.scan() off the real fping
 * (OneUptime issue #12314).
 *
 * The sweep's ICMP pass pings a batch of addresses with fping when the
 * machine has it, and pings each address with isHostAliveByPing only when
 * fping cannot answer. Every suite that drives the sweep stubs
 * isHostAliveByPing to say which of its fixture addresses answer. On a
 * machine with fping installed, the sweep would ping those fixtures' real
 * addresses with fping instead, and the suite's stub would never be asked:
 * its results would depend on the machine's network.
 *
 * The stub answers as a probe without fping does (null), so the pass pings
 * each address through isHostAliveByPing, exactly as it did before fping.
 * The suite about the batch pinger (Utils/Discovery/SubnetScannerBatchPing)
 * spies on pingHostsInBatch itself.
 *
 * installNetbiosStub() (StubNetbios.ts) installs this too, and every suite
 * that reaches the sweep installs that one, by itself or through
 * installReverseDnsStub(), so none needs a call of its own, and a mid-test
 * `jest.restoreAllMocks()` followed by either of them puts this back.
 * ReverseDnsStubIntegrity.test.ts enforces it.
 */

/**
 * Installs the stub RIGHT NOW, for the rest of the current test.
 */
export function installBatchPingStub(): void {
  jest
    .spyOn(SubnetScanner, "pingHostsInBatch")
    .mockImplementation(async (): Promise<Set<string> | null> => {
      return null;
    });
}
