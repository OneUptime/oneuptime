import RedfishHostCollector from "./RedfishHostCollector";
import SnmpHostCollector from "./SnmpHostCollector";
import SshHostCollector from "./SshHostCollector";
import WinRmHostCollector from "./WinRmHostCollector";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import {
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestJob,
  HostConnectionTestReport,
} from "Common/Types/HostCollection/HostProbeCollection";

/*
 * Dispatches agentless host collection and connection-test jobs to the
 * protocol-specific collector (SSH, WinRM, SNMP, Redfish).
 */

export default class HostCollectorRouter {
  public static async collect(
    job: HostCollectionJob,
  ): Promise<HostCollectionReport> {
    switch (job.protocol) {
      case HostCollectionProtocol.SSH:
        return await SshHostCollector.collect(job);
      case HostCollectionProtocol.WinRM:
        return await WinRmHostCollector.collect(job);
      case HostCollectionProtocol.SNMP:
        return await SnmpHostCollector.collect(job);
      case HostCollectionProtocol.Redfish:
        return await RedfishHostCollector.collect(job);
      default:
        return {
          hostId: job.hostId,
          settingsVersion: job.settingsVersion,
          succeeded: false,
          collectedAt: new Date().toISOString(),
          durationMs: 0,
          errorCode: HostCollectionErrorCode.ProtocolError,
          errorMessage: `This probe does not support the ${job.protocol} host collection protocol yet. Upgrade the probe to the latest version.`,
        };
    }
  }

  public static async test(
    job: HostConnectionTestJob,
  ): Promise<HostConnectionTestReport> {
    switch (job.protocol) {
      case HostCollectionProtocol.SSH:
        return await SshHostCollector.test(job);
      case HostCollectionProtocol.WinRM:
        return await WinRmHostCollector.test(job);
      case HostCollectionProtocol.SNMP:
        return await SnmpHostCollector.test(job);
      case HostCollectionProtocol.Redfish:
        return await RedfishHostCollector.test(job);
      default:
        return {
          hostConnectionTestId: job.hostConnectionTestId,
          succeeded: false,
          durationMs: 0,
          errorCode: HostCollectionErrorCode.ProtocolError,
          errorMessage: `This probe does not support the ${job.protocol} host collection protocol yet. Upgrade the probe to the latest version.`,
        };
    }
  }
}
