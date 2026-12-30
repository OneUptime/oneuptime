# OneUptime-tilstand

OneUptime tjekker sig selv hvert 5. minut: sine databaser, sine baggrundsjob, sine sonder, sin adresse og sine indstillinger. Det, der kræver opmærksomhed, står øverst på **OneUptime-tilstand** i Admin-dashboardet, det værste først. På serveren skriver `npm run doctor` på Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` på den selvstændige hurtigstart og `helm test` og `diagnose.sh` på Kubernetes de samme fund ud. Hvert fund linker til sit afsnit på denne side eller til den vejledning, der dækker det fuldt ud.

:::cards
- [Før du starter](#før-du-starter): Hvor fundene står, og de kommandoer, denne side bruger.
- [Datalagre, der ikke svarer](#datalagre-der-ikke-svarer): PostgreSQL, ClickHouse og Valkey.
- [PostgreSQL-tilstand](#postgresql-tilstand): Forbindelser, OneUptimes forbindelsespulje, låseventetider, lange transaktioner, oppustede tabeller, transaktions-ID-alder, disken og replikeringsslots, læsekopien, en pooler og PostgreSQL's TLS-certifikat.
- [Valkey-tilstand](#valkey-tilstand): Dens udsættelsespolitik, hukommelse, forbindelser og lagring på disk.
- [ClickHouse-tilstand](#clickhouse-tilstand): Afviste indsættelser, mutationer, dele, dens disk og dens skema.
- [Telemetri og ure](#telemetri-og-ure): Afvist telemetri og ure, der er uenige.
- [Sonder](#sonder): Batching, ping, den syntetiske browser og replikaer.
- [Adresse og certifikater](#adresse-og-certifikater): Besøgsadresser, liveopdateringer, proxyen foran OneUptime, TLS og din egen certifikatudsteder.
- [Indstillinger, licens og beskeder](#indstillinger-licens-og-beskeder): Miljøvariabler, opstartsmigreringer, masteradministratorers tofaktorgodkendelse, Enterprise-licensen, beskedkanaler og brugerdefinerede kanaler samt Slack og Microsoft Teams.
- [Set fra værten og klyngen](#set-fra-værten-og-klyngen): Hvad den planlagte doctor fandt på serveren eller i klyngen, og når dens rapporter stopper.
- [Tjek, der ikke kunne køre](#tjek-der-ikke-kunne-køre): Når OneUptime ikke kunne læse det, den tjekker.
- [Fund med deres egen vejledning](#fund-med-deres-egen-vejledning): Migreringer og opgraderinger, baggrundsjob og planlagte job, processer og udgivelser, ClickHouses afviste indsættelser og opbevaringstid, hemmelighederne, heartbeatet, netværket, Twilios callbacks og opdateringer.
:::

## Før du starter

Kommandoer til Docker Compose køres på serveren i den mappe, OneUptime blev installeret i. Kommandoer til Kubernetes bruger release-navnet `my-oneuptime`, som i [Kubernetes og Helm](/docs/installation/kubernetes): sæt dit eget i stedet, og tilføj `-n <namespace>` til hver, når OneUptime ikke kører i kubectls aktuelle namespace. De når den PostgreSQL, ClickHouse og Valkey, der følger med OneUptime. Kører du dine egne, så kør de samme forespørgsler med din egen klient.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Selvstændig hurtigstart
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Kør dem ved siden af `compose.quickstart.yml`. Hurtigstartens doctor kører på OneUptimes eget image, så den har hverken brug for repositoryet eller Node.js: se [Selvstændig hurtigstart](/docs/installation/docker-compose#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` skriver det samme ud og tjekker også pods, volumes og ingress: se [Fejlfinding](/docs/installation/kubernetes#fejlfinding).
:::

## Datalagre, der ikke svarer

### PostgreSQL svarer ikke

PostgreSQL indeholder projekter, monitorer, hændelser, statussider og brugere. Så længe den ikke svarer, kan OneUptime hverken læse eller gemme noget. De sædvanlige årsager, de mest sandsynlige først: dens container eller pod er stoppet eller bliver ved med at genstarte, dens disk er fuld, den adgangskode, OneUptime forbinder med, er ikke PostgreSQL's, den er løbet tør for hukommelse, eller hver forbindelse er optaget.

Når fundet siger, at PostgreSQL's disk er fuld, så se [PostgreSQL-disk](#postgresql-disk). Når det siger, at OneUptimes pulje er fuld, mens PostgreSQL svarer, kører PostgreSQL: se [PostgreSQL-forbindelsespulje](#postgresql-forbindelsespulje).

:::tabs
@tab Docker Compose
Se, om den kører, og læs, hvorfor den stoppede:

```bash
npm run ps
npm run logs -- postgres
df -h
```

En fuld disk: frigør plads på serveren, og kør derefter `npm start`. `password authentication failed` i loggen: sæt `DATABASE_PASSWORD` i `config.env` tilbage til den adgangskode, PostgreSQL blev oprettet med, og kør derefter `npm start`. Ellers skal du køre `npm start` for at starte den igen.
@tab Kubernetes
Se, om den kører, og læs, hvorfor den stoppede:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` i `kubectl describe`: hæv `postgresql.primary.resources.limits.memory` i dine Helm-værdier. En fuld disk: hæv `postgresql.primary.persistence.size`. Kør derefter `helm upgrade`. Med din egen PostgreSQL (`externalPostgres`) skal du tjekke, at den kører, og at denne klynge kan nå den.
:::

### ClickHouse svarer ikke

ClickHouse indeholder logs, metrikker, traces og monitorresultater. Så længe den ikke svarer, gemmes ingen af dem. Monitorer af logs, metrikker og traces venter på den. Alle andre monitorer, hændelser og vagttilkald kører videre. OneUptime starter også uden den og bruger den, så snart den svarer. De sædvanlige årsager: dens container eller pod er stoppet, dens disk er fuld, eller den er løbet tør for hukommelse.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

En fuld disk: frigør plads på serveren, slå automatisk oprydning til på siden **ClickHouse** i OneUptime-tilstand, og kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` i `kubectl describe`: hæv `clickhouse.resources.limits.memory`. En fuld disk: hæv `clickhouse.persistence.size`. Kør derefter `helm upgrade`.
:::

### Valkey svarer ikke

Valkey holder OneUptimes cache, dens tællere for hastighedsgrænser og dens låse og bærer liveopdateringerne. Så længe den ikke svarer, stopper liveopdateringerne, og ingen kan logge ind, da forsøgene ikke kan tælles. Monitorer, vagttilkald og de andre baggrundsjob kører videre. OneUptime starter også uden den og bruger den, så snart den svarer. De sædvanlige årsager: dens container eller pod er stoppet, den er løbet tør for hukommelse, eller den adgangskode, OneUptime forbinder med, er ikke Valkeys.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Den sidste kommando svarer `PONG`, når Valkey virker. Kør `npm start` for at starte den igen. Med din egen Valkey skal du kontrollere, at `VALKEY_HOST` i `config.env` peger på den, og at serveren kan nå den.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` i `kubectl describe pod`: hæv `valkey.master.resources.limits.memory`, og kør derefter `helm upgrade`.
:::

## PostgreSQL-tilstand

### PostgreSQL-forbindelser

PostgreSQL er tæt på `max_connections`. Når hver forbindelse er optaget, afviser den nye, og anmodninger og baggrundsjob fejler.

OneUptime-tilstand regner hver forbindelse i forhold til, hvor mange OneUptimes rolle kan åbne, og bedømmer det efter én regel i sine fund, på **Tilstand > Kapacitet** og i sine e-mails og i beskederne om nedbrud. Fra 80 % er det værd at se på: Kapacitet siger, at det er tæt på sin grænse, og sender masteradministratorerne en e-mail. Fra 90 % er det noget, der skal rettes: kapacitets-e-mailen markeres som kritisk, og der sendes en besked om nedbrud. Beskeden siger, at det er ovre, når antallet igen er under 80 %.

:::tabs
@tab Docker Compose
Se, hvem der holder forbindelserne:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kør PgBouncer: start profilen `pgbouncer` i `docker-compose.scale.yml` med `DATABASE_HOST=pgbouncer` og `DATABASE_PORT=6432` i `config.env`. Eller hæv `POSTGRES_MAX_CONNECTIONS` i `config.env`. Kør derefter `npm start`.
@tab Kubernetes
Se, hvem der holder forbindelserne:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Sæt `pgbouncer.enabled: true` i dine Helm-værdier. Eller hæv PostgreSQL's `max_connections`, og sænk `deployment.databaseMaxOpenConnections`, de forbindelser, hver pod åbner. Kør derefter `helm upgrade`.
:::

### PostgreSQL-forbindelsespulje

Hver OneUptime-proces åbner højst et fast antal forbindelser til PostgreSQL, sin pulje: 50 som standard. Puljen var fuld, da tjekket begyndte, og da det sluttede, og forespørgsler ventede på en forbindelse. En forespørgsel, der venter for længe, fejler. Langsomme eller blokerede forespørgsler, der holder på deres forbindelser, er den sædvanlige årsag: **PostgreSQL-låseventetider** og **Lange PostgreSQL-transaktioner** nævner de sessioner, der står i vejen, så ret dem først. Når en proces' forespørgsler venter, til de fejler, siger dens fund **PostgreSQL**, at puljen er fuld, mens PostgreSQL svarer, og denne rettelse gælder også for det.

:::tabs
@tab Docker Compose
Se, hvilke containere der holder forbindelser, i hvilken tilstand, og de forespørgsler, der har kørt længst:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Har OneUptime brug for flere forbindelser, så sæt `DATABASE_MAX_OPEN_CONNECTIONS` i `config.env` højere end 50, standardværdien, og hold alle containeres puljer inden for PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`). Kør derefter `npm start`.
@tab Kubernetes
Se, hvilke pods der holder forbindelser, i hvilken tilstand, og de forespørgsler, der har kørt længst:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Har OneUptime brug for flere forbindelser, så hæv `deployment.databaseMaxOpenConnections` i dine Helm-værdier eller en komponents egen `databaseMaxOpenConnections`, og hold alle pods' puljer inden for PostgreSQL's `max_connections`. Kør derefter `helm upgrade`.
:::

