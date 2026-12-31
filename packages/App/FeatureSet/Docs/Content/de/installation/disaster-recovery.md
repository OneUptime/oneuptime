# Notfallwiederherstellung

Was Sie mit einem Datenträger, einem Volume oder einem ganzen Server verlieren, wie viele Daten jede Art des Sicherns verlieren kann, wie lange eine Wiederherstellung dauert und wie Sie prüfen, ob sich Ihre Backups wiederherstellen lassen, bevor Sie sie brauchen. Die Befehle sind die von OneUptime 18.4, seinen Skripten und seinem Helm-Chart.

:::cards
- [Was jedes Volume enthält](#was-jedes-volume-enthält): Was sein Verlust kostet, wie Sie es wiederherstellen und ob OneUptime es Ihnen meldet.
- [Wie viel ein Backup verlieren kann](#wie-viel-ein-backup-verlieren-kann): Der Wiederherstellungspunkt und eine ungefähre Wiederherstellungszeit jeder Art des Sicherns.
- [Eine Wiederherstellung üben](#eine-wiederherstellung-üben): Ein Backup dort wiederherstellen, wo es nichts ersetzt, es prüfen und die Zeit messen.
- [Diese Dinge außerhalb des Servers aufbewahren](#diese-dinge-außerhalb-des-servers-aufbewahren): Die Backups, die Schlüssel und die Lizenz.
- [Wann Sie VALKEY_APPEND_ONLY einschalten](#wann-sie-valkey_append_only-einschalten): Selten, und nur wo ein Valkey läuft. Sein Neustart verliert keine Arbeit aus den Warteschlangen.
:::

## Was jedes Volume enthält

OneUptime speichert seine Daten in zwei Datenspeichern. PostgreSQL enthält alles, was Sie eingerichtet haben: Verlieren Sie es ohne Backup, fangen Sie bei null an. ClickHouse enthält die Telemetrie, ohne die OneUptime laufen kann. Wo zusätzlich ein Valkey läuft, wie auf Kubernetes, enthält es Caches, Zähler und Sperren, die OneUptime neu anlegt.

### Volumes bei Docker Compose

Docker Compose speichert jeden Datenspeicher in einem Docker-Volume, das nach dem Projekt benannt ist: `oneuptime_` und der Name des Volumes, sofern Sie `COMPOSE_PROJECT_NAME` nicht geändert haben. `docker volume ls` listet sie auf.

| Volume | Was es enthält | Was sein Verlust kostet | Wie Sie es wiederherstellen | Meldet OneUptime es Ihnen? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Alles, was Sie eingerichtet haben: Projekte, Monitore, Vorfälle, Bereitschaftsrichtlinien, Statusseiten, Benutzer, hochgeladene Dateien und die eigenen Einstellungen des Servers. | Alles. OneUptime startet wieder als neuer Server, ohne Konten. | Stellen Sie das letzte Backup mit `npm run restore` wieder her (siehe [Sichern und wiederherstellen](/docs/installation/docker-compose#sichern-und-wiederherstellen)) oder das der Enterprise Edition (siehe [Ein Backup wiederherstellen](/docs/installation/backups#ein-backup-wiederherstellen)). | Nein: Es zeigt seine Registrierungsseite, wie ein neuer Server. Solange PostgreSQL nicht antwortet, nennt **OneUptime-Zustand** den Befund **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | Die Daten von PostgreSQL 17, sobald `npm run upgrade-postgres` alles, was `oneuptime_postgres` enthielt, dorthin verschoben hat: `config.env` sagt dann `POSTGRES_VOLUME=postgres-17`. | Alles, wie es der Verlust von `oneuptime_postgres` vor dem Umzug täte. Bis Sie `oneuptime_postgres` entfernen, behält es die Daten von vor dem Umzug, ohne das, was seitdem geschrieben wurde. | Stellen Sie das letzte Backup mit `npm run restore` wieder her, wie für `oneuptime_postgres`. | Nein, wie für `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Logs, Metriken, Traces, Ausnahmen und Monitor-Logs sowie die Aufzeichnungen von ClickHouse Keeper über die Tabellen, die ClickHouse braucht, um in sie zu schreiben. | Die Telemetrie-Historie. OneUptime legt beim Start leere Tabellen an und behält ab dann neue Telemetrie. | Stellen Sie ein ClickHouse-Backup wieder her (siehe [ClickHouse auf dem neuen Server wiederherstellen](/docs/installation/move#clickhouse-auf-dem-neuen-server-wiederherstellen)), oder beginnen Sie mit leeren Tabellen. | Nein. Solange ClickHouse nicht antwortet: **ClickHouse** (`clickhouse`). Wenn sein Datenträger voll wird: **ClickHouse-Festplatte** (`clickhouse-disk`). |
| `oneuptime_valkey` | Nichts, außer wenn ein Valkey läuft, mit `ha` in `COMPOSE_PROFILES`, und `VALKEY_APPEND_ONLY=yes` gesetzt ist: dann den Cache von OneUptime. | Höchstens Zähler wie die der Ratenbegrenzungen: Die Jobs, die auf ihre Ausführung warten, und alles andere, was nicht verloren gehen darf, liegen in PostgreSQL. | Nichts wiederherzustellen. OneUptime füllt seinen Cache erneut. | Nein. Solange Valkey nicht antwortet: **Valkey** (`valkey`). Wenn es nicht auf das Volume schreiben kann: **Valkey-Persistenz** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | Die Malware-Signaturen von ClamAV, wenn `COMPOSE_PROFILES=clamav` es ausführt. | Ein neuer Download der Signaturen. Uploads werden abgelehnt, bis ClamAV antwortet. | Nichts wiederherzustellen: ClamAV lädt sie beim Start herunter. | Nein. |
| `oneuptime_sip-voice-gateway-voices` | Die Piper-Stimmen, die für das SIP Voice Gateway darin abgelegt wurden, wenn `COMPOSE_PROFILES=sip-voice-gateway` es ausführt. | Diese Stimmen. Das Gateway spricht seine Anrufe mit eSpeak-NG, das sein Image enthält, bis sie wieder darin abgelegt sind. | Legen Sie die Piper-Dateien `.onnx` und ihre `.onnx.json`-Dateien wieder darin ab (siehe [Air-Gapped SMS und Anrufe](/docs/self-hosted/air-gapped-sms-and-calls)). | Nein. |
| `oneuptime_telemetry-wal` | Die Logs, Metriken und Traces, die die App angenommen und noch nicht in ClickHouse geschrieben hat, die jedes App-Containers in einem eigenen Ordner. Das Volume ist leer, außer solange ClickHouse nicht erreichbar oder ausgelastet ist. | Diese Telemetrie, obwohl ihren Absendern der Empfang bestätigt wurde. Solange ClickHouse antwortet, nichts: Die App schreibt, was sie annimmt, innerhalb von Sekunden in ClickHouse. | Nichts wiederherzustellen: Docker legt das Volume beim nächsten `npm start` wieder an. Ein Container, der startet, schreibt in ClickHouse, was die angehaltenen Container darin zurückgelassen haben. | Nein. Solange ClickHouse nicht antwortet: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | Den Schlüssel, an dem `probe-1` und `browser-runner` einander erkennen und der bei jedem Start neu erstellt wird. | Nichts. | Nichts wiederherzustellen. | Nein. |

Ohne Valkey hält die `app` im eigenen Speicher, was sonst Valkey hielte. Beim Anhalten schreibt sie es in PostgreSQL, sodass beim Neustarten oder Aktualisieren von OneUptime nichts verloren geht. Wird sie abgeschossen oder fällt ihr Server aus, werden trotzdem alle alarmiert, die sie gerade alarmieren wollte: Verloren gehen nur die letzten Sekunden einiger Zählungen, und wer sich in diesem Moment anmeldete, beginnt von vorn. Geben Sie OneUptime später ein Valkey oder schalten Sie es wieder ab, zieht das Gezählte mit um, und was nicht verloren gehen darf, bleibt in PostgreSQL.

Zwei Dinge im Ordner `oneuptime` sind genauso wichtig:

- **`config.env`** enthält `ENCRYPTION_SECRET` und die anderen Schlüssel, sofern OneUptime keinen davon aus einer Datei liest, etwa aus der, die `ENCRYPTION_SECRET_FILE` nennt: Diese Datei ist genauso wichtig. OneUptime startet nicht auf einer Datenbank, die mit einem anderen `ENCRYPTION_SECRET` verschlüsselt ist, und sein Log und `npm run doctor` nennen den Grund. Auf einer Datenbank aus der Zeit, bevor OneUptime seinen Schlüssel prüfte, startet es, die gespeicherten Anmeldedaten werden als leer gelesen, Anmeldungen mit Passwort schlagen fehl, und **OneUptime-Zustand** nennt den Befund **Verschlüsselungsgeheimnis** (`encryption-secret-mismatch`). Siehe [Geheimnisse](/docs/self-hosted/secrets).
- **`Backups`** enthält die Backups, die `npm run backup` erstellt. Ein Datenträger, der ausfällt, nimmt sie mit, sofern sie nicht vom Server kopiert wurden.

### Volumes bei Kubernetes

Das Chart speichert jeden Datenspeicher auf einem PersistentVolumeClaim, wobei `<release>` der Name Ihres Releases ist. `kubectl get pvc -n <namespace>` listet sie auf.

| Volume | Was es enthält | Was sein Verlust kostet | Wie Sie es wiederherstellen | Meldet OneUptime es Ihnen? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Das integrierte PostgreSQL: alles, was Sie eingerichtet haben, wie bei Docker Compose. | Alles. OneUptime startet wieder als neuer Server, ohne Konten. | Stellen Sie das letzte Backup wieder her: den Snapshot Ihrer Cloud vom Volume, einen Dump (siehe [Das integrierte PostgreSQL aus einem Dump wiederherstellen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)) oder das Backup der Enterprise Edition (siehe [Ein Backup wiederherstellen](/docs/installation/backups#ein-backup-wiederherstellen)). | Nein, wie bei Docker Compose. Solange PostgreSQL nicht antwortet: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Das integrierte ClickHouse: die Telemetrie und die Aufzeichnungen seines Keepers über die Tabellen. | Die Telemetrie-Historie. | Stellen Sie ein ClickHouse-Backup wieder her: das der Enterprise Edition oder das eigene von ClickHouse (siehe [ClickHouse auf Kubernetes wiederherstellen](/docs/installation/move#clickhouse-auf-kubernetes-wiederherstellen)). Oder beginnen Sie mit leeren Tabellen, die der Migrations-Job beim nächsten `helm upgrade` anlegt. | Nein. Solange ClickHouse nicht antwortet: **ClickHouse** (`clickhouse`). Wenn sein Datenträger voll wird: **ClickHouse-Festplatte** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Nur mit `valkey.master.persistence.enabled`: den Cache von OneUptime. | Höchstens Zähler wie die der Ratenbegrenzungen: Die Jobs, die auf ihre Ausführung warten, und alles andere, was nicht verloren gehen darf, liegen in PostgreSQL. | Nichts wiederherzustellen. | Nein. Solange es nicht antwortet: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Mit CloudNativePG: eine Kopie von PostgreSQL für jede Instanz. | Eines: nichts, da die anderen dieselben Daten enthalten. Der Verlust des Volumes der primären Instanz kann die letzten Schreibvorgänge kosten, die die Standbys noch nicht erhalten hatten. Alle: alles. | Eines: CloudNativePG baut die Instanz aus den anderen neu auf. Alle: Stellen Sie einen Volume-Snapshot wieder her (siehe [Den CloudNativePG-Cluster aus einem Volume-Snapshot wiederherstellen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Nein. Solange PostgreSQL nicht antwortet: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, eines für jedes ClickHouse-Replikat | Mit dem Altinity-Operator: eine Kopie der Telemetrie für jedes Replikat. | Eines: nichts, solange das andere Replikat dieselben Daten enthält. Alle: die Telemetrie-Historie. | Eines: Sobald das Replikat auf einem neuen Volume läuft, prüfen Sie unter **OneUptime-Zustand > ClickHouse**, ob es aufgeholt hat. Alle: wie beim integrierten ClickHouse. | **OneUptime-Zustand > ClickHouse** nennt ein Replikat, das zurückliegt oder fehlt (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Mit dem Altinity-Operator: ClickHouse Keeper, das die Aufzeichnungen der replizierten Tabellen führt. | Eines: nichts, da die anderen beiden noch übereinstimmen. Mehr als eines: Die Tabellen von ClickHouse können schreibgeschützt werden, und neue Telemetrie wird nicht gespeichert. | Eines: Das neue holt von den anderen beiden auf. Mehr als eines: Sobald Keeper läuft, führen Sie [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) für jede schreibgeschützte Tabelle aus. | **OneUptime-Zustand > ClickHouse** zeigt die schreibgeschützten Replikate und die Keeper-Verbindung (Enterprise Edition). |

Die Schlüssel liegen auf keinem Volume: Das Chart bewahrt sie im Secret `<release>-secrets` auf, sofern Sie sie nicht in Ihren Werten setzen. `helm uninstall` lässt dieses Secret und die Volumes zurück, und das Löschen des Namespace löscht beide. Bewahren Sie eine Kopie der Schlüssel außerhalb des Clusters auf: siehe [Ihre Schlüssel aufbewahren](/docs/installation/kubernetes#ihre-schlüssel-aufbewahren).

Auch die Telemetrie, die die Pods der App und des Ingests angenommen und noch nicht in ClickHouse geschrieben haben, liegt auf keinem Volume: Die Pods eines Deployments behalten keinen Datenträger. Wird ein Pod beendet, während ClickHouse nicht erreichbar ist, übergibt er diese Zeilen einem anderen Pod seines Deployments, der sie in seinem eigenen Write-Ahead-Log aufbewahrt und in ClickHouse schreibt, sobald er kann. Ein Pod, der beendet wird, ohne dass ein anderer läuft oder bevor er damit fertig ist, verliert sie.

## Wie viel ein Backup verlieren kann

Eine Wiederherstellung bringt den Stand zum Zeitpunkt ihres Backups zurück und verliert, was danach geschrieben wurde. Wie viel Sie verlieren können, Ihr Wiederherstellungspunkt, ist also die Zeit zwischen zwei Backups. Wie lange eine Wiederherstellung dauert, Ihre Wiederherstellungszeit, hängt von der Größe der Daten und von Ihren Datenträgern ab.

| Wie Sie sichern | Wiederherstellungspunkt: was eine Wiederherstellung verlieren kann | Wiederherstellungszeit, ungefähr |
| --- | --- | --- |
| `npm run backup`, jede Nacht (Docker Compose) | Bis zu einem Tag: Es läuft um 03:00 Uhr Ortszeit des Servers (`BACKUP_AT`). Nur PostgreSQL, sofern Sie ClickHouse nicht ebenfalls sichern. Geht der Server verloren, bleiben nur die Backups, die von ihm wegkopiert wurden. | Das Zurückkopieren, die Wiederherstellung von PostgreSQL (unten) und einige Minuten, um OneUptime anzuhalten und wieder zu starten. |
| Die Backups der Enterprise Edition | Bis zur Zeit zwischen zwei Backups, von einer Stunde bis zu einer Woche (**Wie oft**), plus die Dauer eines Backups. | Der Download des Backups aus Ihrem Speicher, die Wiederherstellung von PostgreSQL (unten) und die Wiederherstellung von ClickHouse, die sein Backup zurückkopiert. |
| Volume-Snapshots von CloudNativePG (Kubernetes) | Bis zur Zeit zwischen zwei Snapshots: ein Tag mit dem Zeitplan unter [Ihre Daten sichern](/docs/installation/kubernetes#ihre-daten-sichern). Nur PostgreSQL. | Meist Minuten, unabhängig von der Größe: Das Volume des neuen Clusters wird aus dem Snapshot erstellt. |
| Die Snapshots Ihrer Cloud von den Volumes | Bis zur Zeit zwischen zwei Snapshots. | Meist Minuten, unabhängig von der Größe: Jedes Volume wird aus seinem Snapshot erstellt. |
| Ein von Hand erstellter Dump des integrierten PostgreSQL des Charts | Alles seit dem letzten Dump. | Das Zurückkopieren, die Wiederherstellung von PostgreSQL (unten) und die Zeit, um OneUptime anzuhalten und wieder zu starten. |

Zur Einordnung, mit `pg_restore` in einem Job, wie `npm run restore` es ausführt, auf einem ausgelasteten Cloud-Server mit SSD-Speicher und PostgreSQL 15: Die 1.200 Tabellen von OneUptime und ihre 4.900 Indizes, ohne Zeilen, brauchten anderthalb Minuten, und eine 2,5-GB-Tabelle mit drei Indizes, ein Dump von 370 MB, brauchte eine Minute. Rechnen Sie also mit einigen Minuten und etwa einer halben Minute mehr für jedes GB Datenbank. Tabellen mit vielen Indizes und langsamere Datenträger brauchen länger. Bei manchen Clouds liest sich ein aus einem Snapshot erstelltes Volume anfangs langsam, bis seine Daten aus dem Snapshot geholt wurden. Ihre eigenen Zahlen liefert eine Übung: siehe [Eine Wiederherstellung üben](#eine-wiederherstellung-üben).

### Keine Point-in-Time-Wiederherstellung

Keine Edition von OneUptime bietet eine Point-in-Time-Wiederherstellung. Jeder der obigen Wege bringt den Stand zum Zeitpunkt seines Backups oder Snapshots zurück, nie einen Stand dazwischen. Um PostgreSQL auf einen beliebigen Zeitpunkt wiederherzustellen, muss sein Write-Ahead-Log laufend archiviert werden, und das richtet OneUptime nicht ein:

- **Ein eigenes PostgreSQL**, mit [pgBackRest](https://pgbackrest.org) oder [WAL-G](https://github.com/wal-g/wal-g), die sein Write-Ahead-Log in Speicher außerhalb seines Servers archivieren.
- **Ein verwaltetes PostgreSQL**, etwa Amazon RDS, Google Cloud SQL oder Azure Database for PostgreSQL, das die Point-in-Time-Wiederherstellung für so viele Tage vorhält, wie Sie wählen. Siehe [Auf ein verwaltetes PostgreSQL](/docs/installation/move#auf-ein-verwaltetes-postgresql).
- **CloudNativePG mit dem [Barman-Cloud-Plugin](https://cloudnative-pg.io/plugin-barman-cloud/)**, das das Write-Ahead-Log in Objektspeicher archiviert. Das Chart richtet es nicht ein.

Auch ClickHouse hat keine Point-in-Time-Wiederherstellung: Ein ClickHouse-Backup enthält den Stand zum Zeitpunkt seiner Erstellung.

### PostgreSQL und ClickHouse werden zu verschiedenen Zeitpunkten gesichert

`npm run backup` und die Enterprise Edition sichern zuerst PostgreSQL, dann ClickHouse. Das PostgreSQL-Backup enthält den Stand zu Beginn seines Dumps. Das ClickHouse-Backup beginnt, sobald der Dump fertig ist, und enthält jede Tabelle so, wie sie war, als ClickHouse sie las. Das ClickHouse-Backup enthält also etwas mehr: die Telemetrie und die Monitor-Logs der Minuten, die der Dump brauchte, eine halbe Minute für die 2,5-GB-Tabelle oben. Snapshots zweier Volumes liegen so weit auseinander wie die Zeitpunkte, zu denen sie erstellt wurden, sofern Ihr Speicher sie nicht gemeinsam erstellt. Docker Compose hält meist beide Volumes auf einem Datenträger, und ein Snapshot dieses Datenträgers erfasst beide im selben Moment.

Gemeinsam wiederhergestellt, funktionieren die beiden weiterhin zusammen: Die Telemetrie dieser Minuten kann Monitore, Vorfälle oder Dienste nennen, die das wiederhergestellte PostgreSQL nicht hat. Stellen Sie PostgreSQL allein wieder her, behält ClickHouse die seit dem Backup geschriebene Telemetrie, für Monitore und Dienste, die es vielleicht nicht mehr gibt.

## Eine Wiederherstellung üben

Solange ein Backup nicht wiederhergestellt wurde, wissen Sie nicht, ob es sich wiederherstellen lässt. Stellen Sie eines dort wieder her, wo es nichts ersetzt, prüfen Sie, was es enthält, und messen Sie die Zeit: Diese Zeit ist der größte Teil Ihrer Wiederherstellungszeit. Tun Sie es, sobald Ihre Backups laufen, nach jedem großen Upgrade und alle paar Monate.

### Mit Docker Compose üben

`npm run restore` stellt in eine Datenbank mit anderem Namen wieder her, während OneUptime für sich weiterläuft. Führen Sie es ohne `--with-clickhouse` aus, das die Tabellen von ClickHouse ersetzen würde. Zwischen den Übungen stellt `npm run backup -- --verify`, oder `BACKUP_VERIFY=weekly` in `config.env`, den Dump in ein temporäres PostgreSQL wieder her und sagt, ob er sich wiederherstellen lässt: siehe [Prüfen, ob sich ein Backup wiederherstellen lässt](/docs/installation/docker-compose#prüfen-ob-sich-ein-backup-wiederherstellen-lässt).

:::steps
#### Die Wiederherstellung auf eine Übungsdatenbank richten

Setzen Sie `DATABASE_RESTORE_NAME` in `config.env` auf eine Datenbank, die es noch nicht gibt:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Das neueste Backup darin wiederherstellen

```bash
time npm run restore
```

Prüfen Sie, bevor der Befehl nachfragt, ob er `oneuptimedb_rehearsal` als Zieldatenbank nennt. Er prüft, ob `ENCRYPTION_SECRET` in `config.env` der Schlüssel ist, mit dem das Backup erstellt wurde (mit gesetztem `ENCRYPTION_SECRET_FILE` kann er das nicht und meldet das), stellt das Backup in `oneuptimedb_rehearsal` wieder her und lässt OneUptime weiterlaufen. Um mit der Kopie zu üben, die den Server verlassen hat, legen Sie sie zuerst in den Ordner `Backups` und geben ihren Namen an: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Prüfen, was die Übungsdatenbank enthält

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Die Zahlen sind die vom Tag des Backups.

#### Die Übungsdatenbank löschen

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Setzen Sie dann `DATABASE_RESTORE_NAME` in `config.env` wieder auf `oneuptimedb` oder auf Ihren `DATABASE_NAME`, falls Sie ihn geändert haben.
:::

Üben Sie einmal im Jahr den Verlust des ganzen Servers: Folgen Sie auf einem anderen Server [Von Docker Compose zu Docker Compose](/docs/installation/move#von-docker-compose-zu-docker-compose), nur mit dem, was Sie außerhalb des Servers aufbewahren.

### Mit den Backups der Enterprise Edition üben

Üben Sie auf einer Staging-Installation, nie in der Produktion: Eine Wiederherstellung ersetzt die Daten der Installation, auf der sie läuft. Die Staging-Installation stellt das Backup aus einem eigenen Speicher wieder her, behält daher ihre eigenen Backup-Einstellungen und sichert nie in Ihren Produktionsspeicher. Zwischen den Übungen stellt der wöchentliche [Wiederherstellungstest](/docs/installation/backups#wiederherstellungstests) das neueste Backup in temporäre Datenbanken neben den aktiven wieder her, und die Server-Einrichtung zeigt, wann zuletzt einer bestanden hat.

:::steps
#### Ein Backup in einen eigenen Speicher kopieren

Wählen Sie in der Produktion ein Backup, etwa das neueste unter **Einstellungen → Backups**, und kopieren Sie seinen Ordner, `oneuptime/backups/<backup>/` mit allem darin, von Ihrem Ziel in einen Bucket oder Container, der für nichts anderes genutzt wird, unter demselben Pfad. Die Staging-Installation liest und schreibt dann dort, nie in Ihren Produktions-Backups.

#### Ein Staging-OneUptime installieren

Installieren Sie die Enterprise Edition auf einem anderen Server oder Cluster, in der Version, die das Backup erstellt hat, oder einer neueren, mit dem `ENCRYPTION_SECRET` der Produktion (siehe [OneUptime umziehen](/docs/installation/move)). Eine Wiederherstellung braucht keine Lizenz, daher kann auch eine neue Installation in ihrem Testzeitraum wiederherstellen.

#### Das Backup auf Staging wiederherstellen

Richten Sie auf der Staging-Installation unter **Einstellungen → Backups** den eigenen Bucket als Ziel ein. Das Backup wird dort aufgelistet: Stellen Sie es wieder her, wie [Ein Backup wiederherstellen](/docs/installation/backups#ein-backup-wiederherstellen) es beschreibt, und notieren Sie, wie lange es dauert.

#### Staging prüfen und dann entfernen

Melden Sie sich mit einem Konto aus der Produktion an, suchen Sie Ihre Monitore und öffnen Sie **OneUptime-Zustand**: Dort steht kein Befund **Verschlüsselungsgeheimnis**. Die Wiederherstellung hat die eigenen Backup-Einstellungen der Staging-Installation behalten, daher hat sie nie in Ihren Produktionsspeicher gesichert. Deinstallieren Sie sie und löschen Sie ihren Bucket.
:::

### Auf Kubernetes üben

- **Das integrierte PostgreSQL:** Stellen Sie einen Dump in eine neue Datenbank neben der von OneUptime wieder her, während OneUptime weiterläuft: Führen Sie die Schritte 2 und 3 von [Das integrierte PostgreSQL aus einem Dump wiederherstellen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) aus, prüfen Sie die Zeilen und löschen Sie dann die neue Datenbank.
- **CloudNativePG:** Stellen Sie einen Volume-Snapshot in einen eigenen Cluster neben dem von OneUptime wieder her: Führen Sie die Schritte 1 und 2 von [Den CloudNativePG-Cluster aus einem Volume-Snapshot wiederherstellen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) aus, vergleichen Sie seine Daten mit denen von OneUptime und löschen Sie dann diesen Cluster: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Diese Dinge außerhalb des Servers aufbewahren

Eine Kopie auf dem eigenen Datenträger des Servers geht mit diesem Datenträger verloren. Bewahren Sie diese Dinge woanders auf, etwa in einer anderen Region oder einem anderen Cloud-Konto:

- **Die Backups.** Mit Docker Compose kopiert `BACKUP_OFFSITE_DESTINATION` jedes vom Server weg: siehe [Die Backups vom Server kopieren](/docs/installation/docker-compose#die-backups-vom-server-kopieren). Die Enterprise Edition schreibt ihre Backups in einen Speicher, den Sie wählen: Wählen Sie einen Speicher, der nicht auf demselben Server oder Cluster liegt. Bewahren Sie die Snapshots Ihrer Cloud in einer anderen Region oder einem anderen Konto auf, wo Ihre Cloud das erlaubt.
- **Die Schlüssel.** Bei Docker Compose die Datei `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` kopiert sie neben jedes Backup, verschlüsselt mit einer Passphrase, die Sie woanders aufbewahren, etwa in einem Passwort-Manager. Ein Schlüssel, den OneUptime aus einer Datei liest (siehe [Geheimnisse aus Dateien lesen](/docs/self-hosted/hardening#geheimnisse-aus-dateien-lesen)), ist nicht in dieser Kopie: Bewahren Sie die Datei ebenfalls auf. Bei Kubernetes Ihre Werte und das Secret `<release>-secrets`: siehe [Die Werte und Schlüssel kopieren](/docs/installation/move#die-werte-und-schlüssel-kopieren). Ohne `ENCRYPTION_SECRET` startet OneUptime nicht auf einer wiederhergestellten Datenbank.
- **Das Backup-Ziel.** Bei der Enterprise Edition der Bucket, seine Region oder sein Endpunkt und ein Schlüssel, der ihn lesen darf. OneUptime speichert sie in der Datenbank, die die Backups wiederherstellen, daher braucht eine neue Installation sie von anderswo, um die Backups zu finden.
- **Die Lizenz.** Bewahren Sie Ihren Lizenzschlüssel auf: Eine wiederhergestellte Datenbank bringt ihre Lizenz zurück, und eine neue, leere braucht den Schlüssel zur Aktivierung. Ein Offline-Lizenztoken funktioniert nur auf der Installation, für die es ausgestellt wurde. Siehe [Lizenzierung](/docs/self-hosted/enterprise#lizenzierung).

### Offline-Enterprise-Lizenz bei einer Notfallwiederherstellung weiter nutzen

Die `instanceId` einer Enterprise-Installation liegt in PostgreSQL (`GlobalConfig`), und jedes signierte Offline-Lizenztoken ist an diese `instanceId` gebunden:

- Kalte Wiederherstellung (Backup oder Snapshot von PostgreSQL): Wird PostgreSQL auf einem Ersatzserver oder Ersatzcluster wiederhergestellt, ist auch die ursprüngliche `instanceId` wieder da. Das Offline-Lizenztoken der Produktion ist gleich nach der Wiederherstellung weiter gültig, ob es in PostgreSQL wiederhergestellt oder über `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE` eingebunden wurde.
- Warm-Standby (eigene, leere PostgreSQL-Datenbank): Ein von Grund auf neu eingerichteter Standby erzeugt eine andere `instanceId`. Geben Sie einem Warm-Standby ein eigenes Offline-Token, wenn er schon vor dem Failover läuft, oder richten Sie ihn auf eine replizierte oder wiederhergestellte Kopie des PostgreSQL der Produktion, damit er deren `instanceId` übernimmt, wenn er zur Produktion hochgestuft wird.
- Zur Rotation des Kubernetes-Secrets und zu Tokens für nicht produktive Umgebungen siehe [Deklarative Offline-Lizenzierung mit GitOps](/docs/self-hosted/enterprise#deklarative-offline-lizenzierung-mit-gitops).

## Wann Sie VALKEY_APPEND_ONLY einschalten

Selten, und nur wo ein Valkey läuft: auf Kubernetes oder auf Docker Compose mit `ha` in `COMPOSE_PROFILES`. Ohne eines bewirkt die Einstellung nichts. Valkey enthält den Cache von OneUptime sowie kurzlebige Zähler und Sperren. Im Auslieferungszustand hält es nichts auf der Festplatte, sodass ein Neustart, durch einen Neustart des Servers, ein Update seines Images oder einen Absturz, es leert und OneUptime es nach und nach wieder füllt. Die Jobs, die auf ihre Ausführung warten, liegen in PostgreSQL, es geht also keiner verloren.

Schalten Sie es ein, um die Zähler, etwa die der Ratenbegrenzungen, über einen Neustart hinweg zu behalten. Setzen Sie es mit Docker Compose in `config.env` und führen Sie dann `npm start` aus:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey schreibt dann eine Append-only-Datei in sein Volume, höchstens eine Sekunde im Rückstand. Sie belegt Speicherplatz bis etwa `VALKEY_MAX_MEMORY` und Arbeitsspeicher für die Kopie, die Valkey beim Neuschreiben der Datei anlegt. Auf Kubernetes bewirkt `valkey.master.persistence.enabled: true` dasselbe.

Wenn Valkey seine Datei nicht schreiben kann, nennt **OneUptime-Zustand** den Befund **Valkey-Persistenz** (`valkey-persistence-failed`).

## Nächste Schritte

:::cards
- [Sichern und wiederherstellen](/docs/installation/docker-compose#sichern-und-wiederherstellen): `npm run backup` und `npm run restore` mit Docker Compose.
- [Backups](/docs/installation/backups): Die Backups der Enterprise Edition, nach Zeitplan, in Speicher, der Ihnen gehört.
- [OneUptime umziehen](/docs/installation/move): Eine Installation auf einem neuen Server oder Cluster wiederherstellen.
:::
