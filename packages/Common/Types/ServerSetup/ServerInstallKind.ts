/*
 * How this server was installed, as far as it can tell (Server/Utils/
 * ServerSetup/ServerInstallKind): which steps a guide can send its admin to.
 * A guide whose steps differ by install - backups: `npm run backup` exists
 * on the Docker Compose server only - is picked by it, and never guessed:
 * while it is unknown, the page offers both, each named.
 *
 * A module of its own, which ServerSetupChecklist exports as well: every
 * frontend's error explanations name the steps of this install
 * (Exception/UnexplainedError, InstallationHealth/InstallKindWords, #12793),
 * and, while this enum was declared in the checklist, they loaded the
 * checklist and every check it reads - the delivery, workspace app and
 * backup checks among them - before the sign-in page could draw. Import it
 * from here.
 */
export enum ServerInstallKind {
  DockerCompose = "docker-compose",
  // The standalone compose.quickstart.yml: Docker Compose without the npm scripts (#12839).
  DockerComposeQuickstart = "docker-compose-quickstart",
  Kubernetes = "kubernetes",
  Unknown = "unknown",
}