### PostgreSQL-låseventetider

Forespørgsler venter på låse, som andre forespørgsler holder. Anmodninger og baggrundsjob, der skal bruge de samme rækker, venter sammen med dem. Den sædvanlige årsag er én lang transaktion eller en forespørgsel, som en proces, der stoppede, efterlod kørende.

Siden **PostgreSQL** i OneUptime-tilstand viser dem under **Låseventetider** på alle udgaver: hver forespørgsel, der venter, den forespørgsel, der holder dens lås, og de sætninger, der afslutter den. Kør dem med `psql` som nedenfor: den første annullerer forespørgslen, og den anden lukker dens forbindelse, hvilket også afslutter en transaktion, der er efterladt åben.

:::tabs
@tab Docker Compose
Vis hver ventende forespørgsel, den forespørgsel, der blokerer den, og hvor længe den har ventet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Afslut den blokerende forespørgsel med dens `blocking_pid`, blidt først:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Vis hver ventende forespørgsel, den forespørgsel, der blokerer den, og hvor længe den har ventet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Afslut den blokerende forespørgsel med dens `blocking_pid`, blidt først:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Lange PostgreSQL-transaktioner

En transaktion har været åben i mere end en time, så vacuum kan ikke fjerne de rækker, den stadig kan se: tabeller og deres indeks vokser, og forespørgsler bliver langsommere. OneUptimes egne sessioner kan ikke holde en åben så længe. Det kan en anden klient af dens database: en `psql`, der er efterladt åben efter `BEGIN`, en lang `pg_dump`, et rapporteringsværktøj, en forberedt transaktion, som ingen har committet, eller en replikeringsslot, hvis standby eller forbruger er kommet bagud. Fundet nævner hvilken: sessionen med dens proces-ID, den forberedte transaktion med dens gid eller replikeringsslotten. Efter 6 timer, eller når den holder vacuum tilbage med mere end 100 millioner transaktions-ID'er, er det noget, der skal rettes. Lad en backup eller en gendannelse blive færdig, medmindre den sidder fast, og afslut aldrig en session, der kører en OneUptime-migrering: en, der afsluttes halvvejs, starter forfra ved næste start.

