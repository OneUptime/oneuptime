enum WorkspaceType {
  Slack = "Slack",
  MicrosoftTeams = "MicrosoftTeams",
  Mattermost = "Mattermost",
  Matrix = "Matrix",
}

export function getWorkspaceTypeDisplayName(
  workspaceType: WorkspaceType,
): string {
  if (workspaceType === WorkspaceType.MicrosoftTeams) {
    return "Microsoft Teams";
  }

  if (workspaceType === WorkspaceType.Slack) {
    return "Slack";
  }

  if (workspaceType === WorkspaceType.Mattermost) {
    return "Mattermost";
  }

  if (workspaceType === WorkspaceType.Matrix) {
    return "Matrix";
  }

  return workspaceType;
}

export default WorkspaceType;
