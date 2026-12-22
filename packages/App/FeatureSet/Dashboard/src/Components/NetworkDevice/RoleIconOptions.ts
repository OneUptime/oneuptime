import {
  NETWORK_DEVICE_ROLE_ICON_DEFINITIONS,
  NetworkDeviceRoleIcon,
  NetworkDeviceRoleIconDefinition,
  NetworkDeviceRoleIconGroup,
} from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The names of the device role icons (#12555), as English keys looked up
 * where they are drawn: a picker tile's name, the icon chosen, and a role's
 * row. Each says what the icon pictures, the way a person would ask for it,
 * and some name two things where one drawing serves both ("Speaker or
 * intercom"), so the name also tells a translator which meaning is meant.
 */
export const ROLE_ICON_LABELS: Record<NetworkDeviceRoleIcon, string> = {
  router: translationKey("Router"),
  switch: translationKey("Switch"),
  firewall: translationKey("Firewall"),
  "wireless-access-point": translationKey("Wireless access point"),
  "load-balancer": translationKey("Load balancer"),
  modem: translationKey("Modem"),
  cellular: translationKey("Cellular or radio"),
  internet: translationKey("Internet"),
  cloud: translationKey("Cloud"),
  server: translationKey("Server"),
  "virtual-machine": translationKey("Virtual machine or container"),
  storage: translationKey("Storage"),
  desktop: translationKey("Desktop computer"),
  laptop: translationKey("Laptop"),
  "mobile-phone": translationKey("Mobile phone"),
  tablet: translationKey("Tablet"),
  "ip-phone": translationKey("IP phone"),
  printer: translationKey("Printer"),
  camera: translationKey("Camera"),
  display: translationKey("Screen or TV"),
  speaker: translationKey("Speaker or intercom"),
  "barcode-scanner": translationKey("Barcode scanner"),
  "pos-terminal": translationKey("Point of sale"),
  kiosk: translationKey("Kiosk"),
  ups: translationKey("UPS"),
  power: translationKey("Power supply"),
  sensor: translationKey("Sensor"),
  "iot-device": translationKey("IoT device"),
  "door-access": translationKey("Door access"),
};

// The headings the picker lists the icons under.
export const ROLE_ICON_GROUP_LABELS: Record<
  NetworkDeviceRoleIconGroup,
  string
> = {
  network: translationKey("Network"),
  compute: translationKey("Servers and storage"),
  endpoint: translationKey("Endpoints"),
  facility: translationKey("Power and building"),
};

export interface RoleIconGroup {
  group: NetworkDeviceRoleIconGroup;
  icons: Array<NetworkDeviceRoleIcon>;
}

/** The icons by heading, in picker order. */
export const ROLE_ICON_GROUPS: ReadonlyArray<RoleIconGroup> =
  NETWORK_DEVICE_ROLE_ICON_DEFINITIONS.reduce(
    (
      groups: Array<RoleIconGroup>,
      definition: NetworkDeviceRoleIconDefinition,
    ): Array<RoleIconGroup> => {
      const last: RoleIconGroup | undefined = groups[groups.length - 1];
      if (last && last.group === definition.group) {
        last.icons.push(definition.key);
      } else {
        groups.push({ group: definition.group, icons: [definition.key] });
      }
      return groups;
    },
    [],
  );
