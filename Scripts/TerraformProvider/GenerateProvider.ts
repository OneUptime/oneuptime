import { execFileSync } from "child_process";
import path from "path";
import fs from "fs";
import { TerraformProviderGenerator } from "./Core/TerraformProviderGenerator";
import { OpenAPIParser } from "./Core/OpenAPIParser";
import { GoModuleGenerator } from "./Core/GoModuleGenerator";
import { ResourceGenerator } from "./Core/ResourceGenerator";
import { DataSourceGenerator } from "./Core/DataSourceGenerator";
import { ProviderGenerator } from "./Core/ProviderGenerator";
import {
  DocumentationGenerator,
  ProviderSchemaDump,
} from "./Core/DocumentationGenerator";
import { runGoCommand } from "./Core/GoCommand";
import { checkShardSizes } from "./Core/ProviderShards";

interface ConsoleLogger {
  info: (message: string) => void;
  warn: (message: string) => void;
  error: (message: string) => void;
}

const Logger: ConsoleLogger = {
  info: (message: string): void => {
    // eslint-disable-next-line no-console
    console.log(message);
  },
  warn: (message: string): void => {
    // eslint-disable-next-line no-console
    console.warn(message);
  },
  error: (message: string): void => {
    // eslint-disable-next-line no-console
    console.error(message);
  },
};

function generateOpenAPISpec(outputPath: string): void {
  const repoRoot: string = path.resolve(__dirname, "../..");
  const rustDir: string = path.join(repoRoot, "rust");
  fs.mkdirSync(path.dirname(outputPath), { recursive: true });
  execFileSync(
    "cargo",
    [
      "run",
      "--bin",
      "oneuptime",
      "--",
      "generate",
      "openapi",
      "--out",
      outputPath,
    ],
    {
      cwd: rustDir,
      stdio: "inherit",
    },
  );
}

/*
 * Extract the most useful diagnostic text from a failed `exec` call. Compiler
 * and `go mod` errors land on stderr/stdout, not in the bare Error message, so
 * surface those so a failure is actually debuggable from the logs.
 */
function formatCommandError(error: unknown): string {
  const execError: { stdout?: string; stderr?: string; message?: string } =
    error as { stdout?: string; stderr?: string; message?: string };
  return (
    execError.stderr?.trim() ||
    execError.stdout?.trim() ||
    execError.message ||
    "Unknown error"
  );
}

/*
 * `--spec <file>` generates the provider from an OpenAPI spec already on disk
 * instead of building one from the codebase first - for iterating on the
 * generator itself, where the spec does not change between runs.
 */
function getSpecArgument(): string | null {
  const index: number = process.argv.indexOf("--spec");

  if (index === -1) {
    return null;
  }

  const value: string | undefined = process.argv[index + 1];

  if (!value) {
    throw new Error("--spec needs the path of an OpenAPI spec file.");
  }

  return path.resolve(value);
}

