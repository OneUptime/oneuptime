export const ViewsPath: string = "/usr/src/app/Views";
export const StaticPath: string = "/usr/src/app/Static";
export const BlogRootPath: string = "/usr/src/blog";
/*
 * The blog's git history as the image's build read it
 * (Scripts/ReadBlogHistory.sh, Utils/ShippedBlogHistory.ts). Only the
 * production image has it.
 */
export const BlogHistoryPath: string = "/usr/src/blog-history";
/*
 * The one-line installer behind https://oneuptime.com/install.sh. It ships in
 * this image (packages/Home/Dockerfile.tpl copies the package to /usr/src/app),
 * so the route never depends on where the script sits in the GitHub repository.
 */
export const InstallScriptPath: string = "/usr/src/app/Scripts/Install.sh";
/*
 * The standalone Docker Compose quickstart behind
 * https://oneuptime.com/compose.quickstart.yml. It ships in this image
 * (packages/Home/Dockerfile.tpl copies compose.quickstart.yml to
 * /usr/src/compose.quickstart.yml), so the route never depends on raw GitHub.
 */
export const ComposeQuickstartPath: string = "/usr/src/compose.quickstart.yml";
/*
 * The probe's seccomp profile, which the quickstart's probe-1 reads from the
 * folder compose.quickstart.yml is in, behind
 * https://oneuptime.com/compose.quickstart.seccomp.json (#12838). It ships
 * beside the quickstart in this image, from the same commit.
 */
export const ComposeQuickstartSeccompProfilePath: string =
  "/usr/src/compose.quickstart.seccomp.json";
/*
 * Where every OneUptime serves the infrastructure agent's installer, with its
 * docs (packages/App/FeatureSet/Docs/Static/scripts/infrastructure-agent):
 * https://oneuptime.com/infrastructure-agent/install.sh sends readers there.
 */
export const InfrastructureAgentInstallScriptPath: string =
  "/docs/static/scripts/infrastructure-agent/install.sh";
