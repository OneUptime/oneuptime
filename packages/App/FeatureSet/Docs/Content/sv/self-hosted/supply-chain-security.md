# Säkerhet i leveranskedjan

Kontrollera det du installerar innan det körs: varje OneUptime-version signerar sina avbildningar och sitt Helm-diagram, och publicerar vad varje avbildning innehåller och vilka sårbarheter som är kända i den. Kontrollera dem på en dator som når internet, innan något förs över till ett air-gapped nätverk.

:::cards
- [Avbildningssignaturer](#verifiera-en-avbildnings-signatur): Sigstore cosign, knutet till arbetsflödet som publicerar OneUptimes versioner.
- [Diagrammets signatur](#verifiera-diagrammets-signatur): OneUptimes nyckel, kontrollerad med `helm verify`.
- [SBOM:er och proveniens](#läs-en-avbildnings-sbom-och-proveniens): Vad varje avbildning innehåller, och hur den byggdes.
- [Sårbarhetsrapporter](#sårbarhetsrapporter): Vad som var känt i varje avbildning den dag den släpptes.
:::

## Vad varje version publicerar

| Vad | Var | Så kontrollerar du det |
| --- | --- | --- |
| En signatur för varje avbildning, Community och Enterprise Edition, på Docker Hub och GitHub Container Registry | Bredvid varje avbildning i registret | `cosign verify` |
| Helm-diagrammet, signerat med OneUptimes nyckel | Diagramrepositoriet, med dess `.prov`-fil | `helm verify` |
| En SPDX SBOM och en SLSA-proveniensattestering på varje avbildning | Inuti varje avbildnings manifest i registret | `docker buildx imagetools inspect` |
| En CycloneDX SBOM för varje avbildning och arkitektur | Versionen på [GitHub](https://github.com/OneUptime/oneuptime/releases) | Läs den, eller läs in den i ett verktyg som Dependency-Track |
| En Grype-sårbarhetsrapport för var och en av de SBOM:erna, och en sammanfattning efter allvarlighetsgrad | Versionen på GitHub | Läs den |

## Verifiera en avbildnings signatur

Varje avbildning signeras med [cosign](https://docs.sigstore.dev/cosign/system_config/installation/), utan nyckel: signeringscertifikatet namnger arbetsflödet som publicerar OneUptimes versioner, som GitHub går i god för, och signaturen registreras i Sigstores offentliga transparenslogg. Det finns ingen nyckel att ladda ned.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Det skriver ut den verifierade signaturen och avslutas med `0`; varje annan avbildning, eller en som har ändrats efter att den signerades, misslyckas. Samma kommando kontrollerar `ghcr.io/oneuptime/app`, Enterprise Editions `enterprise-14.0.102`-taggar och varje annan avbildning. Avbildningen för varje plattform är signerad, liksom indexet för flera plattformar, så en avbildning som har sparats för en plattform, som `air-gap.sh save` sparar dem, verifieras också med sin digest.

## Verifiera diagrammets signatur

Varje version signerar diagrammet med OneUptimes nyckel, vars fingeravtryck är `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importera nyckeln

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Kontrollera att `gpg --list-keys` visar fingeravtrycket ovan.

### Verifiera diagrammet

`air-gap.sh save` lägger diagrammet och dess `.prov`-fil sida vid sida i paketets mapp `chart`:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Det skriver ut signeringsnyckeln och diagrammets hash, och misslyckas om diagrammet har ändrats.
:::

## Läs en avbildnings SBOM och proveniens

Varje avbildning bär en SPDX SBOM och en SLSA-proveniensattestering, skrivna när den byggdes:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Varje version på GitHub bifogar också en CycloneDX SBOM för varje avbildning och arkitektur, med namn som `app-14.0.102-linux-amd64.cdx.json`, så att du kan läsa vad en avbildning innehåller utan att nå ett register.

## Sårbarhetsrapporter

Varje version på GitHub bifogar en Grype-rapport för varje CycloneDX SBOM, med namn som `app-14.0.102-linux-amd64.grype.json`, och `vulnerability-summary.md`, som räknar varje avbildnings fynd efter allvarlighetsgrad. De visar vad som var känt den dag versionen släpptes. För att se vad som är känt i dag skannar du samma SBOM igen med din egen skanner, till exempel:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Säkerhetsrättningar levereras i nya versioner. OneUptime publicerar sina säkerhetsmeddelanden på [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), och [uppdateringskontrollen](/docs/self-hosted/update-checks) berättar för dina huvudadministratörer när ett av dem påverkar versionen som du kör.

En skanning av avbildningen `oneuptime/browser-runner` kan också visa sårbarheter som en nyare Firefox eller Chromium åtgärdar. [Syntetiska monitorer](/docs/monitor/synthetic-monitor) körs i de här webbläsarna, som följer med Playwright: OneUptime kan leverera en nyare först när Playwright har den, ofta veckor efter att Mozilla eller Google släpper sin, och gör det då i sin nästa version. Webbläsarna öppnar bara det som dina egna syntetiska monitorer besöker. På Kubernetes klarar sig en sond utan syntetiska monitorer utan avbildningen: sätt `probes.<name>.browserRunner.enabled` till `false` i dina Helm-värden.

## Kontrollera ett paket efter överföringen

`air-gap.sh push` kontrollerar varje fil i ett paket mot dess `SHA256SUMS` innan det pushar något, så att en fil som har ändrats på vägen över upptäcks. Så här kontrollerar du för hand:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Nästa steg

:::cards
- [Air-gapped installation](/docs/installation/air-gapped): För in en version i ett nätverk utan internet.
- [Härdningsguide](/docs/self-hosted/hardening): Lås ned installationen för ett reglerat nätverk.
- [NIST SP 800-53-mappning](/docs/self-hosted/nist-800-53): Vad OneUptime täcker, och vad som förblir ditt ansvar.
:::
