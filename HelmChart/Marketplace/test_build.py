#!/usr/bin/env python3
"""
Unit tests for build.py, the builder of the marketplace editions of the
OneUptime Helm chart. Standard library only:

    python3 -m unittest discover -s HelmChart/Marketplace -p 'test_*.py'

The chart tests' marketplace suite (HelmChart/Tests/suites/marketplace.sh)
runs these, then renders each built edition with helm.
"""

import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build  # noqa: E402

VALUES = """## A header comment the editor must keep.

global:
  storageClass:
  clusterDomain: &global-cluster-domain cluster.local

image:
  registry: docker.io
  repository: oneuptime
  # The tag comment.
  tag: release
  overrides: {}

postgresql:
  enabled: true # trailing comment
  image:
    repository: postgres
    tag: latest
  auth:
    database: oneuptimedb

list:
  - one
  - two

testHook:
  enabled: true
"""


class ValuesEditorTest(unittest.TestCase):
    def editor(self) -> build.ValuesEditor:
        return build.ValuesEditor(VALUES)

    def test_reads_a_scalar_by_path(self) -> None:
        editor: build.ValuesEditor = self.editor()

        self.assertEqual(editor.get_scalar(["image", "tag"]), "release")
        self.assertEqual(editor.get_scalar(["postgresql", "image", "tag"]), "latest")

    def test_sets_a_scalar_and_keeps_every_comment(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["image", "tag"], "14.0.65")
        text: str = editor.text()

        self.assertIn('  tag: "14.0.65"', text)
        self.assertIn("## A header comment the editor must keep.", text)
        self.assertIn("  # The tag comment.", text)
        self.assertIn("    tag: latest", text)

    def test_tells_nested_keys_of_the_same_name_apart(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["postgresql", "image", "tag"], "15.19-alpine")

        self.assertEqual(editor.get_scalar(["postgresql", "image", "tag"]), '"15.19-alpine"')
        self.assertEqual(editor.get_scalar(["image", "tag"]), "release")

    def test_writes_booleans_numbers_and_null_as_yaml(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["testHook", "enabled"], False)
        editor.set(["postgresql", "enabled"], True)
        editor.set(["global", "storageClass"], None)

        self.assertEqual(editor.get_scalar(["testHook", "enabled"]), "false")
        self.assertEqual(editor.get_scalar(["postgresql", "enabled"]), "true")
        self.assertEqual(editor.get_scalar(["global", "storageClass"]), "null")

    def test_replaces_an_inline_map_with_a_block(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["image", "overrides"], {"app": "registry.example.com/oneuptime/app:1.0.0"})
        text: str = editor.text()

        self.assertIn('  overrides:\n    app: "registry.example.com/oneuptime/app:1.0.0"\n', text)
        self.assertNotIn("overrides: {}", text)

    def test_replaces_a_block_with_a_block(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["postgresql", "image"], {"repository": "r", "tag": "t"})
        text: str = editor.text()

        self.assertIn('  image:\n    repository: "r"\n    tag: "t"\n  auth:', text)
        self.assertNotIn("repository: postgres", text)

    def test_writes_an_empty_map_inline(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["image", "overrides"], {})

        self.assertIn("  overrides: {}", editor.text())

    def test_adds_a_missing_key_under_its_parent(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["global", "azure", "identity", "clientId"], "DONOTMODIFY")
        text: str = editor.text()

        self.assertIn(
            '  clusterDomain: &global-cluster-domain cluster.local\n'
            '  azure:\n'
            '    identity:\n'
            '      clientId: "DONOTMODIFY"\n',
            text,
        )
        self.assertEqual(
            editor.get_scalar(["global", "azure", "identity", "clientId"]),
            '"DONOTMODIFY"',
        )

    def test_adds_a_missing_top_level_key_at_the_end(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.set(["brandNew", "key"], 1)

        self.assertTrue(editor.text().endswith("brandNew:\n  key: 1\n"))

    def test_refuses_to_add_under_an_inline_map(self) -> None:
        editor: build.ValuesEditor = self.editor()

        with self.assertRaises(ValueError):
            editor.set(["image", "overrides", "app"], "x")

    def test_quotes_keys_that_are_not_plain(self) -> None:
        lines = build.ValuesEditor.render_entry(
            "eks.amazonaws.com/role-arn", "arn:aws:iam::1:role/r", 2
        )

        self.assertEqual(lines, ['  "eks.amazonaws.com/role-arn": "arn:aws:iam::1:role/r"'])

    def test_renders_lists(self) -> None:
        self.assertEqual(
            build.ValuesEditor.render_entry("tags", ["14.0"], 0),
            ["tags:", '  - "14.0"'],
        )
        self.assertEqual(build.ValuesEditor.render_entry("tags", [], 0), ["tags: []"])

    def test_raises_for_a_path_that_does_not_exist_when_reading(self) -> None:
        with self.assertRaises(KeyError):
            self.editor().get_scalar(["image", "nope"])

    def test_leaves_untouched_text_byte_for_byte(self) -> None:
        self.assertEqual(self.editor().text(), VALUES)

    def test_removes_a_block_and_only_that(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.remove(["postgresql", "image"])
        text: str = editor.text()

        self.assertIn("postgresql:\n  enabled: true # trailing comment\n  auth:\n", text)
        self.assertNotIn("repository: postgres", text)
        # The image block of the same name elsewhere stays.
        self.assertIn("  tag: release", text)

    def test_removing_a_key_that_is_not_there_changes_nothing(self) -> None:
        editor: build.ValuesEditor = self.editor()
        editor.remove(["postgresql", "nope"])
        editor.remove(["nope"])

        self.assertEqual(editor.text(), VALUES)

    def test_reads_a_value_as_yaml_does(self) -> None:
        editor: build.ValuesEditor = self.editor()

        self.assertEqual(editor.get_value(["postgresql", "enabled"]), "true")
        editor.set(["image", "tag"], "1.2.3")
        self.assertEqual(editor.get_value(["image", "tag"]), "1.2.3")


class HelpersTest(unittest.TestCase):
    def test_removes_a_top_level_block_and_only_that(self) -> None:
        chart: str = (
            "name: oneuptime\n"
            "version: 0.1.0\n"
            "\n"
            "dependencies:\n"
            "- name: keda\n"
            "  # A comment inside.\n"
            "  version: \"2.20.1\"\n"
            "- name: cloudnative-pg\n"
            "  condition: postgresOperator.cnpg.enabled\n"
            "after: kept\n"
        )

        self.assertEqual(
            build.remove_top_level_block(chart, "dependencies"),
            "name: oneuptime\nversion: 0.1.0\n\nafter: kept\n",
        )

    def test_splits_a_reference_at_its_tag(self) -> None:
        self.assertEqual(
            build.split_reference("localhost:5000/oneuptime/app:14.0.65"),
            ("localhost:5000/oneuptime/app", "14.0.65"),
        )

        with self.assertRaises(ValueError):
            build.split_reference("localhost:5000/oneuptime/app")

    def test_reads_scalars_as_the_charts_write_them(self) -> None:
        self.assertEqual(build.scalar_value('"0.96.0"'), "0.96.0")
        self.assertEqual(build.scalar_value('""'), "")
        self.assertEqual(build.scalar_value("'v1.2.3'"), "v1.2.3")
        self.assertEqual(build.scalar_value("otel/ebpf-instrument"), "otel/ebpf-instrument")
        self.assertEqual(build.scalar_value('"v0.14.0" # the pin'), "v0.14.0")
        self.assertEqual(build.scalar_value("IfNotPresent  # a comment"), "IfNotPresent")
        self.assertEqual(build.scalar_value('"a \\"quoted\\" word"'), 'a "quoted" word')

        with self.assertRaises(ValueError):
            build.scalar_value("'unclosed")

    def test_spells_out_docker_hubs_short_names(self) -> None:
        self.assertEqual(
            build.docker_reference("otel/ebpf-instrument"), "docker.io/otel/ebpf-instrument"
        )
        self.assertEqual(build.docker_reference("busybox"), "docker.io/library/busybox")

        for full in (
            "registry.k8s.io/kube-state-metrics/kube-state-metrics",
            "ghcr.io/opencost/opencost",
            "quay.io/prometheus/prometheus",
            "localhost:5000/agent",
            "localhost/agent",
        ):
            self.assertEqual(build.docker_reference(full), full)


class PlanImagesTest(unittest.TestCase):
    def editions(self) -> dict:
        return build.load_json(build.HERE / "editions.json")

    def test_puts_every_image_in_the_aws_marketplace_repositories(self) -> None:
        plan = build.plan_images("aws", "14.0.65", self.editions()["aws"])
        targets = {entry["key"]: entry["target"] for entry in plan}
        registry: str = self.editions()["aws"]["registry"]

        self.assertEqual(targets["app"], f"{registry}/app:14.0.65")
        self.assertEqual(targets["postgres"], f"{registry}/postgres:15.20-alpine")
        self.assertEqual(
            {entry["source"] for entry in plan if entry["key"] == "app"},
            {"docker.io/oneuptime/app:enterprise-14.0.65"},
        )

    def test_puts_every_image_under_the_publishers_acr_prefix(self) -> None:
        edition = self.editions()["azure"]
        plan = build.plan_images("azure", "14.0.65", edition)

        for entry in plan:
            self.assertTrue(
                entry["target"].startswith(
                    f"{edition['registry']}/{edition['repositoryPrefix']}/"
                )
            )

    def test_tags_every_google_image_with_the_release_and_its_track(self) -> None:
        edition = self.editions()["google-cloud"]
        plan = build.plan_images("google-cloud", "14.0.65", edition)
        targets = {entry["key"]: entry["target"] for entry in plan}

        # The primary image at the root of the app's path; every other beneath it.
        self.assertEqual(targets["app"], f"{edition['registry']}:14.0.65")
        self.assertEqual(targets["valkey"], f"{edition['registry']}/valkey:14.0.65")

        for entry in plan:
            self.assertTrue(entry["target"].endswith(":14.0.65"))
            self.assertEqual(entry["extraTags"], ["14.0"])

    def test_plans_the_same_images_for_every_marketplace(self) -> None:
        keys = None

        for marketplace in build.MARKETPLACES:
            plan = build.plan_images(marketplace, "1.2.3", self.editions()[marketplace])
            these = sorted(entry["key"] for entry in plan)
            keys = keys or these
            self.assertEqual(these, keys)

        self.assertEqual(
            keys,
            sorted(["app", "nginx", "probe", "browser-runner", "runner", "postgres", "clickhouse", "valkey"]),
        )

    def test_pins_every_third_party_image(self) -> None:
        images = build.load_json(build.HERE / "images.json")["images"]

        for key, image in images.items():
            _, tag = build.split_reference(image["source"].replace("{version}", "1.0.0"))
            self.assertNotEqual(tag, "latest", key)

            if not image["oneuptime"]:
                # A release, not a line: "15" or "26.7" would change under a
                # published version. PostgreSQL's releases have two parts
                # (15.19), the others three or more.
                pattern: str = r"^\d+\.\d+(-|$)" if key == "postgres" else r"^\d+\.\d+\.\d+"
                self.assertRegex(tag, pattern, key)


class BuildTest(unittest.TestCase):
    def setUp(self) -> None:
        self.out: Path = Path(tempfile.mkdtemp())

    def tearDown(self) -> None:
        shutil.rmtree(self.out, ignore_errors=True)

    def test_refuses_a_version_marketplaces_cannot_read(self) -> None:
        for version in ("14.0", "v14.0.65", "14.0.65-rc1", ""):
            with self.assertRaises(ValueError):
                build.build("aws", version, self.out)

    def test_refuses_an_unknown_marketplace(self) -> None:
        with self.assertRaises(ValueError):
            build.build("oracle", "1.2.3", self.out)

    def test_the_command_line_says_what_went_wrong(self) -> None:
        self.assertEqual(
            build.main(["--marketplace", "aws", "--version", "1.2", "--out", str(self.out)]),
            1,
        )

    def test_leaves_the_public_chart_alone(self) -> None:
        values: Path = build.PUBLIC_CHART / "values.yaml"
        chart: Path = build.PUBLIC_CHART / "Chart.yaml"
        before = (values.read_bytes(), chart.read_bytes())

        for marketplace in build.MARKETPLACES:
            build.build(marketplace, "1.2.3", self.out / marketplace)

        self.assertEqual((values.read_bytes(), chart.read_bytes()), before)

    def test_every_edition_upgrades_through_its_marketplace_alone(self) -> None:
        # Google's chart sits in the deployer's build context.
        charts = {"aws": "oneuptime", "azure": "oneuptime", "google-cloud": "chart/oneuptime"}

        for marketplace in build.MARKETPLACES:
            build.build(marketplace, "1.2.3", self.out / marketplace)
            values_path: Path = self.out / marketplace / charts[marketplace] / "values.yaml"
            values = build.ValuesEditor(values_path.read_text())

            self.assertEqual(values.get_scalar(["updateCheck", "disabled"]), "true", marketplace)

        public = build.ValuesEditor((build.PUBLIC_CHART / "values.yaml").read_text())
        self.assertEqual(public.get_scalar(["updateCheck", "disabled"]), "false")

    def test_no_edition_checks_in_with_oneuptime(self) -> None:
        charts = {"aws": "oneuptime", "azure": "oneuptime", "google-cloud": "chart/oneuptime"}

        for marketplace in build.MARKETPLACES:
            build.build(marketplace, "1.2.3", self.out / marketplace)
            values_path: Path = self.out / marketplace / charts[marketplace] / "values.yaml"
            values = build.ValuesEditor(values_path.read_text())

            self.assertEqual(values.get_scalar(["instanceCheckIn", "disabled"]), "true", marketplace)

        public = build.ValuesEditor((build.PUBLIC_CHART / "values.yaml").read_text())
        self.assertEqual(public.get_scalar(["instanceCheckIn", "disabled"]), "false")

    def test_google_alone_leaves_out_the_scheduled_doctor(self) -> None:
        # The scheduled doctor (#12820) runs as a service account of its own,
        # with a Role and a RoleBinding: Google's edition creates neither (the
        # marketplace suite renders it so), and the other editions keep it.
        charts = {"aws": "oneuptime", "azure": "oneuptime", "google-cloud": "chart/oneuptime"}
        runs = {"aws": "true", "azure": "true", "google-cloud": "false"}

        for marketplace in build.MARKETPLACES:
            build.build(marketplace, "1.2.3", self.out / marketplace)
            values_path: Path = self.out / marketplace / charts[marketplace] / "values.yaml"
            values = build.ValuesEditor(values_path.read_text())

            self.assertEqual(
                values.get_scalar(["doctor", "schedule", "enabled"]), runs[marketplace], marketplace
            )

        public = build.ValuesEditor((build.PUBLIC_CHART / "values.yaml").read_text())
        self.assertEqual(public.get_scalar(["doctor", "schedule", "enabled"]), "true")

    def test_every_edition_carries_the_version_it_packages_the_chart_as(self) -> None:
        # The chart's notes warn when chartDefaultsVersion is not the chart's
        # version, as after `helm upgrade --reuse-values` (#12863): a values.yaml
        # that kept the public chart's would warn every marketplace install.
        charts = {"aws": "oneuptime", "azure": "oneuptime", "google-cloud": "chart/oneuptime"}

        for marketplace in build.MARKETPLACES:
            build.build(marketplace, "1.2.3", self.out / marketplace)
            chart: Path = self.out / marketplace / charts[marketplace]
            values = build.ValuesEditor((chart / "values.yaml").read_text())

            self.assertEqual(values.get_value(["chartDefaultsVersion"]), "1.2.3", marketplace)
            self.assertIn("\nversion: 1.2.3\n", (chart / "Chart.yaml").read_text(), marketplace)

    def test_writes_the_plan_for_the_mirror(self) -> None:
        build.build("aws", "1.2.3", self.out)
        plan = json.loads((self.out / "images.json").read_text())

        self.assertEqual(plan["marketplace"], "aws")
        self.assertEqual(plan["version"], "1.2.3")
        self.assertEqual(len(plan["images"]), 8)

    def test_ships_no_subcharts_lock_tests_or_hook(self) -> None:
        build.build("aws", "1.2.3", self.out)
        chart: Path = self.out / "oneuptime"

        self.assertFalse((chart / "charts").exists())
        self.assertFalse((chart / "Chart.lock").exists())
        self.assertFalse((chart / "tests").exists())
        self.assertFalse((chart / "templates" / "tests").exists())
        self.assertEqual(list(chart.rglob("*.tgz")), [])

        chart_yaml: str = (chart / "Chart.yaml").read_text()
        self.assertNotIn("dependencies:", chart_yaml)
        self.assertIn("\nversion: 1.2.3\n", chart_yaml)
        self.assertIn('\nappVersion: "1.2.3"\n', chart_yaml)

    def test_aws_writes_every_image_out_in_values_yaml(self) -> None:
        plan = build.build("aws", "1.2.3", self.out)
        values: str = (self.out / "oneuptime" / "values.yaml").read_text()
        references = build.values_image_references(values)

        # Each one as AWS reads it: a repository, with the registry and tag beside it.
        for entry in plan:
            self.assertIn(entry["target"], references)

        editor = build.ValuesEditor(values)
        self.assertEqual(editor.get_scalar(["image", "overrides", "app", "registry"]), '"709825985650.dkr.ecr.us-east-1.amazonaws.com"')
        self.assertEqual(editor.get_scalar(["image", "overrides", "app", "repository"]), '"oneuptime/app"')
        self.assertEqual(editor.get_scalar(["image", "overrides", "app", "tag"]), '"1.2.3"')
        self.assertNotIn("docker.io/library/postgres", values)
        self.assertIn('    repository: "709825985650.dkr.ecr.us-east-1.amazonaws.com/oneuptime/postgres"', values)

    def test_aws_refused_the_full_reference_form(self) -> None:
        # 14.0.72's AWS edition named OneUptime's images only as full references in
        # image.overrides, and AWS refused the version (MISSING_VALUES_IMAGE_REFERENCE) for app,
        # nginx, probe and runner - the bundled databases have repository and tag fields too.
        plan = build.build("aws", "14.0.72", self.out)
        editor = build.ValuesEditor((self.out / "oneuptime" / "values.yaml").read_text())
        build.reference_values(editor, plan, field_images=True, as_fields=False)
        references = build.values_image_references(editor.text())
        refused = sorted(entry["key"] for entry in plan if entry["target"] not in references)

        self.assertEqual(refused, ["app", "browser-runner", "nginx", "probe", "runner"])

    def test_ships_the_chart_s_partials_in_its_own_templates(self) -> None:
        # The public chart keeps them in a library subchart (#13471), and an edition has no
        # subcharts: each partial is in the edition's templates/, as it is in the library.
        library: Path = build.PUBLIC_CHART / "charts" / build.PARTIALS_LIBRARY / "templates"
        partials: List[str] = sorted(path.name for path in library.iterdir())

        self.assertIn("_helpers.tpl", partials)
        self.assertFalse((build.PUBLIC_CHART / "templates" / "_helpers.tpl").exists())

        for marketplace, chart in (
            ("aws", "oneuptime"),
            ("azure", "oneuptime"),
            ("google-cloud", "chart/oneuptime"),
        ):
            build.build(marketplace, "1.2.3", self.out / marketplace)
            templates: Path = self.out / marketplace / chart / "templates"

            for name in partials:
                self.assertEqual(
                    (templates / name).read_bytes(), (library / name).read_bytes(), (marketplace, name)
                )
            self.assertFalse((self.out / marketplace / chart / "charts").exists(), marketplace)

    def test_builds_a_release_from_before_the_partials_library_as_it_was(self) -> None:
        # The Marketplace Release workflow builds the chart as it was released, which before
        # #13471 kept its partials in templates/, with no library: the same edition comes out.
        old_chart: Path = self.out / "old-chart"
        shutil.copytree(build.PUBLIC_CHART, old_chart)
        library: Path = old_chart / "charts" / build.PARTIALS_LIBRARY
        for partial in sorted((library / "templates").iterdir()):
            shutil.move(str(partial), str(old_chart / "templates" / partial.name))
        shutil.rmtree(library)

        with mock.patch.object(build, "PUBLIC_CHART", old_chart):
            build.build("aws", "1.2.3", self.out / "from-before")
        build.build("aws", "1.2.3", self.out / "from-now")

        def files(root: Path) -> Dict[str, bytes]:
            return {
                path.relative_to(root).as_posix(): path.read_bytes()
                for path in sorted(root.rglob("*"))
                if path.is_file()
            }

        before: Dict[str, bytes] = files(self.out / "from-before")
        self.assertIn("oneuptime/templates/_helpers.tpl", before)
        self.assertEqual(before, files(self.out / "from-now"))

    def test_refuses_an_aws_edition_from_a_release_before_the_image_form(self) -> None:
        old_chart: Path = self.out / "old-chart"
        shutil.copytree(build.PUBLIC_CHART, old_chart)
        helpers: Path = old_chart / "charts" / build.PARTIALS_LIBRARY / "templates" / "_helpers.tpl"
        helpers.write_text(helpers.read_text().replace(build.AWS_IMAGE_FORM, "$override.somethingElse"))

        with mock.patch.object(build, "PUBLIC_CHART", old_chart):
            with self.assertRaises(ValueError) as raised:
                build.build("aws", "1.2.3", self.out / "edition")

        self.assertIn(build.AWS_PREDATES, str(raised.exception))

    def test_reads_image_references_as_aws_does(self) -> None:
        values = "\n".join(
            [
                "image:",
                "  overrides:",
                "    app:",
                '      registry: "r.example.com"',
                '      repository: "team/app"',
                '      tag: "1.0"',
                "    probe:",
                "      repository: r.example.com/team/probe  # a comment",
                "      digest: sha256:abc",
                "postgresql:",
                "  image:",
                "    repository: 'r.example.com/team/postgres'",
                "    tag: 15-alpine",
                "    pullPolicy: IfNotPresent",
                "valkey:",
                "  image:",
                "    # repository: not.this/one",
                "    repository: r.example.com/team/valkey:9",
            ]
        )

        self.assertEqual(
            build.values_image_references(values),
            {
                "r.example.com/team/app:1.0",
                "r.example.com/team/probe@sha256:abc",
                "r.example.com/team/postgres:15-alpine",
                "r.example.com/team/valkey:9",
            },
        )

    def test_azure_lays_out_the_cnab(self) -> None:
        build.build("azure", "1.2.3", self.out)

        manifest: str = (self.out / "manifest.yaml").read_text()
        self.assertIn("version: 1.2.3\n", manifest)
        self.assertIn('helmChart: "./oneuptime"', manifest)
        self.assertIn('clusterArmTemplate: "./mainTemplate.json"', manifest)
        # The docs' spelling, which cpa 1.3.59 rejects ("clusterArmTemplate is required").
        self.assertNotIn("clusterARMTemplate:", manifest)
        self.assertIn('uiDefinition: "./createUIDefinition.json"', manifest)
        self.assertNotIn("{", manifest.replace("{}", ""))

        # Microsoft's field names, spelled exactly as container-package-app reads them.
        keys: set = {
            line.split(":", 1)[0]
            for line in manifest.splitlines()
            if line and not line.startswith((" ", "#"))
        }
        self.assertEqual(
            keys,
            {
                "applicationName",
                "publisher",
                "description",
                "version",
                "helmChart",
                "clusterArmTemplate",
                "uiDefinition",
                "registryServer",
                "extensionRegistrationParameters",
            },
        )

        for name in ("createUIDefinition.json", "mainTemplate.json"):
            json.loads((self.out / name).read_text())

        self.assertTrue((self.out / "alpine-upgrade" / "Dockerfile").exists())

        values: str = (self.out / "oneuptime" / "values.yaml").read_text()
        self.assertIn('      clientId: "DONOTMODIFY"', values)
        self.assertIn('        image: "oneuptime/app"', values)

    def test_google_lays_out_the_deployer(self) -> None:
        build.build("google-cloud", "1.2.3", self.out)

        for path in (
            "Dockerfile",
            "schema.yaml",
            "chart/oneuptime/Chart.yaml",
            "chart/oneuptime/templates/application.yaml",
            "chart/oneuptime/logo.png",
            "apptest/deployer/schema.yaml",
            "apptest/deployer/oneuptime/templates/tester.yaml",
            "postgres/Dockerfile",
            "alpine-upgrade/Dockerfile",
        ):
            self.assertTrue((self.out / path).exists(), path)

        values: str = (self.out / "chart/oneuptime/values.yaml").read_text()
        self.assertIn("    create: false", values)
        self.assertIn('provider: "google-cloud"', values)

    def test_schema_maps_every_image_the_chart_resolves(self) -> None:
        schema: str = (build.HERE / "google-cloud" / "schema.yaml").read_text()

        for key in build.load_json(build.HERE / "images.json")["images"]:
            self.assertIn(f"image.overrides.{key}:", schema)

        self.assertIn("type: REPORTING_SECRET", schema)
        self.assertIn('publishedVersion: "$TAG"', schema)

    def test_omits_browser_runner_for_a_released_chart_without_it(self) -> None:
        # Releases cut before the Rust probe split (18.7.x and earlier) have no
        # _browser-runner.tpl and publish no browser-runner image on Docker Hub.
        old_chart: Path = self.out / "pre-browser-runner-chart"
        shutil.copytree(build.PUBLIC_CHART, old_chart)
        partial: Path = (
            old_chart / "charts" / build.PARTIALS_LIBRARY / "templates" / "_browser-runner.tpl"
        )
        partial.unlink()

        with mock.patch.object(build, "PUBLIC_CHART", old_chart):
            for marketplace, chart_rel in (
                ("aws", "oneuptime"),
                ("azure", "oneuptime"),
                ("google-cloud", "chart/oneuptime"),
            ):
                edition_out: Path = self.out / marketplace
                plan = build.build(marketplace, "18.7.6", edition_out)
                keys = sorted(entry["key"] for entry in plan)
                self.assertEqual(
                    keys,
                    sorted(["app", "nginx", "probe", "runner", "postgres", "clickhouse", "valkey"]),
                    marketplace,
                )
                values_text: str = (edition_out / chart_rel / "values.yaml").read_text()
                values_editor = build.ValuesEditor(values_text)
                if marketplace == "azure":
                    with self.assertRaises(KeyError):
                        values_editor.get_scalar(["global", "azure", "images", "browser-runner"])
                else:
                    with self.assertRaises(KeyError):
                        values_editor.get_scalar(["image", "overrides", "browser-runner"])

            google_schema: str = (self.out / "google-cloud" / "schema.yaml").read_text()
            self.assertNotIn("browser-runner", google_schema)
            self.assertIn("image.overrides.probe:", google_schema)
            self.assertIn("image.overrides.runner:", google_schema)


class GoogleCloudDeployerTest(unittest.TestCase):
    """
    What Google's deployer (gcr.io/cloud-marketplace-tools/k8s/deployer_helm) does with the
    edition, on which Google's validation of 15.0 failed (17 November 2026): it hands Helm every
    property of schema.yaml as a value, refuses an Application without deploy-info, and in a
    verification run lays the tester's files over the chart's. Google's vulnerability scan
    refused the official PostgreSQL image, for gosu.
    """

    def setUp(self) -> None:
        self.out: Path = Path(tempfile.mkdtemp())
        build.build("google-cloud", "1.2.3", self.out)
        self.edition: Dict[str, Any] = build.load_json(build.HERE / "editions.json")["google-cloud"]

    def tearDown(self) -> None:
        shutil.rmtree(self.out, ignore_errors=True)

    @staticmethod
    def property_names(schema: str) -> List[str]:
        """The properties of a schema.yaml: the two-space keys of its top-level properties block."""
        block = re.search(r"(?ms)^properties:(.*?)(?=^\S|\Z)", schema)
        return re.findall(r"(?m)^  ([\w.]+):", block.group(1)) if block else []

    def test_the_chart_takes_every_value_the_deployer_passes(self) -> None:
        values_schema: Dict[str, Any] = build.load_json(self.out / "chart/oneuptime/values.schema.json")
        names: List[str] = self.property_names((self.out / "schema.yaml").read_text()) + self.property_names(
            (self.out / "apptest/deployer/schema.yaml").read_text()
        )
        self.assertIn("name", names)
        self.assertIn("namespace", names)

        for name in names:
            # Nested as --set nests it: enterpriseMarketplace.googleCloud.reportingSecret.
            self.assertIn(name.split(".")[0], values_schema["properties"], name)

        # Only those: the chart's schema stays closed at its root.
        self.assertIs(values_schema["additionalProperties"], False)

    def test_the_application_carries_the_listing_s_ids(self) -> None:
        application: str = (self.out / "chart/oneuptime/templates/application.yaml").read_text()
        annotation = re.search(r"(?m)^    marketplace\.cloud\.google\.com/deploy-info: '(.+)'$", application)
        self.assertIsNotNone(annotation)
        info: Dict[str, str] = json.loads(annotation.group(1))

        # The listing's service is <product>.endpoints.<project>.cloud.goog.
        service = re.fullmatch(
            r"([a-z0-9-]+)\.endpoints\.([a-z0-9-]+)\.cloud\.goog", self.edition["serviceName"]
        )
        self.assertEqual(info["product_id"], service.group(1))
        self.assertEqual(info["partner_id"], service.group(2))
        self.assertEqual(info["partner_name"], "OneUptime")

    def test_the_application_carries_the_listing_s_icon(self) -> None:
        # Google asked for it (case 77498377, 24 November 2026): the console shows it with the app.
        application: str = (self.out / "chart/oneuptime/templates/application.yaml").read_text()
        self.assertRegex(
            application,
            r'(?m)^    kubernetes-engine\.cloud\.google\.com/icon: >-\n'
            r'      data:image/png;base64,\{\{ \.Files\.Get "logo\.png" \| b64enc \}\}$',
        )

        # A listing image as Google takes one: a PNG with a transparent background, square or
        # horizontal, 130 to 512 px a side, at most 256 kB.
        logo: bytes = (self.out / "chart/oneuptime/logo.png").read_bytes()
        self.assertEqual(logo[:8], b"\x89PNG\r\n\x1a\n")
        width: int = int.from_bytes(logo[16:20], "big")
        height: int = int.from_bytes(logo[20:24], "big")
        self.assertTrue(130 <= height <= width <= 512, f"{width} x {height}")
        self.assertLessEqual(len(logo), 256 * 1024)
        color_type: int = logo[25]
        self.assertTrue(color_type in (4, 6) or b"tRNS" in logo, "no transparency")

    def test_the_tester_runs_in_the_app_image_and_adds_nothing_else(self) -> None:
        tester: Path = self.out / "apptest/deployer/oneuptime"
        self.assertIn(
            'image: "{{ .Values.image.overrides.app }}"', (tester / "templates/tester.yaml").read_text()
        )
        # Laid over the chart's files: a Chart.yaml of its own would replace the chart's.
        self.assertEqual(
            [path.relative_to(tester).as_posix() for path in tester.rglob("*") if path.is_file()],
            ["templates/tester.yaml"],
        )
        self.assertEqual(self.property_names((self.out / "apptest/deployer/schema.yaml").read_text()), [])

    def test_the_tester_asks_for_oneuptime_by_its_own_host(self) -> None:
        # By the nginx Service's name, OneUptime takes a request for a status page's custom
        # domain, and answers its dashboard with a 404: Google's second validation failed so.
        tester: str = (self.out / "apptest/deployer/oneuptime/templates/tester.yaml").read_text()
        self.assertIn('value: "{{ .Release.Name }}-nginx.{{ .Release.Namespace }}.svc"', tester)
        self.assertIn("value: {{ .Values.host | quote }}", tester)
        self.assertIn("headers: { host }", tester)
        self.assertNotIn("fetch(", tester)

    def test_builds_upgraded_alpine_datastores_and_postgres_without_gosu(self) -> None:
        editions: Dict[str, Any] = build.load_json(build.HERE / "editions.json")
        built: Dict[str, Dict[str, str]] = {
            marketplace: {
                entry["key"]: entry["build"]
                for entry in build.plan_images(marketplace, "1.2.3", editions[marketplace])
                if "build" in entry
            }
            for marketplace in build.MARKETPLACES
        }
        self.assertEqual(
            built,
            {
                "aws": {},
                "azure": {
                    "postgres": "alpine-upgrade",
                    "clickhouse": "alpine-upgrade",
                    "valkey": "alpine-upgrade",
                },
                "google-cloud": {
                    "postgres": "postgres",
                    "clickhouse": "alpine-upgrade",
                    "valkey": "alpine-upgrade",
                },
            },
        )

        postgres_dockerfile: str = (self.out / "postgres/Dockerfile").read_text()
        self.assertIn("FROM ${SOURCE}", postgres_dockerfile)
        self.assertIn("apk upgrade --no-cache", postgres_dockerfile)
        self.assertIn("apk add --no-cache su-exec", postgres_dockerfile)
        self.assertIn("rm -f /usr/local/bin/gosu", postgres_dockerfile)

        alpine_dockerfile: str = (self.out / "alpine-upgrade/Dockerfile").read_text()
        self.assertIn("FROM ${SOURCE}", alpine_dockerfile)
        self.assertIn("apk upgrade --no-cache", alpine_dockerfile)
        self.assertNotRegex(alpine_dockerfile, r"(?m)^USER\b")

        # apk upgrade and su-exec require Alpine images: every rebuilt datastore stays on -alpine.
        images: Dict[str, Any] = build.load_json(build.HERE / "images.json")["images"]
        for key in build.ALPINE_UPGRADED_IMAGES:
            source: str = images[key]["source"]
            self.assertTrue(source.endswith("-alpine"), (key, source))

    def test_the_mirror_builds_what_it_does_not_copy(self) -> None:
        result = subprocess.run(
            ["bash", str(build.HERE / "mirror-images.sh"), str(self.out / "images.json"), "--dry-run"],
            capture_output=True,
            text=True,
            check=True,
        )
        lines: List[str] = result.stdout.splitlines()
        registry: str = self.edition["registry"]
        images: Dict[str, Any] = build.load_json(build.HERE / "images.json")["images"]

        builds: List[str] = [line for line in lines if line.startswith("+ docker buildx build ")]
        self.assertEqual(len(builds), 3, result.stdout)

        expected_contexts: Dict[str, Tuple[str, str]] = {
            "postgres": ("postgres", "/postgres"),
            "clickhouse": ("clickhouse-server", "/alpine-upgrade"),
            "valkey": ("valkey", "/alpine-upgrade"),
        }
        for key, (name, context_suffix) in expected_contexts.items():
            source: str = images[key]["source"]
            matching: List[str] = [line for line in builds if f"--build-arg SOURCE={source} " in line]
            self.assertEqual(len(matching), 1, (key, builds))
            self.assertIn(
                "--annotation manifest:com.googleapis.cloudmarketplace.product.service.name="
                f"services/{self.edition['serviceName']} ",
                matching[0],
            )
            self.assertIn(f"--tag {registry}/{name}:1.2.3 --tag {registry}/{name}:1.2 ", matching[0])
            self.assertTrue(matching[0].endswith(context_suffix), matching[0])

        copies: List[str] = [line for line in lines if line.startswith("+ crane copy ")]
        self.assertEqual(len(copies), 5, result.stdout)
        for name in ("postgres", "clickhouse-server", "valkey"):
            self.assertFalse([line for line in copies if f"/{name}:" in line], name)

    def test_azure_mirror_builds_upgraded_alpine_datastores_and_copies_oneuptime_images(self) -> None:
        azure_out: Path = self.out / "azure-edition"
        azure_edition: Dict[str, Any] = build.load_json(build.HERE / "editions.json")["azure"]
        build.build("azure", "1.2.3", azure_out)

        result = subprocess.run(
            ["bash", str(build.HERE / "mirror-images.sh"), str(azure_out / "images.json"), "--dry-run"],
            capture_output=True,
            text=True,
            check=True,
        )
        lines: List[str] = result.stdout.splitlines()
        prefix: str = f"{azure_edition['registry']}/{azure_edition['repositoryPrefix']}"
        images: Dict[str, Any] = build.load_json(build.HERE / "images.json")["images"]

        builds: List[str] = [line for line in lines if line.startswith("+ docker buildx build ")]
        self.assertEqual(len(builds), 3, result.stdout)

        for key in build.ALPINE_UPGRADED_IMAGES:
            source: str = images[key]["source"]
            _, tag = build.split_reference(source)
            name: str = images[key]["name"]
            matching: List[str] = [line for line in builds if f"--build-arg SOURCE={source} " in line]
            self.assertEqual(len(matching), 1, (key, builds))
            self.assertIn("--platform linux/amd64 --provenance=false ", matching[0])
            self.assertIn(f"--tag {prefix}/{name}:{tag} ", matching[0])
            self.assertNotIn("com.googleapis.cloudmarketplace", matching[0])
            self.assertTrue(matching[0].endswith("/alpine-upgrade"), matching[0])

        copies: List[str] = [line for line in lines if line.startswith("+ crane copy ")]
        self.assertEqual(len(copies), 5, result.stdout)
        for name in ("postgres", "clickhouse-server", "valkey"):
            self.assertFalse([line for line in copies if f"/{name}:" in line], name)

    def test_aws_mirror_copies_every_image_with_crane_index_filter(self) -> None:
        aws_out: Path = self.out / "aws-edition"
        build.build("aws", "1.2.3", aws_out)

        result = subprocess.run(
            ["bash", str(build.HERE / "mirror-images.sh"), str(aws_out / "images.json"), "--dry-run"],
            capture_output=True,
            text=True,
            check=True,
        )
        lines: List[str] = result.stdout.splitlines()
        self.assertEqual([line for line in lines if "docker buildx" in line], [])
        self.assertEqual(
            len([line for line in lines if line.startswith("+ crane index filter ")]),
            8,
            result.stdout,
        )


class GoogleCloudUserGuideTest(unittest.TestCase):
    """
    The user guide Google Cloud Marketplace's review requires of a Kubernetes app
    (google-cloud/README.md): every section Google names, and a command-line installation
    that passes what the console's deployer passes - so a value or an image added to the
    schema or to images.json cannot be left out of it.
    """

    # "Requirements for your user guide", in Google's order:
    # https://docs.cloud.google.com/marketplace/docs/partners/kubernetes/create-app-package
    SECTIONS: Tuple[str, ...] = (
        "Overview",
        "One-time setup",
        "Installation",
        "Basic usage",
        "Backup and restore",
        "Image updates",
        "Scaling",
        "Deletion",
    )

    def setUp(self) -> None:
        self.guide: str = (build.HERE / "google-cloud" / "README.md").read_text(encoding="utf-8")

    def test_has_every_section_google_requires(self) -> None:
        self.assertEqual(list(self.SECTIONS), re.findall(r"(?m)^## (.+)$", self.guide))

    def test_installs_with_every_value_the_deployer_collects(self) -> None:
        schema: str = (build.HERE / "google-cloud" / "schema.yaml").read_text(encoding="utf-8")
        properties: str = schema.split("\nproperties:\n", 1)[1].split("\nrequired:", 1)[0]
        keys: List[str] = re.findall(r"(?m)^  ([\w.]+):$", properties)
        self.assertIn("enterpriseMarketplace.googleCloud.reportingSecret", keys)

        for key in keys:
            if key in ("name", "namespace"):
                continue  # The release's own name and namespace, below.

            self.assertIn(f"--set {key}=", self.guide, key)

        self.assertIn('helm template "$APP_INSTANCE_NAME"', self.guide)
        self.assertIn('--namespace "$NAMESPACE"', self.guide)

    def test_pins_every_image_the_listing_ships_to_its_digest(self) -> None:
        self.assertIn("image_summary.fully_qualified_digest", self.guide)

        for key, image in build.load_json(build.HERE / "images.json")["images"].items():
            # The primary image at the root of the app's path, every other one beneath it.
            path: str = "$REGISTRY" if key == "app" else f"$REGISTRY/{image['name']}"
            self.assertIn(f'digest "{path}"', self.guide, key)
            self.assertIn(f"--set image.overrides.{key}=", self.guide, key)


# --- The Kubernetes agent's Amazon EKS add-on -------------------------------------------

# The JSON Schema versions Amazon EKS takes for an add-on's configuration schema (AWS
# Marketplace Seller Guide, "Schema requirements"), in the form their meta-schemas name
# themselves. Draft 2020-12, the agent chart's own, is not one of them.
EKS_SCHEMA_VERSIONS = {
    "json-schema.org/draft-04/schema",
    "json-schema.org/draft-06/schema",
    "json-schema.org/draft-07/schema",
    "json-schema.org/draft/2019-09/schema",
}

# What the add-on's configuration schema may say: these validation keywords, which
# schema_errors() below checks in full, and annotations.
VALIDATION_KEYWORDS = {
    "type",
    "enum",
    "properties",
    "additionalProperties",
    "pattern",
    "minLength",
    "maxLength",
}
ANNOTATIONS = {"$schema", "title", "description", "default", "examples", "$comment"}

# A schema property AWS refuses as a place for a secret (INVALID_HELM_SENSITIVE_CONFIG):
# a buyer passes the name of a Secret they created, never the key itself.
SENSITIVE_NAME = re.compile(
    r"password|passwd|token|api[-_]?key|private[-_]?key|certificate|credential|license|secret",
    re.IGNORECASE,
)
CAMEL_CASE = re.compile(r"^[a-z][a-zA-Z0-9]*$")


def json_type_of(value: Any, name: str) -> bool:
    if name == "object":
        return isinstance(value, dict)
    if name == "array":
        return isinstance(value, list)
    if name == "string":
        return isinstance(value, str)
    if name == "boolean":
        return isinstance(value, bool)
    if name == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if name == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if name == "null":
        return value is None
    raise ValueError(f"Unknown JSON type {name}")


def schema_errors(schema: Dict[str, Any], value: Any, where: str = "") -> List[str]:
    """What Amazon EKS's validator would refuse in a configuration, for VALIDATION_KEYWORDS."""
    if "type" in schema:
        types = schema["type"] if isinstance(schema["type"], list) else [schema["type"]]

        if not any(json_type_of(value, name) for name in types):
            return [f"{where or '/'}: {value!r} is not {types}"]

    errors: List[str] = []

    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{where}: {value!r} is not one of {schema['enum']}")

    if isinstance(value, str):
        if "pattern" in schema and not re.search(schema["pattern"], value):
            errors.append(f"{where}: {value!r} does not match {schema['pattern']}")
        if len(value) > schema.get("maxLength", len(value)):
            errors.append(f"{where}: longer than {schema['maxLength']}")
        if len(value) < schema.get("minLength", 0):
            errors.append(f"{where}: shorter than {schema['minLength']}")

    if isinstance(value, dict):
        properties: Dict[str, Any] = schema.get("properties", {})

        for key, item in value.items():
            if key in properties:
                errors.extend(schema_errors(properties[key], item, f"{where}/{key}"))
            elif schema.get("additionalProperties", True) is False:
                errors.append(f"{where}/{key}: not a configuration value of the add-on")
            elif isinstance(schema.get("additionalProperties"), dict):
                errors.extend(
                    schema_errors(schema["additionalProperties"], item, f"{where}/{key}")
                )

    return errors


def subschemas(schema: Dict[str, Any], path: Tuple[str, ...] = ()) -> List[Tuple[Tuple[str, ...], Dict[str, Any]]]:
    """Every schema in the tree, by the values path it describes ("*" for additionalProperties)."""
    found = [(path, schema)]

    for key, child in schema.get("properties", {}).items():
        found.extend(subschemas(child, path + (key,)))

    if isinstance(schema.get("additionalProperties"), dict):
        found.extend(subschemas(schema["additionalProperties"], path + ("*",)))

    return found


class EksAddonConfigurationSchemaTest(unittest.TestCase):
    def schema(self) -> Dict[str, Any]:
        return build.load_json(build.EKS_ADDON_DIR / "configuration-schema.json")

    def chart_schema(self) -> Dict[str, Any]:
        return build.load_json(build.AGENT_CHART / "values.schema.json")

    def test_uses_a_json_schema_version_eks_takes(self) -> None:
        version: str = self.schema()["$schema"]
        normalized: str = re.sub(r"^https?://", "", version).rstrip("#")

        self.assertIn(normalized, EKS_SCHEMA_VERSIONS)

    def test_says_only_what_the_validator_here_checks(self) -> None:
        for path, schema in subschemas(self.schema()):
            unknown = set(schema) - VALIDATION_KEYWORDS - ANNOTATIONS
            self.assertEqual(unknown, set(), ".".join(path))

    def test_describes_every_value_for_the_eks_console(self) -> None:
        for path, schema in subschemas(self.schema()):
            if path and path[-1] == "*":
                continue

            self.assertTrue(schema.get("description", "").strip(), ".".join(path) or "root")

    def test_names_every_value_in_camel_case(self) -> None:
        for path, _ in subschemas(self.schema()):
            for key in path:
                if key != "*":
                    self.assertRegex(key, CAMEL_CASE, ".".join(path))

    def test_takes_no_secret_only_the_name_of_a_secret(self) -> None:
        for path, _ in subschemas(self.schema()):
            for key in path:
                if key == "*" or key.endswith("SecretName"):
                    continue

                self.assertIsNone(SENSITIVE_NAME.search(key), ".".join(path))

        self.assertEqual(
            schema_errors(self.schema(), {"oneuptime": {"apiKey": "f0b3c3c4-key"}}),
            ["/oneuptime/apiKey: not a configuration value of the add-on"],
        )

    def test_takes_nothing_it_does_not_name(self) -> None:
        for path, schema in subschemas(self.schema()):
            if schema.get("type") == "object" and path[-1:] != ("labels",):
                self.assertIs(schema.get("additionalProperties"), False, ".".join(path) or "root")

        # Nor what a buyer must leave to EKS and the listing: the images, and the cluster's
        # name, which EKS fills in itself.
        for value in (
            {"clusterName": "prod"},
            {"image": {"repository": "otel/opentelemetry-collector-contrib"}},
            {"profiling": {"enabled": True}},
            {"debug": {"enabled": True}},
        ):
            self.assertNotEqual(schema_errors(self.schema(), value), [], value)

    def test_every_value_is_one_the_agent_chart_takes(self) -> None:
        chart: Dict[str, Any] = self.chart_schema()

        for path, schema in subschemas(self.schema()):
            if not path or "*" in path:
                continue

            node: Dict[str, Any] = chart

            for key in path:
                self.assertIn(key, node.get("properties", {}), ".".join(path))
                node = node["properties"][key]

            ours = set(schema["type"] if isinstance(schema["type"], list) else [schema["type"]])
            theirs = set(node["type"] if isinstance(node["type"], list) else [node["type"]])
            self.assertTrue(ours <= theirs, ".".join(path))

            if "enum" in node:
                self.assertTrue(set(schema["enum"]) <= set(node["enum"]), ".".join(path))

    def test_its_examples_are_configurations_eks_takes(self) -> None:
        schema = self.schema()
        self.assertTrue(schema["examples"])

        for example in schema["examples"]:
            self.assertEqual(schema_errors(schema, example), [])

    def test_refuses_what_would_break_the_agent(self) -> None:
        schema = self.schema()

        for value in (
            {"preset": "gke-autopilot"},
            {"preset": ""},
            {"oneuptime": {"url": "oneuptime.com"}},
            {"oneuptime": {"url": "https://oneuptime.com and more"}},
            {"oneuptime": {"existingSecretName": "Oneuptime_Key"}},
            {"oneuptime": {"existingSecretName": ""}},
            {"oneuptime": {"labels": {"team": ["a", "b"]}}},
            {"ebpf": {"enabled": "false"}},
            # Cost is true, false or auto: the chart refuses anything else.
            {"cost": {"enabled": "yes"}},
            {"cost": {"enabled": 1}},
            # So is nodes/proxy, written as JSON writes it: no "false" or "no".
            {"kubeletstats": {"nodesProxy": "no"}},
            {"kubeletstats": {"nodesProxy": "false"}},
            {"kubeletstats": {"nodesProxy": 0}},
            # The rest of the kubelet's settings stay the chart's.
            {"kubeletstats": {"volumeMetrics": {"enabled": False}}},
            {"kubeletstats": {"utilizationMetrics": {"enabled": False}}},
        ):
            self.assertNotEqual(schema_errors(schema, value), [], value)

        for value in (
            {},
            {"oneuptime": {"url": "http://oneuptime.internal:3000/"}},
            {"oneuptime": {"labels": {"env": "prod", "tier": 1, "pci": True}}},
            {"preset": "eks-fargate", "ebpf": {"enabled": False}},
            # Cost is on by default (auto) with EC2 nodes, off on Fargate.
            {"cost": {"enabled": "auto"}},
            {"cost": {"enabled": False}},
            {"preset": "eks-fargate", "cost": {"enabled": True}},
            # nodes/proxy dropped once every node runs 1.33 or later (#9928).
            {"kubeletstats": {"nodesProxy": False}},
            {"kubeletstats": {"nodesProxy": True}},
            {"kubeletstats": {"nodesProxy": "auto"}},
            {"kubeletstats": {}},
        ):
            self.assertEqual(schema_errors(schema, value), [], value)

    def test_leaves_cost_to_the_chart_by_default(self) -> None:
        cost: Dict[str, Any] = self.schema()["properties"]["cost"]["properties"]["enabled"]

        # auto: the chart turns cost on with EC2 nodes and off on Fargate.
        self.assertEqual(cost["default"], "auto")
        self.assertIn("eks-fargate", cost["description"])

    def test_lets_a_buyer_drop_nodes_proxy_and_leaves_it_to_the_chart_by_default(self) -> None:
        # #9928: an EKS 1.34 or 1.35 cluster whose nodes all run 1.33 or later
        # keeps nodes/proxy, and fails CIS 5.1.10, unless the buyer can set this.
        kubelet: Dict[str, Any] = self.schema()["properties"]["kubeletstats"]
        nodes_proxy: Dict[str, Any] = kubelet["properties"]["nodesProxy"]

        self.assertEqual(list(kubelet["properties"]), ["nodesProxy"])
        self.assertEqual(nodes_proxy["enum"], [True, False, "auto"])
        # auto: the chart grants it while the cluster runs Kubernetes older than 1.36.
        self.assertEqual(nodes_proxy["default"], "auto")
        # The description says when to set it false, and what it costs a node that is older.
        for words in ("1.33", "1.36", "5.1.10", "EKS 1.34 and 1.35", "false: never", "no node, pod, container or volume metrics"):
            self.assertIn(words, nodes_proxy["description"], words)

    def test_offers_dropping_nodes_proxy_as_an_example(self) -> None:
        self.assertIn({"kubeletstats": {"nodesProxy": False}}, self.schema()["examples"])


class EksAddonBuildTest(unittest.TestCase):
    def setUp(self) -> None:
        self.out: Path = Path(tempfile.mkdtemp())
        self.edition: Dict[str, Any] = build.load_json(build.HERE / "editions.json")[build.EKS_ADDON]

    def tearDown(self) -> None:
        shutil.rmtree(self.out, ignore_errors=True)

    def built(self) -> Tuple[List[Dict[str, Any]], Path]:
        plan = build.build(build.EKS_ADDON, "14.0.65", self.out)
        return plan, self.out / "kubernetes-agent"

    def test_is_an_edition_but_not_of_the_oneuptime_chart(self) -> None:
        self.assertIn(build.EKS_ADDON, build.EDITIONS)
        self.assertNotIn(build.EKS_ADDON, build.MARKETPLACES)

    def test_reads_no_api_version_off_the_cluster(self) -> None:
        _, chart = self.built()

        for template in sorted((chart / "templates").rglob("*")):
            if template.is_file():
                self.assertNotIn(
                    ".Capabilities.APIVersions",
                    template.read_text(encoding="utf-8"),
                    template.name,
                )

    def test_its_notes_go_without_the_openshift_preset_check_and_the_upgrade_block_and_keep_everything_else(
        self,
    ) -> None:
        _, chart = self.built()
        notes: str = (chart / "templates" / "NOTES.txt").read_text(encoding="utf-8")
        chart_notes: str = (build.AGENT_CHART / "templates" / "NOTES.txt").read_text(
            encoding="utf-8"
        )

        # The chart's own notes keep both, for every install but the add-on.
        self.assertIn('.Capabilities.APIVersions.Has "security.openshift.io/v1"', chart_notes)
        self.assertIn(".Release.IsUpgrade", chart_notes)
        self.assertNotIn("This cluster is OpenShift", notes)
        self.assertNotIn("OpenShift admits pods later", notes)
        self.assertNotIn(".Release.IsUpgrade", notes)
        self.assertNotIn("Older charts collected them by default.", notes)
        self.assertIn("OneUptime Kubernetes Agent has been installed.", notes)
        self.assertIn("The agent is now collecting:", notes)
        # Only those blocks went: every other line is the chart's.
        upgrade_block: Optional[Tuple[int, int]] = build.upgrade_notes_block(chart_notes)
        self.assertIsNotNone(upgrade_block)
        taken_out: str = (
            build.OPENSHIFT_NOTES_BLOCK.search(chart_notes).group(0)
            + chart_notes[upgrade_block[0] : upgrade_block[1]]
        )
        removed: List[str] = [
            line for line in chart_notes.split("\n") if line not in notes.split("\n")
        ]
        self.assertTrue(removed)
        self.assertTrue(all(line in taken_out for line in removed))

    def test_refuses_notes_whose_openshift_check_it_cannot_find(self) -> None:
        chart: Path = self.out / "chart"
        (chart / "templates").mkdir(parents=True)
        (chart / "templates" / "NOTES.txt").write_text("Installed.\n", encoding="utf-8")

        with self.assertRaises(ValueError):
            build.remove_openshift_notes(chart)

    def write_notes(self, text: str) -> Path:
        chart: Path = self.out / "chart"
        (chart / "templates").mkdir(parents=True)
        (chart / "templates" / "NOTES.txt").write_text(text, encoding="utf-8")
        return chart

    def test_takes_the_whole_upgrade_block_out_with_the_blocks_inside_it(self) -> None:
        chart: Path = self.write_notes(
            "Installed.\n"
            "{{- /*\nWhat an upgrade is told.\n*/}}\n"
            '{{- if and .Release.IsUpgrade (eq "a" "a") }}\n'
            "{{- if .Values.a }}\n"
            "A:{{ range .Values.list }} {{ . }}{{ end }}\n"
            "{{- else if .Values.b }}\n"
            "B\n"
            "{{- end }}\n"
            "{{- with .Values.c }}\n"
            "C\n"
            "{{- end }}\n"
            "{{- end }}\n"
            "{{- if .Values.d }}\n"
            "D\n"
            "{{- end }}\n"
        )

        build.remove_upgrade_notes(chart)

        self.assertEqual(
            "Installed.\n{{- if .Values.d }}\nD\n{{- end }}\n",
            (chart / "templates" / "NOTES.txt").read_text(encoding="utf-8"),
        )

    def test_leaves_the_notes_of_a_chart_from_before_the_upgrade_block_as_they_are(
        self,
    ) -> None:
        text: str = "Installed.\n{{- if .Values.debug.enabled }}\nDebug.\n{{- end }}\n"
        chart: Path = self.write_notes(text)

        build.remove_upgrade_notes(chart)

        self.assertEqual(text, (chart / "templates" / "NOTES.txt").read_text(encoding="utf-8"))

    def test_refuses_notes_that_tell_an_upgrade_in_a_block_it_cannot_find(self) -> None:
        chart: Path = self.write_notes("Installed.\n{{ if .Release.IsUpgrade }}Upgraded.{{ end }}\n")

        with self.assertRaises(ValueError):
            build.remove_upgrade_notes(chart)

    def test_refuses_an_upgrade_block_that_never_ends(self) -> None:
        chart: Path = self.write_notes(
            "Installed.\n{{- if and .Release.IsUpgrade true }}\n{{- if .Values.a }}\nA\n{{- end }}\n"
        )

        with self.assertRaises(ValueError):
            build.remove_upgrade_notes(chart)

    def test_names_no_release_object_but_its_name_and_namespace(self) -> None:
        _, chart = self.built()

        for template in sorted((chart / "templates").rglob("*")):
            if template.is_file():
                self.assertIsNone(
                    build.EKS_RELEASE_OBJECT.search(template.read_text(encoding="utf-8")),
                    template.name,
                )

    def test_refuses_a_template_that_names_a_release_object_eks_does_not_fill_in(
        self,
    ) -> None:
        chart: Path = self.out / "chart"
        (chart / "templates").mkdir(parents=True)
        (chart / "templates" / "configmap.yaml").write_text(
            'name: {{ .Release.Name }}\nnamespace: {{ .Release.Namespace }}\nrevision: "{{ .Release.Revision }}"\n',
            encoding="utf-8",
        )

        with self.assertRaises(ValueError):
            build.refuse_release_objects(chart)

    def test_takes_a_template_that_names_only_the_release_name_and_namespace(self) -> None:
        chart: Path = self.out / "chart"
        (chart / "templates").mkdir(parents=True)
        (chart / "templates" / "configmap.yaml").write_text(
            "name: {{ .Release.Name }}\nnamespace: {{ .Release.Namespace }}\n",
            encoding="utf-8",
        )

        build.refuse_release_objects(chart)

    def test_refuses_a_template_that_reads_an_api_version(self) -> None:
        chart: Path = self.out / "chart"
        (chart / "templates").mkdir(parents=True)
        (chart / "templates" / "service.yaml").write_text(
            '{{- if .Capabilities.APIVersions.Has "v1" }}kind: Service{{- end }}\n',
            encoding="utf-8",
        )

        with self.assertRaises(ValueError):
            build.refuse_api_version_reads(chart)

    def test_calls_no_lookup_against_the_cluster(self) -> None:
        _, chart = self.built()

        for template in sorted((chart / "templates").rglob("*")):
            if template.is_file():
                self.assertIsNone(
                    build.LOOKUP_WORD.search(template.read_text(encoding="utf-8")),
                    template.name,
                )

    def test_refuses_a_template_that_calls_lookup(self) -> None:
        chart: Path = self.out / "chart"
        (chart / "templates").mkdir(parents=True)
        (chart / "templates" / "role.yaml").write_text(
            '{{- if lookup "v1" "Namespace" "" "default" }}kind: Role{{- end }}\n',
            encoding="utf-8",
        )

        with self.assertRaises(ValueError):
            build.refuse_lookup_calls(chart)

    def test_ships_every_image_from_the_add_on_products_repositories(self) -> None:
        plan, _ = self.built()
        targets = {entry["key"]: entry["target"] for entry in plan}
        registry: str = self.edition["registry"]

        self.assertEqual(
            sorted(targets),
            sorted(["collector", "ebpf", "kubeStateMetrics", "opencost", "prometheus", "agent"]),
        )

        for entry in plan:
            self.assertTrue(entry["target"].startswith(f"{registry}/"), entry["key"])
            self.assertNotIn(":latest", entry["target"])

        # OneUptime's image at the release, not at the moving tag the chart runs.
        self.assertEqual(targets["agent"], f"{registry}/agent:14.0.65")
        self.assertEqual(
            {entry["source"] for entry in plan if entry["key"] == "agent"},
            {"docker.io/oneuptime/agent:14.0.65"},
        )

    def test_ships_the_agent_once_for_the_log_tailer_the_cost_poller_and_the_ai_agent(self) -> None:
        plan, _ = self.built()
        [agent] = [entry for entry in plan if entry["key"] == "agent"]

        self.assertEqual(agent["values"], ["logs.api.image", "cost.agent.image", "aiAgent.image"])
        targets: List[str] = [entry["target"] for entry in plan]
        self.assertEqual(len(targets), len(set(targets)))

    def test_names_each_repository_as_images_json_does(self) -> None:
        # aws_catalog.py add-repositories creates the repositories images.json names: the
        # edition built from this repository's chart must push to those and no others.
        plan, _ = self.built()
        addon = build.load_json(build.EKS_ADDON_DIR / "images.json")["images"]
        registry: str = self.edition["registry"]

        self.assertEqual(
            {build.split_reference(entry["target"])[0] for entry in plan},
            {f"{registry}/{image['name']}" for image in addon.values()},
        )

    def test_gives_the_agent_the_repository_named_after_the_image_the_chart_refuses_no_other(
        self,
    ) -> None:
        # The agent chart refuses to run the removed Node images as the agent, by the
        # repository's name (deployment-logs-api.yaml, deployment-cost-agent.yaml, ai-agent.yaml).
        plan, _ = self.built()
        [agent] = [entry for entry in plan if entry["key"] == "agent"]
        repository: str = build.split_reference(agent["target"])[0]

        for removed in ("kubernetes-log-tailer", "kubernetes-cost-agent", "kubernetes-ai-agent"):
            self.assertFalse(repository.endswith(f"/{removed}"), removed)

        self.assertTrue(repository.endswith("/agent"))

    def test_ships_a_release_from_before_the_agent_with_its_node_images_as_before(self) -> None:
        # 18.7.0's chart, which the Marketplace Release workflow builds the add-on from until a
        # release with the agent ships, runs a Node image under each path: each keeps the
        # repository named after it, which the add-on product has had since its first version.
        values = build.ValuesEditor((build.AGENT_CHART / "values.yaml").read_text())
        values.set(["logs", "api", "image", "repository"], "oneuptime/kubernetes-log-tailer")
        values.set(["cost", "agent", "image", "repository"], "oneuptime/kubernetes-cost-agent")
        values.set(["aiAgent", "image", "repository"], "oneuptime/kubernetes-ai-agent")
        registry: str = self.edition["registry"]

        plan = build.plan_addon_images("18.7.0", self.edition, values)
        by_key = {entry["key"]: entry for entry in plan}

        self.assertNotIn("agent", by_key)

        for key, path in (
            ("kubernetes-log-tailer", "logs.api.image"),
            ("kubernetes-cost-agent", "cost.agent.image"),
            ("kubernetes-ai-agent", "aiAgent.image"),
        ):
            self.assertEqual(by_key[key]["source"], f"docker.io/oneuptime/{key}:18.7.0")
            self.assertEqual(by_key[key]["target"], f"{registry}/{key}:18.7.0")
            self.assertEqual(by_key[key]["values"], [path])

    def test_refuses_two_images_for_one_repository(self) -> None:
        values = build.ValuesEditor((build.AGENT_CHART / "values.yaml").read_text())
        values.set(["cost", "agent", "image", "repository"], "registry.example.com/mirror/agent")

        with self.assertRaises(ValueError) as raised:
            build.plan_addon_images("14.0.65", self.edition, values)

        self.assertIn("agent:14.0.65", str(raised.exception))

    def test_takes_each_third_party_image_at_the_version_the_agent_chart_pins(self) -> None:
        plan, _ = self.built()
        chart = build.ValuesEditor((build.AGENT_CHART / "values.yaml").read_text())

        for entry in plan:
            if entry["key"] == "agent":
                continue

            for values_path in entry["values"]:
                path = values_path.split(".")
                repository: str = chart.get_value(path + ["repository"])
                tag: str = chart.get_value(path + ["tag"])
                self.assertEqual(entry["source"], f"{build.docker_reference(repository)}:{tag}")
                self.assertTrue(entry["target"].endswith(f":{tag}"))

    def test_names_repositories_the_enterprise_product_does_not_use(self) -> None:
        addon = build.load_json(build.EKS_ADDON_DIR / "images.json")["images"]
        enterprise = build.load_json(build.HERE / "images.json")["images"]
        names = [image["name"] for image in addon.values()]

        self.assertEqual(len(names), len(set(names)))
        # "oneuptime" is the Enterprise chart's repository; "kubernetes-agent" is the add-on's.
        taken = {image["name"] for image in enterprise.values()} | {"oneuptime", "kubernetes-agent"}
        self.assertEqual(set(names) & taken, set())

    def test_writes_every_image_out_in_values_yaml_registry_and_all(self) -> None:
        plan, chart = self.built()
        values = build.ValuesEditor((chart / "values.yaml").read_text())

        for entry in plan:
            repository, tag = build.split_reference(entry["target"])

            for values_path in entry["values"]:
                path = values_path.split(".")
                self.assertEqual(values.get_value(path + ["repository"]), repository)
                self.assertEqual(values.get_value(path + ["tag"]), tag)

        text: str = (chart / "values.yaml").read_text()

        for outside in (
            "repository: otel/",
            "repository: oneuptime/",
            "repository: registry.k8s.io",
            "repository: ghcr.io",
            "repository: quay.io",
            "repository: nicolaka/",
        ):
            self.assertNotIn(outside, text)

    def test_offers_no_profiler_and_no_debug_sidecar_and_ships_neither_image(self) -> None:
        _, chart = self.built()
        values = build.ValuesEditor((chart / "values.yaml").read_text())

        for feature in ("profiling", "debug"):
            self.assertEqual(values.get_value([feature, "enabled"]), "false")

            with self.assertRaises(KeyError):
                values.get_scalar([feature, "image"])

    def test_sets_the_add_ons_defaults(self) -> None:
        _, chart = self.built()
        values = build.ValuesEditor((chart / "values.yaml").read_text())

        self.assertEqual(values.get_value(["oneuptime", "url"]), "https://oneuptime.com")
        self.assertEqual(
            values.get_value(["oneuptime", "existingSecretName"]), "oneuptime-ingestion-key"
        )
        # No key in values: the chart would refuse it next to existingSecretName.
        self.assertEqual(values.get_value(["oneuptime", "apiKey"]), "")
        self.assertEqual(values.get_value(["fullnameOverride"]), "kubernetes-agent")
        self.assertEqual(values.get_value(["preset"]), "standard")
        self.assertEqual(values.get_value(["clusterName"]), "set-by-amazon-eks")
        # The agent's role says it is the add-on, for the Compliance page (#9928).
        self.assertEqual(values.get_value(["installedAs"]), "aws-eks-addon")
        self.assertEqual(values.get_value(["ebpf", "enabled"]), "true")
        self.assertEqual(values.get_value(["aiAgent", "enabled"]), "true")
        self.assertEqual(values.get_value(["cost", "enabled"]), "auto")
        self.assertEqual(values.get_value(["chartDefaultsVersion"]), "14.0.65")

    def test_its_configuration_schema_says_what_values_yaml_does(self) -> None:
        _, chart = self.built()
        values = build.ValuesEditor((chart / "values.yaml").read_text())
        schema = build.load_json(chart / build.EKS_CONFIGURATION_SCHEMA)

        for path, node in subschemas(schema):
            if "default" not in node or not path or "*" in path:
                continue

            default = node["default"]
            written = default if isinstance(default, str) else json.dumps(default)
            self.assertEqual(values.get_value(list(path)), written, ".".join(path))

    def test_ships_the_configuration_schema_beside_chart_yaml(self) -> None:
        _, chart = self.built()

        self.assertEqual(
            (chart / build.EKS_CONFIGURATION_SCHEMA).read_text(),
            (build.EKS_ADDON_DIR / "configuration-schema.json").read_text(),
        )

    def test_opens_the_charts_own_schema_at_its_root_for_eks_alone(self) -> None:
        _, chart = self.built()
        schema = build.load_json(chart / "values.schema.json")
        public = build.load_json(build.AGENT_CHART / "values.schema.json")

        self.assertIs(public["additionalProperties"], False)
        self.assertIs(schema["additionalProperties"], True)
        self.assertIn("k8version", schema["$comment"])
        # Everything below the root is the chart's, word for word.
        self.assertEqual(schema["properties"], public["properties"])
        self.assertEqual(schema["required"], public["required"])

    def test_ships_the_chart_at_the_release_without_tests_or_scripts(self) -> None:
        _, chart = self.built()
        chart_yaml: str = (chart / "Chart.yaml").read_text()

        self.assertIn("\nversion: 14.0.65\n", chart_yaml)
        self.assertIn('\nappVersion: "14.0.65"\n', chart_yaml)
        self.assertIn("\nname: kubernetes-agent\n", chart_yaml)
        self.assertNotIn("dependencies:", chart_yaml)
        self.assertFalse((chart / "tests").exists())
        self.assertFalse((chart / "troubleshoot.sh").exists())
        self.assertFalse((chart / "charts").exists())

    def test_writes_the_plan_for_the_mirror(self) -> None:
        self.built()
        plan = json.loads((self.out / "images.json").read_text())

        self.assertEqual(plan["marketplace"], build.EKS_ADDON)
        self.assertEqual(plan["version"], "14.0.65")
        # Five third-party images, and the agent, once for its three values paths.
        self.assertEqual(len(plan["images"]), 6)

    def test_leaves_the_agent_chart_alone(self) -> None:
        before = {
            name: (build.AGENT_CHART / name).read_bytes()
            for name in ("values.yaml", "Chart.yaml", "values.schema.json")
        }
        self.built()

        for name, content in before.items():
            self.assertEqual((build.AGENT_CHART / name).read_bytes(), content, name)

    def test_refuses_a_release_from_before_the_add_on(self) -> None:
        old_chart: Path = self.out / "old-agent-chart"
        shutil.copytree(build.AGENT_CHART, old_chart)
        values: Path = old_chart / "values.yaml"
        values.write_text(
            "\n".join(
                line
                for line in values.read_text().split("\n")
                if not line.startswith("  existingSecretName:")
            )
        )

        with mock.patch.object(build, "AGENT_CHART", old_chart):
            with self.assertRaises(ValueError) as raised:
                build.build(build.EKS_ADDON, "14.0.65", self.out / "edition")

        self.assertIn(build.EKS_ADDON_PREDATES, str(raised.exception))

    def test_refuses_an_image_the_agent_chart_does_not_pin(self) -> None:
        values = build.ValuesEditor((build.AGENT_CHART / "values.yaml").read_text())
        values.set(["image", "tag"], "")

        with self.assertRaises(ValueError):
            build.plan_addon_images("14.0.65", self.edition, values)


if __name__ == "__main__":
    unittest.main()