:::tabs
@tab Docker Compose
Vis de transaktioner, der har været åbne længst, og de forberedte transaktioner:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Afslut den session, fundet nævner, med dens proces-ID, hvilket ruller dens transaktion tilbage. Commit eller rul en forberedt transaktion tilbage med dens gid, som det program, der forberedte den, ville gøre:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slet en replikeringsslot, hvis standby eller forbruger er væk, som [PostgreSQL-replikeringsslot](#postgresql-replikeringsslot) viser.
@tab Kubernetes
Vis de transaktioner, der har været åbne længst, og de forberedte transaktioner:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Afslut den session, fundet nævner, med dens proces-ID, hvilket ruller dens transaktion tilbage. Commit eller rul en forberedt transaktion tilbage med dens gid, som det program, der forberedte den, ville gøre:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slet en replikeringsslot, hvis standby eller forbruger er væk, som [PostgreSQL-replikeringsslot](#postgresql-replikeringsslot) viser.
:::

### Oppustede PostgreSQL-tabeller

En tabel indeholder mere end en million døde rækker, over en femtedel af dens levende rækker, og vacuum har ikke ryddet op i den i et døgn. Døde rækker er det, opdateringer og sletninger efterlader, indtil vacuum fjerner dem: indtil da vokser tabellen og dens indeks, og de forespørgsler, der læser den, bliver langsommere. Når noget holder vacuum tilbage, nævner fundet det: afslut det først, som [Lange PostgreSQL-transaktioner](#lange-postgresql-transaktioner) viser, da vacuum ikke kan fjerne en række, der stadig holdes fast.

:::tabs
@tab Docker Compose
Se tabellerne med flest døde rækker, hvornår der sidst blev kørt vacuum på hver, og om autovacuum er slået til:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kør vacuum på den tabel, fundet nævner:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Sker det igen, så tjek, at autovacuum er slået til for PostgreSQL og for den tabel.
@tab Kubernetes
Se tabellerne med flest døde rækker, hvornår der sidst blev kørt vacuum på hver, og om autovacuum er slået til:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kør vacuum på den tabel, fundet nævner:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Sker det igen, så tjek, at autovacuum er slået til for PostgreSQL og for den tabel.
:::

### PostgreSQL transaktions-ID-alder

PostgreSQL nummererer transaktioner og skal fryse gamle rækker, før numrene slipper op. Når autovacuum ikke kan følge med, vokser det ældste transaktions-ID mod grænsen, hvor PostgreSQL holder op med at tage imod skrivninger for at beskytte dataene. De sædvanlige årsager: autovacuum er slået fra eller for langsom, eller en transaktion, der har stået åben længe, forhindrer den i at fryse rækker.

:::tabs
@tab Docker Compose
Se hver databases alder, de ældste tabeller og transaktioner, der bliver stående åbne:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Afslut en transaktion, der har været åben i timevis, med `pg_terminate_backend(<pid>)`, og frys de ældste tabeller:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Se hver databases alder, de ældste tabeller og transaktioner, der bliver stående åbne:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Afslut en transaktion, der har været åben i timevis, med `pg_terminate_backend(<pid>)`, og frys de ældste tabeller:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL-disk

PostgreSQL's volume er ved at blive fyldt, eller PostgreSQL afviste en skrivning, fordi dens disk er fuld. Hver hændelse, advarsel, ændring af en monitors status og vagtbegivenhed gemmes i PostgreSQL. Når dens disk er fuld, afviser den hver skrivning, og den stopper, når den ikke kan skrive sin WAL: OneUptime stopper med den. OneUptime regner hver database og WAL'en med i forhold til volumets størrelse: værd at se på fra 80 % brugt, noget, der skal rettes, fra 90 %. **Tilstand > Kapacitet** sender også masteradministratorerne en e-mail. En afvist skrivning meldes i 10 minutter efter den seneste, på enhver installation. Når en replikeringsslot, som intet bruger, holder WAL på volumet, nævner fundet den: se [PostgreSQL-replikeringsslot](#postgresql-replikeringsslot).

:::tabs
@tab Docker Compose
Den medfølgende PostgreSQL gemmer sine data i volumet `postgres` på serverens egen disk, som fundet **ClickHouse-disk** allerede overvåger. Se, hvor fuld disken er, og hvad der fylder:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Frigør plads på serverens disk, eller gør den større. Når PostgreSQL har sin egen disk, så sæt `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` til dens størrelse (`500G`, `500Gi` eller bytes), og kør `npm start`, så OneUptime kan sige, hvor fuld den er. Sæt den igen, når du gør disken større.
@tab Kubernetes
Chartet fortæller OneUptime størrelsen på PostgreSQL's volume: `postgresql.primary.persistence.size` (25Gi som standard) eller `postgresOperator.cnpg.persistence.size` med CloudNativePG. For en PostgreSQL, du selv kører, skal du sætte `externalPostgres.volumeSize` til størrelsen på dens disk. Se, hvor fuldt volumet er, og om dets StorageClass kan gøre det større:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Hæv størrelsen i dine Helm-værdier, og kør `helm upgrade`: volumet vokser på stedet, når dets StorageClass tillader udvidelse af volumes. Gør din egen PostgreSQL's disk større, der hvor den kører, og sæt derefter `externalPostgres.volumeSize` til dens nye størrelse.

Lagring som `local-path`, som k3s bruger, `hostPath` eller NFS begrænser ikke et volume til dets størrelse: `df` ovenfor viser så disken under det, med mere plads, end fundet regner med. Fortæl OneUptime størrelsen på den disk med `extraEnv` i dine Helm-værdier, kør `helm upgrade`, og sæt den igen, når du gør disken større:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Når ClickHouse også gemmer sine data på den disk, overvåger fundet **ClickHouse-disk** hele disken.
:::

### PostgreSQL-replikeringsslot

En replikeringsslot beholder hvert WAL-segment, dens standby eller forbruger endnu ikke har modtaget. Når intet bruger slotten længere, f.eks. en standby, der blev fjernet, eller et backup- eller change-data-capture-værktøj, der stoppede, beholder den dem for altid, og PostgreSQL's disk bliver fyldt. Fundet nævner en slot, som intet bruger, og som beholder mere end 1 GB WAL, og kalder det noget, der skal rettes, over 10 GB eller en femtedel af volumet. Slet den kun, når intet har brug for den længere. Har en standby eller et værktøj stadig brug for den, så få det tilbage, så det indhenter det.

:::tabs
@tab Docker Compose
Vis slottene, om noget bruger hver af dem, og den WAL, hver beholder:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slet den slot, fundet nævner:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Vis slottene, om noget bruger hver af dem, og den WAL, hver beholder:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slet den slot, fundet nævner:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Med din egen PostgreSQL skal du køre de samme sætninger med din egen klient.
:::

### PostgreSQL-læsekopi

OneUptime sender skrivebeskyttede forespørgsler til en læsekopi, og læsekopien svarer ikke, så de går til den primære i stedet. Intet går tabt, men den primære gør alt arbejdet.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` og `DATABASE_READ_REPLICA_PORT` i `config.env` nævner læsekopien. Se, hvad de er, og hvorfor appen ikke kunne nå den:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Start læsekopien, eller ret dens adresse, og kør derefter `npm start`. For at holde op med at bruge den skal du tømme `DATABASE_READ_REPLICA_HOST` og køre `npm start`.
@tab Kubernetes
Med CloudNativePG peger chartet OneUptime mod sin skrivebeskyttede Service, når `postgresOperator.cnpg.instances` er mere end 1. Med din egen PostgreSQL nævner `externalPostgres.readReplica.host` og `externalPostgres.readReplica.port` læsekopien. Se, om læsekopierne kører:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Start læsekopien, eller ret dens adresse, og kør derefter `helm upgrade`. For at holde op med at bruge den skal du sætte `postgresOperator.cnpg.readReplica.enabled: false` eller tømme `externalPostgres.readReplica.host`.
:::

### PostgreSQL-sessionsindstillinger

Med `DATABASE_LOCK_TIMEOUT_MS` og `DATABASE_DISABLE_JIT` sat beder OneUptime PostgreSQL om `lock_timeout` og `jit=off`, når den forbinder. En connection pooler foran PostgreSQL, f.eks. din egen PgBouncer, smed dem væk, så en forespørgsel kan vente på en lås i det uendelige.

:::tabs
@tab Docker Compose
Forbind gennem din pooler med din egen klient, og kør `SHOW lock_timeout; SHOW jit;` for at se, hvad en session får. Sæt dem på databasen, så hver session har dem, uanset hvad pooleren smider væk:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Eller tilføj `options` til `ignore_startup_parameters` i din PgBouncers konfiguration.
@tab Kubernetes
Chartets egen PgBouncer giver dem allerede videre (`pgbouncer.ignoreStartupParameters`), og dens PostgreSQL leveres med `lock_timeout`. Med din egen pooler eller PostgreSQL skal du sætte dem på databasen:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

For en ekstern PostgreSQL skal du køre de samme sætninger med din egen klient.
:::

### PostgreSQL-TLS-certifikat

OneUptime forbinder til PostgreSQL over TLS uden at tjekke PostgreSQL's certifikat. Forbindelsen er krypteret, men den, der kan komme ind imellem dem, kan udgive sig for at være databasen og læse det, OneUptime sender til den. Når den tjekker certifikatet, forbinder OneUptime kun, når den CA, du angiver, eller uden en sådan en offentlig CA, har signeret det for den vært, den forbinder til.

:::tabs
@tab Docker Compose
Se, hvad `config.env` beder om:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Sæt `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, læg den CA, der signerede PostgreSQL's certifikat, i `DATABASE_SSL_CA`, medmindre en offentlig CA gjorde det, og kør `npm start`. Når certifikatet ikke godkendes, forbinder OneUptime ikke, og appens log siger hvorfor:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Se, hvad appen får fra dine værdier:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Sæt `externalPostgres.ssl.verify: true`, med den CA, der signerede PostgreSQL's certifikat, i `externalPostgres.ssl.ca`, medmindre en offentlig CA gjorde det, og kør `helm upgrade`. Når certifikatet ikke godkendes, forbinder OneUptime ikke, og appen og migrate-Jobbet logger hvorfor:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkey-tilstand

### Valkey-udsættelsespolitik

Valkey smider nøgler ud for at skabe plads, når dens `maxmemory-policy` ikke er `noeviction`. OneUptimes låse og tællere ligger i Valkey, så den kan smide en lås eller en tæller ud uden et ord.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptimes egen Valkey starter med `noeviction`. Med din egen skal du sætte `maxmemory-policy noeviction` i dens konfiguration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Chartets Valkey starter med `noeviction`: behold den, hvis du sætter `valkey.commonConfiguration`. Med din egen Valkey eller en administreret skal du sætte `maxmemory-policy noeviction` der.
:::

### Valkey-hukommelse

Valkey er tæt på sin `maxmemory` eller har ingen. Når den er fuld, afviser den skrivninger: ingen kan logge ind, og telemetri afvises.

OneUptime-tilstand bedømmer det efter én regel i sine fund, på **Tilstand > Kapacitet** og i sine e-mails og i beskederne om nedbrud. Fra 70 % af `maxmemory` er det værd at se på: Kapacitet siger, at den er tæt på sin grænse, og sender masteradministratorerne en e-mail. Fra 85 % er det noget, der skal rettes: OneUptime afviser telemetri dér (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, som er noget, der skal rettes, fra sin egen grænse, når du sætter den lavere), kapacitets-e-mailen markeres som kritisk, og der sendes en besked om nedbrud. Beskeden siger, at det er ovre, når Valkey igen er under 70 %. En Valkey uden `maxmemory` er også værd at se på: den vokser, indtil dens server løber tør for hukommelse, og bliver så dræbt.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Hæv `VALKEY_MAX_MEMORY` i `config.env` (`2gb`, når den er tom), og kør derefter `npm start`. OneUptime gemmer hverken telemetri eller baggrundsjob der, så find ud af, hvad der fylder den, for eksempel et andet program, der bruger den samme Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Hæv `valkey.master.resources.limits.memory` (Valkeys `maxmemory` er en andel af den), eller sæt `valkey.maxmemory`. Kør derefter `helm upgrade`.
:::

### Valkey-nøgleudsættelser

Valkey har smidt nøgler ud for at skabe plads, og med dem tællere til hastighedsgrænser, låse eller cachede data. Det sker, når udsættelsespolitikken ikke er `noeviction`, og hukommelsen er fuld. Ret begge dele, som i [Valkey-udsættelsespolitik](#valkey-udsættelsespolitik) og [Valkey-hukommelse](#valkey-hukommelse).

Valkey tæller de nøgler, den har smidt ud, fra det øjeblik, den startede. OneUptime-tilstand fortæller dig, hvor mange den har smidt ud inden for de sidste 30 minutter, sammen med antallet, siden den startede: den gemmer en aflæsning af Valkeys tællere i Valkey med få minutters mellemrum og sammenligner dem. En halv time efter den seneste udsættelse forsvinder fundet, og det gør beskeden om nedbrud også, uden at Valkey genstartes. Uden en tidligere aflæsning tæller et antal på en Valkey, der startede for mindre end en time siden, som nyligt; et antal på en Valkey, der har kørt længere, nævnes ikke, da OneUptime ikke kan vide, hvornår det skete.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Valkey afviste forbindelser

Valkey afviste forbindelser, fordi den nåede `maxclients`. Hver forbindelse fra app og worker tæller med.

Som med nøgler, der er smidt ud, fortæller OneUptime-tilstand dig, hvor mange den har afvist inden for de sidste 30 minutter, og fundet forsvinder en halv time efter den seneste. Fra 100 i det tidsrum er det noget, der skal rettes.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Kør færre `app`- og `worker`-containere, eller hæv `maxclients` i din egen Valkeys konfiguration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Sænk det højeste antal replikaer, som appen, worker og telemetry writer skalerer til, eller hæv `maxclients` med `valkey.commonConfiguration`, og kør derefter `helm upgrade`.
:::

### Valkey-persistens

Valkey kunne ikke skrive til sin disk. Indtil den kan, kan den afvise hver skrivning med en `MISCONF`-fejl. De sædvanlige årsager: en fuld disk, et volume, den ikke kan skrive til, eller en vært, der ikke lader den forke.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Frigør plads på serveren. Siger loggen, at fork fejlede, så sæt `vm.overcommit_memory = 1` på værten med `sysctl`. Kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Et fuldt volume: hæv `valkey.master.persistence.size`, og kør derefter `helm upgrade`.
:::

### Valkey genstartede

Valkey blev genstartet inden for det seneste døgn: dens container eller pod blev genstartet, stoppet på grund af sin hukommelse eller flyttet til en anden node, eller dens server blev genstartet. Som standard gemmer Valkey intet på disken, så den kommer tom tilbage. Intet job i kø går tabt, for OneUptimes køer er i PostgreSQL. De caches, tællere for hastighedsgrænser og låse, som Valkey holdt, laver OneUptime igen undervejs, så løsningen er at finde ud af, hvorfor den genstartede.

Valkey kan bevare det, den holder, hen over en genstart, men det har en pris: den skriver hver ændring til disken i en append-only-fil, der synkroniseres hvert sekund, hvilket tager diskplads og giver lidt forsinkelse på en langsom disk. På Kubernetes sættes dens hukommelsesgrænse også lavere for at give plads til at omskrive filen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

For at bevare det, Valkey holder, hen over en genstart skal du sætte `VALKEY_APPEND_ONLY=yes` i `config.env` og derefter køre `npm start`. Valkey genstarter én gang for at slå det til, og den genstart bevarer ikke det, den holdt.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

For at bevare det, Valkey holder, hen over en genstart skal du sætte `valkey.master.persistence.enabled: true` på en hurtig disk og derefter køre `helm upgrade`. Kubernetes lader ikke en opgradering tilføje et volume til Valkeys StatefulSet, så slet først StatefulSet'et, og lad dens pod køre: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse-tilstand

### ClickHouse-indlæsningstryk

ClickHouse afviser indsættelser, så OneUptime holder telemetri tilbage, og dens workers venter. De sædvanlige årsager: dens disk er næsten fuld, merges er bagud ([Aktive ClickHouse-dele](#aktive-clickhouse-dele)), eller for mange indsættelser kører på én gang.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Frigør diskplads, sænk derefter `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` i `config.env`, så færre indsættelser kører på én gang, og kør `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Hæv `clickhouse.persistence.size`, når disken er næsten fuld, og sænk `app.telemetryFanInMaxConcurrentInserts` (og `worker.telemetryFanInMaxConcurrentInserts` med `worker.enabled`), så færre indsættelser kører på én gang. Kør derefter `helm upgrade`.
:::

På siden **ClickHouse** i OneUptime-tilstand viser **ClickHouse-kapacitet** diskene og det, hver tabel indeholder, og **Mutationer og sammenfletninger** viser de merges, der kører, og de indstillinger, der begrænser indsættelser og merges.

### ClickHouse-mutationer

ClickHouse kunne ikke køre mutationer: de `ALTER TABLE ... DELETE`- og `UPDATE`-sætninger, som opbevaringstid og oprydning bruger. En mislykket mutation prøves igen og holder de mutationer, der kommer efter den på dens tabel, tilbage.

Siden **ClickHouse** i OneUptime-tilstand viser dem under **Mutationer og sammenfletninger** på alle udgaver: hver mutation, ClickHouse ikke har gjort færdig, hvorfor hver fejlede, og den sætning, der stopper den. Ret det, der fik den til at fejle, ofte en fuld disk. For at stoppe en, der ikke kan lykkes, skal du køre dens sætning med `clickhouse-client` som nedenfor.

:::tabs
@tab Docker Compose
Vis de mislykkede mutationer, med hvorfor hver fejlede:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Ret det, `latest_fail_reason` nævner, ofte en fuld disk. For at stoppe en mutation, der ikke kan lykkes, skal du sætte den sætning, siden viser, mellem anførselstegnene:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Vis de mislykkede mutationer, med hvorfor hver fejlede:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Ret det, `latest_fail_reason` nævner, ofte en fuld disk. For at stoppe en mutation, der ikke kan lykkes, skal du sætte den sætning, siden viser, mellem anførselstegnene:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Aktive ClickHouse-dele

Hver indsættelse skriver en del, og ClickHouse fletter dele sammen i baggrunden. En partition med for mange aktive dele betyder, at merges er bagud; ved 300 afviser ClickHouse indsættelser i den. De sædvanlige årsager: mange små indsættelser, eller en ClickHouse, der mangler CPU eller diskhastighed til sine merges.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samler allerede telemetriindsættelser i batches. Gør batchene større og færre: sæt `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` i `config.env`, og kør derefter `npm start`. Så kører indsættelserne én efter én, hver med det, der er kommet ind imens, og ny telemetri vises et sekund eller to senere. Giv serveren mere CPU, hvis merges stadig kommer bagud.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samler allerede telemetriindsættelser i batches. Gør batchene større og færre, når kun én pod tager imod telemetri: sæt `app.telemetryFanInMaxConcurrentInserts` til `1` (det samme under `worker` med `worker.enabled`). Så kører indsættelserne én efter én, hver med det, der er kommet ind imens, og ny telemetri vises et sekund eller to senere. Med flere af disse pods skal den blive på `4`: ClickHouse samler selv deres indsættelser, og et lavere tal kan give flere dele. Giv ClickHouse mere CPU med `clickhouse.resources`. Kør derefter `helm upgrade`.
:::

### ClickHouse-disk

ClickHouses disk er ved at blive fyldt. Når den er fuld, holder ClickHouse op med at gemme telemetri.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Giv serverens disk mere plads, eller lad OneUptime beholde mindre: slå automatisk oprydning til under **Kapacitetspolitik for ClickHouse** på siden **ClickHouse** i OneUptime-tilstand, og forkort opbevaringstiden for de projekter, der sender mest.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Hæv `clickhouse.persistence.size`, og kør `helm upgrade`: chartet gør volumet større på stedet, når dets storage class tillader det. Eller slå automatisk oprydning til under **Kapacitetspolitik for ClickHouse** på siden **ClickHouse** i OneUptime-tilstand.
:::

En disk, der forventes at blive fyldt snart, har den samme rettelse: [Hvornår den bliver fyldt](/docs/self-hosted/clickhouse-disk#hvornår-den-bliver-fyldt) siger, hvordan OneUptime forudsiger det.

### ClickHouse-skema

Hver opgradering synkroniserer ClickHouses tabeller med udgivelsens modeller. Synkroniseringen tilføjer kun: en kolonne, hvis type afviger fra modellen, forbliver, som den er, og et materialized view, den ikke kan oprette, udelades, så den telemetri, som det view fylder, holder op med at blive fyldt. Siden **Migreringer** i OneUptime-tilstand viser, hvad den seneste synkronisering ikke kunne gøre. En datamigrering i udgivelsen kan stadig ændre det. Når der ikke er flere tilbage, så opret et issue på OneUptimes GitHub med det, siden viser: at ændre en kolonne eller genopbygge et view er en datamigrerings opgave.

:::tabs
@tab Docker Compose
OneUptime synkroniserer skemaet, når den starter. Læs, hvad synkroniseringen loggede, og kolonnens type i ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Chartets migrate-Job synkroniserer skemaet, én gang for hver `helm upgrade`. Læs, hvad synkroniseringen loggede, og kolonnens type i ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Med `migrate.enabled: false` synkroniserer app-pods det, når de starter: læs `kubectl logs deploy/my-oneuptime-app --tail=2000` i stedet.
:::

### Auditlogposter, der ikke er gemt

En worker gemmer hver auditlogpost i ClickHouse og prøver igen i omkring et døgn, når ClickHouse afviser den. Fundet siger, hvor mange poster der mindst stadig ikke er gemt: auditloggens kø beholder de job, der indeholder dem, de seneste 10.000 job, indtil en masteradministrator prøver dem igen eller kasserer dem, og posterne gemmes ingen andre steder. Find først ud af, hvorfor ClickHouse afviser indsættelser, f.eks. en disk uden plads: se [Når ClickHouse afviser telemetri](/docs/self-hosted/clickhouse-disk#når-clickhouse-afviser-telemetri). Når den tager imod dem, så vælg **Prøv igen** under dette fund på den første side af **OneUptime-tilstand** i Admin-dashboardet. **Kasser** fjerner dem for altid. Se [Når auditlogposter ikke kunne gemmes](/docs/self-hosted/architecture#når-auditlogposter-ikke-kunne-gemmes).

:::tabs
@tab Docker Compose
`npm run doctor` siger, hvor mange poster der ikke er gemt, indtil de er gemt eller kasseret:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` siger, hvor mange poster der ikke er gemt, indtil de er gemt eller kasseret:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetri og ure

### Telemetri afvist

OneUptime afviser telemetri, den ikke kan følge med i, og beder afsenderne om at prøve igen senere. Den afviser alle projekters telemetri, mens Valkey bruger mere end `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` af sin hukommelse. Bufferen, hvor telemetri venter på ClickHouse, har sine egne grænser: se [Telemetribuffer næsten fuld](#telemetribuffer-næsten-fuld). Monitorerne tjekker videre i begge tilfælde.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

For alle projekter: giv Valkey mere hukommelse med `VALKEY_MAX_MEMORY` i `config.env`. OneUptime gemmer hverken telemetri eller baggrundsjob der, så find ud af, hvad der fylder den, for eksempel et andet program, der bruger den samme Valkey. For ét projekt: sæt dets budgetter på dets side **Indtagelsesbudgetter**. Kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

For alle projekter: hæv `valkey.master.resources.limits.memory`. OneUptime gemmer hverken telemetri eller baggrundsjob der, så find ud af, hvad der fylder den, for eksempel et andet program, der bruger den samme Valkey. For ét projekt: sæt dets budgetter på dets side **Indtagelsesbudgetter**. Kør derefter `helm upgrade`.
:::

### Telemetribuffer næsten fuld

Hver OneUptime-proces, der tager imod telemetri, holder den i en buffer på sin egen disk, indtil ClickHouse gemmer den. Når ClickHouse gemmer telemetri langsommere, end den ankommer, fyldes bufferen: fra 85 % afviser processen alle projekters telemetri, indtil bufferen igen er under 68 %, og fra halvt fuld afviser den telemetrien fra et projekt, der fylder halvdelen af bufferen eller mere. Afsenderne bliver bedt om at prøve igen senere. Monitorerne tjekker videre i begge tilfælde.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Ret først det, der gør ClickHouse langsom: [ClickHouse-indlæsningstryk](#clickhouse-indlæsningstryk) og [ClickHouse-disk](#clickhouse-disk) beskriver hvordan. For et projekt, der fylder det meste af bufferen: sæt dets budgetter på dets side **Indtagelsesbudgetter**. For at lade bufferen rumme mere, mens ClickHouse indhenter, skal du hæve `TELEMETRY_FANIN_MAX_PENDING_BYTES` i `config.env`: bufferen kan vokse til fire gange den værdi på disken. Kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Ret først det, der gør ClickHouse langsom: [ClickHouse-indlæsningstryk](#clickhouse-indlæsningstryk) og [ClickHouse-disk](#clickhouse-disk) beskriver hvordan. For et projekt, der fylder det meste af bufferen: sæt dets budgetter på dets side **Indtagelsesbudgetter**. Hver app-pod har sin egen buffer: for at lade den rumme mere, mens ClickHouse indhenter, skal du hæve `app.telemetryFanInMaxPendingBytes`; bufferen kan vokse til fire gange den værdi på podens disk. Kør derefter `helm upgrade`.
:::

### Urene er uenige

Uret i OneUptimes app og uret i et datalager går forskelligt. OneUptime sammenligner de tidspunkter, begge skriver, så monitorer og sonder kan se forsinkede eller offline ud, og diagrammer kan mangle data. Slå tidssynkronisering til med chrony eller systemd-timesyncd, overalt hvor et ur går forkert.

:::tabs
@tab Docker Compose
Containere bruger værtens ur. Tjek det på serveren og på datalagerets vært, hvis det kører et andet sted:

```bash
timedatectl status
```

`System clock synchronized: no`: slå tidssynkronisering til, f.eks. med `sudo timedatectl set-ntp true`.
@tab Kubernetes
Pods bruger deres nodes ur. Sammenlign appens og hvert datalagers ur med dit eget:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Slå tidssynkronisering til på hver node, hvis ur går forkert, og på datalagerets vært, hvis det kører uden for klyngen.
:::

## Sonder

### Sonde-batching

En sonde kører mange overvågnings-workers, der hver henter få monitorer ad gangen, så den beder PostgreSQL om arbejde langt oftere, end den behøver. Færre workers, der hver henter flere monitorer, tjekker lige så mange med færre forespørgsler.

:::tabs
@tab Docker Compose
`config.env` indstiller de to sonder, OneUptime kører: hæv `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (f.eks. til `50`), og sænk `GLOBAL_PROBE_1_MONITORING_WORKERS`, og det samme for `GLOBAL_PROBE_2_`. Kør derefter `npm start`. En sonde, du selv kører, bruger `PROBE_MONITOR_FETCH_LIMIT` og `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Hæv `probes.<name>.monitorFetchLimit` (f.eks. til `50`), og sænk `probes.<name>.monitoringWorkers` i dine Helm-værdier, og kør derefter `helm upgrade`. En sonde, du selv kører, bruger `PROBE_MONITOR_FETCH_LIMIT` og `PROBE_MONITORING_WORKERS`.
:::

### Sonde-ICMP-ping

Sonden kan ikke selv sende ICMP-ping, så ping-monitorer falder tilbage til en anden metode eller fejler. En sonde skal have capability'en `NET_RAW` eller et `net.ipv4.ping_group_range`, der omfatter dens bruger.

Se [Hvad en sonde skal bruge for at pinge](/docs/probe/custom-probe#hvad-en-sonde-skal-bruge-for-at-pinge).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptimes sonder `probe-1` og `probe-2` får `NET_RAW`. Nævner fundet `no-new-privileges`, er dine Compose-filer ældre end sondens image: kør `npm run update`, som bringer begge til samme udgave. En sonde, du selv kører: tilføj `--cap-add NET_RAW` til dens `docker run` eller `cap_add: [NET_RAW]` til dens Compose-service.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Chartet sætter sysctl'en `net.ipv4.ping_group_range` til `0 2147483647` for sine sonders pods, så de pinger uden kapabiliteten `NET_RAW`. Kan en sonde stadig ikke pinge, så tilføj denne sysctl til `probes.<name>.podSecurityContext.sysctls` i dine Helm-værdier: en liste, du sætter der, erstatter chartets.
:::

### Syntetisk browser på sonde

Sonden kan ikke køre syntetiske browsertjek, fordi ingen `browser-runner` svarer den. Browserne kører i en anden container ved siden af sonden. Fundet siger, hvad sonden så, og en syntetisk monitor, som ingen anden sonde tjekker, bliver ikke tjekket, før den svarer.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` starter `browser-runner` ved siden af `probe-1`: kør den, når listen ikke har nogen. Når loggen siger, at port 4100 er i brug, så sæt `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` i `config.env` til en ledig port, og kør derefter `npm start`. En sonde, du selv kører, eller `probe-2`, skal have sin egen: se [Kør syntetiske monitorer](/docs/probe/custom-probe#kør-syntetiske-monitorer).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Chartet kører `browser-runner` i hver sondes pod. Når podden ikke har den container, er `probes.<name>.browserRunner.enabled` `false` i dine Helm-værdier: sæt den til `true`, og kør derefter `helm upgrade`. En sonde, du selv kører, skal have sin egen: se [Kør syntetiske monitorer](/docs/probe/custom-probe#kør-syntetiske-monitorer).
:::

En sonde, der er ældre end 18.8, kører selv browserne. Opdater den, eller giv den Chromium og mindst 512 MiB `/dev/shm`.

### Sondekopi-tilstand

Kopier af en sonde har problemer, så deres monitorer bliver tjekket for sent eller slet ikke. Hver slags problem er sit eget fund: det nævner kopierne ved værtsnavn og den ene indstilling for den slags. Under **Sondereplikaer** på siden **Globale sonder** i OneUptime-tilstand står hver kopi af hver tilsluttet sonde med sit værtsnavn, sin version, hvornår den sidst rapporterede, og hvad der er galt med den.

- **Tabte resultater**: sonden kunne ikke aflevere tjekresultater til OneUptime. OneUptime var ved at genstarte eller uden for rækkevidde, eller den svarede optaget, mens dens kø var fuld, og sondens log siger hvilket. Ingen af sondens indstillinger bringer dem tilbage: ret det, og genstart derefter sonden, da tællingen løber fra, da den startede.
- **Syntetiske tjek venter**: den har flere syntetiske tjek, end den kører på én gang. Lad den køre flere, og giv den hukommelsen til dem: op til 1,5 GiB hver.
- **Enhedspolls venter**: den poller så mange netværksenheder på én gang, som den må. Lad den polle flere, og giv den CPU til at matche.
- **Mangler CPU**: den går i stå, så dens tjek kan få timeout, og deres monitorer ser ud til at være nede. Giv den mere CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Sæt disse i `config.env` for `probe-1`, eller de samme med `GLOBAL_PROBE_2_` for `probe-2`, og kør derefter `npm start`:

- Syntetiske tjek venter: hæv `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Når den er sat, giver `npm start` ikke sonden nogen hukommelsesgrænse, så serveren skal have hukommelsen.
- Enhedspolls venter: hæv `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Mangler CPU: sonderne har ingen CPU-indstilling. Giv serveren mere CPU, eller sænk `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Sæt disse i dine Helm-værdier, og kør derefter `helm upgrade`:

- Syntetiske tjek venter: hæv `probes.<name>.syntheticMonitorMaxConcurrency` og `probes.<name>.browserRunner.resources.limits.memory` tilsvarende, omkring 1,5 GiB for hver. Sonden kører så mange på én gang, som der er plads til inden for dens hukommelsesgrænse, op til 4: så længe grænsen holder den til færre, skal du hæve grænsen.
- Enhedspolls venter: hæv `probes.<name>.networkDevicePollConcurrency`.
- Mangler CPU: hæv `probes.<name>.resources.requests.cpu`, og dens CPU-grænse sammen med den, hvis den har en.
:::

En sonde, du selv kører, bruger `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` og `PROBE_MONITORING_WORKERS`.

### Sondens ur

En global sondes ur gik mere end 30 sekunder forkert i forhold til OneUptimes, da den meldte sig, med det antal, fundet nævner. Engangskoder, den laver til monitorer, der logger ind med dem, kan fejle, og de tidspunkter, den stempler på sine tjek, er lige så meget forkerte. Over fem minutter er det noget, der skal rettes. Slå tidssynkronisering til med chrony eller systemd-timesyncd, der hvor sonden kører.

:::tabs
@tab Docker Compose
OneUptimes sonder `probe-1` og `probe-2` bruger serverens ur. Tjek det:

```bash
timedatectl status
```

`System clock synchronized: no`: slå tidssynkronisering til, f.eks. med `sudo timedatectl set-ntp true`.
@tab Kubernetes
En sondes pods bruger deres nodes ur. Sammenlign sondens med appens:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Slå tidssynkronisering til på den node, hvis ur går forkert.
:::

### Sondens internetadgang

En global sonde nåede internettet og mistede det så. Når den starter, og hvert tiende minut, spørger den kendte websteder over HTTPS gennem sine egne proxyindstillinger, og siden det tidspunkt, fundet nævner, har den ikke nået nogen af dem. Indtil den når dem igen, holder den resultaterne af sine mislykkede tjek af offentlige adresser tilbage, så deres monitorer beholder deres status i stedet for at åbne en hændelse hver, og den rapporterer stadig sine tjek af private adresser. En kørsel af **Test monitor** holdes aldrig tilbage. Genskab sondens vej ud til internettet: dens firewallregler, dens proxy (`HTTP_PROXY`, `HTTPS_PROXY`), dens DNS-resolver og dens NAT-gateway. En sonde, der ikke har nået webstederne, siden den startede, antages at være air-gapped og rapporterer sine mislykkede tjek som før. En sonde, du selv kører, rapporterer dem alle med `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Hvis hvert fejlet tjek af en offentlig adresse skal rapporteres i stedet for at blive holdt tilbage, mens en global sonde er offline, sætter du `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` i `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` for `probe-2`) og kører `npm start` på Docker Compose, eller du sætter `probes.<name>.holdResultsWhenOffline: false` i dine Helm-værdier og kører `helm upgrade` på Kubernetes. I et netværk, der med vilje holdes væk fra internettet, slår du selve tjekket fra de samme steder med `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` eller `probes.<name>.internetAccessCheckEnabled: false`: så spørger sonden ingen af disse websteder, og dette fund vises ikke for den.

Sondens log siger, hvornår den mistede sin adgang, hvorfor, og hvornår den nåede internettet igen:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Enighed mellem sonder

En global sonde fejlede i de fleste af sine tjek af monitorer, som andre sonder så oppe i de seneste 10 minutter, så fejlen ligger mere sandsynligt på vejen fra denne sonde til monitorerne end i monitorerne selv. Kun monitorer, som to eller flere sonder tjekker, tælles med. Sammenlign, hvad denne sonde kan nå, med hvad de andre sonder kan: dens firewallregler, proxy, DNS-resolver og ruter til de monitorers adresser. Dens log siger, hvorfor hvert tjek fejlede:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### En global sonde holdt op med at rapportere

En global sonde har ikke rapporteret siden det tidspunkt, fundet nævner, mens en anden global sonde stadig rapporterer. Dens monitorer tjekkes kun af deres andre sonder, og en monitor, som ingen anden sonde tjekker, tjekkes slet ikke: fundet siger, hvor mange der er af hver. De sædvanlige årsager: dens container eller pod er stoppet eller bliver ved med at genstarte, den kan ikke nå OneUptimes adresse, eller serveren kender ikke længere dens nøgle. Kører du den ikke længere, så flyt dens monitorer til en anden global sonde med **Flyt monitorer** under **Indstillinger > Globale sonder**, og slet den derefter der.

:::tabs
@tab Docker Compose
Se, om den kører, og læs, hvorfor den stoppede:

```bash
npm run ps
npm run logs -- probe-1
```

Kør derefter `npm start` for at starte den igen. Brug `probe-2` til den anden sonde.
@tab Kubernetes
Se, om den kører, og læs, hvorfor den stoppede:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Start den derefter igen med `kubectl rollout restart deploy/my-oneuptime-probe-one`. Hver sonde under `probes` i Helm-værdierne kører som `my-oneuptime-probe-<key>`.
:::

## Adresse og certifikater

**Netværk og domæner** under **OneUptime-tilstand** i Admin-dashboardet viser på én side, hvad dette afsnit tjekker, med rettelsen til hver ting, der fejler: din adresse åbnet, sådan som besøgende åbner den (dens navn, det værtsnavn og den HTTPS, den når OneUptime med, WebSockets, anmodninger på 50 MB, OTLP over gRPC, HSTS og det certifikat, folk får), hvordan OneUptime skelner besøgendes adresser fra hinanden, hvor mange brugerdefinerede domæner projekterne har, med hvor mange af deres certifikater der ikke bliver fornyet eller udløber, og hvorfor, og hver tjeneste uden for serveren, som dens indstillinger bruger, nået direkte eller gennem din udgående proxy. Den spørger kun de værter, dine indstillinger nævner. Den tæller de brugerdefinerede domæner uden at nævne nogen af dem: hvert domæne hører til sit projekt, hvis **Opsætningens tilstand** siger, hvad der er galt med det. Når du åbner siden, vises det, tjekkene sidst fandt, og de køres, når ingen har kørt inden for det sidste døgn; **Kør igen** kører dem nu. **Kopiér til support** kopierer det hele, og supportpakken indeholder det samme i `networkAndDomains`.

### Delt besøgsadresse

Flere personer loggede ind fra én privat netværksadresse. OneUptime tæller en besøgende ud fra deres adresse, så den tæller dem som én: én persons mislykkede logins kan låse de andre ude. Som regel er det noget foran OneUptime, der giver den hver besøgende fra sin egen adresse. Intet skal ændres, hvis disse personer deler én computer eller én VPN.

En proxy, du selv kører, kan give hver besøgendes adresse videre, men OneUptime kan kun stole på den, så længe proxyen er den eneste vej ind: enhver, der når OneUptime uden om proxyen, vælger selv den adresse, OneUptime ser. Gør derfor først proxyen til den eneste vej ind, og tæl den derefter med.

:::tabs
@tab Docker Compose
Uden din egen proxy er det Docker: den giver OneUptime alle, der kommer over IPv6, fra én adresse. Slå IPv6 til for OneUptimes netværk, som [Besøgendes adresser](/docs/installation/docker-compose#besøgendes-adresser) viser.

Bag din egen proxy på denne server skal du kun udgive OneUptimes porte på loopback-adressen, så besøgende kun når den gennem proxyen. Tæl derefter proxyen med:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` tæller din proxy og OneUptimes ingress: læg én til for hver yderligere proxy, der tilføjer til `X-Forwarded-For`, som et CDN. Kør derefter `npm start`. Med proxyen på en anden maskine lader du kun proxyen nå port 80 og 443 med din firewall. [Brug din egen reverse proxy](/docs/installation/docker-compose#brug-din-egen-reverse-proxy) har hvert trin. En load balancer, der selv afslutter hver forbindelse, såsom DigitalOceans eller Hetzners, tilføjer ingen `X-Forwarded-For`: lad den sende PROXY-protokollen, og sæt `INGRESS_PROXY_PROTOCOL=true` med dens adresser i `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, som [Bag en load balancer, der sender PROXY-protokollen](/docs/installation/docker-compose#bag-en-load-balancer-der-sender-proxy-protokollen) viser.
@tab Kubernetes
Med chartets gateway-Service som `LoadBalancer` eller `NodePort` skal du bevare hver besøgendes adresse på vejen til gatewayen. Sæt dette i dine Helm-værdier, og kør derefter `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Bag din egen ingress controller (`ingress.enabled`) skal du i stedet sætte `externalTrafficPolicy: Local` på controllerens egen Service. Chartet gør gatewayens Service intern, så controlleren er den eneste vej ind, og sætter `trustedProxyHops` til controllerens klasse.

En load balancer, der selv afslutter forbindelsen, såsom en AWS Classic Load Balancer, viser sin egen adresse uanset politikken: lad den sende PROXY-protokollen, og sæt `nginx.proxyProtocol.enabled: true` med dens adresser i `nginx.proxyProtocol.trustedAddresses`, som [Bag en load balancer, der sender PROXY-protokollen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) i chartets vejledning viser; eller sæt en ingress controller, der læser PROXY-protokollen, foran, og lad folk komme ind gennem chartets Ingress. Hæv ikke `trustedProxyHops` for at opveje en delt adresse: ud over de proxyer, en besøgende virkelig passerer, læser den en post, som den besøgende selv skriver.
:::

### Liveopdateringer

Sider opdaterer sig selv gennem en forbindelse til `/realtime/socket`. En proxy foran OneUptime, der ikke giver headerne `Upgrade` og `Connection` videre, stopper WebSockets; en, der lukker forbindelser, som forbliver åbne, afbryder dem; en, der fordeler en sides long-polling-anmodninger på flere App-servere, ødelægger reserveløsningen. Når ingen af et helt døgns forbindelser havde en WebSocket, siger OneUptime, at en proxy foran den blokerer WebSockets, med rettelsen til den proxy, som [adressetjekket](#proxyen-foran-oneuptime) sidst nævnte; én WebSocket-forbindelse fjerner fundet.

:::tabs
@tab Docker Compose
Din proxy skal give headerne `Upgrade` og `Connection` videre for `/realtime/socket` og holde forbindelser åbne i mere end et minut. [Konfigurér proxyen](/docs/installation/docker-compose#konfigurér-proxyen) har indstillingerne til Caddy, NGINX og Traefik.
@tab Kubernetes
OneUptimes gateway giver WebSockets videre. Bag din egen ingress controller skal du hæve dens læse- og sende-timeouts til over et minut og lade den give WebSockets videre: se [Liveopdateringer når ikke frem til browseren](/docs/installation/kubernetes#liveopdateringer-når-ikke-frem-til-browseren).
:::

### Proxyen foran OneUptime

`npm run doctor` og `diagnose.sh` får OneUptime til at åbne den adresse, folk åbner, gennem det, der står foran den, sådan som browsere og exportere gør. Hver ting, der ikke kommer igennem, er et fund med den linje, der skal ændres i den proxy, der svarede:

- **Værtsnavnet.** OneUptime skelner sin egen adresse, statussider og brugerdefinerede domæner fra hinanden ved headeren `Host`, så proxyen skal give den videre, som browseren sendte den. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** En proxy, der afslutter TLS, skal sende `X-Forwarded-Proto: https`, ellers skriver OneUptime `http://`-links og holder ikke login-cookies på HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Liveopdateringer åbner en WebSocket på `/realtime/`. Uden en falder sider tilbage til long-polling, som er langsommere og kræver, at hver sides anmodninger når den samme App-server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` og `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets** under **Network**.
- **Anmodninger på 50 MB.** OneUptime tager imod anmodninger på op til 50 MB: vedhæftede filer, sonders skærmbilleder, telemetribatches. Nginx afviser mere end 1 MB, medmindre andet er angivet: `client_max_body_size 50M;`. ingress-nginx: annotationen `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Intet at ændre, medmindre exportere sender OTLP over gRPC til denne adresse. Så skal proxyen tale HTTP/2 og være sat op, som [Gennem din egen proxy](/docs/installation/docker-compose#gennem-din-egen-proxy) beskriver.

OneUptime genkender proxyen på dens svar: dens headere `Server` og `Via` og dens fejlsider. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare og AWS' og Google Clouds load balancere får hver deres egen linje; enhver anden får linjerne for de almindelige. Tjekket sender omkring 55 MB gennem proxyen, hvoraf OneUptime intet beholder. En `HOST`, der er serverens egen, såsom `localhost`, tjekkes ikke.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Ret den linje, et fund nævner, i din proxy, genindlæs proxyen, og kør derefter `npm run doctor` igen. [Konfigurér proxyen](/docs/installation/docker-compose#konfigurér-proxyen) har konfigurationer til Caddy og Nginx, der lukker alt igennem. Uden din egen proxy svarer OneUptimes ingress og lukker alt igennem.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` kører tjekket fra en app-pod, gennem det, der står foran releasen: [Tjek din installation](/docs/installation/kubernetes#tjek-din-installation) siger, hvordan du får den. Chartets gateway lukker alt igennem, og det gør en ingress controller af klassen `nginx` (`ingress.enabled`) også, med de annotationer, chartet sætter på sin Ingress. For en anden klasse tilføjer du det, dens controller har brug for, til `ingress.annotations` i dine Helm-værdier og kører derefter `helm upgrade` og `diagnose.sh` igen. En load balancer eller et CDN foran klyngen sættes op i sin egen konsol.
:::

### TLS-certifikat

Certifikatet til et af OneUptimes domæner er udløbet, så browsere afviser det. OneUptime fornyer selv de certifikater, den har fået fra Let's Encrypt; når fornyelsen fejler, er de sædvanlige årsager en DNS-post, der ikke længere peger på serveren, eller port 80 og 443, som Let's Encrypt ikke kan nå.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Peg domænets DNS-post på serveren, åbn port 80 og 443 mod internettet, og kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Peg domænets DNS-post på klyngens load balancer, og lad Let's Encrypt nå port 80 og 443. Med cert-manager siger `kubectl describe certificate`, hvorfor det ikke blev fornyet.
:::

### Certifikater for brugerdefinerede domæner

OneUptime kan ikke forny certifikaterne for nogle projekters brugerdefinerede domæner, og årsagen ligger på denne server: Port 80 er lukket for internettet, serveren kan ikke nå Let's Encrypt, eller dens Let's Encrypt-konto har nået en grænse. Punktet vises, når fornyelserne har fejlet i et døgn, og et certifikat har under tre uger tilbage, så der er tid, før browsere afviser domænet. Et domæne, der fejler af en årsag, der er dets egen, for eksempel dets DNS-post, tælles ikke med: Dets projektejere får en e-mail i stedet.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Åbn port 80 mod internettet, i serverens firewall og hos din cloududbyder, og lad den nå OneUptime: En proxy foran skal sende `/.well-known/acme-challenge/` videre. Lad serveren nå `acme-v02.api.letsencrypt.org` over HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Lad Let's Encrypt nå port 80 på klyngens load balancer, og lad en proxy foran OneUptime sende `/.well-known/acme-challenge/` videre. Lad OneUptimes pods nå `acme-v02.api.letsencrypt.org` over HTTPS.
:::

Der er intet at genstarte: OneUptime prøver selv igen, højst seks timer efter det seneste forsøg. **Netværk og domæner** tæller de brugerdefinerede domæner, der stadig ikke kan fornyes, efter årsag.

### TLS-certifikatbekræftelse

`NODE_TLS_REJECT_UNAUTHORIZED=0` slår certifikattjek fra for hver HTTPS-forbindelse, OneUptime opretter, så alle på netværket kan læse og ændre det, den sender. Stol i stedet på den certifikatudsteder, dit netværk bruger, med én indstilling: [Stol på din egen certifikatudsteder](/docs/self-hosted/private-network-access#stol-på-din-egen-certifikatudsteder) har hvert trin.

:::tabs
@tab Docker Compose
Fjern `NODE_TLS_REJECT_UNAUTHORIZED` fra den `docker-compose.override.yml`, der sætter den: `config.env` giver den, og `NODE_EXTRA_CA_CERTS`, videre til ingen container. Læg din certifikatudsteders certifikat i en PEM-fil på serveren, og angiv den med `TRUSTED_CA_CERTIFICATES_FILE` i `config.env`. Kør derefter `npm start`.
@tab Kubernetes
Sæt `ssl.skipVerification` til `false`, og fjern `NODE_TLS_REJECT_UNAUTHORIZED` fra enhver `extraEnv`. Angiv din certifikatudsteders certifikat i `ssl.trustedCaBundle`, som monterer det i hver pod, der kører OneUptimes kode. Kør derefter `helm upgrade`.
:::

### Din egen certifikatudsteder

OneUptime stoler ud over de offentlige certifikatudstedere på dine egne, som du giver den: til et SMTP-relæ, en SSO-udbyder, en webhook, et overvåget websted eller en proxy, der inspicerer TLS. Fundet siger, at filen med dem ikke kunne læses eller ikke indeholder noget certifikat, så OneUptime afviser de servere, de har underskrevet, eller at en af dem snart udløber eller er udløbet.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Den anden kommando viser certifikaterne i den fil, `TRUSTED_CA_CERTIFICATES_FILE` nævner: hvert certifikats udløb og derefter dets subjekt. Læg dine certifikatudstederes certifikater i den fil som PEM, fornyede certifikater medregnet, og lad alle læse den (`chmod 644`). Genstart derefter OneUptime: `npm stop` og derefter `npm start`. `npm run doctor` tjekker også filen.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Den sidste kommando viser certifikaterne i bundtet: hvert certifikats udløb og derefter dets subjekt; med `ssl.trustedCaBundle.pem` lægger du dem selv i `ca.pem`; med en anden nøgle end `ca.crt` angiver du den i stedet for `ca\.crt`. Læg dine certifikatudstederes certifikater i bundtet som PEM, fornyede certifikater medregnet. Kør derefter `helm upgrade`, og genstart OneUptimes pods, når bundtet er en ConfigMap eller Secret af dine egne: de læser det, når de starter.
:::

[Stol på din egen certifikatudsteder](/docs/self-hosted/private-network-access#stol-på-din-egen-certifikatudsteder) har hvert trin.

## Indstillinger, licens og beskeder

### Miljøkonfiguration

En indstilling, OneUptime læste ved start, har en værdi, den ikke kan bruge, så den faldt tilbage til standardværdien. Fundet nævner hver indstilling.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Ret værdien i `config.env`: et tal, hvor der forventes et tal, `true` eller `false` for en kontakt. Kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Ret værdien i dine Helm-værdier, og kør derefter `helm upgrade`.
:::

### Opstartsmigrering

Hver gang OneUptime starter, og i hvert migrate-Job på Kubernetes, anvender dens opstartsmigreringer det, miljøet sætter, f.eks. LLM-udbyderen fra `GLOBAL_LLM_PROVIDER_*`. En, der fejler, springes over, så OneUptime stadig starter, og det, den anvender, blev ikke anvendt. Dens fejl, på siden **Migreringer** i OneUptime-tilstand og i loggen, nævner, hvad der skal rettes, oftest en indstilling. Fundet forsvinder, når migreringen kører uden at fejle.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Ret indstillingen i `config.env`, og kør derefter `npm start`: OneUptime kører sine opstartsmigreringer, når den starter.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Ret værdien i dine Helm-værdier, og kør `helm upgrade`, eller genstart app-pods'ene, når ingen værdi ændres: hver kører opstartsmigreringerne, når den starter.
:::

### Tofaktorgodkendelse for hovedadministratorer

En masteradministrator kan ændre alle indstillinger på denne server og administrere alle projekter og brugere, så en stjålet adgangskode ville være nok til at overtage den. Fundet nævner hver masteradministrator, der kan logge ind med en adgangskode alene. Hver af dem aktiverer selv tofaktorgodkendelse på sin egen profil i dashboardet, som [Slå tofaktorgodkendelse til](/docs/introduction/your-account#slå-tofaktorgodkendelse-til) viser. Eller slå **Kræv tofaktorgodkendelse af alle masteradministratorer** til under **Admin Dashboard > Indstillinger > Godkendelse**: så opsætter hver af dem en godkendelsesapp eller en sikkerhedsnøgle, næste gang de logger ind. Indtil alle har gjort det, nævner fundet ingen ved navn: det siger, hvor mange der mangler, og du skal ikke gøre noget. Masteradministratorer, hvis konti blev oprettet med single sign-on, er udeladt: deres identitetsudbyder beder om den anden faktor.

:::tabs
@tab Docker Compose
`npm run doctor` nævner de masteradministratorer, der stadig kan logge ind med en adgangskode alene. Kør den igen, når de har slået tofaktorgodkendelse til:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` nævner de masteradministratorer, der stadig kan logge ind med en adgangskode alene. Kør den igen, når de har slået tofaktorgodkendelse til:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise-licens

Enterprise-licensen er udløbet eller ikke gyldig, så Enterprise Editions funktioner er begrænsede. Åbn **Indstillinger > Licens** i Admin-dashboardet for at se den, og forny eller erstat den der. Community-funktionerne virker fortsat.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Beskedkanal

Notifikationer gennem en af serverens beskedkanaler, f.eks. WhatsApp eller Telegram, fejler med den fejl, fundet nævner. Tjek kanalens legitimationsoplysninger på dens side under **Indstillinger** i Admin-dashboardet, og send en testbesked derfra.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Brugerdefineret kanal

Tilkald gennem en af serverens brugerdefinerede kanaler er ikke kommet igennem siden det tidspunkt, fundet nævner. Kanalens **Status** på **Indstillinger > Brugerdefinerede kanaler** i Admin-dashboardet siger hvorfor: den status, dens tjeneste svarede med, eller at tjenesten ikke svarede i tide, afviste forbindelsen, har et værtsnavn, der ikke findes, eller et TLS-certifikat, OneUptime afviser. Ret tjenesten, og vælg derefter **Send test** der: det næste tilkald eller den næste test, der kommer igennem, fjerner fundet. Se [Når en kanal holder op med at levere](/docs/self-hosted/custom-notification-channels#når-en-kanal-holder-op-med-at-levere).

For at se, om OneUptime når tjenesten, så spørg fra OneUptimes egen server. Enhver HTTP-status, selv en fejlstatus, betyder, at den gør; ellers siger fejlen, hvorfor ikke:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack og Microsoft Teams

Slack- og Microsoft Teams-appenes indstillinger hører til serveren, så når en af dem holder op med at virke, holder den op i alle projekter på én gang. Hvert fund siger, hvad der er galt, med sin rettelse, og linker til sin apps vejledning: [Slack](/docs/self-hosted/slack-integration#når-oneuptime-tilstand-siger-at-slack-appen-ikke-virker) eller [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#når-oneuptime-tilstand-siger-at-microsoft-teams-appen-ikke-virker). Kopiér værdierne igen fra din Slack-apps side på api.slack.com eller fra appregistreringen i Azure-portalen, og sæt dem derefter:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

Kør derefter `npm start`.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

Kør derefter `helm upgrade`.
:::

### Beskeder om nedbrud når ingen

Når serverens e-mail holder op med at virke, kan OneUptime ikke fortælle masteradministratorerne det via e-mail. Den fortæller dem det via push på hver enhed, de har logget ind i OneUptime-appen på, eller via SMS til det nummer, der er angivet på kortet **Besked om nedbrud** under **OneUptime-tilstand** i Admin-dashboardet. Fundet siger, at ingen af delene ville nå nogen: ingen masteradministrator har en enhed, som push når frem til, og der sendes ikke SMS til noget nummer. Log ind i OneUptime-appen som masteradministrator, eller angiv på det kort et nummer, der skal have SMS: den går gennem serverens egne SMS-indstillinger. Vælg derefter **Send test** der: den siger, hvad hver vej gjorde. Se [Få besked, når e-mail eller sonderne stopper](/docs/emails/email-providers#få-besked-når-e-mail-eller-sonderne-stopper).

:::tabs
@tab Docker Compose
`npm run doctor` siger det, indtil push eller SMS ville nå en masteradministrator:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` siger det, indtil push eller SMS ville nå en masteradministrator:

```bash
helm test my-oneuptime --logs
```
:::

### Vagttilkald, der fejler

Vagttilkald kunne ikke leveres i den seneste time på tværs af alle projekter: fundet siger, hvor mange, og hvilke koder udbyderne svarede med. **Levering** under **OneUptime-tilstand** i Admin-dashboardet viser hver kode med, hvad den betyder, hvor mange projekter den berører, og om de tilkald gik gennem serverens indstillinger eller et projekts egne. Ret de indstillinger eller den udbyderkonto, koden nævner: serverens på deres side under **Indstillinger** i Admin-dashboardet, og et projekts egen Twilio-konto, SMTP-server eller arbejdsområdeforbindelse i det projekt. Hver besked, og hvad udbyderen svarede, står i projektets [notifikationslogs](/docs/notifications/notification-logs).

Fundet forsvinder en time efter, at fejlene stopper:

:::tabs
@tab Docker Compose
`npm run doctor` viser det indtil da:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` viser det indtil da:

```bash
helm test my-oneuptime --logs
```
:::

### Vagtpolitikker, der ikke starter

Kørsler af vagtpolitikker kunne ikke startes i den seneste time, så de tilkaldte ingen: fundet siger, hvor mange. En kørsel starter ikke, når f.eks. databasen får timeout, eller dens politik blev slettet et øjeblik før. Loggen nævner hver kørsels politik, den hændelse, advarsel eller episode, den var til, og hvorfor, på en linje med `could not be started`. Den posts vagtfane viser de kørsler, der startede: tilkald manuelt alle andre, den har brug for. Fundet forsvinder en time efter den seneste kørsel, der ikke startede.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Læs også `npm run logs -- worker`, når `worker`-containerne kører.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Læs også `kubectl logs deploy/my-oneuptime-worker` med `worker.enabled`.
:::

### Afviste e-mails og spamklager

Serverens egen mailtjeneste meldte, at for mange af de e-mails, serveren sendte i de seneste 24 timer, blev afvist permanent eller markeret som spam: se [Læs afvisninger og spamklager](/docs/emails/email-providers#læs-afvisninger-og-spamklager). Mailtjenester gennemgår en konto, hvis afvisningsrate når 5 %, eller hvis klagerate overstiger 0,1 %, og Amazon SES kan sætte en konto på pause ved 10 % eller 0,5 %: så fejler hver e-mail, serveren sender. Begge rater står på kortet **Afviste e-mails og spamklager** under **Indstillinger > Notifikationer > E-mails** i Admin-dashboardet.

- Afvisninger: **Adresser, som mailserveren afviste**, på samme side, viser hver adresse, der blev afvist, og hvert projekts **E-mail-log** markerer de e-mails, der blev det. Fjern de adresser fra statussidens abonnenter og notifikationsmetoder.
- Spamklager: send kun statussidens e-mails til abonnenter, der har bedt om dem, og hold afmelding ét klik væk.

Raterne tæller kun de begivenheder, serveren modtog. En anmodning, den afviste, og en begivenhed, den ikke kunne gemme, står i appens log:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Set fra værten og klyngen

OneUptime tjekker sig selv indefra, så den kan ikke se en af sine egne containere, der bliver ved med at genstarte, serverens disk, der bliver fyldt op, eller en pod, der aldrig starter. Den planlagte doctor tjekker dem udefra og rapporterer det, den finder, til OneUptime-tilstand: under **Set fra værten** på Docker Compose og **Set fra klyngen** på Kubernetes, hver med tidspunktet for dens seneste rapport. Et fund, der skal rettes, meddeles masteradministratorerne én gang, ligesom OneUptimes egne fund. En rapport indeholder hvert funds ord og rettelse og aldrig en loglinje eller en indstilling.

- På Docker Compose planlægger `npm start` `npm run doctor -- --report` hvert 15. minut med en systemd-timer eller en cron-linje, hvor den ikke kan bruge systemd. `DOCTOR_SCHEDULE` i `config.env` siger, hvor ofte: `5m`, `10m`, `15m`, `30m` eller `1h` eller `off`.
- På Kubernetes kører Helm-chartets doctor-CronJob `diagnose.sh` i OneUptimes namespace hvert 15. minut. Dens rolle læser OneUptimes pods, events, Jobs, Deployments, volume claims og autoscalere dér og hverken en hemmelighed, en log eller en shell. `doctor.schedule.everyMinutes` i dine Helm-værdier siger, hvor ofte, og `doctor.schedule.enabled: false` slår den fra.

### Set fra værten eller klyngen

Hvert fund angiver, hvad doctor fandt, og dets rettelse. Et tjek, der ikke kunne køre, står under dem, med årsagen og det, der skal gøres. Når doctor intet kunne tjekke, er det fundet, med årsagen og det, den mangler. Kør doctor for at se hvert af dem i sin helhed:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Ret det, den siger. Den næste rapport udelader det, der er rettet, og fundet forsvinder.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Ret det, den siger. CronJobbets næste rapport udelader det, der er rettet, og fundet forsvinder.
:::

### Ingen rapport fra den planlagte doctor

OneUptime-tilstand siger det, når der ikke er kommet nogen rapport i dobbelt så lang tid som planen: det, kun værten eller klyngen ser, tjekkes ikke, før der kommer en.

:::tabs
@tab Docker Compose
Se, om planen kører, og hvorfor en kørsel ikke rapporterede:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Uden systemd viser `crontab -l` dens linje, eller `/etc/cron.d/oneuptime-doctor` som root. `npm start` sætter planen tilbage. For at stoppe den sætter du `DOCTOR_SCHEDULE=off` i `config.env` og kører `npm start`.
@tab Kubernetes
Se CronJobbets seneste kørsler, og læs en kørsels log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Et mislykket Job siger hvorfor i sin log. Mens OneUptime installeres eller opgraderes, slutter en kørsel, der ikke finder den klar endnu, uden fejl, og den næste kørsel tjekker igen. Kubernetes sletter et mislykket Job et døgn efter, at det sluttede.

For at stoppe den sætter du `doctor.schedule.enabled` til `false` i dine Helm-værdier og kører `helm upgrade`. OneUptime-tilstand holder op med at vente på dens rapporter 7 dage efter den seneste.
:::

## Tjek, der ikke kunne køre

OneUptime siger, når den ikke kunne læse det, den tjekker, i stedet for at kalde det i orden: dens datalagres ure, om den afviser telemetri, eller om `ENCRYPTION_SECRET` er den nøgle, databasen blev krypteret med. Årsagen står i appens log på en linje, der nævner `AdminHealth`. Oftest svarede et datalager ikke: ret det fund først. Vælg derefter **Tjek igen**.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Fund med deres egen vejledning

Disse fund linker til den vejledning, der dækker dem, til Docker Compose og Kubernetes:

| Fund | Vejledning |
| --- | --- |
| Databasemigreringer, der fejlede eller stadig kører, og en opgradering, der stoppede | [Kør migreringerne igen](/docs/installation/upgrading#kør-migreringerne-igen) |
| Baggrundsjob, kø-workers, planlagte job og OneUptimes egne tjek | [Når ingen server behandler køerne](/docs/self-hosted/architecture#når-ingen-server-behandler-køerne) |
| Baggrundsjob, der bliver ved med at fejle | [Når baggrundsjob bliver ved med at fejle](/docs/self-hosted/architecture#når-baggrundsjob-bliver-ved-med-at-fejle) |
| Planlagte job, der ikke kører, bliver ved med at fejle eller springes over | [Når et planlagt job stopper eller bliver ved med at fejle](/docs/self-hosted/architecture#når-et-planlagt-job-stopper-eller-bliver-ved-med-at-fejle) |
| Genstart af processer, hukommelse, event loop og manglende processer | [Når en proces bliver ved med at genstarte](/docs/self-hosted/architecture#når-en-proces-bliver-ved-med-at-genstarte) |
| Blandede versioner, indstillinger, der er forskellige mellem pods, og en global sondes udgivelse | [Når dele af OneUptime kører forskellige udgivelser eller indstillinger](/docs/self-hosted/architecture#når-dele-af-oneuptime-kører-forskellige-udgivelser-eller-indstillinger) |
| Globale Runnere | [Når en global Runner holder op med at sende heartbeats](/docs/runbooks/agents#når-en-global-runner-holder-op-med-at-sende-heartbeats) |
| Indsættelser, som ClickHouse afviste, skrivebeskyttede tabeller, Keeper og distribuerede indsættelser | [Når ClickHouse afviser telemetri](/docs/self-hosted/clickhouse-disk#når-clickhouse-afviser-telemetri) |
| Telemetri over sin opbevaringstid | [Telemetri over sin opbevaringstid](/docs/self-hosted/clickhouse-disk#telemetri-over-sin-opbevaringstid) |
| ClickHouse-disk, der forventes at blive fyldt | [Hvornår den bliver fyldt](/docs/self-hosted/clickhouse-disk#hvornår-den-bliver-fyldt) |
| Heartbeat | [Hold øje med OneUptime udefra](/docs/installation/docker-compose#hold-øje-med-oneuptime-udefra), på [Kubernetes](/docs/installation/kubernetes#overvåg-oneuptime-udefra) |
| Modtager ikke, og tabt telemetri | [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving) |
| Globale sonder, der er bagud, og planlægning af sonder | [En sonde er bagud](/docs/probe/custom-probe#en-sonde-er-bagud) |
| Adresse og det certifikat, folk får på den | [Slå HTTPS til](/docs/installation/self-hosting-guide#slå-https-til) |
| DNS og netværk | [Andre udgående forbindelser](/docs/self-hosted/private-network-access#andre-udgående-forbindelser) |
| Krypteringshemmelighed | [Når ENCRYPTION_SECRET ikke matcher databasen](/docs/self-hosted/secrets#når-encryption_secret-ikke-matcher-databasen) og [Roter ENCRYPTION_SECRET](/docs/self-hosted/secrets#roter-encryption_secret) for den, OneUptime blev leveret med |
| Registrering af globale sonder | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Klyngenøgle | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Adgangskoder til datalagre | [Adgangskoder til datalagre](/docs/self-hosted/secrets#adgangskoder-til-datalagre) |
| Indgående e-mail | [Konfigurer OneUptime](/docs/self-hosted/sendgrid-inbound-email#konfigurer-oneuptime) |
| Afviste Twilio-callbacks | [Konfigurer netværksadgang](/docs/self-hosted/twilio-integration#3-konfigurer-netværksadgang) |
| Twilio-callbacks, der ikke når denne server | [Udgiv callbacks fra en privat installation](/docs/self-hosted/twilio-integration#udgiv-callbacks-fra-en-privat-installation) |
| Helm-chart på Kubernetes | [Hvad chartet advarer om](/docs/installation/kubernetes#hvad-chartet-advarer-om) |
| Skrivning af telemetri | [Indstillinger, hvis standardværdi er ændret](/docs/installation/upgrading#indstillinger-hvis-standardværdi-er-ændret) |
| Version, en opgradering, der er i gang, og en database, som en nyere version har migreret | [Opgradering](/docs/installation/upgrading), på den selvstændige hurtigstart [Opdatér hurtigstarten](/docs/installation/docker-compose#opdatér-hurtigstarten) |
| Datalagrenes versioner: ældre end dem, OneUptime kører på, ved deres supportophør eller nyere end dem, OneUptime er testet på | [Datalagrenes versioner](/docs/installation/upgrading#datalagrenes-versioner) |
