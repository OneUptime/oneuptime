import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";

/*
 * WORDS FOR THIS INSTALL ONLY (#12793).
 *
 * OneUptime knows how it was installed: getServerInstallKind
 * (Server/Utils/ServerSetup/ServerInstallKind) reads Docker Compose,
 * Kubernetes, or Unknown when it cannot tell. A fix, a capacity setting or
 * an error's where-to-look line whose steps differ between the two names
 * the steps of this install only: a Docker Compose admin is never told a
 * Helm value or kubectl, and a Kubernetes admin never config.env or
 * npm run.
 *
 * To word a sentence by install:
 *
 *   1. Keep the sentence that names both installs, each named. Unknown
 *      reads it, so a server that cannot tell says what it always said.
 *   2. Beside it, write one for each install (InstallKindWords), with the
 *      same {{placeholders}}:
 *        - Docker Compose: config.env, npm start, npm run ..., the profiles
 *          of docker-compose.scale.yml;
 *        - Kubernetes: the Helm values, helm upgrade, kubectl.
 *   3. Pick it with getInstallKindWords({ installKind, both, byInstallKind }).
 *
 * A finding of OneUptime Health (InstallationHealth.ts) does step 2 with
 * `fixOn` on its INSTALLATION_HEALTH_WORDS entry, and step 3 by handing
 * `installKind: facts.installKind` to ofCatalogue, or with
 * InstallationHealthUtil.getFix where it builds the finding itself. Each
 * sentence is a translation key, looked up like any other: add it to the
 * en.json of every app that shows it.
 *
 * The standalone quickstart (compose.quickstart.yml) is Docker Compose
 * without the repository's npm scripts and config.env: a sentence whose
 * steps differ there too gives it its own words as well, with the same
 * {{placeholders}}. One that does not reads the words for both on it.
 *
 * Each shape names every key it has, none of them optional, so the words
 * of a sentence read as a list of sentences (Object.values), as the
 * locales' lists of every sentence read them.
 */
export type InstallKindWords =
  | Readonly<{
      [ServerInstallKind.DockerCompose]: string;
      [ServerInstallKind.Kubernetes]: string;
    }>
  | Readonly<{
      [ServerInstallKind.DockerCompose]: string;
      [ServerInstallKind.Kubernetes]: string;
      [ServerInstallKind.DockerComposeQuickstart]: string;
    }>;

// The words for this install: its own, or the ones that name both.
export const getInstallKindWords: (data: {
  installKind: ServerInstallKind | null | undefined;
  both: string;
  byInstallKind?: InstallKindWords | undefined;
}) => string = (data: {
  installKind: ServerInstallKind | null | undefined;
  both: string;
  byInstallKind?: InstallKindWords | undefined;
}): string => {
  // Every shape is one of these: the quickstart's own words, where it has them.
  const byInstallKind:
    | Readonly<Partial<Record<ServerInstallKind, string>>>
    | undefined = data.byInstallKind;
  const quickstart: string | undefined =
    byInstallKind?.[ServerInstallKind.DockerComposeQuickstart];

  if (
    data.installKind === ServerInstallKind.DockerComposeQuickstart &&
    quickstart
  ) {
    return quickstart;
  }

  if (
    data.byInstallKind &&
    (data.installKind === ServerInstallKind.DockerCompose ||
      data.installKind === ServerInstallKind.Kubernetes)
  ) {
    return data.byInstallKind[data.installKind];
  }

  return data.both;
};

// An install kind read from an answer or a page's environment: undefined when it is none.
export const readServerInstallKind: (
  value: unknown,
) => ServerInstallKind | undefined = (
  value: unknown,
): ServerInstallKind | undefined => {
  return (Object.values(ServerInstallKind) as Array<unknown>).includes(value)
    ? (value as ServerInstallKind)
    : undefined;
};

/*
 * The key of env.js that tells the frontends how the server was installed
 * (FrontendEnvironment), for a where-to-look line a page writes itself.
 */
export const SERVER_INSTALL_KIND_ENVIRONMENT_KEY: string =
  "SERVER_INSTALL_KIND";
