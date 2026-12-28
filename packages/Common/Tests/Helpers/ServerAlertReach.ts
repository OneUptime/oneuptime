import {
  ServerAlertReach,
  ServerAlertReachWay,
} from "../../Types/ServerSending/ServerAlertReach";

const way: (isOn: boolean) => ServerAlertReachWay = (
  isOn: boolean,
): ServerAlertReachWay => {
  return { isOn: isOn, canSend: true, reaches: isOn };
};

/*
 * Whom outage notifications reach, as the server answers it (`reach` of
 * server_alert_card.rs): its email, SMS and push work, and it has one master
 * admin. Without more said, push is on and reaches no device: a new server.
 */
export default function serverAlertReach(
  data: {
    devices?: number;
    hasNumber?: boolean;
    isPushOn?: boolean;
  } = {},
): ServerAlertReach {
  const devices: number = data.devices ?? 0;
  const isPushOn: boolean = data.isPushOn ?? true;
  const hasNumber: boolean = data.hasNumber ?? false;
  const isPushed: boolean = isPushOn && devices > 0;

  return {
    push: {
      ...way(isPushOn),
      reaches: isPushed,
      devices: devices,
      masterAdminsWithDevices: devices > 0 ? 1 : 0,
      masterAdmins: 1,
    },
    sms: way(hasNumber),
    adminNotificationEmail: way(false),
    masterAdminsEmail: { ...way(true), masterAdmins: 1 },
    reachesWhenEmailFails: isPushed || hasNumber,
  };
}
