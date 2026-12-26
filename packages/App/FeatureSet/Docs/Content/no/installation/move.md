# Flytt OneUptime

Flytt en selvhostet OneUptime, med brukerne, monitorene, hendelsene, den lagrede påloggingsinformasjonen og sondene, til en ny Docker Compose-server, fra Docker Compose til Kubernetes, til en ny Kubernetes-klynge, eller fra den medfølgende PostgreSQL til en som skyleverandøren din kjører. Kommandoene gjelder OneUptime 18.4, skriptene og Helm-chartet.

:::cards
- [Før du flytter](#før-du-flytter): Rekkefølgen hver flytting følger, og hvorfor.
- [Docker Compose til Docker Compose](#docker-compose-til-docker-compose): Den samme installasjonen på en ny server.
- [Docker Compose til Kubernetes](#docker-compose-til-kubernetes): Fra `config.env` til Helm-chartet.
- [Kubernetes til Kubernetes](#kubernetes-til-kubernetes): En release på en ny klynge.
- [Til en administrert PostgreSQL](#til-en-administrert-postgresql): Amazon RDS, Cloud SQL eller Azure Database for PostgreSQL i stedet for den medfølgende.
- [Innstillinger og chartverdier](#innstillinger-og-chartverdier): Hvilken verdi i chartet hver innstilling i `config.env` blir.
:::

## Før du flytter

Hver flytting tar de samme trinnene, i denne rekkefølgen:

1. **Nøklene først.** Gi den nye installasjonen den gamle installasjonens `ENCRYPTION_SECRET` og de andre nøklene før den starter for første gang. OneUptime krypterer påloggingsinformasjonen den lagrer med `ENCRYPTION_SECRET`, og starter ikke på en database som er kryptert med en annen nøkkel. PostgreSQL tar passordet sitt bare når den oppretter databasen sin, og en sonde beholder monitorene sine bare med sin egen nøkkel.
2. **Den samme versjonen på begge.** Oppdater den gamle installasjonen først, og installer så den versjonen på den nye. En sikkerhetskopi kan også gjenopprettes på en nyere versjon, men en flytting og en oppgradering på én gang gir to mulige årsaker til ett problem.
3. **Ta sikkerhetskopi med OneUptime stoppet.** Stopp OneUptime, la databasene kjøre, og ta sikkerhetskopi av dem: Ingenting skrives etter sikkerhetskopien.
4. **Gjenopprett til en tom database.** OneUptime har aldri startet på den nye installasjonens database.
5. **Flytt ClickHouse, eller start uten telemetrien din.** ClickHouse inneholder loggene, tracene og målingene dine. ClickHouses egne `BACKUP` og `RESTORE` flytter dem. Hopper du over begge, starter den nye installasjonen uten noen.
6. **Start, og sjekk.** OneUptime starter bare når `ENCRYPTION_SECRET` er nøkkelen dataene ble kryptert med. Logg på, finn monitorene dine, og åpne **OneUptime-tilstand** i Admin Dashboard: Den viser ikke noe som må rettes.
7. **Bytt DNS, og pek sondene dine mot den nye installasjonen.** La den gamle forbli stoppet: To installasjoner med de samme dataene varsler begge teamet ditt.

Der en Valkey kjører, som på Kubernetes, inneholder den hurtigbuffere, tellere, låser og godkjenningene i arbeidsflyter som ingen har svart på ennå, og ingenting i den flyttes: Få de godkjenningene besvart først. Uten en, som på Docker Compose, ligger godkjenningene i PostgreSQL og flyttes med den. Behold den gamle installasjonen, volumene og sikkerhetskopiene til den nye har kjørt som forventet i noen dager.

På Enterprise Edition kan sikkerhetskopiene Admin Dashboard lager, gjenopprettes på den nye installasjonen, på Docker Compose eller på Kubernetes, så de flytter også en installasjon fra Docker Compose til Helm-chartet: se [Flytt til en ny server](/docs/installation/backups#flytt-til-en-ny-server). Det første trinnet der er det første trinnet på denne siden: nøklene.

## Docker Compose til Docker Compose

Kjør hver kommando i mappen `oneuptime` på serveren den nevner.

:::steps
### Kopier config.env til den nye serveren

På den nye serveren kloner du release-grenen, slik [Installer OneUptime](/docs/installation/docker-compose#installer-oneuptime) gjør, og kopierer den gamle serverens `config.env` inn i den nye mappen. Sett inn adressen og mappen til den gamle serveren i stedet for `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Ikke kjør `npm start` ennå: Den første starten oppretter databasene, med passordene i `config.env`. La `HOST` være som den er: Lenker i e-poster, statussider, sonder og agenter bruker den alle. En nøkkel OneUptime leser fra en fil (se [Les hemmeligheter fra filer](/docs/self-hosted/hardening#les-hemmeligheter-fra-filer)) er ikke i `config.env`: Kopier også den filen og din `docker-compose.override.yml`, til de samme stiene.

### Oppdater den gamle serveren

Oppdater den gamle serveren til den nyeste utgivelsen, slik [Oppdater OneUptime](/docs/installation/docker-compose#oppdater-oneuptime) sier, så begge kjører den samme versjonen:

```bash
git checkout release
npm run update
```

Sjekk så at versjonen den gamle serveren kjører, er den samme som den nye mappen inneholder:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Kjør den første linjen hvor som helst, med adressen din, og den andre i mappen `oneuptime` på den nye serveren.

### Stopp den gamle serveren og ta sikkerhetskopi av den

På den gamle serveren stopper du OneUptime, starter bare PostgreSQL og ClickHouse, og tar sikkerhetskopi av dem:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` skriver PostgreSQL-sikkerhetskopien til `Backups/db-<date>T<time>Z-v<version>.backup`, og får ClickHouse til å skrive sin egen, `move`, inn i volumet sitt. Den siste linjen kopierer den til mappen `move-clickhouse`. ClickHouses sikkerhetskopi trenger plass til dataene to ganger: i volumet og i `move-clickhouse`. For å legge igjen telemetrien din kjører du bare `npm run backup`, og hopper over [Gjenopprett ClickHouse på den nye serveren](#gjenopprett-clickhouse-på-den-nye-serveren).

Stopp så også databasene på den gamle serveren:

```bash
npm stop
```

### Kopier sikkerhetskopiene til den nye serveren

Fra den gamle serveren:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Start databasene på den nye serveren

På den nye serveren starter du bare PostgreSQL og ClickHouse. PostgreSQL oppretter databasen sin med passordet i `config.env`, og databasen er tom:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Gjenopprett ClickHouse på den nye serveren

Kopier ClickHouses sikkerhetskopi inn i volumet, gi ClickHouse eierskapet til den, og gjenopprett den:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Den siste linjen skriver ut gjenopprettingens ID og `RESTORED`. `oneuptime` er `CLICKHOUSE_DATABASE` i `config.env`: Sett inn din i stedet hvis du har endret den. ClickHouse kommer før PostgreSQL fordi OneUptime starter når PostgreSQL er gjenopprettet, med `npm start` nedenfor.

### Gjenopprett PostgreSQL på den nye serveren

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` sjekker at `ENCRYPTION_SECRET` er nøkkelen sikkerhetskopien ble kryptert med, og stopper hvis den ikke er det. Den gjenoppretter sikkerhetskopien til en ny database, oppgraderer den til denne versjonen, og setter den i stedet for den tomme. `--no-safety-backup` hopper over en sikkerhetskopi av den tomme databasen. OneUptime kjørte ikke, så gjenopprettingen overlater til `npm start` å starte den, som avslutter med **OneUptime is up!** Se [Sikkerhetskopiering og gjenoppretting](/docs/installation/docker-compose#sikkerhetskopiering-og-gjenoppretting) for hva gjenopprettingen gjør i hvert trinn.

### Sjekk den nye serveren

OneUptime startet, så `ENCRYPTION_SECRET` er nøkkelen dataene dine ble kryptert med: OneUptime starter ikke på en database som er kryptert med en annen. Logg på med en konto fra den gamle serveren, og finn prosjektene, monitorene og hendelsene dine. I Admin Dashboard viser **OneUptime-tilstand** ikke noe som må rettes. Slett så kopiene av ClickHouses sikkerhetskopi, på begge serverne:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

På den gamle serveren ligger `move` i volumet `clickhouse`, som blir værende som det er til du sletter volumet.

### Pek DNS mot den nye serveren

Pek DNS-posten til `HOST` mot den nye serveren. Sonden og runneren der kjører med de gamle nøklene, så de er den gamle serverens, med monitorer og det hele. Sonder, agenter og collectorer du kjører andre steder, kobler til `HOST` og følger DNS-posten. La den gamle serveren forbli stoppet, med volumene sine, til den nye har kjørt som forventet i noen dager.
:::

## Docker Compose til Kubernetes

`npm run export-helm-values` gjør `config.env` om til verdier for Helm-chartet, og dataene flyttes som sikkerhetskopier. Sett disse først, på datamaskinen du kjører `helm` og `kubectl` på:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Eksporter config.env til Helm-verdier

På Docker Compose-serveren, i mappen `oneuptime`:

```bash
npm run export-helm-values
```

Den skriver `oneuptime-values.yaml`: chartets verdier for hver innstilling `config.env` endret fra `config.example.env`, og alltid for adressen, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, sondens og runnerens nøkler og databasepassordene. En innstilling OneUptime leser som chartet ikke har en egen verdi for, havner i `extraEnv`. Den skriver ut verdien hver innstilling ble, og nevner hver innstilling den ikke tok med, og hvorfor: Les den listen. Filen inneholder nøklene dine, så oppbevar den like trygt som `config.env`. Kopier den til datamaskinen du kjører `helm` på.

En innstilling som fortsatt står på en standardverdi som en eldre `config.example.env` leverte, som `VAPID_SUBJECT=mailto:support@oneuptime.com`, er ikke en du har valgt. Hvis `npm run update` endrer den standardverdien selv, overlater eksporten innstillingen til chartets standardverdi. Hvis `npm run update` lar deg bestemme, tar eksporten den med. Uansett nevner eksporten innstillingen og sier hvorfor. En innstilling som `ONEUPTIME_KEEP_OLD_DEFAULTS` nevner, tas med som din.

En egen PostgreSQL, ClickHouse eller Valkey, som `DATABASE_HOST`, `CLICKHOUSE_HOST` eller `VALKEY_HOST` peker på, havner i `externalPostgres`, `externalClickhouse` eller `externalValkey`, og chartets egen slås av. Dataene dine er allerede der: Hopp over sikkerhetskopien og gjenopprettingen av den nedenfor.

### Installer chartet med samme versjon

Finn versjonen Docker Compose-serveren kjører, og installer så chartet i den versjonen, med OneUptimes egne poder av inntil videre: `deployment.disableDeployments` starter bare PostgreSQL, ClickHouse og Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Legg til `-f values.yaml` med det klyngen trenger som Docker Compose ikke trengte, som ingressen: se [Installer chartet](/docs/installation/kubernetes#installer-chartet). Vent til `kubectl get pods -n $NAMESPACE` viser podene for PostgreSQL, ClickHouse og Valkey som `Running`.

### Stopp Docker Compose og ta sikkerhetskopi av den

På Docker Compose-serveren stopper du OneUptime, starter bare PostgreSQL og ClickHouse, og tar sikkerhetskopi av dem:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Kopier `Backups/db-<date>T<time>Z-v<version>.backup` og mappen `move-clickhouse` til datamaskinen du kjører `kubectl` på. For å legge igjen telemetrien din kjører du bare `npm run backup`, og hopper over [Gjenopprett ClickHouse på Kubernetes](#gjenopprett-clickhouse-på-kubernetes).

### Gjenopprett PostgreSQL på Kubernetes

Kopier sikkerhetskopien inn i PostgreSQL-poden, og sjekk at databasen er tom:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Den skriver ut `0`: OneUptime har ikke startet på den. Gjenopprett sikkerhetskopien til den, med flaggene `npm run restore` bruker, og slett så kopien:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` er chartets database, `postgresql.auth.database`, som en egen `DATABASE_NAME` ble eksportert til. Disse trinnene gjelder chartets egen PostgreSQL. For CloudNativePG flytter du til den først, og følger så [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Gjenopprett ClickHouse på Kubernetes

Kopier ClickHouses sikkerhetskopi inn i poden, gi ClickHouse eierskapet til den, gjenopprett den, og slett så kopien:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Gjenopprettingen skriver ut ID-en sin og `RESTORED`. Disse trinnene gjelder chartets egen ClickHouse, som har dataene sine på podens volum: Den trenger plass til sikkerhetskopien ved siden av dataene.

### Start OneUptime på Kubernetes

Oppgrader releasen uten `deployment.disableDeployments`, med den samme versjonen og de samme verdifilene:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Migrate-jobben kjører først, uten noe å gjøre på data i denne versjonen, og så starter OneUptimes poder. Når `kubectl get pods -n $NAMESPACE` viser hver pod som `Running` og klar, spør `helm test $RELEASE -n $NAMESPACE --logs` OneUptime om hva som er galt med den selv. Logg på med en konto fra Docker Compose-serveren, finn monitorene dine, og åpne **OneUptime-tilstand** i Admin Dashboard.

### Pek DNS mot klyngen

Pek DNS-posten til `HOST` mot klyngens ingress. Chartets sonde, `probes.one`, har `GLOBAL_PROBE_1_KEY` som nøkkel: Den er Docker Compose-serverens `probe-1`, med monitorer og det hele. La Docker Compose-serveren forbli stoppet, med volumene sine, til klyngen har kjørt som forventet i noen dager.
:::

## Kubernetes til Kubernetes

Kjør hver kommando med `kubectl` og `helm` på klyngen trinnet nevner: `kubectl config use-context` bytter for begge. Sett disse først:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Kopier verdiene og nøklene

På den gamle klyngen lagrer du releasens verdier, og skriver ut nøklene og passordene chartet laget:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Sett hver nøkkel den skriver ut i `values.yaml`, under navnet den har i chartet:

| Skrives ut som | Sett den som |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Nøkler du har i egne Secrets, som verdiene `existingSecret` eller `externalSecrets` peker på, blir værende der: Opprett også de Secret-ene på den nye klyngen. `values.yaml` inneholder nå nøklene dine: Oppbevar den like trygt som dem.

### Installer den samme versjonen på den nye klyngen

`helm list -n $NAMESPACE` på den gamle klyngen viser chartet releasen kjører, som `oneuptime-18.4.0`. Installer den versjonen på den nye klyngen, med OneUptimes egne poder av inntil videre:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Stopp den gamle klyngen og ta sikkerhetskopi av den

På den gamle klyngen stopper du OneUptimes poder, men lar databasene kjøre:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Dump PostgreSQL i poden, kopier dumpen ut, og sjekk at kopien er lik:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

La så ClickHouse ta sikkerhetskopi av seg selv, og kopier den ut:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` skriver ut ID-en sin og `BACKUP_CREATED`. For å legge igjen telemetrien din hopper du over den.

### Gjenopprett på den nye klyngen

På den nye klyngen gjenoppretter du PostgreSQL og ClickHouse med kommandoene i [Gjenopprett PostgreSQL på Kubernetes](#gjenopprett-postgresql-på-kubernetes) og [Gjenopprett ClickHouse på Kubernetes](#gjenopprett-clickhouse-på-kubernetes), med `DUMP=oneuptime-move.dump`.

### Start OneUptime på den nye klyngen

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Sjekk den som i [Start OneUptime på Kubernetes](#start-oneuptime-på-kubernetes).

### Pek DNS mot den nye klyngen

Pek DNS-posten til `HOST` mot den nye klyngens ingress. Sondene har de gamle nøklene sine, så de er den gamle klyngens, med monitorer og det hele. La den gamle releasen forbli stoppet, med volumene sine, til den nye klyngen har kjørt som forventet i noen dager.
:::

## Til en administrert PostgreSQL

Flytt OneUptimes PostgreSQL til en som skyleverandøren din kjører, som Amazon RDS, Google Cloud SQL eller Azure Database for PostgreSQL. OneUptime, ClickHouse og nøklene blir værende der de er.

:::steps
### Opprett databasen

Opprett en bruker for OneUptime på den administrerte PostgreSQL-en, og en database den eier. Brukeren får også opprette databaser: `npm run restore` gjenoppretter til en ny database, og gir den så nytt navn.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

På Docker Compose bruker du hovedversjonen installasjonen din kjører, `POSTGRES_VERSION` i `config.env` (17 på en ny installasjon, 15 når den ikke er satt): `npm run backup` dumper med `pg_dump` fra den versjonen, som ikke kan dumpe en nyere server.

### Stopp OneUptime og ta sikkerhetskopi av PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Stopp OneUptimes poder og dump PostgreSQL i poden, slik [Stopp den gamle klyngen og ta sikkerhetskopi av den](#stopp-den-gamle-klyngen-og-ta-sikkerhetskopi-av-den) gjør, uten å kopiere dumpen ut. `VERSION` er chartversjonen releasen kjører, som `helm list -n $NAMESPACE` viser.
:::

### Pek OneUptime mot den administrerte PostgreSQL-en

:::tabs
@tab Docker Compose
Sett disse i `config.env`, med adressen til databasen din. Innstillingene `DATABASE_BACKUP_*` holder den nattlige sikkerhetskopien på den, og innstillingene `DATABASE_RESTORE_*` er der neste trinn gjenoppretter til:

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

Når leverandøren din krever TLS, setter du `DATABASE_SSL_ENABLED=true` og `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, slik at OneUptime sjekker databasens sertifikat. Legg CA-en som signerte det, i `DATABASE_SSL_CA`, med mindre en offentlig CA gjorde det, som hos Azure Database for PostgreSQL: Amazon RDS og Google Cloud SQL har sin egen ([CA-en hver leverandør trenger](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Sett `DATABASE_SSL_CERT` og `DATABASE_SSL_KEY` bare når den ber om et klientsertifikat.
@tab Kubernetes
Slå av chartets PostgreSQL, og oppgi din egen, i `values.yaml` som releasen kjører med:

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

Når leverandøren din krever TLS, setter du `externalPostgres.ssl.enabled: true` og `externalPostgres.ssl.verify: true`, slik at OneUptime sjekker databasens sertifikat, med CA-en som signerte det, i `externalPostgres.ssl.ca`, med mindre en offentlig CA gjorde det ([CA-en hver leverandør trenger](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Sett `externalPostgres.ssl.cert` og `externalPostgres.ssl.key` bare når den ber om et klientsertifikat.
:::

### Gjenopprett til den administrerte PostgreSQL-en

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Gjenopprettingen tar den nyeste sikkerhetskopien, den du nettopp laget, inn i en ny database på den administrerte PostgreSQL-en, og setter den i stedet for den tomme. `npm start` starter så OneUptime på den.
@tab Kubernetes
Gjenopprett dumpen fra PostgreSQL-poden til den administrerte PostgreSQL-en, som poden må kunne nå:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Start så OneUptime med de nye verdiene:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Sjekk OneUptime på den administrerte PostgreSQL-en

Logg på, finn monitorene dine, og åpne **OneUptime-tilstand** i Admin Dashboard. Dataene til den medfølgende PostgreSQL blir værende der de var: på Docker Compose i volumet `postgres`, som containeren `postgres` fortsetter å kjøre på, og på Kubernetes i `PersistentVolumeClaim` til `$RELEASE-postgresql`. Slett dem når OneUptime har kjørt på den administrerte som forventet i noen dager.
:::

## Innstillinger og chartverdier

`npm run export-helm-values` gir chartet en verdi for hver innstilling i `config.env` som har en, og nevner de andre. De en flytting trenger mest:

| `config.env` | Chartets verdi |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, eller `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, eller `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, eller `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` for Enterprise Edition, eller `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| En innstilling OneUptime leser som chartet ikke har noen verdi for, som `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Når `DATABASE_HOST`, `CLICKHOUSE_HOST` eller `VALKEY_HOST` peker på en egen server, slås chartets egen av: `postgresql.enabled`, `clickhouse.enabled` eller `valkey.enabled` er `false`. Chartets versjon velger imagene, så versjonen i `APP_TAG` er den `--version` du installerer.

## Feilsøking

:::details RESTORE sier at en tabell allerede inneholder data
OneUptime startet på den nye ClickHouse før gjenopprettingen, og skrev til den. Stopp OneUptime igjen, men la databasene kjøre, slett så den nye installasjonens ClickHouse-database, som ikke inneholder noe av ditt ennå, og gjenopprett på nytt. På Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

På Kubernetes sender du den samme linjen til `clickhouse-client` i ClickHouse-poden, slik gjenopprettingen gjør.
:::

:::details RESTORE sier Permission denied
Kopien av sikkerhetskopien tilhører brukeren som kopierte den, og ClickHouse kan ikke lese den. Kjør `chown`-linjen i gjenopprettingen på nytt, og deretter gjenopprettingen.
:::

:::details Sikkerhetskopieringen sier at File-sikkerhetskopien allerede finnes
Et tidligere forsøk la igjen sikkerhetskopien sin i ClickHouses volum. Slett den, og ta så sikkerhetskopi på nytt. På Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

På Kubernetes kjører du `rm -rf /var/lib/clickhouse/backups/move` i ClickHouse-poden.
:::

:::details pg_restore stopper fordi noe allerede finnes
OneUptime startet på chartets database før gjenopprettingen, og opprettet tabellene sine. På den nye installasjonen, der databasen ikke inneholder noe av ditt ennå, sletter du den, oppretter den på nytt, og gjenoppretter på nytt:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime starter ikke: ENCRYPTION_SECRET er ikke nøkkelen
Den nye installasjonen har en annen `ENCRYPTION_SECRET` enn den dataene dine ble kryptert med. Sett den gamle, slik [Når ENCRYPTION_SECRET ikke stemmer med databasen](/docs/self-hosted/secrets#når-encryption_secret-ikke-stemmer-med-databasen) sier, og start OneUptime på nytt.
:::

## Neste steg

:::cards
- [Sikkerhetskopier](/docs/installation/backups): Enterprise Editions planlagte sikkerhetskopier, som også flytter en installasjon.
- [Kubernetes og Helm](/docs/installation/kubernetes): Kjør OneUptime på din egen klynge.
- [Hemmeligheter](/docs/self-hosted/secrets): Hver nøkkel en installasjon har, og hva det ødelegger å endre den.
:::