async function main(): Promise<void> {
  Logger.info("🚀 Starting Terraform Provider Generation Process...");

  // Define paths
  const terraformDir: string = path.resolve(__dirname, "../../Terraform");
  const openApiSpecPath: string = path.resolve(terraformDir, "openapi.json");
  const providerDir: string = path.resolve(
    terraformDir,
    "terraform-provider-oneuptime",
  );
  const givenSpecPath: string | null = getSpecArgument();

  try {
    if (givenSpecPath && !fs.existsSync(givenSpecPath)) {
      throw new Error(`OpenAPI spec not found: ${givenSpecPath}`);
    }

    const givenSpec: string | null = givenSpecPath
      ? fs.readFileSync(givenSpecPath, "utf-8")
      : null;

    // Step 1: Clean up existing Terraform directory
    if (fs.existsSync(terraformDir)) {
      Logger.info("🗑️ Removing existing Terraform directory...");
      fs.rmSync(terraformDir, { recursive: true, force: true });
    }

    // Step 2: Generate OpenAPI spec
    if (givenSpec !== null) {
      Logger.info(`📄 Step 1: Using the OpenAPI spec at ${givenSpecPath}...`);
      fs.mkdirSync(terraformDir, { recursive: true });
      fs.writeFileSync(openApiSpecPath, givenSpec);
    } else {
      Logger.info("📄 Step 1: Generating OpenAPI specification...");
      generateOpenAPISpec(openApiSpecPath);
    }

    // Step 3: Parse OpenAPI spec
    Logger.info("🔍 Step 2: Parsing OpenAPI specification...");
    const parser: OpenAPIParser = new OpenAPIParser();
    const apiSpec: any = await parser.parseOpenAPISpec(openApiSpecPath);

    /*
     * Surface everything the parser skipped so incomplete generation is
     * visible in CI logs instead of silently shipping fewer resources.
     */
    const discoveredResources: number = parser.getResources().length;
    const discoveredDataSources: number = parser.getDataSources().length;
    Logger.info(
      `📊 Discovered ${discoveredResources} resources and ${discoveredDataSources} data sources.`,
    );
    for (const warning of parser.warnings) {
      Logger.warn(`⚠️ ${warning}`);
    }
    if (discoveredResources === 0) {
      throw new Error(
        "OpenAPI parsing discovered zero Terraform resources — the spec or parser is broken.",
      );
    }

    // Step 4: Initialize Terraform provider generator
    Logger.info("⚙️ Step 3: Initializing Terraform provider generator...");
    const rootVersionPath: string = path.resolve(__dirname, "../../VERSION");
    const providerVersion: string = fs
      .readFileSync(rootVersionPath, "utf-8")
      .trim();
    const generator: TerraformProviderGenerator =
      new TerraformProviderGenerator({
        outputDir: providerDir,
        providerName: "oneuptime",
        providerVersion: providerVersion,
        goModuleName: "github.com/oneuptime/terraform-provider-oneuptime",
      });

    // Step 5: Generate Go module files
    Logger.info("📦 Step 4: Generating Go module files...");
    const goModuleGen: GoModuleGenerator = new GoModuleGenerator(
      generator.config,
    );
    await goModuleGen.generateModule();

    // Step 6: Generate provider main file
    Logger.info("🏗️ Step 5: Generating provider main file...");
    const providerGen: ProviderGenerator = new ProviderGenerator(
      generator.config,
      apiSpec,
    );
    await providerGen.generateProvider();

    // Step 7: Generate resources
    Logger.info("📋 Step 6: Generating Terraform resources...");
    const resourceGen: ResourceGenerator = new ResourceGenerator(
      generator.config,
      apiSpec,
    );
    await resourceGen.generateResources();

    // Step 8: Generate data sources
    Logger.info("🔍 Step 7: Generating Terraform data sources...");
    const dataSourceGen: DataSourceGenerator = new DataSourceGenerator(
      generator.config,
      apiSpec,
    );
    await dataSourceGen.generateDataSources();

    /*
     * The generated resources and data sources are split into packages of
     * their own, so no compile holds them all (Core/ProviderShards.ts):
     * stop here if one has grown too large for that.
     */
    checkShardSizes(providerDir);

    /*
     * Step 10: Write VERSION file (no timestamp — regeneration is a no-op
     * when nothing changed, letting the publish pipeline skip empty releases)
     */
    Logger.info("📝 Step 9: Writing VERSION file...");
    const providerVersionPath: string = path.resolve(providerDir, "VERSION");
    const versionFileContent: string = `${providerVersion}
# This file is auto-generated from the root VERSION file.
`;
    fs.writeFileSync(providerVersionPath, versionFileContent);
    Logger.info(`✅ VERSION file written: ${providerVersion}`);

    // Step 11: Generate build scripts
    Logger.info("🔨 Step 10: Generating build and installation scripts...");
    await generator.generateBuildScripts();

    // Step 12: Upgrade dependencies to the newest releases, then tidy.
    Logger.info("📦 Step 11: Running go get -u ./... && go mod tidy...");

    /*
     * Every Go command from here on runs through runGoCommand, with Go's
     * memory limit: compiling the provider takes more memory than a 16 GB
     * CI runner has without one (Core/GoCommand.ts).
     */
    try {
      await runGoCommand("go get -u ./...", providerDir);
    } catch (error) {
      /*
       * Non-fatal: offline/network-restricted environments still build with
       * the pinned minimum versions in go.mod.
       */
      Logger.warn(
        `⚠️ go get -u failed (continuing with pinned minimums): ${formatCommandError(error)}`,
      );
    }

    try {
      await runGoCommand("go mod tidy", providerDir);
      Logger.info("✅ go mod tidy completed successfully");
    } catch (error) {
      /*
       * Fail hard. A failed `go mod tidy` means go.mod/go.sum are inconsistent,
       * which yields a provider that won't build. Stopping here keeps a broken
       * module from being pushed/tagged/released by publish-terraform-provider.sh.
       */
      throw new Error(`go mod tidy failed:\n${formatCommandError(error)}`);
    }

    /*
     * Step 13: Compile-check the generated provider for the current platform.
     * Multi-platform cross-compilation is handled by `goreleaser release` in
     * publish-terraform-provider.sh, which runs with --clean and rebuilds dist/
     * from scratch. Doing a 23-target cross-compile here too doubled the work
     * and OOM-killed CI runners.
     */
    Logger.info(
      "🔨 Step 12: Verifying provider compiles (current platform)...",
    );
    try {
      await runGoCommand(
        "go build -trimpath -o terraform-provider-oneuptime",
        providerDir,
      );
      Logger.info("✅ Provider compiled successfully");
    } catch (error) {
      /*
       * Fail hard. A non-compiling provider MUST stop the pipeline here, before
       * publish-terraform-provider.sh pushes/tags/releases the broken code.
       * Otherwise the failure resurfaces much later (and confusingly) as a
       * GoReleaser cross-compile failure rather than a generation bug.
       */
      throw new Error(
        `Generated provider failed to compile (go build):\n${formatCommandError(error)}`,
      );
    }

    /*
     * Step 13: Generate documentation from the schema of the provider just
     * built (provider_schema_dump_test.go writes it), so the reference pages
     * show what Terraform sees - nested attributes included.
     */
    Logger.info("📚 Step 13: Generating documentation...");
    const schemaDumpPath: string = path.resolve(
      terraformDir,
      "provider-schema.json",
    );
    try {
      await runGoCommand(
        `ONEUPTIME_PROVIDER_SCHEMA_OUT="${schemaDumpPath}" go test -trimpath ./internal/provider -run '^TestWriteProviderSchemaForDocs$' -count=1`,
        providerDir,
      );
    } catch (error) {
      throw new Error(
        `Could not read the built provider's schema for the docs:\n${formatCommandError(error)}`,
      );
    }
    const schemaDump: ProviderSchemaDump = JSON.parse(
      fs.readFileSync(schemaDumpPath, "utf-8"),
    ) as ProviderSchemaDump;
    const docGen: DocumentationGenerator = new DocumentationGenerator(
      generator.config,
      apiSpec,
      schemaDump,
    );
    await docGen.generateDocumentation();

    Logger.info("✅ Terraform provider generation completed successfully!");
    Logger.info(`📁 Provider generated at: ${providerDir}`);
    Logger.info("🎯 Next steps:");
    Logger.info("   1. cd Terraform/terraform-provider-oneuptime");
    Logger.info("   2. Run tests with: go test ./...");
    Logger.info("   3. Install locally with: ./install.sh");
  } catch (error) {
    Logger.error(
      `❌ Error during Terraform provider generation: ${error instanceof Error ? error.message : "Unknown error"}`,
    );
    throw new Error(
      `Failed to generate Terraform provider: ${
        error instanceof Error ? error.message : "Unknown error"
      }`,
    );
  }
}

main().catch((err: Error) => {
  Logger.error(`💥 Unexpected error: ${err.message}`);
  process.exit(1);
});
