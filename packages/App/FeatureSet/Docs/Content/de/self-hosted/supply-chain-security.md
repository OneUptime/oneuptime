# Lieferkettensicherheit

Prüfen Sie, was Sie installieren, bevor es läuft: Jedes Release von OneUptime signiert seine Images und sein Helm-Chart und veröffentlicht, was jedes Image enthält und welche Schwachstellen darin bekannt sind. Prüfen Sie sie auf einem Rechner mit Internetzugang, bevor etwas in ein abgeschottetes Netzwerk gelangt.

:::cards
- [Signaturen der Images](#die-signatur-eines-images-prüfen): Sigstore cosign, an den Release-Workflow von OneUptime gebunden.
- [Signatur des Charts](#die-signatur-des-charts-prüfen): Der Schlüssel von OneUptime, geprüft mit `helm verify`.
- [SBOMs und Provenienz](#sbom-und-provenienz-eines-images-lesen): Was jedes Image enthält und wie es gebaut wurde.
- [Schwachstellenberichte](#schwachstellenberichte): Was am Tag der Auslieferung in jedem Image bekannt war.
:::

## Was jedes Release veröffentlicht

| Was | Wo | Wie Sie es prüfen |
| --- | --- | --- |
| Eine Signatur für jedes Image, Community und Enterprise Edition, auf Docker Hub und in der GitHub Container Registry | Neben jedem Image in der Registry | `cosign verify` |
| Das Helm-Chart, signiert mit dem Schlüssel von OneUptime | Das Chart-Repository, mit seiner `.prov`-Datei | `helm verify` |
| Eine SPDX-SBOM und eine SLSA-Provenienz-Attestierung an jedem Image | Im Manifest jedes Images in der Registry | `docker buildx imagetools inspect` |
| Eine CycloneDX-SBOM für jedes Image und jede Architektur | Das Release auf [GitHub](https://github.com/OneUptime/oneuptime/releases) | Lesen Sie sie, oder laden Sie sie in ein Werkzeug wie Dependency-Track |
| Ein Grype-Schwachstellenbericht für jede dieser SBOMs und eine Zusammenfassung nach Schweregrad | Das Release auf GitHub | Lesen Sie ihn |

## Die Signatur eines Images prüfen

Jedes Image ist schlüssellos mit [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) signiert: Das Signaturzertifikat nennt den Release-Workflow von OneUptime, für den GitHub bürgt, und die Signatur wird im öffentlichen Transparenzprotokoll von Sigstore festgehalten. Es gibt keinen Schlüssel zum Herunterladen.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Der Befehl gibt die geprüfte Signatur aus und endet mit `0`; jedes andere Image und jedes, das nach dem Signieren verändert wurde, schlägt fehl. Derselbe Befehl prüft `ghcr.io/oneuptime/app`, die Tags `enterprise-14.0.102` der Enterprise Edition und jedes andere Image. Das Image jeder Plattform ist ebenso signiert wie der Multi-Plattform-Index, sodass sich auch ein für eine Plattform gespeichertes Image, wie `air-gap.sh save` sie speichert, über seinen Digest prüfen lässt.

## Die Signatur des Charts prüfen

Jedes Release signiert das Chart mit dem Schlüssel von OneUptime, dessen Fingerabdruck `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697` lautet.

:::steps
### Den Schlüssel importieren

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Prüfen Sie, dass `gpg --list-keys` den Fingerabdruck oben anzeigt.

### Das Chart prüfen

`air-gap.sh save` legt das Chart und seine `.prov`-Datei nebeneinander im Ordner `chart` des Bundles ab:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Der Befehl gibt den Signaturschlüssel und den Hash des Charts aus und schlägt fehl, wenn das Chart verändert wurde.
:::

## SBOM und Provenienz eines Images lesen

Jedes Image trägt eine SPDX-SBOM und eine SLSA-Provenienz-Attestierung, die beim Bauen geschrieben wurden:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Jedes Release auf GitHub hängt außerdem eine CycloneDX-SBOM für jedes Image und jede Architektur an, benannt wie `app-14.0.102-linux-amd64.cdx.json`, sodass Sie lesen können, was ein Image enthält, ohne eine Registry zu erreichen.

## Schwachstellenberichte

Jedes Release auf GitHub hängt für jede CycloneDX-SBOM einen Grype-Bericht an, benannt wie `app-14.0.102-linux-amd64.grype.json`, sowie die Datei `vulnerability-summary.md`, die die Befunde jedes Images nach Schweregrad zählt. Sie zeigen, was am Tag der Auslieferung des Releases bekannt war. Um zu sehen, was heute bekannt ist, scannen Sie dieselbe SBOM erneut mit Ihrem eigenen Scanner, zum Beispiel:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Sicherheitskorrekturen kommen mit neuen Releases. OneUptime veröffentlicht seine Sicherheitshinweise auf [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), und die [Update-Prüfung](/docs/self-hosted/update-checks) teilt Ihren Master-Admins mit, wenn einer die Version betrifft, die Sie betreiben.

Ein Scan des Images `oneuptime/browser-runner` kann außerdem Schwachstellen zeigen, die ein neuerer Firefox oder Chromium behebt. [Synthetische Monitore](/docs/monitor/synthetic-monitor) laufen in diesen Browsern, die mit Playwright kommen: OneUptime kann einen neueren erst ausliefern, wenn Playwright ihn hat, oft Wochen, nachdem Mozilla oder Google ihren veröffentlicht haben, und tut das dann mit dem nächsten Release. Die Browser öffnen nur, was Ihre eigenen synthetischen Monitore besuchen. Auf Kubernetes kommt eine Sonde ohne synthetische Monitore ohne das Image aus: Setzen Sie `probes.<name>.browserRunner.enabled` in Ihren Helm-Values auf `false`.

## Ein Bundle prüfen, nachdem es hinübergebracht wurde

`air-gap.sh push` prüft jede Datei eines Bundles gegen dessen `SHA256SUMS`, bevor es etwas pusht, sodass eine auf dem Weg hinüber veränderte Datei auffällt. Zum Prüfen von Hand:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Nächste Schritte

:::cards
- [Air-Gapped-Installation](/docs/installation/air-gapped): Ein Release in ein Netzwerk ohne Internet bringen.
- [Härtungsleitfaden](/docs/self-hosted/hardening): Die Installation für ein reguliertes Netzwerk absichern.
- [NIST SP 800-53-Zuordnung](/docs/self-hosted/nist-800-53): Was OneUptime abdeckt und was bei Ihnen bleibt.
:::
