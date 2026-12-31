# OneUptime-tilstand

OneUptime sjekker seg selv hvert 5. minutt: databasene, bakgrunnsjobbene, sondene, adressen og innstillingene. Det som trenger oppmerksomhet, står øverst på siden **OneUptime-tilstand** i Admin Dashboard, det alvorligste først. På serveren skriver `npm run doctor` på Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` på den frittstående hurtigstarten, og `helm test` og `diagnose.sh` på Kubernetes, ut de samme funnene. Hvert funn lenker til avsnittet sitt på denne siden, eller til veiledningen som dekker det i sin helhet.

:::cards
- [Før du begynner](#før-du-begynner): Hvor funnene står, og kommandoene denne siden bruker.
- [Datalagre som ikke svarer](#datalagre-som-ikke-svarer): PostgreSQL, ClickHouse og Valkey.
- [Tilstanden til PostgreSQL](#tilstanden-til-postgresql): Tilkoblinger, OneUptimes pool, venting på låser, lange transaksjoner, oppblåste tabeller, alderen på transaksjons-ID-er, disken og replikeringssporene, lesereplikaen, en pooler og TLS-sertifikatet til PostgreSQL.
- [Tilstanden til Valkey](#tilstanden-til-valkey): Utkastingspolicyen, minnet, tilkoblingene og lagringen til disk.
- [Tilstanden til ClickHouse](#tilstanden-til-clickhouse): Avviste innsettinger, mutasjoner, deler, disken og skjemaet.
- [Telemetri og klokker](#telemetri-og-klokker): Avvist telemetri, og klokker som ikke stemmer overens.
- [Sonder](#sonder): Batching, ping, den syntetiske nettleseren og replikaer.
- [Adresse og sertifikater](#adresse-og-sertifikater): Besøkendes adresser, direkteoppdateringer, proxyen foran OneUptime, TLS og din egen sertifiseringsinstans.
- [Innstillinger, lisens og meldinger](#innstillinger-lisens-og-meldinger): Miljøvariabler, migreringer ved oppstart, tofaktorautentisering for hovedadministratorer, Enterprise-lisensen, meldingskanaler og egendefinerte kanaler, og Slack og Microsoft Teams.
- [Sett fra verten og klyngen](#sett-fra-verten-og-klyngen): Det den planlagte doctor-kjøringen fant på serveren eller i klyngen, og når rapportene stopper.
- [Sjekker som ikke kunne kjøre](#sjekker-som-ikke-kunne-kjøre): Når OneUptime ikke kunne lese det den sjekker.
- [Funn med egen veiledning](#funn-med-egen-veiledning): Migreringer og oppgraderinger, bakgrunnsjobber og planlagte jobber, prosesser og utgivelser, avviste innsettinger og oppbevaring i ClickHouse, hemmelighetene, heartbeatet, nettverket, tilbakekall fra Twilio og oppdateringer.
:::

## Før du begynner

Kommandoene for Docker Compose kjøres på serveren, i mappen OneUptime ble installert i. Kommandoene for Kubernetes bruker release-navnet `my-oneuptime`, som i [Kubernetes og Helm](/docs/installation/kubernetes): Sett inn ditt eget i stedet, og legg til `-n <namespace>` i hver av dem når OneUptime ikke kjører i det gjeldende navnerommet i kubectl. De når PostgreSQL, ClickHouse og Valkey som følger med OneUptime. Kjører du dine egne, kjører du de samme spørringene med din egen klient.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Frittstående hurtigstart
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Kjør dem ved siden av `compose.quickstart.yml`. Hurtigstartens doctor kjører på OneUptimes eget image, så den trenger verken depotet eller Node.js: se [Frittstående hurtigstart](/docs/installation/docker-compose#frittstående-hurtigstart-ingen-kloning-ingen-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` skriver ut det samme, og sjekker i tillegg podene, volumene og ingressen: Se [Feilsøking](/docs/installation/kubernetes#feilsøking).
:::

## Datalagre som ikke svarer

### PostgreSQL svarer ikke

PostgreSQL lagrer prosjekter, monitorer, hendelser, statussider og brukere. Så lenge den ikke svarer, kan OneUptime verken lese eller lagre noe. De vanlige årsakene, den mest sannsynlige først: Containeren eller poden stoppet eller starter stadig på nytt, disken er full, passordet OneUptime kobler til med, er ikke PostgreSQL sitt, den gikk tom for minne, eller alle tilkoblingene er tatt.

Hvis funnet sier at disken til PostgreSQL er full, se [PostgreSQL-disk](#postgresql-disk). Hvis det sier at OneUptimes pool er full mens PostgreSQL svarer, kjører PostgreSQL: Se [Tilkoblingspool for PostgreSQL](#tilkoblingspool-for-postgresql).

:::tabs
@tab Docker Compose
Se om den kjører, og les hvorfor den stoppet:

```bash
npm run ps
npm run logs -- postgres
df -h
```

En full disk: Frigjør plass på serveren, og kjør deretter `npm start`. `password authentication failed` i loggen: Sett `DATABASE_PASSWORD` i `config.env` tilbake til passordet PostgreSQL ble opprettet med, og kjør deretter `npm start`. Ellers kjører du `npm start` for å starte den igjen.
@tab Kubernetes
Se om den kjører, og les hvorfor den stoppet:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` i `kubectl describe`: Øk `postgresql.primary.resources.limits.memory` i Helm-verdiene dine. En full disk: Øk `postgresql.primary.persistence.size`. Kjør deretter `helm upgrade`. Med din egen PostgreSQL (`externalPostgres`) sjekker du at den kjører, og at denne klyngen når den.
:::

### ClickHouse svarer ikke

ClickHouse lagrer logger, målinger, traces og monitorresultater. Så lenge den ikke svarer, lagres ingen av dem. Monitorer av logger, målinger og traces venter på den. Alle andre monitorer, hendelser og vakttilkallinger går videre. OneUptime starter også uten den, og bruker den så snart den svarer. De vanlige årsakene: Containeren eller poden stoppet, disken er full, eller den gikk tom for minne.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

En full disk: Frigjør plass på serveren og slå på automatisk opprydding på siden **ClickHouse** i OneUptime-tilstand, og kjør deretter `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` i `kubectl describe`: Øk `clickhouse.resources.limits.memory`. En full disk: Øk `clickhouse.persistence.size`. Kjør deretter `helm upgrade`.
:::

### Valkey svarer ikke

Valkey holder OneUptimes cache, tellerne for hastighetsgrensene og låsene, og formidler sanntidsoppdateringene. Så lenge den ikke svarer, stopper sanntidsoppdateringene, og ingen kan logge inn, fordi forsøkene ikke kan telles. Monitorer, vakttilkallinger og de andre bakgrunnsjobbene går videre. OneUptime starter også uten den, og bruker den så snart den svarer. De vanlige årsakene: Containeren eller poden stoppet, den gikk tom for minne, eller passordet OneUptime kobler til med, er ikke Valkey sitt.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Den siste kommandoen svarer `PONG` når Valkey virker. Kjør `npm start` for å starte den igjen. Med din egen Valkey kontrollerer du at `VALKEY_HOST` i `config.env` peker på den, og at serveren kan nå den.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` i `kubectl describe pod`: Øk `valkey.master.resources.limits.memory`, og kjør deretter `helm upgrade`.
:::

## Tilstanden til PostgreSQL

### PostgreSQL-tilkoblinger

PostgreSQL er nær `max_connections`. Når alle tilkoblingene er tatt, avviser den nye, og forespørsler og bakgrunnsjobber feiler.

OneUptime-tilstand regner hver tilkobling opp mot det OneUptimes rolle kan åpne, og bedømmer dem etter én regel i funnene sine, på **Tilstand > Kapasitet** og i e-postene derfra, og i varslingene om brudd. Fra 80 % er det verdt en titt: Kapasitet sier at PostgreSQL er nær grensen sin, og sender e-post til hovedadministratorene. Fra 90 % er det noe som må rettes: E-posten fra Kapasitet merkes som kritisk, og en varsling om brudd sendes ut. Varslingen sier at det er over når antallet er under 80 % igjen.

:::tabs
@tab Docker Compose
Se hvem som holder tilkoblingene:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kjør PgBouncer: Start `pgbouncer`-profilen i `docker-compose.scale.yml`, med `DATABASE_HOST=pgbouncer` og `DATABASE_PORT=6432` i `config.env`. Eller øk `POSTGRES_MAX_CONNECTIONS` i `config.env`. Kjør deretter `npm start`.
@tab Kubernetes
Se hvem som holder tilkoblingene:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Sett `pgbouncer.enabled: true` i Helm-verdiene dine. Eller øk `max_connections` i PostgreSQL og senk `deployment.databaseMaxOpenConnections`, tilkoblingene hver pod åpner. Kjør deretter `helm upgrade`.
:::

### Tilkoblingspool for PostgreSQL

Hver OneUptime-prosess åpner høyst et bestemt antall tilkoblinger til PostgreSQL, poolen sin: 50 som standard. Poolen var full da sjekken begynte og da den sluttet, og spørringer ventet på en tilkobling. En spørring som venter for lenge, feiler. Trege eller blokkerte spørringer som holder på tilkoblingene sine, er den vanlige årsaken: **Venting på låser i PostgreSQL** og **Lange transaksjoner i PostgreSQL** nevner øktene som står i veien for dem, så ta deg av dem først. Når spørringene til en prosess venter til de feiler, sier funnet **PostgreSQL** for den prosessen at poolen er full mens PostgreSQL svarer, og denne løsningen gjelder også for det.

:::tabs
@tab Docker Compose
Se hvilke containere som holder tilkoblinger, i hvilken tilstand, og spørringene som har kjørt lengst:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Hvis OneUptime trenger flere tilkoblinger, setter du `DATABASE_MAX_OPEN_CONNECTIONS` i `config.env` høyere enn 50, standardverdien, og holder poolene til alle containerne innenfor `max_connections` i PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Kjør deretter `npm start`.
@tab Kubernetes
Se hvilke pods som holder tilkoblinger, i hvilken tilstand, og spørringene som har kjørt lengst:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Hvis OneUptime trenger flere tilkoblinger, øker du `deployment.databaseMaxOpenConnections` i Helm-verdiene dine, eller en komponents egen `databaseMaxOpenConnections`, og holder poolene til alle podene innenfor `max_connections` i PostgreSQL. Kjør deretter `helm upgrade`.
:::

### Venting på låser i PostgreSQL

Spørringer venter på låser som andre spørringer holder. Forespørsler og bakgrunnsjobber som trenger de samme radene, venter sammen med dem. Den vanlige årsaken er én lang transaksjon, eller en spørring som en stoppet prosess lot kjøre videre.

Siden **PostgreSQL** i OneUptime-tilstand lister dem opp under **Venting på låser**, i alle utgaver: hver spørring som venter, spørringen som holder låsen dens, og setningene som avslutter denne. Kjør dem med `psql`, som nedenfor: Den første avbryter spørringen, og den andre avslutter tilkoblingen dens, noe som også avslutter en transaksjon som er blitt stående åpen.

:::tabs
@tab Docker Compose
List opp hver spørring som venter, spørringen som blokkerer den, og hvor lenge den har ventet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avslutt den blokkerende spørringen med dens `blocking_pid`, først på den skånsomme måten:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
List opp hver spørring som venter, spørringen som blokkerer den, og hvor lenge den har ventet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avslutt den blokkerende spørringen med dens `blocking_pid`, først på den skånsomme måten:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Lange transaksjoner i PostgreSQL

En transaksjon har vært åpen i mer enn en time, så vacuum kan ikke fjerne radene den fortsatt kan se: Tabellene og indeksene deres vokser, og spørringer blir tregere. OneUptimes egne økter kan ikke holde en transaksjon åpen så lenge. En annen klient av databasen kan det: en `psql` som er blitt stående åpen etter `BEGIN`, en lang `pg_dump`, et rapporteringsverktøy, en forberedt transaksjon som ingen har committet, eller et replikeringsspor der standbyen eller forbrukeren har sakket akterut. Funnet nevner hvilken: økten, med prosess-ID-en; den forberedte transaksjonen, med gid-en; eller replikeringssporet. Etter 6 timer, eller når den holder vacuum tilbake med mer enn 100 millioner transaksjons-ID-er, er det noe som må rettes. La en sikkerhetskopiering eller en gjenoppretting bli ferdig med mindre den har satt seg fast, og avslutt aldri en økt som kjører en OneUptime-migrering: En migrering som avbrytes halvveis, begynner forfra ved neste oppstart.

:::tabs
@tab Docker Compose
List opp transaksjonene som har vært åpne lengst, og de forberedte transaksjonene:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avslutt økten funnet nevner, med prosess-ID-en dens, noe som ruller tilbake transaksjonen. Commit eller rull tilbake en forberedt transaksjon med gid-en dens, slik applikasjonen som forberedte den, ville gjort:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slett et replikeringsspor der standbyen eller forbrukeren er borte, slik [PostgreSQL-replikeringsspor](#postgresql-replikeringsspor) viser.
@tab Kubernetes
List opp transaksjonene som har vært åpne lengst, og de forberedte transaksjonene:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avslutt økten funnet nevner, med prosess-ID-en dens, noe som ruller tilbake transaksjonen. Commit eller rull tilbake en forberedt transaksjon med gid-en dens, slik applikasjonen som forberedte den, ville gjort:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slett et replikeringsspor der standbyen eller forbrukeren er borte, slik [PostgreSQL-replikeringsspor](#postgresql-replikeringsspor) viser.
:::

### Oppblåste tabeller i PostgreSQL

En tabell har mer enn en million døde rader, over en femtedel av de levende radene, og vacuum har ikke ryddet den på et døgn. Døde rader er det oppdateringer og slettinger etterlater seg til vacuum fjerner dem: Til da vokser tabellen og indeksene dens, og spørringene som leser den, blir tregere. Når noe holder vacuum tilbake, nevner funnet det: Avslutt det først, slik [Lange transaksjoner i PostgreSQL](#lange-transaksjoner-i-postgresql) viser, siden vacuum ikke kan fjerne en rad som fortsatt holdes.

:::tabs
@tab Docker Compose
Se tabellene med flest døde rader, når vacuum sist ble kjørt på hver av dem, og om autovacuum er på:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kjør vacuum på tabellen funnet nevner:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Hvis det skjer igjen, sjekker du at autovacuum er på, for PostgreSQL og for den tabellen.
@tab Kubernetes
Se tabellene med flest døde rader, når vacuum sist ble kjørt på hver av dem, og om autovacuum er på:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kjør vacuum på tabellen funnet nevner:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Hvis det skjer igjen, sjekker du at autovacuum er på, for PostgreSQL og for den tabellen.
:::

### Alderen på transaksjons-ID-er i PostgreSQL

PostgreSQL nummererer transaksjoner, og må fryse gamle rader før numrene tar slutt. Når autovacuum ikke holder tritt, vokser den eldste transaksjons-ID-en mot grensen, der PostgreSQL slutter å ta imot skrivinger for å beskytte dataene. De vanlige årsakene: Autovacuum er av eller for treg, eller en transaksjon som har stått åpen lenge, hindrer den i å fryse rader.

:::tabs
@tab Docker Compose
Se alderen til hver database, de eldste tabellene og transaksjoner som blir stående åpne:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avslutt en transaksjon som har vært åpen i timevis, med `pg_terminate_backend(<pid>)`, og frys de eldste tabellene:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Se alderen til hver database, de eldste tabellene og transaksjoner som blir stående åpne:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avslutt en transaksjon som har vært åpen i timevis, med `pg_terminate_backend(<pid>)`, og frys de eldste tabellene:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL-disk

Volumet til PostgreSQL fylles opp, eller PostgreSQL avviste en skriving fordi disken er full. Hver hendelse, hvert varsel, hver statusendring for en monitor og hver vakthendelse lagres i PostgreSQL. Når disken er full, avviser den all skriving, og den stopper når den ikke kan skrive WAL-en sin: OneUptime stopper med den. OneUptime regner alle databasene og WAL-en opp mot størrelsen på volumet: verdt en titt fra 80 % brukt, noe som må rettes fra 90 %. **Tilstand > Kapasitet** sender også e-post til hovedadministratorene. En avvist skriving meldes i 10 minutter etter den siste, på enhver installasjon. Når et replikeringsspor som ingenting bruker, holder WAL på volumet, nevner funnet det: Se [PostgreSQL-replikeringsspor](#postgresql-replikeringsspor).

:::tabs
@tab Docker Compose
Den medfølgende PostgreSQL-en har dataene sine i volumet `postgres`, på serverens egen disk, som funnet **ClickHouse-disk** allerede følger med på. Se hvor full disken er, og hva som tar plassen:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Frigjør plass på serverens disk, eller utvid den. Når PostgreSQL har en egen disk, setter du `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` til størrelsen på den (`500G`, `500Gi` eller byte) og kjører `npm start`, slik at OneUptime kan si hvor full den er. Sett den på nytt når du utvider disken.
@tab Kubernetes
Chartet forteller OneUptime størrelsen på volumet til PostgreSQL: `postgresql.primary.persistence.size` (25Gi som standard), eller `postgresOperator.cnpg.persistence.size` med CloudNativePG. For en egen PostgreSQL setter du `externalPostgres.volumeSize` til størrelsen på disken dens. Se hvor fullt volumet er, og om StorageClass-en kan utvide det:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Øk størrelsen i Helm-verdiene dine, og kjør `helm upgrade`: Volumet vokser på stedet når StorageClass-en tillater utvidelse av volumer. Utvid disken til din egen PostgreSQL der den kjører, og sett deretter `externalPostgres.volumeSize` til den nye størrelsen.

Lagring som `local-path`, som k3s bruker, `hostPath` eller NFS begrenser ikke et volum til størrelsen det har: `df` ovenfor viser da disken under det, med mer plass enn funnet regner med. Fortell OneUptime størrelsen på den disken med `extraEnv` i Helm-verdiene dine, kjør `helm upgrade`, og sett den på nytt når du utvider disken:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Når ClickHouse også har dataene sine på den disken, følger funnet **ClickHouse-disk** med på hele disken.
:::

### PostgreSQL-replikeringsspor

Et replikeringsspor beholder hvert WAL-segment som standbyen eller forbrukeren ennå ikke har mottatt. Når ingenting bruker sporet lenger, for eksempel en standby som ble fjernet, eller et verktøy for sikkerhetskopiering eller change data capture som stoppet, beholder det dem for godt, og disken til PostgreSQL fylles opp. Funnet nevner et spor som ingenting bruker, og som beholder mer enn 1 GB WAL, og kaller det noe som må rettes over 10 GB eller en femtedel av volumet. Slett det bare når ingenting trenger det lenger. Hvis en standby eller et verktøy fortsatt trenger det, får du standbyen eller verktøyet i gang igjen, slik at det tar igjen etterslepet.

:::tabs
@tab Docker Compose
List opp sporene, om noe bruker hvert av dem, og WAL-en hvert av dem beholder:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slett sporet funnet nevner:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
List opp sporene, om noe bruker hvert av dem, og WAL-en hvert av dem beholder:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Slett sporet funnet nevner:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Med din egen PostgreSQL kjører du de samme setningene med din egen klient.
:::

### PostgreSQL-lesereplika

OneUptime sender spørringer som bare leser, til en lesereplika, og replikaen svarer ikke, så de går til primæren i stedet. Ingenting går tapt, men primæren gjør alt arbeidet.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` og `DATABASE_READ_REPLICA_PORT` i `config.env` angir replikaen. Se hva de er satt til, og hvorfor appen ikke nådde den:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Start replikaen, eller rett adressen dens, og kjør deretter `npm start`. For å slutte å bruke den tømmer du `DATABASE_READ_REPLICA_HOST` og kjører `npm start`.
@tab Kubernetes
Med CloudNativePG peker chartet OneUptime mot den skrivebeskyttede Service-en når `postgresOperator.cnpg.instances` er mer enn 1. Med din egen PostgreSQL angir `externalPostgres.readReplica.host` og `externalPostgres.readReplica.port` replikaen. Se om replikaene kjører:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Start replikaen, eller rett adressen dens, og kjør deretter `helm upgrade`. For å slutte å bruke den setter du `postgresOperator.cnpg.readReplica.enabled: false`, eller tømmer `externalPostgres.readReplica.host`.
:::

### PostgreSQL-øktinnstillinger

Med `DATABASE_LOCK_TIMEOUT_MS` og `DATABASE_DISABLE_JIT` satt ber OneUptime PostgreSQL om `lock_timeout` og `jit=off` når den kobler til. En connection pooler foran PostgreSQL, for eksempel din egen PgBouncer, fjernet dem, så en spørring kan vente på en lås i det uendelige.

:::tabs
@tab Docker Compose
Koble til gjennom pooleren din med din egen klient, og kjør `SHOW lock_timeout; SHOW jit;` for å se hva en økt får. Sett dem på databasen, slik at hver økt har dem uansett hva pooleren fjerner:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Eller legg til `options` i `ignore_startup_parameters` i konfigurasjonen til PgBouncer-en din.
@tab Kubernetes
Chartets egen PgBouncer sender dem allerede videre (`pgbouncer.ignoreStartupParameters`), og PostgreSQL-en i chartet leveres med `lock_timeout`. Med din egen pooler eller PostgreSQL setter du dem på databasen:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

For en ekstern PostgreSQL kjører du de samme setningene med din egen klient.
:::

### TLS-sertifikat for PostgreSQL

OneUptime kobler til PostgreSQL over TLS uten å sjekke sertifikatet til PostgreSQL. Tilkoblingen er kryptert, men den som kan komme seg mellom dem, kan utgi seg for å være databasen og lese det OneUptime sender til den. Når OneUptime sjekker sertifikatet, kobler den bare til når CA-en du oppgir, eller en offentlig CA hvis du ikke oppgir noen, har signert det for verten den kobler til.

:::tabs
@tab Docker Compose
Se hva `config.env` ber om:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Sett `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, legg CA-en som signerte sertifikatet til PostgreSQL, i `DATABASE_SSL_CA` med mindre en offentlig CA gjorde det, og kjør `npm start`. Når sertifikatet ikke godkjennes, kobler ikke OneUptime til, og loggen til appen sier hvorfor:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Se hva appen får fra verdiene dine:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Sett `externalPostgres.ssl.verify: true`, med CA-en som signerte sertifikatet til PostgreSQL, i `externalPostgres.ssl.ca` med mindre en offentlig CA gjorde det, og kjør `helm upgrade`. Når sertifikatet ikke godkjennes, kobler ikke OneUptime til, og appen og migrerings-Jobben logger hvorfor:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Tilstanden til Valkey

### Valkey-utkastingspolicy

Valkey kaster ut nøkler for å få plass når `maxmemory-policy` ikke er `noeviction`. Låsene og tellerne til OneUptime ligger i Valkey, så den kan kaste ut en lås eller en teller i det stille.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptimes egen Valkey starter med `noeviction`. Med din egen setter du `maxmemory-policy noeviction` i konfigurasjonen dens.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Chartets Valkey starter med `noeviction`: Behold den hvis du setter `valkey.commonConfiguration`. Med din egen eller en administrert Valkey setter du `maxmemory-policy noeviction` der.
:::

### Valkey-minne

Valkey er nær `maxmemory`, eller har ingen. Når den er full, avviser den skriving: Ingen kan logge inn, og telemetri avvises.

OneUptime-tilstand bedømmer det etter én regel i funnene sine, på **Tilstand > Kapasitet** og i e-postene derfra, og i varslingene om brudd. Fra 70 % av `maxmemory` er det verdt en titt: Kapasitet sier at Valkey er nær grensen sin, og sender e-post til hovedadministratorene. Fra 85 % er det noe som må rettes: Der avviser OneUptime telemetri (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`; setter du den lavere, må det rettes allerede fra den grensen), e-posten fra Kapasitet merkes som kritisk, og en varsling om brudd sendes ut. Varslingen sier at det er over når Valkey er under 70 % igjen. En Valkey uten `maxmemory` er også verdt en titt: Den vokser til serveren den kjører på, går tom for minne, og blir da drept.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Øk `VALKEY_MAX_MEMORY` i `config.env` (`2gb` når den står tom), og kjør deretter `npm start`. OneUptime lagrer verken telemetri eller bakgrunnsjobber der, så finn ut hva som fyller den, for eksempel et annet program som bruker den samme Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Øk `valkey.master.resources.limits.memory` (`maxmemory` i Valkey er en andel av den), eller sett `valkey.maxmemory`. Kjør deretter `helm upgrade`.
:::

### Valkey-nøkkelutkastelser

Valkey har kastet ut nøkler for å få plass, og med dem hastighetsgrensetellere, låser eller hurtigbufrede data. Det skjer når utkastingspolicyen ikke er `noeviction` og minnet er fullt. Rett begge deler, som i [Valkey-utkastingspolicy](#valkey-utkastingspolicy) og [Valkey-minne](#valkey-minne).

Valkey teller nøklene den har kastet ut, fra den startet. OneUptime-tilstand forteller deg hvor mange den kastet ut de siste 30 minuttene, med antallet siden den startet: Den lagrer en avlesning av tellerne til Valkey i Valkey med noen minutters mellomrom, og sammenligner dem. En halv time etter den siste utkastelsen forsvinner funnet, og det samme gjør varslingen om brudd, uten at Valkey startes på nytt. Uten en tidligere avlesning regnes et antall på en Valkey som startet for mindre enn en time siden, som nylig; et antall på en Valkey som har kjørt lenger, nevnes ikke, siden OneUptime ikke kan vite når det skjedde.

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

### Valkey avviste tilkoblinger

Valkey avviste tilkoblinger fordi den nådde `maxclients`. Hver tilkobling fra appen og workere teller.

Som med utkastede nøkler forteller OneUptime-tilstand deg hvor mange den avviste de siste 30 minuttene, og funnet forsvinner en halv time etter den siste. Fra 100 i løpet av den tiden er det noe som må rettes.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Kjør færre `app`- og `worker`-containere, eller øk `maxclients` i konfigurasjonen til din egen Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Senk det høyeste antallet replikaer appen, workeren og telemetry writeren skalerer til, eller øk `maxclients` med `valkey.commonConfiguration`, og kjør deretter `helm upgrade`.
:::

### Valkey-persistens

Valkey kunne ikke skrive til disken sin. Til den kan det, kan den avvise all skriving med en `MISCONF`-feil. De vanlige årsakene: en full disk, et volum den ikke kan skrive til, eller en vert som ikke lar den forke.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Frigjør plass på serveren. Hvis loggen sier at forken feilet, setter du `vm.overcommit_memory = 1` på verten med `sysctl`. Kjør deretter `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Et fullt volum: Øk `valkey.master.persistence.size`, og kjør deretter `helm upgrade`.
:::

### Valkey startet på nytt

Valkey ble startet på nytt det siste døgnet: containeren eller poden ble startet på nytt, stoppet på grunn av minnet eller flyttet til en annen node, eller serveren ble startet på nytt. Som standard lagrer Valkey ingenting på disk, så den kommer tom tilbake. Ingen jobb i kø går tapt, for køene til OneUptime er i PostgreSQL. Cachene, tellerne for hastighetsgrenser og låsene som Valkey holdt, lager OneUptime på nytt underveis, så løsningen er å finne ut hvorfor den startet på nytt.

Valkey kan beholde det den holder over en omstart, men det har en pris: den skriver hver endring til disk, i en append-only-fil som synkroniseres hvert sekund, noe som tar diskplass og gir litt forsinkelse på en treg disk. På Kubernetes settes også minnegrensen lavere, for å gi plass til å skrive filen på nytt.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

For å beholde det Valkey holder over en omstart setter du `VALKEY_APPEND_ONLY=yes` i `config.env`, og kjører deretter `npm start`. Valkey starter på nytt én gang for å slå det på, og den omstarten beholder ikke det den holdt.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

For å beholde det Valkey holder over en omstart setter du `valkey.master.persistence.enabled: true`, på en rask disk, og kjører deretter `helm upgrade`. Kubernetes lar ikke en oppgradering legge til et volum i StatefulSetet til Valkey, så slett StatefulSetet før det, og la poden kjøre videre: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Tilstanden til ClickHouse

### ClickHouse-innsettingsmottrykk

ClickHouse avviser innsettinger, så OneUptime holder telemetri tilbake, og workerne venter. De vanlige årsakene: Disken er nesten full, sammenslåingene henger etter ([Aktive ClickHouse-deler](#aktive-clickhouse-deler)), eller for mange innsettinger kjører samtidig.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Frigjør diskplass, senk deretter `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` i `config.env` slik at færre innsettinger kjører samtidig, og kjør `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Øk `clickhouse.persistence.size` når disken er nesten full, og senk `app.telemetryFanInMaxConcurrentInserts` (og `worker.telemetryFanInMaxConcurrentInserts` med `worker.enabled`) slik at færre innsettinger kjører samtidig. Kjør deretter `helm upgrade`.
:::

På siden **ClickHouse** i OneUptime-tilstand viser **ClickHouse-kapasitet** diskene og hva hver tabell har, og **Mutasjoner og sammenslåinger** viser sammenslåingene som kjører, og innstillingene som setter grenser for innsettinger og sammenslåinger.

### ClickHouse-mutasjoner

ClickHouse klarte ikke å kjøre mutasjoner: `ALTER TABLE ... DELETE`- og `UPDATE`-setningene som oppbevaring og opprydding bruker. En mutasjon som feilet, prøves på nytt og holder igjen mutasjonene etter den på tabellen sin.

Siden **ClickHouse** i OneUptime-tilstand lister dem opp under **Mutasjoner og sammenslåinger**, i alle utgaver: hver mutasjon ClickHouse ikke har fullført, hvorfor hver av dem feilet, og setningen som avbryter den. Rett det som fikk den til å feile, ofte en full disk. For å avbryte en som ikke kan lykkes, kjører du setningen dens med `clickhouse-client`, som nedenfor.

:::tabs
@tab Docker Compose
List opp mutasjonene som feilet, og hvorfor hver av dem feilet:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Rett det `latest_fail_reason` nevner, ofte en full disk. For å stoppe en mutasjon som ikke kan lykkes, setter du setningen siden viser, mellom anførselstegnene:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
List opp mutasjonene som feilet, og hvorfor hver av dem feilet:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Rett det `latest_fail_reason` nevner, ofte en full disk. For å stoppe en mutasjon som ikke kan lykkes, setter du setningen siden viser, mellom anførselstegnene:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Aktive ClickHouse-deler

Hver innsetting skriver en del, og ClickHouse slår sammen deler i bakgrunnen. En partisjon med for mange aktive deler betyr at sammenslåingene henger etter; ved 300 avviser ClickHouse innsettinger i den. De vanlige årsakene: mange små innsettinger, eller en ClickHouse som mangler CPU eller diskhastighet til sammenslåingene sine.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samler allerede telemetriinnsettinger i batcher. Gjør batchene større og færre: Sett `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` i `config.env`, og kjør deretter `npm start`. Da kjører innsettingene én etter én, hver med det som har kommet inn i mellomtiden, og ny telemetri vises et sekund eller to senere. Gi serveren mer CPU hvis sammenslåingene fortsatt henger etter.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samler allerede telemetriinnsettinger i batcher. Gjør batchene større og færre når bare én pod tar imot telemetri: Sett `app.telemetryFanInMaxConcurrentInserts` til `1` (det samme under `worker` med `worker.enabled`). Da kjører innsettingene én etter én, hver med det som har kommet inn i mellomtiden, og ny telemetri vises et sekund eller to senere. Med flere av disse podene skal den stå på `4`: ClickHouse samler innsettingene deres selv, og et lavere tall kan gi flere deler. Gi ClickHouse mer CPU med `clickhouse.resources`. Kjør deretter `helm upgrade`.
:::

### ClickHouse-disk

Disken til ClickHouse fylles opp. Når den er full, slutter ClickHouse å lagre telemetri.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Gi serverens disk mer plass, eller la OneUptime beholde mindre: Slå på automatisk opprydding under **Kapasitetspolicy for ClickHouse** på siden **ClickHouse** i OneUptime-tilstand, og forkort oppbevaringen for prosjektene som sender mest.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Øk `clickhouse.persistence.size`, og kjør `helm upgrade`: Chartet utvider volumet på stedet når lagringsklassen tillater det. Eller slå på automatisk opprydding under **Kapasitetspolicy for ClickHouse** på siden **ClickHouse** i OneUptime-tilstand.
:::

En disk som etter prognosen snart blir full, har samme løsning: [Når den blir full](/docs/self-hosted/clickhouse-disk#når-den-blir-full) sier hvordan OneUptime lager prognosen.

### ClickHouse-skjema

Hver oppgradering synkroniserer tabellene i ClickHouse med modellene i utgivelsen. Synkroniseringen legger bare til: En kolonne der typen avviker fra modellen, forblir som den er, og en materialisert visning den ikke kan opprette, utelates, så telemetrien den visningen fyller, slutter å fylles. Siden **Migreringer** i OneUptime-tilstand viser hva den siste synkroniseringen ikke kunne gjøre. En datamigrering i utgivelsen kan fortsatt endre det. Når ingen gjenstår, oppretter du et issue på OneUptimes GitHub med det den siden viser: Å endre en kolonne, eller bygge en visning på nytt, er en jobb for en datamigrering.

:::tabs
@tab Docker Compose
OneUptime synkroniserer skjemaet når den starter. Les hva synkroniseringen logget, og typen til kolonnen i ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Chartets migrerings-Job synkroniserer skjemaet, én gang for hver `helm upgrade`. Les hva synkroniseringen logget, og typen til kolonnen i ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Med `migrate.enabled: false` synkroniserer app-podene det når de starter: Les `kubectl logs deploy/my-oneuptime-app --tail=2000` i stedet.
:::

### Oppføringer i revisjonsloggen som ikke er lagret

En worker lagrer hver oppføring i revisjonsloggen i ClickHouse, og prøver igjen i omtrent et døgn når ClickHouse avviser den. Funnet sier hvor mange oppføringer som minst fortsatt ikke er lagret: Køen til revisjonsloggen beholder jobbene som inneholder dem, de siste 10 000 jobbene, til en hovedadministrator prøver dem på nytt eller forkaster dem, og oppføringene lagres ingen andre steder. Finn først ut hvorfor ClickHouse avviser innsettinger, for eksempel en disk uten ledig plass: Se [Når ClickHouse avviser telemetri](/docs/self-hosted/clickhouse-disk#når-clickhouse-avviser-telemetri). Når den godtar dem, velger du **Prøv på nytt** under dette funnet på den første siden i **OneUptime-tilstand** i Admin Dashboard. **Forkast** fjerner dem for godt. Se [Når oppføringer i revisjonsloggen ikke kunne lagres](/docs/self-hosted/architecture#når-oppføringer-i-revisjonsloggen-ikke-kunne-lagres).

:::tabs
@tab Docker Compose
`npm run doctor` sier hvor mange oppføringer som ikke er lagret, til de er lagret eller forkastet:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` sier hvor mange oppføringer som ikke er lagret, til de er lagret eller forkastet:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetri og klokker

### Telemetri avvist

OneUptime avviser telemetri den ikke holder tritt med, og ber avsenderne prøve igjen senere. Den avviser telemetrien til alle prosjekter så lenge Valkey bruker mer enn `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` av minnet sitt. Bufferen der telemetri venter på ClickHouse, har sine egne grenser: Se [Telemetribufferen nesten full](#telemetribufferen-nesten-full). Monitorene fortsetter å sjekke uansett.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

For alle prosjekter: Gi Valkey mer minne med `VALKEY_MAX_MEMORY` i `config.env`. OneUptime lagrer verken telemetri eller bakgrunnsjobber der, så finn ut hva som fyller den, for eksempel et annet program som bruker den samme Valkey. For ett prosjekt: Sett budsjettene på siden **Inntaksbudsjetter** for prosjektet. Kjør deretter `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

For alle prosjekter: Øk `valkey.master.resources.limits.memory`. OneUptime lagrer verken telemetri eller bakgrunnsjobber der, så finn ut hva som fyller den, for eksempel et annet program som bruker den samme Valkey. For ett prosjekt: Sett budsjettene på siden **Inntaksbudsjetter** for prosjektet. Kjør deretter `helm upgrade`.
:::

### Telemetribufferen nesten full

Hver OneUptime-prosess som tar imot telemetri, holder den i en buffer på sin egen disk til ClickHouse lagrer den. Når ClickHouse lagrer telemetri saktere enn den kommer inn, fylles bufferen: Fra 85 % avviser prosessen telemetrien til alle prosjekter til bufferen igjen er under 68 %, og fra halvfull avviser den telemetrien fra et prosjekt som utgjør halve bufferen eller mer. Avsenderne blir bedt om å prøve igjen senere. Monitorene fortsetter å sjekke uansett.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Rett først det som gjør ClickHouse treg: [ClickHouse-innsettingsmottrykk](#clickhouse-innsettingsmottrykk) og [ClickHouse-disk](#clickhouse-disk) forklarer hvordan. For et prosjekt som utgjør det meste av bufferen: Sett budsjettene på siden **Inntaksbudsjetter** for prosjektet. For å la bufferen romme mer mens ClickHouse tar igjen, øk `TELEMETRY_FANIN_MAX_PENDING_BYTES` i `config.env`: Bufferen kan vokse til fire ganger verdien på disken. Kjør deretter `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Rett først det som gjør ClickHouse treg: [ClickHouse-innsettingsmottrykk](#clickhouse-innsettingsmottrykk) og [ClickHouse-disk](#clickhouse-disk) forklarer hvordan. For et prosjekt som utgjør det meste av bufferen: Sett budsjettene på siden **Inntaksbudsjetter** for prosjektet. Hver app-pod har sin egen buffer: For å la den romme mer mens ClickHouse tar igjen, øk `app.telemetryFanInMaxPendingBytes`; bufferen kan vokse til fire ganger verdien på podens disk. Kjør deretter `helm upgrade`.
:::

### Klokkene er uenige

Klokken til OneUptimes app og klokken til et datalager går ulikt. OneUptime sammenligner tidspunktene begge skriver, så monitorer og sonder kan se forsinket eller offline ut, og diagrammer kan gå glipp av data. Slå på tidssynkronisering, med chrony eller systemd-timesyncd, overalt der en klokke går feil.

:::tabs
@tab Docker Compose
Containere bruker klokken til verten. Sjekk den på serveren, og på verten til datalageret hvis det kjører et annet sted:

```bash
timedatectl status
```

`System clock synchronized: no`: Slå på tidssynkronisering, for eksempel med `sudo timedatectl set-ntp true`.
@tab Kubernetes
Pods bruker klokken til noden sin. Sammenlign klokken til appen og til hvert datalager med din:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Slå på tidssynkronisering på hver node der klokken går feil, og på verten til datalageret hvis det kjører utenfor klyngen.
:::

## Sonder

### Sonde-batching

En sonde kjører mange overvåkingsworkere som hver henter få monitorer om gangen, så den ber PostgreSQL om arbeid langt oftere enn den trenger. Færre workere som hver henter flere monitorer, sjekker like mange med færre spørringer.

:::tabs
@tab Docker Compose
`config.env` stiller inn de to sondene OneUptime kjører: Øk `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (for eksempel til `50`) og senk `GLOBAL_PROBE_1_MONITORING_WORKERS`, og gjør det samme for `GLOBAL_PROBE_2_`. Kjør deretter `npm start`. En sonde du kjører selv, bruker `PROBE_MONITOR_FETCH_LIMIT` og `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Øk `probes.<name>.monitorFetchLimit` (for eksempel til `50`) og senk `probes.<name>.monitoringWorkers` i Helm-verdiene dine, og kjør deretter `helm upgrade`. En sonde du kjører selv, bruker `PROBE_MONITOR_FETCH_LIMIT` og `PROBE_MONITORING_WORKERS`.
:::

### Sonde-ICMP-ping

Sonden kan ikke sende native ICMP-ping, så ping-monitorer faller tilbake eller feiler. En sonde trenger capabilityen `NET_RAW`, eller en `net.ipv4.ping_group_range` som omfatter brukeren dens.

Se [Hva en sonde trenger for å pinge](/docs/probe/custom-probe#hva-en-sonde-trenger-for-å-pinge).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptimes sonder `probe-1` og `probe-2` får `NET_RAW`. Nevner funnet `no-new-privileges`, er Compose-filene dine eldre enn sondens image: Kjør `npm run update`, som bringer begge til samme utgivelse. For en sonde du kjører selv, legger du til `--cap-add NET_RAW` i `docker run`-kommandoen dens, eller `cap_add: [NET_RAW]` i Compose-tjenesten dens.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Chartet setter sysctl-en `net.ipv4.ping_group_range` til `0 2147483647` for podene til sondene sine, slik at de pinger uten kapabiliteten `NET_RAW`. Hvis en sonde fortsatt ikke kan pinge, legger du til denne sysctl-en i `probes.<name>.podSecurityContext.sysctls` i Helm-verdiene dine: En liste du setter der, erstatter chartets.
:::

### Syntetisk nettleser på sonde

Sonden kan ikke kjøre syntetiske nettlesersjekker, fordi ingen `browser-runner` svarer den. Nettleserne kjører i en annen container ved siden av sonden. Funnet sier hva sonden så, og en syntetisk monitor som ingen annen sonde sjekker, blir ikke sjekket før den svarer.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` starter `browser-runner` ved siden av `probe-1`: Kjør den når listen ikke har noen. Når loggen sier at port 4100 er i bruk, setter du `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` i `config.env` til en ledig port, og kjører deretter `npm start`. En sonde du kjører selv, eller `probe-2`, trenger sin egen: se [Kjør syntetiske monitorer](/docs/probe/custom-probe#kjør-syntetiske-monitorer).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Chartet kjører `browser-runner` i poden til hver sonde. Når poden ikke har den containeren, er `probes.<name>.browserRunner.enabled` `false` i Helm-verdiene dine: Sett den til `true`, og kjør deretter `helm upgrade`. En sonde du kjører selv, trenger sin egen: se [Kjør syntetiske monitorer](/docs/probe/custom-probe#kjør-syntetiske-monitorer).
:::

En sonde som er eldre enn 18.8, kjører nettleserne selv. Oppdater den, eller gi den Chromium og minst 512 MiB `/dev/shm`.

### Sondereplika-tilstand

Noen av kopiene av en sonde har problemer, så monitorene deres sjekkes sent eller ikke i det hele tatt. Hver type problem er et eget funn: Det nevner kopiene etter vertsnavn, og den ene innstillingen for den typen. Under **Sondereplikaer** på siden **Globale sonder** i OneUptime-tilstand er hver kopi av hver tilkoblet sonde oppført med vertsnavn, versjon, når den sist rapporterte, og hva som er galt med den.

- **Forkastede resultater**: Sonden kunne ikke levere sjekkresultater til OneUptime. OneUptime startet på nytt eller var utenfor rekkevidde, eller svarte at den var opptatt mens køen var full, og loggen til sonden sier hva av dette det var. Ingen innstilling på sonden får dem tilbake: Rett det, og start deretter sonden på nytt, for tellingen går fra da den startet.
- **Syntetiske sjekker venter**: Den har flere syntetiske sjekker enn den kjører samtidig. La den kjøre flere, og gi den minnet de trenger: opptil 1.5 GiB hver.
- **Enhetspollinger venter**: Den poller så mange nettverksenheter samtidig som den får lov til. La den polle flere, og gi den CPU-en som trengs.
- **For lite CPU**: Den stopper opp, så sjekkene kan få tidsavbrudd, og monitorene deres kan se ut som de er nede. Gi den mer CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Sett disse i `config.env` for `probe-1`, eller de samme med `GLOBAL_PROBE_2_` for `probe-2`, og kjør deretter `npm start`:

- Syntetiske sjekker venter: Øk `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Når den er satt, gir `npm start` sonden ingen minnegrense, så serveren må ha minnet.
- Enhetspollinger venter: Øk `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- For lite CPU: Sondene har ingen CPU-innstilling. Gi serveren mer CPU, eller senk `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Sett disse i Helm-verdiene dine, og kjør deretter `helm upgrade`:

- Syntetiske sjekker venter: Øk `probes.<name>.syntheticMonitorMaxConcurrency`, og `probes.<name>.browserRunner.resources.limits.memory` tilsvarende, omtrent 1.5 GiB for hver. Sonden kjører så mange samtidig som får plass innenfor minnegrensen, opptil 4: Så lenge grensen holder den nede på færre, øker du grensen.
- Enhetspollinger venter: Øk `probes.<name>.networkDevicePollConcurrency`.
- For lite CPU: Øk `probes.<name>.resources.requests.cpu`, og CPU-grensen dens sammen med den hvis den har en.
:::

En sonde du kjører selv, bruker `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` og `PROBE_MONITORING_WORKERS`.

### Sondens klokke

Klokken til en global sonde avvek mer enn 30 sekunder fra klokken til OneUptime da sonden meldte seg, med det avviket funnet nevner. Engangskoder den lager for monitorer som logger inn med dem, kan feile, og tidspunktene den setter på sjekkene sine, er like mye feil. Over fem minutter er det et funn som må rettes. Slå på tidssynkronisering, med chrony eller systemd-timesyncd, der sonden kjører.

:::tabs
@tab Docker Compose
OneUptimes sonder `probe-1` og `probe-2` bruker serverens klokke. Sjekk den:

```bash
timedatectl status
```

Står det `System clock synchronized: no`, slår du på tidssynkronisering, for eksempel med `sudo timedatectl set-ntp true`.
@tab Kubernetes
Podene til en sonde bruker klokken til noden sin. Sammenlign sondens klokke med appens:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Slå på tidssynkronisering på noden der klokken går feil.
:::

### Sondens internettilgang

En global sonde nådde internett og mistet så tilgangen. Når den starter, og hvert tiende minutt, spør den velkjente nettsteder over HTTPS, gjennom sine egne proxyinnstillinger, og siden tidspunktet funnet nevner, har den ikke nådd noen av dem. Til den når dem igjen, holder den tilbake resultatene av de mislykkede sjekkene sine av offentlige adresser, så monitorene beholder statusen sin i stedet for at hver av dem åpner en hendelse, og den rapporterer fortsatt sjekkene sine av private adresser. En kjøring av **Test monitor** holdes aldri tilbake. Gjenopprett sondens vei ut til internett: brannmurreglene, proxyen (`HTTP_PROXY`, `HTTPS_PROXY`), DNS-resolveren og NAT-gatewayen. En sonde som ikke har nådd nettstedene siden den startet, regnes som luftisolert og rapporterer de mislykkede sjekkene sine som før. En sonde du kjører selv, rapporterer alle med `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Vil du at hver mislykket sjekk av en offentlig adresse skal rapporteres i stedet for å holdes tilbake mens en global sonde er offline, setter du `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` i `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` for `probe-2`) og kjører `npm start` på Docker Compose, eller setter `probes.<name>.holdResultsWhenOffline: false` i Helm-verdiene dine og kjører `helm upgrade` på Kubernetes. I et nettverk som med vilje holdes unna internett, slår du av selve sjekken på de samme stedene, med `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` eller `probes.<name>.internetAccessCheckEnabled: false`: Da spør sonden ingen av disse nettstedene, og dette funnet vises ikke for den.

Loggen til sonden sier når den mistet tilgangen, hvorfor, og når den nådde internett igjen:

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

### Samsvar mellom sonder

En global sonde feilet de fleste av sjekkene sine av monitorer som andre sonder så oppe de siste 10 minuttene, så det er mer sannsynlig at feilen ligger i veien fra denne sonden til de monitorene enn i monitorene. Bare monitorer som to eller flere sonder sjekker, telles med. Sammenlign hva denne sonden kan nå, med hva de andre sondene kan nå: brannmurreglene, proxyen, DNS-resolveren og rutene dens til adressene til disse monitorene. Loggen dens sier hvorfor hver sjekk feilet:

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

### En global sonde sluttet å rapportere

En global sonde har ikke rapportert siden tidspunktet funnet nevner, mens en annen global sonde fortsatt rapporterer. Monitorene dens sjekkes bare av de andre sondene sine, og en monitor som ingen annen sonde sjekker, sjekkes ikke i det hele tatt: Funnet sier hvor mange av hver. De vanlige årsakene: Containeren eller poden dens har stoppet eller starter stadig på nytt, den når ikke adressen til OneUptime, eller serveren kjenner ikke lenger nøkkelen dens. Hvis du ikke lenger kjører den, flytter du monitorene dens til en annen global sonde med **Flytt monitorer** under **Innstillinger > Globale sonder**, og sletter den deretter der.

:::tabs
@tab Docker Compose
Se om den kjører, og les hvorfor den stoppet:

```bash
npm run ps
npm run logs -- probe-1
```

Kjør deretter `npm start` for å starte den igjen. For den andre sonden bruker du `probe-2`.
@tab Kubernetes
Se om den kjører, og les hvorfor den stoppet:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Start den deretter igjen med `kubectl rollout restart deploy/my-oneuptime-probe-one`. Hver sonde under `probes` i Helm-verdiene kjører som `my-oneuptime-probe-<key>`.
:::

## Adresse og sertifikater

**Nettverk og domener**, under **OneUptime-tilstand** i Admin Dashboard, viser på én side det denne delen sjekker, med rettelsen for hver ting som feiler: adressen din åpnet slik besøkende åpner den (navnet, vertsnavnet og HTTPS den når OneUptime med, WebSockets, forespørsler på 50 MB, OTLP over gRPC, HSTS og sertifikatet folk får), hvordan OneUptime skiller besøkendes adresser fra hverandre, hvor mange egendefinerte domener prosjektene har, hvor mange av sertifikatene deres som ikke blir fornyet eller utløper, og hvorfor, og hver tjeneste utenfor serveren som innstillingene bruker, nådd direkte eller gjennom den utgående proxyen din. Den spør bare vertene innstillingene dine nevner. Den teller de egendefinerte domenene uten å nevne noen av dem: hvert domene hører til prosjektet sitt, der **Oppsettets helse** sier hva som er galt. Når du åpner siden, viser den hva sjekkene fant sist, og kjører dem når ingen har kjørt det siste døgnet; **Kjør på nytt** kjører dem nå. **Kopier for brukerstøtte** kopierer alt sammen, og støttepakken har det samme i `networkAndDomains`.

### Delt besøksadresse

Flere personer logget på fra den samme private nettverksadressen. OneUptime teller besøkende etter adresse, så den teller dem som én: Én persons mislykkede pålogginger kan låse de andre ute. Som regel er det noe foran OneUptime som sender hver besøkende videre til den fra sin egen adresse. Ingenting trenger å endres hvis disse personene deler én datamaskin eller ett VPN.

En egen proxy kan sende adressen til hver besøkende videre, men OneUptime kan bare stole på den så lenge proxyen er den eneste veien inn: Den som når OneUptime utenom proxyen, bestemmer selv hvilken adresse OneUptime ser. Gjør derfor proxyen til den eneste veien inn først, og tell den deretter med.

:::tabs
@tab Docker Compose
Uten en egen proxy er det Docker: Den sender alle som kommer over IPv6, videre til OneUptime fra én adresse. Slå på IPv6 for OneUptimes nettverk, slik [Besøkendes adresser](/docs/installation/docker-compose#besøkendes-adresser) viser.

Bak en egen proxy på denne serveren publiserer du OneUptimes porter bare på loopback-adressen, slik at besøkende bare når OneUptime gjennom proxyen. Tell deretter proxyen med:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` teller proxyen din og OneUptimes ingress: Legg til én for hver ekstra proxy som legger til i `X-Forwarded-For`, for eksempel et CDN. Kjør deretter `npm start`. Står proxyen på en annen maskin, lar du bare proxyen nå port 80 og 443, med brannmuren din. [Bruk din egen reverse proxy](/docs/installation/docker-compose#bruk-din-egen-reverse-proxy) har hvert steg. En lastbalanserer som selv avslutter hver tilkobling, for eksempel DigitalOceans eller Hetzners, legger ikke til noen `X-Forwarded-For`: La den sende PROXY-protokollen, og sett `INGRESS_PROXY_PROTOCOL=true` med adressene dens i `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, slik [Bak en lastbalanserer som sender PROXY-protokollen](/docs/installation/docker-compose#bak-en-lastbalanserer-som-sender-proxy-protokollen) viser.
@tab Kubernetes
Er chartets gateway-Service en `LoadBalancer` eller `NodePort`, beholder du adressen til hver besøkende på veien til gatewayen. Sett dette i Helm-verdiene dine, og kjør deretter `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Bak din egen ingress-kontroller (`ingress.enabled`) setter du i stedet `externalTrafficPolicy: Local` på kontrollerens egen Service. Chartet gjør gatewayens Service intern, slik at kontrolleren er den eneste veien inn, og setter `trustedProxyHops` for kontrollerens klasse.

En lastbalanserer som selv avslutter tilkoblingen, for eksempel en AWS Classic Load Balancer, viser sin egen adresse uansett policy: La den sende PROXY-protokollen, og sett `nginx.proxyProtocol.enabled: true` med adressene dens i `nginx.proxyProtocol.trustedAddresses`, slik [Bak en lastbalanserer som sender PROXY-protokollen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) i chartets veiledning viser; eller plasser en ingress-kontroller som leser PROXY-protokollen, foran OneUptime, og slipp folk inn gjennom chartets Ingress. Ikke øk `trustedProxyHops` for å veie opp for en delt adresse: Utover proxyene en besøkende faktisk går gjennom, leser den en oppføring som den besøkende selv har skrevet.
:::

### Direkteoppdateringer

Sidene oppdateres av seg selv gjennom en tilkobling til `/realtime/socket`. En proxy foran OneUptime som ikke sender headerne `Upgrade` og `Connection` videre, stopper WebSockets; en som lukker tilkoblinger som holdes åpne, bryter dem; en som fordeler en sides long-polling-forespørsler på flere App-servere, ødelegger reserveløsningen. Når ingen av et helt døgns tilkoblinger hadde en WebSocket, sier OneUptime at en proxy foran den blokkerer WebSockets, med rettelsen for proxyen som [adressesjekken](#proxyen-foran-oneuptime) sist nevnte; én WebSocket-tilkobling fjerner funnet.

:::tabs
@tab Docker Compose
Proxyen din må sende headerne `Upgrade` og `Connection` videre for `/realtime/socket`, og holde tilkoblinger åpne i mer enn ett minutt. [Konfigurer proxyen](/docs/installation/docker-compose#konfigurer-proxyen) har innstillingene for Caddy, NGINX og Traefik.
@tab Kubernetes
OneUptimes gateway sender WebSockets videre. Bak din egen ingress-kontroller øker du lese- og sendetidsavbruddene dens til over ett minutt, og lar den sende WebSockets videre: Se [Sanntidsoppdateringer når ikke nettleseren](/docs/installation/kubernetes#sanntidsoppdateringer-når-ikke-nettleseren).
:::

### Proxyen foran OneUptime

`npm run doctor` og `diagnose.sh` lar OneUptime åpne adressen folk åpner, gjennom det som står foran den, slik nettlesere og eksportører gjør. Hver ting som ikke kommer gjennom, blir et funn, med linjen som skal endres i proxyen som svarte:

- **Vertsnavnet.** OneUptime skiller sin egen adresse, statussider og egendefinerte domener fra hverandre etter headeren `Host`, så proxyen må sende videre den nettleseren sendte. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** En proxy som avslutter TLS, må sende `X-Forwarded-Proto: https`, ellers skriver OneUptime `http://`-lenker og beholder ikke påloggingsinformasjonskapsler på HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Direkteoppdateringer åpner en WebSocket på `/realtime/`. Uten den faller sidene tilbake til long-polling, som er tregere og krever at hver sides forespørsler når den samme App-serveren. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` og `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Forespørsler på 50 MB.** OneUptime tar imot forespørsler på opptil 50 MB: vedlegg, sondenes skjermbilder, telemetripakker. Nginx avviser mer enn 1 MB med mindre den får beskjed om noe annet: `client_max_body_size 50M;`. ingress-nginx: annotasjonen `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Ingenting å endre med mindre eksportører sender OTLP over gRPC til denne adressen. Da må proxyen snakke HTTP/2 og være satt opp slik [Gjennom din egen proxy](/docs/installation/docker-compose#gjennom-din-egen-proxy) beskriver.

OneUptime kjenner igjen proxyen på svarene den gir: headerne `Server` og `Via`, og feilsidene. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare og lastbalansererne til AWS og Google Cloud får hver sin egen linje; alle andre får linjene til de vanlige. Sjekken sender omtrent 55 MB gjennom proxyen, og OneUptime beholder ingenting av det. En `HOST` som er serverens egen, for eksempel `localhost`, sjekkes ikke.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Endre linjen et funn nevner, i proxyen din, last inn proxyen på nytt, og kjør deretter `npm run doctor` igjen. [Konfigurer proxyen](/docs/installation/docker-compose#konfigurer-proxyen) har konfigurasjoner for Caddy og Nginx som slipper alt gjennom. Uten en egen proxy svarer OneUptimes ingress, og den slipper alt gjennom.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` kjører sjekken fra en app-pod, gjennom det som står foran releasen: [Sjekk installasjonen din](/docs/installation/kubernetes#sjekk-installasjonen-din) sier hvordan du får tak i det. Chartets gateway slipper alt gjennom, og det samme gjør en ingress-kontroller av klassen `nginx` (`ingress.enabled`), med annotasjonene chartet setter på sin Ingress. For en annen klasse legger du til det kontrolleren trenger, i `ingress.annotations` i Helm-verdiene dine, og kjører deretter `helm upgrade` og `diagnose.sh` igjen. En lastbalanserer eller et CDN foran klyngen settes opp i sin egen konsoll.
:::

### TLS-sertifikat

Sertifikatet for et av OneUptimes domener har utløpt, så nettlesere avviser det. OneUptime fornyer selv sertifikatene den har fått fra Let's Encrypt; når fornyelsen feiler, er de vanlige årsakene en DNS-post som ikke lenger peker på serveren, eller port 80 og 443 som Let's Encrypt ikke når.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Pek DNS-posten til domenet mot serveren, åpne port 80 og 443 mot internett, og kjør deretter `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Pek DNS-posten til domenet mot lastbalansereren til klyngen, og la Let's Encrypt nå port 80 og 443. Med cert-manager sier `kubectl describe certificate` hvorfor sertifikatet ikke ble fornyet.
:::

### Sertifikater for egendefinerte domener

OneUptime kan ikke fornye sertifikatene for de egendefinerte domenene til noen prosjekter, og årsaken ligger på denne serveren: port 80 er stengt mot internett, serveren når ikke Let's Encrypt, eller Let's Encrypt-kontoen dens har nådd en grense. Funnet vises når fornyelsene har feilet i et døgn og et sertifikat har under tre uker igjen, så det er tid før nettlesere avviser domenet. Et domene som feiler av en årsak det selv har, for eksempel DNS-posten, telles ikke med: prosjekteierne får en e-post i stedet.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Åpne port 80 mot internett, i brannmuren til serveren og hos skyleverandøren din, og la den nå OneUptime: en proxy foran må slippe `/.well-known/acme-challenge/` gjennom. La serveren nå `acme-v02.api.letsencrypt.org` over HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

La Let's Encrypt nå port 80 på lastbalansereren til klyngen, og la en proxy foran OneUptime slippe `/.well-known/acme-challenge/` gjennom. La podene til OneUptime nå `acme-v02.api.letsencrypt.org` over HTTPS.
:::

Det er ingenting å starte på nytt: OneUptime prøver selv igjen, senest seks timer etter forrige forsøk. **Nettverk og domener** teller de egendefinerte domenene som fortsatt ikke fornyes, etter årsak.

### TLS-sertifikatverifisering

`NODE_TLS_REJECT_UNAUTHORIZED=0` slår av sertifikatkontrollene for hver HTTPS-tilkobling OneUptime åpner, så hvem som helst på nettverket kan lese og endre det den sender. Stol heller på sertifiseringsinstansen nettverket ditt bruker, med én innstilling: [Stol på din egen sertifiseringsinstans](/docs/self-hosted/private-network-access#stol-på-din-egen-sertifiseringsinstans) har hvert steg.

:::tabs
@tab Docker Compose
Fjern `NODE_TLS_REJECT_UNAUTHORIZED` fra den `docker-compose.override.yml` som setter den: `config.env` sender verken den eller `NODE_EXTRA_CA_CERTS` videre til noen container. Legg sertifikatet til sertifiseringsinstansen din i en PEM-fil på serveren, og angi filen med `TRUSTED_CA_CERTIFICATES_FILE` i `config.env`. Kjør deretter `npm start`.
@tab Kubernetes
Sett `ssl.skipVerification` til `false`, og fjern `NODE_TLS_REJECT_UNAUTHORIZED` fra eventuelle `extraEnv`. Oppgi sertifikatet til sertifiseringsinstansen din i `ssl.trustedCaBundle`, som monterer det i hver pod som kjører OneUptimes kode. Kjør deretter `helm upgrade`.
:::

### Din egen sertifiseringsinstans

OneUptime stoler på dine egne sertifiseringsinstanser som den får oppgitt, i tillegg til de offentlige: for et SMTP-relé, en SSO-leverandør, en webhook, et overvåket nettsted eller en proxy som inspiserer TLS. Funnet sier at filen med dem ikke kunne leses eller ikke inneholder noe sertifikat, så OneUptime avviser serverne de har signert, eller at en av dem snart utløper eller har utløpt.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Den andre kommandoen lister opp sertifikatene i filen som `TRUSTED_CA_CERTIFICATES_FILE` nevner: utløpsdatoen til hvert av dem, og deretter subjektet. Legg sertifikatene til sertifiseringsinstansene dine i den filen som PEM, også fornyede, og la alle lese den (`chmod 644`). Start deretter OneUptime på nytt: `npm stop`, og så `npm start`. `npm run doctor` sjekker også filen.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Den siste kommandoen lister opp sertifikatene i bunten: utløpsdatoen til hvert av dem, og deretter subjektet; med `ssl.trustedCaBundle.pem` legger du dem selv i `ca.pem`; med en annen nøkkel enn `ca.crt` oppgir du den i stedet for `ca\.crt`. Legg sertifikatene til sertifiseringsinstansene dine i bunten som PEM, også fornyede. Kjør deretter `helm upgrade`, og start OneUptimes poder på nytt når bunten er din egen ConfigMap eller Secret: De leser den når de starter.
:::

[Stol på din egen sertifiseringsinstans](/docs/self-hosted/private-network-access#stol-på-din-egen-sertifiseringsinstans) har hvert steg.

## Innstillinger, lisens og meldinger

### Miljøkonfigurasjon

En innstilling OneUptime leste ved oppstart, har en verdi den ikke kan bruke, så den falt tilbake til standardverdien. Funnet nevner hver innstilling.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Rett verdien i `config.env`: et tall der det forventes et tall, `true` eller `false` for en bryter. Kjør deretter `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Rett verdien i Helm-verdiene dine, og kjør deretter `helm upgrade`.
:::

### Oppstartsmigrering

Hver gang OneUptime starter, og i hver migrate-Job på Kubernetes, tar oppstartsmigreringene i bruk det miljøet angir, for eksempel LLM-leverandøren i `GLOBAL_LLM_PROVIDER_*`. En som feiler, hoppes over slik at OneUptime likevel starter, og det den skulle ta i bruk, ble ikke tatt i bruk. Feilen dens, på siden **Migreringer** i OneUptime-tilstand og i loggen, nevner hva som må rettes, som oftest en innstilling. Funnet forsvinner så snart migreringen kjører uten å feile.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Rett innstillingen i `config.env`, og kjør deretter `npm start`: OneUptime kjører oppstartsmigreringene sine når den starter.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Rett verdien i Helm-verdiene dine og kjør `helm upgrade`, eller, når ingen verdi endres, start app-podene på nytt: Hver av dem kjører oppstartsmigreringene når den starter.
:::

### Tofaktorautentisering for hovedadministratorer

En hovedadministrator kan endre alle innstillingene på denne serveren og administrere alle prosjekter og brukere, så et stjålet passord ville være nok til å ta over serveren. Funnet nevner hver hovedadministrator som logger på med bare et passord. Hver av dem slår på tofaktorautentisering på sin egen profil i dashbordet, slik [Slå på tofaktorautentisering](/docs/introduction/your-account#slå-på-tofaktorautentisering) viser. Eller slå på **Krev tofaktorautentisering av alle hovedadministratorer** under **Admin Dashboard > Innstillinger > Autentisering**: da setter hver av dem opp en autentiseringsapp eller en sikkerhetsnøkkel neste gang de logger på. Til alle har gjort det, nevner funnet ingen ved navn: det sier hvor mange som gjenstår, og du trenger ikke gjøre noe. Hovedadministratorer med kontoer som single sign-on har opprettet, utelates: Identitetsleverandøren deres ber om den andre faktoren.

:::tabs
@tab Docker Compose
`npm run doctor` nevner hovedadministratorene som fortsatt logger på med bare et passord. Kjør den igjen når de har slått på tofaktorautentisering:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` nevner hovedadministratorene som fortsatt logger på med bare et passord. Kjør den igjen når de har slått på tofaktorautentisering:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise-lisens

Enterprise-lisensen har utløpt eller er ugyldig, så funksjonene i Enterprise Edition er begrenset. Åpne **Innstillinger > Lisens** i Admin Dashboard for å se den, og forny eller erstatt den der. Community-funksjonene fortsetter å virke.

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

### Meldingskanal

Varslinger gjennom en av serverens meldingskanaler, for eksempel WhatsApp eller Telegram, feiler med feilen som funnet nevner. Sjekk påloggingsinformasjonen til kanalen på siden dens under **Innstillinger** i Admin Dashboard, og send en testmelding derfra.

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

### Egendefinert kanal

Tilkallinger gjennom en av serverens egendefinerte kanaler har ikke kommet fram siden tidspunktet funnet nevner. Kanalens **Status**, på **Innstillinger > Egendefinerte kanaler** i Admin Dashboard, sier hvorfor: statusen tjenesten svarte med, eller at tjenesten ikke svarte i tide, avviste tilkoblingen, har et vertsnavn som ikke finnes, eller et TLS-sertifikat OneUptime avviser. Rett tjenesten, og velg deretter **Send test** der: Den neste tilkallingen eller testen som kommer fram, fjerner funnet. Se [Når en kanal slutter å levere](/docs/self-hosted/custom-notification-channels#når-en-kanal-slutter-å-levere).

For å se om OneUptime når tjenesten, spør du fra OneUptimes egen server. En hvilken som helst HTTP-status, selv en feilstatus, betyr at den gjør det; ellers sier feilen hvorfor ikke:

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

Innstillingene til Slack- og Microsoft Teams-appene er serverens, så når én av dem slutter å virke, slutter den å virke i alle prosjekter samtidig. Hvert funn sier hva som er galt, med løsningen, og lenker til veiledningen for appen sin: [Slack](/docs/self-hosted/slack-integration#når-oneuptime-tilstand-sier-at-slack-appen-ikke-fungerer) eller [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#når-oneuptime-tilstand-sier-at-microsoft-teams-appen-ikke-fungerer). Kopier verdiene på nytt fra siden til Slack-appen din på api.slack.com, eller fra appregistreringen i Azure-portalen, og sett dem deretter:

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

Kjør deretter `npm start`.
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

Kjør deretter `helm upgrade`.
:::

### Varslinger om brudd når ingen

Når e-posten fra denne serveren slutter å virke, kan ikke OneUptime gi hovedadministratorene beskjed på e-post. Den gir dem beskjed med push, på hver enhet der de er logget inn i OneUptime-appen, eller med SMS, til nummeret som er oppgitt i kortet **Varslinger om brudd** under **OneUptime-tilstand** i Admin Dashboard. Funnet sier at ingen av delene ville nådd noen: Ingen hovedadministrator har en enhet som push når, og det er ikke oppgitt noe nummer å sende SMS til. Logg inn i OneUptime-appen som hovedadministrator, eller oppgi i det kortet et nummer det skal sendes SMS til, gjennom serverens egne SMS-innstillinger. Velg deretter **Send test** der: Den sier hva hver av veiene gjorde. Se [Få beskjed når e-post eller sondene stopper](/docs/emails/email-providers#få-beskjed-når-e-post-eller-sondene-stopper).

:::tabs
@tab Docker Compose
`npm run doctor` sier fra om dette så lenge verken push eller SMS ville nådd en hovedadministrator:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` sier fra om dette så lenge verken push eller SMS ville nådd en hovedadministrator:

```bash
helm test my-oneuptime --logs
```
:::

### Vakttilkallinger som feiler

Vakttilkallinger kunne ikke leveres den siste timen, på tvers av alle prosjekter: Funnet sier hvor mange, og hvilke koder leverandørene svarte med. **Levering**, under **OneUptime-tilstand** i Admin Dashboard, lister opp hver kode med hva den betyr, hvor mange prosjekter den berører, og om disse tilkallingene gikk gjennom serverens innstillinger eller et prosjekts egne. Rett innstillingene eller leverandørkontoen koden nevner: serverens på siden deres under **Innstillinger** i Admin Dashboard, og et prosjekts egen Twilio-konto, SMTP-server eller arbeidsområdetilkobling i det prosjektet. Hver melding, og hva leverandøren svarte, står i [varslingsloggene](/docs/notifications/notification-logs) til prosjektet.

Funnet forsvinner en time etter at feilene stopper:

:::tabs
@tab Docker Compose
`npm run doctor` viser det fram til da:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` viser det fram til da:

```bash
helm test my-oneuptime --logs
```
:::

### Vaktpolicyer som ikke starter

Kjøringer av vaktpolicyer kunne ikke startes den siste timen, så de tilkalte ingen: Funnet sier hvor mange. En kjøring starter ikke når for eksempel databasen får tidsavbrudd, eller policyen ble slettet et øyeblikk før. Loggen nevner policyen for hver kjøring, hendelsen, varselet eller episoden den gjaldt, og hvorfor, på en linje med `could not be started`. Vakt-fanen til den oppføringen viser kjøringene som startet: Tilkall for hånd alle andre den trenger. Funnet forsvinner en time etter den siste kjøringen som ikke startet.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Les også `npm run logs -- worker` når `worker`-containerne kjører.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Les også `kubectl logs deploy/my-oneuptime-worker` med `worker.enabled`.
:::

### Returnerte e-poster og spamklager

Serverens egen e-posttjeneste har meldt at for mange av e-postene serveren sendte de siste 24 timene, ble permanent returnert eller merket som spam: Se [Les returnerte e-poster og spamklager](/docs/emails/email-providers#les-returnerte-e-poster-og-spamklager). E-posttjenester vurderer en konto når returandelen når 5 % eller klageandelen passerer 0.1 %, og Amazon SES kan sette en konto på pause ved 10 % eller 0.5 %: Da feiler hver e-post serveren sender. Begge andelene står på kortet **Returnerte e-poster og spamklager**, på **Innstillinger > Varslinger > E-poster** i Admin Dashboard.

- Returnerte e-poster: **Adresser e-postserveren avviste**, på samme side, lister opp hver adresse som e-post ble returnert fra, og **E-postlogg** i hvert prosjekt markerer e-postene som ble returnert. Fjern disse adressene fra abonnentene på statussider og fra varslingsmetodene.
- Spamklager: Send e-poster fra statussider bare til abonnenter som har bedt om dem, og la avmelding være ett klikk unna.

Andelene teller bare hendelsene serveren tok imot. En POST-forespørsel den avviste, og en hendelse den ikke kunne lagre, står i loggen til appen:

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

## Sett fra verten og klyngen

OneUptime sjekker seg selv innenfra, så den kan ikke se en av sine egne containere som stadig starter på nytt, at disken på serveren fylles opp, eller en pod som aldri starter. Den planlagte doctor-kjøringen sjekker dette utenfra, og rapporterer det den finner til OneUptime-tilstand: under **Sett fra verten** på Docker Compose, og **Sett fra klyngen** på Kubernetes, hver med tidspunktet for den siste rapporten. Hovedadministratorene får beskjed én gang om et funn som må rettes, slik de får om OneUptimes egne funn. En rapport inneholder ordlyden og løsningen for hvert funn, og aldri en logglinje eller en innstilling.

- På Docker Compose planlegger `npm start` `npm run doctor -- --report` hvert 15. minutt, med en systemd-timer, eller med en cron-linje der den ikke kan bruke systemd. `DOCTOR_SCHEDULE` i `config.env` bestemmer hvor ofte: `5m`, `10m`, `15m`, `30m` eller `1h`, eller `off`.
- På Kubernetes kjører doctor-CronJob-en i Helm-chartet `diagnose.sh` i navnerommet til OneUptime hvert 15. minutt. Rollen dens leser podene, Kubernetes-hendelsene, Jobs, Deployments, volumkravene og autoskalererne til OneUptime der, men verken en hemmelighet, en logg eller et skall. `doctor.schedule.everyMinutes` i Helm-verdiene dine bestemmer hvor ofte, og `doctor.schedule.enabled: false` slår den av.

### Sett fra verten eller klyngen

Hvert funn sier hva doctor-kjøringen fant, og løsningen. En sjekk som ikke kunne kjøre, står under dem, med årsaken og det som må gjøres. Når doctor-kjøringen ikke kunne sjekke noe, er det funnet, med årsaken og det den trenger. Kjør doctor-kommandoen for å se hvert av dem i sin helhet:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Rett det den sier. Den neste rapporten utelater det som er rettet, og funnet forsvinner.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Rett det den sier. Den neste rapporten fra CronJob-en utelater det som er rettet, og funnet forsvinner.
:::

### Ingen rapport fra den planlagte doctor-kjøringen

OneUptime-tilstand sier fra når det ikke har kommet noen rapport på dobbelt så lang tid som intervallet i tidsplanen: Det bare verten eller klyngen ser, sjekkes ikke før en rapport kommer.

:::tabs
@tab Docker Compose
Se om tidsplanen kjører, og hvorfor en kjøring ikke rapporterte:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Uten systemd viser `crontab -l` linjen dens, eller `/etc/cron.d/oneuptime-doctor` som root. `npm start` setter opp tidsplanen igjen. For å stoppe den setter du `DOCTOR_SCHEDULE=off` i `config.env` og kjører `npm start`.
@tab Kubernetes
Se de siste kjøringene til CronJob-en, og les loggen til én av dem:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

En Job som mislyktes, sier hvorfor i loggen sin. Mens OneUptime installeres eller oppgraderes, avsluttes en kjøring som ikke finner den klar ennå, uten feil, og neste kjøring sjekker på nytt. Kubernetes sletter en mislykket Job et døgn etter at den ble ferdig.

For å stoppe den setter du `doctor.schedule.enabled` til `false` i Helm-verdiene dine og kjører `helm upgrade`. OneUptime-tilstand slutter å vente på rapportene 7 dager etter den siste.
:::

## Sjekker som ikke kunne kjøre

OneUptime sier fra når den ikke kunne lese det den sjekker, i stedet for å si at det er i orden: klokkene til datalagrene, om den avviser telemetri, eller om `ENCRYPTION_SECRET` er nøkkelen databasen ble kryptert med. Årsaken står i loggen til appen, på en linje som nevner `AdminHealth`. Som oftest svarte ikke et datalager: Rett det funnet først. Velg deretter **Sjekk på nytt**.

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

## Funn med egen veiledning

Disse funnene lenker til veiledningen som dekker dem, for Docker Compose og Kubernetes:

| Funn | Veiledning |
| --- | --- |
| Databasemigreringer som feilet eller fortsatt kjører, og en oppgradering som stoppet | [Kjør migreringene på nytt](/docs/installation/upgrading#kjør-migreringene-på-nytt) |
| Bakgrunnsjobber, køworkere, planlagte jobber og OneUptimes egne sjekker | [Når ingen server tar køene](/docs/self-hosted/architecture#når-ingen-server-tar-køene) |
| Bakgrunnsjobber som stadig feiler | [Når bakgrunnsjobber stadig feiler](/docs/self-hosted/architecture#når-bakgrunnsjobber-stadig-feiler) |
| Planlagte jobber som ikke kjører, stadig feiler eller hoppes over | [Når en planlagt jobb stopper eller stadig feiler](/docs/self-hosted/architecture#når-en-planlagt-jobb-stopper-eller-stadig-feiler) |
| Prosessomstarter, minne, hendelsesløkken og manglende prosesser | [Når en prosess stadig starter på nytt](/docs/self-hosted/architecture#når-en-prosess-stadig-starter-på-nytt) |
| Blandede versjoner, innstillinger som er ulike mellom podene, og utgivelsen til en global sonde | [Når deler av OneUptime kjører ulike utgivelser eller innstillinger](/docs/self-hosted/architecture#når-deler-av-oneuptime-kjører-ulike-utgivelser-eller-innstillinger) |
| Globale Runnere | [Når en global Runner slutter å sende heartbeats](/docs/runbooks/agents#når-en-global-runner-slutter-å-sende-heartbeats) |
| Avviste innsettinger i ClickHouse, skrivebeskyttede tabeller, Keeper og distribuerte innsettinger | [Når ClickHouse avviser telemetri](/docs/self-hosted/clickhouse-disk#når-clickhouse-avviser-telemetri) |
| Telemetri forbi oppbevaringstiden | [Telemetri forbi oppbevaringstiden](/docs/self-hosted/clickhouse-disk#telemetri-forbi-oppbevaringstiden) |
| ClickHouse-disk som ventes å bli full | [Når den blir full](/docs/self-hosted/clickhouse-disk#når-den-blir-full) |
| Heartbeat | [Overvåk OneUptime utenfra](/docs/installation/docker-compose#overvåk-oneuptime-utenfra), på [Kubernetes](/docs/installation/kubernetes#overvåk-oneuptime-utenfra) |
| Mottas ikke, og tapt telemetri | [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving) |
| Globale sonder på etterskudd, og arbeidsfordeling til sonder | [En sonde er på etterskudd](/docs/probe/custom-probe#en-sonde-er-på-etterskudd) |
| Adresse, og sertifikatet folk får der | [Slå på HTTPS](/docs/installation/self-hosting-guide#slå-på-https) |
| DNS og nettverk | [Andre utgående tilkoblinger](/docs/self-hosted/private-network-access#andre-utgående-tilkoblinger) |
| Krypteringshemmelighet | [Når ENCRYPTION_SECRET ikke stemmer med databasen](/docs/self-hosted/secrets#når-encryption_secret-ikke-stemmer-med-databasen), og [Roter ENCRYPTION_SECRET](/docs/self-hosted/secrets#roter-encryption_secret) for den som fulgte med OneUptime |
| Registrering av globale sonder | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Klyngenøkkel | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Passord for datalagre | [Passord for datalagre](/docs/self-hosted/secrets#passord-for-datalagrene) |
| Innkommende e-post | [Konfigurer OneUptime](/docs/self-hosted/sendgrid-inbound-email#konfigurer-oneuptime) |
| Avviste tilbakekall fra Twilio | [Konfigurer nettverkstilgang](/docs/self-hosted/twilio-integration#3-konfigurer-nettverkstilgang) |
| Tilbakekall fra Twilio som ikke når denne serveren | [Publiser tilbakekall fra en privat installasjon](/docs/self-hosted/twilio-integration#publiser-tilbakekall-fra-en-privat-installasjon) |
| Helm-chart, på Kubernetes | [Hva chartet advarer om](/docs/installation/kubernetes#hva-chartet-advarer-om) |
| Telemetriskriving | [Innstillinger der standardverdien er endret](/docs/installation/upgrading#innstillinger-der-standardverdien-er-endret) |
| Versjon, en oppgradering som pågår, og en database en nyere versjon har migrert | [Oppgradering](/docs/installation/upgrading), på den frittstående hurtigstarten [Oppdater hurtigstarten](/docs/installation/docker-compose#oppdater-hurtigstarten) |
| Versjoner av datalagrene: eldre enn det OneUptime kjører på, ved slutten av levetiden, eller nyere enn det OneUptime er testet på | [Versjoner av datalagrene](/docs/installation/upgrading#versjoner-av-datalagrene) |
