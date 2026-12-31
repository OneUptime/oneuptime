# Forsyningskædesikkerhed

Tjek det, du installerer, før det kører: hver OneUptime-udgivelse signerer sine images og sit Helm-chart og offentliggør, hvad hvert image indeholder, og hvilke sårbarheder der kendes i det. Tjek dem på en maskine, der når internettet, før noget bringes over i et air-gapped netværk.

:::cards
- [Imagesignaturer](#verificér-et-images-signatur): Sigstore cosign, knyttet til OneUptimes udgivelsesarbejdsgang.
- [Chartets signatur](#verificér-chartets-signatur): OneUptimes nøgle, tjekket med `helm verify`.
- [SBOM'er og herkomst](#læs-et-images-sbom-og-herkomst): Hvad hvert image indeholder, og hvordan det blev bygget.
- [Sårbarhedsrapporter](#sårbarhedsrapporter): Hvad der var kendt i hvert image den dag, det blev udgivet.
:::

## Hvad hver udgivelse offentliggør

| Hvad | Hvor | Sådan tjekker du det |
| --- | --- | --- |
| En signatur til hvert image, Community og Enterprise Edition, på Docker Hub og GitHub Container Registry | Ved siden af hvert image i registryet | `cosign verify` |
| Helm-chartet, signeret med OneUptimes nøgle | Chart-repositoryet, med dets `.prov`-fil | `helm verify` |
| En SPDX SBOM og en SLSA-herkomstattestering på hvert image | Inde i hvert images manifest i registryet | `docker buildx imagetools inspect` |
| En CycloneDX SBOM til hvert image og hver arkitektur | Udgivelsen på [GitHub](https://github.com/OneUptime/oneuptime/releases) | Læs den, eller indlæs den i et værktøj som Dependency-Track |
| En Grype-sårbarhedsrapport til hver af de SBOM'er og et resumé efter alvorlighed | Udgivelsen på GitHub | Læs den |

## Verificér et images signatur

Hvert image er signeret med [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) uden nøgle: signeringscertifikatet navngiver OneUptimes udgivelsesarbejdsgang, som GitHub går i god for, og signaturen registreres i Sigstores offentlige gennemsigtighedslog. Der er ingen nøgle at hente.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Den udskriver den verificerede signatur og afslutter med `0`; ethvert andet image, eller et, der er ændret efter signeringen, fejler. Den samme kommando tjekker `ghcr.io/oneuptime/app`, Enterprise Editions `enterprise-14.0.102`-tags og hvert andet image. Imaget til hver platform er signeret ligesom multiplatformsindekset, så et image, der er gemt til én platform, som `air-gap.sh save` gemmer dem, også verificeres ud fra sin digest.

## Verificér chartets signatur

Hver udgivelse signerer chartet med OneUptimes nøgle, hvis fingeraftryk er `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importér nøglen

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Tjek, at `gpg --list-keys` viser fingeraftrykket ovenfor.

### Verificér chartet

`air-gap.sh save` lægger chartet og dets `.prov`-fil side om side i pakkens mappe `chart`:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Den udskriver signeringsnøglen og chartets hash og fejler, hvis chartet er blevet ændret.
:::

## Læs et images SBOM og herkomst

Hvert image har en SPDX SBOM og en SLSA-herkomstattestering, skrevet, da det blev bygget:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Hver udgivelse på GitHub vedhæfter også en CycloneDX SBOM til hvert image og hver arkitektur, navngivet som `app-14.0.102-linux-amd64.cdx.json`, så du kan læse, hvad et image indeholder, uden at nå et registry.

## Sårbarhedsrapporter

Hver udgivelse på GitHub vedhæfter en Grype-rapport til hver CycloneDX SBOM, navngivet som `app-14.0.102-linux-amd64.grype.json`, og `vulnerability-summary.md`, som tæller hvert images fund efter alvorlighed. De viser, hvad der var kendt den dag, udgivelsen kom ud. For at se, hvad der er kendt i dag, scanner du den samme SBOM igen med din egen scanner, for eksempel:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Sikkerhedsrettelser leveres i nye udgivelser. OneUptime offentliggør sine sikkerhedsmeddelelser på [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), og [opdateringstjekket](/docs/self-hosted/update-checks) giver dine masteradministratorer besked, når en af dem berører den version, du kører.

En scanning af imaget `oneuptime/browser-runner` kan også vise sårbarheder, som en nyere Firefox eller Chromium retter. [Syntetiske monitorer](/docs/monitor/synthetic-monitor) kører i disse browsere, som følger med Playwright: OneUptime kan først levere en nyere, når Playwright har den, ofte uger efter at Mozilla eller Google udgiver deres, og gør det så i sin næste udgivelse. Browserne åbner kun det, som dine egne syntetiske monitorer besøger. På Kubernetes kan en sonde uden syntetiske monitorer undvære imaget: sæt `probes.<name>.browserRunner.enabled` til `false` i dine Helm-værdier.

## Tjek en pakke, efter den er bragt over

`air-gap.sh push` tjekker hver fil i en pakke mod dens `SHA256SUMS`, før det pusher noget, så en fil, der er ændret på vejen over, bliver fanget. Sådan tjekker du i hånden:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Næste trin

:::cards
- [Air-gapped installation](/docs/installation/air-gapped): Bring en udgivelse ind i et netværk uden internet.
- [Hærdningsvejledning](/docs/self-hosted/hardening): Lås installationen ned til et reguleret netværk.
- [NIST SP 800-53-mapping](/docs/self-hosted/nist-800-53): Hvad OneUptime dækker, og hvad der forbliver dit ansvar.
:::
