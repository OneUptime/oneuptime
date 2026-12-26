# OneUptime verhuizen

Verhuis een zelf gehoste OneUptime, met zijn gebruikers, monitors, incidenten, opgeslagen inloggegevens en sondes, naar een nieuwe Docker Compose-server, van Docker Compose naar Kubernetes, naar een nieuw Kubernetes-cluster, of van de meegeleverde PostgreSQL naar een PostgreSQL die uw cloudprovider draait. De opdrachten zijn die van OneUptime 18.4, de scripts ervan en de Helm-chart ervan.

:::cards
- [Voordat u verhuist](#voordat-u-verhuist): De volgorde die elke verhuizing aanhoudt, en waarom.
- [Van Docker Compose naar Docker Compose](#van-docker-compose-naar-docker-compose): Dezelfde installatie op een nieuwe server.
- [Van Docker Compose naar Kubernetes](#van-docker-compose-naar-kubernetes): Van `config.env` naar de Helm-chart.
- [Van Kubernetes naar Kubernetes](#van-kubernetes-naar-kubernetes): Een release op een nieuw cluster.
- [Naar een beheerde PostgreSQL](#naar-een-beheerde-postgresql): Amazon RDS, Cloud SQL of Azure Database for PostgreSQL in plaats van de meegeleverde.
- [Instellingen en chartwaarden](#instellingen-en-chartwaarden): Welke waarde van de chart elke instelling in `config.env` wordt.
:::

## Voordat u verhuist

Elke verhuizing zet dezelfde stappen, in deze volgorde:

1. **Eerst de sleutels.** Geef de nieuwe installatie de `ENCRYPTION_SECRET` en de andere sleutels van de oude voordat ze voor het eerst start. OneUptime versleutelt de inloggegevens die het opslaat met `ENCRYPTION_SECRET`, en start niet op een database die met een andere sleutel is versleuteld. PostgreSQL neemt zijn wachtwoord alleen over wanneer het zijn database aanmaakt, en een sonde houdt haar monitors alleen met haar eigen sleutel.
2. **Dezelfde versie op beide.** Werk eerst de oude installatie bij en installeer daarna die versie op de nieuwe. Een back-up is ook op een nieuwere versie terug te zetten, maar een verhuizing en een upgrade tegelijk geven twee mogelijke oorzaken voor één probleem.
3. **Een back-up maken terwijl OneUptime gestopt is.** Stop OneUptime, laat de databases draaien en maak er een back-up van: na de back-up wordt er niets meer geschreven.
4. **Terugzetten in een lege database.** Op de database van de nieuwe installatie is OneUptime nog nooit gestart.
5. **ClickHouse verhuizen, of starten zonder uw telemetrie.** ClickHouse bevat uw logs, traces en metrics. Zijn eigen `BACKUP` en `RESTORE` verhuizen ze. Slaat u beide over, dan start de nieuwe installatie zonder.
6. **Starten en controleren.** OneUptime start alleen wanneer `ENCRYPTION_SECRET` de sleutel is waarmee de gegevens zijn versleuteld. Meld u aan, zoek uw monitors op en open **OneUptime-gezondheid** in het Admin Dashboard: die noemt niets om op te lossen.
7. **DNS omzetten en uw sondes naar de nieuwe installatie laten wijzen.** Houd de oude gestopt: twee installaties met dezelfde gegevens roepen allebei uw team op.

Waar een Valkey draait, zoals op Kubernetes, bevat die caches, tellers, locks en de workflowgoedkeuringen waarop nog niemand heeft geantwoord, en daaruit verhuist niets: laat die goedkeuringen eerst beantwoorden. Zonder een Valkey, zoals op Docker Compose, staan de goedkeuringen in PostgreSQL en verhuizen ze mee. Bewaar de oude installatie, haar volumes en haar back-ups totdat de nieuwe een paar dagen naar verwachting heeft gedraaid.

Bij de Enterprise Edition zijn de back-ups die het Admin Dashboard maakt op de nieuwe installatie terug te zetten, op Docker Compose of op Kubernetes, dus verhuizen ze ook een installatie van Docker Compose naar de Helm-chart: zie [Naar een nieuwe server verhuizen](/docs/installation/backups#naar-een-nieuwe-server-verhuizen). De eerste stap daarvan is de eerste stap van deze pagina: de sleutels.

## Van Docker Compose naar Docker Compose

Voer elke opdracht uit in de map `oneuptime` van de server die de stap noemt.

:::steps
### config.env naar de nieuwe server kopiëren

Clone op de nieuwe server de release-branch, zoals [OneUptime installeren](/docs/installation/docker-compose#oneuptime-installeren) doet, en kopieer de `config.env` van de oude server naar de nieuwe map. Zet het adres en de map van uw oude server in plaats van `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Voer `npm start` nog niet uit: de eerste start maakt de databases aan, met de wachtwoorden uit `config.env`. Laat `HOST` zoals het is: links in e-mails, statuspagina's, sondes en agents gebruiken het allemaal. Een sleutel die OneUptime uit een bestand leest (zie [Geheimen uit bestanden lezen](/docs/self-hosted/hardening#geheimen-uit-bestanden-lezen)), staat niet in `config.env`: kopieer dat bestand en uw `docker-compose.override.yml` ook, naar dezelfde paden.

### De oude server bijwerken

Werk de oude server bij naar de nieuwste release, zoals [OneUptime bijwerken](/docs/installation/docker-compose#oneuptime-bijwerken) zegt, zodat beide dezelfde versie draaien:

```bash
git checkout release
npm run update
```

Controleer daarna of de versie die de oude server draait, de versie is die in de nieuwe map staat:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Voer de eerste regel waar dan ook uit, met uw adres, en de tweede in de map `oneuptime` van de nieuwe server.

### De oude server stoppen en er een back-up van maken

Stop OneUptime op de oude server, start alleen PostgreSQL en ClickHouse, en maak er een back-up van:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` schrijft de back-up van PostgreSQL naar `Backups/db-<date>T<time>Z-v<version>.backup`, en laat ClickHouse zijn eigen back-up, `move`, in zijn volume schrijven. De laatste regel kopieert die naar de map `move-clickhouse`. De back-up van ClickHouse heeft twee keer zoveel ruimte nodig als zijn gegevens: in zijn volume, en in `move-clickhouse`. Wilt u uw telemetrie achterlaten, voer dan alleen `npm run backup` uit en sla [ClickHouse op de nieuwe server terugzetten](#clickhouse-op-de-nieuwe-server-terugzetten) over.

Stop daarna ook de databases van de oude server:

```bash
npm stop
```

### De back-ups naar de nieuwe server kopiëren

Vanaf de oude server:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### De databases van de nieuwe server starten

Start op de nieuwe server alleen PostgreSQL en ClickHouse. PostgreSQL maakt zijn database aan met het wachtwoord uit `config.env`, en de database is leeg:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### ClickHouse op de nieuwe server terugzetten

Kopieer de back-up van ClickHouse naar zijn volume, maak ClickHouse er eigenaar van en zet hem terug:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

De laatste regel toont de ID van het terugzetten en `RESTORED`. `oneuptime` is `CLICKHOUSE_DATABASE` in `config.env`: zet de uwe op die plaats als u die hebt gewijzigd. ClickHouse komt vóór PostgreSQL omdat OneUptime start zodra PostgreSQL is teruggezet, met de `npm start` hieronder.

### PostgreSQL op de nieuwe server terugzetten

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` controleert of `ENCRYPTION_SECRET` de sleutel is waarmee de back-up is versleuteld, en stopt als dat niet zo is. Het zet de back-up terug in een nieuwe database, brengt die naar deze versie en zet die in de plaats van de lege. `--no-safety-backup` slaat een back-up van de lege database over. OneUptime draaide niet, dus laat het terugzetten het starten over aan `npm start`, dat eindigt met **OneUptime is up!** Zie [Back-up en herstel](/docs/installation/docker-compose#back-up-en-herstel) voor wat het terugzetten bij elke stap doet.

### De nieuwe server controleren

OneUptime is gestart, dus `ENCRYPTION_SECRET` is de sleutel waarmee uw gegevens zijn versleuteld: OneUptime start niet op een database die met een andere sleutel is versleuteld. Meld u aan met een account van de oude server, en zoek uw projecten, monitors en incidenten op. In het Admin Dashboard noemt **OneUptime-gezondheid** niets om op te lossen. Verwijder daarna de kopieën van de back-up van ClickHouse, op beide servers:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

Op de oude server staat `move` in het volume `clickhouse`, dat blijft zoals het is totdat u het volume verwijdert.

### DNS naar de nieuwe server laten wijzen

Laat het DNS-record van `HOST` naar de nieuwe server wijzen. De sonde en de Runner van de nieuwe server draaien met de oude sleutels, dus het zijn die van de oude server, met monitors en al. Sondes, agents en collectors die u elders draait, maken verbinding met `HOST` en volgen het DNS-record. Houd de oude server gestopt, met zijn volumes, totdat de nieuwe een paar dagen naar verwachting heeft gedraaid.
:::

## Van Docker Compose naar Kubernetes

`npm run export-helm-values` zet `config.env` om in de waarden van de Helm-chart, en de gegevens verhuizen als back-ups. Stel eerst deze in, op de computer waarop u `helm` en `kubectl` uitvoert:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### config.env naar Helm-waarden exporteren

Op de Docker Compose-server, in de map `oneuptime`:

```bash
npm run export-helm-values
```

Het schrijft `oneuptime-values.yaml`: de waarden van de chart voor elke instelling die `config.env` heeft gewijzigd ten opzichte van `config.example.env`, en altijd voor het adres, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, de sleutels van de sonde en de Runner en de databasewachtwoorden. Een instelling die OneUptime leest en waarvoor de chart geen eigen waarde heeft, gaat naar `extraEnv`. Het toont de waarde die elke instelling is geworden, en noemt elke instelling die het niet heeft meegenomen, met de reden: lees die lijst. Het bestand bevat uw sleutels, dus bewaar het net zo veilig als `config.env`. Kopieer het naar de computer waarop u `helm` uitvoert.

Een instelling die nog op een standaardwaarde staat die een oudere `config.example.env` meeleverde, zoals `VAPID_SUBJECT=mailto:support@oneuptime.com`, heeft u niet zelf gekozen. Als `npm run update` die standaardwaarde zelf wijzigt, laat de export de instelling over aan de standaardwaarde van de chart. Als `npm run update` de keuze aan u laat, neemt de export haar mee. In beide gevallen noemt de export de instelling en zegt waarom. Een instelling die `ONEUPTIME_KEEP_OLD_DEFAULTS` noemt, wordt als de uwe meegenomen.

Een eigen PostgreSQL, ClickHouse of Valkey, genoemd door `DATABASE_HOST`, `CLICKHOUSE_HOST` of `VALKEY_HOST`, gaat naar `externalPostgres`, `externalClickhouse` of `externalValkey`, en die van de chart zelf wordt uitgezet. Uw gegevens staan daar al: sla de back-up en het terugzetten ervan hieronder over.

### De chart in dezelfde versie installeren

Zoek de versie op die de Docker Compose-server draait, en installeer daarna de chart van die versie, met de eigen pods van OneUptime voorlopig uit: `deployment.disableDeployments` start alleen PostgreSQL, ClickHouse en Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Voeg `-f values.yaml` toe met wat het cluster nodig heeft en Docker Compose niet, zoals de ingress: zie [De chart installeren](/docs/installation/kubernetes#de-chart-installeren). Wacht tot `kubectl get pods -n $NAMESPACE` de pods van PostgreSQL, ClickHouse en Valkey als `Running` toont.

### Docker Compose stoppen en er een back-up van maken

Stop OneUptime op de Docker Compose-server, start alleen PostgreSQL en ClickHouse, en maak er een back-up van:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Kopieer `Backups/db-<date>T<time>Z-v<version>.backup` en de map `move-clickhouse` naar de computer waarop u `kubectl` uitvoert. Wilt u uw telemetrie achterlaten, voer dan alleen `npm run backup` uit en sla [ClickHouse op Kubernetes terugzetten](#clickhouse-op-kubernetes-terugzetten) over.

### PostgreSQL op Kubernetes terugzetten

Kopieer de back-up naar de PostgreSQL-pod en controleer of de database leeg is:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Het toont `0`: OneUptime is er nog niet op gestart. Zet de back-up erin terug, met de vlaggen die `npm run restore` gebruikt, en verwijder daarna de kopie:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` is de database van de chart, `postgresql.auth.database`, waarnaar een eigen `DATABASE_NAME` is geëxporteerd. Deze stappen zijn voor de eigen PostgreSQL van de chart. Voor CloudNativePG verhuist u eerst naar die van de chart, en volgt u daarna [Migreren naar CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### ClickHouse op Kubernetes terugzetten

Kopieer de back-up van ClickHouse naar zijn pod, maak ClickHouse er eigenaar van, zet hem terug en verwijder daarna de kopie:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Het terugzetten toont zijn id en `RESTORED`. Deze stappen zijn voor de eigen ClickHouse van de chart, die zijn gegevens op het volume van de pod bewaart: daarop is naast de gegevens ruimte nodig voor de back-up.

### OneUptime op Kubernetes starten

Upgrade de release zonder `deployment.disableDeployments`, met dezelfde versie en dezelfde waardenbestanden:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

De migratie-Job draait eerst, zonder iets te doen op gegevens van deze versie, en daarna starten de pods van OneUptime. Zodra `kubectl get pods -n $NAMESPACE` elke pod als `Running` en gereed toont, vraagt `helm test $RELEASE -n $NAMESPACE --logs` OneUptime wat er mis is met zichzelf. Meld u aan met een account van de Docker Compose-server, zoek uw monitors op en open **OneUptime-gezondheid** in het Admin Dashboard.

### DNS naar het cluster laten wijzen

Laat het DNS-record van `HOST` naar de ingress van het cluster wijzen. De sonde van de chart, `probes.one`, heeft `GLOBAL_PROBE_1_KEY` als sleutel: ze is de `probe-1` van de Docker Compose-server, met monitors en al. Houd de Docker Compose-server gestopt, met zijn volumes, totdat het cluster een paar dagen naar verwachting heeft gedraaid.
:::

## Van Kubernetes naar Kubernetes

Voer elke opdracht met `kubectl` en `helm` uit op het cluster dat de stap noemt: `kubectl config use-context` schakelt voor beide over. Stel eerst deze in:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### De waarden en sleutels kopiëren

Sla op het oude cluster de waarden van de release op, en toon de sleutels en wachtwoorden die de chart heeft gemaakt:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Zet elke sleutel die het toont in `values.yaml`, onder zijn naam in de chart:

| Getoond als | In te stellen als |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Sleutels die u in eigen Secrets bewaart, genoemd door de waarden `existingSecret` of `externalSecrets`, blijven daar: maak die Secrets ook op het nieuwe cluster aan. `values.yaml` bevat nu uw sleutels: bewaar het net zo veilig als die.

### Dezelfde versie op het nieuwe cluster installeren

`helm list -n $NAMESPACE` op het oude cluster toont de chart die de release draait, zoals `oneuptime-18.4.0`. Installeer die versie op het nieuwe cluster, met de eigen pods van OneUptime voorlopig uit:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Het oude cluster stoppen en er een back-up van maken

Stop op het oude cluster de pods van OneUptime, terwijl de databases blijven draaien:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Maak een dump van PostgreSQL in zijn pod, kopieer de dump eruit en controleer of de kopie gelijk is:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Laat daarna ClickHouse een back-up van zichzelf maken, en kopieer die eruit:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

De `BACKUP` toont zijn id en `BACKUP_CREATED`. Wilt u uw telemetrie achterlaten, sla hem dan over.

### Terugzetten op het nieuwe cluster

Zet op het nieuwe cluster PostgreSQL en ClickHouse terug met de opdrachten van [PostgreSQL op Kubernetes terugzetten](#postgresql-op-kubernetes-terugzetten) en [ClickHouse op Kubernetes terugzetten](#clickhouse-op-kubernetes-terugzetten), met `DUMP=oneuptime-move.dump`.

### OneUptime op het nieuwe cluster starten

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Controleer het zoals in [OneUptime op Kubernetes starten](#oneuptime-op-kubernetes-starten).

### DNS naar het nieuwe cluster laten wijzen

Laat het DNS-record van `HOST` naar de ingress van het nieuwe cluster wijzen. De sondes hebben hun oude sleutels, dus het zijn die van het oude cluster, met monitors en al. Houd de oude release gestopt, met de volumes ervan, totdat het nieuwe cluster een paar dagen naar verwachting heeft gedraaid.
:::

## Naar een beheerde PostgreSQL

Verhuis de PostgreSQL van OneUptime naar een PostgreSQL die uw cloudprovider draait, zoals Amazon RDS, Google Cloud SQL of Azure Database for PostgreSQL. OneUptime, ClickHouse en de sleutels blijven waar ze zijn.

:::steps
### De database aanmaken

Maak op de beheerde PostgreSQL een gebruiker voor OneUptime aan, en een database waarvan die gebruiker eigenaar is. De gebruiker mag ook databases aanmaken: `npm run restore` zet terug in een nieuwe database en geeft die daarna een andere naam.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Gebruik bij Docker Compose de hoofdversie die uw installatie draait, `POSTGRES_VERSION` in `config.env` (17 bij een nieuwe installatie, 15 als die niet is ingesteld): `npm run backup` maakt dumps met de `pg_dump` van die versie, die geen nieuwere server kan dumpen.

### OneUptime stoppen en een back-up van PostgreSQL maken

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Stop de pods van OneUptime en maak een dump van PostgreSQL in zijn pod, zoals [Het oude cluster stoppen en er een back-up van maken](#het-oude-cluster-stoppen-en-er-een-back-up-van-maken) doet, zonder de dump eruit te kopiëren. `VERSION` is de chartversie die de release draait, die `helm list -n $NAMESPACE` toont.
:::

### OneUptime naar de beheerde PostgreSQL laten wijzen

:::tabs
@tab Docker Compose
Stel deze in `config.env` in, met het adres van uw database. De instellingen `DATABASE_BACKUP_*` richten de nachtelijke back-up op die database, en de instellingen `DATABASE_RESTORE_*` bepalen waarin de volgende stap terugzet:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

Vraagt uw provider om TLS, stel dan `DATABASE_SSL_ENABLED=true` en `DATABASE_SSL_REJECT_UNAUTHORIZED=true` in, zodat OneUptime het certificaat van de database controleert. Zet de CA die het heeft ondertekend in `DATABASE_SSL_CA`, tenzij een publieke CA dat deed, zoals bij Azure Database for PostgreSQL: Amazon RDS en Google Cloud SQL hebben een eigen CA ([de CA die elke provider nodig heeft](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Stel `DATABASE_SSL_CERT` en `DATABASE_SSL_KEY` alleen in als hij om een clientcertificaat vraagt.
@tab Kubernetes
Zet de PostgreSQL van de chart uit, en noem de uwe, in de `values.yaml` waarmee de release draait:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

Vraagt uw provider om TLS, stel dan `externalPostgres.ssl.enabled: true` en `externalPostgres.ssl.verify: true` in, zodat OneUptime het certificaat van de database controleert, met de CA die het heeft ondertekend in `externalPostgres.ssl.ca`, tenzij een publieke CA dat deed ([de CA die elke provider nodig heeft](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Stel `externalPostgres.ssl.cert` en `externalPostgres.ssl.key` alleen in als hij om een clientcertificaat vraagt.
:::

### Terugzetten in de beheerde PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Het terugzetten zet de nieuwste back-up, die u net hebt gemaakt, terug in een nieuwe database op de beheerde PostgreSQL, en zet die in de plaats van de lege. Daarna start `npm start` OneUptime erop.
@tab Kubernetes
Zet de dump vanuit de PostgreSQL-pod terug in de beheerde PostgreSQL, die de pod moet kunnen bereiken:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Start daarna OneUptime met de nieuwe waarden:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### OneUptime op de beheerde PostgreSQL controleren

Meld u aan, zoek uw monitors op en open **OneUptime-gezondheid** in het Admin Dashboard. De gegevens van de meegeleverde PostgreSQL blijven waar ze waren: bij Docker Compose in het volume `postgres`, waarop de container `postgres` blijft draaien, en bij Kubernetes in de `PersistentVolumeClaim` van `$RELEASE-postgresql`. Verwijder ze zodra OneUptime een paar dagen naar verwachting op de beheerde PostgreSQL heeft gedraaid.
:::

## Instellingen en chartwaarden

`npm run export-helm-values` geeft de chart een waarde voor elke instelling in `config.env` die er een heeft, en noemt de andere. De instellingen die een verhuizing het meest nodig heeft:

| `config.env` | De waarde van de chart |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, of `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, of `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, of `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` van de Enterprise Edition, of `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Een instelling die OneUptime leest en waarvoor de chart geen waarde heeft, zoals `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Wanneer `DATABASE_HOST`, `CLICKHOUSE_HOST` of `VALKEY_HOST` een eigen server noemt, wordt die van de chart zelf uitgezet: `postgresql.enabled`, `clickhouse.enabled` of `valkey.enabled` is `false`. De versie van de chart kiest de images, dus de versie van `APP_TAG` is de `--version` die u installeert.

## Problemen oplossen

:::details RESTORE zegt dat een tabel al gegevens bevat
OneUptime is vóór het terugzetten op de nieuwe ClickHouse gestart en heeft erin geschreven. Stop OneUptime opnieuw, terwijl de databases blijven draaien, verwijder daarna de ClickHouse-database van de nieuwe installatie, die nog niets van u bevat, en zet opnieuw terug. Bij Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Stuur bij Kubernetes dezelfde regel naar `clickhouse-client` in de ClickHouse-pod, zoals het terugzetten doet.
:::

:::details RESTORE zegt Permission denied
De kopie van de back-up is van de gebruiker die hem heeft gekopieerd, en ClickHouse kan hem niet lezen. Voer de `chown`-regel van het terugzetten opnieuw uit, en daarna het terugzetten.
:::

:::details De back-up zegt dat de File-back-up al bestaat
Een eerdere poging heeft haar back-up in het volume van ClickHouse achtergelaten. Verwijder die en maak daarna opnieuw een back-up. Bij Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Voer bij Kubernetes `rm -rf /var/lib/clickhouse/backups/move` uit in de ClickHouse-pod.
:::

:::details pg_restore stopt omdat iets al bestaat
OneUptime is vóór het terugzetten op de database van de chart gestart en heeft er zijn tabellen in aangemaakt. Verwijder de database op de nieuwe installatie, waar ze nog niets van u bevat, maak haar opnieuw aan en zet opnieuw terug:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime start niet: ENCRYPTION_SECRET is niet de sleutel
De nieuwe installatie heeft een andere `ENCRYPTION_SECRET` dan die waarmee uw gegevens zijn versleuteld. Stel de oude in, zoals [Wanneer ENCRYPTION_SECRET niet overeenkomt met de database](/docs/self-hosted/secrets#wanneer-encryption_secret-niet-overeenkomt-met-de-database) zegt, en start OneUptime opnieuw.
:::

## Volgende stappen

:::cards
- [Back-ups](/docs/installation/backups): De geplande back-ups van de Enterprise Edition, die ook een installatie verhuizen.
- [Kubernetes en Helm](/docs/installation/kubernetes): Draai OneUptime op uw eigen cluster.
- [Geheimen](/docs/self-hosted/secrets): Elke sleutel die een installatie heeft, en wat het wijzigen ervan breekt.
:::
