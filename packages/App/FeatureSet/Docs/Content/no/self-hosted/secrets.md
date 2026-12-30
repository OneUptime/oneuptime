# Hemmeligheter

En selvhostet OneUptime holder den lagrede påloggingsinformasjonen sin kryptert med én nøkkel, `ENCRYPTION_SECRET`. Oppbevar en kopi av den sammen med sikkerhetskopiene dine: En sikkerhetskopi som gjenopprettes uten den, leser all påloggingsinformasjonen den inneholder, som tom. Denne siden viser alle hemmeligheter en installasjon har, hva de beskytter, hva en endring av dem ødelegger, og hvordan du endrer dem.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Hva den beskytter, og hvor den angis.
- [Slik sjekker OneUptime den](#slik-sjekker-oneuptime-den): En kjent tekst i databasen, lest ved hver start.
- [Når den ikke stemmer](#når-encryption_secret-ikke-stemmer-med-databasen): Sett den tilbake til verdien dataene ble skrevet med.
- [Roter ENCRYPTION_SECRET](#roter-encryption_secret): Én kommando på Docker Compose, en Job på Kubernetes.
- [De andre hemmelighetene](#de-andre-hemmelighetene): Klyngenøkkelen, nøklene til sonder og runnere, passordene til datalagrene, VAPID-nøklene og nøkkelen til Let's Encrypt.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` krypterer all påloggingsinformasjon OneUptime lagrer: serverens innstillinger for SMTP, Twilio og e-postleverandører, klienthemmeligheter for single sign-on, monitorhemmeligheter, arbeidsflytvariabler, integrasjonstokener og de private nøklene til sertifikatene OneUptime får fra Let's Encrypt. Den er også nøkkelen til hver passordhash, og til hashen som hver API-, sonde-, runner-, agent- og inntaksnøkkel slås opp med.

| Installasjon | Hvor den angis |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` i `config.env`. `npm start` gir den en tilfeldig verdi på en ny installasjon. |
| Kubernetes | `encryptionSecret` i Helm-verdiene dine, eller nøkkelen `encryption-secret` i Secret-en `<release>-secrets` som chartet lager, eller `externalSecrets.encryptionSecret` for en egen Secret. |

Endre den aldri ved bare å redigere verdien på en installasjon som lagrer påloggingsinformasjon: Da leses all den informasjonen som tom. [Roter den](#roter-encryption_secret) i stedet.

## Slik sjekker OneUptime den

Databasen har en kjent tekst, kryptert med `ENCRYPTION_SECRET` første gang OneUptime starter. Hver start leser den, med én dekryptering:

- **Den dekrypteres**: Ingenting å si.
- **Den dekrypteres ikke**: OneUptime starter ikke, så ingenting skrives med feil nøkkel. Loggen sier hvorfor, på én linje på alle `LOG_LEVEL` unntatt `OFF`, og det samme gjør `npm run doctor` og `diagnose.sh`.

En installasjon som kjørte en utgivelse fra før denne sjekken, har ingen kjent tekst ennå. Den første starten leser i stedet et utvalg av påloggingsinformasjonen den lagrer, og skriver den kjente teksten bare når alt sammen kan dekrypteres med `ENCRYPTION_SECRET`. Når det ikke kan det, sier siden **OneUptime-tilstand** i Admin Dashboard og loggen at `ENCRYPTION_SECRET` ikke er nøkkelen, og OneUptime starter likevel.

`npm run restore` sjekker en sikkerhetskopi på samme måte før den endrer noe, og gjenopprettingen i Enterprise Edition ber deg krysse av i en boks før den gjenoppretter en sikkerhetskopi som er laget med en annen `ENCRYPTION_SECRET`.

## Når ENCRYPTION_SECRET ikke stemmer med databasen

OneUptime sier:

> ENCRYPTION_SECRET er ikke nøkkelen denne databasen ble kryptert med: Lagret påloggingsinformasjon leses som tom, pålogginger med passord feiler, og API-, sonde- og inntaksnøkler stemmer ikke.

Dette skjer når `ENCRYPTION_SECRET` ble endret etter at dataene ble skrevet: en flytting til en ny server med en ny `config.env`, en sikkerhetskopi som ble gjenopprettet på en annen installasjon, en ny installasjon med Helm som laget en ny Secret `<release>-secrets`, eller en skrivefeil.

:::steps
### Finn verdien dataene ble skrevet med

Se i sikkerhetskopien din av `config.env`, i hemmelighetslageret ditt eller i Secret-en til releasen som skrev dataene:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

På den [frittstående hurtigstarten](/docs/installation/docker-compose#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) ser du i sikkerhetskopien av `.env`-filen dens, hvis den satte `ENCRYPTION_SECRET`, eller i `oneuptime-secrets.tar`, [sikkerhetskopien](/docs/installation/docker-compose#ta-sikkerhetskopi-av-hurtigstarten) av volumet `server-secrets`, der hurtigstarten oppbevarer nøkkelen. Dette skriver den ut fra sikkerhetskopien:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Sett ENCRYPTION_SECRET tilbake til den

Med Docker Compose legger du den i `config.env` og kjører `npm start`. Med Kubernetes setter du `encryptionSecret` (eller Secret-en du gir chartet) til den og kjører `helm upgrade`. Når `ENCRYPTION_SECRET_FILE` nevner en fil, leser OneUptime nøkkelen fra den filen i stedet, og bare ved oppstart: Legg verdien i den filen, eller i hemmelighetslageret den kommer fra, og start deretter OneUptime på nytt (`npm start`, eller `kubectl rollout restart deployment -n <namespace>`).

På den frittstående hurtigstarten setter du den i `ENCRYPTION_SECRET` i `.env` ved siden av `compose.quickstart.yml` og kjører `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: `init-secrets` skriver den inn i volumet `server-secrets` før OneUptime starter.
:::

Uten den verdien kan den lagrede påloggingsinformasjonen ikke leses tilbake. For likevel å starte OneUptime med nøkkelen den har, setter du `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: i `config.env` med Docker Compose, eller i chartets `extraEnv` med Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

På den frittstående hurtigstarten setter du `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` i `.env` ved siden av `compose.quickstart.yml`, og kjører deretter `docker compose -f compose.quickstart.yml up -d`.

OneUptime starter da, sier ved hver start at nøkkelen ikke stemmer, og krypterer det den skriver fra da av, med nøkkelen den har. Skriv inn all lagret påloggingsinformasjon på nytt, og lag nye API-, sonde- og inntaksnøkler. Ta ut innstillingen når `ENCRYPTION_SECRET` er riktig: En blanding av verdier under to nøkler er vanskeligere å gjenopprette enn hver av dem. Når nøkkelen dataene ble skrevet med, er tapt for godt, avslutter du heller med ett bevisst steg: Gjør nøkkelen OneUptime har, til databasens. Steget ber deg skrive `adopt`, skriver databasens nøkkelsjekk med den nøkkelen, slik at OneUptime igjen kontrollerer den ved hver start, og lister opp de lagrede verdiene som fortsatt ikke kan dekrypteres med den, etter tabell, kolonne og rad: Det er påloggingsinformasjonen du skal skrive inn på nytt. Ta så ut innstillingen, og funnet **Krypteringshemmelighet** på **OneUptime-tilstand** forsvinner:

:::tabs
@tab Docker Compose
Fra mappen OneUptime ble installert i, ser du først hva den lister opp, og gjør så nøkkelen til databasens:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Ta så `ALLOW_ENCRYPTION_SECRET_MISMATCH` ut av `config.env` og kjør `npm start`.
@tab Kubernetes
Trykk på **Overta ENCRYPTION_SECRET** ved det funnet. På en stor database kan listen stoppe etter 20 sekunder: Prøvekjøringen i en app-pod lister opp hver verdi og endrer ingenting:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Ta så `ALLOW_ENCRYPTION_SECRET_MISMATCH` ut av `extraEnv` og kjør `helm upgrade`.
:::

På den frittstående hurtigstarten trykker du på **Overta ENCRYPTION_SECRET** ved det funnet, tar så `ALLOW_ENCRYPTION_SECRET_MISMATCH` ut av `.env` ved siden av `compose.quickstart.yml` og kjører `docker compose -f compose.quickstart.yml up -d`.

## Roter ENCRYPTION_SECRET

Roter `ENCRYPTION_SECRET` når den fortsatt er plassholderen som `config.example.env` leveres med, eller når den kan ha lekket. En rotasjon kjører OneUptime med den nye nøkkelen som `ENCRYPTION_SECRET` og den gamle som `ENCRYPTION_SECRET_PREVIOUS`, og krypterer deretter hver lagrede verdi på nytt med den nye nøkkelen:

- Så lenge `ENCRYPTION_SECRET_PREVIOUS` er satt, leser OneUptime det hver av nøklene har kryptert, og skriver bare med den nye, så den kjører hele tiden, og en pod som startes på nytt i mellomtiden, leser alt.
- All lagret påloggingsinformasjon dekrypteres med nøkkelen som skrev den, og krypteres på nytt, tabell for tabell, i små porsjoner. Oppslagshashene til nøklene for sonder, runnere, agenter, inntak, monitorer og arbeidsflyter lages på nytt fra selve nøklene, så de fortsetter å virke.
- Passord, API-nøkler, hoved-API-nøkkelen, SCIM bearer-tokener og hemmelighetene til blokkeringslistefeeder lagres bare som en hash av nøkkelen, aldri som tekst, så de kan ikke krypteres på nytt. Så lenge `ENCRYPTION_SECRET_PREVIOUS` er satt, virker hver av dem fortsatt, og hashes på nytt med den nye nøkkelen første gang den brukes.
- Alle brukere logges ut, fordi innloggingstokener signeres med `ENCRYPTION_SECRET`, og alle reservekoder for tofaktorautentisering slutter å virke: Brukerne logger inn igjen og lager nye reservekoder. Lenker for tilbakestilling av passord og bekreftelse som allerede er sendt, slutter også å virke.
- Unntak, sikkerhetsdeteksjoner og episodene som private hendelser og varsler åpner, grupperes etter fingeravtrykk laget med `ENCRYPTION_SECRET`: De som kommer etter rotasjonen, starter nye grupper i stedet for å slutte seg til dem fra før. Et søk etter øktavspillingene til en sluttbruker finner øktene som er tatt opp før rotasjonen, bare så lenge `ENCRYPTION_SECRET_PREVIOUS` er satt. En sletteforespørsel per bruker sletter personens økter fra før og etter rotasjonen, uansett hvilken av personens nøkler den oppgir.
- Sikkerhetskopier som er laget før rotasjonen, kan bare gjenopprettes med den gamle nøkkelen. Oppbevar den sammen med dem.

En prøvekjøring endrer ingenting: Den teller radene som inneholder krypterte verdier, sjekker at et utvalg av dem kan dekrypteres med den gamle nøkkelen, og viser API-nøklene og SCIM-tokenene som ikke er hashet på nytt ennå, og hvor mange brukere som ikke har logget inn siden. En rotasjon som stopper underveis, uansett grunn, kjøres på nytt på samme måte og fortsetter: Det den allerede har kryptert på nytt, leses med den nye nøkkelen og blir stående som det er.

:::tabs
@tab Docker Compose
:::steps
### Se hva en rotasjon gjør

Fra mappen OneUptime ble installert i:

```bash
npm run rotate-encryption-secret
```

Den stopper, uten å endre noe, når `ENCRYPTION_SECRET` ikke er nøkkelen databasen ble kryptert med.

### Roter med én kommando

```bash
npm run rotate-encryption-secret -- --apply
```

Den spør før den starter. Deretter kopierer den `config.env` ved siden av seg selv, gir `ENCRYPTION_SECRET` en ny tilfeldig verdi og `ENCRYPTION_SECRET_PREVIOUS` den gamle, starter OneUptime på nytt med begge, og krypterer hver lagrede verdi på nytt med den nye nøkkelen.

Når `ENCRYPTION_SECRET` leses fra en fil (`ENCRYPTION_SECRET_FILE`), endrer `npm run rotate-encryption-secret -- --apply` ingenting og skriver ut trinnene for å rotere nøkkelen uten å legge verken den gamle eller den nye i `config.env`: kopier den nåværende nøkkelen til enda en hemmelighetsfil, monter den for appen, sett `ENCRYPTION_SECRET_PREVIOUS_FILE` i `config.env` til stien til den, legg en ny nøkkel (`openssl rand -hex 32`) i filen som `ENCRYPTION_SECRET_FILE` nevner, og kjør deretter `npm run rotate-encryption-secret -- --apply` på nytt. Når rotasjonen ikke har flere API-nøkler eller SCIM-tokener som gjenstår å hashe på nytt, fjerner du `ENCRYPTION_SECRET_PREVIOUS_FILE` fra `config.env`, fjerner filen med den gamle nøkkelen og kjører `npm start`.

### Ta den gamle nøkkelen ut av config.env

Kjør `npm run rotate-encryption-secret` på nytt fra tid til annen. Når den ikke viser flere API-nøkler eller SCIM-tokener som gjenstår å hashe på nytt, eller du har laget nye for dem den viser, tar du `ENCRYPTION_SECRET_PREVIOUS` ut av `config.env` og kjører `npm start`. En bruker som ikke har logget inn innen da, logger inn etter å ha tilbakestilt passordet sitt. Til rotasjonen er ferdig, starter ikke OneUptime uten den gamle nøkkelen: Legg den tilbake og kjør rotasjonen på nytt.
:::
@tab Kubernetes
:::steps
### Behold den gamle nøkkelen i en Secret

Kopier verdien releasen kjører med, inn i en egen Secret. Med chartets egen Secret:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Ligger nøkkelen i en fil som `ENCRYPTION_SECRET_FILE` nevner (for eksempel montert fra et Secrets Store CSI-volum), trenger du ikke å kopiere den gamle nøkkelen til en Kubernetes-Secret: lagre den gamle nøkkelen i enda en fil i det samme hemmelighetslageret (for eksempel `/mnt/secrets/encryption-secret-previous`), og pek `encryptionSecretRotation.previousSecret.file` mot den i neste trinn.

### Kjør podene med begge nøklene

Sett den nye nøkkelen (`encryptionSecret`, eller Secret-en som `externalSecrets.encryptionSecret` nevner), oppgi den gamle, og oppgrader:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Vent til alle podene kjører den nye releasen: En pod som fortsatt kjører med bare den gamle nøkkelen, skriver verdier som rotasjonen må finne igjen.

Ligger nøkkelen i en fil, som vinner over `encryptionSecret`, lar du `encryptionSecret` være som den er: pek `encryptionSecretRotation.previousSecret.file` mot den monterte filen med den gamle nøkkelen (det setter `ENCRYPTION_SECRET_PREVIOUS_FILE` og holder den gamle nøkkelen utenfor Kubernetes Secrets), oppgrader, og vent til alle podene kjører den nye releasen. Legg deretter den nye nøkkelen i hemmelighetslageret filen kommer fra, og start podene på nytt, siden de bare leser filen når de starter: `kubectl rollout restart deployment -n <namespace>`. Rotasjons-Jobben monterer de samme volumene, som gjelder for hele chartet, og leser begge filene:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Kjør rotasjons-Jobben

Oppgrader én gang til med `encryptionSecretRotation.runJob: true`. Jobben `<release>-rotate-encryption-secret-<revision>` krypterer hver lagrede verdi på nytt med den nye nøkkelen. Loggen dens sier hva den gjorde, og viser API-nøklene og SCIM-tokenene som ikke er hashet på nytt ennå:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Når den feiler, oppgraderer du på nytt for å kjøre den igjen: Den fortsetter der den slapp.

### Ta den gamle nøkkelen ut av releasen

Når loggen til Jobben, eller en senere kjøring av den, ikke viser flere API-nøkler eller SCIM-tokener som gjenstår å hashe på nytt, setter du `runJob` tilbake til `false`, tømmer `encryptionSecretRotation.previousSecret` og oppgraderer. Til rotasjonen er ferdig, starter ikke podene uten den gamle nøkkelen.
:::
:::

## De andre hemmelighetene

Ingen av disse krypterer det OneUptime lagrer, så hver av dem kan endres med selve innstillingen, til den prisen som er oppgitt.

Så lenge `ONEUPTIME_SECRET` eller `REGISTER_PROBE_KEY` ikke er satt eller fortsatt er en verdi som OneUptime-depotet leveres med, eller et datalagerpassord fortsatt har en slik verdi, sier siden **OneUptime-tilstand** i Admin Dashboard fra, med navnet på innstillingen og aldri verdien.

### ONEUPTIME_SECRET

Klyngenøkkelen som OneUptimes egne tjenester viser til hverandre. På Docker Compose setter du en ny verdi i `config.env` og kjører `npm start`, som oppretter hver container på nytt med den. På Kubernetes setter du `oneuptimeSecret` (eller `externalSecrets.oneuptimeSecret`) og oppgraderer: Til alle podene kjører den nye releasen, avvises kall mellom en gammel og en ny pod.

### REGISTER_PROBE_KEY

Det en sonde viser for å registrere seg som en global sonde. Sonder som allerede er registrert, fortsetter å virke. En sonde du kjører utenfor installasjonen, registrerer seg med den nye verdien fra da av: Sett den der også. På Docker Compose setter du den i `config.env` og kjører `npm start`; på Kubernetes setter du `registerProbeKey` (eller `externalSecrets.registerProbeKey`) og oppgraderer.

### Nøkler for sonder og runnere

De medfølgende globale sondene og Runneren viser `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` og `GLOBAL_RUNNER_KEY`, og registrerer seg på nytt med dem ved hver start: Sett en ny verdi i `config.env` og kjør `npm start`, uten noe opphold i overvåkingen. En sonde eller Runner som er lagt til i et prosjekt, har en nøkkel OneUptime har laget: Knappen **Tilbakestill sondenøkkel** på sondens side, eller knappen **Tilbakestill Runner-nøkkel** på Runnerens side, lager en ny, som du deretter gir sonden eller Runneren. En rotasjon av `ENCRYPTION_SECRET` holder alle disse nøklene i gang.

### Passord for datalagrene

`DATABASE_PASSWORD` er passordet til PostgreSQL, og PostgreSQL tar det bare når den oppretter databasen sin: Endre passordet i PostgreSQL først (`ALTER USER`), sett deretter den samme verdien i `config.env` og kjør `npm start`. ClickHouse og Valkey som Docker Compose kjører, tar `CLICKHOUSE_PASSWORD` og `VALKEY_PASSWORD` ved hver start, så en ny verdi i `config.env` og `npm start` er nok, og ClickHouse beholder dataene sine. Et datalager som OneUptime ikke kjører, tar et nytt passord der det administreres først, og deretter i OneUptimes innstillinger eller Helm-verdiene dine.

### VAPID-nøkler

`VAPID_PUBLIC_KEY` og `VAPID_PRIVATE_KEY` (chartets `vapid`-verdier) signerer push-varsler i nettleseren. Et nytt par stopper alle nettlesere som abonnerer med det gamle: Brukerne slår nettleservarsler på igjen. Sett begge samtidig, og kjør deretter `npm start` eller oppgrader.

### Kontonøkkel for Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (chartets `letsEncrypt.accountKey`, eller `letsEncrypt.existingSecret`) er kontoen OneUptime bestiller sertifikater for egne domener med. Står den tom, lager OneUptime en og lagrer den kryptert med `ENCRYPTION_SECRET`. En ny nøkkel er en ny konto: Sertifikater som allerede er utstedt, fortsetter å virke, og fornyelser bestilles med den nye kontoen.
