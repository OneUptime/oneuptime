# Beveiliging van de toeleveringsketen

Controleer wat u installeert voordat het draait: elke release van OneUptime ondertekent de images en de Helm-chart, en publiceert wat elke image bevat en welke kwetsbaarheden erin bekend zijn. Controleer ze op een machine met internettoegang, voordat er iets een air-gapped netwerk in gaat.

:::cards
- [Handtekeningen van images](#de-handtekening-van-een-image-controleren): Sigstore cosign, gekoppeld aan de releaseworkflow van OneUptime.
- [Handtekening van de chart](#de-handtekening-van-de-chart-controleren): De sleutel van OneUptime, gecontroleerd met `helm verify`.
- [SBOM's en herkomst](#de-sbom-en-herkomst-van-een-image-lezen): Wat elke image bevat, en hoe die is gebouwd.
- [Kwetsbaarheidsrapporten](#kwetsbaarheidsrapporten): Wat er in elke image bekend was op de dag dat die uitkwam.
:::

## Wat elke release publiceert

| Wat | Waar | Hoe u het controleert |
| --- | --- | --- |
| Een handtekening voor elke image, Community en Enterprise Edition, op Docker Hub en in de GitHub Container Registry | Naast elke image in de registry | `cosign verify` |
| De Helm-chart, ondertekend met de sleutel van OneUptime | De chartrepository, met het bijbehorende `.prov`-bestand | `helm verify` |
| Een SPDX-SBOM en een SLSA-herkomstattestatie op elke image | In het manifest van elke image in de registry | `docker buildx imagetools inspect` |
| Een CycloneDX-SBOM voor elke image en architectuur | De release op [GitHub](https://github.com/OneUptime/oneuptime/releases) | Lees die, of laad die in een tool zoals Dependency-Track |
| Een Grype-kwetsbaarheidsrapport voor elk van die SBOM's, en een samenvatting per ernstniveau | De release op GitHub | Lees het |

## De handtekening van een image controleren

Elke image is sleutelloos ondertekend met [cosign](https://docs.sigstore.dev/cosign/system_config/installation/): het ondertekeningscertificaat noemt de releaseworkflow van OneUptime, waarvoor GitHub instaat, en de handtekening wordt vastgelegd in het openbare transparantielogboek van Sigstore. Er is geen sleutel om te downloaden.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

De opdracht toont de geverifieerde handtekening en eindigt met `0`; elke andere image, of een image die na het ondertekenen is gewijzigd, faalt. Dezelfde opdracht controleert `ghcr.io/oneuptime/app`, de tags `enterprise-14.0.102` van de Enterprise Edition en elke andere image. De image van elk platform is ondertekend, net als de multi-platformindex, zodat ook een image die voor één platform is opgeslagen, zoals `air-gap.sh save` ze opslaat, via zijn digest te controleren is.

## De handtekening van de chart controleren

Elke release ondertekent de chart met de sleutel van OneUptime, met de vingerafdruk `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### De sleutel importeren

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Controleer of `gpg --list-keys` de vingerafdruk hierboven toont.

### De chart controleren

`air-gap.sh save` bewaart de chart en het bijbehorende `.prov`-bestand naast elkaar in de map `chart` van de bundel:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

De opdracht toont de ondertekeningssleutel en de hash van de chart, en faalt als de chart is gewijzigd.
:::

## De SBOM en herkomst van een image lezen

Elke image bevat een SPDX-SBOM en een SLSA-herkomstattestatie, geschreven toen de image werd gebouwd:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Elke release op GitHub voegt ook een CycloneDX-SBOM toe voor elke image en architectuur, met een naam zoals `app-14.0.102-linux-amd64.cdx.json`, zodat u kunt lezen wat een image bevat zonder een registry te bereiken.

## Kwetsbaarheidsrapporten

Elke release op GitHub voegt voor elke CycloneDX-SBOM een Grype-rapport toe, met een naam zoals `app-14.0.102-linux-amd64.grype.json`, en het bestand `vulnerability-summary.md`, dat de bevindingen van elke image per ernstniveau telt. Ze tonen wat er bekend was op de dag dat de release uitkwam. Om te zien wat er vandaag bekend is, scant u dezelfde SBOM opnieuw met uw eigen scanner, bijvoorbeeld:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Beveiligingsfixes komen met nieuwe releases. OneUptime publiceert zijn beveiligingsadviezen op [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), en de [updatecontrole](/docs/self-hosted/update-checks) laat uw hoofdbeheerders weten wanneer er een de versie raakt die u draait.

Een scan van de image `oneuptime/browser-runner` kan ook kwetsbaarheden tonen die een nieuwere Firefox of Chromium verhelpt. [Synthetische monitoren](/docs/monitor/synthetic-monitor) draaien in deze browsers, die met Playwright meekomen: OneUptime kan pas een nieuwere leveren als Playwright die heeft, vaak weken nadat Mozilla of Google de hunne uitbrengen, en doet dat dan in de volgende release. De browsers openen alleen wat uw eigen synthetische monitoren bezoeken. Op Kubernetes kan een sonde zonder synthetische monitoren zonder de image: zet `probes.<name>.browserRunner.enabled` op `false` in uw Helm-waarden.

## Een bundel controleren nadat die is overgebracht

`air-gap.sh push` controleert elk bestand van een bundel tegen de bijbehorende `SHA256SUMS` voordat het iets pusht, zodat een bestand dat onderweg is gewijzigd, wordt opgemerkt. Om met de hand te controleren:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Volgende stappen

:::cards
- [Air-gapped installatie](/docs/installation/air-gapped): Een release meenemen naar een netwerk zonder internet.
- [Hardeningsgids](/docs/self-hosted/hardening): De installatie dichttimmeren voor een gereguleerd netwerk.
- [NIST SP 800-53-mapping](/docs/self-hosted/nist-800-53): Wat OneUptime afdekt, en wat bij u blijft.
:::
