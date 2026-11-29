/*
 * What a repository reader is built from: the columns every host needs
 * (CodeHostAccess reads a repository with them).
 *
 * In a file of its own that imports nothing, and that is load-bearing: the
 * pull request followers write it into their own selects as their
 * modules load (DataSecurityLinkedFixes, SecurityCasePullRequestFollower),
 * and CodeHostAccess, where it was declared, reads the services. A
 * follower loaded while CodeHostAccess was still loading - with
 * CodeHostAccess loaded first - took it as undefined, and read every link
 * without its repository for the life of the process (#11566). Read from
 * here, it is whole in any load order. CodeHostAccess still exports it.
 */
export const CODE_HOST_REPOSITORY_SELECT: {
  _id: true;
  projectId: true;
  repositoryHostedAt: true;
  organizationName: true;
  repositoryName: true;
  mainBranchName: true;
  repositoryUrl: true;
  gitLabProjectId: true;
  gitHubAppInstallationId: true;
  codeRepositoryConnectionId: true;
} = {
  _id: true,
  projectId: true,
  repositoryHostedAt: true,
  organizationName: true,
  repositoryName: true,
  mainBranchName: true,
  repositoryUrl: true,
  gitLabProjectId: true,
  gitHubAppInstallationId: true,
  codeRepositoryConnectionId: true,
};
