import fs from "fs";
import path from "path";
import { TerraformProviderConfig } from "./Types";
import { FileGenerator } from "./FileGenerator";

// The repository's LICENSE, whose Apache License 2.0 text the provider carries.
const ROOT_LICENSE_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "LICENSE",
);

export class TerraformProviderGenerator {
  public config: TerraformProviderConfig;
  private fileGenerator: FileGenerator;

  public constructor(config: TerraformProviderConfig) {
    this.config = config;
    this.fileGenerator = new FileGenerator(config.outputDir);
  }

  public async generateBuildScripts(): Promise<void> {
    await this.generateMakefile();
    await this.generateGoReleaserConfig();
    await this.generateRegistryManifest();
    await this.generateLicense();
    await this.generateInstallScript();
    await this.generateBuildScript();
    await this.generateTestScript();
  }

  private async generateMakefile(): Promise<void> {
    const makefileContent: string = `
# Terraform Provider Makefile

HOSTNAME=registry.terraform.io
NAMESPACE=oneuptime
NAME=${this.config.providerName}
BINARY=terraform-provider-\${NAME}
VERSION=${this.config.providerVersion}
OS_ARCH=$(shell go env GOOS)_$(shell go env GOARCH)

default: install

build:
	go build -o \${BINARY}

release:
	mkdir -p ./builds
	GOOS=darwin GOARCH=amd64 go build -o ./builds/\${BINARY}_darwin_amd64
	GOOS=darwin GOARCH=arm64 go build -o ./builds/\${BINARY}_darwin_arm64

	GOOS=freebsd GOARCH=386 go build -o ./builds/\${BINARY}_freebsd_386
	GOOS=freebsd GOARCH=amd64 go build -o ./builds/\${BINARY}_freebsd_amd64
	GOOS=freebsd GOARCH=arm go build -o ./builds/\${BINARY}_freebsd_arm
	GOOS=freebsd GOARCH=arm64 go build -o ./builds/\${BINARY}_freebsd_arm64

	GOOS=linux GOARCH=386 go build -o ./builds/\${BINARY}_linux_386
	GOOS=linux GOARCH=amd64 go build -o ./builds/\${BINARY}_linux_amd64
	GOOS=linux GOARCH=arm go build -o ./builds/\${BINARY}_linux_arm
	GOOS=linux GOARCH=arm64 go build -o ./builds/\${BINARY}_linux_arm64

	GOOS=openbsd GOARCH=386 go build -o ./builds/\${BINARY}_openbsd_386
	GOOS=openbsd GOARCH=amd64 go build -o ./builds/\${BINARY}_openbsd_amd64
	GOOS=openbsd GOARCH=arm go build -o ./builds/\${BINARY}_openbsd_arm
	GOOS=openbsd GOARCH=arm64 go build -o ./builds/\${BINARY}_openbsd_arm64

	GOOS=solaris GOARCH=amd64 go build -o ./builds/\${BINARY}_solaris_amd64

	GOOS=windows GOARCH=386 go build -o ./builds/\${BINARY}_windows_386.exe
	GOOS=windows GOARCH=amd64 go build -o ./builds/\${BINARY}_windows_amd64.exe
	GOOS=windows GOARCH=arm64 go build -o ./builds/\${BINARY}_windows_arm64.exe

install: build
	mkdir -p ~/.terraform.d/plugins/\${HOSTNAME}/\${NAMESPACE}/\${NAME}/\${VERSION}/\${OS_ARCH}
	mv \${BINARY} ~/.terraform.d/plugins/\${HOSTNAME}/\${NAMESPACE}/\${NAME}/\${VERSION}/\${OS_ARCH}

test:
	go test ./... -v $(TESTARGS) -timeout 120m

testacc:
	TF_ACC=1 go test $(go list ./... | grep -v examples) -v $(TESTARGS) -timeout 120m

clean:
	rm -f \${BINARY}
	rm -rf ./builds/*

.PHONY: build release install test testacc clean
`.trim();

    await this.fileGenerator.writeFile("Makefile", makefileContent);
  }

