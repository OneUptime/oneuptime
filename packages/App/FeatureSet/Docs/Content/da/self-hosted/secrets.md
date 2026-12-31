# Hemmeligheder

En selvhostet OneUptime holder sine gemte loginoplysninger krypteret med én nøgle, `ENCRYPTION_SECRET`. Opbevar en kopi af den sammen med dine backups: en backup, der gendannes uden den, læser hver loginoplysning, den indeholder, som tom. Denne side oplister hver hemmelighed, en installation har, hvad den beskytter, hvad det ødelægger at ændre den, og hvordan du ændrer den.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Hvad den beskytter, og hvor den sættes.
- [Sådan tjekker OneUptime den](#sådan-tjekker-oneuptime-den): En kendt tekst i databasen, der læses ved hver start.
- [Når den ikke matcher](#når-encryption_secret-ikke-matcher-databasen): Sæt den tilbage til den værdi, dataene blev skrevet med.
- [Roter ENCRYPTION_SECRET](#roter-encryption_secret): Én kommando på Docker Compose, et Job på Kubernetes.
- [De andre hemmeligheder](#de-andre-hemmeligheder): Klyngenøglen, sonde- og Runner-nøgler, adgangskoder til datalagre, VAPID- og Let's Encrypt-nøgler.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` krypterer hver loginoplysning, OneUptime gemmer: serverens indstillinger for SMTP, Twilio og e-mailudbydere, klienthemmeligheder til single sign-on, monitorhemmeligheder, arbejdsgangsvariabler, integrationstokens og de private nøgler til de certifikater, OneUptime får fra Let's Encrypt. Den er også nøglen til hver adgangskode-hash og til den hash, som hver API-, sonde-, Runner-, agent- og indtagelsesnøgle slås op med.

| Installation | Hvor den sættes |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` i `config.env`. `npm start` giver den en tilfældig værdi på en ny installation. |
| Kubernetes | `encryptionSecret` i dine Helm-værdier, eller nøglen `encryption-secret` i den Secret `<release>-secrets`, som chartet laver, eller `externalSecrets.encryptionSecret` for en Secret, du selv har. |

Ændr den aldrig ved kun at redigere værdien på en installation, der gemmer loginoplysninger: hver af dem læses så som tom. [Roter den](#roter-encryption_secret) i stedet.

## Sådan tjekker OneUptime den

Databasen gemmer en kendt tekst, krypteret med `ENCRYPTION_SECRET`, første gang OneUptime starter. Hver start læser den, med én dekryptering:

- **Den kan dekrypteres**: intet at sige.
- **Den kan ikke**: OneUptime starter ikke, så intet skrives med den forkerte nøgle. Dens log siger hvorfor, på én linje ved enhver `LOG_LEVEL` undtagen `OFF`, og det gør `npm run doctor` og `diagnose.sh` også.

En installation, der kørte en udgivelse fra før dette tjek, har endnu ingen kendt tekst. Dens første start læser i stedet et udsnit af de loginoplysninger, den gemmer, og skriver kun den kendte tekst, når hver eneste af dem kan dekrypteres med `ENCRYPTION_SECRET`. Når de ikke kan, siger siden **OneUptime-tilstand** i Admin Dashboard og loggen, at `ENCRYPTION_SECRET` ikke er nøglen, og OneUptime starter alligevel.

`npm run restore` tjekker en backup på samme måde, før den ændrer noget, og Enterprise Editions gendannelse beder dig sætte et flueben, før den gendanner en backup, der er taget med en anden `ENCRYPTION_SECRET`.

## Når ENCRYPTION_SECRET ikke matcher databasen

OneUptime siger:

> ENCRYPTION_SECRET er ikke den nøgle, denne database blev krypteret med: gemte loginoplysninger læses som tomme, login med adgangskode mislykkes, og API-, sonde- og indtagelsesnøgler passer ikke.

Det sker, når `ENCRYPTION_SECRET` er ændret, efter at dataene blev skrevet: en flytning til en ny server med en ny `config.env`, en backup gendannet på en anden installation, en geninstallation med Helm, der lavede en ny Secret `<release>-secrets`, eller en tastefejl.

:::steps
### Find den værdi, dataene blev skrevet med

Se i din backup af `config.env`, i dit hemmelighedslager eller i Secret'en for den release, der skrev dataene:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

På den [selvstændige hurtigstart](/docs/installation/docker-compose#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs) skal du kigge i din backup af dens `.env`, hvis den satte `ENCRYPTION_SECRET`, eller i `oneuptime-secrets.tar`, [dens backup](/docs/installation/docker-compose#tag-backup-af-hurtigstarten) af volumen `server-secrets`, hvor hurtigstarten gemmer nøglen. Dette udskriver den fra backuppen:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Sæt ENCRYPTION_SECRET tilbage til den

Med Docker Compose sætter du den i `config.env` og kører `npm start`. Med Kubernetes sætter du `encryptionSecret` (eller den Secret, du giver chartet) til den og kører `helm upgrade`. Når `ENCRYPTION_SECRET_FILE` nævner en fil, læser OneUptime nøglen fra den fil i stedet, og kun ved opstart: læg værdien i den fil, eller i det hemmelighedslager, den kommer fra, og genstart så OneUptime (`npm start`, eller `kubectl rollout restart deployment -n <namespace>`).

På den selvstændige hurtigstart skal du sætte den i `ENCRYPTION_SECRET` i `.env` ved siden af `compose.quickstart.yml` og køre `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: dens `init-secrets` skriver den ind i volumen `server-secrets`, før OneUptime starter.
:::

Uden den værdi kan de gemte loginoplysninger ikke læses igen. For alligevel at starte OneUptime med den nøgle, den har, skal du sætte `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: i `config.env` med Docker Compose eller i chartets `extraEnv` med Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

På den selvstændige hurtigstart skal du sætte `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` i `.env` ved siden af `compose.quickstart.yml` og derefter køre `docker compose -f compose.quickstart.yml up -d`.

OneUptime starter så, siger ved hver start, at nøglen ikke matcher, og krypterer det, den skriver fra da af, med den nøgle, den har. Indtast hver gemt loginoplysning igen, og lav nye API-, sonde- og indtagelsesnøgler. Fjern indstillingen, når `ENCRYPTION_SECRET` er rigtig: en blanding af værdier under to nøgler er sværere at gendanne end hver af dem. Når den nøgle, dataene blev skrevet med, er tabt for altid, så afslut i stedet med ét bevidst trin: gør den nøgle, OneUptime har, til databasens. Trinnet beder dig skrive `adopt`, skriver databasens nøgletjek med den nøgle, så OneUptime igen tjekker den ved hver start, og viser de gemte værdier, der stadig ikke kan dekrypteres med den, efter tabel, kolonne og række: det er de loginoplysninger, du skal indtaste igen. Fjern så indstillingen, og fundet **Krypteringshemmelighed** på **OneUptime-tilstand** forsvinder:

:::tabs
@tab Docker Compose
Fra den mappe, OneUptime blev installeret i, ser du først, hvad den viser, og gør så nøglen til databasens:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Fjern så `ALLOW_ENCRYPTION_SECRET_MISMATCH` fra `config.env`, og kør `npm start`.
@tab Kubernetes
Tryk på **Overtag ENCRYPTION_SECRET** ved det fund. På en stor database kan listen stoppe efter 20 sekunder: prøvekørslen i en app-pod viser hver værdi og ændrer intet:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Fjern så `ALLOW_ENCRYPTION_SECRET_MISMATCH` fra `extraEnv`, og kør `helm upgrade`.
:::

På den selvstændige hurtigstart skal du trykke på **Overtag ENCRYPTION_SECRET** ved det fund, så fjerne `ALLOW_ENCRYPTION_SECRET_MISMATCH` fra `.env` ved siden af `compose.quickstart.yml` og køre `docker compose -f compose.quickstart.yml up -d`.

## Roter ENCRYPTION_SECRET

Roter `ENCRYPTION_SECRET`, når den stadig er den pladsholder, `config.example.env` leveres med, eller når den kan være lækket. En rotation kører OneUptime med den nye nøgle som `ENCRYPTION_SECRET` og den gamle som `ENCRYPTION_SECRET_PREVIOUS` og krypterer derefter hver gemt værdi igen med den nye nøgle:

- Så længe `ENCRYPTION_SECRET_PREVIOUS` er sat, læser OneUptime det, som en af nøglerne har krypteret, og skriver kun med den nye, så den bliver ved med at køre hele vejen igennem, og en pod, der genstartes imens, læser alt.
- Hver gemt loginoplysning dekrypteres med den nøgle, der skrev den, og krypteres igen, tabel for tabel, i små portioner. Opslags-hashene for sonde-, Runner-, agent-, indtagelses-, monitor- og arbejdsgangsnøgler laves igen ud fra selve nøglerne, så de bliver ved med at virke.
- Adgangskoder, API-nøgler, master-API-nøglen, SCIM-bearer-tokens og hemmeligheder til blokeringslistefeeds gemmes kun som en hash af nøglen, aldrig som deres tekst, så de kan ikke krypteres igen. Så længe `ENCRYPTION_SECRET_PREVIOUS` er sat, virker hver af dem stadig og hashes igen med den nye nøgle, første gang den bruges.
- Alle brugere logges ud, fordi login-tokens signeres med `ENCRYPTION_SECRET`, og hver tofaktor-backupkode holder op med at virke: brugerne logger ind igen og laver nye backupkoder. Links til nulstilling af adgangskode og til bekræftelse, der allerede er sendt, holder også op med at virke.
- Undtagelser, sikkerhedsdetektioner og de episoder, som private hændelser og advarsler åbner, grupperes efter fingeraftryk, der er lavet med `ENCRYPTION_SECRET`: dem, der kommer efter rotationen, starter nye grupper i stedet for at slutte sig til dem fra før. En søgning efter en slutbrugers sessionsafspilninger finder kun de sessioner, der er optaget før rotationen, så længe `ENCRYPTION_SECRET_PREVIOUS` er sat. En sletteanmodning pr. bruger sletter personens sessioner fra før og efter rotationen, uanset hvilken af personens nøgler den angiver.
- Backups, der er taget før rotationen, kan kun gendannes med den gamle nøgle. Opbevar den sammen med dem.

En prøvekørsel ændrer intet: den tæller de rækker, der indeholder krypterede værdier, tjekker, at et udsnit af dem kan dekrypteres med den gamle nøgle, og oplister de API-nøgler og SCIM-tokens, der endnu ikke er hashet igen, og hvor mange brugere der ikke har logget ind siden. En rotation, der stopper halvvejs, uanset årsag, køres igen på samme måde og fortsætter: det, den allerede har krypteret igen, læses med den nye nøgle og lades, som det er.

:::tabs
@tab Docker Compose
:::steps
### Se, hvad en rotation gør

Fra den mappe, OneUptime blev installeret i:

```bash
npm run rotate-encryption-secret
```

Den stopper uden at ændre noget, når `ENCRYPTION_SECRET` ikke er den nøgle, databasen blev krypteret med.

### Roter med én kommando

```bash
npm run rotate-encryption-secret -- --apply
```

Den spørger, før den starter. Derefter lægger den en kopi af `config.env` ved siden af den, giver `ENCRYPTION_SECRET` en ny tilfældig værdi og `ENCRYPTION_SECRET_PREVIOUS` den gamle, genstarter OneUptime med begge og krypterer hver gemt værdi igen med den nye nøgle.

Når `ENCRYPTION_SECRET` læses fra en fil (`ENCRYPTION_SECRET_FILE`), ændrer `npm run rotate-encryption-secret -- --apply` intet og skriver de trin ud, der roterer nøglen, uden at hverken den gamle eller den nye lægges i `config.env`: kopiér den nuværende nøgle til endnu en hemmelighedsfil, montér den for appen, sæt `ENCRYPTION_SECRET_PREVIOUS_FILE` i `config.env` til dens sti, læg en ny nøgle (`openssl rand -hex 32`) i den fil, `ENCRYPTION_SECRET_FILE` nævner, og kør derefter `npm run rotate-encryption-secret -- --apply` igen. Når rotationen ikke længere har API-nøgler eller SCIM-tokens, der mangler at blive hashet igen, fjerner du `ENCRYPTION_SECRET_PREVIOUS_FILE` fra `config.env`, fjerner filen med den gamle nøgle og kører `npm start`.

### Tag den gamle nøgle ud af config.env

Kør `npm run rotate-encryption-secret` igen fra tid til anden. Når den ikke længere oplister nogen API-nøgle eller SCIM-token, der mangler at blive hashet igen, eller du har lavet nye til dem, den oplister, så tag `ENCRYPTION_SECRET_PREVIOUS` ud af `config.env`, og kør `npm start`. En bruger, der ikke havde logget ind inden da, logger ind efter at have nulstillet sin adgangskode. Indtil rotationen er færdig, starter OneUptime ikke uden den gamle nøgle: sæt den tilbage, og kør rotationen igen.
:::
@tab Kubernetes
:::steps
### Behold den gamle nøgle i en Secret

Kopiér den værdi, releasen kører med, til en Secret for sig. Med chartets egen Secret:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Ligger nøglen i en fil, som `ENCRYPTION_SECRET_FILE` nævner (for eksempel monteret fra et Secrets Store CSI-volume), behøver du ikke at kopiere den gamle nøgle til en Kubernetes-Secret: gem den gamle nøgle i endnu en fil i det samme hemmelighedslager (for eksempel `/mnt/secrets/encryption-secret-previous`), og peg `encryptionSecretRotation.previousSecret.file` mod den i næste trin.

### Kør pods med begge nøgler

Sæt den nye nøgle (`encryptionSecret`, eller den Secret, `externalSecrets.encryptionSecret` nævner), nævn den gamle, og opgrader:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Vent, til hver pod kører den nye release: en pod, der stadig kører med kun den gamle nøgle, skriver værdier, som rotationen skal finde igen.

Ligger nøglen i en fil, som vinder over `encryptionSecret`, så lad `encryptionSecret` være, som den er: peg `encryptionSecretRotation.previousSecret.file` mod den monterede fil med den gamle nøgle (det sætter `ENCRYPTION_SECRET_PREVIOUS_FILE` og holder den gamle nøgle ude af Kubernetes-Secrets), opgrader, og vent, til hver pod kører den nye udgivelse. Læg derefter den nye nøgle i filens hemmelighedslager, og genstart podene, som kun læser filen, når de starter: `kubectl rollout restart deployment -n <namespace>`. Rotations-Jobbet monterer de samme volumes, som gælder for hele chartet, og læser begge filer:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Kør rotations-Jobbet

Opgrader én gang til med `encryptionSecretRotation.runJob: true`. Jobbet `<release>-rotate-encryption-secret-<revision>` krypterer hver gemt værdi igen med den nye nøgle. Dets log siger, hvad det gjorde, og oplister de API-nøgler og SCIM-tokens, der endnu ikke er hashet igen:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Når det fejler, så opgrader igen for at køre det igen: det fortsætter.

### Tag den gamle nøgle ud af releasen

Når Jobbets log, eller en senere kørsel af det, ikke længere oplister nogen API-nøgle eller SCIM-token, der mangler at blive hashet igen, så sæt `runJob` tilbage til `false`, tøm `encryptionSecretRotation.previousSecret`, og opgrader. Indtil rotationen er færdig, starter pods ikke uden den gamle nøgle.
:::
:::

## De andre hemmeligheder

Ingen af disse krypterer det, OneUptime gemmer, så hver kan ændres med indstillingen alene, til den pris, der er nævnt.

Så længe `ONEUPTIME_SECRET` eller `REGISTER_PROBE_KEY` ikke er sat eller stadig er en værdi, som OneUptime-repositoriet leveres med, eller en adgangskode til et datalager stadig er en sådan, siger siden **OneUptime-tilstand** i Admin-dashboardet det og nævner indstillingen, men aldrig dens værdi.

### ONEUPTIME_SECRET

Klyngenøglen, som OneUptimes egne tjenester viser hinanden. På Docker Compose sætter du en ny værdi i `config.env` og kører `npm start`, som genopretter hver container med den. På Kubernetes sætter du `oneuptimeSecret` (eller `externalSecrets.oneuptimeSecret`) og opgraderer: indtil hver pod kører den nye release, afvises kald mellem en gammel pod og en ny.

### REGISTER_PROBE_KEY

Det, en sonde viser for at registrere sig som en global sonde. Sonder, der allerede er registreret, bliver ved med at virke. En sonde, du kører uden for installationen, registrerer sig med den nye værdi fra da af: sæt den også dér. På Docker Compose sætter du den i `config.env` og kører `npm start`; på Kubernetes sætter du `registerProbeKey` (eller `externalSecrets.registerProbeKey`) og opgraderer.

### Sonde- og Runner-nøgler

De medfølgende globale sonder og Runneren viser `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` og `GLOBAL_RUNNER_KEY` og registrerer sig igen med dem ved hver start: sæt en ny værdi i `config.env`, og kør `npm start`, uden huller i overvågningen. En sonde eller Runner, der er tilføjet til et projekt, har en nøgle, som OneUptime har lavet: knappen **Nulstil sondenøgle** på sondens side, eller knappen **Nulstil Runner-nøgle** på Runnerens side, laver en ny, som du derefter giver sonden eller Runneren. En rotation af `ENCRYPTION_SECRET` lader hver af disse nøgler blive ved med at virke.

### Adgangskoder til datalagre

`DATABASE_PASSWORD` er PostgreSQL's, og PostgreSQL tager den kun, når den opretter sin database: ændr adgangskoden i PostgreSQL først (`ALTER USER`), sæt derefter den samme værdi i `config.env`, og kør `npm start`. Den ClickHouse og den Valkey, Docker Compose kører, tager `CLICKHOUSE_PASSWORD` og `VALKEY_PASSWORD` ved hver start, så en ny værdi i `config.env` og `npm start` er nok, og ClickHouse beholder sine data. Et datalager, OneUptime ikke kører, får en ny adgangskode der, hvor det administreres, først og derefter i OneUptimes indstillinger eller dine Helm-værdier.

### VAPID-nøgler

`VAPID_PUBLIC_KEY` og `VAPID_PRIVATE_KEY` (chartets `vapid`-værdier) signerer browserens push-notifikationer. Et nyt par stopper hver browser, der abonnerer med det gamle: brugerne slår browsernotifikationer til igen. Sæt begge sammen, og kør derefter `npm start`, eller opgrader.

### Let's Encrypt-kontonøgle

`LETS_ENCRYPT_ACCOUNT_KEY` (chartets `letsEncrypt.accountKey` eller `letsEncrypt.existingSecret`) er den konto, OneUptime bestiller certifikater til brugerdefinerede domæner med. Står den tom, laver OneUptime en og gemmer den krypteret med `ENCRYPTION_SECRET`. En ny nøgle er en ny konto: certifikater, der allerede er udstedt, bliver ved med at virke, og fornyelser bestilles med den nye konto.
