# OneUptime-gezondheid

OneUptime controleert zichzelf elke 5 minuten: zijn databases, zijn achtergrondtaken, zijn sondes, zijn adres en zijn instellingen. Wat aandacht nodig heeft, staat bovenaan **OneUptime-gezondheid** in het Admin Dashboard, het ergste eerst. Op de server tonen `npm run doctor` bij Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` bij de zelfstandige snelstart, en `helm test` en `diagnose.sh` bij Kubernetes, dezelfde bevindingen. Elke bevinding linkt naar haar sectie op deze pagina, of naar de handleiding die haar volledig behandelt.

:::cards
- [Voordat u begint](#voordat-u-begint): Waar de bevindingen staan, en de opdrachten die deze pagina gebruikt.
- [Datastores die niet antwoorden](#datastores-die-niet-antwoorden): PostgreSQL, ClickHouse en Valkey.
- [PostgreSQL-status](#postgresql-status): Verbindingen, de pool van OneUptime, wachten op locks, lange transacties, bloat in tabellen, de leeftijd van transactie-ID's, de schijf en replicatieslots, de leesreplica, een pooler en het TLS-certificaat van PostgreSQL.
- [Valkey-status](#valkey-status): Het verwijderingsbeleid, het geheugen, de verbindingen en het opslaan op schijf.
- [ClickHouse-status](#clickhouse-status): Geweigerde inserts, mutaties, parts, de schijf en het schema.
- [Telemetrie en klokken](#telemetrie-en-klokken): Geweigerde telemetrie, en klokken die van elkaar afwijken.
- [Sondes](#sondes): Batching, pings, de synthetische browser en replica's.
- [Adres en certificaten](#adres-en-certificaten): Adressen van bezoekers, live-updates, de proxy vóór OneUptime, TLS en uw eigen certificeringsinstantie.
- [Instellingen, licentie en berichten](#instellingen-licentie-en-berichten): Omgevingsvariabelen, opstartmigraties, tweefactorauthenticatie voor hoofdbeheerders, de Enterprise-licentie, berichtenkanalen en aangepaste kanalen, en Slack en Microsoft Teams.
- [Gezien vanaf de host en vanuit het cluster](#gezien-vanaf-de-host-en-vanuit-het-cluster): Wat de geplande doctor op de server of in het cluster vond, en wanneer zijn rapporten uitblijven.
- [Controles die niet konden worden uitgevoerd](#controles-die-niet-konden-worden-uitgevoerd): Wanneer OneUptime niet kon lezen wat het controleert.
- [Bevindingen met een eigen handleiding](#bevindingen-met-een-eigen-handleiding): Migraties en upgrades, achtergrondtaken en geplande taken, processen en versies, de geweigerde inserts en de bewaartermijn van ClickHouse, de geheimen, de heartbeat, het netwerk, de callbacks van Twilio en updates.
:::

## Voordat u begint

Opdrachten voor Docker Compose voert u uit op de server, in de map waarin OneUptime is geïnstalleerd. Opdrachten voor Kubernetes gebruiken de releasenaam `my-oneuptime`, zoals in [Kubernetes en Helm](/docs/installation/kubernetes): zet de uwe op die plaats, en voeg aan elke opdracht `-n <namespace>` toe wanneer OneUptime niet in de huidige namespace van kubectl draait. Ze bereiken de PostgreSQL, ClickHouse en Valkey die met OneUptime worden meegeleverd. Draait u uw eigen, voer dan dezelfde query's uit met uw eigen client.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Zelfstandige snelstart
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Voer ze uit naast `compose.quickstart.yml`. De doctor draait op het eigen image van OneUptime en heeft dus de repository noch Node.js nodig: zie [Zelfstandige snelstart](/docs/installation/docker-compose#zelfstandige-snelstart-geen-clone-geen-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` toont hetzelfde, en controleert ook de pods, de volumes en de ingress: zie [Problemen oplossen](/docs/installation/kubernetes#problemen-oplossen).
:::

## Datastores die niet antwoorden

### PostgreSQL antwoordt niet

PostgreSQL bewaart projecten, monitoren, incidenten, statuspagina's en gebruikers. Zolang het niet antwoordt, kan OneUptime niets lezen of opslaan. De gebruikelijke oorzaken, de meest waarschijnlijke eerst: de container of pod ervan is gestopt of start steeds opnieuw, de schijf ervan is vol, het wachtwoord waarmee OneUptime verbinding maakt is niet dat van PostgreSQL, het geheugen is op, of elke verbinding is bezet.

Zegt de bevinding dat de schijf van PostgreSQL vol is, zie dan [PostgreSQL-schijf](#postgresql-schijf). Zegt ze dat de pool van OneUptime vol is terwijl PostgreSQL antwoordt, dan draait PostgreSQL: zie [PostgreSQL-verbindingspool](#postgresql-verbindingspool).

:::tabs
@tab Docker Compose
Kijk of het draait, en lees waarom het stopte:

```bash
npm run ps
npm run logs -- postgres
df -h
```

Een volle schijf: maak ruimte vrij op de server en voer daarna `npm start` uit. `password authentication failed` in het log: zet `DATABASE_PASSWORD` in `config.env` terug op het wachtwoord waarmee PostgreSQL is aangemaakt en voer daarna `npm start` uit. Voer anders `npm start` uit om het opnieuw te starten.
@tab Kubernetes
Kijk of het draait, en lees waarom het stopte:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` in `kubectl describe`: verhoog `postgresql.primary.resources.limits.memory` in uw Helm-waarden. Een volle schijf: verhoog `postgresql.primary.persistence.size`. Voer daarna `helm upgrade` uit. Met uw eigen PostgreSQL (`externalPostgres`) controleert u of het draait en of dit cluster het kan bereiken.
:::

### ClickHouse antwoordt niet

ClickHouse bewaart logboeken, metrieken, traces en monitorresultaten. Zolang het niet antwoordt, wordt geen ervan opgeslagen. Monitoren van logboeken, metrieken en traces wachten erop. Alle andere monitoren, incidenten en bereikbaarheidsoproepen gaan door. OneUptime start ook zonder en gebruikt het zodra het antwoordt. De gebruikelijke oorzaken: de container of pod ervan is gestopt, de schijf ervan is vol, of het geheugen is op.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

Een volle schijf: maak ruimte vrij op de server, zet automatisch opschonen aan op de pagina **ClickHouse** van OneUptime-gezondheid en voer daarna `npm start` uit.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` in `kubectl describe`: verhoog `clickhouse.resources.limits.memory`. Een volle schijf: verhoog `clickhouse.persistence.size`. Voer daarna `helm upgrade` uit.
:::

### Valkey antwoordt niet

Valkey bevat de cache van OneUptime, de tellers van zijn snelheidslimieten en zijn locks, en geeft de live-updates door. Zolang het niet antwoordt, stoppen de live-updates en kan niemand inloggen, omdat de pogingen niet kunnen worden geteld. Monitoren, bereikbaarheidsoproepen en de andere achtergrondtaken gaan door. OneUptime start ook zonder en gebruikt het zodra het antwoordt. De gebruikelijke oorzaken: de container of pod ervan is gestopt, het geheugen is op, of het wachtwoord waarmee OneUptime verbinding maakt is niet dat van Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

De laatste opdracht antwoordt `PONG` wanneer Valkey werkt. Voer `npm start` uit om het opnieuw te starten. Controleer bij een eigen Valkey dat `VALKEY_HOST` in `config.env` ernaar verwijst en dat de server het kan bereiken.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` in `kubectl describe pod`: verhoog `valkey.master.resources.limits.memory` en voer daarna `helm upgrade` uit.
:::

## PostgreSQL-status

### PostgreSQL-verbindingen

PostgreSQL zit dicht bij `max_connections`. Zodra elke verbinding bezet is, weigert het nieuwe verbindingen, en mislukken verzoeken en achtergrondtaken.

OneUptime-gezondheid zet elke verbinding af tegen wat de rol van OneUptime kan openen, en beoordeelt dat met één en dezelfde regel in zijn bevindingen, op **Gezondheid > Capaciteit** en in de e-mails daarvan, en in de storingsmeldingen. Vanaf 80% is het het bekijken waard: Capaciteit zegt dat het dicht bij zijn limiet zit en mailt de hoofdbeheerders. Vanaf 90% is het iets om op te lossen: de e-mail van Capaciteit wordt als kritiek gemarkeerd, en er gaat een storingsmelding uit. De melding zegt dat het voorbij is zodra het aantal weer onder 80% zit.

:::tabs
@tab Docker Compose
Kijk wie de verbindingen bezet houdt:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Draai PgBouncer: start het profiel `pgbouncer` van `docker-compose.scale.yml`, met `DATABASE_HOST=pgbouncer` en `DATABASE_PORT=6432` in `config.env`. Of verhoog `POSTGRES_MAX_CONNECTIONS` in `config.env`. Voer daarna `npm start` uit.
@tab Kubernetes
Kijk wie de verbindingen bezet houdt:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Stel `pgbouncer.enabled: true` in uw Helm-waarden in. Of verhoog de `max_connections` van PostgreSQL en verlaag `deployment.databaseMaxOpenConnections`, de verbindingen die elke pod opent. Voer daarna `helm upgrade` uit.
:::

### PostgreSQL-verbindingspool

Elk OneUptime-proces opent hoogstens een vast aantal verbindingen met PostgreSQL, zijn pool: standaard 50. De pool was vol toen de controle begon en toen ze eindigde, en query's wachtten op een verbinding. Een query die te lang wacht, mislukt. Trage of geblokkeerde query's die hun verbindingen vasthouden, zijn de gebruikelijke oorzaak: **PostgreSQL-vergrendelingswachttijden** en **Lange PostgreSQL-transacties** noemen de sessies die ze in de weg zitten, dus los die eerst op. Wachten de query's van een proces tot ze mislukken, dan zegt de bevinding **PostgreSQL** van dat proces dat de pool vol is terwijl PostgreSQL antwoordt, en dan helpt deze oplossing ook.

:::tabs
@tab Docker Compose
Kijk welke containers verbindingen vasthouden, in welke toestand, en welke query's het langst lopen:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Heeft OneUptime meer verbindingen nodig, stel `DATABASE_MAX_OPEN_CONNECTIONS` in `config.env` dan hoger in dan 50, de standaardwaarde, en houd de pool van elke container binnen de `max_connections` van PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Voer daarna `npm start` uit.
@tab Kubernetes
Kijk welke pods verbindingen vasthouden, in welke toestand, en welke query's het langst lopen:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Heeft OneUptime meer verbindingen nodig, verhoog dan `deployment.databaseMaxOpenConnections` in uw Helm-waarden, of de eigen `databaseMaxOpenConnections` van een component, en houd de pool van elke pod binnen de `max_connections` van PostgreSQL. Voer daarna `helm upgrade` uit.
:::

### PostgreSQL-vergrendelingswachttijden

Query's wachten op locks die andere query's vasthouden. Verzoeken en achtergrondtaken die dezelfde rijen nodig hebben, wachten mee. De gebruikelijke oorzaak is één lange transactie, of een query die is blijven lopen nadat het proces dat hem startte is gestopt.

De pagina **PostgreSQL** van OneUptime-gezondheid somt ze op onder **Wachten op locks**, in elke editie: elke query die wacht, de query die zijn lock vasthoudt, en de statements die die query beëindigen. Voer ze uit met `psql`, zoals hieronder: het eerste annuleert de query, en het tweede beëindigt de verbinding ervan, wat ook een transactie beëindigt die open is gebleven.

:::tabs
@tab Docker Compose
Toon elke wachtende query, de query die hem blokkeert, en hoe lang hij al wacht:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beëindig de blokkerende query met zijn `blocking_pid`, eerst voorzichtig:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Toon elke wachtende query, de query die hem blokkeert, en hoe lang hij al wacht:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beëindig de blokkerende query met zijn `blocking_pid`, eerst voorzichtig:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Lange PostgreSQL-transacties

Er staat al meer dan een uur een transactie open, dus vacuum kan de rijen die ze misschien nog ziet niet verwijderen: tabellen en hun indexen groeien, en query's worden trager. De eigen sessies van OneUptime kunnen er niet zo lang een openhouden. Een andere client van zijn database kan dat wel: een `psql` die na `BEGIN` open is gebleven, een lange `pg_dump`, een rapportagetool, een voorbereide transactie die niemand heeft gecommit, of een replicatieslot waarvan de standby of consumer achterraakte. De bevinding noemt welke: de sessie, met haar proces-ID; de voorbereide transactie, met haar gid; of het replicatieslot. Na 6 uur, of zodra ze vacuum meer dan 100 miljoen transactie-ID's tegenhoudt, is het iets om op te lossen. Laat een back-up of een terugzetting afmaken, tenzij die vastzit, en beëindig nooit een sessie die een migratie van OneUptime draait: een migratie die halverwege wordt beëindigd, begint bij de volgende start opnieuw.

:::tabs
@tab Docker Compose
Toon de transacties die het langst openstaan, en de voorbereide transacties:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beëindig de sessie die de bevinding noemt met haar proces-ID; dat draait haar transactie terug. Commit een voorbereide transactie met haar gid of draai haar terug, zoals de applicatie die haar voorbereidde dat zou doen:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Verwijder een replicatieslot waarvan de standby of consumer weg is, zoals [PostgreSQL-replicatieslot](#postgresql-replicatieslot) laat zien.
@tab Kubernetes
Toon de transacties die het langst openstaan, en de voorbereide transacties:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beëindig de sessie die de bevinding noemt met haar proces-ID; dat draait haar transactie terug. Commit een voorbereide transactie met haar gid of draai haar terug, zoals de applicatie die haar voorbereidde dat zou doen:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Verwijder een replicatieslot waarvan de standby of consumer weg is, zoals [PostgreSQL-replicatieslot](#postgresql-replicatieslot) laat zien.
:::

### Bloat in PostgreSQL-tabellen

Een tabel bevat meer dan een miljoen dode rijen, meer dan een vijfde van zijn levende rijen, en vacuum heeft hem een dag lang niet opgeschoond. Dode rijen zijn wat updates en deletes achterlaten tot vacuum ze verwijdert: tot dan groeien de tabel en zijn indexen, en worden de query's die hem lezen trager. Houdt iets vacuum tegen, dan noemt de bevinding het: beëindig dat eerst, zoals [Lange PostgreSQL-transacties](#lange-postgresql-transacties) laat zien, want vacuum kan geen rij verwijderen die nog wordt vastgehouden.

:::tabs
@tab Docker Compose
Bekijk de tabellen met de meeste dode rijen, wanneer vacuum elk ervan voor het laatst heeft opgeschoond, en of autovacuum aan staat:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Voer vacuum uit op de tabel die de bevinding noemt:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Gebeurt het opnieuw, controleer dan of autovacuum aan staat, voor PostgreSQL en voor die tabel.
@tab Kubernetes
Bekijk de tabellen met de meeste dode rijen, wanneer vacuum elk ervan voor het laatst heeft opgeschoond, en of autovacuum aan staat:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Voer vacuum uit op de tabel die de bevinding noemt:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Gebeurt het opnieuw, controleer dan of autovacuum aan staat, voor PostgreSQL en voor die tabel.
:::

### PostgreSQL-transactie-ID-leeftijd

PostgreSQL nummert transacties, en moet oude rijen bevriezen voordat de nummers op zijn. Kan autovacuum het niet bijhouden, dan groeit de oudste transactie-ID naar de limiet, waar PostgreSQL geen schrijfacties meer aanneemt om de gegevens te beschermen. De gebruikelijke oorzaken: autovacuum staat uit of is te traag, of een transactie die lang open is gebleven, verhindert dat het rijen bevriest.

:::tabs
@tab Docker Compose
Bekijk de leeftijd van elke database, de oudste tabellen, en transacties die open blijven:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beëindig een transactie die al uren openstaat met `pg_terminate_backend(<pid>)`, en bevries de oudste tabellen:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Bekijk de leeftijd van elke database, de oudste tabellen, en transacties die open blijven:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beëindig een transactie die al uren openstaat met `pg_terminate_backend(<pid>)`, en bevries de oudste tabellen:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL-schijf

Het volume van PostgreSQL raakt vol, of PostgreSQL weigerde een schrijfactie omdat de schijf ervan vol is. Elk incident, elke waarschuwing, elke statuswijziging van een monitor en elke on-call-gebeurtenis wordt in PostgreSQL opgeslagen. Zodra de schijf ervan vol is, weigert het elke schrijfactie, en het stopt zodra het zijn WAL niet kan schrijven: OneUptime stopt dan ook. OneUptime telt elke database en de WAL op en zet dat af tegen de grootte van het volume: het bekijken waard vanaf 80% gebruikt, iets om op te lossen vanaf 90%. **Gezondheid > Capaciteit** mailt ook de hoofdbeheerders. Een geweigerde schrijfactie wordt gemeld tot 10 minuten na de laatste, op elke installatie. Houdt een replicatieslot dat niets gebruikt WAL vast op het volume, dan noemt de bevinding het: zie [PostgreSQL-replicatieslot](#postgresql-replicatieslot).

:::tabs
@tab Docker Compose
De meegeleverde PostgreSQL bewaart zijn gegevens in het volume `postgres`, op de eigen schijf van de server, die de bevinding **ClickHouse-schijf** al bewaakt. Bekijk hoe vol de schijf is, en wat de ruimte inneemt:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Maak ruimte vrij op de schijf van de server, of vergroot hem. Heeft PostgreSQL een eigen schijf, stel dan `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` in op de grootte ervan (`500G`, `500Gi` of bytes) en voer `npm start` uit, zodat OneUptime kan zeggen hoe vol die is. Stel het opnieuw in wanneer u de schijf vergroot.
@tab Kubernetes
De chart geeft OneUptime de grootte van het volume van PostgreSQL door: `postgresql.primary.persistence.size` (standaard 25Gi), of `postgresOperator.cnpg.persistence.size` met CloudNativePG. Stel voor een eigen PostgreSQL `externalPostgres.volumeSize` in op de grootte van de schijf ervan. Bekijk hoe vol het volume is, en of de StorageClass ervan het kan vergroten:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Verhoog de grootte in uw Helm-waarden en voer `helm upgrade` uit: het volume groeit ter plaatse wanneer de StorageClass ervan volume-uitbreiding toestaat. Vergroot de schijf van uw eigen PostgreSQL waar die draait, en stel daarna `externalPostgres.volumeSize` in op de nieuwe grootte.

Opslag zoals `local-path`, dat k3s gebruikt, `hostPath` of NFS beperkt een volume niet tot zijn grootte: `df` hierboven toont dan de schijf eronder, met meer ruimte dan de bevinding rekent. Geef OneUptime de grootte van die schijf door met `extraEnv` in uw Helm-waarden, voer `helm upgrade` uit, en stel die opnieuw in wanneer u de schijf vergroot:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Wanneer ook ClickHouse zijn gegevens op die schijf bewaart, bewaakt de bevinding **ClickHouse-schijf** de hele schijf.
:::

### PostgreSQL-replicatieslot

Een replicatieslot houdt elk WAL-segment vast dat de standby of consumer ervan nog niet heeft ontvangen. Gebruikt niets het slot meer, zoals een standby die is verwijderd of een back-up- of change-data-capture-tool die is gestopt, dan houdt het ze voorgoed vast, en raakt de schijf van PostgreSQL vol. De bevinding noemt een slot dat niets gebruikt en dat meer dan 1 GB WAL vasthoudt, en noemt het iets om op te lossen boven 10 GB of een vijfde van het volume. Verwijder het alleen als niets het meer nodig heeft. Heeft een standby of een tool het nog nodig, breng die dan terug zodat die bijloopt.

:::tabs
@tab Docker Compose
Toon de slots, of iets elk slot gebruikt, en de WAL die elk ervan vasthoudt:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Verwijder het slot dat de bevinding noemt:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Toon de slots, of iets elk slot gebruikt, en de WAL die elk ervan vasthoudt:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Verwijder het slot dat de bevinding noemt:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Met uw eigen PostgreSQL voert u dezelfde statements uit met uw eigen client.
:::

### PostgreSQL-leesreplica

OneUptime stuurt alleen-lezen query's naar een leesreplica, en de replica antwoordt niet, dus gaan ze in plaats daarvan naar de primaire database. Er gaat niets verloren, maar de primaire database doet al het werk.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` en `DATABASE_READ_REPLICA_PORT` in `config.env` noemen de replica. Bekijk wat ze zijn, en waarom de app hem niet kon bereiken:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Start de replica, of corrigeer het adres ervan, en voer daarna `npm start` uit. Om hem niet meer te gebruiken, maakt u `DATABASE_READ_REPLICA_HOST` leeg en voert u `npm start` uit.
@tab Kubernetes
Met CloudNativePG laat de chart OneUptime naar de alleen-lezen Service ervan wijzen wanneer `postgresOperator.cnpg.instances` meer dan 1 is. Met uw eigen PostgreSQL noemen `externalPostgres.readReplica.host` en `externalPostgres.readReplica.port` de replica. Bekijk of de replica's draaien:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Start de replica, of corrigeer het adres ervan, en voer daarna `helm upgrade` uit. Om hem niet meer te gebruiken, stelt u `postgresOperator.cnpg.readReplica.enabled: false` in, of maakt u `externalPostgres.readReplica.host` leeg.
:::

### PostgreSQL-sessie-instellingen

Met `DATABASE_LOCK_TIMEOUT_MS` en `DATABASE_DISABLE_JIT` ingesteld vraagt OneUptime PostgreSQL bij het verbinden om `lock_timeout` en `jit=off`. Een connection pooler vóór PostgreSQL, zoals uw eigen PgBouncer, heeft ze laten vallen, dus een query kan eindeloos op een lock wachten.

:::tabs
@tab Docker Compose
Maak via uw pooler verbinding met uw eigen client en voer `SHOW lock_timeout; SHOW jit;` uit om te zien wat een sessie krijgt. Stel ze in op de database, zodat elke sessie ze heeft, wat de pooler ook laat vallen:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Of voeg `options` toe aan `ignore_startup_parameters` in de configuratie van uw PgBouncer.
@tab Kubernetes
De eigen PgBouncer van de chart geeft ze al door (`pgbouncer.ignoreStartupParameters`), en de PostgreSQL ervan wordt geleverd met `lock_timeout`. Met uw eigen pooler of PostgreSQL stelt u ze in op de database:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Voer voor een externe PostgreSQL dezelfde statements uit met uw eigen client.
:::

### TLS-certificaat van PostgreSQL

OneUptime maakt via TLS verbinding met PostgreSQL zonder het certificaat van PostgreSQL te controleren. De verbinding is versleuteld, maar wie ertussen kan komen, kan zich voordoen als de database en lezen wat OneUptime ernaartoe stuurt. Zodra het het certificaat controleert, maakt OneUptime alleen verbinding wanneer de CA die u opgeeft, of zonder CA een openbare CA, het heeft ondertekend voor de host waarmee het verbinding maakt.

:::tabs
@tab Docker Compose
Bekijk waar `config.env` om vraagt:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Stel `DATABASE_SSL_REJECT_UNAUTHORIZED=true` in, zet de CA die het certificaat van PostgreSQL heeft ondertekend in `DATABASE_SSL_CA`, tenzij een openbare CA dat deed, en voer `npm start` uit. Slaagt het certificaat niet, dan maakt OneUptime geen verbinding, en het log van de app zegt waarom:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Bekijk wat de app uit uw waarden krijgt:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Stel `externalPostgres.ssl.verify: true` in, met de CA die het certificaat van PostgreSQL heeft ondertekend in `externalPostgres.ssl.ca`, tenzij een openbare CA dat deed, en voer `helm upgrade` uit. Slaagt het certificaat niet, dan maakt OneUptime geen verbinding, en de app en de migrate-Job loggen waarom:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkey-status

### Valkey-verwijderingsbeleid

Valkey verwijdert sleutels om ruimte te maken wanneer de `maxmemory-policy` ervan niet `noeviction` is. De locks en tellers van OneUptime staan in Valkey, dus het kan zonder melding een lock of een teller verwijderen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

De eigen Valkey van OneUptime start met `noeviction`. Stel bij uw eigen Valkey `maxmemory-policy noeviction` in de configuratie ervan in.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

De Valkey van de chart start met `noeviction`: houd dat zo als u `valkey.commonConfiguration` instelt. Stel bij uw eigen Valkey of een beheerde Valkey daar `maxmemory-policy noeviction` in.
:::

### Valkey-geheugen

Valkey zit dicht bij zijn `maxmemory`, of heeft er geen. Zodra het vol is, weigert het schrijfacties: niemand kan inloggen, en telemetrie wordt geweigerd.

OneUptime-gezondheid beoordeelt het met één en dezelfde regel in zijn bevindingen, op **Gezondheid > Capaciteit** en in de e-mails daarvan, en in de storingsmeldingen. Vanaf 70% van `maxmemory` is het het bekijken waard: Capaciteit zegt dat het dicht bij zijn limiet zit en mailt de hoofdbeheerders. Vanaf 85% is het iets om op te lossen: OneUptime weigert daar telemetrie (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, dat vanaf zijn eigen grens iets om op te lossen is wanneer u het lager instelt), de e-mail van Capaciteit wordt als kritiek gemarkeerd, en er gaat een storingsmelding uit. De melding zegt dat het voorbij is zodra Valkey weer onder 70% zit. Een Valkey zonder `maxmemory` is ook het bekijken waard: het groeit totdat zijn server geen geheugen meer heeft, en wordt dan beëindigd.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Verhoog `VALKEY_MAX_MEMORY` in `config.env` (`2gb` als het leeg is) en voer daarna `npm start` uit. OneUptime bewaart daar geen telemetrie en geen achtergrondtaken, dus zoek uit wat het vult, zoals een ander programma dat dezelfde Valkey gebruikt.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Verhoog `valkey.master.resources.limits.memory` (de `maxmemory` van Valkey is een deel ervan), of stel `valkey.maxmemory` in. Voer daarna `helm upgrade` uit.
:::

### Valkey-sleutelverwijderingen

Valkey heeft sleutels verwijderd om ruimte te maken, en daarmee tellers van rate limits, locks of gegevens in de cache. Dat gebeurt wanneer het verwijderingsbeleid niet `noeviction` is en het geheugen vol is. Los beide op, zoals in [Valkey-verwijderingsbeleid](#valkey-verwijderingsbeleid) en [Valkey-geheugen](#valkey-geheugen).

Valkey telt de sleutels die het verwijderde vanaf het moment dat het startte. OneUptime-gezondheid zegt hoeveel het er in de laatste 30 minuten verwijderde, met het aantal sinds de start: het bewaart om de paar minuten een stand van de tellers van Valkey in Valkey, en vergelijkt die. Een half uur na de laatste verwijdering verdwijnt de bevinding, en ook de storingsmelding, zonder dat Valkey opnieuw hoeft te starten. Zonder eerdere stand telt een aantal bij een Valkey die minder dan een uur geleden startte als recent; bij een Valkey die langer draait, wordt het niet gemeld, omdat OneUptime niet kan zeggen wanneer het gebeurde.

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

### Valkey geweigerde verbindingen

Valkey weigerde verbindingen omdat het `maxclients` bereikte. Elke verbinding van een app en een worker telt mee.

Net als bij verwijderde sleutels zegt OneUptime-gezondheid hoeveel het er in de laatste 30 minuten weigerde, en verdwijnt de bevinding een half uur na de laatste. Vanaf 100 in die tijd is het iets om op te lossen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Draai minder containers `app` en `worker`, of verhoog `maxclients` in de configuratie van uw eigen Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Verlaag het maximale aantal replica's waarnaar de app, de worker en de telemetrie-writer schalen, of verhoog `maxclients` met `valkey.commonConfiguration`, en voer daarna `helm upgrade` uit.
:::

### Valkey-persistentie

Valkey kon niet naar zijn schijf schrijven. Tot het dat kan, weigert het mogelijk elke schrijfactie met een fout `MISCONF`. De gebruikelijke oorzaken: een volle schijf, een volume waarnaar het niet kan schrijven, of een host die het niet laat forken.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Maak ruimte vrij op de server. Zegt het log dat de fork mislukte, stel dan met `sysctl` `vm.overcommit_memory = 1` in op de host. Voer daarna `npm start` uit.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Een vol volume: verhoog `valkey.master.persistence.size` en voer daarna `helm upgrade` uit.
:::

### Valkey is opnieuw gestart

Valkey is de afgelopen dag herstart: de container of pod is herstart, gestopt vanwege het geheugen of naar een andere node verplaatst, of de server is herstart. Standaard bewaart Valkey niets op schijf, dus het komt leeg terug. Er gaat geen taak in de wachtrij verloren, want de wachtrijen van OneUptime staan in PostgreSQL. De caches, tellers van snelheidslimieten en locks die Valkey bevatte, maakt OneUptime gaandeweg opnieuw, dus de oplossing is uitzoeken waarom het is herstart.

Valkey kan na een herstart behouden wat het bevat, maar dat heeft een prijs: het schrijft elke wijziging naar schijf, in een append-only-bestand dat elke seconde wordt gesynchroniseerd, wat schijfruimte kost en op een trage schijf wat vertraging toevoegt. Op Kubernetes wordt ook de geheugenlimiet lager gezet, om ruimte te laten voor het herschrijven van het bestand.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Om na een herstart te behouden wat Valkey bevat, stelt u `VALKEY_APPEND_ONLY=yes` in `config.env` in en voert u daarna `npm start` uit. Valkey herstart één keer om het aan te zetten, en die herstart behoudt niet wat het bevatte.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Om na een herstart te behouden wat Valkey bevat, stelt u `valkey.master.persistence.enabled: true` in, op een snelle schijf, en voert u daarna `helm upgrade` uit. Kubernetes laat een upgrade geen volume toevoegen aan de StatefulSet van Valkey, dus verwijder daarvoor eerst de StatefulSet en laat de pod ervan draaien: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse-status

### ClickHouse-invoertegendruk

ClickHouse weigert inserts, dus OneUptime houdt telemetrie tegen en zijn workers wachten. De gebruikelijke oorzaken: de schijf ervan is bijna vol, de merges lopen achter ([Actieve ClickHouse-parts](#actieve-clickhouse-parts)), of er lopen te veel inserts tegelijk.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Maak schijfruimte vrij, verlaag daarna `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` in `config.env` zodat er minder inserts tegelijk lopen, en voer `npm start` uit.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Verhoog `clickhouse.persistence.size` wanneer de schijf bijna vol is, en verlaag `app.telemetryFanInMaxConcurrentInserts` (en `worker.telemetryFanInMaxConcurrentInserts` met `worker.enabled`) zodat er minder inserts tegelijk lopen. Voer daarna `helm upgrade` uit.
:::

Op de pagina **ClickHouse** van OneUptime-gezondheid toont **ClickHouse-capaciteit** de schijven en wat elke tabel bevat, en toont **Mutaties en merges** de merges die lopen en de instellingen die inserts en merges begrenzen.

### ClickHouse-mutaties

ClickHouse kon mutaties niet uitvoeren: de statements `ALTER TABLE ... DELETE` en `UPDATE` die de bewaartermijn en het opschonen gebruiken. Een mislukte mutatie wordt opnieuw geprobeerd, en houdt de mutaties erna op dezelfde tabel op.

De pagina **ClickHouse** van OneUptime-gezondheid somt ze op onder **Mutaties en merges**, in elke editie: elke mutatie die ClickHouse niet heeft afgerond, waarom elke mutatie mislukte, en het statement dat die mutatie stopt. Los op waardoor ze mislukte, vaak een volle schijf. Om er een te stoppen die niet kan slagen, voert u het statement ervan uit met `clickhouse-client`, zoals hieronder.

:::tabs
@tab Docker Compose
Toon de mislukte mutaties, met waarom elke mutatie mislukte:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Los op wat `latest_fail_reason` noemt, vaak een volle schijf. Om een mutatie te stoppen die niet kan slagen, zet u het statement dat de pagina toont tussen de aanhalingstekens:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Toon de mislukte mutaties, met waarom elke mutatie mislukte:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Los op wat `latest_fail_reason` noemt, vaak een volle schijf. Om een mutatie te stoppen die niet kan slagen, zet u het statement dat de pagina toont tussen de aanhalingstekens:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Actieve ClickHouse-parts

Elke insert schrijft een part, en ClickHouse voegt parts op de achtergrond samen. Een partitie met te veel actieve parts betekent dat de merges achterlopen; bij 300 weigert ClickHouse inserts erin. De gebruikelijke oorzaken: veel kleine inserts, of een ClickHouse die te weinig CPU of schijfsnelheid heeft voor zijn merges.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime groepeert inserts van telemetrie al. Maak de batches groter en minder talrijk: zet `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` in `config.env`, en voer daarna `npm start` uit. De inserts lopen dan na elkaar, elk met wat er intussen is binnengekomen, en nieuwe telemetrie verschijnt een of twee seconden later. Geef de server meer CPU als de merges nog steeds achterlopen.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime groepeert inserts van telemetrie al. Maak de batches groter en minder talrijk als maar één pod telemetrie aanneemt: zet `app.telemetryFanInMaxConcurrentInserts` op `1` (hetzelfde onder `worker` met `worker.enabled`). De inserts lopen dan na elkaar, elk met wat er intussen is binnengekomen, en nieuwe telemetrie verschijnt een of twee seconden later. Laat het bij meerdere van deze pods op `4` staan: ClickHouse voegt hun inserts zelf samen, en een lager getal kan juist meer parts opleveren. Geef ClickHouse meer CPU met `clickhouse.resources`. Voer daarna `helm upgrade` uit.
:::

### ClickHouse-schijf

De schijf van ClickHouse raakt vol. Zodra hij vol is, slaat ClickHouse geen telemetrie meer op.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Geef de schijf van de server meer ruimte, of laat OneUptime minder bewaren: zet automatisch opschonen aan onder **ClickHouse-capaciteitsbeleid** op de pagina **ClickHouse** van OneUptime-gezondheid, en verkort de bewaartermijn van de projecten die het meest versturen.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Verhoog `clickhouse.persistence.size` en voer `helm upgrade` uit: de chart vergroot het volume ter plaatse wanneer de storage class dat toestaat. Of zet automatisch opschonen aan onder **ClickHouse-capaciteitsbeleid** op de pagina **ClickHouse** van OneUptime-gezondheid.
:::

Voor een schijf die volgens de voorspelling binnenkort vol is, geldt dezelfde oplossing: [Wanneer de schijf volloopt](/docs/self-hosted/clickhouse-disk#wanneer-de-schijf-volloopt) zegt hoe OneUptime dat voorspelt.

### ClickHouse-schema

Elke upgrade synchroniseert de tabellen van ClickHouse met de modellen van de versie. De synchronisatie voegt alleen toe: een kolom waarvan het type afwijkt van het model, blijft zoals hij is, en een materialized view die ze niet kan maken, wordt weggelaten, dus de telemetrie die die view vult, wordt niet meer gevuld. De pagina **Migraties** van OneUptime-gezondheid somt op wat de laatste synchronisatie niet kon doen. Een gegevensmigratie van de versie kan het nog wijzigen. Is er geen meer over, open dan een issue op de GitHub van OneUptime met wat die pagina opsomt: een kolom wijzigen, of een view opnieuw opbouwen, is het werk van een gegevensmigratie.

:::tabs
@tab Docker Compose
OneUptime synchroniseert het schema terwijl het start. Lees wat de synchronisatie logde, en het type van de kolom in ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
De migrate-Job van de chart synchroniseert het schema, één keer per `helm upgrade`. Lees wat de synchronisatie logde, en het type van de kolom in ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Met `migrate.enabled: false` synchroniseren de app-pods het terwijl ze starten: lees dan in plaats daarvan `kubectl logs deploy/my-oneuptime-app --tail=2000`.
:::

### Auditlogvermeldingen niet opgeslagen

Een worker slaat elke auditlogvermelding op in ClickHouse, en probeert het ongeveer een dag opnieuw wanneer ClickHouse haar weigert. De bevinding zegt hoeveel vermeldingen minstens nog niet zijn opgeslagen: de wachtrij van het auditlog bewaart de taken die ze bevatten, de nieuwste 10.000 taken, tot een hoofdbeheerder ze opnieuw probeert of verwerpt, en de vermeldingen worden nergens anders opgeslagen. Zoek eerst uit waarom ClickHouse inserts weigert, zoals een schijf zonder ruimte: zie [Wanneer ClickHouse telemetrie weigert](/docs/self-hosted/clickhouse-disk#wanneer-clickhouse-telemetrie-weigert). Zodra het ze aanneemt, kiest u **Opnieuw proberen** onder deze bevinding op de eerste pagina van **OneUptime-gezondheid** in het Admin Dashboard. **Verwerpen** verwijdert ze voorgoed. Zie [Wanneer auditlogvermeldingen niet konden worden opgeslagen](/docs/self-hosted/architecture#wanneer-auditlogvermeldingen-niet-konden-worden-opgeslagen).

:::tabs
@tab Docker Compose
`npm run doctor` zegt hoeveel vermeldingen niet zijn opgeslagen, tot ze zijn opgeslagen of verworpen:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` zegt hoeveel vermeldingen niet zijn opgeslagen, tot ze zijn opgeslagen of verworpen:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetrie en klokken

### Telemetrie geweigerd

OneUptime weigert telemetrie die het niet kan bijhouden, en vraagt afzenders het later opnieuw te proberen. Het weigert de telemetrie van alle projecten zolang Valkey meer dan `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` van zijn geheugen gebruikt. De buffer waarin telemetrie op ClickHouse wacht, heeft eigen limieten: zie [Telemetriebuffer bijna vol](#telemetriebuffer-bijna-vol). Monitoren blijven hoe dan ook controleren.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Voor alle projecten: geef Valkey meer geheugen met `VALKEY_MAX_MEMORY` in `config.env`. OneUptime bewaart daar geen telemetrie en geen achtergrondtaken, dus zoek uit wat het vult, zoals een ander programma dat dezelfde Valkey gebruikt. Voor één project: stel de budgetten ervan in op de pagina **Ingestiebudgetten** ervan. Voer daarna `npm start` uit.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Voor alle projecten: verhoog `valkey.master.resources.limits.memory`. OneUptime bewaart daar geen telemetrie en geen achtergrondtaken, dus zoek uit wat het vult, zoals een ander programma dat dezelfde Valkey gebruikt. Voor één project: stel de budgetten ervan in op de pagina **Ingestiebudgetten** ervan. Voer daarna `helm upgrade` uit.
:::

### Telemetriebuffer bijna vol

Elk OneUptime-proces dat telemetrie ontvangt, houdt die in een buffer op zijn eigen schijf tot ClickHouse haar opslaat. Slaat ClickHouse telemetrie trager op dan ze binnenkomt, dan loopt de buffer vol: vanaf 85% weigert het proces de telemetrie van alle projecten tot de buffer weer onder 68% zit, en vanaf halfvol weigert het de telemetrie van een project dat de helft van de buffer of meer inneemt. Afzenders wordt gevraagd het later opnieuw te proberen. Monitoren blijven hoe dan ook controleren.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Los eerst op wat ClickHouse vertraagt: [ClickHouse-invoertegendruk](#clickhouse-invoertegendruk) en [ClickHouse-schijf](#clickhouse-schijf) leggen uit hoe. Voor een project dat het grootste deel van de buffer inneemt: stel de budgetten ervan in op de pagina **Ingestiebudgetten** ervan. Wilt u de buffer meer laten bevatten terwijl ClickHouse inhaalt, verhoog dan `TELEMETRY_FANIN_MAX_PENDING_BYTES` in `config.env`: de buffer kan op schijf tot vier keer zo groot worden. Voer daarna `npm start` uit.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Los eerst op wat ClickHouse vertraagt: [ClickHouse-invoertegendruk](#clickhouse-invoertegendruk) en [ClickHouse-schijf](#clickhouse-schijf) leggen uit hoe. Voor een project dat het grootste deel van de buffer inneemt: stel de budgetten ervan in op de pagina **Ingestiebudgetten** ervan. Elke app-pod heeft een eigen buffer: wilt u die meer laten bevatten terwijl ClickHouse inhaalt, verhoog dan `app.telemetryFanInMaxPendingBytes`; de buffer kan op de schijf van de pod tot vier keer zo groot worden. Voer daarna `helm upgrade` uit.
:::

### Klokken wijken af

De klok van de app van OneUptime en de klok van een datastore verschillen. OneUptime vergelijkt de tijden die beide schrijven, dus monitoren en sondes kunnen te laat of offline lijken, en grafieken kunnen gegevens missen. Zet tijdsynchronisatie aan, met chrony of systemd-timesyncd, overal waar een klok afwijkt.

:::tabs
@tab Docker Compose
Containers gebruiken de klok van de host. Controleer die op de server, en op de host van de datastore als die ergens anders draait:

```bash
timedatectl status
```

`System clock synchronized: no`: zet tijdsynchronisatie aan, bijvoorbeeld met `sudo timedatectl set-ntp true`.
@tab Kubernetes
Pods gebruiken de klok van hun node. Vergelijk die van de app en van elke datastore met de uwe:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Zet tijdsynchronisatie aan op elke node waarvan de klok afwijkt, en op de host van de datastore als die buiten het cluster draait.
:::

## Sondes

### Sonde-batching

Een sonde draait veel monitoring-workers die elk weinig monitoren tegelijk ophalen, dus vraagt ze PostgreSQL veel vaker om werk dan nodig is. Minder workers die elk meer monitoren ophalen, controleren er net zo veel met minder query's.

:::tabs
@tab Docker Compose
`config.env` stelt de twee sondes in die OneUptime draait: verhoog `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (bijvoorbeeld naar `50`) en verlaag `GLOBAL_PROBE_1_MONITORING_WORKERS`, en hetzelfde voor `GLOBAL_PROBE_2_`. Voer daarna `npm start` uit. Een sonde die u zelf draait, gebruikt `PROBE_MONITOR_FETCH_LIMIT` en `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Verhoog `probes.<name>.monitorFetchLimit` (bijvoorbeeld naar `50`) en verlaag `probes.<name>.monitoringWorkers` in uw Helm-waarden, en voer daarna `helm upgrade` uit. Een sonde die u zelf draait, gebruikt `PROBE_MONITOR_FETCH_LIMIT` en `PROBE_MONITORING_WORKERS`.
:::

### Sonde-ICMP-pings

De sonde kan geen native ICMP-pings versturen, dus vallen pingmonitoren terug of mislukken ze. Een sonde heeft de capability `NET_RAW` nodig, of een `net.ipv4.ping_group_range` die haar gebruiker omvat.

Zie [Wat een sonde nodig heeft om te pingen](/docs/probe/custom-probe#wat-een-sonde-nodig-heeft-om-te-pingen).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

De sondes `probe-1` en `probe-2` van OneUptime krijgen `NET_RAW`. Noemt de bevinding `no-new-privileges`, dan zijn uw Compose-bestanden ouder dan het image van de sonde: voer `npm run update` uit, dat beide op dezelfde release brengt. Een sonde die u zelf draait: voeg `--cap-add NET_RAW` toe aan haar `docker run`, of `cap_add: [NET_RAW]` aan haar Compose-service.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

De chart zet de sysctl `net.ipv4.ping_group_range` voor de pods van zijn sondes op `0 2147483647`, zodat ze zonder de capability `NET_RAW` pingen. Kan een sonde nog steeds niet pingen, voeg die sysctl dan toe aan `probes.<name>.podSecurityContext.sysctls` in uw Helm-waarden: een lijst die u daar instelt, vervangt die van de chart.
:::

### Synthetische browser van sonde

De sonde kan geen synthetische browsercontroles uitvoeren, omdat geen `browser-runner` haar antwoordt. De browsers draaien in een tweede container naast de sonde. De bevinding zegt wat de sonde aantrof, en een synthetische monitor die geen andere sonde controleert, wordt niet gecontroleerd tot die antwoordt.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` start `browser-runner` naast `probe-1`: voer het uit als de lijst er geen heeft. Als de log zegt dat poort 4100 in gebruik is, zet dan `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` in `config.env` op een vrije poort en voer daarna `npm start` uit. Een sonde die u zelf draait, of `probe-2`, heeft een eigen nodig: zie [Synthetische monitoren uitvoeren](/docs/probe/custom-probe#synthetische-monitoren-uitvoeren).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

De chart draait `browser-runner` in de pod van elke sonde. Heeft de pod die container niet, dan staat `probes.<name>.browserRunner.enabled` op `false` in uw Helm-waarden: zet het op `true` en voer daarna `helm upgrade` uit. Een sonde die u zelf draait, heeft een eigen nodig: zie [Synthetische monitoren uitvoeren](/docs/probe/custom-probe#synthetische-monitoren-uitvoeren).
:::

Een sonde ouder dan 18.8 draait de browsers zelf. Werk haar bij, of geef haar Chromium en minstens 512 MiB aan `/dev/shm`.

### Status van sondereplica's

Kopieën van een sonde hebben problemen, dus hun monitoren worden te laat of helemaal niet gecontroleerd. Elk soort probleem is een eigen bevinding: die noemt de kopieën bij hun hostnaam, en de ene instelling voor dat soort. Onder **Sondereplica's** op de pagina **Globale sondes** van OneUptime-gezondheid staat elke kopie van elke verbonden sonde, met haar hostnaam, haar versie, wanneer ze voor het laatst rapporteerde en wat er mis mee is.

- **Weggegooide resultaten**: de sonde kon controleresultaten niet aan OneUptime overdragen. OneUptime startte opnieuw of was onbereikbaar, of antwoordde dat het bezet was terwijl zijn wachtrij vol was, en het log van de sonde zegt welke van de drie. Geen instelling van de sonde brengt ze terug: los dat op en start de sonde daarna opnieuw, want de telling loopt vanaf het moment dat ze startte.
- **Synthetische controles wachten**: ze heeft meer synthetische controles dan ze tegelijk uitvoert. Laat haar er meer uitvoeren, en geef haar het geheugen ervoor: tot 1,5 GiB per controle.
- **Apparaatbevragingen wachten**: ze bevraagt zo veel netwerkapparaten tegelijk als ze mag. Laat haar er meer bevragen, en geef haar de CPU die daarbij past.
- **Tekort aan CPU**: ze hapert, dus haar controles kunnen een time-out krijgen en hun monitoren lijken uitgevallen. Geef haar meer CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Stel deze in `config.env` in voor `probe-1`, of dezelfde met `GLOBAL_PROBE_2_` voor `probe-2`, en voer daarna `npm start` uit:

- Synthetische controles wachten: verhoog `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Zodra die is ingesteld, geeft `npm start` de sonde geen geheugenlimiet, dus heeft de server het geheugen nodig.
- Apparaatbevragingen wachten: verhoog `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Tekort aan CPU: de sondes hebben geen CPU-instelling. Geef de server meer CPU, of verlaag `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Stel deze in uw Helm-waarden in en voer daarna `helm upgrade` uit:

- Synthetische controles wachten: verhoog `probes.<name>.syntheticMonitorMaxConcurrency`, en `probes.<name>.browserRunner.resources.limits.memory` om erbij te passen, ongeveer 1,5 GiB per controle. De sonde voert er zo veel tegelijk uit als in haar geheugenlimiet passen, tot 4: zolang de limiet haar tot minder beperkt, verhoogt u de limiet.
- Apparaatbevragingen wachten: verhoog `probes.<name>.networkDevicePollConcurrency`.
- Tekort aan CPU: verhoog `probes.<name>.resources.requests.cpu`, en de CPU-limiet ervan mee als die er een heeft.
:::

Een sonde die u zelf draait, gebruikt `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` en `PROBE_MONITORING_WORKERS`.

### Klok van de sonde

De klok van een globale sonde week meer dan 30 seconden af van die van OneUptime toen ze zich meldde, met de afwijking die de bevinding noemt. Eenmalige codes die ze maakt voor monitoren die zich ermee aanmelden, kunnen mislukken, en de tijden die ze op haar controles zet, wijken evenveel af. Boven vijf minuten is het een bevinding om op te lossen. Zet tijdsynchronisatie aan, met chrony of systemd-timesyncd, waar de sonde draait.

:::tabs
@tab Docker Compose
De sondes `probe-1` en `probe-2` van OneUptime gebruiken de klok van de server. Controleer die:

```bash
timedatectl status
```

`System clock synchronized: no`: zet tijdsynchronisatie aan, bijvoorbeeld met `sudo timedatectl set-ntp true`.
@tab Kubernetes
De pods van een sonde gebruiken de klok van hun node. Vergelijk die van de sonde met die van de app:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Zet tijdsynchronisatie aan op de node waarvan de klok afwijkt.
:::

### Internettoegang van de sonde

Een globale sonde bereikte het internet en is die toegang daarna kwijtgeraakt. Bij het starten, en elke tien minuten, vraagt ze bekende sites op via HTTPS, via haar eigen proxy-instellingen, en sinds het tijdstip dat de bevinding noemt, heeft ze er geen enkele bereikt. Tot ze ze weer bereikt, houdt ze de resultaten van haar mislukte controles van openbare adressen vast, zodat hun monitoren hun status houden in plaats van elk een incident te openen, en meldt ze haar controles van privéadressen nog wel. Een run van **Monitor testen** wordt nooit vastgehouden. Herstel de weg van de sonde naar het internet: haar firewallregels, haar proxy (`HTTP_PROXY`, `HTTPS_PROXY`), haar DNS-resolver en haar NAT-gateway. Een sonde die de sites sinds het starten niet heeft bereikt, wordt als air-gapped beschouwd, en meldt haar mislukte controles zoals voorheen. Een sonde die u zelf draait, meldt ze allemaal met `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Wilt u elke mislukte controle van een openbaar adres laten melden in plaats van vasthouden terwijl een globale sonde offline is, stel dan bij Docker Compose `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` in (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` voor `probe-2`) en voer `npm start` uit, of stel op Kubernetes `probes.<name>.holdResultsWhenOffline: false` in uw Helm-waarden in en voer `helm upgrade` uit. Zet in een netwerk dat bewust van het internet wordt afgehouden de controle zelf op dezelfde plaatsen uit, met `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` of `probes.<name>.internetAccessCheckEnabled: false`: de sonde vraagt dan geen van deze sites op, en deze bevinding verschijnt niet voor haar.

Het log van de sonde zegt wanneer ze haar toegang verloor, waarom, en wanneer ze het internet weer bereikte:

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

### Overeenstemming tussen sondes

Een globale sonde liet de meeste van haar controles mislukken van monitoren die andere sondes in de afgelopen 10 minuten online zagen, dus ligt de fout eerder bij de weg van deze sonde naar die monitoren dan bij de monitoren. Alleen monitoren die twee of meer sondes controleren, tellen mee. Vergelijk wat deze sonde kan bereiken met wat de andere sondes kunnen: haar firewallregels, proxy, DNS-resolver en routes naar de adressen van die monitoren. Haar log zegt waarom elke controle mislukte:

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

### Een globale sonde rapporteert niet meer

Een globale sonde heeft niet meer gerapporteerd sinds het tijdstip dat de bevinding noemt, terwijl een andere globale sonde nog wel rapporteert. Haar monitoren worden alleen nog door hun andere sondes gecontroleerd, en een monitor die geen andere sonde controleert, wordt helemaal niet gecontroleerd: de bevinding zegt hoeveel van elk. De gebruikelijke oorzaken: haar container of pod is gestopt of start steeds opnieuw, ze kan het adres van OneUptime niet bereiken, of de server kent haar sleutel niet meer. Draait u haar niet meer, verplaats haar monitoren dan met **Monitoren verplaatsen** onder **Instellingen > Globale sondes** naar een andere globale sonde, en verwijder haar daar.

:::tabs
@tab Docker Compose
Kijk of ze draait, en lees waarom ze stopte:

```bash
npm run ps
npm run logs -- probe-1
```

Voer daarna `npm start` uit om haar opnieuw te starten. Gebruik voor de tweede sonde `probe-2`.
@tab Kubernetes
Kijk of ze draait, en lees waarom ze stopte:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Start haar daarna opnieuw met `kubectl rollout restart deploy/my-oneuptime-probe-one`. Elke sonde van `probes` in de Helm-waarden draait als `my-oneuptime-probe-<key>`.
:::

## Adres en certificaten

**Netwerk en domeinen**, onder **OneUptime-gezondheid** in het Admin Dashboard, toont op één pagina wat deze sectie controleert, met de oplossing voor elk onderdeel dat faalt: uw adres geopend zoals bezoekers het openen (de naam, de hostnaam en HTTPS waarmee het OneUptime bereikt, WebSockets, verzoeken van 50 MB, OTLP via gRPC, HSTS en het certificaat dat mensen krijgen), hoe OneUptime de adressen van bezoekers uit elkaar houdt, hoeveel aangepaste domeinen de projecten hebben, hoeveel van hun certificaten niet worden vernieuwd of verlopen, en waarom, en elke dienst buiten de server die de instellingen gebruiken, rechtstreeks bereikt of via uw uitgaande proxy. Het vraagt alleen de hosts die uw instellingen noemen. Het telt de aangepaste domeinen zonder er één te noemen: elk hoort bij zijn project, waarvan de **Inrichtingsstatus** zegt wat er mis is. Het openen van de pagina toont wat de controles het laatst vonden, en voert ze uit wanneer er in de afgelopen dag geen is uitgevoerd; **Opnieuw uitvoeren** voert ze nu uit. **Kopiëren voor support** kopieert alles, en het Ondersteuningspakket bevat hetzelfde in `networkAndDomains`.

### Gedeeld bezoekersadres

Meerdere mensen meldden zich aan vanaf één privé-netwerkadres. OneUptime telt een bezoeker aan de hand van zijn adres, dus telt het hen als één: de mislukte aanmeldingen van de ene persoon kunnen de anderen buitensluiten. Meestal geeft iets vóór OneUptime het elke bezoeker door vanaf een eigen adres. Er hoeft niets te veranderen als deze mensen één computer of één VPN delen.

Een eigen proxy kan het adres van elke bezoeker doorgeven, maar OneUptime kan daarop alleen vertrouwen zolang de proxy de enige toegangsweg is: wie OneUptime buiten de proxy om bereikt, kiest zelf het adres dat OneUptime ziet. Maak de proxy dus eerst de enige toegangsweg, en tel hem daarna mee.

:::tabs
@tab Docker Compose
Zonder eigen proxy is het Docker: dat geeft OneUptime iedereen die via IPv6 binnenkomt door vanaf één adres. Zet IPv6 aan voor het netwerk van OneUptime, zoals [Adressen van bezoekers](/docs/installation/docker-compose#adressen-van-bezoekers) laat zien.

Achter een eigen proxy op deze server publiceert u de poorten van OneUptime alleen op het loopback-adres, zodat bezoekers het alleen via de proxy bereiken. Tel daarna de proxy mee:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` telt uw proxy en de ingress van OneUptime: tel er één bij voor elke verdere proxy die iets toevoegt aan `X-Forwarded-For`, zoals een CDN. Voer daarna `npm start` uit. Staat de proxy op een andere machine, laat dan met uw firewall alleen de proxy de poorten 80 en 443 bereiken. [Uw eigen reverse proxy gebruiken](/docs/installation/docker-compose#uw-eigen-reverse-proxy-gebruiken) beschrijft elke stap. Een load balancer die elke verbinding zelf beëindigt, zoals die van DigitalOcean of Hetzner, voegt geen `X-Forwarded-For` toe: laat hem het PROXY-protocol sturen, en stel `INGRESS_PROXY_PROTOCOL=true` in met zijn adressen in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, zoals [Achter een load balancer die het PROXY-protocol stuurt](/docs/installation/docker-compose#achter-een-load-balancer-die-het-proxy-protocol-stuurt) laat zien.
@tab Kubernetes
Is de gateway-Service van de chart een `LoadBalancer` of `NodePort`, behoud dan het adres van elke bezoeker op weg naar de gateway. Stel dit in uw Helm-waarden in en voer daarna `helm upgrade` uit:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Achter uw eigen ingress controller (`ingress.enabled`) stelt u `externalTrafficPolicy: Local` in plaats daarvan in op de eigen Service van de controller. De chart maakt de Service van de gateway intern, zodat de controller de enige toegangsweg is, en stelt `trustedProxyHops` in voor de class van de controller.

Een load balancer die de verbinding zelf beëindigt, zoals een AWS Classic Load Balancer, toont zijn eigen adres, welk beleid er ook geldt: laat hem het PROXY-protocol sturen, en stel `nginx.proxyProtocol.enabled: true` in met zijn adressen in `nginx.proxyProtocol.trustedAddresses`, zoals [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in de handleiding van de chart laat zien; of zet een ingress controller die het PROXY-protocol leest vóór OneUptime, en laat mensen binnenkomen via de Ingress van de chart. Verhoog `trustedProxyHops` niet om een gedeeld adres te compenseren: voorbij de proxy's waar een bezoeker echt doorheen gaat, leest OneUptime een vermelding die de bezoeker zelf schrijft.
:::

### Live-updates

Pagina's werken zichzelf bij via een verbinding met `/realtime/socket`. Een proxy vóór OneUptime die de headers `Upgrade` en `Connection` niet doorgeeft, stopt WebSockets; een die verbindingen sluit die open blijven, verbreekt ze; een die de long-polling-verzoeken van een pagina over App-servers verspreidt, breekt de terugvaloptie. Had geen van de verbindingen van een hele dag een WebSocket, dan zegt OneUptime dat een proxy ervoor WebSockets blokkeert, met de oplossing voor de proxy die [de adrescontrole](#de-proxy-vóór-oneuptime) het laatst noemde; één WebSocket-verbinding wist de bevinding.

:::tabs
@tab Docker Compose
Uw proxy moet de headers `Upgrade` en `Connection` doorgeven voor `/realtime/socket`, en verbindingen langer dan een minuut openhouden. [Configureer de proxy](/docs/installation/docker-compose#configureer-de-proxy) bevat de instellingen voor Caddy, NGINX en Traefik.
@tab Kubernetes
De gateway van OneUptime geeft WebSockets door. Achter uw eigen ingress controller verhoogt u de lees- en verzendtime-outs ervan tot boven een minuut, en laat u hem WebSockets doorgeven: zie [Live-updates bereiken de browser niet](/docs/installation/kubernetes#live-updates-bereiken-de-browser-niet).
:::

### De proxy vóór OneUptime

`npm run doctor` en `diagnose.sh` laten OneUptime het adres openen dat mensen openen, via wat er ook voor staat, zoals browsers en exporters dat doen. Elk onderdeel dat er niet doorheen komt, is een bevinding, met de regel die u moet wijzigen in de proxy die antwoordde:

- **De hostnaam.** OneUptime houdt zijn eigen adres, statuspagina's en aangepaste domeinen uit elkaar aan de hand van de header `Host`, dus de proxy moet de header doorgeven die de browser stuurde. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** Een proxy die TLS beëindigt, moet `X-Forwarded-Proto: https` sturen, anders schrijft OneUptime `http://`-links en houdt het aanmeldcookies niet op HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live-updates openen een WebSocket op `/realtime/`. Zonder WebSocket vallen pagina's terug op long-polling, wat trager is en vereist dat de verzoeken van elke pagina dezelfde App-server bereiken. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` en `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, onder **Network**.
- **Verzoeken van 50 MB.** OneUptime accepteert verzoeken tot 50 MB: bijlagen, schermafbeeldingen van sondes, batches telemetrie. Nginx weigert meer dan 1 MB, tenzij anders ingesteld: `client_max_body_size 50M;`. ingress-nginx: de annotatie `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP via gRPC.** Er hoeft niets te veranderen, tenzij exporters OTLP via gRPC naar dit adres sturen. Dan moet de proxy HTTP/2 spreken en zijn ingesteld zoals [Via uw eigen proxy](/docs/installation/docker-compose#via-uw-eigen-proxy) beschrijft.

OneUptime herkent de proxy aan zijn antwoorden: de headers `Server` en `Via`, en de foutpagina's. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare en de load balancers van AWS en Google Cloud krijgen elk een eigen regel; elke andere proxy krijgt de regels van de gangbare. De controle stuurt ongeveer 55 MB door de proxy, waarvan OneUptime niets bewaart. Een `HOST` die alleen op de server zelf bestaat, zoals `localhost`, wordt niet gecontroleerd.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Wijzig in uw proxy de regel die een bevinding noemt, laad de proxy opnieuw en voer daarna `npm run doctor` opnieuw uit. [Configureer de proxy](/docs/installation/docker-compose#configureer-de-proxy) bevat configuraties voor Caddy en Nginx die alles doorlaten. Zonder eigen proxy antwoordt de ingress van OneUptime, en die laat alles door.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` voert de controle uit vanuit een app-pod, via wat er ook voor de release staat: [Uw installatie controleren](/docs/installation/kubernetes#uw-installatie-controleren) zegt hoe u het krijgt. De gateway van de chart laat alles door, en een ingress controller van de class `nginx` (`ingress.enabled`) ook, met de annotaties die de chart op zijn Ingress zet. Voeg voor een andere class wat de controller ervan nodig heeft toe aan `ingress.annotations` in uw Helm-waarden, en voer daarna `helm upgrade` en `diagnose.sh` opnieuw uit. Een load balancer of CDN vóór het cluster stelt u in de eigen console daarvan in.
:::

### TLS-certificaat

Het certificaat voor een van de domeinen van OneUptime is verlopen, dus browsers weigeren het. OneUptime vernieuwt de certificaten die het van Let's Encrypt kreeg zelf; mislukt het vernieuwen, dan zijn de gebruikelijke oorzaken een DNS-record dat niet meer naar de server wijst, of poorten 80 en 443 die Let's Encrypt niet kan bereiken.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Laat het DNS-record van het domein naar de server wijzen, open poorten 80 en 443 naar het internet en voer daarna `npm start` uit.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Laat het DNS-record van het domein naar de load balancer van het cluster wijzen, en laat Let's Encrypt poorten 80 en 443 bereiken. Met cert-manager zegt `kubectl describe certificate` waarom het niet werd vernieuwd.
:::

### Certificaten van aangepaste domeinen

OneUptime kan de certificaten van de aangepaste domeinen van sommige projecten niet vernieuwen, door een oorzaak op deze server: poort 80 is gesloten voor het internet, de server kan Let's Encrypt niet bereiken, of zijn Let's Encrypt-account heeft een limiet bereikt. De bevinding verschijnt zodra het vernieuwen een dag lang mislukt en een certificaat minder dan drie weken over heeft, dus er is tijd voordat browsers het domein weigeren. Een domein dat door een eigen oorzaak mislukt, zoals zijn DNS-record, telt niet mee: in plaats daarvan krijgen de projecteigenaren een e-mail.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Open poort 80 voor het internet, in de firewall van de server en bij uw cloudprovider, en laat die OneUptime bereiken: een proxy ervoor moet `/.well-known/acme-challenge/` doorlaten. Laat de server `acme-v02.api.letsencrypt.org` via HTTPS bereiken.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Laat Let's Encrypt poort 80 van de load balancer van het cluster bereiken, en laat een proxy voor OneUptime `/.well-known/acme-challenge/` doorlaten. Laat de pods van OneUptime `acme-v02.api.letsencrypt.org` via HTTPS bereiken.
:::

U hoeft niets te herstarten: OneUptime probeert het vanzelf opnieuw, uiterlijk zes uur na de laatste poging. **Netwerk en domeinen** telt de aangepaste domeinen die nog niet vernieuwd worden, per reden.

### TLS-certificaatverificatie

`NODE_TLS_REJECT_UNAUTHORIZED=0` zet de certificaatcontroles uit voor elke HTTPS-verbinding die OneUptime maakt, dus iedereen op het netwerk kan lezen en wijzigen wat het verstuurt. Vertrouw in plaats daarvan de certificeringsinstantie die uw netwerk gebruikt, met één instelling: [Uw eigen certificeringsinstantie vertrouwen](/docs/self-hosted/private-network-access#uw-eigen-certificeringsinstantie-vertrouwen) beschrijft elke stap.

:::tabs
@tab Docker Compose
Verwijder `NODE_TLS_REJECT_UNAUTHORIZED` uit de `docker-compose.override.yml` die het instelt: `config.env` geeft het, net als `NODE_EXTRA_CA_CERTS`, aan geen enkele container door. Zet het certificaat van uw certificeringsinstantie in een PEM-bestand op de server, en geef dat op met `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Voer daarna `npm start` uit.
@tab Kubernetes
Zet `ssl.skipVerification` op `false`, en verwijder `NODE_TLS_REJECT_UNAUTHORIZED` uit elke `extraEnv`. Geef het certificaat van uw certificeringsinstantie op in `ssl.trustedCaBundle`, dat het koppelt in elke pod die de code van OneUptime draait. Voer daarna `helm upgrade` uit.
:::

### Uw eigen certificeringsinstantie

OneUptime vertrouwt naast de openbare certificeringsinstanties ook de eigen certificeringsinstanties die het krijgt: voor een SMTP-relay, een SSO-provider, een webhook, een gemonitorde site of een proxy die TLS inspecteert. De bevinding zegt dat het bestand ervan niet kon worden gelezen of geen certificaat bevat, zodat OneUptime de servers weigert die ze hebben ondertekend, of dat een ervan binnenkort verloopt of is verlopen.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

De tweede opdracht somt de certificaten op in het bestand dat `TRUSTED_CA_CERTIFICATES_FILE` noemt: voor elk de vervaldatum, daarna het onderwerp. Zet de certificaten van uw certificeringsinstanties als PEM in dat bestand, vernieuwde inbegrepen, en laat iedereen het lezen (`chmod 644`). Herstart daarna OneUptime: `npm stop`, daarna `npm start`. Ook `npm run doctor` controleert het bestand.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

De laatste opdracht somt de certificaten in de bundel op: voor elk de vervaldatum, daarna het onderwerp; zet ze bij `ssl.trustedCaBundle.pem` zelf in `ca.pem`; noem bij een andere sleutel dan `ca.crt` die in plaats van `ca\.crt`. Zet de certificaten van uw certificeringsinstanties als PEM in de bundel, vernieuwde inbegrepen. Voer daarna `helm upgrade` uit, en herstart de pods van OneUptime wanneer de bundel een ConfigMap of Secret van uzelf is: die lezen hem bij het starten.
:::

[Uw eigen certificeringsinstantie vertrouwen](/docs/self-hosted/private-network-access#uw-eigen-certificeringsinstantie-vertrouwen) beschrijft elke stap.

## Instellingen, licentie en berichten

### Omgevingsconfiguratie

Een instelling die OneUptime bij het starten las, heeft een waarde die het niet kan gebruiken, dus viel het terug op de standaardwaarde. De bevinding noemt elke instelling.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Corrigeer de waarde in `config.env`: een getal waar een getal wordt verwacht, `true` of `false` voor een schakelaar. Voer daarna `npm start` uit.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Corrigeer de waarde in uw Helm-waarden en voer daarna `helm upgrade` uit.
:::

### Opstartmigratie

Telkens wanneer OneUptime start, en in elke migrate-Job op Kubernetes, passen zijn opstartmigraties toe wat de omgeving instelt, zoals de LLM-provider van `GLOBAL_LLM_PROVIDER_*`. Een migratie die mislukt, wordt overgeslagen zodat OneUptime toch start, en wat ze toepast, is dan niet toegepast. Haar fout, op de pagina **Migraties** van OneUptime-gezondheid en in het log, noemt wat u moet oplossen, meestal een instelling. De bevinding verdwijnt zodra de migratie zonder fouten draait.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Corrigeer de instelling in `config.env` en voer daarna `npm start` uit: OneUptime voert zijn opstartmigraties uit terwijl het start.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Corrigeer de waarde in uw Helm-waarden en voer `helm upgrade` uit, of start de app-pods opnieuw wanneer er geen waarde verandert: elke pod voert de opstartmigraties uit terwijl hij start.
:::

### Tweefactorauthenticatie voor hoofdbeheerders

Een hoofdbeheerder kan elke instelling van deze server wijzigen en elk project en elke gebruiker beheren, dus een gestolen wachtwoord zou genoeg zijn om de server over te nemen. De bevinding noemt elke hoofdbeheerder die zich met alleen een wachtwoord aanmeldt. Elk van hen schakelt tweefactorauthenticatie in op het eigen profiel in het Dashboard, zoals [Tweefactorauthenticatie aanzetten](/docs/introduction/your-account#tweefactorauthenticatie-aanzetten) laat zien. Of zet **Tweefactorauthenticatie verplichten voor elke hoofdbeheerder** aan in **Admin Dashboard > Instellingen > Authenticatie**: elk van hen stelt dan bij de volgende aanmelding een authenticator-app of een beveiligingssleutel in. Tot ze dat allemaal hebben gedaan, noemt de bevinding niemand: ze zegt hoeveel er nog over zijn, en u hoeft niets te doen. Hoofdbeheerders van wie het account door single sign-on is aangemaakt, worden overgeslagen: hun identiteitsprovider vraagt om de tweede factor.

:::tabs
@tab Docker Compose
`npm run doctor` noemt de hoofdbeheerders die zich nog met alleen een wachtwoord aanmelden. Voer het opnieuw uit zodra zij tweefactorauthenticatie hebben aangezet:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` noemt de hoofdbeheerders die zich nog met alleen een wachtwoord aanmelden. Voer het opnieuw uit zodra zij tweefactorauthenticatie hebben aangezet:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise-licentie

De Enterprise-licentie is verlopen of niet geldig, dus de functies van de Enterprise Edition zijn beperkt. Open **Instellingen > Licentie** in het Admin Dashboard om die te bekijken, en vernieuw of vervang die daar. De Community-functies blijven werken.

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

### Berichtenkanaal

Meldingen via een van de berichtenkanalen van de server, zoals WhatsApp of Telegram, mislukken, met de fout die de bevinding noemt. Controleer de inloggegevens van het kanaal op de pagina ervan onder **Instellingen** in het Admin Dashboard, en verstuur daar een testbericht.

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

### Aangepast kanaal

Oproepen via een van de aangepaste kanalen van de server zijn niet meer aangekomen sinds het tijdstip dat de bevinding noemt. De **Status** van het kanaal, op **Instellingen > Aangepaste kanalen** in het Admin Dashboard, zegt waarom: de status waarmee de dienst ervan antwoordde, of dat de dienst niet op tijd antwoordde, de verbinding weigerde, een hostnaam heeft die niet wordt gevonden, of een TLS-certificaat dat OneUptime weigert. Herstel de dienst en kies daar daarna **Test verzenden**: de volgende oproep of test die aankomt, wist de bevinding. Zie [Wanneer een kanaal niet meer aflevert](/docs/self-hosted/custom-notification-channels#wanneer-een-kanaal-niet-meer-aflevert).

Om te zien of OneUptime de dienst bereikt, vraagt u die op vanaf de eigen server van OneUptime. Elke HTTP-status, zelfs een foutstatus, betekent dat het lukt; anders zegt de fout waarom niet:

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

### Slack en Microsoft Teams

De instellingen van de Slack- en Microsoft Teams-apps zijn die van de server, dus wanneer een ervan niet meer werkt, stopt die in alle projecten tegelijk. Elke bevinding zegt wat er mis is, met de oplossing, en linkt naar de handleiding van haar app: [Slack](/docs/self-hosted/slack-integration#wanneer-oneuptime-gezondheid-zegt-dat-de-slack-app-niet-werkt) of [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#wanneer-oneuptime-gezondheid-zegt-dat-de-microsoft-teams-app-niet-werkt). Kopieer de waarden opnieuw van de pagina van uw Slack-app op api.slack.com, of van de app-registratie in de Azure-portal, en stel ze daarna in:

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

Voer daarna `npm start` uit.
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

Voer daarna `helm upgrade` uit.
:::

### Storingsmeldingen bereiken niemand

Wanneer de e-mail van deze server niet meer werkt, kan OneUptime de hoofdbeheerders niet per e-mail inlichten. Het licht hen in met een pushmelding, op elk apparaat waarop ze zich bij de OneUptime-app hebben aangemeld, of met een sms naar het nummer dat is opgegeven op de kaart **Storingsmeldingen** onder **OneUptime-gezondheid** in het Admin Dashboard. De bevinding zegt dat geen van beide iemand zou bereiken: geen hoofdbeheerder heeft een apparaat waar pushmeldingen aankomen, en er is geen nummer om naar te sms'en. Meld u als hoofdbeheerder aan bij de OneUptime-app, of geef op die kaart een nummer op om naar te sms'en; dat gaat via de eigen sms-instellingen van de server. Kies daar daarna **Test verzenden**: die zegt wat elke weg opleverde. Zie [Bericht krijgen als e-mail of de sondes stoppen](/docs/emails/email-providers#bericht-krijgen-als-e-mail-of-de-sondes-stoppen).

:::tabs
@tab Docker Compose
`npm run doctor` meldt het tot een pushmelding of sms een hoofdbeheerder zou bereiken:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` meldt het tot een pushmelding of sms een hoofdbeheerder zou bereiken:

```bash
helm test my-oneuptime --logs
```
:::

### Mislukte bereikbaarheidsoproepen

Bereikbaarheidsoproepen konden het afgelopen uur niet worden bezorgd, over alle projecten heen: de bevinding zegt hoeveel, en met welke codes de providers antwoordden. **Bezorging**, onder **OneUptime-gezondheid** in het Admin Dashboard, somt elke code op met wat die betekent, hoeveel projecten die raakt, en of die oproepen via de instellingen van de server gingen of via de eigen instellingen van een project. Herstel de instellingen of het provideraccount dat de code noemt: die van de server op hun pagina onder **Instellingen** in het Admin Dashboard, en het eigen Twilio-account, de eigen SMTP-server of de eigen workspaceverbinding van een project in dat project. Elk bericht, en wat de provider antwoordde, staat in de [meldingslogboeken](/docs/notifications/notification-logs) van het project.

De bevinding verdwijnt een uur nadat de fouten stoppen:

:::tabs
@tab Docker Compose
`npm run doctor` toont haar tot dan:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` toont haar tot dan:

```bash
helm test my-oneuptime --logs
```
:::

### Bereikbaarheidsbeleid dat niet start

Uitvoeringen van bereikbaarheidsbeleid konden het afgelopen uur niet worden gestart, dus riepen ze niemand op: de bevinding zegt hoeveel. Een uitvoering start bijvoorbeeld niet wanneer de database een time-out geeft, of wanneer het beleid ervan kort daarvoor is verwijderd. Het log noemt bij elke uitvoering het beleid, het incident, de waarschuwing of de episode waarvoor ze was, en waarom, op een regel met `could not be started`. Het bereikbaarheidstabblad van dat record toont de uitvoeringen die wel startten: roep iedereen die er verder nodig is handmatig op. De bevinding verdwijnt een uur na de laatste uitvoering die niet startte.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Lees ook `npm run logs -- worker` wanneer de containers `worker` draaien.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Lees met `worker.enabled` ook `kubectl logs deploy/my-oneuptime-worker`.
:::

### E-mailbounces en spamklachten

De eigen maildienst van de server meldde dat te veel van de e-mails die de server de afgelopen 24 uur verstuurde definitief zijn gebounced, of als spam zijn gemarkeerd: zie [Bounces en spamklachten lezen](/docs/emails/email-providers#bounces-en-spamklachten-lezen). Maildiensten beoordelen een account waarvan het bouncepercentage 5% bereikt of het klachtpercentage boven 0,1% komt, en Amazon SES kan er een pauzeren bij 10% of 0,5%: dan mislukt elke e-mail die de server verstuurt. Beide percentages staan op de kaart **Bounces en spamklachten**, op **Instellingen > Meldingen > E-mails** in het Admin Dashboard.

- Bounces: **Adressen die de mailserver weigerde**, op dezelfde pagina, somt elk adres op dat een bounce gaf, en het **E-maillogboek** van elk project markeert de e-mails met een bounce. Haal die adressen weg bij de abonnees van statuspagina's en de meldingsmethoden.
- Spamklachten: stuur e-mails van statuspagina's alleen naar abonnees die erom hebben gevraagd, en zorg dat afmelden altijd met één klik kan.

De percentages tellen alleen de gebeurtenissen die de server aannam. Een aanroep die hij weigerde, en een gebeurtenis die hij niet kon opslaan, staan in het log van de app:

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

## Gezien vanaf de host en vanuit het cluster

OneUptime controleert zichzelf van binnenuit, dus het kan niet zien dat een eigen container steeds opnieuw start, dat de schijf van de server volloopt of dat een pod nooit start. De geplande doctor controleert die van buitenaf, en meldt wat hij vindt aan OneUptime-gezondheid: onder **Gezien vanaf de host** bij Docker Compose, en **Gezien vanuit het cluster** bij Kubernetes, elk met het tijdstip van zijn laatste rapport. Een bevinding om op te lossen wordt één keer aan de hoofdbeheerders gemeld, zoals de eigen bevindingen van OneUptime. Een rapport bevat de woorden en de oplossing van elke bevinding, en nooit een logregel of een instelling.

- Bij Docker Compose plant `npm start` elke 15 minuten `npm run doctor -- --report` in, met een systemd-timer, of met een cron-regel waar het systemd niet kan gebruiken. `DOCTOR_SCHEDULE` in `config.env` zegt hoe vaak: `5m`, `10m`, `15m`, `30m` of `1h`, of `off`.
- Bij Kubernetes voert de doctor-CronJob van de Helm-chart elke 15 minuten `diagnose.sh` uit in de namespace van OneUptime. Zijn rol leest daar de pods, events, Jobs, Deployments, volume claims en autoscalers van OneUptime, en geen secret, geen log en geen shell. `doctor.schedule.everyMinutes` in uw Helm-waarden zegt hoe vaak, en `doctor.schedule.enabled: false` zet hem uit.

### Gezien vanaf de host of vanuit het cluster

Elke bevinding geeft wat de doctor vond, en de oplossing. Een controle die niet kon worden uitgevoerd, staat eronder, met de reden en wat eraan te doen is. Kon de doctor niets controleren, dan is dat de bevinding, met de reden en wat hij nodig heeft. Voer de doctor uit om elk ervan volledig te zien:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Los op wat hij zegt. Het volgende rapport laat weg wat is opgelost, en de bevinding verdwijnt.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Los op wat hij zegt. Het volgende rapport van de CronJob laat weg wat is opgelost, en de bevinding verdwijnt.
:::

### Geen rapport van de geplande doctor

OneUptime-gezondheid meldt het wanneer er gedurende twee keer het schema geen rapport kwam: wat alleen de host of het cluster ziet, wordt pas weer gecontroleerd wanneer er een komt.

:::tabs
@tab Docker Compose
Kijk of het schema draait, en waarom een run niet rapporteerde:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Zonder systemd toont `crontab -l` de regel ervan, of `/etc/cron.d/oneuptime-doctor` als root. `npm start` zet het schema terug. Om het te stoppen, stelt u `DOCTOR_SCHEDULE=off` in `config.env` in en voert u `npm start` uit.
@tab Kubernetes
Bekijk de laatste runs van de CronJob, en lees het log van een ervan:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Een mislukte Job zegt waarom in zijn log. Terwijl OneUptime wordt geïnstalleerd of bijgewerkt, eindigt een run die het nog niet gereed aantreft zonder fout, en de volgende run controleert opnieuw. Kubernetes verwijdert een mislukte Job een dag nadat hij is geëindigd.

Om hem te stoppen, stelt u `doctor.schedule.enabled` in op `false` in uw Helm-waarden en voert u `helm upgrade` uit. OneUptime-gezondheid wacht 7 dagen na het laatste rapport niet langer op zijn rapporten.
:::

## Controles die niet konden worden uitgevoerd

OneUptime zegt het wanneer het niet kon lezen wat het controleert, in plaats van het gezond te noemen: de klokken van zijn datastores, of het telemetrie weigert, of `ENCRYPTION_SECRET` de sleutel is waarmee de database is versleuteld. De reden staat in het log van de app, op een regel die `AdminHealth` noemt. Meestal antwoordde een datastore niet: los die bevinding eerst op. Kies daarna **Opnieuw controleren**.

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

## Bevindingen met een eigen handleiding

Deze bevindingen linken naar de handleiding die ze behandelt, voor Docker Compose en Kubernetes:

| Bevinding | Handleiding |
| --- | --- |
| Databasemigraties die mislukten of nog lopen, en een upgrade die stopte | [De migraties opnieuw uitvoeren](/docs/installation/upgrading#de-migraties-opnieuw-uitvoeren) |
| Achtergrondtaken, wachtrij-workers, geplande taken en de eigen controles van OneUptime | [Wanneer geen server de wachtrijen afwerkt](/docs/self-hosted/architecture#wanneer-geen-server-de-wachtrijen-afwerkt) |
| Achtergrondtaken die blijven mislukken | [Wanneer achtergrondtaken blijven mislukken](/docs/self-hosted/architecture#wanneer-achtergrondtaken-blijven-mislukken) |
| Geplande taken die niet draaien, blijven mislukken of worden overgeslagen | [Wanneer een geplande taak stopt of blijft mislukken](/docs/self-hosted/architecture#wanneer-een-geplande-taak-stopt-of-blijft-mislukken) |
| Herstarts van processen, geheugen, event loop en ontbrekende processen | [Wanneer een proces steeds opnieuw start](/docs/self-hosted/architecture#wanneer-een-proces-steeds-opnieuw-start) |
| Gemengde versies, instellingen die per pod verschillen, en de versie van een globale sonde | [Wanneer delen van OneUptime verschillende versies of instellingen draaien](/docs/self-hosted/architecture#wanneer-delen-van-oneuptime-verschillende-versies-of-instellingen-draaien) |
| Globale Runners | [Wanneer een globale Runner geen heartbeats meer stuurt](/docs/runbooks/agents#wanneer-een-globale-runner-geen-heartbeats-meer-stuurt) |
| Door ClickHouse geweigerde inserts, alleen-lezen tabellen, Keeper en gedistribueerde inserts | [Wanneer ClickHouse telemetrie weigert](/docs/self-hosted/clickhouse-disk#wanneer-clickhouse-telemetrie-weigert) |
| Telemetrie voorbij de bewaartermijn | [Telemetrie voorbij de bewaartermijn](/docs/self-hosted/clickhouse-disk#telemetrie-voorbij-de-bewaartermijn) |
| ClickHouse-schijf die volgens de voorspelling volloopt | [Wanneer de schijf volloopt](/docs/self-hosted/clickhouse-disk#wanneer-de-schijf-volloopt) |
| Heartbeat | [OneUptime van buitenaf bewaken](/docs/installation/docker-compose#oneuptime-van-buitenaf-bewaken), op [Kubernetes](/docs/installation/kubernetes#oneuptime-van-buitenaf-bewaken) |
| Geen gegevens ontvangen, en verloren telemetrie | [Als OneUptime geen gegevens ontvangt](/docs/monitor/when-oneuptime-is-not-receiving) |
| Globale sondes die achterlopen, en de planning van sondes | [Een sonde loopt achter](/docs/probe/custom-probe#een-sonde-loopt-achter) |
| Adres, en het certificaat dat mensen daar krijgen | [HTTPS inschakelen](/docs/installation/self-hosting-guide#https-inschakelen) |
| DNS en netwerk | [Andere uitgaande verbindingen](/docs/self-hosted/private-network-access#andere-uitgaande-verbindingen) |
| Versleutelingsgeheim | [Wanneer ENCRYPTION_SECRET niet overeenkomt met de database](/docs/self-hosted/secrets#wanneer-encryption_secret-niet-overeenkomt-met-de-database), en [ENCRYPTION_SECRET roteren](/docs/self-hosted/secrets#encryption_secret-roteren) voor het geheim dat OneUptime meeleverde |
| Registratie van globale sondes | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Clustersleutel | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Wachtwoorden van datastores | [Wachtwoorden van datastores](/docs/self-hosted/secrets#wachtwoorden-van-datastores) |
| Inkomende e-mail | [Stel OneUptime in](/docs/self-hosted/sendgrid-inbound-email#stel-oneuptime-in) |
| Geweigerde Twilio-callbacks | [Configureer netwerktoegang](/docs/self-hosted/twilio-integration#3-configureer-netwerktoegang) |
| Twilio-callbacks die deze server niet bereiken | [Callbacks publiceren vanuit een privé-installatie](/docs/self-hosted/twilio-integration#callbacks-publiceren-vanuit-een-privé-installatie) |
| Helm-chart, op Kubernetes | [Waarvoor de chart waarschuwt](/docs/installation/kubernetes#waarvoor-de-chart-waarschuwt) |
| Schrijfacties van telemetrie | [Instellingen waarvan de standaardwaarde is gewijzigd](/docs/installation/upgrading#instellingen-waarvan-de-standaardwaarde-is-gewijzigd) |
| Versie, een upgrade die bezig is, en een database die een nieuwere versie heeft gemigreerd | [Upgraden](/docs/installation/upgrading), bij de zelfstandige snelstart [De snelstart bijwerken](/docs/installation/docker-compose#de-snelstart-bijwerken) |
| Versies van datastores: ouder dan waarop OneUptime draait, aan het einde van hun levensduur, of nieuwer dan waarop OneUptime is getest | [Versies van de datastores](/docs/installation/upgrading#versies-van-de-datastores) |
