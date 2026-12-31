# Katastrofegjenoppretting

Hva du mister med en disk, et volum eller en hel server, hvor mye data hver måte å ta sikkerhetskopi på kan miste, hvor lang tid en gjenoppretting tar, og hvordan du sjekker at sikkerhetskopiene dine kan gjenopprettes før du trenger dem. Kommandoene gjelder OneUptime 18.4, skriptene og Helm-chartet.

:::cards
- [Hva hvert volum inneholder](#hva-hvert-volum-inneholder): Hva det koster å miste det, hvordan du gjenoppretter, og om OneUptime sier fra.
- [Hvor mye en sikkerhetskopi kan miste](#hvor-mye-en-sikkerhetskopi-kan-miste): Gjenopprettingspunktet og en veiledende gjenopprettingstid for hver måte å ta sikkerhetskopi på.
- [Øv på en gjenoppretting](#øv-på-en-gjenoppretting): Gjenopprett en sikkerhetskopi der den ikke erstatter noe, sjekk den, og ta tiden.
- [Oppbevar disse utenfor serveren](#oppbevar-disse-utenfor-serveren): Sikkerhetskopiene, nøklene og lisensen.
- [Når du bør slå på VALKEY_APPEND_ONLY](#når-du-bør-slå-på-valkey_append_only): Sjelden, og bare der en Valkey kjører. En omstart av den mister ikke noe arbeid i kø.
:::

## Hva hvert volum inneholder

OneUptime lagrer dataene sine i to datalagre. PostgreSQL inneholder alt du konfigurerer: Mister du den uten en sikkerhetskopi, begynner du på nytt fra ingenting. ClickHouse inneholder telemetrien, som OneUptime kan kjøre uten. Der det også kjører en Valkey, som på Kubernetes, inneholder den cacher, tellere og låser, som OneUptime lager på nytt.

### Volumer på Docker Compose

Docker Compose lagrer hvert datalager i et Docker-volum som er oppkalt etter prosjektet: `oneuptime_` og volumets navn, med mindre du har endret `COMPOSE_PROJECT_NAME`. `docker volume ls` lister dem opp.

| Volum | Hva det inneholder | Hva det koster å miste det | Slik gjenoppretter du | Sier OneUptime fra? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Alt du konfigurerer: prosjekter, monitorer, hendelser, vaktpolicyer, statussider, brukere, opplastede filer og serverens egne innstillinger. | Alt. OneUptime starter på nytt som en ny server, uten kontoer. | Gjenopprett den siste sikkerhetskopien med `npm run restore` (se [Sikkerhetskopiering og gjenoppretting](/docs/installation/docker-compose#sikkerhetskopiering-og-gjenoppretting)), eller Enterprise Editions (se [Gjenopprett en sikkerhetskopi](/docs/installation/backups#gjenopprett-en-sikkerhetskopi)). | Nei: Den viser registreringssiden sin, slik en ny server gjør. Mens PostgreSQL ikke svarer, lister **OneUptime-tilstand** opp **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | Dataene til PostgreSQL 17, når `npm run upgrade-postgres` har flyttet dit alt `oneuptime_postgres` inneholdt: `config.env` sier da `POSTGRES_VOLUME=postgres-17`. | Alt, slik det ville vært å miste `oneuptime_postgres` før flyttingen. Til du fjerner `oneuptime_postgres`, beholder den dataene fra før flyttingen, uten det som er skrevet siden. | Gjenopprett den siste sikkerhetskopien med `npm run restore`, som for `oneuptime_postgres`. | Nei, som for `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Logger, målinger, traces, unntak og monitorlogger, og ClickHouse Keepers oversikt over tabellene, som ClickHouse trenger for å skrive til dem. | Telemetrihistorikken. OneUptime oppretter tomme tabeller når den starter, og beholder ny telemetri fra da av. | Gjenopprett en ClickHouse-sikkerhetskopi (se [Gjenopprett ClickHouse på den nye serveren](/docs/installation/move#gjenopprett-clickhouse-på-den-nye-serveren)), eller start med tomme tabeller. | Nei. Mens ClickHouse ikke svarer: **ClickHouse** (`clickhouse`). Når disken fylles: **ClickHouse-disk** (`clickhouse-disk`). |
| `oneuptime_valkey` | Ingenting, med mindre en Valkey kjører, med `ha` i `COMPOSE_PROFILES`, og `VALKEY_APPEND_ONLY=yes`: da OneUptimes cache. | Høyst tellere som dem for hastighetsgrensene: jobbene som venter på å kjøre, og alt annet som ikke må gå tapt, er i PostgreSQL. | Ingenting å gjenopprette. OneUptime fyller cachen sin igjen. | Nei. Mens Valkey ikke svarer: **Valkey** (`valkey`). Når den ikke kan skrive til volumet: **Valkey-persistens** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | ClamAVs signaturer for skadevare, når `COMPOSE_PROFILES=clamav` kjører den. | En ny nedlasting av signaturene. Opplastinger avvises til ClamAV svarer. | Ingenting å gjenopprette: ClamAV laster dem ned når den starter. | Nei. |
| `oneuptime_sip-voice-gateway-voices` | Piper-stemmene som er lagt i den for SIP Voice Gateway, når `COMPOSE_PROFILES=sip-voice-gateway` kjører den. | Disse stemmene. Gatewayen leser opp samtalene sine med eSpeak-NG, som imaget dens har, til de legges i den igjen. | Legg Piper-filene `.onnx` og `.onnx.json`-filene deres i den igjen (se [Air-gapped SMS og anrop](/docs/self-hosted/air-gapped-sms-and-calls)). | Nei. |
| `oneuptime_telemetry-wal` | Loggene, målingene og tracene appen har tatt imot og ennå ikke har skrevet til ClickHouse, i en egen mappe for hver app-container. Volumet er tomt, unntatt når ClickHouse er borte eller opptatt. | Den telemetrien, selv om avsenderne fikk beskjed om at den var mottatt. Så lenge ClickHouse svarer, ingenting: appen skriver det den tar imot, til ClickHouse i løpet av sekunder. | Ingenting å gjenopprette: Docker lager volumet på nytt ved neste `npm start`. En container som starter, skriver til ClickHouse det de stoppede containerne har latt ligge i volumet. | Nei. Mens ClickHouse ikke svarer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | Nøkkelen `probe-1` og `browser-runner` kjenner hverandre på, laget på nytt ved hver start. | Ingenting. | Ingenting å gjenopprette. | Nei. |

Uten Valkey holder `app` det Valkey ville holdt, i sitt eget minne. Den skriver det til PostgreSQL når den stopper, så ingenting går tapt når du starter OneUptime på nytt eller oppdaterer det. Blir den drept, eller svikter serveren, blir alle den skulle til å varsle, likevel varslet: bare de siste sekundene av noen få tellinger går tapt, og den som logget inn akkurat da, begynner på nytt. Gir du OneUptime en Valkey senere, eller slår du den av igjen, flyttes det som er talt, med, og det som ikke må gå tapt, blir i PostgreSQL.

To ting i mappen `oneuptime` betyr like mye:

- **`config.env`** inneholder `ENCRYPTION_SECRET` og de andre nøklene, med mindre OneUptime leser en av dem fra en fil, som den `ENCRYPTION_SECRET_FILE` nevner: Den filen betyr like mye. OneUptime starter ikke på en database som er kryptert med en annen `ENCRYPTION_SECRET`, og loggen og `npm run doctor` sier hvorfor. På en database fra før OneUptime sjekket nøkkelen sin starter den, påloggingsinformasjonen den lagrer leses som tom, pålogginger med passord feiler, og **OneUptime-tilstand** lister opp **Krypteringshemmelighet** (`encryption-secret-mismatch`). Se [Hemmeligheter](/docs/self-hosted/secrets).
- **`Backups`** inneholder sikkerhetskopiene `npm run backup` lager. En disk som svikter, tar dem med seg, med mindre de er kopiert bort fra serveren.

### Volumer på Kubernetes

Chartet lagrer hvert datalager på et PersistentVolumeClaim, der `<release>` er navnet på releasen din. `kubectl get pvc -n <namespace>` lister dem opp.

| Volum | Hva det inneholder | Hva det koster å miste det | Slik gjenoppretter du | Sier OneUptime fra? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Den innebygde PostgreSQL: alt du konfigurerer, som på Docker Compose. | Alt. OneUptime starter på nytt som en ny server, uten kontoer. | Gjenopprett den siste sikkerhetskopien: skyleverandørens øyeblikksbilde av volumet, en dump (se [Gjenopprett den innebygde PostgreSQL fra en dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), eller Enterprise Editions sikkerhetskopi (se [Gjenopprett en sikkerhetskopi](/docs/installation/backups#gjenopprett-en-sikkerhetskopi)). | Nei, som på Docker Compose. Mens PostgreSQL ikke svarer: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Den innebygde ClickHouse: telemetrien, og Keeperens oversikt over tabellene. | Telemetrihistorikken. | Gjenopprett en ClickHouse-sikkerhetskopi: Enterprise Editions, eller ClickHouses egen (se [Gjenopprett ClickHouse på Kubernetes](/docs/installation/move#gjenopprett-clickhouse-på-kubernetes)). Eller start med tomme tabeller, som migrate-jobben oppretter ved neste `helm upgrade`. | Nei. Mens ClickHouse ikke svarer: **ClickHouse** (`clickhouse`). Når disken fylles: **ClickHouse-disk** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Bare med `valkey.master.persistence.enabled`: OneUptimes cache. | Høyst tellere som dem for hastighetsgrensene: jobbene som venter på å kjøre, og alt annet som ikke må gå tapt, er i PostgreSQL. | Ingenting å gjenopprette. | Nei. Mens den ikke svarer: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Med CloudNativePG: én kopi av PostgreSQL for hver instans. | Ett av dem: ingenting, siden de andre har de samme dataene. Å miste primærens volum kan miste de siste skrivingene som standby-instansene ikke hadde mottatt ennå. Alle sammen: alt. | Ett av dem: CloudNativePG bygger instansen på nytt fra de andre. Alle sammen: Gjenopprett et volum-øyeblikksbilde (se [Gjenopprett CloudNativePG-klyngen fra et volum-øyeblikksbilde](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Nei. Mens PostgreSQL ikke svarer: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, ett for hver ClickHouse-replika | Med Altinity-operatoren: én kopi av telemetrien for hver replika. | Ett av dem: ingenting, så lenge den andre replikaen har de samme dataene. Alle sammen: telemetrihistorikken. | Ett av dem: Når replikaen kjører på et nytt volum, sjekker du på **OneUptime-tilstand > ClickHouse** at den har tatt igjen de andre. Alle sammen: som for den innebygde ClickHouse. | **OneUptime-tilstand > ClickHouse** lister opp en replika som ligger etter eller mangler (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Med Altinity-operatoren: ClickHouse Keeper, som holder oversikten over de replikerte tabellene. | Ett av dem: ingenting, siden de to andre fortsatt er enige. Mer enn ett: ClickHouses tabeller kan bli skrivebeskyttet, og ny telemetri lagres ikke. | Ett av dem: Den nye henter inn det den mangler fra de to andre. Mer enn ett: Når Keeper kjører, kjører du [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) på hver tabell som er skrivebeskyttet. | **OneUptime-tilstand > ClickHouse** viser de skrivebeskyttede replikaene og Keeper-tilkoblingen (Enterprise Edition). |

Nøklene ligger ikke på et volum: Chartet holder dem i Secret-en `<release>-secrets`, med mindre du setter dem i verdiene dine. `helm uninstall` lar den Secret-en og volumene stå, og sletter du navnerommet, slettes begge. Oppbevar en kopi av nøklene utenfor klyngen: se [Ta vare på nøklene dine](/docs/installation/kubernetes#ta-vare-på-nøklene-dine).

Telemetrien som podene til appen og inntakslaget har tatt imot og ennå ikke har skrevet til ClickHouse, ligger heller ikke på noe volum: podene i en Deployment beholder ingen disk. Når en pod stopper mens ClickHouse er borte, gir den disse radene videre til en annen pod i sin Deployment, som lagrer dem i sin egen write-ahead-logg og skriver dem til ClickHouse så snart den kan. En pod som stopper uten at en annen kjører, eller som blir stoppet før den er ferdig, mister dem.

## Hvor mye en sikkerhetskopi kan miste

En gjenoppretting henter tilbake øyeblikket sikkerhetskopien ble tatt, og mister det som ble skrevet etterpå: Tiden mellom to sikkerhetskopier er hvor mye du kan miste, gjenopprettingspunktet ditt. Hvor lang tid en gjenoppretting tar, gjenopprettingstiden din, avhenger av størrelsen på dataene og av diskene dine.

| Slik tar du sikkerhetskopi | Gjenopprettingspunkt: hva en gjenoppretting kan miste | Gjenopprettingstid, veiledende |
| --- | --- | --- |
| `npm run backup`, hver natt (Docker Compose) | Opptil et døgn: Den kjører kl. 03:00, etter denne serverens klokke (`BACKUP_AT`). Bare PostgreSQL, med mindre du også tar sikkerhetskopi av ClickHouse. Når serveren går tapt, er bare sikkerhetskopiene som er kopiert bort fra den, igjen. | Kopieringen tilbake, gjenopprettingen av PostgreSQL (nedenfor), og noen minutter til å stoppe OneUptime og starte den igjen. |
| Enterprise Editions sikkerhetskopier | Opptil tiden mellom to sikkerhetskopier, fra en time til en uke (**Hvor ofte**), og tiden en sikkerhetskopi tar. | Nedlastingen av sikkerhetskopien fra lagringen din, gjenopprettingen av PostgreSQL (nedenfor), og gjenopprettingen av ClickHouse, som kopierer sikkerhetskopien sin tilbake. |
| CloudNativePGs volum-øyeblikksbilder (Kubernetes) | Opptil tiden mellom to øyeblikksbilder: et døgn med tidsplanen i [Ta sikkerhetskopi av dataene dine](/docs/installation/kubernetes#ta-sikkerhetskopi-av-dataene-dine). Bare PostgreSQL. | Vanligvis minutter, uansett størrelse: Den nye klyngens volum lages fra øyeblikksbildet. |
| Skyleverandørens øyeblikksbilder av volumene | Opptil tiden mellom to øyeblikksbilder. | Vanligvis minutter, uansett størrelse: Hvert volum lages fra sitt øyeblikksbilde. |
| En dump av chartets innebygde PostgreSQL, tatt for hånd | Alt siden du sist tok en. | Kopieringen tilbake, gjenopprettingen av PostgreSQL (nedenfor), og tiden det tar å stoppe OneUptime og starte den igjen. |

Som en pekepinn, med `pg_restore` i én jobb, slik `npm run restore` kjører den, på en travel skyserver med SSD-lagring og PostgreSQL 15: OneUptimes 1 200 tabeller og deres 4 900 indekser, uten rader, tok halvannet minutt, og en tabell på 2,5 GB med tre indekser, en dump på 370 MB, tok ett minutt. Regn altså med noen minutter, og omtrent et halvt minutt til for hver GB database. Tabeller med mange indekser, og tregere disker, tar lengre tid. Hos noen skyleverandører leser et volum som er laget fra et øyeblikksbilde, sakte i starten, til dataene er hentet fra øyeblikksbildet. Dine egne tall får du fra en øvelse: se [Øv på en gjenoppretting](#øv-på-en-gjenoppretting).

### Ingen gjenoppretting til et vilkårlig tidspunkt

Ingen utgave av OneUptime har gjenoppretting til et vilkårlig tidspunkt (point-in-time recovery). Hver måte ovenfor henter tilbake øyeblikket sikkerhetskopien eller øyeblikksbildet ble tatt, aldri et øyeblikk mellom to. For å gjenopprette PostgreSQL til et hvilket som helst øyeblikk må write-ahead-loggen arkiveres etter hvert som den skrives, noe OneUptime ikke setter opp:

- **En egen PostgreSQL**, der [pgBackRest](https://pgbackrest.org) eller [WAL-G](https://github.com/wal-g/wal-g) arkiverer write-ahead-loggen til lagring utenfor serveren.
- **En administrert PostgreSQL**, som Amazon RDS, Google Cloud SQL eller Azure Database for PostgreSQL, som tilbyr gjenoppretting til et vilkårlig tidspunkt så mange dager tilbake som du velger. Se [Til en administrert PostgreSQL](/docs/installation/move#til-en-administrert-postgresql).
- **CloudNativePG med [Barman Cloud-pluginen](https://cloudnative-pg.io/plugin-barman-cloud/)**, som arkiverer write-ahead-loggen til objektlagring. Chartet setter den ikke opp.

ClickHouse har heller ikke gjenoppretting til et vilkårlig tidspunkt: En ClickHouse-sikkerhetskopi er øyeblikket den ble tatt.

### PostgreSQL og ClickHouse sikkerhetskopieres på ulike tidspunkter

`npm run backup` og Enterprise Edition tar sikkerhetskopi av PostgreSQL først, deretter av ClickHouse. PostgreSQL-sikkerhetskopien er øyeblikket dumpen startet. ClickHouse-sikkerhetskopien starter når dumpen er ferdig, og er hver tabell slik den var da ClickHouse leste den. ClickHouse har altså litt mer: telemetrien og monitorloggene fra minuttene dumpen tok, et halvt minutt for tabellen på 2,5 GB ovenfor. Øyeblikksbilder av to volumer ligger like langt fra hverandre som øyeblikkene de ble tatt, med mindre lagringen din tar dem samtidig. Docker Compose har vanligvis begge volumene på én disk, og et øyeblikksbilde av den disken tar begge i samme øyeblikk.

Gjenopprettet sammen virker de to fortsatt sammen: Telemetrien fra de minuttene kan nevne monitorer, hendelser eller tjenester som den gjenopprettede PostgreSQL ikke har. Gjenoppretter du bare PostgreSQL, beholder ClickHouse telemetrien som er skrevet siden sikkerhetskopien, for monitorer og tjenester som kanskje ikke finnes lenger.

## Øv på en gjenoppretting

Før en sikkerhetskopi er gjenopprettet, vet du ikke om den kan gjenopprettes. Gjenopprett en der den ikke erstatter noe, sjekk hva den inneholder, og ta tiden: Den tiden er det meste av gjenopprettingstiden din. Gjør det når sikkerhetskopiene dine kjører, etter hver oppgradering til en ny hovedversjon, og med noen måneders mellomrom.

### Øv på Docker Compose

`npm run restore` gjenoppretter til en database med et annet navn mens OneUptime fortsetter å kjøre på sin egen. Kjør den uten `--with-clickhouse`, som ville erstattet ClickHouses tabeller. Mellom øvelsene gjenoppretter `npm run backup -- --verify`, eller `BACKUP_VERIFY=weekly` i `config.env`, dumpen i en midlertidig PostgreSQL og sier om den kan gjenopprettes: se [Sjekk at en sikkerhetskopi kan gjenopprettes](/docs/installation/docker-compose#sjekk-at-en-sikkerhetskopi-kan-gjenopprettes).

:::steps
#### Pek gjenopprettingen mot en midlertidig database

I `config.env` setter du `DATABASE_RESTORE_NAME` til en database som ikke finnes:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Gjenopprett den nyeste sikkerhetskopien i den

```bash
time npm run restore
```

Før den spør, sjekker du at den nevner `oneuptimedb_rehearsal` som måldatabasen. Den sjekker at `ENCRYPTION_SECRET` i `config.env` er nøkkelen sikkerhetskopien ble laget med (med `ENCRYPTION_SECRET_FILE` satt kan den ikke det, og sier fra), gjenoppretter sikkerhetskopien i `oneuptimedb_rehearsal` og lar OneUptime fortsette å kjøre. For å øve på kopien som forlot serveren legger du den i mappen `Backups` først, og nevner den ved navn: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Sjekk hva den midlertidige databasen inneholder

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Antallene er de fra dagen sikkerhetskopien ble laget.

#### Slett den midlertidige databasen

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Sett deretter `DATABASE_RESTORE_NAME` i `config.env` tilbake til `oneuptimedb`, eller til din `DATABASE_NAME` hvis du endret den.
:::

Én gang i året øver du på å miste hele serveren: På en annen server følger du [Docker Compose til Docker Compose](/docs/installation/move#docker-compose-til-docker-compose) med bare det du oppbevarer utenfor serveren.

### Øv på Enterprise Editions sikkerhetskopier

Øv på en staging-installasjon, aldri på produksjon: En gjenoppretting erstatter dataene til installasjonen den kjører på. Staging gjenoppretter sikkerhetskopien fra egen lagring, så den beholder sine egne sikkerhetskopiinnstillinger og tar aldri sikkerhetskopier til produksjonens lagring. Mellom øvelsene dine gjenoppretter den ukentlige [gjenopprettingsøvelsen](/docs/installation/backups#gjenopprettingsøvelser) den nyeste sikkerhetskopien til midlertidige databaser ved siden av de aktive, og Serveroppsett viser når en sist besto.

:::steps
#### Kopier en sikkerhetskopi til egen lagring

Velg en sikkerhetskopi på produksjon, for eksempel den nyeste i **Innstillinger → Sikkerhetskopier**, og kopier mappen dens, `oneuptime/backups/<backup>/` med alt i den, fra målet ditt til en bøtte eller container som ikke brukes til noe annet, på samme sti. Staging-installasjonen leser og skriver da der, aldri i produksjonens sikkerhetskopier.

#### Installer en OneUptime for staging

Installer Enterprise Edition på en annen server eller klynge, med versjonen som laget sikkerhetskopien eller en nyere, med produksjonens `ENCRYPTION_SECRET` (se [Flytt OneUptime](/docs/installation/move)). En gjenoppretting krever ingen lisens, så en ny installasjon i prøveperioden kan gjenopprette.

#### Gjenopprett sikkerhetskopien på staging

I **Innstillinger → Sikkerhetskopier** på staging setter du opp den egne bøtta som mål. Sikkerhetskopien vises der: Gjenopprett den slik [Gjenopprett en sikkerhetskopi](/docs/installation/backups#gjenopprett-en-sikkerhetskopi) sier, og noter hvor lang tid det tar.

#### Sjekk staging, og fjern den så

Logg på med en konto fra produksjon, finn monitorene dine, og åpne **OneUptime-tilstand**: Den viser ikke noe funn for **Krypteringshemmelighet**. Gjenopprettingen beholdt stagings egne sikkerhetskopiinnstillinger, så staging tok aldri sikkerhetskopier til produksjonens lagring. Avinstaller den, og slett bøtta dens.
:::

### Øv på Kubernetes

- **Den innebygde PostgreSQL:** Gjenopprett en dump til en ny database ved siden av OneUptimes, som fortsetter å kjøre: Kjør trinn 2 og 3 i [Gjenopprett den innebygde PostgreSQL fra en dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), sjekk radene, og slett så den nye databasen.
- **CloudNativePG:** Gjenopprett et volum-øyeblikksbilde til en egen klynge, ved siden av OneUptimes: Kjør trinn 1 og 2 i [Gjenopprett CloudNativePG-klyngen fra et volum-øyeblikksbilde](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), sammenlign dataene med OneUptimes, og slett så den klyngen: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Oppbevar disse utenfor serveren

En kopi på serverens egen disk går tapt sammen med den disken. Oppbevar disse et annet sted, som i en annen region eller en annen skykonto:

- **Sikkerhetskopiene.** På Docker Compose kopierer `BACKUP_OFFSITE_DESTINATION` hver av dem bort fra serveren: se [Kopier sikkerhetskopiene bort fra serveren](/docs/installation/docker-compose#kopier-sikkerhetskopiene-bort-fra-serveren). Enterprise Edition skriver sikkerhetskopiene sine til lagring du velger: Velg lagring som ikke er på den samme serveren eller klyngen. Oppbevar skyleverandørens øyeblikksbilder i en annen region eller konto der skyleverandøren tillater det.
- **Nøklene.** På Docker Compose `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` kopierer den ved siden av hver sikkerhetskopi, kryptert med en passfrase du oppbevarer et annet sted, som i en passordbehandler. En nøkkel OneUptime leser fra en fil (se [Les hemmeligheter fra filer](/docs/self-hosted/hardening#les-hemmeligheter-fra-filer)) er ikke med i den kopien: Ta vare på filen også. På Kubernetes verdiene dine og Secret-en `<release>-secrets`: se [Kopier verdiene og nøklene](/docs/installation/move#kopier-verdiene-og-nøklene). Uten `ENCRYPTION_SECRET` starter ikke OneUptime på en gjenopprettet database.
- **Målet for sikkerhetskopiene.** På Enterprise Edition bøtta, regionen eller endepunktet dens, og en nøkkel som har lov til å lese den. OneUptime lagrer dem i databasen sikkerhetskopiene gjenoppretter, så en ny installasjon må få dem fra et annet sted for å finne sikkerhetskopiene.
- **Lisensen.** Ta vare på lisensnøkkelen din: En gjenopprettet database tar med seg lisensen sin tilbake, og en ny, tom database trenger nøkkelen for å aktiveres. Et offline lisenstoken virker bare på installasjonen det ble utstedt for. Se [Lisensiering](/docs/self-hosted/enterprise#lisensiering).

### Behold den offline Enterprise-lisensen ved katastrofegjenoppretting

En Enterprise-installasjons `instanceId` ligger i PostgreSQL (`GlobalConfig`), og hvert signert offline lisenstoken er bundet til den `instanceId`-en:

- Kald gjenoppretting (sikkerhetskopi eller øyeblikksbilde av PostgreSQL): når du gjenoppretter PostgreSQL på en ny server eller klynge i stedet for den gamle, gjenopprettes også den opprinnelige `instanceId`-en. Produksjonens offline lisenstoken (enten det er gjenopprettet i PostgreSQL eller montert via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) er fortsatt gyldig rett etter gjenopprettingen.
- Varm standby (en egen, tom PostgreSQL-database): en standby som settes opp fra bunnen av, lager en annen `instanceId`. Gi en varm standby sitt eget offline token hvis den kjører før failover, eller pek den mot en replikert eller gjenopprettet kopi av produksjonens PostgreSQL, så den overtar produksjonens `instanceId` når den gjøres til produksjon.
- Se [Deklarativ offline lisensiering med GitOps](/docs/self-hosted/enterprise#deklarativ-offline-lisensiering-med-gitops) om rotasjon av Kubernetes-Secret-en og om tokener til annet enn produksjon.

## Når du bør slå på VALKEY_APPEND_ONLY

Sjelden, og bare der en Valkey kjører: på Kubernetes, eller på Docker Compose med `ha` i `COMPOSE_PROFILES`. Uten en gjør innstillingen ingenting. Valkey holder OneUptimes cache, og kortlivede tellere og låser. Slik den leveres, lagrer den ingenting på disk, så en omstart av den, ved en omstart av serveren, en oppdatering av bildet eller et krasj, tømmer den, og OneUptime fyller den igjen underveis. Jobbene som venter på å kjøre, er i PostgreSQL, så ingen går tapt.

Slå det på for å beholde tellerne, for eksempel tellerne for hastighetsgrensene, over en omstart. Med Docker Compose setter du det i `config.env`, og kjører deretter `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey skriver da en append-only-fil til volumet sitt, høyst ett sekund på etterskudd, som tar diskplass opptil omtrent `VALKEY_MAX_MEMORY`, og minne til kopien den lager når den skriver filen på nytt. På Kubernetes gjør `valkey.master.persistence.enabled: true` det samme.

Når Valkey ikke kan skrive filen sin, lister **OneUptime-tilstand** opp **Valkey-persistens** (`valkey-persistence-failed`).

## Neste steg

:::cards
- [Sikkerhetskopiering og gjenoppretting](/docs/installation/docker-compose#sikkerhetskopiering-og-gjenoppretting): `npm run backup` og `npm run restore` på Docker Compose.
- [Sikkerhetskopier](/docs/installation/backups): Enterprise Editions sikkerhetskopier, etter en tidsplan, til lagring du eier.
- [Flytt OneUptime](/docs/installation/move): Gjenopprett en installasjon på en ny server eller klynge.
:::
