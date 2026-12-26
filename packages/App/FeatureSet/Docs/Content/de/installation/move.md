# OneUptime umziehen

Ziehen Sie ein selbst gehostetes OneUptime mit seinen Benutzern, Monitoren, Vorfällen, gespeicherten Anmeldedaten und Sonden um: auf einen neuen Docker-Compose-Server, von Docker Compose auf Kubernetes, auf einen neuen Kubernetes-Cluster oder vom mitgelieferten PostgreSQL auf eines, das Ihr Cloud-Anbieter betreibt. Die Befehle sind die von OneUptime 18.4, seinen Skripten und seinem Helm-Chart.

:::cards
- [Bevor Sie umziehen](#bevor-sie-umziehen): Die Reihenfolge, die jeder Umzug einhält, und warum.
- [Von Docker Compose zu Docker Compose](#von-docker-compose-zu-docker-compose): Dieselbe Installation auf einem neuen Server.
- [Von Docker Compose zu Kubernetes](#von-docker-compose-zu-kubernetes): Von `config.env` zum Helm-Chart.
- [Von Kubernetes zu Kubernetes](#von-kubernetes-zu-kubernetes): Ein Release auf einem neuen Cluster.
- [Auf ein verwaltetes PostgreSQL](#auf-ein-verwaltetes-postgresql): Amazon RDS, Cloud SQL oder Azure Database for PostgreSQL anstelle des mitgelieferten.
- [Einstellungen und Chart-Werte](#einstellungen-und-chart-werte): Zu welchem Wert des Charts jede Einstellung aus `config.env` wird.
:::

## Bevor Sie umziehen

Jeder Umzug folgt denselben Schritten, in dieser Reihenfolge:

1. **Zuerst die Schlüssel.** Geben Sie der neuen Installation das `ENCRYPTION_SECRET` der alten und deren andere Schlüssel, bevor sie zum ersten Mal startet. OneUptime verschlüsselt die Anmeldedaten, die es speichert, mit `ENCRYPTION_SECRET` und startet nicht auf einer Datenbank, die mit einem anderen Schlüssel verschlüsselt ist. PostgreSQL übernimmt sein Passwort nur, wenn es seine Datenbank anlegt, und eine Sonde behält ihre Monitore nur mit ihrem eigenen Schlüssel.
2. **Auf beiden dieselbe Version.** Aktualisieren Sie zuerst die alte Installation und installieren Sie dann diese Version auf der neuen. Ein Backup lässt sich auch auf einer neueren Version wiederherstellen, aber ein Umzug und ein Upgrade zugleich hinterlassen zwei Ursachen für ein Problem.
3. **Bei angehaltenem OneUptime sichern.** Halten Sie OneUptime an, lassen Sie seine Datenbanken laufen und sichern Sie sie: Nach dem Backup wird nichts mehr geschrieben.
4. **In eine leere Datenbank wiederherstellen.** Auf der Datenbank der neuen Installation ist OneUptime noch nie gestartet.
5. **ClickHouse umziehen oder ohne Ihre Telemetrie starten.** ClickHouse enthält Ihre Logs, Traces und Metriken. Seine eigenen Befehle `BACKUP` und `RESTORE` ziehen sie um. Lassen Sie beide aus, startet die neue Installation ohne sie.
6. **Starten und prüfen.** OneUptime startet nur, wenn `ENCRYPTION_SECRET` der Schlüssel ist, mit dem seine Daten verschlüsselt wurden. Melden Sie sich an, suchen Sie Ihre Monitore und öffnen Sie im Admin-Dashboard **OneUptime-Zustand**: Dort ist nichts zu beheben.
7. **DNS umstellen und Ihre Sonden auf die neue Installation richten.** Lassen Sie die alte angehalten: Zwei Installationen mit denselben Daten alarmieren beide Ihr Team.

Wo ein Valkey läuft, wie auf Kubernetes, enthält es Caches, Zähler, Sperren und die Genehmigungen in Workflows, auf die noch niemand geantwortet hat, und davon zieht nichts um: Lassen Sie diese Genehmigungen vorher beantworten. Ohne eines, wie auf Docker Compose, liegen die Genehmigungen in PostgreSQL und ziehen mit um. Behalten Sie die alte Installation, ihre Volumes und ihre Backups, bis die neue einige Tage lang wie erwartet gelaufen ist.

In der Enterprise Edition lassen sich die Backups, die das Admin-Dashboard erstellt, auf der neuen Installation wiederherstellen, unter Docker Compose wie unter Kubernetes, sodass sie eine Installation auch von Docker Compose auf das Helm-Chart umziehen: siehe [Auf einen neuen Server umziehen](/docs/installation/backups#auf-einen-neuen-server-umziehen). Ihr erster Schritt ist der erste Schritt dieser Seite: die Schlüssel.

## Von Docker Compose zu Docker Compose

Führen Sie jeden Befehl im Ordner `oneuptime` des Servers aus, den er nennt.

:::steps
### config.env auf den neuen Server kopieren

Klonen Sie auf dem neuen Server den Release-Branch, wie es [OneUptime installieren](/docs/installation/docker-compose#oneuptime-installieren) tut, und kopieren Sie die `config.env` des alten Servers in den neuen Ordner. Setzen Sie die Adresse und den Ordner Ihres alten Servers anstelle von `you@old-server:oneuptime` ein:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Führen Sie `npm start` noch nicht aus: Der erste Start legt die Datenbanken an, mit den Passwörtern aus `config.env`. Lassen Sie `HOST`, wie es ist: Links in E-Mails, Statusseiten, Sonden und Agenten verwenden es alle. Ein Schlüssel, den OneUptime aus einer Datei liest (siehe [Geheimnisse aus Dateien lesen](/docs/self-hosted/hardening#geheimnisse-aus-dateien-lesen)), steht nicht in `config.env`: Kopieren Sie diese Datei und Ihre `docker-compose.override.yml` ebenfalls, an dieselben Pfade.

### Den alten Server aktualisieren

Aktualisieren Sie den alten Server auf das neueste Release, wie [OneUptime aktualisieren](/docs/installation/docker-compose#oneuptime-aktualisieren) beschreibt, damit beide dieselbe Version ausführen:

```bash
git checkout release
npm run update
```

Prüfen Sie dann, ob die Version, die der alte Server ausführt, die ist, die der neue Ordner enthält:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Führen Sie die erste Zeile auf einem beliebigen Rechner aus, mit Ihrer Adresse, und die zweite im Ordner `oneuptime` des neuen Servers.

### Den alten Server anhalten und sichern

Halten Sie auf dem alten Server OneUptime an, starten Sie nur PostgreSQL und ClickHouse und sichern Sie sie:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` schreibt das Backup von PostgreSQL nach `Backups/db-<date>T<time>Z-v<version>.backup` und lässt ClickHouse sein eigenes, `move`, in sein Volume schreiben. Die letzte Zeile kopiert es in den Ordner `move-clickhouse`. Das Backup von ClickHouse braucht zweimal Platz für seine Daten: in seinem Volume und in `move-clickhouse`. Um Ihre Telemetrie zurückzulassen, führen Sie nur `npm run backup` aus und überspringen [ClickHouse auf dem neuen Server wiederherstellen](#clickhouse-auf-dem-neuen-server-wiederherstellen).

Halten Sie dann auch die Datenbanken des alten Servers an:

```bash
npm stop
```

### Die Backups auf den neuen Server kopieren

Vom alten Server aus:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Die Datenbanken des neuen Servers starten

Starten Sie auf dem neuen Server nur PostgreSQL und ClickHouse. PostgreSQL legt seine Datenbank mit dem Passwort aus `config.env` an, und die Datenbank ist leer:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### ClickHouse auf dem neuen Server wiederherstellen

Kopieren Sie das Backup von ClickHouse in sein Volume, machen Sie ClickHouse zu seinem Eigentümer und stellen Sie es wieder her:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Die letzte Zeile gibt die ID der Wiederherstellung und `RESTORED` aus. `oneuptime` ist `CLICKHOUSE_DATABASE` in `config.env`: Setzen Sie Ihren Wert an seine Stelle, wenn Sie ihn geändert haben. ClickHouse kommt vor PostgreSQL, weil OneUptime startet, sobald PostgreSQL wiederhergestellt ist, mit dem `npm start` unten.

### PostgreSQL auf dem neuen Server wiederherstellen

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` prüft, ob `ENCRYPTION_SECRET` der Schlüssel ist, mit dem das Backup verschlüsselt wurde, und bricht ab, wenn nicht. Es stellt das Backup in eine neue Datenbank wieder her, bringt sie auf diese Version und setzt sie an die Stelle der leeren. `--no-safety-backup` lässt ein Backup der leeren Datenbank aus. OneUptime lief nicht, daher überlässt die Wiederherstellung den Start `npm start`, das mit **OneUptime is up!** endet. Was die Wiederherstellung bei jedem Schritt tut, steht unter [Sichern und wiederherstellen](/docs/installation/docker-compose#sichern-und-wiederherstellen).

### Den neuen Server prüfen

OneUptime ist gestartet, also ist `ENCRYPTION_SECRET` der Schlüssel, mit dem Ihre Daten verschlüsselt wurden: OneUptime startet nicht auf einer Datenbank, die mit einem anderen verschlüsselt ist. Melden Sie sich mit einem Konto des alten Servers an und suchen Sie Ihre Projekte, Monitore und Vorfälle. Im Admin-Dashboard ist unter **OneUptime-Zustand** nichts zu beheben. Löschen Sie dann die Kopien des ClickHouse-Backups, auf beiden Servern:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

Auf dem alten Server liegt `move` im Volume `clickhouse`, das bleibt, wie es ist, bis Sie das Volume löschen.

### DNS auf den neuen Server richten

Richten Sie den DNS-Eintrag von `HOST` auf den neuen Server. Seine Sonde und sein Runner laufen mit den alten Schlüsseln, daher sind sie die des alten Servers, samt Monitoren. Sonden, Agenten und Collectors, die Sie anderswo betreiben, verbinden sich mit `HOST` und folgen dem DNS-Eintrag. Lassen Sie den alten Server mit seinen Volumes angehalten, bis der neue einige Tage lang wie erwartet gelaufen ist.
:::

## Von Docker Compose zu Kubernetes

`npm run export-helm-values` macht aus `config.env` die Werte des Helm-Charts, und die Daten ziehen als Backups um. Setzen Sie zuerst diese, auf dem Computer, auf dem Sie `helm` und `kubectl` ausführen:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### config.env als Helm-Werte exportieren

Auf dem Docker-Compose-Server, im Ordner `oneuptime`:

```bash
npm run export-helm-values
```

Es schreibt `oneuptime-values.yaml`: die Werte des Charts für jede Einstellung, die `config.env` gegenüber `config.example.env` geändert hat, und immer für die Adresse, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, die Schlüssel der Sonde und des Runners und die Datenbankpasswörter. Eine Einstellung, die OneUptime liest, für die das Chart aber keinen eigenen Wert hat, kommt in `extraEnv`. Es gibt aus, zu welchem Wert jede Einstellung wurde, und nennt jede Einstellung, die es nicht übernommen hat, mit dem Grund: Lesen Sie diese Liste. Die Datei enthält Ihre Schlüssel, bewahren Sie sie also so sicher auf wie `config.env`. Kopieren Sie sie auf den Computer, auf dem Sie `helm` ausführen.

Eine Einstellung, die noch auf einem Standardwert steht, den eine ältere `config.example.env` ausgeliefert hat, etwa `VAPID_SUBJECT=mailto:support@oneuptime.com`, haben Sie nicht selbst gewählt. Ändert `npm run update` diesen Standardwert von sich aus, überlässt der Export die Einstellung dem Standardwert des Charts. Überlässt `npm run update` die Entscheidung Ihnen, übernimmt der Export sie. In beiden Fällen nennt der Export die Einstellung und sagt, warum. Eine Einstellung, die `ONEUPTIME_KEEP_OLD_DEFAULTS` nennt, wird als Ihre übernommen.

Ein eigenes PostgreSQL, ClickHouse oder Valkey, benannt durch `DATABASE_HOST`, `CLICKHOUSE_HOST` oder `VALKEY_HOST`, kommt in `externalPostgres`, `externalClickhouse` oder `externalValkey`, und das eigene des Charts wird ausgeschaltet. Ihre Daten sind bereits dort: Überspringen Sie unten sein Backup und seine Wiederherstellung.

### Das Chart in derselben Version installieren

Ermitteln Sie die Version, die der Docker-Compose-Server ausführt, und installieren Sie dann das Chart dieser Version, vorerst ohne die eigenen Pods von OneUptime: `deployment.disableDeployments` startet nur PostgreSQL, ClickHouse und Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Fügen Sie `-f values.yaml` hinzu, mit dem, was der Cluster braucht und Docker Compose nicht, etwa seinen Ingress: siehe [Das Chart installieren](/docs/installation/kubernetes#das-chart-installieren). Warten Sie, bis `kubectl get pods -n $NAMESPACE` die Pods von PostgreSQL, ClickHouse und Valkey als `Running` zeigt.

### Docker Compose anhalten und sichern

Halten Sie auf dem Docker-Compose-Server OneUptime an, starten Sie nur PostgreSQL und ClickHouse und sichern Sie sie:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Kopieren Sie `Backups/db-<date>T<time>Z-v<version>.backup` und den Ordner `move-clickhouse` auf den Computer, auf dem Sie `kubectl` ausführen. Um Ihre Telemetrie zurückzulassen, führen Sie nur `npm run backup` aus und überspringen [ClickHouse auf Kubernetes wiederherstellen](#clickhouse-auf-kubernetes-wiederherstellen).

### PostgreSQL auf Kubernetes wiederherstellen

Kopieren Sie das Backup in den PostgreSQL-Pod und prüfen Sie, ob die Datenbank leer ist:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Es gibt `0` aus: OneUptime ist darauf noch nicht gestartet. Stellen Sie das Backup darin wieder her, mit den Flags, die `npm run restore` verwendet, und löschen Sie dann die Kopie:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` ist die Datenbank des Charts, `postgresql.auth.database`, in die ein eigener `DATABASE_NAME` exportiert wurde. Diese Schritte gelten für das eigene PostgreSQL des Charts. Ziehen Sie für CloudNativePG zuerst darauf um und folgen Sie dann [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### ClickHouse auf Kubernetes wiederherstellen

Kopieren Sie das Backup von ClickHouse in seinen Pod, machen Sie ClickHouse zu seinem Eigentümer, stellen Sie es wieder her und löschen Sie dann die Kopie:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Die Wiederherstellung gibt ihre ID und `RESTORED` aus. Diese Schritte gelten für das eigene ClickHouse des Charts, das seine Daten auf dem Volume des Pods speichert: Es braucht neben den Daten Platz für das Backup.

### OneUptime auf Kubernetes starten

Aktualisieren Sie das Release ohne `deployment.disableDeployments`, mit derselben Version und denselben Werte-Dateien:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Der Migrations-Job läuft zuerst und hat bei Daten dieser Version nichts zu tun, dann starten die Pods von OneUptime. Sobald `kubectl get pods -n $NAMESPACE` jeden Pod als `Running` und bereit zeigt, fragt `helm test $RELEASE -n $NAMESPACE --logs` OneUptime, was mit ihm nicht stimmt. Melden Sie sich mit einem Konto des Docker-Compose-Servers an, suchen Sie Ihre Monitore und öffnen Sie im Admin-Dashboard **OneUptime-Zustand**.

### DNS auf den Cluster richten

Richten Sie den DNS-Eintrag von `HOST` auf den Ingress des Clusters. Die Sonde des Charts, `probes.one`, hat `GLOBAL_PROBE_1_KEY` als Schlüssel: Sie ist die `probe-1` des Docker-Compose-Servers, samt Monitoren. Lassen Sie den Docker-Compose-Server mit seinen Volumes angehalten, bis der Cluster einige Tage lang wie erwartet gelaufen ist.
:::

## Von Kubernetes zu Kubernetes

Führen Sie jeden Befehl mit `kubectl` und `helm` auf dem Cluster aus, den sein Schritt nennt: `kubectl config use-context` wechselt beide. Setzen Sie zuerst diese:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Die Werte und Schlüssel kopieren

Speichern Sie auf dem alten Cluster die Werte des Release und geben Sie die Schlüssel und Passwörter aus, die das Chart erzeugt hat:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Setzen Sie jeden ausgegebenen Schlüssel in `values.yaml`, unter seinem Namen im Chart:

| Ausgegeben als | Setzen als |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Schlüssel, die Sie in eigenen Secrets aufbewahren, benannt durch die Werte `existingSecret` oder `externalSecrets`, bleiben dort: Legen Sie diese Secrets auch auf dem neuen Cluster an. `values.yaml` enthält jetzt Ihre Schlüssel: Bewahren Sie die Datei so sicher auf wie die Schlüssel selbst.

### Dieselbe Version auf dem neuen Cluster installieren

`helm list -n $NAMESPACE` zeigt auf dem alten Cluster das Chart, das das Release ausführt, etwa `oneuptime-18.4.0`. Installieren Sie diese Version auf dem neuen Cluster, vorerst ohne die eigenen Pods von OneUptime:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Den alten Cluster anhalten und sichern

Halten Sie auf dem alten Cluster die Pods von OneUptime an und lassen Sie seine Datenbanken laufen:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Erstellen Sie in seinem Pod einen Dump von PostgreSQL, kopieren Sie den Dump heraus und prüfen Sie, ob die Kopie identisch ist:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Lassen Sie dann ClickHouse sich selbst sichern und kopieren Sie das Backup heraus:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

Das `BACKUP` gibt seine ID und `BACKUP_CREATED` aus. Um Ihre Telemetrie zurückzulassen, überspringen Sie es.

### Auf dem neuen Cluster wiederherstellen

Stellen Sie auf dem neuen Cluster PostgreSQL und ClickHouse mit den Befehlen aus [PostgreSQL auf Kubernetes wiederherstellen](#postgresql-auf-kubernetes-wiederherstellen) und [ClickHouse auf Kubernetes wiederherstellen](#clickhouse-auf-kubernetes-wiederherstellen) wieder her, mit `DUMP=oneuptime-move.dump`.

### OneUptime auf dem neuen Cluster starten

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Prüfen Sie es wie unter [OneUptime auf Kubernetes starten](#oneuptime-auf-kubernetes-starten).

### DNS auf den neuen Cluster richten

Richten Sie den DNS-Eintrag von `HOST` auf den Ingress des neuen Clusters. Die Sonden haben ihre alten Schlüssel, daher sind sie die des alten Clusters, samt Monitoren. Lassen Sie das alte Release mit seinen Volumes angehalten, bis der neue Cluster einige Tage lang wie erwartet gelaufen ist.
:::

## Auf ein verwaltetes PostgreSQL

Ziehen Sie das PostgreSQL von OneUptime auf eines um, das Ihr Cloud-Anbieter betreibt, etwa Amazon RDS, Google Cloud SQL oder Azure Database for PostgreSQL. OneUptime, ClickHouse und die Schlüssel bleiben, wo sie sind.

:::steps
### Die Datenbank anlegen

Legen Sie auf dem verwalteten PostgreSQL einen Benutzer für OneUptime an und eine Datenbank, die ihm gehört. Der Benutzer darf auch Datenbanken anlegen: `npm run restore` stellt in eine neue Datenbank wieder her und benennt sie dann um.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Verwenden Sie unter Docker Compose die Hauptversion, die Ihre Installation betreibt, `POSTGRES_VERSION` in `config.env` (17 bei einer neuen Installation, 15, wenn sie nicht gesetzt ist): `npm run backup` sichert mit dem `pg_dump` dieser Version, das keinen neueren Server sichern kann.

### OneUptime anhalten und PostgreSQL sichern

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Halten Sie die Pods von OneUptime an und erstellen Sie in seinem Pod einen Dump von PostgreSQL, wie es [Den alten Cluster anhalten und sichern](#den-alten-cluster-anhalten-und-sichern) tut, ohne den Dump herauszukopieren. `VERSION` ist die Chart-Version, die das Release ausführt und die `helm list -n $NAMESPACE` zeigt.
:::

### OneUptime auf das verwaltete PostgreSQL richten

:::tabs
@tab Docker Compose
Setzen Sie diese in `config.env`, mit der Adresse Ihrer Datenbank. Mit den Einstellungen `DATABASE_BACKUP_*` sichert das nächtliche Backup weiterhin diese Datenbank, und die Einstellungen `DATABASE_RESTORE_*` geben an, wohin der nächste Schritt wiederherstellt:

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

Wenn Ihr Anbieter TLS verlangt, setzen Sie `DATABASE_SSL_ENABLED=true` und `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, damit OneUptime das Zertifikat der Datenbank prüft. Legen Sie die CA, die es signiert hat, in `DATABASE_SSL_CA` ab, sofern keine öffentliche CA es signiert hat, wie bei Azure Database for PostgreSQL: Amazon RDS und Google Cloud SQL haben eine eigene ([die CA, die jeder Anbieter braucht](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Setzen Sie `DATABASE_SSL_CERT` und `DATABASE_SSL_KEY` nur, wenn er ein Client-Zertifikat verlangt.
@tab Kubernetes
Schalten Sie das PostgreSQL des Charts aus und nennen Sie Ihres, in der `values.yaml`, mit der das Release läuft:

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

Wenn Ihr Anbieter TLS verlangt, setzen Sie `externalPostgres.ssl.enabled: true` und `externalPostgres.ssl.verify: true`, damit OneUptime das Zertifikat der Datenbank prüft, mit der CA, die es signiert hat, in `externalPostgres.ssl.ca`, sofern keine öffentliche CA es signiert hat ([die CA, die jeder Anbieter braucht](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Setzen Sie `externalPostgres.ssl.cert` und `externalPostgres.ssl.key` nur, wenn er ein Client-Zertifikat verlangt.
:::

### In das verwaltete PostgreSQL wiederherstellen

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Die Wiederherstellung nimmt das neueste Backup, das Sie gerade erstellt haben, stellt es in eine neue Datenbank auf dem verwalteten PostgreSQL wieder her und setzt diese an die Stelle der leeren. `npm start` startet OneUptime dann darauf.
@tab Kubernetes
Stellen Sie den Dump aus dem PostgreSQL-Pod in das verwaltete PostgreSQL wieder her, das der Pod erreichen muss:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Starten Sie OneUptime dann mit den neuen Werten:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### OneUptime auf dem verwalteten PostgreSQL prüfen

Melden Sie sich an, suchen Sie Ihre Monitore und öffnen Sie im Admin-Dashboard **OneUptime-Zustand**. Die Daten des mitgelieferten PostgreSQL bleiben, wo sie waren: unter Docker Compose im Volume `postgres`, auf dem der Container `postgres` weiterläuft, und unter Kubernetes im `PersistentVolumeClaim` von `$RELEASE-postgresql`. Löschen Sie sie, sobald OneUptime einige Tage lang wie erwartet auf dem verwalteten gelaufen ist.
:::

## Einstellungen und Chart-Werte

`npm run export-helm-values` gibt dem Chart einen Wert für jede Einstellung aus `config.env`, für die es einen gibt, und nennt die anderen. Die, die ein Umzug am meisten braucht:

| `config.env` | Der Wert des Charts |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword` oder `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password` oder `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password` oder `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` der Enterprise Edition oder `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Eine Einstellung, die OneUptime liest, für die das Chart aber keinen Wert hat, etwa `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Wenn `DATABASE_HOST`, `CLICKHOUSE_HOST` oder `VALKEY_HOST` einen eigenen Server nennt, wird der eigene des Charts ausgeschaltet: `postgresql.enabled`, `clickhouse.enabled` oder `valkey.enabled` ist `false`. Die Version des Charts bestimmt die Images, daher ist die Version von `APP_TAG` die `--version`, die Sie installieren.

## Fehlerbehebung

:::details RESTORE meldet, dass eine Tabelle bereits Daten enthält
OneUptime ist vor der Wiederherstellung auf dem neuen ClickHouse gestartet und hat hineingeschrieben. Halten Sie OneUptime erneut an, lassen Sie die Datenbanken laufen, löschen Sie dann die ClickHouse-Datenbank der neuen Installation, die noch nichts von Ihnen enthält, und stellen Sie erneut wieder her. Unter Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Senden Sie unter Kubernetes dieselbe Zeile an `clickhouse-client` im ClickHouse-Pod, wie es die Wiederherstellung tut.
:::

:::details RESTORE meldet „Permission denied“
Die Kopie des Backups gehört dem Benutzer, der sie kopiert hat, und ClickHouse kann sie nicht lesen. Führen Sie die Zeile `chown` der Wiederherstellung erneut aus, dann die Wiederherstellung.
:::

:::details Das Backup meldet, dass das File-Backup bereits existiert
Ein früherer Versuch hat sein Backup im Volume von ClickHouse hinterlassen. Löschen Sie es und sichern Sie dann erneut. Unter Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Führen Sie unter Kubernetes `rm -rf /var/lib/clickhouse/backups/move` im ClickHouse-Pod aus.
:::

:::details pg_restore bricht ab, weil etwas bereits existiert
OneUptime ist vor der Wiederherstellung auf der Datenbank des Charts gestartet und hat seine Tabellen angelegt. Löschen Sie die Datenbank auf der neuen Installation, wo sie noch nichts von Ihnen enthält, legen Sie sie neu an und stellen Sie erneut wieder her:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime startet nicht: ENCRYPTION_SECRET ist nicht der Schlüssel
Die neue Installation hat ein anderes `ENCRYPTION_SECRET` als das, mit dem Ihre Daten verschlüsselt wurden. Setzen Sie das alte, wie [Wenn ENCRYPTION_SECRET nicht zur Datenbank passt](/docs/self-hosted/secrets#wenn-encryption_secret-nicht-zur-datenbank-passt) beschreibt, und starten Sie OneUptime erneut.
:::

## Nächste Schritte

:::cards
- [Backups](/docs/installation/backups): Die geplanten Backups der Enterprise Edition, die eine Installation ebenfalls umziehen.
- [Kubernetes und Helm](/docs/installation/kubernetes): OneUptime auf Ihrem eigenen Cluster betreiben.
- [Geheimnisse](/docs/self-hosted/secrets): Jeder Schlüssel einer Installation und was eine Änderung daran kaputt macht.
:::
