import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import React, { FunctionComponent, ReactElement } from "react";
import CloudStreamAzureDialog from "./CloudStreamAzureDialog";
import CloudStreamDialog from "./CloudStreamDialog";
import CloudStreamGcpDialog from "./CloudStreamGcpDialog";

/*
 * A connection's streaming dialog, in its cloud's way: an Azure
 * subscription's event hubs (CloudStreamAzureDialog), a Google Cloud
 * project's Pub/Sub push (CloudStreamGcpDialog), and otherwise an AWS
 * account's Firehose stacks (CloudStreamDialog). Opened from a row of the
 * connections list - Stream metrics and logs, Stream logs, or its Logs
 * line's Set up logs - from the dialog that opens once an account is
 * connected, and from a link to Cloud > Connect?logs=<id>.
 */

export interface ComponentProps {
  connection: CloudConnection;
  // Opened to set logs up: AWS and Azure start on them (Google Cloud streams logs alone).
  forLogs?: boolean | undefined;
  onClose: () => void;
  // A key was made, or reading turned on.
  onChanged: () => void;
}

const CloudStreamSetupDialog: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const key: string = props.connection.id?.toString() || "";

  if (props.connection.provider === CloudProvider.Azure) {
    return (
      <CloudStreamAzureDialog
        key={key}
        connection={props.connection}
        forLogs={props.forLogs}
        onClose={props.onClose}
        onChanged={props.onChanged}
      />
    );
  }

  if (props.connection.provider === CloudProvider.GCP) {
    return (
      <CloudStreamGcpDialog
        key={key}
        connection={props.connection}
        onClose={props.onClose}
        onChanged={props.onChanged}
      />
    );
  }

  return (
    <CloudStreamDialog
      key={key}
      connection={props.connection}
      forLogs={props.forLogs}
      onClose={props.onClose}
      onChanged={props.onChanged}
    />
  );
};

export default CloudStreamSetupDialog;