  private async generateGoReleaserConfig(): Promise<void> {
    /*
     * Builds the same zips every time it builds the same commit, with the
     * same Go and GoReleaser (#11016). GoReleaser stamped each file in a zip
     * with when it was built (the binary) or checked out (LICENSE and
     * README.md), so a second build of a tagged commit made other zips, with
     * the same files in them, and a SHA256SUMS of other hashes. The Terraform
     * and OpenTofu registries keep the hashes they read when a version is
     * published, and a second release run of 14.3.0, 16.0.0, 17.0.0, 17.1.0
     * and 17.2.0 uploaded its build over theirs: init failed with "checksum
     * list has unexpected SHA-256 hash". So every file is stamped with the
     * commit's time instead: mod_timestamp for the binary, and mtime for the
     * two files beside it, which `files` lists for that (and nothing else
     * goes in a zip). -trimpath keeps the checkout's path out of the binary,
     * and -buildvcs=false the commit it is built in: a release builds its zips
     * before the tagged commit exists, each shard in a repository made for it
     * (build-release-shard.sh). From 18.1.0 on, until that flag, Go stamped
     * that repository's commit into the binary, and whoever built the tag got
     * other zips than the published ones. Tests/GoReleaserConfig.test.ts
     * builds a provider twice with it, and as a shard and from the tag.
     */
    const goReleaserContent: string = `
# GoReleaser config for Terraform Provider
# Used for parallel cross-compilation during CI builds
# yaml-language-server: $schema=https://goreleaser.com/static/schema.json

version: 2

env:
  - CGO_ENABLED=0

builds:
  - binary: terraform-provider-${this.config.providerName}
    main: ./
    # The binary's time is the commit's, not the build's: the same commit
    # builds the same zip.
    mod_timestamp: "{{ .CommitTimestamp }}"
    goos:
      - darwin
      - linux
      - windows
      - freebsd
      - openbsd
      - solaris
    goarch:
      - amd64
      - arm64
      - "386"
      - arm
    ignore:
      - goos: darwin
        goarch: "386"
      - goos: darwin
        goarch: arm
      - goos: solaris
        goarch: "386"
      - goos: solaris
        goarch: arm
      - goos: solaris
        goarch: arm64
      - goos: windows
        goarch: arm
    flags:
      - -trimpath
      # No commit in the binary: a release builds it before the tagged commit
      # exists, and the tag has to build the same zip.
      - -buildvcs=false
    ldflags:
      - -s -w -X main.version={{ .Version }}

archives:
  - formats:
      - zip
    name_template: "terraform-provider-${this.config.providerName}_{{ .Version }}_{{ .Os }}_{{ .Arch }}"
    # Beside the binary, with the commit's time too: from the disk they bring
    # when they were checked out.
    files:
      - src: LICENSE
        info:
          mtime: "{{ .CommitDate }}"
          mode: 0644
      - src: README.md
        info:
          mtime: "{{ .CommitDate }}"
          mode: 0644

checksum:
  name_template: "terraform-provider-${this.config.providerName}_{{ .Version }}_SHA256SUMS"
  algorithm: sha256
  # Include the Terraform Registry manifest's checksum in SHA256SUMS. The Registry
  # verifies every file it ingests against the (GPG-signed) SHA256SUMS, so the
  # manifest must be listed here. GoReleaser does NOT copy this file into dist/;
  # the publish script copies terraform-registry-manifest.json into dist/ under
  # this same name before uploading, so the uploaded asset's hash matches.
  extra_files:
    - glob: terraform-registry-manifest.json
      name_template: "terraform-provider-${this.config.providerName}_{{ .Version }}_manifest.json"

signs:
  - artifacts: checksum
    cmd: gpg
    args:
      - "--batch"
      - "--local-user"
      - "{{ .Env.GPG_FINGERPRINT }}"
      - "--output"
      - "\${signature}"
      - "--detach-sig"
      - "\${artifact}"

release:
  disable: true  # We handle release creation separately

changelog:
  disable: true
`.trim();

    await this.fileGenerator.writeFile(".goreleaser.yml", goReleaserContent);
  }

  private async generateRegistryManifest(): Promise<void> {
    /*
     * The Terraform Registry reads this manifest to learn which Terraform plugin
     * protocol versions the provider speaks. This provider is built with
     * terraform-plugin-framework (providerserver.Serve in main.go), which speaks
     * protocol 6.0. The manifest must be shipped as a release asset AND listed in
     * SHA256SUMS (handled via checksum.extra_files in .goreleaser.yml and the
     * publish script); without it, `terraform init` protocol negotiation fails and
     * the provider cannot be installed from the Registry.
     *
     * Note: the top-level "version" is the manifest *format* version (always 1),
     * not the provider version.
     */
    const manifest: {
      version: number;
      metadata: { protocol_versions: Array<string> };
    } = {
      version: 1,
      metadata: {
        protocol_versions: ["6.0"],
      },
    };

    const manifestContent: string = `${JSON.stringify(manifest, null, 2)}\n`;

    await this.fileGenerator.writeFile(
      "terraform-registry-manifest.json",
      manifestContent,
    );
  }

