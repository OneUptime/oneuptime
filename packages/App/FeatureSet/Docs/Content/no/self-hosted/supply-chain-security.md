# Sikkerhet i forsyningskjeden

Sjekk det du installerer, før det kjører: Hver OneUptime-utgivelse signerer imagene sine og Helm-chartet sitt, og publiserer hva hvert image inneholder og hvilke sårbarheter som er kjent i det. Sjekk dem på en maskin som når internett, før noe krysser over til et air-gapped nettverk.

:::cards
- [Signaturer for images](#verifiser-signaturen-til-et-image): Sigstore cosign, knyttet til OneUptimes utgivelsesarbeidsflyt.
- [Signaturen til chartet](#verifiser-signaturen-til-chartet): OneUptimes nøkkel, sjekket med `helm verify`.
- [SBOM-er og opprinnelse](#les-sbom-en-og-opprinnelsen-til-et-image): Hva hvert image inneholder, og hvordan det ble bygd.
- [Sårbarhetsrapporter](#sårbarhetsrapporter): Hva som var kjent i hvert image den dagen det kom ut.
:::

## Hva hver utgivelse publiserer

| Hva | Hvor | Slik sjekker du det |
| --- | --- | --- |
| En signatur for hvert image, Community og Enterprise Edition, på Docker Hub og GitHub Container Registry | Ved siden av hvert image i registeret | `cosign verify` |
| Helm-chartet, signert med OneUptimes nøkkel | Chart-repositoriet, med `.prov`-filen sin | `helm verify` |
| En attestasjon for SPDX-SBOM og SLSA-opprinnelse på hvert image | Inne i manifestet til hvert image i registeret | `docker buildx imagetools inspect` |
| En CycloneDX-SBOM for hvert image og hver arkitektur | Utgivelsen på [GitHub](https://github.com/OneUptime/oneuptime/releases) | Les den, eller last den inn i et verktøy som Dependency-Track |
| En sårbarhetsrapport fra Grype for hver av disse SBOM-ene, og et sammendrag etter alvorlighetsgrad | Utgivelsen på GitHub | Les den |

## Verifiser signaturen til et image

Hvert image er signert med [cosign](https://docs.sigstore.dev/cosign/system_config/installation/), uten nøkkel: Signeringssertifikatet navngir OneUptimes utgivelsesarbeidsflyt, som GitHub går god for, og signaturen registreres i Sigstores offentlige transparenslogg. Det finnes ingen nøkkel å laste ned.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Den skriver ut den verifiserte signaturen og avslutter med `0`; ethvert annet image, eller et som er endret etter at det ble signert, feiler. Den samme kommandoen sjekker `ghcr.io/oneuptime/app`, Enterprise Editions `enterprise-14.0.102`-tagger og alle andre images. Imaget for hver plattform er signert i tillegg til multiplattformindeksen, så et image som er lagret for én plattform, slik `air-gap.sh save` lagrer dem, verifiseres også med digesten sin.

## Verifiser signaturen til chartet

Hver utgivelse signerer chartet med OneUptimes nøkkel, som har fingeravtrykket `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importer nøkkelen

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Sjekk at `gpg --list-keys` viser fingeravtrykket ovenfor.

### Verifiser chartet

`air-gap.sh save` legger chartet og `.prov`-filen side om side i pakkens `chart`-mappe:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Den skriver ut signeringsnøkkelen og chartets hash, og feiler hvis chartet er endret.
:::

## Les SBOM-en og opprinnelsen til et image

Hvert image har med seg en SPDX-SBOM og en attestasjon for SLSA-opprinnelse, skrevet da det ble bygd:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Hver utgivelse på GitHub legger også ved en CycloneDX-SBOM for hvert image og hver arkitektur, med navn som `app-14.0.102-linux-amd64.cdx.json`, så du kan lese hva et image inneholder uten å nå et register.

## Sårbarhetsrapporter

Hver utgivelse på GitHub legger ved en Grype-rapport for hver CycloneDX-SBOM, med navn som `app-14.0.102-linux-amd64.grype.json`, og `vulnerability-summary.md`, som teller funnene for hvert image etter alvorlighetsgrad. De viser hva som var kjent den dagen utgivelsen kom ut. For å se hva som er kjent i dag, skanner du den samme SBOM-en på nytt med din egen skanner, for eksempel:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Sikkerhetsrettelser kommer i nye utgivelser. OneUptime publiserer sikkerhetsmeldingene sine på [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), og [oppdateringssjekken](/docs/self-hosted/update-checks) sier fra til hovedadministratorene dine når en av dem gjelder versjonen du kjører.

En skanning av imaget `oneuptime/browser-runner` kan også vise sårbarheter som en nyere Firefox eller Chromium retter. [Syntetiske monitorer](/docs/monitor/synthetic-monitor) kjører i disse nettleserne, som følger med Playwright: OneUptime kan først levere en nyere når Playwright har den, ofte uker etter at Mozilla eller Google gir ut sin, og gjør det da i neste utgivelse. Nettleserne åpner bare det dine egne syntetiske monitorer besøker. På Kubernetes klarer en sonde uten syntetiske monitorer seg uten imaget: Sett `probes.<name>.browserRunner.enabled` til `false` i Helm-verdiene dine.

## Sjekk en pakke etter at den er tatt over

`air-gap.sh push` sjekker hver fil i en pakke mot `SHA256SUMS` før den pusher noe, så en fil som er endret på veien over, blir oppdaget. Slik sjekker du for hånd:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Neste steg

:::cards
- [Air-gapped installasjon](/docs/installation/air-gapped): Ta en utgivelse over til et nettverk uten internett.
- [Herdingsveiledning](/docs/self-hosted/hardening): Lås ned installasjonen for et regulert nettverk.
- [NIST SP 800-53-kartlegging](/docs/self-hosted/nist-800-53): Hva OneUptime dekker, og hva som forblir ditt ansvar.
:::
