# Nødgendannelse

Hvad du mister med en disk, et volume eller en hel server, hvor mange data hver måde at tage backup på kan miste, hvor lang tid en gendannelse tager, og hvordan du tjekker, at dine backups kan gendannes, før du får brug for dem. Kommandoerne er dem fra OneUptime 18.4, dens scripts og dens Helm-chart.

:::cards
- [Hvad hvert volume indeholder](#hvad-hvert-volume-indeholder): Hvad det koster at miste det, hvordan du gendanner, og om OneUptime fortæller dig det.
- [Hvor meget en backup kan miste](#hvor-meget-en-backup-kan-miste): Gendannelsespunktet og en vejledende gendannelsestid for hver måde at tage backup på.
- [Øv en gendannelse](#øv-en-gendannelse): Gendan en backup, hvor den ikke erstatter noget, tjek den, og tag tid på den.
- [Opbevar disse uden for serveren](#opbevar-disse-uden-for-serveren): Backupperne, nøglerne og licensen.
- [Hvornår du skal slå VALKEY_APPEND_ONLY til](#hvornår-du-skal-slå-valkey_append_only-til): Sjældent, og kun hvor en Valkey kører. En genstart af den mister intet arbejde i kø.
:::

## Hvad hvert volume indeholder

OneUptime gemmer sine data i to datalagre. PostgreSQL indeholder alt, hvad du har sat op: mister du det uden en backup, starter du forfra fra ingenting. ClickHouse indeholder telemetrien, som OneUptime kan køre uden. Hvor der også kører en Valkey, som på Kubernetes, indeholder den cacher, tællere og låse, som OneUptime danner igen.

### Volumes på Docker Compose

Docker Compose gemmer hvert datalager i et Docker-volume, der er opkaldt efter projektet: `oneuptime_` og volumets navn, medmindre du har ændret `COMPOSE_PROJECT_NAME`. `docker volume ls` oplister dem.

| Volume | Hvad det indeholder | Hvad det koster at miste det | Sådan gendanner du | Fortæller OneUptime dig det? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Alt, hvad du har sat op: projekter, monitorer, hændelser, vagtpolitikker, statussider, brugere, uploadede filer og serverens egne indstillinger. | Alt. OneUptime starter forfra som en ny server uden konti. | Gendan den seneste backup med `npm run restore` (se [Backup og gendannelse](/docs/installation/docker-compose#backup-og-gendannelse)), eller Enterprise Editions (se [Gendan en sikkerhedskopi](/docs/installation/backups#gendan-en-sikkerhedskopi)). | Nej: den viser sin tilmeldingsside, som en ny server gør. Så længe PostgreSQL ikke svarer, viser **OneUptime-tilstand** fundet **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | PostgreSQL 17's data, når `npm run upgrade-postgres` har flyttet alt, hvad `oneuptime_postgres` indeholdt, dertil: `config.env` siger så `POSTGRES_VOLUME=postgres-17`. | Alt, som det ville koste at miste `oneuptime_postgres` før flytningen. Indtil du fjerner `oneuptime_postgres`, beholder det dataene fra før flytningen, uden det, der er skrevet siden. | Gendan den seneste backup med `npm run restore`, som for `oneuptime_postgres`. | Nej, som for `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Protokoller, metrikker, spor, undtagelser og monitorlogs samt ClickHouse Keepers registreringer af tabellerne, som ClickHouse skal bruge for at skrive til dem. | Telemetrihistorikken. OneUptime opretter tomme tabeller, når den starter, og gemmer ny telemetri fra da af. | Gendan en ClickHouse-backup (se [Gendan ClickHouse på den nye server](/docs/installation/move#gendan-clickhouse-på-den-nye-server)), eller start med tomme tabeller. | Nej. Så længe ClickHouse ikke svarer: **ClickHouse** (`clickhouse`). Når dens disk bliver fyldt: **ClickHouse-disk** (`clickhouse-disk`). |
| `oneuptime_valkey` | Intet, medmindre en Valkey kører, med `ha` i `COMPOSE_PROFILES`, og `VALKEY_APPEND_ONLY=yes`: så OneUptimes cache. | Højst tællere som dem for hastighedsgrænserne: de job, der venter på at køre, og alt andet, der ikke må gå tabt, er i PostgreSQL. | Intet at gendanne. OneUptime fylder sin cache igen. | Nej. Så længe Valkey ikke svarer: **Valkey** (`valkey`). Når den ikke kan skrive til volumet: **Valkey-persistens** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | ClamAVs malwaresignaturer, når `COMPOSE_PROFILES=clamav` kører den. | En ny download af signaturerne. Uploads afvises, indtil ClamAV svarer. | Intet at gendanne: ClamAV downloader dem, når den starter. | Nej. |
| `oneuptime_sip-voice-gateway-voices` | De Piper-stemmer, der er lagt i den til SIP Voice Gateway, når `COMPOSE_PROFILES=sip-voice-gateway` kører den. | Disse stemmer. Gatewayen taler sine opkald med eSpeak-NG, som dens image indeholder, indtil de lægges i den igen. | Læg Piper-filerne `.onnx` og deres `.onnx.json`-filer i den igen (se [Air-gapped SMS og opkald](/docs/self-hosted/air-gapped-sms-and-calls)). | Nej. |
| `oneuptime_telemetry-wal` | De protokoller, metrikker og spor, som appen har taget imod og endnu ikke har skrevet til ClickHouse, i en mappe for hver app-container. Volumet er tomt, undtagen når ClickHouse er væk eller optaget. | Den telemetri, selv om dens afsendere fik at vide, at den var modtaget. Så længe ClickHouse svarer, intet: appen skriver det, den tager imod, til ClickHouse inden for få sekunder. | Intet at gendanne: Docker opretter volumet igen ved næste `npm start`. En container, der starter, skriver det til ClickHouse, som de stoppede containere efterlod i det. | Nej. Så længe ClickHouse ikke svarer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | Nøglen, som `probe-1` og `browser-runner` kender hinanden på, og som laves på ny ved hver start. | Intet. | Intet at gendanne. | Nej. |

Uden Valkey holder `app` det i sin egen hukommelse, som Valkey ellers ville holde. Den skriver det til PostgreSQL, når den stopper, så der går intet tabt, når du genstarter eller opdaterer OneUptime. Bliver den dræbt, eller svigter dens server, bliver alle, den var ved at tilkalde, stadig tilkaldt: kun de sidste sekunder af nogle få optællinger går tabt, og den, der var ved at logge ind i det øjeblik, begynder forfra. Giver du senere OneUptime en Valkey, eller slår du den fra igen, flytter det, der er talt, med, og det, der ikke må gå tabt, bliver i PostgreSQL.

To ting i mappen `oneuptime` er lige så vigtige:

- **`config.env`** indeholder `ENCRYPTION_SECRET` og de andre nøgler, medmindre OneUptime læser en fra en fil, f.eks. den, `ENCRYPTION_SECRET_FILE` nævner: den fil er lige så vigtig. OneUptime starter ikke på en database, der er krypteret med en anden `ENCRYPTION_SECRET`, og dens log og `npm run doctor` siger hvorfor. På en database fra før OneUptime tjekkede sin nøgle starter den, de loginoplysninger, den gemmer, læses som tomme, login med adgangskode fejler, og **OneUptime-tilstand** viser fundet **Krypteringshemmelighed** (`encryption-secret-mismatch`). Se [Hemmeligheder](/docs/self-hosted/secrets).
- **`Backups`** indeholder de backups, `npm run backup` tager. En disk, der fejler, tager dem med sig, medmindre de er kopieret væk fra serveren.

### Volumes på Kubernetes

Chartet gemmer hvert datalager på en PersistentVolumeClaim, hvor `<release>` er navnet på din release. `kubectl get pvc -n <namespace>` oplister dem.

| Volume | Hvad det indeholder | Hvad det koster at miste det | Sådan gendanner du | Fortæller OneUptime dig det? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Den indbyggede PostgreSQL: alt, hvad du har sat op, som på Docker Compose. | Alt. OneUptime starter forfra som en ny server uden konti. | Gendan den seneste backup: din clouds snapshot af volumet, et dump (se [Gendan den indbyggede PostgreSQL fra et dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)) eller Enterprise Editions backup (se [Gendan en sikkerhedskopi](/docs/installation/backups#gendan-en-sikkerhedskopi)). | Nej, som på Docker Compose. Så længe PostgreSQL ikke svarer: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Den indbyggede ClickHouse: telemetrien og dens Keepers registreringer af tabellerne. | Telemetrihistorikken. | Gendan en ClickHouse-backup: Enterprise Editions eller ClickHouses egen (se [Gendan ClickHouse på Kubernetes](/docs/installation/move#gendan-clickhouse-på-kubernetes)). Eller start med tomme tabeller, som migrerings-Jobbet opretter ved næste `helm upgrade`. | Nej. Så længe ClickHouse ikke svarer: **ClickHouse** (`clickhouse`). Når dens disk bliver fyldt: **ClickHouse-disk** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Kun med `valkey.master.persistence.enabled`: OneUptimes cache. | Højst tællere som dem for hastighedsgrænserne: de job, der venter på at køre, og alt andet, der ikke må gå tabt, er i PostgreSQL. | Intet at gendanne. | Nej. Så længe den ikke svarer: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Med CloudNativePG: én kopi af PostgreSQL for hver instans. | Ét: intet, da de andre indeholder de samme data. At miste den primæres kan miste de seneste skrivninger, som standby-instanserne endnu ikke havde modtaget. Dem alle: alt. | Ét: CloudNativePG bygger instansen igen ud fra de andre. Dem alle: gendan et volume-snapshot (se [Gendan CloudNativePG-klyngen fra et volume-snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Nej. Så længe PostgreSQL ikke svarer: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, ét for hver ClickHouse-replika | Med Altinity-operatoren: én kopi af telemetrien for hver replika. | Ét: intet, så længe den anden replika indeholder de samme data. Dem alle: telemetrihistorikken. | Ét: når replikaen kører på et nyt volume, så tjek på **OneUptime-tilstand > ClickHouse**, at den har indhentet de andre. Dem alle: som for den indbyggede ClickHouse. | **OneUptime-tilstand > ClickHouse** viser en replika, der er bagud eller mangler (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Med Altinity-operatoren: ClickHouse Keeper, som holder registreringerne af de replikerede tabeller. | Ét: intet, da de to andre stadig er enige. Mere end ét: ClickHouses tabeller kan blive skrivebeskyttede, og ny telemetri gemmes ikke. | Ét: det nye indhenter de to andre. Mere end ét: når Keeper kører, så kør [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) på hver tabel, der er skrivebeskyttet. | **OneUptime-tilstand > ClickHouse** viser de skrivebeskyttede replikaer og forbindelsen til Keeper (Enterprise Edition). |

Nøglerne ligger ikke på et volume: chartet gemmer dem i Secret'en `<release>-secrets`, medmindre du sætter dem i dine værdier. `helm uninstall` lader den Secret og volumes blive, og sletning af namespacet sletter begge. Opbevar en kopi af nøglerne uden for klyngen: se [Gem dine nøgler](/docs/installation/kubernetes#gem-dine-nøgler).

Den telemetri, som appens og ingest-tjenestens pods har taget imod og endnu ikke har skrevet til ClickHouse, ligger heller ikke på et volume: en Deployments pods beholder ingen disk. Når en pod stopper, mens ClickHouse er væk, giver den de rækker videre til en anden pod i sin Deployment, som gemmer dem i sin egen write-ahead-log og skriver dem til ClickHouse, så snart den kan. En pod, der stopper, uden at en anden kører, eller som bliver stoppet, før den er færdig, mister dem.

## Hvor meget en backup kan miste

En gendannelse bringer det øjeblik tilbage, hvor dens backup blev taget, og mister det, der blev skrevet efter: tiden mellem to backups er, hvor meget du kan miste, dit gendannelsespunkt. Hvor lang tid en gendannelse tager, din gendannelsestid, afhænger af datamængden og dine diske.

| Sådan tager du backup | Gendannelsespunkt: hvad en gendannelse kan miste | Gendannelsestid, vejledende |
| --- | --- | --- |
| `npm run backup`, hver nat (Docker Compose) | Op til en dag: den kører kl. 03:00, serverens tid (`BACKUP_AT`). Kun PostgreSQL, medmindre du også tager backup af ClickHouse. Når serveren går tabt, er kun de backups, der er kopieret væk fra den, tilbage. | Kopieringen tilbage, gendannelsen af PostgreSQL (nedenfor) og et par minutter til at stoppe OneUptime og starte den igen. |
| Enterprise Editions backups | Op til tiden mellem to backups, fra en time til en uge (**Hvor ofte**), og den tid, en backup tager. | Download af backuppen fra dit lager, gendannelsen af PostgreSQL (nedenfor) og gendannelsen af ClickHouse, som kopierer dens backup tilbage. |
| CloudNativePG's volume-snapshots (Kubernetes) | Op til tiden mellem to snapshots: en dag med tidsplanen i [Tag backup af dine data](/docs/installation/kubernetes#tag-backup-af-dine-data). Kun PostgreSQL. | Som regel minutter, uanset størrelsen: den nye klynges volume laves ud fra snapshottet. |
| Din clouds snapshots af volumes | Op til tiden mellem to snapshots. | Som regel minutter, uanset størrelsen: hvert volume laves ud fra sit snapshot. |
| Et dump af chartets indbyggede PostgreSQL, taget manuelt | Alt siden du sidst tog et. | Kopieringen tilbage, gendannelsen af PostgreSQL (nedenfor) og tiden til at stoppe OneUptime og starte den igen. |

Som målestok, med `pg_restore` i ét job, som `npm run restore` kører den, på en travl cloudserver med SSD-lager og PostgreSQL 15: OneUptimes 1.200 tabeller og deres 4.900 indekser, uden rækker, tog halvandet minut, og en tabel på 2,5 GB med tre indekser, et dump på 370 MB, tog ét minut. Regn derfor med et par minutter og omkring et halvt minut mere for hver GB database. Tabeller med mange indekser og langsommere diske tager længere tid. Hos nogle clouds læser et volume, der er lavet ud fra et snapshot, langsomt i starten, indtil dets data er hentet fra snapshottet. Dine egne tal kommer fra en øvelse: se [Øv en gendannelse](#øv-en-gendannelse).

### Ingen gendannelse til et vilkårligt tidspunkt

Ingen udgave af OneUptime har gendannelse til et vilkårligt tidspunkt (point-in-time recovery). Hver måde ovenfor bringer det øjeblik tilbage, hvor dens backup eller snapshot blev taget, aldrig et øjeblik imellem to. For at gendanne PostgreSQL til et vilkårligt øjeblik skal dens write-ahead-log arkiveres, efterhånden som den skrives, hvilket OneUptime ikke sætter op:

- **En PostgreSQL, du selv kører**, med [pgBackRest](https://pgbackrest.org) eller [WAL-G](https://github.com/wal-g/wal-g), der arkiverer dens write-ahead-log til et lager uden for dens server.
- **En administreret PostgreSQL**, f.eks. Amazon RDS, Google Cloud SQL eller Azure Database for PostgreSQL, som tilbyder gendannelse til et vilkårligt tidspunkt i så mange dage, du vælger. Se [Til en administreret PostgreSQL](/docs/installation/move#til-en-administreret-postgresql).
- **CloudNativePG med [Barman Cloud-pluginet](https://cloudnative-pg.io/plugin-barman-cloud/)**, som arkiverer write-ahead-loggen til objektlager. Chartet sætter det ikke op.

ClickHouse har heller ingen gendannelse til et vilkårligt tidspunkt: en ClickHouse-backup er det øjeblik, den blev taget.

### PostgreSQL's og ClickHouses backups tages på forskellige tidspunkter

`npm run backup` og Enterprise Edition tager backup af PostgreSQL først og derefter af ClickHouse. PostgreSQL-backuppen er det øjeblik, dens dump startede. ClickHouse-backuppen starter, når dumpet er færdigt, og er hver tabel, som den var, da ClickHouse læste den. Så ClickHouse indeholder lidt mere: telemetrien og monitorlogs fra de minutter, dumpet tog: et halvt minut for tabellen på 2,5 GB ovenfor. Snapshots af to volumes ligger lige så langt fra hinanden som de øjeblikke, de blev taget, medmindre dit lager tager dem sammen. Docker Compose holder som regel begge volumes på én disk, og et snapshot af den disk tager begge i samme øjeblik.

Gendannet sammen virker de to stadig sammen: telemetrien fra de minutter kan nævne monitorer, hændelser eller tjenester, som den gendannede PostgreSQL ikke har. Gendanner du kun PostgreSQL, beholder ClickHouse den telemetri, der er skrevet siden backuppen, for monitorer og tjenester, der måske ikke længere findes.

## Øv en gendannelse

Indtil en backup er blevet gendannet, ved du ikke, at den kan gendannes. Gendan en, hvor den ikke erstatter noget, tjek, hvad den indeholder, og tag tid på den: den tid er det meste af din gendannelsestid. Gør det, når dine backups kører, efter hver opgradering til en ny hovedversion og med få måneders mellemrum.

### Øv på Docker Compose

`npm run restore` gendanner til en database med et andet navn, mens OneUptime bliver ved med at køre på sin egen. Kør den uden `--with-clickhouse`, som ville erstatte ClickHouses tabeller. Mellem øvelserne gendanner `npm run backup -- --verify`, eller `BACKUP_VERIFY=weekly` i `config.env`, dumpet i en midlertidig PostgreSQL og siger, om det kan gendannes: se [Tjek, at en backup kan gendannes](/docs/installation/docker-compose#tjek-at-en-backup-kan-gendannes).

:::steps
#### Peg gendannelsen mod en midlertidig database

Sæt i `config.env` `DATABASE_RESTORE_NAME` til en database, der ikke findes:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Gendan den nyeste backup i den

```bash
time npm run restore
```

Før den spørger, så tjek, at den nævner `oneuptimedb_rehearsal` som måldatabasen. Den tjekker, at `ENCRYPTION_SECRET` i `config.env` er den nøgle, backuppen blev taget med (med `ENCRYPTION_SECRET_FILE` sat kan den ikke, og det siger den), gendanner backuppen i `oneuptimedb_rehearsal` og lader OneUptime køre videre. For at øve på den kopi, der forlod serveren, skal du først lægge den i mappen `Backups` og nævne den: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Tjek, hvad den midlertidige database indeholder

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Tallene er dem fra den dag, backuppen blev taget.

#### Slet den midlertidige database

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Sæt derefter `DATABASE_RESTORE_NAME` i `config.env` tilbage til `oneuptimedb`, eller til dit `DATABASE_NAME`, hvis du har ændret den.
:::

Øv én gang om året tabet af hele serveren: følg på en anden server [Docker Compose til Docker Compose](/docs/installation/move#docker-compose-til-docker-compose) med kun det, du opbevarer uden for serveren.

### Øv Enterprise Editions backups

Øv på en staging-installation, aldrig på produktion: en gendannelse erstatter dataene i den installation, den kører på. Staging gendanner backuppen fra sit eget lager, så den beholder sine egne backupindstillinger og tager aldrig backup til dit produktionslager. Mellem øvelserne gendanner den ugentlige [gendannelsesøvelse](/docs/installation/backups#gendannelsesøvelser) den nyeste backup i midlertidige databaser ved siden af de rigtige, og Serveropsætning viser, hvornår en sidst bestod.

:::steps
#### Kopiér en backup til sit eget lager

Vælg en backup på produktion, for eksempel den nyeste i **Indstillinger → Sikkerhedskopier**, og kopiér dens mappe, `oneuptime/backups/<backup>/` med alt indhold, fra din destination til en bucket eller container, der ikke bruges til andet, under den samme sti. Staging-installationen læser og skriver så dér, aldrig i dine produktionsbackups.

#### Installér en staging-installation af OneUptime

Installér Enterprise Edition på en anden server eller klynge, i den version, der lavede backuppen, eller en nyere, med produktionens `ENCRYPTION_SECRET` (se [Flyt OneUptime](/docs/installation/move)). En gendannelse kræver ingen licens, så en ny installation i sin prøveperiode kan gendanne.

#### Gendan backuppen på staging-installationen

Opsæt på staging-installationen i **Indstillinger → Sikkerhedskopier** dens egen bucket som destination. Backuppen vises dér: gendan den, som [Gendan en sikkerhedskopi](/docs/installation/backups#gendan-en-sikkerhedskopi) siger, og notér, hvor lang tid det tager.

#### Tjek staging-installationen, og fjern den derefter

Log ind med en konto fra produktion, find dine monitorer, og åbn **OneUptime-tilstand**: den viser intet fund **Krypteringshemmelighed**. Gendannelsen beholdt staging-installationens egne backupindstillinger, så den tog aldrig backup til dit produktionslager. Afinstallér den, og slet dens bucket.
:::

### Øv på Kubernetes

- **Den indbyggede PostgreSQL:** gendan et dump i en ny database ved siden af OneUptimes, som bliver ved med at køre: kør trin 2 og 3 i [Gendan den indbyggede PostgreSQL fra et dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), tjek rækkerne, og slet derefter den nye database.
- **CloudNativePG:** gendan et volume-snapshot i en klynge for sig ved siden af OneUptimes: kør trin 1 og 2 i [Gendan CloudNativePG-klyngen fra et volume-snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), sammenlign dens data med OneUptimes, og slet derefter den klynge: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Opbevar disse uden for serveren

En kopi på serverens egen disk går tabt med den disk. Opbevar disse et andet sted, f.eks. i en anden region eller en anden cloudkonto:

- **Backupperne.** På Docker Compose kopierer `BACKUP_OFFSITE_DESTINATION` hver af dem væk fra serveren: se [Kopiér backupperne væk fra serveren](/docs/installation/docker-compose#kopiér-backupperne-væk-fra-serveren). Enterprise Edition skriver sine backups til et lager, du vælger: vælg et lager, der ikke er på samme server eller klynge. Opbevar din clouds snapshots i en anden region eller konto, hvor din cloud tillader det.
- **Nøglerne.** På Docker Compose `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` kopierer den ved siden af hver backup, krypteret med en adgangsfrase, du opbevarer et andet sted, f.eks. i en adgangskodeadministrator. En nøgle, OneUptime læser fra en fil (se [Læs hemmeligheder fra filer](/docs/self-hosted/hardening#læs-hemmeligheder-fra-filer)), er ikke med i den kopi: opbevar også filen. På Kubernetes dine værdier og Secret'en `<release>-secrets`: se [Kopiér værdierne og nøglerne](/docs/installation/move#kopiér-værdierne-og-nøglerne). Uden `ENCRYPTION_SECRET` starter OneUptime ikke på en gendannet database.
- **Backupdestinationen.** På Enterprise Edition bucketen, dens region eller endpoint og en nøgle, der må læse den. OneUptime gemmer dem i den database, backupperne gendanner, så en ny installation skal have dem fra et andet sted for at finde backupperne.
- **Licensen.** Behold din licensnøgle: en gendannet database bringer sin licens tilbage, og en ny, tom database skal bruge nøglen for at aktivere. Et offline-licenstoken virker kun på den installation, det blev udstedt til. Se [Licenser](/docs/self-hosted/enterprise#licenser).

### Behold den offline Enterprise-licens ved nødgendannelse

En Enterprise-installations `instanceId` ligger i PostgreSQL (`GlobalConfig`), og hvert signeret offline-licenstoken er bundet til det `instanceId`:

- Kold gendannelse (backup eller snapshot af PostgreSQL): når du gendanner PostgreSQL på en ny server eller klynge i stedet for den gamle, gendannes det oprindelige `instanceId` også. Produktionens offline-licenstoken (uanset om det er gendannet i PostgreSQL eller monteret via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) er stadig gyldigt lige efter gendannelsen.
- Varm standby (en separat, tom PostgreSQL-database): en standby, der er sat op fra bunden, danner et andet `instanceId`. Giv en varm standby sit eget offline-token, hvis den kører før failover, eller peg den mod en replikeret eller gendannet kopi af produktionens PostgreSQL, så den overtager produktionens `instanceId`, når den gøres til produktion.
- Se [Deklarative offline-licenser med GitOps](/docs/self-hosted/enterprise#deklarative-offline-licenser-med-gitops) om rotation af Kubernetes-Secret'en og om tokens til andet end produktion.

## Hvornår du skal slå VALKEY_APPEND_ONLY til

Sjældent, og kun hvor en Valkey kører: på Kubernetes eller på Docker Compose med `ha` i `COMPOSE_PROFILES`. Uden en gør indstillingen ingenting. Valkey holder OneUptimes cache samt kortlivede tællere og låse. Som den leveres, gemmer den intet på disken, så en genstart af den, ved en genstart af serveren, en opdatering af dens image eller et nedbrud, tømmer den, og OneUptime fylder den igen undervejs. De job, der venter på at køre, er i PostgreSQL, så ingen går tabt.

Slå det til for at bevare tællerne, for eksempel dem for hastighedsgrænserne, hen over en genstart. På Docker Compose sætter du det i `config.env` og kører derefter `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey skriver så en append-only-fil til sin volume, højst et sekund bagud, som tager diskplads op til omkring `VALKEY_MAX_MEMORY` og hukommelse til den kopi, den laver, når den omskriver filen. På Kubernetes gør `valkey.master.persistence.enabled: true` det samme.

Når Valkey ikke kan skrive sin fil, viser **OneUptime-tilstand** fundet **Valkey-persistens** (`valkey-persistence-failed`).

## Næste trin

:::cards
- [Backup og gendannelse](/docs/installation/docker-compose#backup-og-gendannelse): `npm run backup` og `npm run restore` på Docker Compose.
- [Sikkerhedskopier](/docs/installation/backups): Enterprise Editions backups, efter en tidsplan, til et lager, du ejer.
- [Flyt OneUptime](/docs/installation/move): Gendan en installation på en ny server eller klynge.
:::
