# Sicurezza della supply chain

Verifica ciò che installi prima che venga eseguito: ogni release di OneUptime firma le sue immagini e il suo chart Helm, e pubblica cosa contiene ogni immagine e le vulnerabilità note al suo interno. Verificali su una macchina che raggiunge internet, prima che qualcosa entri in una rete air-gapped.

:::cards
- [Firme delle immagini](#verificare-la-firma-di-unimmagine): Sigstore cosign, legato al flusso di lavoro di rilascio di OneUptime.
- [Firma del chart](#verificare-la-firma-del-chart): La chiave di OneUptime, verificata con `helm verify`.
- [SBOM e provenienza](#leggere-lo-sbom-e-la-provenienza-di-unimmagine): Cosa contiene ogni immagine, e come è stata costruita.
- [Report delle vulnerabilità](#report-delle-vulnerabilità): Cosa era noto in ogni immagine il giorno in cui è stata rilasciata.
:::

## Cosa pubblica ogni release

| Cosa | Dove | Come verificarlo |
| --- | --- | --- |
| Una firma per ogni immagine, community ed Enterprise Edition, su Docker Hub e sul GitHub Container Registry | Accanto a ogni immagine nel registry | `cosign verify` |
| Il chart Helm, firmato con la chiave di OneUptime | Il repository del chart, con il suo file `.prov` | `helm verify` |
| Uno SBOM SPDX e un'attestazione di provenienza SLSA su ogni immagine | Nel manifest di ogni immagine nel registry | `docker buildx imagetools inspect` |
| Uno SBOM CycloneDX per ogni immagine e architettura | La release su [GitHub](https://github.com/OneUptime/oneuptime/releases) | Leggerlo, o caricarlo in uno strumento come Dependency-Track |
| Un report delle vulnerabilità Grype per ciascuno di quegli SBOM, e un riepilogo per gravità | La release su GitHub | Leggerlo |

## Verificare la firma di un'immagine

Ogni immagine è firmata con [cosign](https://docs.sigstore.dev/cosign/system_config/installation/), senza chiave: il certificato di firma nomina il flusso di lavoro di rilascio di OneUptime, di cui GitHub si fa garante, e la firma è registrata nel log di trasparenza pubblico di Sigstore. Non c'è nessuna chiave da scaricare.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Stampa la firma verificata ed esce con `0`; qualsiasi altra immagine, o una modificata dopo la firma, fallisce. Lo stesso comando verifica `ghcr.io/oneuptime/app`, i tag `enterprise-14.0.102` della Enterprise Edition e ogni altra immagine. L'immagine di ogni piattaforma è firmata, così come l'indice multipiattaforma, quindi un'immagine salvata per una sola piattaforma, come le salva `air-gap.sh save`, si verifica anche tramite il suo digest.

## Verificare la firma del chart

Ogni release firma il chart con la chiave di OneUptime, la cui impronta è `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importare la chiave

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Verifica che `gpg --list-keys` mostri l'impronta qui sopra.

### Verificare il chart

`air-gap.sh save` tiene il chart e il suo file `.prov` uno accanto all'altro nella cartella `chart` del bundle:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Stampa la chiave di firma e l'hash del chart, e fallisce se il chart è stato modificato.
:::

## Leggere lo SBOM e la provenienza di un'immagine

Ogni immagine porta con sé uno SBOM SPDX e un'attestazione di provenienza SLSA, scritti quando è stata costruita:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Ogni release su GitHub allega anche uno SBOM CycloneDX per ogni immagine e architettura, con un nome come `app-14.0.102-linux-amd64.cdx.json`, così puoi leggere cosa contiene un'immagine senza raggiungere un registry.

## Report delle vulnerabilità

Ogni release su GitHub allega un report Grype per ogni SBOM CycloneDX, con un nome come `app-14.0.102-linux-amd64.grype.json`, e `vulnerability-summary.md`, che conta i risultati di ogni immagine per gravità. Mostrano ciò che era noto il giorno in cui la release è stata pubblicata. Per vedere ciò che è noto oggi, scansiona di nuovo lo stesso SBOM con il tuo scanner, per esempio:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Le correzioni di sicurezza arrivano con nuove release. OneUptime pubblica i suoi avvisi su [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), e il [controllo degli aggiornamenti](/docs/self-hosted/update-checks) avvisa i tuoi amministratori principali quando uno riguarda la versione che esegui.

Una scansione dell'immagine `oneuptime/browser-runner` può elencare anche vulnerabilità che un Firefox o un Chromium più recente corregge. I [monitor sintetici](/docs/monitor/synthetic-monitor) girano in questi browser, che arrivano con Playwright: OneUptime può fornirne uno più recente solo quando Playwright lo ha, spesso settimane dopo che Mozilla o Google hanno pubblicato il loro, e lo fa allora nella release successiva. I browser aprono solo ciò che visitano i tuoi monitor sintetici. Su Kubernetes, una sonda senza monitor sintetici può fare a meno dell'immagine: imposta `probes.<name>.browserRunner.enabled` su `false` nei tuoi valori Helm.

## Verificare un bundle dopo il trasferimento

`air-gap.sh push` controlla ogni file di un bundle rispetto al suo `SHA256SUMS` prima di fare il push di qualsiasi cosa, quindi un file modificato durante il trasferimento viene individuato. Per controllare a mano:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Passaggi successivi

:::cards
- [Installazione air-gapped](/docs/installation/air-gapped): Porta una release in una rete senza internet.
- [Guida all'hardening](/docs/self-hosted/hardening): Blinda l'installazione per una rete regolamentata.
- [Mappatura dei controlli NIST SP 800-53](/docs/self-hosted/nist-800-53): Cosa copre OneUptime, e cosa resta a tuo carico.
:::
