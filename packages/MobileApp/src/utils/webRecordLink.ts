import { Alert, Linking, Share } from "react-native";
import { getServerUrl } from "../storage/serverUrl";

export type DashboardRecordKind =
  | "incident"
  | "alert"
  | "monitor"
  | "incident-episode"
  | "alert-episode"
  | "security-case"
  | "scheduled-maintenance";

const RECORD_PATH_SEGMENT: Readonly<Record<DashboardRecordKind, string>> = {
  incident: "incidents",
  alert: "alerts",
  monitor: "monitors",
  "incident-episode": "incidents/episodes",
  "alert-episode": "alerts/episodes",
  "security-case": "security-events/cases",
  "scheduled-maintenance": "scheduled-maintenance-events",
};

// A page of a record on the Dashboard, under the record's own page.
export type DashboardRecordPage = "postmortem";

export function buildDashboardRecordUrl(data: {
  serverUrl: string;
  kind: DashboardRecordKind;
  projectId: string;
  recordId: string;
  page?: DashboardRecordPage | undefined;
}): string {
  const baseUrl: string = data.serverUrl.replace(/\/+$/, "");
  const segment: string = RECORD_PATH_SEGMENT[data.kind];
  const page: string = data.page ? `/${data.page}` : "";

  return `${baseUrl}/dashboard/${encodeURIComponent(data.projectId)}/${segment}/${encodeURIComponent(data.recordId)}${page}`;
}

export async function openRecordInWeb(data: {
  kind: DashboardRecordKind;
  projectId: string;
  recordId: string;
  page?: DashboardRecordPage | undefined;
}): Promise<void> {
  try {
    const serverUrl: string = await getServerUrl();
    const url: string = buildDashboardRecordUrl({
      serverUrl,
      kind: data.kind,
      projectId: data.projectId,
      recordId: data.recordId,
      page: data.page,
    });
    await Linking.openURL(url);
  } catch {
    Alert.alert(
      "Could not open in browser",
      "Unable to open this link in your browser right now.",
    );
  }
}

export async function shareRecord(data: {
  kind: DashboardRecordKind;
  projectId: string;
  recordId: string;
  title: string;
  number?: string | undefined;
}): Promise<void> {
  try {
    const serverUrl: string = await getServerUrl();
    const url: string = buildDashboardRecordUrl({
      serverUrl,
      kind: data.kind,
      projectId: data.projectId,
      recordId: data.recordId,
    });
    const headline: string = data.number
      ? `${data.number}: ${data.title}`
      : data.title;
    await Share.share({
      title: headline,
      message: `${headline}\n${url}`,
      url,
    });
  } catch {
    Alert.alert("Could not share", "Unable to share this link right now.");
  }
}
