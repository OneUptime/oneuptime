# OneUptime-tilstand

OneUptime tjekker sig selv hvert 5. minut: sine databaser, sine baggrundsjob, sine sonder, sin adresse og sine indstillinger. Det, der kræver opmærksomhed, står øverst på **OneUptime-tilstand** i Admin-dashboardet, det værste først. På serveren skriver `npm run doctor` på Docker Compose og `helm test` og `diagnose.sh` på Kubernetes de samme fund ud. Hvert fund linker til sit afsnit på denne side eller til den vejledning, der dækker det fuldt ud.

:::cards
- [Før du starter](#før-du-starter): Hvor fundene står, og de kommandoer, denne side bruger.
- [Datalagre, der ikke svarer](#datalagre-der-ikke-svarer): PostgreSQL, ClickHouse og Valkey.
- [PostgreSQL-tilstand](#postgresql-tilstand): Forbindelser, OneUptimes forbindelsespulje, låseventetider, lange transaktioner, oppustede tabeller, transaktions-ID-alder, disken og replikeringsslots, læsekopien, en pooler og PostgreSQL's TLS-certifikat.
- [Valkey-tilstand](#valkey-tilstand): Dens udsættelsespolitik, hukommelse, forbindelser og lagring på disk.
- [ClickHouse-tilstand](#clickhouse-tilstand): Afviste indsættelser, mutationer, dele, dens disk og dens skema.
- [Telemetri og ure](#telemetri-og-ure): Afvist telemetri og ure, der er uenige.
- [Sonder](#sonder): Batching, ping, den syntetiske browser og replikaer.
- [Address and certificates](#adresse-og-certifikater): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [Indstillinger, licens og beskeder](#indstillinger-licens-og-beskeder): Miljøvariabler, opstartsmigreringer, masteradministratorers tofaktorgodkendelse, Enterprise-licensen, beskedkanaler og brugerdefinerede kanaler samt Slack og Microsoft Teams.
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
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
npm run logs --services=app
```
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
npm run logs --services=postgres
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

ClickHouse indeholder logs, metrikker, traces og monitorresultater. Så længe den ikke svarer, gemmes ingen af dem. De sædvanlige årsager: dens container eller pod er stoppet, dens disk er fuld, eller den er løbet tør for hukommelse.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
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

Valkey indeholder køerne til baggrundsjob og liveopdateringerne. Så længe den ikke svarer, stopper baggrundsjob og liveopdateringer. Når køerne kører på deres egen Valkey (`VALKEY_QUEUE_HOST`, eller `valkey.queue.enabled` i Helm-værdierne), siger fundet **Kø-Valkey**, og telemetriindtagelse og opdateringer fra sonder stopper også. De sædvanlige årsager: dens container eller pod er stoppet, den er løbet tør for hukommelse, eller den adgangskode, OneUptime forbinder med, er ikke Valkeys.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Den sidste kommando svarer `PONG`, når Valkey virker. Kør `npm start` for at starte den igen. Med din egen Valkey skal du tjekke, at `VALKEY_HOST` og `VALKEY_QUEUE_HOST` i `config.env` nævner den, og at serveren kan nå den.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

Der er kun en pod `my-oneuptime-valkey-queue-0` med `valkey.queue.enabled`. `OOMKilled` i `kubectl describe pod`: hæv `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` for kø-Valkey), og kør derefter `helm upgrade`.
:::

## PostgreSQL-tilstand

### PostgreSQL-forbindelser

PostgreSQL er tæt på `max_connections`. Når hver forbindelse er optaget, afviser den nye, og anmodninger og baggrundsjob fejler.

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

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
npm run logs --services=app | grep -i replica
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

OneUptime beder PostgreSQL om `lock_timeout` og `jit=off`, når den forbinder. En connection pooler foran PostgreSQL, f.eks. din egen PgBouncer, smed dem væk, så en forespørgsel kan vente på en lås i det uendelige.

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
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
Se, hvad appen får fra dine værdier:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Sæt `externalPostgres.ssl.verify: true`, med den CA, der signerede PostgreSQL's certifikat, i `externalPostgres.ssl.ca`, medmindre en offentlig CA gjorde det, og kør `helm upgrade`. Når certifikatet ikke godkendes, forbinder OneUptime ikke, og appen og migrate-Jobbet logger hvorfor:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Valkey-tilstand

### Valkey-udsættelsespolitik

Valkey smider nøgler ud for at skabe plads, når dens `maxmemory-policy` ikke er `noeviction`. Køerne til baggrundsjob og deres låse ligger i Valkey, så den kan smide et job eller en lås ud uden et ord.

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

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Hæv `VALKEY_MAX_MEMORY` i `config.env` (`2gb`, når den er tom), og kør derefter `npm start`. Bliver køerne ved med at vokse, er workerne bagud: se [Når ingen server behandler køerne](/docs/self-hosted/architecture#når-ingen-server-behandler-køerne).
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Hæv `valkey.master.resources.limits.memory` (Valkeys `maxmemory` er en andel af den), eller sæt `valkey.maxmemory`. For at holde køerne adskilt fra cachen skal du sætte `valkey.queue.enabled: true`. Kør derefter `helm upgrade`.
:::

### Valkey-nøgleudsættelser

Valkey har smidt nøgler ud for at skabe plads, og med dem baggrundsjob, tællere til hastighedsgrænser eller låse. Det sker, når udsættelsespolitikken ikke er `noeviction`, og hukommelsen er fuld. Ret begge dele, som i [Valkey-udsættelsespolitik](#valkey-udsættelsespolitik) og [Valkey-hukommelse](#valkey-hukommelse).

Valkey counts the keys it evicted from the moment it started. OneUptime Health tells you how many it evicted in the last 30 minutes, with the count since it started: it keeps a reading of Valkey's counters in Valkey every few minutes, and compares them. Half an hour after the last eviction the finding goes away, and so does the outage notification, with no restart of Valkey. Without an earlier reading, a count on a Valkey that started less than an hour ago counts as recent; one on a Valkey that has run longer is not said, as OneUptime cannot tell when it happened.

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

Valkey afviste forbindelser, fordi den nåede `maxclients`. Hver forbindelse fra app, worker og sonde tæller med.

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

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
npm run logs --services=valkey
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

### Valkey restarted

The Valkey that holds OneUptime's queues restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty, and every job that waited in it is lost: notifications not yet sent, such as the emails, SMS and calls for an incident just opened, workflow runs, retries waiting their turn, and monitor results and telemetry not yet processed. Scheduled jobs are not lost: each OneUptime server adds them again when Valkey is back.

The finding says when Valkey restarted, for a day after. When Valkey keeps an append-only file, it says the queued jobs were kept. When Valkey loses what it held while OneUptime runs, OneUptime also records which queues held jobs and how many, and the telemetry lost finding and the Downtime and lost telemetry card name them.

Keeping the jobs has a cost: Valkey writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs --services=valkey
```

To keep the queued jobs across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep the queued jobs across a restart, run the queues on a Valkey of their own kept on disk (`valkey.queue.enabled: true`), or set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse-tilstand

### ClickHouse-indlæsningstryk

ClickHouse afviser indsættelser, så OneUptime holder telemetri tilbage, og dens workers venter. De sædvanlige årsager: dens disk er næsten fuld, merges er bagud ([Aktive ClickHouse-dele](#aktive-clickhouse-dele)), eller for mange indsættelser kører på én gang.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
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

OneUptime samler allerede telemetriindsættelser i batches. Gør batchene større og færre: hæv `TELEMETRY_FANIN_MAX_WAIT_MS`, og sænk `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` i `config.env`, og kør derefter `npm start`. Giv serveren mere CPU, hvis merges stadig kommer bagud.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samler allerede telemetriindsættelser i batches. Gør batchene større og færre: hæv `app.telemetryFanInMaxWaitMs`, og sænk `app.telemetryFanInMaxConcurrentInserts` (det samme under `worker` med `worker.enabled`). Giv ClickHouse mere CPU med `clickhouse.resources`. Kør derefter `helm upgrade`.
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
npm run logs --services=app | grep "ClickHouse schema sync"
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

OneUptime afviser telemetri, den ikke kan følge med i, og beder afsenderne om at prøve igen senere. Den afviser alle projekters telemetri, mens dens kø-Valkey bruger mere end `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` af sin hukommelse, og ét projekts slags telemetri, mens mere end `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` batches af den venter. Monitorerne tjekker videre i begge tilfælde.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

For alle projekter: giv Valkey mere hukommelse med `VALKEY_MAX_MEMORY` i `config.env`, og find derefter ud af, hvorfor køen rummer så meget: workers, der er bagud, eller ClickHouse, der afviser det, de gemmer. For ét projekt: sæt dets budgetter på dets side **Indtagelsesbudgetter**, eller hæv `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` i `config.env`. Kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

For alle projekter: hæv `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory`, når køerne har deres egen Valkey), og find derefter ud af, hvorfor køen rummer så meget: workers, der er bagud, eller ClickHouse, der afviser det, de gemmer. For ét projekt: sæt dets budgetter på dets side **Indtagelsesbudgetter**, eller hæv `telemetry.projectQueueLimit`. Kør derefter `helm upgrade`.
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
kubectl exec deploy/my-oneuptime-app -- date -u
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

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

OneUptimes sonder `probe-1` og `probe-2` får `NET_RAW`. En sonde, du selv kører: tilføj `--cap-add NET_RAW` til dens `docker run` eller `cap_add: [NET_RAW]` til dens Compose-service.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Chartet giver sine sonder `NET_RAW`. Et Pod Security admission-niveau eller en politik, der fjerner den, forhindrer ping i at virke: tillad den for sondens pods, eller sæt sysctl'en `net.ipv4.ping_group_range` til `0 2147483647` i deres pod security context.
:::

### Syntetisk browser på sonde

Sonden kan ikke køre syntetiske browsertjek pålideligt: Chromium mangler, eller `/dev/shm` er for lille til den.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

OneUptimes sonde-image indeholder Chromium. Giv sonden mindst 512 MiB delt hukommelse: `GLOBAL_PROBE_1_SHM_SIZE` (eller `GLOBAL_PROBE_2_SHM_SIZE`) i `config.env`, `512m`, når den er tom. Kør derefter `npm start`.
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

Chartet monterer en hukommelsesbaseret `/dev/shm` på `probes.<name>.syntheticMonitorSharedMemorySizeLimit`, `512Mi`, når den er tom: hæv den, hvis tjek løber tør for delt hukommelse, og kør derefter `helm upgrade`. Brug det sonde-image, OneUptime leverer, som indeholder Chromium.
:::

### Sondekopi-tilstand

Kopier af en sonde har problemer, så deres monitorer bliver tjekket for sent eller slet ikke. Hver slags problem er sit eget fund: det nævner kopierne ved værtsnavn og den ene indstilling for den slags. Under **Sondereplikaer** på siden **Globale sonder** i OneUptime-tilstand står hver kopi af hver tilsluttet sonde med sit værtsnavn, sin version, hvornår den sidst rapporterede, og hvad der er galt med den.

- **Tabte resultater**: sonden kunne ikke aflevere tjekresultater til OneUptime. OneUptime var ved at genstarte eller uden for rækkevidde, eller den svarede optaget, mens dens kø var fuld, og sondens log siger hvilket. Ingen af sondens indstillinger bringer dem tilbage: ret det, og genstart derefter sonden, da tællingen løber fra, da den startede.
- **Syntetiske tjek venter**: den har flere syntetiske tjek, end den kører på én gang. Lad den køre flere, og giv den hukommelsen til dem: op til 1,5 GiB hver.
- **Enhedspolls venter**: den poller så mange netværksenheder på én gang, som den må. Lad den polle flere, og giv den CPU til at matche.
- **Mangler CPU**: den går i stå, så dens tjek kan få timeout, og deres monitorer ser ud til at være nede. Giv den mere CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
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

- Syntetiske tjek venter: hæv `probes.<name>.syntheticMonitorMaxConcurrency` og `probes.<name>.resources.limits.memory` tilsvarende, omkring 1,5 GiB for hver. Sonden kører så mange på én gang, som der er plads til inden for dens hukommelsesgrænse, op til 4: så længe grænsen holder den til færre, skal du hæve grænsen.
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
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

Slå tidssynkronisering til på den node, hvis ur går forkert.
:::

### Sondens internetadgang

En global sonde nåede internettet og mistede det så. Når den starter, og hvert tiende minut, spørger den kendte websteder over HTTPS gennem sine egne proxyindstillinger, og siden det tidspunkt, fundet nævner, har den ikke nået nogen af dem. Indtil den når dem igen, holder den resultaterne af sine mislykkede tjek af offentlige adresser tilbage, så deres monitorer beholder deres status i stedet for at åbne en hændelse hver, og den rapporterer stadig sine tjek af private adresser. En kørsel af **Test monitor** holdes aldrig tilbage. Genskab sondens vej ud til internettet: dens firewallregler, dens proxy (`HTTP_PROXY`, `HTTPS_PROXY`), dens DNS-resolver og dens NAT-gateway. En sonde, der ikke har nået webstederne, siden den startede, antages at være air-gapped og rapporterer sine mislykkede tjek som før. En sonde, du selv kører, rapporterer dem alle med `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Sondens log siger, hvornår den mistede sin adgang, hvorfor, og hvornår den nåede internettet igen:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1 | grep -i internet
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
npm run logs --services=probe-1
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
npm run logs --services=probe-1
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

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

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

`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress: add one for each further proxy that appends to `X-Forwarded-For`, such as a CDN. Then run `npm start`. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your firewall. [Use your own reverse proxy](/docs/installation/docker-compose#brug-din-egen-reverse-proxy) has each step. A load balancer that ends each connection itself, such as DigitalOcean's or Hetzner's, adds no `X-Forwarded-For`: have it send the PROXY protocol, and set `INGRESS_PROXY_PROTOCOL=true` with its addresses in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, as [Behind a load balancer that sends the PROXY protocol](/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol) shows.
@tab Kubernetes
Med chartets gateway-Service som `LoadBalancer` eller `NodePort` skal du bevare hver besøgendes adresse på vejen til gatewayen. Sæt dette i dine Helm-værdier, og kør derefter `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Bag din egen ingress controller (`ingress.enabled`) skal du i stedet sætte `externalTrafficPolicy: Local` på controllerens egen Service. Chartet gør gatewayens Service intern, så controlleren er den eneste vej ind, og sætter `trustedProxyHops` til controllerens klasse.

A load balancer that ends the connection itself, such as an AWS Classic Load Balancer, shows its own address whatever the policy: have it send the PROXY protocol, and set `nginx.proxyProtocol.enabled: true` with its addresses in `nginx.proxyProtocol.trustedAddresses`, as [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in the chart's guide shows; or put an ingress controller that reads the PROXY protocol in front, and bring people in through the chart's Ingress. Do not raise `trustedProxyHops` to make up for a shared address: past the proxies a visitor really passes through, it reads an entry the visitor writes.
:::

### Liveopdateringer

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
Din proxy skal give headerne `Upgrade` og `Connection` videre for `/realtime/socket` og holde forbindelser åbne i mere end et minut. [Konfigurér proxyen](/docs/installation/docker-compose#konfigurér-proxyen) har indstillingerne til Caddy, NGINX og Traefik.
@tab Kubernetes
OneUptimes gateway giver WebSockets videre. Bag din egen ingress controller skal du hæve dens læse- og sende-timeouts til over et minut og lade den give WebSockets videre: se [Liveopdateringer når ikke frem til browseren](/docs/installation/kubernetes#liveopdateringer-når-ikke-frem-til-browseren).
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2 and pass `/opentelemetry.proto.collector.` on to port 4317, as [Through your own proxy](/docs/installation/docker-compose#through-your-own-proxy) shows.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#konfigurér-proxyen) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#tjek-din-installation) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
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

### TLS-certifikatbekræftelse

`NODE_TLS_REJECT_UNAUTHORIZED=0` turns off certificate checks for every HTTPS connection OneUptime makes, so anyone on the network can read and change what it sends. Trust the certificate authority your network uses instead, with one setting: [Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

:::tabs
@tab Docker Compose
Remove `NODE_TLS_REJECT_UNAUTHORIZED` from the `docker-compose.override.yml` that sets it: `config.env` passes it, and `NODE_EXTRA_CA_CERTS`, to no container. Put your certificate authority's certificate in a PEM file on the server, and name it with `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Then run `npm start`.
@tab Kubernetes
Set `ssl.skipVerification` to `false`, and remove `NODE_TLS_REJECT_UNAUTHORIZED` from any `extraEnv`. Give your certificate authority's certificate in `ssl.trustedCaBundle`, which mounts it in every pod that runs OneUptime's code. Then run `helm upgrade`.
:::

### Your own certificate authority

OneUptime trusts the certificate authorities of your own it is given, besides the public ones: for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that inspects TLS. The finding says that the file of them could not be read or holds no certificate, so OneUptime refuses the servers they signed, or that one of them expires soon or has expired.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The second command lists the certificates in the file `TRUSTED_CA_CERTIFICATES_FILE` names: each one's expiry, then its subject. Put your certificate authorities' certificates in that file as PEM, renewed ones included, and let everyone read it (`chmod 644`). Then restart OneUptime: `npm stop`, then `npm start`. `npm run doctor` checks the file too.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The last command lists the certificates in the bundle: each one's expiry, then its subject; with `ssl.trustedCaBundle.pem`, put them in `ca.pem` yourself; with a key other than `ca.crt`, name it in place of `ca\.crt`. Put your certificate authorities' certificates in the bundle as PEM, renewed ones included. Then run `helm upgrade`, and restart OneUptime's pods when the bundle is a ConfigMap or Secret of yours: they read it as they start.
:::

[Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

### Certifikater til brugerdefinerede domæner

OneUptime bestiller et certifikat fra Let's Encrypt til hvert brugerdefineret domæne, projekterne tilføjer, og fornyer det selv. Når et domænes bestillinger bliver ved med at fejle, nævner fundet det, opdelt efter, hvis side årsagen ligger på:

- En årsag, som kun domænets projekt kan rette, f.eks. dets DNS- eller CAA-post: intet skal ændres på denne server. Domænets **Status** på projektets side **Brugerdefinerede domæner** siger hvorfor, og OneUptime bliver ved med at prøve.
- En årsag på denne servers side, f.eks. port 80, som Let's Encrypt ikke kan nå, eller Let's Encrypt, der ikke kan nås herfra: hver bestilling logger Let's Encrypts årsag ved siden af domænet. Ret den, så fornyer OneUptime dem selv.

Et certifikat, som et projekt har uploadet, fornyes kun af projektet selv: det uploader det fornyede på sin side **Brugerdefinerede domæner**.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Læs også `npm run logs --services=worker`, når `worker`-containerne kører. Åbn port 80 på denne server mod internettet, og lad den nå Let's Encrypt.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Læs også `kubectl logs deploy/my-oneuptime-worker` med `worker.enabled`. Lad Let's Encrypt nå port 80 gennem din load balancer eller ingress, og lad pods'ene nå Let's Encrypt.
:::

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
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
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

En masteradministrator kan ændre alle indstillinger på denne server og administrere alle projekter og brugere, så en stjålet adgangskode ville være nok til at overtage den. Fundet nævner hver masteradministrator, der kan logge ind med en adgangskode alene. Hver af dem aktiverer selv tofaktorgodkendelse på sin egen profil i dashboardet, som [Slå tofaktorgodkendelse til](/docs/introduction/your-account#slå-tofaktorgodkendelse-til) viser. Masteradministratorer, hvis konti blev oprettet med single sign-on, er udeladt: deres identitetsudbyder beder om den anden faktor.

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
npm run logs --services=app | grep -i license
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
npm run logs --services=app | grep -i -E 'whatsapp|telegram'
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
sh Scripts/Install/WithConfig.sh docker compose exec -T app node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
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

Når serverens e-mail holder op med at virke, kan OneUptime ikke fortælle masteradministratorerne det via e-mail. Den fortæller dem det via push på hver enhed, de har logget ind i OneUptime-appen på, eller via SMS til det nummer, der er angivet på kortet **Besked om nedbrud** under **Indstillinger > Notifikationer > E-mails** i Admin-dashboardet. Fundet siger, at ingen af delene ville nå nogen: ingen masteradministrator har en enhed, som push når frem til, og der sendes ikke SMS til noget nummer. Log ind i OneUptime-appen som masteradministrator, eller angiv på det kort et nummer, der skal have SMS: den går gennem serverens egne SMS-indstillinger. Vælg derefter **Send test** der: den siger, hvad hver vej gjorde. Se [Få besked, når e-mail eller sonderne stopper](/docs/emails/email-providers#få-besked-når-e-mail-eller-sonderne-stopper).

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
npm run logs --services=app | grep "could not be started"
```

Læs også `npm run logs --services=worker`, når `worker`-containerne kører.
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
npm run logs --services=app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Seen from the host and the cluster

OneUptime checks itself from inside, so it cannot see a container of its own that keeps restarting, the server's disk filling up, or a pod that never starts. The scheduled doctor checks those from outside, and reports what it finds to OneUptime Health: under **Seen from the host** on Docker Compose, and **Seen from the cluster** on Kubernetes, each with the time of its last report. A finding to fix is told to the master admins once, as OneUptime's own findings are. A report holds each finding's words and fix, and never a log line or a setting.

- On Docker Compose, `npm start` schedules `npm run doctor -- --report` every 15 minutes, with a systemd timer, or a cron line where it cannot use systemd. `DOCTOR_SCHEDULE` in `config.env` says how often: `5m`, `10m`, `15m`, `30m` or `1h`, or `off`.
- On Kubernetes, the Helm chart's doctor CronJob runs `diagnose.sh` in OneUptime's namespace every 15 minutes. Its role reads OneUptime's pods, events, Jobs, Deployments, volume claims and autoscalers there, and neither a secret, a log nor a shell. `doctor.schedule.everyMinutes` in your Helm values says how often, and `doctor.schedule.enabled: false` turns it off.

### Seen from the host or the cluster

Each finding gives what the doctor found, and its fix. Run the doctor to see each in full:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Fix what it says. The next report leaves out what is fixed, and the finding goes.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Fix what it says. The CronJob's next report leaves out what is fixed, and the finding goes.
:::

### No report from the scheduled doctor

OneUptime Health says so when no report came for twice the schedule: what only the host or the cluster sees is not checked until one comes.

:::tabs
@tab Docker Compose
See whether the schedule runs, and why a run did not report:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Without systemd, `crontab -l` shows its line, or `/etc/cron.d/oneuptime-doctor` as root. `npm start` puts the schedule back. To stop it, set `DOCTOR_SCHEDULE=off` in `config.env` and run `npm start`.
@tab Kubernetes
See the CronJob's last runs, and read one's log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## Tjek, der ikke kunne køre

OneUptime siger, når den ikke kunne læse det, den tjekker, i stedet for at kalde det i orden: dens datalagres ure, om den afviser telemetri, eller om `ENCRYPTION_SECRET` er den nøgle, databasen blev krypteret med. Årsagen står i appens log på en linje, der nævner `AdminHealth`. Oftest svarede et datalager ikke: ret det fund først. Vælg derefter **Tjek igen**.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep AdminHealth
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
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#opdatér-hurtigstarten) |
| Datalagrenes versioner: ældre end dem, OneUptime kører på, ved deres supportophør eller nyere end dem, OneUptime er testet på | [Datalagrenes versioner](/docs/installation/upgrading#datalagrenes-versioner) |
