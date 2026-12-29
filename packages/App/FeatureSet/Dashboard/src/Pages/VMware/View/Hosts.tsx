import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import VMwareResourceModel from "Common/Models/DatabaseModels/VMwareResource";
import OneUptimeDate from "Common/Types/Date";
import {
  VMwareResourceKind,
  fetchVMwareInventoryRows,
} from "../Utils/VMwareResourceUtils";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { VMwareHostsTable } from "../../../Components/VMware/VMwareResourceTables";
import VMwareUnnamedPartsNote from "../../../Components/VMware/VMwareUnnamedPartsNote";
import { getVMwarePartRoutes } from "../../../Components/VMware/Part/VMwarePartRoutes";

/*
 * Every ESXi host of the vCenter: whether vCenter can reach it - Connected,
 * Not responding, Powered off, In standby - coloured by what needs attention
 * on it, with why under it, and how busy it is, the ones that need attention
 * first. The Postgres inventory (VMwareResource, kind Host), with the
 * datacenters' rows beside it: a host that reports no usage is told apart by
 * its datacenter's counts (VMwareHealth), and the hosts vCenter reports a
 * problem on without saying which are counted above the rows.
 */

const VMwareVCenterHosts: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [hosts, setHosts] = useState<Array<VMwareResourceModel>>([]);
  const [datacenters, setDatacenters] = useState<Array<VMwareResourceModel>>(
    [],
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchData: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");
    try {
      const [hostRows, datacenterRows]: [
        Array<VMwareResourceModel>,
        Array<VMwareResourceModel>,
      ] = await Promise.all([
        fetchVMwareInventoryRows({
          vmwareVCenterId: modelId,
          kind: VMwareResourceKind.Host,
        }),
        fetchVMwareInventoryRows({
          vmwareVCenterId: modelId,
          kind: VMwareResourceKind.Datacenter,
        }),
      ]);

      setHosts(hostRows);
      setDatacenters(datacenterRows);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  const now: Date = OneUptimeDate.getCurrentDate();

  return (
    <VMwareHostsTable
      error={error}
      rows={hosts}
      context={{
        datacenters: datacenters,
        hosts: hosts,
        now: now,
      }}
      scope="vcenter"
      note={
        <VMwareUnnamedPartsNote
          kind={VMwareResourceKind.Host}
          rows={hosts}
          datacenters={datacenters}
          hosts={hosts}
          now={now}
          vcenterId={modelId}
        />
      }
      onRefreshClick={() => {
        fetchData().catch(() => {});
      }}
      getViewRoute={(externalId: string) => {
        return getVMwarePartRoutes(modelId).getPartRoute(
          VMwareResourceKind.Host,
          externalId,
        );
      }}
    />
  );
};

export default VMwareVCenterHosts;