  private async generateLicense(): Promise<void> {
    /*
     * The provider repository's LICENSE, which its README links to. HashiCorp
     * lists a provider as Partner only when its repository carries an open
     * source license, and the repository is regenerated on every release, so
     * the license has to come from here.
     *
     * The provider is under the Apache License 2.0, like everything outside
     * ee/ in this repository. Copied whole, the root LICENSE would bring its
     * preamble that carves ee/ out, and GitHub names a license with a preamble
     * "Other". The provider has no ee/, so it gets the Apache License text
     * alone, which Tests/Ops/RepositoryLicensing.test.js holds to the
     * license, complete and unmodified.
     */
    const rootLicense: string = fs
      .readFileSync(ROOT_LICENSE_PATH, "utf-8")
      .replace(/\r\n/g, "\n");
    const heading: number = rootLicense.indexOf("Apache License\n");

    if (heading === -1) {
      throw new Error(
        `${ROOT_LICENSE_PATH} has no Apache License text for the provider's LICENSE.`,
      );
    }

    // From the start of the heading's line: the heading is indented.
    const licenseText: string = rootLicense
      .slice(rootLicense.lastIndexOf("\n", heading) + 1)
      .trimEnd();

    await this.fileGenerator.writeFile("LICENSE", `${licenseText}\n`);
  }

  private async generateInstallScript(): Promise<void> {
    const scriptContent: string = `#!/bin/bash
set -e

# Install Terraform Provider locally
echo "Installing ${this.config.providerName} Terraform Provider..."

# Build the provider
echo "Building provider..."
go build -o terraform-provider-${this.config.providerName}

# Create plugin directory
OS_ARCH="$(go env GOOS)_$(go env GOARCH)"
PLUGIN_DIR="$HOME/.terraform.d/plugins/registry.terraform.io/oneuptime/${this.config.providerName}/${this.config.providerVersion}/$OS_ARCH"
mkdir -p "$PLUGIN_DIR"

# Copy binary
echo "Installing provider to $PLUGIN_DIR"
cp terraform-provider-${this.config.providerName} "$PLUGIN_DIR/"

echo "✅ Provider installed successfully!"
echo "You can now use it in your Terraform configuration:"
echo ""
echo "terraform {"
echo "  required_providers {"
echo "    ${this.config.providerName} = {"
echo "      source = \\"oneuptime/${this.config.providerName}\\""
echo "      version = \\"${this.config.providerVersion}\\""
echo "    }"
echo "  }"
echo "}"
`;

    await this.fileGenerator.writeFile("install.sh", scriptContent);

    // Make script executable
    const scriptPath: string = path.join(this.config.outputDir, "install.sh");
    fs.chmodSync(scriptPath, "755");
  }

  private async generateBuildScript(): Promise<void> {
    const scriptContent: string = `#!/bin/bash
set -e

echo "Building ${this.config.providerName} Terraform Provider..."

# Clean previous builds
rm -f terraform-provider-${this.config.providerName}

# Build for current platform
go build -o terraform-provider-${this.config.providerName}

echo "✅ Build completed successfully!"
echo "Binary: terraform-provider-${this.config.providerName}"
`;

    await this.fileGenerator.writeFile("build.sh", scriptContent);

    // Make script executable
    const scriptPath: string = path.join(this.config.outputDir, "build.sh");
    fs.chmodSync(scriptPath, "755");
  }

  private async generateTestScript(): Promise<void> {
    const scriptContent: string = `#!/bin/bash
set -e

echo "Running tests for ${this.config.providerName} Terraform Provider..."

# Run unit tests
echo "Running unit tests..."
go test ./... -v

# Run acceptance tests if TF_ACC is set
if [ "$TF_ACC" = "1" ]; then
    echo "Running acceptance tests..."
    TF_ACC=1 go test ./... -v -timeout 120m
fi

echo "✅ Tests completed successfully!"
`;

    await this.fileGenerator.writeFile("test.sh", scriptContent);

    // Make script executable
    const scriptPath: string = path.join(this.config.outputDir, "test.sh");
    fs.chmodSync(scriptPath, "755");
  }
}
