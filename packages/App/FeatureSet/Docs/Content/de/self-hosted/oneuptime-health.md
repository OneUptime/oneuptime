# OneUptime-Zustand

OneUptime prüft sich alle 5 Minuten selbst: seine Datenbanken, seine Hintergrundjobs, seine Sonden, seine Adresse und seine Einstellungen. Was Aufmerksamkeit braucht, steht oben auf der Seite **OneUptime-Zustand** im Admin-Dashboard, das Schlimmste zuerst. Auf dem Server geben `npm run doctor` mit Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` beim eigenständigen Schnellstart sowie `helm test` und `diagnose.sh` auf Kubernetes dieselben Befunde aus. Jeder Befund verlinkt auf seinen Abschnitt auf dieser Seite oder auf die Anleitung, die ihn vollständig behandelt.

:::cards
- [Bevor Sie beginnen](#bevor-sie-beginnen): Wo die Befunde aufgelistet sind, und die Befehle, die diese Seite verwendet.
- [Datenspeicher, die nicht antworten](#datenspeicher-die-nicht-antworten): PostgreSQL, ClickHouse und Valkey.
- [Zustand von PostgreSQL](#zustand-von-postgresql): Verbindungen, der Pool von OneUptime, Warten auf Sperren, lange Transaktionen, aufgeblähte Tabellen, Alter der Transaktions-IDs, der Datenträger und die Replikations-Slots, das Lesereplikat, ein Pooler und das TLS-Zertifikat von PostgreSQL.
- [Zustand von Valkey](#zustand-von-valkey): Seine Verdrängungsrichtlinie, sein Arbeitsspeicher, seine Verbindungen und das Speichern auf dem Datenträger.
- [Zustand von ClickHouse](#zustand-von-clickhouse): Abgewiesene Einfügungen, Mutationen, Parts, sein Datenträger und sein Schema.
- [Telemetrie und Uhren](#telemetrie-und-uhren): Abgewiesene Telemetrie und Uhren, die nicht übereinstimmen.
- [Sonden](#sonden): Batching, Pings, der synthetische Browser und Replikate.
- [Adresse und Zertifikate](#adresse-und-zertifikate): Besucheradressen, Live-Aktualisierungen, der Proxy vor OneUptime, TLS und Ihre eigene Zertifizierungsstelle.
- [Einstellungen, Lizenz und Nachrichten](#einstellungen-lizenz-und-nachrichten): Umgebungsvariablen, Migrationen beim Start, die Zwei-Faktor-Authentifizierung der Master-Admins, die Enterprise-Lizenz, Nachrichtenversand und benutzerdefinierte Kanäle sowie Slack und Microsoft Teams.
- [Vom Host und vom Cluster aus gesehen](#vom-host-und-vom-cluster-aus-gesehen): Was der geplante Doctor auf dem Server oder im Cluster gefunden hat, und wenn seine Berichte ausbleiben.
- [Prüfungen, die nicht laufen konnten](#prüfungen-die-nicht-laufen-konnten): Wenn OneUptime nicht lesen konnte, was es prüft.
- [Befunde mit eigener Anleitung](#befunde-mit-eigener-anleitung): Migrationen und Upgrades, Hintergrundjobs und geplante Jobs, Prozesse und Releases, die abgewiesenen Einfügungen und die Aufbewahrung von ClickHouse, die Geheimnisse, der Heartbeat, das Netzwerk, die Callbacks von Twilio und Updates.
:::

## Bevor Sie beginnen

Befehle für Docker Compose laufen auf dem Server, in dem Ordner, in dem OneUptime installiert wurde. Befehle für Kubernetes verwenden den Release-Namen `my-oneuptime`, wie in [Kubernetes und Helm](/docs/installation/kubernetes): Setzen Sie Ihren an seine Stelle, und fügen Sie jedem `-n <namespace>` hinzu, wenn OneUptime nicht im aktuellen Namespace von kubectl läuft. Die Befehle erreichen das PostgreSQL, ClickHouse und Valkey, die mit OneUptime geliefert werden. Betreiben Sie Ihre eigenen, führen Sie dieselben Abfragen mit Ihrem eigenen Client aus.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Eigenständiger Schnellstart
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Führen Sie sie neben `compose.quickstart.yml` aus. Der Doctor läuft auf dem eigenen Image von OneUptime und braucht daher weder das Repository noch Node.js: siehe [Eigenständiger Schnellstart](/docs/installation/docker-compose#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` gibt dasselbe aus und prüft außerdem die Pods, die Volumes und den Ingress: siehe [Fehlerbehebung](/docs/installation/kubernetes#fehlerbehebung).
:::

## Datenspeicher, die nicht antworten

### PostgreSQL antwortet nicht

PostgreSQL enthält Projekte, Monitore, Vorfälle, Statusseiten und Benutzer. Solange es nicht antwortet, kann OneUptime nichts lesen oder speichern. Die üblichen Ursachen, die wahrscheinlichste zuerst: Sein Container oder Pod ist angehalten oder startet immer wieder neu, sein Datenträger ist voll, das Passwort, mit dem sich OneUptime verbindet, ist nicht das von PostgreSQL, ihm ist der Arbeitsspeicher ausgegangen, oder jede Verbindung ist belegt.

Sagt der Befund, dass der Datenträger von PostgreSQL voll ist, siehe [PostgreSQL-Festplatte](#postgresql-festplatte). Sagt er, dass der Pool von OneUptime voll ist, während PostgreSQL antwortet, dann läuft PostgreSQL: siehe [PostgreSQL-Verbindungspool](#postgresql-verbindungspool).

:::tabs
@tab Docker Compose
Prüfen Sie, ob es läuft, und lesen Sie, warum es angehalten hat:

```bash
npm run ps
npm run logs -- postgres
df -h
```

Ein voller Datenträger: Geben Sie Platz auf dem Server frei und führen Sie dann `npm start` aus. `password authentication failed` im Log: Setzen Sie `DATABASE_PASSWORD` in `config.env` auf das Passwort zurück, mit dem PostgreSQL angelegt wurde, und führen Sie dann `npm start` aus. Andernfalls führen Sie `npm start` aus, um es erneut zu starten.
@tab Kubernetes
Prüfen Sie, ob es läuft, und lesen Sie, warum es angehalten hat:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` in `kubectl describe`: Erhöhen Sie `postgresql.primary.resources.limits.memory` in Ihren Helm-Werten. Ein voller Datenträger: Erhöhen Sie `postgresql.primary.persistence.size`. Führen Sie dann `helm upgrade` aus. Mit Ihrem eigenen PostgreSQL (`externalPostgres`) prüfen Sie, ob es läuft und ob dieser Cluster es erreicht.
:::

### ClickHouse antwortet nicht

ClickHouse enthält Logs, Metriken, Traces und Monitorergebnisse. Solange es nicht antwortet, wird nichts davon gespeichert. Monitore für Logs, Metriken und Traces warten darauf. Alle anderen Monitore, Vorfälle und Bereitschaftsalarmierungen laufen weiter. OneUptime startet auch ohne es und nutzt es, sobald es antwortet. Die üblichen Ursachen: Sein Container oder Pod ist angehalten, sein Datenträger ist voll, oder ihm ist der Arbeitsspeicher ausgegangen.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

Ein voller Datenträger: Geben Sie Platz auf dem Server frei, schalten Sie auf der Seite **ClickHouse** unter „OneUptime-Zustand“ die automatische Bereinigung ein und führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` in `kubectl describe`: Erhöhen Sie `clickhouse.resources.limits.memory`. Ein voller Datenträger: Erhöhen Sie `clickhouse.persistence.size`. Führen Sie dann `helm upgrade` aus.
:::

### Valkey antwortet nicht

Valkey enthält den Cache von OneUptime, die Zähler seiner Ratenbegrenzungen und seine Sperren und überträgt die Live-Updates. Solange es nicht antwortet, fallen die Live-Updates aus, und niemand kann sich anmelden, da sich die Versuche nicht zählen lassen. Monitore, Bereitschaftsalarmierungen und die übrigen Hintergrundjobs laufen weiter. OneUptime startet auch ohne es und nutzt es, sobald es antwortet. Die üblichen Ursachen: Sein Container oder Pod ist angehalten, ihm ist der Arbeitsspeicher ausgegangen, oder das Passwort, mit dem sich OneUptime verbindet, ist nicht das von Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Der letzte Befehl antwortet mit `PONG`, wenn Valkey funktioniert. Führen Sie `npm start` aus, um es erneut zu starten. Prüfen Sie bei einem eigenen Valkey, dass `VALKEY_HOST` in `config.env` es nennt und dass der Server es erreicht.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` in `kubectl describe pod`: Erhöhen Sie `valkey.master.resources.limits.memory` und führen Sie dann `helm upgrade` aus.
:::

## Zustand von PostgreSQL

### PostgreSQL-Verbindungen

PostgreSQL ist nahe an `max_connections`. Sobald jede Verbindung belegt ist, lehnt es neue ab, und Anfragen und Hintergrundjobs schlagen fehl.

„OneUptime-Zustand“ zählt jede Verbindung und misst sie an dem, was die Rolle von OneUptime öffnen kann, und bewertet sie überall nach derselben Regel: in seinen Befunden, auf **Zustand > Kapazität** und in dessen E-Mails sowie in den Ausfallbenachrichtigungen. Ab 80 % ist es einen Blick wert: Kapazität meldet, dass das Limit nahe ist, und schickt den Master-Admins eine E-Mail. Ab 90 % ist es zu beheben: Die E-Mail von Kapazität wird als kritisch markiert, und eine Ausfallbenachrichtigung wird verschickt. Die Benachrichtigung meldet, dass es vorbei ist, sobald die Zahl wieder unter 80 % liegt.

:::tabs
@tab Docker Compose
Sehen Sie nach, wer die Verbindungen hält:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Betreiben Sie PgBouncer: Starten Sie das Profil `pgbouncer` von `docker-compose.scale.yml`, mit `DATABASE_HOST=pgbouncer` und `DATABASE_PORT=6432` in `config.env`. Oder erhöhen Sie `POSTGRES_MAX_CONNECTIONS` in `config.env`. Führen Sie dann `npm start` aus.
@tab Kubernetes
Sehen Sie nach, wer die Verbindungen hält:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Setzen Sie `pgbouncer.enabled: true` in Ihren Helm-Werten. Oder erhöhen Sie `max_connections` von PostgreSQL und senken Sie `deployment.databaseMaxOpenConnections`, die Verbindungen, die jeder Pod öffnet. Führen Sie dann `helm upgrade` aus.
:::

### PostgreSQL-Verbindungspool

Jeder Prozess von OneUptime öffnet höchstens eine festgelegte Zahl von Verbindungen zu PostgreSQL, seinen Pool: standardmäßig 50. Der Pool war zu Beginn und am Ende der Prüfung voll, und Abfragen haben auf eine Verbindung gewartet. Eine Abfrage, die zu lange wartet, schlägt fehl. Die übliche Ursache sind langsame oder blockierte Abfragen, die ihre Verbindungen halten: **PostgreSQL-Sperrwartezeiten** und **Lange PostgreSQL-Transaktionen** nennen die Sitzungen, die ihnen im Weg stehen, also beheben Sie diese zuerst. Wenn die Abfragen eines Prozesses warten, bis sie fehlschlagen, sagt sein Befund **PostgreSQL**, dass der Pool voll ist, während PostgreSQL antwortet, und diese Lösung gilt auch dafür.

:::tabs
@tab Docker Compose
Sehen Sie nach, welche Container Verbindungen halten, in welchem Zustand, und welche Abfragen am längsten laufen:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Braucht OneUptime mehr Verbindungen, setzen Sie `DATABASE_MAX_OPEN_CONNECTIONS` in `config.env` höher als 50, den Standardwert, sodass die Pools aller Container zusammen innerhalb von `max_connections` von PostgreSQL (`POSTGRES_MAX_CONNECTIONS`) bleiben. Führen Sie dann `npm start` aus.
@tab Kubernetes
Sehen Sie nach, welche Pods Verbindungen halten, in welchem Zustand, und welche Abfragen am längsten laufen:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Braucht OneUptime mehr Verbindungen, erhöhen Sie `deployment.databaseMaxOpenConnections` in Ihren Helm-Werten oder das eigene `databaseMaxOpenConnections` einer Komponente, sodass die Pools aller Pods zusammen innerhalb von `max_connections` von PostgreSQL bleiben. Führen Sie dann `helm upgrade` aus.
:::

### Warten auf Sperren in PostgreSQL

Abfragen warten auf Sperren, die andere Abfragen halten. Anfragen und Hintergrundjobs, die dieselben Zeilen brauchen, warten mit ihnen. Die übliche Ursache ist eine lange Transaktion oder eine Abfrage, die ein angehaltener Prozess weiterlaufen ließ.

Die Seite **PostgreSQL** unter „OneUptime-Zustand“ listet sie im Abschnitt **Warten auf Sperren** auf, in jeder Edition: jede wartende Abfrage, die Abfrage, die ihre Sperre hält, und die Anweisungen, die diese beenden. Führen Sie sie wie unten mit `psql` aus: Die erste bricht die Abfrage ab, und die zweite beendet ihre Verbindung, was auch eine offen gelassene Transaktion beendet.

:::tabs
@tab Docker Compose
Listen Sie jede wartende Abfrage auf, die Abfrage, die sie blockiert, und wie lange sie schon wartet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie die blockierende Abfrage mit ihrer `blocking_pid`, zuerst behutsam:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Listen Sie jede wartende Abfrage auf, die Abfrage, die sie blockiert, und wie lange sie schon wartet:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie die blockierende Abfrage mit ihrer `blocking_pid`, zuerst behutsam:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Lange PostgreSQL-Transaktionen

Eine Transaktion ist seit mehr als einer Stunde offen, daher kann Vacuum die Zeilen nicht entfernen, die sie noch sehen könnte: Tabellen und ihre Indizes wachsen, und Abfragen werden langsamer. Die eigenen Sitzungen von OneUptime können keine so lange offen halten. Ein anderer Client seiner Datenbank kann es: ein `psql`, das nach `BEGIN` offen gelassen wurde, ein langer `pg_dump`, ein Reporting-Tool, eine vorbereitete Transaktion, die niemand committet hat, oder ein Replikations-Slot, dessen Standby oder Consumer zurückgefallen ist. Der Befund sagt, welcher es ist: die Sitzung mit ihrer Prozess-ID, die vorbereitete Transaktion mit ihrer gid oder der Replikations-Slot. Nach 6 Stunden, oder sobald sie Vacuum um mehr als 100 Millionen Transaktions-IDs zurückhält, ist es zu beheben. Lassen Sie ein Backup oder eine Wiederherstellung zu Ende laufen, sofern sie nicht hängt, und beenden Sie nie eine Sitzung, die eine Migration von OneUptime ausführt: Eine Migration, die mittendrin beendet wird, beginnt beim nächsten Start von vorn.

:::tabs
@tab Docker Compose
Listen Sie die am längsten offenen Transaktionen und die vorbereiteten Transaktionen auf:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie die Sitzung, die der Befund nennt, mit ihrer Prozess-ID, was ihre Transaktion zurückrollt. Committen Sie eine vorbereitete Transaktion mit ihrer gid oder rollen Sie sie zurück, so wie es die Anwendung täte, die sie vorbereitet hat:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Löschen Sie einen Replikations-Slot, dessen Standby oder Consumer verschwunden ist, wie [PostgreSQL-Replikations-Slot](#postgresql-replikations-slot) zeigt.
@tab Kubernetes
Listen Sie die am längsten offenen Transaktionen und die vorbereiteten Transaktionen auf:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie die Sitzung, die der Befund nennt, mit ihrer Prozess-ID, was ihre Transaktion zurückrollt. Committen Sie eine vorbereitete Transaktion mit ihrer gid oder rollen Sie sie zurück, so wie es die Anwendung täte, die sie vorbereitet hat:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Löschen Sie einen Replikations-Slot, dessen Standby oder Consumer verschwunden ist, wie [PostgreSQL-Replikations-Slot](#postgresql-replikations-slot) zeigt.
:::

### Aufgeblähte PostgreSQL-Tabellen

Eine Tabelle enthält mehr als eine Million tote Zeilen, über ein Fünftel ihrer lebenden Zeilen, und Vacuum hat sie seit einem Tag nicht bereinigt. Tote Zeilen sind das, was Updates und Löschungen zurücklassen, bis Vacuum sie entfernt: Bis dahin wachsen die Tabelle und ihre Indizes, und die Abfragen, die sie lesen, werden langsamer. Wenn etwas Vacuum zurückhält, nennt der Befund es: Beenden Sie das zuerst, wie [Lange PostgreSQL-Transaktionen](#lange-postgresql-transaktionen) zeigt, denn Vacuum kann keine Zeile entfernen, die noch gehalten wird.

:::tabs
@tab Docker Compose
Sehen Sie die Tabellen mit den meisten toten Zeilen, wann Vacuum zuletzt über jede lief und ob Autovacuum eingeschaltet ist:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Führen Sie Vacuum für die Tabelle aus, die der Befund nennt:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Passiert es wieder, prüfen Sie, ob Autovacuum eingeschaltet ist, für PostgreSQL und für diese Tabelle.
@tab Kubernetes
Sehen Sie die Tabellen mit den meisten toten Zeilen, wann Vacuum zuletzt über jede lief und ob Autovacuum eingeschaltet ist:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Führen Sie Vacuum für die Tabelle aus, die der Befund nennt:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Passiert es wieder, prüfen Sie, ob Autovacuum eingeschaltet ist, für PostgreSQL und für diese Tabelle.
:::

### Alter der Transaktions-IDs in PostgreSQL

PostgreSQL nummeriert Transaktionen und muss alte Zeilen einfrieren, bevor die Nummern ausgehen. Wenn Autovacuum nicht hinterherkommt, wächst die älteste Transaktions-ID auf das Limit zu, an dem PostgreSQL keine Schreibvorgänge mehr annimmt, um die Daten zu schützen. Die üblichen Ursachen: Autovacuum ist aus oder zu langsam, oder eine Transaktion, die lange offen geblieben ist, hindert es daran, Zeilen einzufrieren.

:::tabs
@tab Docker Compose
Sehen Sie das Alter jeder Datenbank, die ältesten Tabellen und Transaktionen, die offen bleiben:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie eine Transaktion, die seit Stunden offen ist, mit `pg_terminate_backend(<pid>)`, und frieren Sie die ältesten Tabellen ein:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Sehen Sie das Alter jeder Datenbank, die ältesten Tabellen und Transaktionen, die offen bleiben:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Beenden Sie eine Transaktion, die seit Stunden offen ist, mit `pg_terminate_backend(<pid>)`, und frieren Sie die ältesten Tabellen ein:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL-Festplatte

Das Volume von PostgreSQL füllt sich, oder PostgreSQL hat einen Schreibvorgang abgelehnt, weil sein Datenträger voll ist. Jeder Vorfall, jede Warnung, jede Statusänderung eines Monitors und jedes Bereitschaftsereignis wird in PostgreSQL gespeichert. Sobald sein Datenträger voll ist, lehnt es jeden Schreibvorgang ab, und es hält an, sobald es sein WAL nicht schreiben kann: OneUptime hält mit ihm an. OneUptime misst alle Datenbanken und das WAL an der Größe des Volumes: ab 80 % Belegung einen Blick wert, ab 90 % zu beheben. **Zustand > Kapazität** schickt den Master-Admins ebenfalls eine E-Mail. Ein abgelehnter Schreibvorgang wird bis 10 Minuten nach dem letzten gemeldet, bei jeder Installation. Wenn ein Replikations-Slot, den nichts nutzt, WAL auf dem Volume zurückhält, nennt der Befund ihn: siehe [PostgreSQL-Replikations-Slot](#postgresql-replikations-slot).

:::tabs
@tab Docker Compose
Das mitgelieferte PostgreSQL speichert seine Daten im Volume `postgres`, auf dem eigenen Datenträger des Servers, den der Befund **ClickHouse-Festplatte** bereits überwacht. Sehen Sie nach, wie voll der Datenträger ist und was den Platz belegt:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Geben Sie Platz auf dem Datenträger des Servers frei, oder vergrößern Sie ihn. Hat PostgreSQL einen eigenen Datenträger, setzen Sie `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` auf dessen Größe (`500G`, `500Gi` oder Bytes) und führen Sie `npm start` aus, damit OneUptime sagen kann, wie voll er ist. Setzen Sie den Wert erneut, wenn Sie den Datenträger vergrößern.
@tab Kubernetes
Das Chart teilt OneUptime die Größe des Volumes von PostgreSQL mit: `postgresql.primary.persistence.size` (standardmäßig 25Gi) oder `postgresOperator.cnpg.persistence.size` mit CloudNativePG. Für Ihr eigenes PostgreSQL setzen Sie `externalPostgres.volumeSize` auf die Größe seines Datenträgers. Sehen Sie nach, wie voll das Volume ist und ob seine StorageClass es vergrößern kann:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Erhöhen Sie die Größe in Ihren Helm-Werten und führen Sie `helm upgrade` aus: Das Volume wächst an Ort und Stelle, wenn seine StorageClass die Volume-Erweiterung erlaubt. Vergrößern Sie den Datenträger Ihres eigenen PostgreSQL dort, wo es läuft, und setzen Sie dann `externalPostgres.volumeSize` auf seine neue Größe.

Speicher wie `local-path`, das k3s verwendet, `hostPath` oder NFS begrenzt ein Volume nicht auf seine Größe: `df` oben zeigt dann den Datenträger darunter, mit mehr Platz, als der Befund annimmt. Geben Sie OneUptime die Größe dieses Datenträgers über `extraEnv` in Ihren Helm-Werten an, führen Sie `helm upgrade` aus, und setzen Sie den Wert erneut, wenn Sie den Datenträger vergrößern:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Speichert auch ClickHouse seine Daten auf diesem Datenträger, überwacht der Befund **ClickHouse-Festplatte** den ganzen Datenträger.
:::

### PostgreSQL-Replikations-Slot

Ein Replikations-Slot behält jedes WAL-Segment, das sein Standby oder Consumer noch nicht empfangen hat. Wenn nichts den Slot mehr nutzt, etwa ein Standby, der entfernt wurde, oder ein Backup- oder Change-Data-Capture-Tool, das angehalten wurde, behält er sie für immer, und der Datenträger von PostgreSQL füllt sich. Der Befund nennt einen Slot, den nichts nutzt und der mehr als 1 GB WAL behält, und stuft ihn als zu beheben ein, sobald er mehr als 10 GB oder ein Fünftel des Volumes behält. Löschen Sie ihn nur, wenn nichts ihn mehr braucht. Braucht ein Standby oder ein Tool ihn noch, bringen Sie es zurück, damit es aufholt.

:::tabs
@tab Docker Compose
Listen Sie die Slots auf, ob etwas jeden nutzt und wie viel WAL jeder behält:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Löschen Sie den Slot, den der Befund nennt:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Listen Sie die Slots auf, ob etwas jeden nutzt und wie viel WAL jeder behält:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Löschen Sie den Slot, den der Befund nennt:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Mit Ihrem eigenen PostgreSQL führen Sie dieselben Anweisungen mit Ihrem eigenen Client aus.
:::

### Lesereplikat von PostgreSQL

OneUptime sendet Abfragen, die nur lesen, an ein Lesereplikat, und das Replikat antwortet nicht, daher gehen sie stattdessen an den Primärserver. Es geht nichts verloren, aber der Primärserver erledigt die ganze Arbeit.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` und `DATABASE_READ_REPLICA_PORT` in `config.env` nennen das Replikat. Sehen Sie nach, was sie enthalten und warum die App es nicht erreichen konnte:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Starten Sie das Replikat oder korrigieren Sie seine Adresse, und führen Sie dann `npm start` aus. Um es nicht mehr zu verwenden, leeren Sie `DATABASE_READ_REPLICA_HOST` und führen `npm start` aus.
@tab Kubernetes
Mit CloudNativePG richtet das Chart OneUptime auf seinen schreibgeschützten Service aus, wenn `postgresOperator.cnpg.instances` größer als 1 ist. Mit Ihrem eigenen PostgreSQL nennen `externalPostgres.readReplica.host` und `externalPostgres.readReplica.port` das Replikat. Prüfen Sie, ob die Replikate laufen:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Starten Sie das Replikat oder korrigieren Sie seine Adresse, und führen Sie dann `helm upgrade` aus. Um es nicht mehr zu verwenden, setzen Sie `postgresOperator.cnpg.readReplica.enabled: false` oder leeren `externalPostgres.readReplica.host`.
:::

### Sitzungseinstellungen von PostgreSQL

Sind `DATABASE_LOCK_TIMEOUT_MS` und `DATABASE_DISABLE_JIT` gesetzt, fordert OneUptime von PostgreSQL beim Verbinden `lock_timeout` und `jit=off` an. Ein Connection-Pooler vor PostgreSQL, etwa Ihr eigener PgBouncer, hat sie verworfen, sodass eine Abfrage endlos auf eine Sperre warten kann.

:::tabs
@tab Docker Compose
Verbinden Sie sich mit Ihrem eigenen Client über Ihren Pooler und führen Sie `SHOW lock_timeout; SHOW jit;` aus, um zu sehen, was eine Sitzung erhält. Setzen Sie sie für die Datenbank, damit jede Sitzung sie hat, was auch immer der Pooler verwirft:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Oder fügen Sie in der Konfiguration Ihres PgBouncer `options` zu `ignore_startup_parameters` hinzu.
@tab Kubernetes
Der eigene PgBouncer des Charts gibt sie bereits weiter (`pgbouncer.ignoreStartupParameters`), und sein PostgreSQL liefert `lock_timeout` mit. Mit Ihrem eigenen Pooler oder PostgreSQL setzen Sie sie für die Datenbank:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Für ein externes PostgreSQL führen Sie dieselben Anweisungen mit Ihrem eigenen Client aus.
:::

### TLS-Zertifikat von PostgreSQL

OneUptime verbindet sich über TLS mit PostgreSQL, ohne das Zertifikat von PostgreSQL zu prüfen. Die Verbindung ist verschlüsselt, aber wer sich dazwischenschalten kann, kann sich als die Datenbank ausgeben und lesen, was OneUptime ihr sendet. Sobald es das Zertifikat prüft, verbindet sich OneUptime nur, wenn die CA, die Sie angeben, oder ohne Angabe eine öffentliche CA es für den Host signiert hat, mit dem es sich verbindet.

:::tabs
@tab Docker Compose
Sehen Sie nach, was `config.env` verlangt:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Setzen Sie `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, legen Sie die CA, die das Zertifikat von PostgreSQL signiert hat, in `DATABASE_SSL_CA` ab, sofern es keine öffentliche CA war, und führen Sie `npm start` aus. Besteht das Zertifikat die Prüfung nicht, verbindet sich OneUptime nicht, und das Log der App sagt, warum:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Sehen Sie nach, was die App aus Ihren Werten erhält:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Setzen Sie `externalPostgres.ssl.verify: true`, mit der CA, die das Zertifikat von PostgreSQL signiert hat, in `externalPostgres.ssl.ca`, sofern es keine öffentliche CA war, und führen Sie `helm upgrade` aus. Besteht das Zertifikat die Prüfung nicht, verbindet sich OneUptime nicht, und die App und der migrate-Job protokollieren, warum:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Zustand von Valkey

### Verdrängungsrichtlinie von Valkey

Valkey verwirft Schlüssel, um Platz zu schaffen, wenn seine `maxmemory-policy` nicht `noeviction` ist. Die Sperren und Zähler von OneUptime liegen in Valkey, daher kann es eine Sperre oder einen Zähler wortlos verwerfen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

Das eigene Valkey von OneUptime startet mit `noeviction`. Bei Ihrem eigenen setzen Sie `maxmemory-policy noeviction` in seiner Konfiguration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Das Valkey des Charts startet mit `noeviction`: Behalten Sie das bei, wenn Sie `valkey.commonConfiguration` setzen. Bei Ihrem eigenen oder einem verwalteten Valkey setzen Sie dort `maxmemory-policy noeviction`.
:::

### Arbeitsspeicher von Valkey

Valkey ist nahe an seinem `maxmemory` oder hat keins. Sobald es voll ist, lehnt es Schreibvorgänge ab: Niemand kann sich anmelden, und Telemetrie wird abgewiesen.

„OneUptime-Zustand“ bewertet es überall nach derselben Regel: in seinen Befunden, auf **Zustand > Kapazität** und in dessen E-Mails sowie in den Ausfallbenachrichtigungen. Ab 70 % von `maxmemory` ist es einen Blick wert: Kapazität meldet, dass das Limit nahe ist, und schickt den Master-Admins eine E-Mail. Ab 85 % ist es zu beheben: Dort weist OneUptime Telemetrie ab (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, das ab seinem eigenen Schwellenwert zu beheben ist, wenn Sie es niedriger setzen), die E-Mail von Kapazität wird als kritisch markiert, und eine Ausfallbenachrichtigung wird verschickt. Die Benachrichtigung meldet, dass es vorbei ist, sobald Valkey wieder unter 70 % liegt. Ein Valkey ohne `maxmemory` ist ebenfalls einen Blick wert: Es wächst, bis seinem Server der Arbeitsspeicher ausgeht, und wird dann beendet.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Erhöhen Sie `VALKEY_MAX_MEMORY` in `config.env` (`2gb`, wenn leer) und führen Sie dann `npm start` aus. OneUptime hält dort weder Telemetrie noch Hintergrundjobs. Finden Sie daher heraus, was es füllt, etwa ein anderes Programm, das dasselbe Valkey nutzt.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Erhöhen Sie `valkey.master.resources.limits.memory` (`maxmemory` von Valkey ist ein Anteil davon), oder setzen Sie `valkey.maxmemory`. Führen Sie dann `helm upgrade` aus.
:::

### Von Valkey verdrängte Schlüssel

Valkey hat Schlüssel verworfen, um Platz zu schaffen, und mit ihnen Zähler von Ratenbegrenzungen, Sperren oder zwischengespeicherte Daten. Das passiert, wenn die Verdrängungsrichtlinie nicht `noeviction` ist und der Arbeitsspeicher voll ist. Beheben Sie beides, wie in [Verdrängungsrichtlinie von Valkey](#verdrängungsrichtlinie-von-valkey) und [Arbeitsspeicher von Valkey](#arbeitsspeicher-von-valkey).

Valkey zählt die verdrängten Schlüssel ab dem Moment seines Starts. „OneUptime-Zustand“ sagt Ihnen, wie viele es in den letzten 30 Minuten verdrängt hat, zusammen mit der Zahl seit dem Start: Es legt alle paar Minuten einen Stand der Zähler von Valkey in Valkey ab und vergleicht sie. Eine halbe Stunde nach der letzten Verdrängung verschwindet der Befund, und ebenso die Ausfallbenachrichtigung, ohne Neustart von Valkey. Ohne früheren Stand gilt eine Zahl bei einem Valkey, das vor weniger als einer Stunde gestartet ist, als aktuell; eine bei einem Valkey, das schon länger läuft, wird nicht genannt, da OneUptime nicht sagen kann, wann es passiert ist.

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

### Von Valkey abgelehnte Verbindungen

Valkey hat Verbindungen abgelehnt, weil es `maxclients` erreicht hat. Jede Verbindung einer App und eines Workers zählt.

Wie bei verdrängten Schlüsseln sagt Ihnen „OneUptime-Zustand“, wie viele es in den letzten 30 Minuten abgelehnt hat, und der Befund verschwindet eine halbe Stunde nach der letzten. Ab 100 in dieser Zeit ist es zu beheben.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Betreiben Sie weniger `app`- und `worker`-Container, oder erhöhen Sie `maxclients` in der Konfiguration Ihres eigenen Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Senken Sie die Höchstzahl der Replikate, auf die App, Worker und Telemetrie-Writer skalieren, oder erhöhen Sie `maxclients` mit `valkey.commonConfiguration`, und führen Sie dann `helm upgrade` aus.
:::

### Persistenz von Valkey

Valkey konnte nicht auf seinen Datenträger schreiben. Bis es das kann, lehnt es möglicherweise jeden Schreibvorgang mit einem Fehler `MISCONF` ab. Die üblichen Ursachen: ein voller Datenträger, ein Volume, auf das es nicht schreiben kann, oder ein Host, der es keinen Fork ausführen lässt.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Geben Sie Platz auf dem Server frei. Sagt das Log, dass der Fork fehlgeschlagen ist, setzen Sie auf dem Host mit `sysctl` `vm.overcommit_memory = 1`. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Ein volles Volume: Erhöhen Sie `valkey.master.persistence.size` und führen Sie dann `helm upgrade` aus.
:::

### Valkey neu gestartet

Valkey wurde am letzten Tag neu gestartet: Sein Container oder Pod wurde neu gestartet, wegen seines Arbeitsspeichers beendet oder auf einen anderen Knoten verschoben, oder sein Server wurde neu gestartet. Standardmäßig hält Valkey nichts auf der Festplatte und kommt daher leer zurück. Kein Job aus den Warteschlangen geht verloren, denn die Warteschlangen von OneUptime liegen in PostgreSQL. Die Caches, Zähler der Ratenbegrenzungen und Sperren, die Valkey enthielt, legt OneUptime nach und nach neu an. Zu klären ist also, warum es neu gestartet wurde.

Valkey kann seinen Inhalt über einen Neustart hinweg behalten, das hat aber seinen Preis: Es schreibt jede Änderung auf die Festplatte, in eine Append-only-Datei, die jede Sekunde synchronisiert wird. Das belegt Speicherplatz und fügt auf einer langsamen Festplatte etwas Latenz hinzu. Auf Kubernetes wird außerdem sein Speicherlimit niedriger gesetzt, damit Platz für das Neuschreiben der Datei bleibt.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Um den Inhalt von Valkey über einen Neustart hinweg zu behalten, setzen Sie `VALKEY_APPEND_ONLY=yes` in `config.env` und führen dann `npm start` aus. Valkey startet dafür einmal neu, und dieser Neustart behält seinen Inhalt nicht.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Um den Inhalt von Valkey über einen Neustart hinweg zu behalten, setzen Sie `valkey.master.persistence.enabled: true`, auf einer schnellen Festplatte, und führen dann `helm upgrade` aus. Kubernetes lässt ein Upgrade dem Valkey-StatefulSet kein Volume hinzufügen, löschen Sie daher vorher das StatefulSet und lassen Sie seinen Pod laufen: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Zustand von ClickHouse

### Gegendruck bei Einfügungen in ClickHouse

ClickHouse weist Einfügungen ab, daher hält OneUptime Telemetrie zurück, und seine Worker warten. Die üblichen Ursachen: Sein Datenträger ist fast voll, die Merges sind im Rückstand ([Aktive Parts von ClickHouse](#aktive-parts-von-clickhouse)), oder zu viele Einfügungen laufen gleichzeitig.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Geben Sie Speicherplatz frei, senken Sie dann `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` in `config.env`, damit weniger Einfügungen gleichzeitig laufen, und führen Sie `npm start` aus.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Erhöhen Sie `clickhouse.persistence.size`, wenn der Datenträger fast voll ist, und senken Sie `app.telemetryFanInMaxConcurrentInserts` (und mit `worker.enabled` `worker.telemetryFanInMaxConcurrentInserts`), damit weniger Einfügungen gleichzeitig laufen. Führen Sie dann `helm upgrade` aus.
:::

Auf der Seite **ClickHouse** unter „OneUptime-Zustand“ zeigt **ClickHouse-Kapazität** die Datenträger und was jede Tabelle enthält, und **Mutationen und Merges** zeigt die laufenden Merges und die Einstellungen, die Einfügungen und Merges begrenzen.

### Mutationen von ClickHouse

ClickHouse konnte Mutationen nicht ausführen: die Anweisungen `ALTER TABLE ... DELETE` und `UPDATE`, die Aufbewahrung und Bereinigung verwenden. Eine fehlgeschlagene Mutation wird wiederholt und hält die nachfolgenden Mutationen auf ihrer Tabelle auf.

Die Seite **ClickHouse** unter „OneUptime-Zustand“ listet sie im Abschnitt **Mutationen und Merges** auf, in jeder Edition: jede Mutation, die ClickHouse nicht abgeschlossen hat, warum jede fehlgeschlagen ist, und die Anweisung, die sie abbricht. Beheben Sie, woran sie gescheitert ist, oft ein voller Datenträger. Um eine abzubrechen, die nicht gelingen kann, führen Sie ihre Anweisung wie unten mit `clickhouse-client` aus.

:::tabs
@tab Docker Compose
Listen Sie die fehlgeschlagenen Mutationen auf, jeweils mit dem Grund:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Beheben Sie, was `latest_fail_reason` nennt, oft einen vollen Datenträger. Um eine Mutation zu beenden, die nicht gelingen kann, setzen Sie die Anweisung, die die Seite zeigt, zwischen die Anführungszeichen:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Listen Sie die fehlgeschlagenen Mutationen auf, jeweils mit dem Grund:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Beheben Sie, was `latest_fail_reason` nennt, oft einen vollen Datenträger. Um eine Mutation zu beenden, die nicht gelingen kann, setzen Sie die Anweisung, die die Seite zeigt, zwischen die Anführungszeichen:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Aktive Parts von ClickHouse

Jede Einfügung schreibt einen Part, und ClickHouse führt Parts im Hintergrund zusammen. Eine Partition mit zu vielen aktiven Parts bedeutet, dass die Merges im Rückstand sind; bei 300 weist ClickHouse Einfügungen in sie ab. Die üblichen Ursachen: viele kleine Einfügungen oder ein ClickHouse, dem für seine Merges CPU oder Datenträgergeschwindigkeit fehlt.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime bündelt Einfügungen von Telemetrie bereits. Machen Sie die Bündel größer und seltener: Setzen Sie `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` in `config.env`, und führen Sie dann `npm start` aus. Die Einfügungen laufen dann nacheinander, jede mit dem, was inzwischen angekommen ist, und neue Telemetrie erscheint ein bis zwei Sekunden später. Geben Sie dem Server mehr CPU, wenn die Merges weiterhin zurückfallen.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime bündelt Einfügungen von Telemetrie bereits. Machen Sie die Bündel größer und seltener, wenn nur ein Pod Telemetrie entgegennimmt: Setzen Sie `app.telemetryFanInMaxConcurrentInserts` auf `1` (dasselbe unter `worker` mit `worker.enabled`). Die Einfügungen laufen dann nacheinander, jede mit dem, was inzwischen angekommen ist, und neue Telemetrie erscheint ein bis zwei Sekunden später. Bei mehreren dieser Pods lassen Sie es bei `4`: ClickHouse fasst ihre Einfügungen selbst zusammen, und eine niedrigere Zahl kann mehr Parts erzeugen. Geben Sie ClickHouse mit `clickhouse.resources` mehr CPU. Führen Sie dann `helm upgrade` aus.
:::

### Datenträger von ClickHouse

Der Datenträger von ClickHouse füllt sich. Wenn er voll ist, speichert ClickHouse keine Telemetrie mehr.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Geben Sie dem Datenträger des Servers mehr Platz, oder lassen Sie OneUptime weniger aufbewahren: Schalten Sie im Abschnitt **ClickHouse-Kapazitätsrichtlinie** auf der Seite **ClickHouse** unter „OneUptime-Zustand“ die automatische Bereinigung ein, und verkürzen Sie die Aufbewahrung der Projekte, die am meisten senden.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Erhöhen Sie `clickhouse.persistence.size` und führen Sie `helm upgrade` aus: Das Chart vergrößert das Volume an Ort und Stelle, wenn seine Storage-Klasse das erlaubt. Oder schalten Sie im Abschnitt **ClickHouse-Kapazitätsrichtlinie** auf der Seite **ClickHouse** unter „OneUptime-Zustand“ die automatische Bereinigung ein.
:::

Ein Datenträger, der laut Prognose bald voll ist, hat dieselbe Lösung: [Wann er voll ist](/docs/self-hosted/clickhouse-disk#wann-er-voll-ist) sagt, wie OneUptime das vorhersagt.

### Schema von ClickHouse

Jedes Upgrade gleicht die Tabellen von ClickHouse mit den Modellen des Releases ab. Der Abgleich fügt nur hinzu: Eine Spalte, deren Typ vom Modell abweicht, bleibt, wie sie ist, und eine materialisierte View, die er nicht anlegen kann, wird ausgelassen, sodass die Telemetrie, die diese View füllt, nicht mehr gefüllt wird. Die Seite **Migrationen** unter „OneUptime-Zustand“ listet auf, was der letzte Abgleich nicht tun konnte. Eine Datenmigration des Releases kann es noch ändern. Steht keine mehr aus, eröffnen Sie ein Issue auf dem GitHub von OneUptime mit dem, was diese Seite auflistet: Eine Spalte zu ändern oder eine View neu aufzubauen, ist Aufgabe einer Datenmigration.

:::tabs
@tab Docker Compose
OneUptime gleicht das Schema beim Start ab. Lesen Sie, was der Abgleich protokolliert hat, und den Typ der Spalte in ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Der migrate-Job des Charts gleicht das Schema ab, einmal bei jedem `helm upgrade`. Lesen Sie, was der Abgleich protokolliert hat, und den Typ der Spalte in ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Mit `migrate.enabled: false` gleichen die App-Pods es beim Start ab: Lesen Sie stattdessen `kubectl logs deploy/my-oneuptime-app --tail=2000`.
:::

### Nicht gespeicherte Einträge des Audit-Protokolls

Ein Worker speichert jeden Eintrag des Audit-Protokolls in ClickHouse und versucht es etwa einen Tag lang erneut, wenn ClickHouse ihn abweist. Der Befund sagt, wie viele Einträge mindestens noch nicht gespeichert sind: Die Warteschlange des Audit-Protokolls behält die Jobs, die sie enthalten, die letzten 10.000 Jobs, bis ein Master-Admin sie wiederholt oder verwirft, und die Einträge sind nirgendwo sonst gespeichert. Finden Sie zuerst heraus, warum ClickHouse Einfügungen abweist, etwa wegen eines Datenträgers ohne Platz: siehe [Wenn ClickHouse Telemetrie abweist](/docs/self-hosted/clickhouse-disk#wenn-clickhouse-telemetrie-abweist). Sobald es sie annimmt, wählen Sie unter diesem Befund auf der ersten Seite von **OneUptime-Zustand** im Admin-Dashboard **Wiederholen**. **Verwerfen** entfernt sie endgültig. Siehe [Wenn Einträge des Audit-Protokolls nicht gespeichert werden konnten](/docs/self-hosted/architecture#wenn-einträge-des-audit-protokolls-nicht-gespeichert-werden-konnten).

:::tabs
@tab Docker Compose
`npm run doctor` sagt, wie viele Einträge nicht gespeichert sind, bis sie gespeichert oder verworfen sind:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` sagt, wie viele Einträge nicht gespeichert sind, bis sie gespeichert oder verworfen sind:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetrie und Uhren

### Abgewiesene Telemetrie

OneUptime weist Telemetrie ab, mit der es nicht Schritt halten kann, und fordert die Absender auf, es später erneut zu versuchen. Es weist die Telemetrie aller Projekte ab, solange Valkey mehr als `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` seines Arbeitsspeichers belegt. Der Puffer, in dem Telemetrie auf ClickHouse wartet, hat eigene Grenzen: siehe [Telemetriepuffer fast voll](#telemetriepuffer-fast-voll). Monitore prüfen in beiden Fällen weiter.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Für alle Projekte: Geben Sie Valkey mit `VALKEY_MAX_MEMORY` in `config.env` mehr Arbeitsspeicher. OneUptime hält dort weder Telemetrie noch Hintergrundjobs. Finden Sie daher heraus, was es füllt, etwa ein anderes Programm, das dasselbe Valkey nutzt. Für ein Projekt: Setzen Sie seine Budgets auf seiner Seite **Ingestion-Budgets**. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Für alle Projekte: Erhöhen Sie `valkey.master.resources.limits.memory`. OneUptime hält dort weder Telemetrie noch Hintergrundjobs. Finden Sie daher heraus, was es füllt, etwa ein anderes Programm, das dasselbe Valkey nutzt. Für ein Projekt: Setzen Sie seine Budgets auf seiner Seite **Ingestion-Budgets**. Führen Sie dann `helm upgrade` aus.
:::

### Telemetriepuffer fast voll

Jeder OneUptime-Prozess, der Telemetrie annimmt, hält sie in einem Puffer auf seinem eigenen Datenträger, bis ClickHouse sie speichert. Speichert ClickHouse Telemetrie langsamer, als sie eintrifft, füllt sich der Puffer: Ab 85 % weist der Prozess die Telemetrie aller Projekte ab, bis der Puffer wieder unter 68 % liegt, und ab halb voll weist er die Telemetrie eines Projekts ab, das die Hälfte des Puffers oder mehr belegt. Die Absender werden aufgefordert, es später erneut zu versuchen. Monitore prüfen in beiden Fällen weiter.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Beheben Sie zuerst, was ClickHouse ausbremst: [Gegendruck bei Einfügungen in ClickHouse](#gegendruck-bei-einfügungen-in-clickhouse) und [Datenträger von ClickHouse](#datenträger-von-clickhouse) beschreiben, wie. Für ein Projekt, das den Großteil des Puffers belegt: Setzen Sie seine Budgets auf seiner Seite **Ingestion-Budgets**. Damit der Puffer mehr aufnehmen kann, bis ClickHouse aufholt, erhöhen Sie `TELEMETRY_FANIN_MAX_PENDING_BYTES` in `config.env`: Der Puffer kann auf dem Datenträger bis zum Vierfachen davon wachsen. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Beheben Sie zuerst, was ClickHouse ausbremst: [Gegendruck bei Einfügungen in ClickHouse](#gegendruck-bei-einfügungen-in-clickhouse) und [Datenträger von ClickHouse](#datenträger-von-clickhouse) beschreiben, wie. Für ein Projekt, das den Großteil des Puffers belegt: Setzen Sie seine Budgets auf seiner Seite **Ingestion-Budgets**. Jeder App-Pod hat seinen eigenen Puffer: Damit er mehr aufnehmen kann, bis ClickHouse aufholt, erhöhen Sie `app.telemetryFanInMaxPendingBytes`; der Puffer kann auf dem Datenträger des Pods bis zum Vierfachen davon wachsen. Führen Sie dann `helm upgrade` aus.
:::

### Uhren stimmen nicht überein

Die Uhr der App von OneUptime und die Uhr eines Datenspeichers weichen voneinander ab. OneUptime vergleicht die Zeiten, die beide schreiben, daher können Monitore und Sonden verspätet oder offline erscheinen, und Diagrammen können Daten fehlen. Schalten Sie die Zeitsynchronisierung mit chrony oder systemd-timesyncd überall dort ein, wo eine Uhr falsch geht.

:::tabs
@tab Docker Compose
Container verwenden die Uhr des Hosts. Prüfen Sie sie auf dem Server und auf dem Host des Datenspeichers, wenn er anderswo läuft:

```bash
timedatectl status
```

`System clock synchronized: no`: Schalten Sie die Zeitsynchronisierung ein, zum Beispiel mit `sudo timedatectl set-ntp true`.
@tab Kubernetes
Pods verwenden die Uhr ihres Knotens. Vergleichen Sie die der App und jedes Datenspeichers mit Ihrer:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Schalten Sie die Zeitsynchronisierung auf jedem Knoten ein, dessen Uhr falsch geht, und auf dem Host des Datenspeichers, wenn er außerhalb des Clusters läuft.
:::

## Sonden

### Sonden-Batching

Eine Sonde betreibt viele Überwachungs-Worker, die jeweils nur wenige Monitore auf einmal abrufen, daher fragt sie PostgreSQL viel öfter nach Arbeit als nötig. Weniger Worker, die jeweils mehr Monitore abrufen, prüfen ebenso viele mit weniger Abfragen.

:::tabs
@tab Docker Compose
`config.env` setzt die beiden Sonden, die OneUptime betreibt: Erhöhen Sie `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (zum Beispiel auf `50`) und senken Sie `GLOBAL_PROBE_1_MONITORING_WORKERS`, und dasselbe für `GLOBAL_PROBE_2_`. Führen Sie dann `npm start` aus. Eine Sonde, die Sie selbst betreiben, nimmt `PROBE_MONITOR_FETCH_LIMIT` und `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Erhöhen Sie `probes.<name>.monitorFetchLimit` (zum Beispiel auf `50`) und senken Sie `probes.<name>.monitoringWorkers` in Ihren Helm-Werten, und führen Sie dann `helm upgrade` aus. Eine Sonde, die Sie selbst betreiben, nimmt `PROBE_MONITOR_FETCH_LIMIT` und `PROBE_MONITORING_WORKERS`.
:::

### ICMP-Pings der Sonde

Die Sonde kann keine nativen ICMP-Pings senden, daher weichen Ping-Monitore aus oder schlagen fehl. Eine Sonde braucht die Capability `NET_RAW` oder einen `net.ipv4.ping_group_range`, der ihren Benutzer einschließt.

Siehe [Was eine Sonde zum Pingen braucht](/docs/probe/custom-probe#was-eine-sonde-zum-pingen-braucht).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

Die Sonden `probe-1` und `probe-2` von OneUptime erhalten `NET_RAW`. Nennt der Befund `no-new-privileges`, sind Ihre Compose-Dateien älter als das Image der Sonde: Führen Sie `npm run update` aus, das beide auf dasselbe Release bringt. Bei einer Sonde, die Sie selbst betreiben, fügen Sie ihrem `docker run` `--cap-add NET_RAW` hinzu oder ihrem Compose-Service `cap_add: [NET_RAW]`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Das Chart setzt für die Pods seiner Sonden den Sysctl `net.ipv4.ping_group_range` auf `0 2147483647`, sodass sie ohne die Capability `NET_RAW` pingen. Kann eine Sonde trotzdem nicht pingen, nehmen Sie diesen Sysctl in `probes.<name>.podSecurityContext.sysctls` in Ihren Helm-Werten auf: Eine Liste, die Sie dort setzen, ersetzt die des Charts.
:::

### Synthetischer Browser der Sonde

Die Sonde kann keine synthetischen Browser-Prüfungen ausführen, weil ihr kein `browser-runner` antwortet. Die Browser laufen in einem zweiten Container neben der Sonde. Der Befund sagt, was die Sonde festgestellt hat, und ein synthetischer Monitor, den keine andere Sonde prüft, wird nicht geprüft, bis er antwortet.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` startet `browser-runner` neben `probe-1`: Führen Sie es aus, wenn die Liste keinen enthält. Wenn das Log sagt, dass Port 4100 belegt ist, setzen Sie `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` in `config.env` auf einen freien Port und führen Sie dann `npm start` aus. Eine Sonde, die Sie selbst betreiben, oder `probe-2` braucht einen eigenen: siehe [Synthetische Monitore ausführen](/docs/probe/custom-probe#synthetische-monitore-ausführen).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Das Chart führt `browser-runner` im Pod jeder Sonde aus. Hat der Pod keinen solchen Container, steht `probes.<name>.browserRunner.enabled` in Ihren Helm-Values auf `false`: Setzen Sie es auf `true`, und führen Sie dann `helm upgrade` aus. Eine Sonde, die Sie selbst betreiben, braucht einen eigenen: siehe [Synthetische Monitore ausführen](/docs/probe/custom-probe#synthetische-monitore-ausführen).
:::

Eine Sonde, die älter als 18.8 ist, führt die Browser selbst aus. Aktualisieren Sie sie, oder geben Sie ihr Chromium und mindestens 512 MiB `/dev/shm`.

### Zustand der Sondenreplikate

Kopien einer Sonde haben Probleme, daher werden ihre Monitore verspätet oder gar nicht geprüft. Jede Art von Problem ist ein eigener Befund: Er nennt die Kopien nach Hostname und die eine Einstellung für diese Art. Im Abschnitt **Sondenreplikate** auf der Seite **Globale Sonden** unter „OneUptime-Zustand“ ist jede Kopie jeder verbundenen Sonde aufgelistet, mit ihrem Hostnamen, ihrer Version, wann sie sich zuletzt gemeldet hat und was mit ihr nicht stimmt.

- **Verworfene Ergebnisse**: Die Sonde konnte Prüfergebnisse nicht an OneUptime übergeben. OneUptime startete neu oder war nicht erreichbar, oder es antwortete „ausgelastet“, während seine Warteschlange voll war, und das Log der Sonde sagt, was davon zutraf. Keine Einstellung der Sonde bringt sie zurück: Beheben Sie das und starten Sie dann die Sonde neu, da die Zählung ab ihrem Start läuft.
- **Synthetische Prüfungen warten**: Die Sonde hat mehr synthetische Prüfungen, als sie gleichzeitig ausführt. Lassen Sie sie mehr ausführen, und geben Sie ihr den Speicher dafür: bis zu 1,5 GiB je Prüfung.
- **Geräteabfragen warten**: Die Sonde fragt so viele Netzwerkgeräte gleichzeitig ab, wie sie darf. Lassen Sie sie mehr abfragen, und geben Sie ihr die passende CPU.
- **Zu wenig CPU**: Die Sonde bleibt stehen, daher können ihre Prüfungen in eine Zeitüberschreitung laufen und ihre Monitore ausgefallen erscheinen. Geben Sie ihr mehr CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Setzen Sie diese in `config.env` für `probe-1`, oder dieselben mit `GLOBAL_PROBE_2_` für `probe-2`, und führen Sie dann `npm start` aus:

- Synthetische Prüfungen warten: Erhöhen Sie `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Sobald es gesetzt ist, setzt `npm start` der Sonde kein Speicherlimit, daher braucht der Server den Arbeitsspeicher.
- Geräteabfragen warten: Erhöhen Sie `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Zu wenig CPU: Die Sonden haben keine CPU-Einstellung. Geben Sie dem Server mehr CPU, oder senken Sie `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Setzen Sie diese in Ihren Helm-Werten und führen Sie dann `helm upgrade` aus:

- Synthetische Prüfungen warten: Erhöhen Sie `probes.<name>.syntheticMonitorMaxConcurrency` und passend dazu `probes.<name>.browserRunner.resources.limits.memory`, etwa 1,5 GiB für jede. Die Sonde führt so viele gleichzeitig aus, wie in ihr Speicherlimit passen, bis zu 4: Solange das Limit sie auf weniger beschränkt, erhöhen Sie das Limit.
- Geräteabfragen warten: Erhöhen Sie `probes.<name>.networkDevicePollConcurrency`.
- Zu wenig CPU: Erhöhen Sie `probes.<name>.resources.requests.cpu` und, falls sie eines hat, ihr CPU-Limit mit.
:::

Eine Sonde, die Sie selbst betreiben, nimmt `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` und `PROBE_MONITORING_WORKERS`.

### Uhr der Sonde

Die Uhr einer globalen Sonde wich bei ihrer Rückmeldung um mehr als 30 Sekunden von der von OneUptime ab, um den Betrag, den der Befund nennt. Einmalcodes, die sie für Monitore erzeugt, die sich damit anmelden, können fehlschlagen, und die Zeiten, die sie ihren Prüfungen aufprägt, weichen um ebenso viel ab. Ab fünf Minuten ist es ein Befund zum Beheben. Schalten Sie die Zeitsynchronisierung mit chrony oder systemd-timesyncd dort ein, wo die Sonde läuft.

:::tabs
@tab Docker Compose
Die Sonden `probe-1` und `probe-2` von OneUptime verwenden die Uhr des Servers. Prüfen Sie sie:

```bash
timedatectl status
```

`System clock synchronized: no`: Schalten Sie die Zeitsynchronisierung ein, zum Beispiel mit `sudo timedatectl set-ntp true`.
@tab Kubernetes
Die Pods einer Sonde verwenden die Uhr ihres Knotens. Vergleichen Sie die der Sonde mit der der App:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Schalten Sie die Zeitsynchronisierung auf dem Knoten ein, dessen Uhr falsch geht.
:::

### Internetzugang der Sonde

Eine globale Sonde hat das Internet erreicht und dann den Zugang verloren. Beim Start und alle zehn Minuten fragt sie bekannte Websites über HTTPS an, mit ihren eigenen Proxy-Einstellungen, und seit dem Zeitpunkt, den der Befund nennt, hat sie keine davon erreicht. Bis sie sie wieder erreicht, hält sie die Ergebnisse ihrer fehlgeschlagenen Prüfungen öffentlicher Adressen zurück, sodass deren Monitore ihren Status behalten, statt jeweils einen Vorfall zu eröffnen, und sie meldet weiterhin ihre Prüfungen privater Adressen. Ein Lauf von **Monitor testen** wird nie zurückgehalten. Stellen Sie den Weg der Sonde ins Internet wieder her: ihre Firewall-Regeln, ihren Proxy (`HTTP_PROXY`, `HTTPS_PROXY`), ihren DNS-Resolver und ihr NAT-Gateway. Eine Sonde, die die Websites seit ihrem Start nicht erreicht hat, gilt als Sonde ohne Internetzugang und meldet ihre fehlgeschlagenen Prüfungen wie zuvor. Eine Sonde, die Sie selbst betreiben, meldet sie alle mit `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Damit jede fehlgeschlagene Prüfung einer öffentlichen Adresse gemeldet statt zurückgehalten wird, während eine globale Sonde offline ist, setzen Sie bei Docker Compose `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` für `probe-2`) und führen `npm start` aus, oder Sie setzen unter Kubernetes `probes.<name>.holdResultsWhenOffline: false` in Ihren Helm-Werten und führen `helm upgrade` aus. In einem Netzwerk, das bewusst vom Internet getrennt ist, schalten Sie die Prüfung selbst an denselben Stellen aus, mit `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` oder `probes.<name>.internetAccessCheckEnabled: false`: Die Sonde fragt dann keine dieser Websites an, und dieser Befund erscheint für sie nicht.

Das Log der Sonde sagt, wann sie ihren Zugang verloren hat, warum, und wann sie das Internet wieder erreicht hat:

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

### Übereinstimmung der Sonden

Eine globale Sonde hat in den letzten 10 Minuten die meisten ihrer Prüfungen von Monitoren nicht bestanden, die andere Sonden als erreichbar sahen, daher liegt der Fehler eher auf dem Weg von dieser Sonde zu diesen Monitoren als bei den Monitoren. Gezählt werden nur Monitore, die zwei oder mehr Sonden prüfen. Vergleichen Sie, was diese Sonde erreichen kann, mit dem, was die anderen Sonden erreichen: ihre Firewall-Regeln, ihren Proxy, ihren DNS-Resolver und ihre Routen zu den Adressen dieser Monitore. Das Log der Sonde sagt, warum jede Prüfung fehlgeschlagen ist:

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

### Eine globale Sonde meldet sich nicht mehr

Eine globale Sonde hat sich seit dem Zeitpunkt, den der Befund nennt, nicht mehr gemeldet, während sich eine andere globale Sonde noch meldet. Ihre Monitore werden nur noch von ihren anderen Sonden geprüft, und ein Monitor, den keine andere Sonde prüft, wird gar nicht geprüft: Der Befund sagt, wie viele es jeweils sind. Die üblichen Ursachen: Ihr Container oder Pod ist angehalten oder startet immer wieder neu, sie erreicht die Adresse von OneUptime nicht, oder der Server kennt ihren Schlüssel nicht mehr. Wenn Sie sie nicht mehr betreiben, verschieben Sie ihre Monitore mit **Monitore verschieben** unter **Einstellungen > Globale Sonden** auf eine andere globale Sonde und löschen Sie sie dann dort.

:::tabs
@tab Docker Compose
Prüfen Sie, ob sie läuft, und lesen Sie, warum sie angehalten hat:

```bash
npm run ps
npm run logs -- probe-1
```

Führen Sie dann `npm start` aus, um sie erneut zu starten. Für die zweite Sonde verwenden Sie `probe-2`.
@tab Kubernetes
Prüfen Sie, ob sie läuft, und lesen Sie, warum sie angehalten hat:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Starten Sie sie dann mit `kubectl rollout restart deploy/my-oneuptime-probe-one` erneut. Jede Sonde aus `probes` in den Helm-Werten läuft als `my-oneuptime-probe-<key>`.
:::

## Adresse und Zertifikate

**Netzwerk & Domains** unter **OneUptime-Zustand** im Admin-Dashboard zeigt auf einer Seite, was dieser Abschnitt prüft, mit der Lösung für alles, was fehlschlägt: Ihre Adresse, so geöffnet, wie Besucher sie öffnen (ihr Name, der Hostname und HTTPS, mit denen sie OneUptime erreicht, WebSockets, Anfragen von 50 MB, OTLP über gRPC, HSTS und das Zertifikat, das die Leute erhalten), wie OneUptime die Adressen von Besuchern unterscheidet, wie viele benutzerdefinierte Domains die Projekte haben, wie viele ihrer Zertifikate nicht erneuert werden oder ablaufen und warum, sowie jeden Dienst außerhalb des Servers, den seine Einstellungen verwenden, direkt oder über Ihren ausgehenden Proxy erreicht. Es fragt nur die Hosts an, die Ihre Einstellungen nennen. Es zählt die benutzerdefinierten Domains, ohne eine davon zu nennen: Jede gehört zu ihrem Projekt, dessen **Einrichtungsstatus** sagt, was mit ihr nicht stimmt. Beim Öffnen zeigt die Seite, was die Prüfungen zuletzt gefunden haben, und führt sie aus, wenn innerhalb des letzten Tages keine lief; **Erneut ausführen** führt sie sofort aus. **Für den Support kopieren** kopiert alles, und das Support-Paket enthält dasselbe in `networkAndDomains`.

### Geteilte Besucheradresse

Mehrere Personen haben sich von einer privaten Netzwerkadresse aus angemeldet. OneUptime zählt einen Besucher nach seiner Adresse und zählt sie daher als einen: Die fehlgeschlagenen Anmeldungen einer Person können die anderen aussperren. Meist steht etwas vor OneUptime, das ihm jeden Besucher mit seiner eigenen Adresse statt der des Besuchers übergibt. Es muss sich nichts ändern, wenn diese Personen einen Computer oder ein VPN teilen.

Ein eigener Proxy kann die Adresse jedes Besuchers weitergeben, aber OneUptime kann ihm nur vertrauen, solange der Proxy der einzige Zugang ist: Wer OneUptime am Proxy vorbei erreicht, bestimmt, welche Adresse OneUptime sieht. Machen Sie den Proxy also zuerst zum einzigen Zugang, und zählen Sie ihn dann.

:::tabs
@tab Docker Compose
Ohne eigenen Proxy ist es Docker: Es übergibt OneUptime jeden, der über IPv6 kommt, unter einer einzigen Adresse. Schalten Sie IPv6 für das Netzwerk von OneUptime ein, wie [Besucheradressen](/docs/installation/docker-compose#besucheradressen) zeigt.

Hinter einem eigenen Proxy auf diesem Server veröffentlichen Sie die Ports von OneUptime nur auf der Loopback-Adresse, damit Besucher es allein über den Proxy erreichen. Zählen Sie dann den Proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` zählt Ihren Proxy und den Ingress von OneUptime: Zählen Sie für jeden weiteren Proxy, der an `X-Forwarded-For` anhängt, etwa ein CDN, eins dazu. Führen Sie dann `npm start` aus. Steht der Proxy auf einem anderen Rechner, lassen Sie mit Ihrer Firewall nur den Proxy die Ports 80 und 443 erreichen. [Einen eigenen Reverse Proxy verwenden](/docs/installation/docker-compose#einen-eigenen-reverse-proxy-verwenden) enthält jeden Schritt. Ein Load Balancer, der jede Verbindung selbst beendet, etwa der von DigitalOcean oder Hetzner, fügt kein `X-Forwarded-For` hinzu: Lassen Sie ihn das PROXY-Protokoll senden, und setzen Sie `INGRESS_PROXY_PROTOCOL=true` mit seinen Adressen in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, wie [Hinter einem Load Balancer, der das PROXY-Protokoll sendet](/docs/installation/docker-compose#hinter-einem-load-balancer-der-das-proxy-protokoll-sendet) zeigt.
@tab Kubernetes
Ist der Gateway-Service des Charts ein `LoadBalancer` oder `NodePort`, erhalten Sie die Adresse jedes Besuchers auf dem Weg zum Gateway. Setzen Sie dies in Ihren Helm-Werten und führen Sie dann `helm upgrade` aus:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Hinter Ihrem eigenen Ingress-Controller (`ingress.enabled`) setzen Sie stattdessen `externalTrafficPolicy: Local` am eigenen Service des Controllers. Das Chart macht den Service des Gateways intern, damit der Controller der einzige Zugang ist, und setzt `trustedProxyHops` für die Klasse des Controllers.

Ein Load Balancer, der die Verbindung selbst beendet, etwa ein AWS Classic Load Balancer, zeigt unabhängig von der Richtlinie seine eigene Adresse: Lassen Sie ihn das PROXY-Protokoll senden, und setzen Sie `nginx.proxyProtocol.enabled: true` mit seinen Adressen in `nginx.proxyProtocol.trustedAddresses`, wie [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in der Anleitung des Charts zeigt; oder stellen Sie einen Ingress-Controller davor, der das PROXY-Protokoll liest, und lassen Sie die Leute über den Ingress des Charts herein. Erhöhen Sie `trustedProxyHops` nicht, um eine geteilte Adresse auszugleichen: Jenseits der Proxys, die ein Besucher wirklich durchläuft, liest es einen Eintrag, den der Besucher selbst schreibt.
:::

### Live-Aktualisierungen

Seiten aktualisieren sich selbst über eine Verbindung zu `/realtime/socket`. Ein Proxy vor OneUptime, der die Header `Upgrade` und `Connection` nicht weiterleitet, stoppt WebSockets; einer, der Verbindungen schließt, die offen bleiben, unterbricht sie; einer, der die Long-Polling-Anfragen einer Seite auf mehrere App-Server verteilt, macht den Ausweichweg kaputt. Hatte keine der Verbindungen eines ganzen Tages einen WebSocket, meldet OneUptime, dass ein Proxy davor WebSockets blockiert, mit der Lösung für den Proxy, den [die Adressprüfung](#der-proxy-vor-oneuptime) zuletzt genannt hat; eine einzige WebSocket-Verbindung hebt das auf.

:::tabs
@tab Docker Compose
Ihr Proxy muss die Header `Upgrade` und `Connection` für `/realtime/socket` weiterleiten und Verbindungen länger als eine Minute offen halten. [Den Proxy konfigurieren](/docs/installation/docker-compose#den-proxy-konfigurieren) enthält die Einstellungen für Caddy, NGINX und Traefik.
@tab Kubernetes
Das Gateway von OneUptime leitet WebSockets weiter. Hinter Ihrem eigenen Ingress-Controller erhöhen Sie dessen Lese- und Sende-Timeouts auf über eine Minute und lassen ihn WebSockets weiterleiten: siehe [Live-Aktualisierungen erreichen den Browser nicht](/docs/installation/kubernetes#live-aktualisierungen-erreichen-den-browser-nicht).
:::

### Der Proxy vor OneUptime

`npm run doctor` und `diagnose.sh` lassen OneUptime die Adresse öffnen, die die Leute öffnen, durch alles, was davor steht, so wie Browser und Exporter es tun. Alles, was nicht durchkommt, ist ein Befund, mit der Zeile, die im antwortenden Proxy zu ändern ist:

- **Der Hostname.** OneUptime unterscheidet seine eigene Adresse, Statusseiten und benutzerdefinierte Domains anhand des Headers `Host`, daher muss der Proxy den weitergeben, den der Browser gesendet hat. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** Ein Proxy, der TLS beendet, muss `X-Forwarded-Proto: https` senden, sonst schreibt OneUptime `http://`-Links und behält Anmelde-Cookies auf HTTPS nicht. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live-Aktualisierungen öffnen einen WebSocket auf `/realtime/`. Ohne ihn weichen Seiten auf Long-Polling aus, das langsamer ist und verlangt, dass die Anfragen jeder Seite denselben App-Server erreichen. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` und `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets** unter **Network**.
- **Anfragen von 50 MB.** OneUptime nimmt Anfragen von bis zu 50 MB an: Anhänge, Screenshots von Sonden, Telemetrie-Batches. Nginx lehnt mehr als 1 MB ab, sofern nicht anders eingestellt: `client_max_body_size 50M;`. ingress-nginx: die Annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP über gRPC.** Nichts zu ändern, es sei denn, Exporter senden OTLP über gRPC an diese Adresse. Dann muss der Proxy HTTP/2 sprechen und so eingerichtet sein, wie [Über Ihren eigenen Proxy](/docs/installation/docker-compose#über-ihren-eigenen-proxy) beschreibt.

OneUptime erkennt den Proxy an seinen Antworten: seinen Headern `Server` und `Via` und seinen Fehlerseiten. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare sowie die Load Balancer von AWS und Google Cloud erhalten jeweils ihre eigene Zeile; jeder andere erhält die Zeilen der üblichen. Die Prüfung schickt etwa 55 MB durch den Proxy, von denen OneUptime nichts behält. Ein `HOST`, der dem Server selbst gehört, etwa `localhost`, wird nicht geprüft.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Ändern Sie die Zeile, die ein Befund nennt, in Ihrem Proxy, laden Sie den Proxy neu und führen Sie dann `npm run doctor` erneut aus. [Den Proxy konfigurieren](/docs/installation/docker-compose#den-proxy-konfigurieren) enthält Konfigurationen für Caddy und Nginx, die alles durchlassen. Ohne eigenen Proxy antwortet der Ingress von OneUptime und lässt alles durch.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` führt die Prüfung aus einem App-Pod aus, durch alles, was vor dem Release steht: [Ihre Installation prüfen](/docs/installation/kubernetes#ihre-installation-prüfen) sagt, wie Sie es erhalten. Das Gateway des Charts lässt alles durch, ebenso ein Ingress-Controller der Klasse `nginx` (`ingress.enabled`), mit den Annotationen, die das Chart an seinem Ingress setzt. Für eine andere Klasse fügen Sie `ingress.annotations` in Ihren Helm-Werten hinzu, was ihr Controller braucht, und führen Sie dann `helm upgrade` und `diagnose.sh` erneut aus. Ein Load Balancer oder CDN vor dem Cluster wird in seiner eigenen Konsole eingerichtet.
:::

### TLS-Zertifikat

Das Zertifikat für eine der Domains von OneUptime ist abgelaufen, daher lehnen Browser es ab. OneUptime erneuert die Zertifikate, die es von Let's Encrypt erhalten hat, selbst; wenn die Erneuerung fehlschlägt, sind die üblichen Ursachen ein DNS-Eintrag, der nicht mehr auf den Server zeigt, oder die Ports 80 und 443, die Let's Encrypt nicht erreichen kann.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Richten Sie den DNS-Eintrag der Domain auf den Server, öffnen Sie die Ports 80 und 443 zum Internet, und führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Richten Sie den DNS-Eintrag der Domain auf den Load Balancer des Clusters, und lassen Sie Let's Encrypt die Ports 80 und 443 erreichen. Mit cert-manager sagt `kubectl describe certificate`, warum es nicht erneuert wurde.
:::

### Zertifikate benutzerdefinierter Domains

OneUptime kann die Zertifikate der benutzerdefinierten Domains einiger Projekte nicht erneuern, und die Ursache liegt auf diesem Server: Port 80 ist zum Internet geschlossen, der Server erreicht Let's Encrypt nicht, oder sein Let's-Encrypt-Konto hat ein Limit erreicht. Der Befund erscheint, sobald die Erneuerungen einen Tag lang fehlgeschlagen sind und ein Zertifikat weniger als drei Wochen übrig hat, sodass Zeit bleibt, bevor Browser die Domain ablehnen. Eine Domain, die aus einem eigenen Grund scheitert, etwa wegen ihres DNS-Eintrags, zählt nicht mit: Stattdessen erhalten ihre Projektinhaber eine E-Mail.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Öffnen Sie Port 80 zum Internet, in der Firewall des Servers und bei Ihrem Cloud-Anbieter, und lassen Sie ihn OneUptime erreichen: Ein Proxy davor muss `/.well-known/acme-challenge/` weiterleiten. Lassen Sie den Server `acme-v02.api.letsencrypt.org` über HTTPS erreichen.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Lassen Sie Let's Encrypt Port 80 des Load Balancers des Clusters erreichen, und lassen Sie einen Proxy vor OneUptime `/.well-known/acme-challenge/` weiterleiten. Lassen Sie die Pods von OneUptime `acme-v02.api.letsencrypt.org` über HTTPS erreichen.
:::

Sie müssen nichts neu starten: OneUptime versucht es von selbst erneut, spätestens sechs Stunden nach dem letzten Versuch. **Netzwerk & Domains** zählt die benutzerdefinierten Domains, deren Erneuerung noch fehlschlägt, nach Grund.

### Prüfung von TLS-Zertifikaten

`NODE_TLS_REJECT_UNAUTHORIZED=0` schaltet die Zertifikatsprüfung für jede HTTPS-Verbindung ab, die OneUptime aufbaut, sodass jeder im Netzwerk lesen und ändern kann, was es sendet. Vertrauen Sie stattdessen mit einer einzigen Einstellung der Zertifizierungsstelle, die Ihr Netzwerk verwendet: [Ihrer eigenen Zertifizierungsstelle vertrauen](/docs/self-hosted/private-network-access#ihrer-eigenen-zertifizierungsstelle-vertrauen) enthält jeden Schritt.

:::tabs
@tab Docker Compose
Entfernen Sie `NODE_TLS_REJECT_UNAUTHORIZED` aus der `docker-compose.override.yml`, die es setzt: `config.env` gibt es, ebenso wie `NODE_EXTRA_CA_CERTS`, an keinen Container weiter. Legen Sie das Zertifikat Ihrer Zertifizierungsstelle in einer PEM-Datei auf dem Server ab, und nennen Sie sie mit `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Führen Sie dann `npm start` aus.
@tab Kubernetes
Setzen Sie `ssl.skipVerification` auf `false`, und entfernen Sie `NODE_TLS_REJECT_UNAUTHORIZED` aus jedem `extraEnv`. Geben Sie das Zertifikat Ihrer Zertifizierungsstelle in `ssl.trustedCaBundle` an, das es in jeden Pod einhängt, der den Code von OneUptime ausführt. Führen Sie dann `helm upgrade` aus.
:::

### Ihre eigene Zertifizierungsstelle

OneUptime vertraut neben den öffentlichen auch den eigenen Zertifizierungsstellen, die Sie ihm geben: für ein SMTP-Relay, einen SSO-Anbieter, einen Webhook, eine überwachte Website oder einen Proxy, der TLS untersucht. Der Befund sagt, dass die Datei mit ihnen nicht gelesen werden konnte oder kein Zertifikat enthält, sodass OneUptime die Server ablehnt, die sie signiert haben, oder dass eine von ihnen bald abläuft oder abgelaufen ist.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Der zweite Befehl listet die Zertifikate in der Datei auf, die `TRUSTED_CA_CERTIFICATES_FILE` nennt: bei jedem das Ablaufdatum, dann das Subject. Legen Sie die Zertifikate Ihrer Zertifizierungsstellen als PEM in diese Datei, erneuerte eingeschlossen, und machen Sie sie für alle lesbar (`chmod 644`). Starten Sie OneUptime dann neu: `npm stop`, dann `npm start`. `npm run doctor` prüft die Datei ebenfalls.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Der letzte Befehl listet die Zertifikate im Bundle auf: bei jedem das Ablaufdatum, dann das Subject; mit `ssl.trustedCaBundle.pem` legen Sie sie selbst in `ca.pem`; mit einem anderen Schlüssel als `ca.crt` nennen Sie diesen anstelle von `ca\.crt`. Legen Sie die Zertifikate Ihrer Zertifizierungsstellen als PEM in das Bundle, erneuerte eingeschlossen. Führen Sie dann `helm upgrade` aus, und starten Sie die Pods von OneUptime neu, wenn das Bundle eine eigene ConfigMap oder ein eigenes Secret ist: Sie lesen es beim Start.
:::

[Ihrer eigenen Zertifizierungsstelle vertrauen](/docs/self-hosted/private-network-access#ihrer-eigenen-zertifizierungsstelle-vertrauen) enthält jeden Schritt.

## Einstellungen, Lizenz und Nachrichten

### Umgebungskonfiguration

Eine Einstellung, die OneUptime beim Start gelesen hat, hat einen Wert, den es nicht verwenden kann, daher ist es auf den Standardwert zurückgefallen. Der Befund nennt jede Einstellung.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Korrigieren Sie den Wert in `config.env`: eine Zahl, wo eine Zahl erwartet wird, `true` oder `false` für einen Schalter. Führen Sie dann `npm start` aus.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Korrigieren Sie den Wert in Ihren Helm-Werten und führen Sie dann `helm upgrade` aus.
:::

### Startmigration

Bei jedem Start von OneUptime und in jedem migrate-Job auf Kubernetes übernehmen seine Startmigrationen, was die Umgebung festlegt, etwa den LLM-Anbieter aus `GLOBAL_LLM_PROVIDER_*`. Eine, die fehlschlägt, wird übersprungen, damit OneUptime trotzdem startet, und was sie übernehmen sollte, wurde nicht übernommen. Ihr Fehler, auf der Seite **Migrationen** unter „OneUptime-Zustand“ und im Log, nennt, was zu beheben ist, meist eine Einstellung. Der Befund verschwindet, sobald die Migration ohne Fehler läuft.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Korrigieren Sie die Einstellung in `config.env` und führen Sie dann `npm start` aus: OneUptime führt seine Startmigrationen beim Start aus.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Korrigieren Sie den Wert in Ihren Helm-Werten und führen Sie `helm upgrade` aus, oder starten Sie, wenn sich kein Wert ändert, die App-Pods neu: Jeder führt die Startmigrationen beim Start aus.
:::

### Zwei-Faktor-Authentifizierung für Master-Admins

Ein Master-Admin kann jede Einstellung dieses Servers ändern und jedes Projekt und jeden Benutzer verwalten, daher würde ein gestohlenes Passwort genügen, um den Server zu übernehmen. Der Befund nennt jeden Master-Admin, der sich allein mit einem Passwort anmeldet. Jeder von ihnen schaltet die Zwei-Faktor-Authentifizierung in seinem eigenen Profil im Dashboard ein, wie [Die Zwei-Faktor-Authentifizierung einschalten](/docs/introduction/your-account#die-zwei-faktor-authentifizierung-einschalten) zeigt. Oder schalten Sie **Zwei-Faktor-Authentifizierung für jeden Master-Administrator vorschreiben** unter **Admin Dashboard > Einstellungen > Authentifizierung** ein: Dann richtet jeder von ihnen bei der nächsten Anmeldung eine Authenticator-App oder einen Sicherheitsschlüssel ein. Bis alle das getan haben, nennt der Befund niemanden: Er sagt, wie viele es noch nicht getan haben, und Sie müssen nichts tun. Master-Admins, deren Konten über Single Sign-On angelegt wurden, sind ausgenommen: Deren Identitätsanbieter verlangt den zweiten Faktor.

:::tabs
@tab Docker Compose
`npm run doctor` nennt die Master-Admins, die sich noch allein mit einem Passwort anmelden. Führen Sie es erneut aus, sobald sie die Zwei-Faktor-Authentifizierung eingeschaltet haben:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` nennt die Master-Admins, die sich noch allein mit einem Passwort anmelden. Führen Sie es erneut aus, sobald sie die Zwei-Faktor-Authentifizierung eingeschaltet haben:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise-Lizenz

Die Enterprise-Lizenz ist abgelaufen oder ungültig, daher sind die Funktionen der Enterprise Edition eingeschränkt. Öffnen Sie **Einstellungen > Lizenz** im Admin-Dashboard, um sie anzuzeigen, und erneuern oder ersetzen Sie sie dort. Die Community-Funktionen funktionieren weiter.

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

### Nachrichtenkanal

Benachrichtigungen über einen der Nachrichtenkanäle des Servers, etwa WhatsApp oder Telegram, schlagen fehl, mit dem Fehler, den der Befund nennt. Prüfen Sie die Zugangsdaten des Kanals auf seiner Seite unter **Einstellungen** im Admin-Dashboard, und senden Sie von dort eine Testnachricht.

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

### Benutzerdefinierter Kanal

Alarmierungen über einen der benutzerdefinierten Kanäle des Servers sind seit dem Zeitpunkt, den der Befund nennt, nicht mehr durchgekommen. Der **Status** des Kanals unter **Einstellungen > Benutzerdefinierte Kanäle** im Admin-Dashboard sagt, warum: der Status, mit dem sein Dienst geantwortet hat, oder dass der Dienst nicht rechtzeitig geantwortet hat, die Verbindung abgelehnt hat, einen Hostnamen hat, der nicht gefunden wird, oder ein TLS-Zertifikat, das OneUptime ablehnt. Beheben Sie den Dienst und wählen Sie dann dort **Test senden**: Die nächste Alarmierung oder der nächste Test, der durchkommt, hebt den Befund auf. Siehe [Wenn ein Kanal nicht mehr zustellt](/docs/self-hosted/custom-notification-channels#wenn-ein-kanal-nicht-mehr-zustellt).

Um zu sehen, ob OneUptime den Dienst erreicht, fragen Sie vom eigenen Server von OneUptime aus an. Jeder HTTP-Status, auch ein Fehlerstatus, bedeutet, dass es ihn erreicht; andernfalls sagt der Fehler, warum nicht:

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

### Slack und Microsoft Teams

Die Einstellungen der Apps für Slack und Microsoft Teams gelten für den ganzen Server: Funktioniert eine nicht mehr, fällt sie in allen Projekten zugleich aus. Jeder Befund sagt, was nicht stimmt, mit der Lösung, und verlinkt die Anleitung seiner App: [Slack](/docs/self-hosted/slack-integration#wenn-oneuptime-zustand-meldet-dass-die-slack-app-nicht-funktioniert) oder [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#wenn-oneuptime-zustand-meldet-dass-die-microsoft-teams-app-nicht-funktioniert). Kopieren Sie die Werte erneut von der Seite Ihrer Slack-App auf api.slack.com oder aus der App-Registrierung im Azure-Portal, und setzen Sie sie dann:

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

Führen Sie dann `npm start` aus.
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

Führen Sie dann `helm upgrade` aus.
:::

### Ausfallbenachrichtigungen erreichen niemanden

Wenn die E-Mail dieses Servers nicht mehr funktioniert, kann OneUptime die Master-Admins nicht per E-Mail benachrichtigen. Es benachrichtigt sie per Push-Benachrichtigung auf jedem Gerät, auf dem sie sich in der OneUptime-App angemeldet haben, oder per SMS an die Nummer, die auf der Karte **Ausfallbenachrichtigungen** unter **OneUptime-Zustand** im Admin-Dashboard angegeben ist. Der Befund sagt, dass keins von beiden jemanden erreichen würde: Kein Master-Admin hat ein Gerät, das per Push-Benachrichtigung erreichbar ist, und es ist keine Nummer für SMS angegeben. Melden Sie sich als Master-Admin in der OneUptime-App an, oder geben Sie auf dieser Karte eine Nummer an, an die eine SMS geschickt wird; sie geht über die eigenen SMS-Einstellungen des Servers. Wählen Sie dann dort **Test senden**: Der Test zeigt, was jeder Weg bewirkt hat. Siehe [Erfahren, wenn E-Mail oder die Sonden ausfallen](/docs/emails/email-providers#erfahren-wenn-e-mail-oder-die-sonden-ausfallen).

:::tabs
@tab Docker Compose
`npm run doctor` meldet das, bis Push-Benachrichtigung oder SMS einen Master-Admin erreichen würden:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` meldet das, bis Push-Benachrichtigung oder SMS einen Master-Admin erreichen würden:

```bash
helm test my-oneuptime --logs
```
:::

### Fehlgeschlagene Bereitschaftsalarmierungen

Bereitschaftsalarmierungen konnten in der letzten Stunde über alle Projekte hinweg nicht zugestellt werden: Der Befund sagt, wie viele, und mit welchen Codes die Anbieter geantwortet haben. **Zustellung** unter **OneUptime-Zustand** im Admin-Dashboard listet jeden Code mit seiner Bedeutung auf, wie viele Projekte er betrifft und ob diese Alarmierungen über die Einstellungen des Servers oder die eigenen eines Projekts liefen. Beheben Sie die Einstellungen oder das Anbieterkonto, das der Code nennt: die des Servers auf ihrer Seite unter **Einstellungen** im Admin-Dashboard, und das eigene Twilio-Konto, den SMTP-Server oder die Arbeitsbereich-Verbindung eines Projekts in diesem Projekt. Jede Nachricht und was der Anbieter geantwortet hat, steht in den [Benachrichtigungsprotokollen](/docs/notifications/notification-logs) ihres Projekts.

Der Befund verschwindet eine Stunde, nachdem die Fehler aufhören:

:::tabs
@tab Docker Compose
`npm run doctor` listet ihn bis dahin auf:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` listet ihn bis dahin auf:

```bash
helm test my-oneuptime --logs
```
:::

### Bereitschaftsrichtlinien, die nicht starten

Läufe von Bereitschaftsrichtlinien konnten in der letzten Stunde nicht gestartet werden und haben daher niemanden alarmiert: Der Befund sagt, wie viele. Ein Lauf startet zum Beispiel nicht, wenn bei der Datenbank eine Zeitüberschreitung auftritt oder seine Richtlinie einen Moment zuvor gelöscht wurde. Das Log nennt für jeden Lauf die Richtlinie, den Vorfall, die Warnung oder die Episode, für die er war, und den Grund, in einer Zeile mit `could not be started`. Auf dem Bereitschafts-Tab dieses Vorfalls, dieser Warnung oder Episode stehen die Läufe, die gestartet sind: Alarmieren Sie alle Weiteren, die nötig sind, von Hand. Der Befund verschwindet eine Stunde nach dem letzten Lauf, der nicht gestartet ist.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Lesen Sie auch `npm run logs -- worker`, wenn die `worker`-Container laufen.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Lesen Sie mit `worker.enabled` auch `kubectl logs deploy/my-oneuptime-worker`.
:::

### Unzustellbare E-Mails und Spam-Beschwerden

Der eigene Maildienst des Servers hat gemeldet, dass zu viele der E-Mails, die der Server in den letzten 24 Stunden gesendet hat, endgültig unzustellbar waren oder als Spam markiert wurden: siehe [Unzustellbarkeitsmeldungen und Spam-Beschwerden lesen](/docs/emails/email-providers#unzustellbarkeitsmeldungen-und-spam-beschwerden-lesen). Maildienste prüfen ein Konto, dessen Unzustellbarkeitsquote 5 % erreicht oder dessen Beschwerdequote 0,1 % überschreitet, und Amazon SES kann eines bei 10 % oder 0,5 % pausieren: Dann schlägt jede E-Mail fehl, die der Server sendet. Beide Quoten stehen auf der Karte **Unzustellbare E-Mails und Spam-Beschwerden** unter **Einstellungen > Benachrichtigungen > E-Mails** im Admin-Dashboard.

- Unzustellbare E-Mails: **Vom Mailserver abgelehnte Adressen** auf derselben Seite listet jede Adresse auf, die unzustellbar war, und das **E-Mail Log** jedes Projekts markiert die betroffenen E-Mails. Entfernen Sie diese Adressen aus den Abonnenten von Statusseiten und den Benachrichtigungsmethoden.
- Spam-Beschwerden: Senden Sie E-Mails von Statusseiten nur an Abonnenten, die sie angefordert haben, und halten Sie das Abbestellen einen Klick entfernt.

Die Quoten zählen nur die Ereignisse, die der Server angenommen hat. Ein POST, den er abgelehnt hat, und ein Ereignis, das er nicht speichern konnte, stehen im Log der App:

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

## Vom Host und vom Cluster aus gesehen

OneUptime prüft sich von innen, daher kann es einen eigenen Container, der immer wieder neu startet, einen sich füllenden Datenträger des Servers oder einen Pod, der nie startet, nicht sehen. Der geplante Doctor prüft das von außen und meldet, was er findet, an „OneUptime-Zustand“: unter **Vom Host aus gesehen** mit Docker Compose und unter **Vom Cluster aus gesehen** auf Kubernetes, jeweils mit dem Zeitpunkt seines letzten Berichts. Ein zu behebender Befund wird den Master-Admins einmal mitgeteilt, so wie die eigenen Befunde von OneUptime. Ein Bericht enthält den Text und die Lösung jedes Befunds und nie eine Logzeile oder eine Einstellung.

- Mit Docker Compose plant `npm start` alle 15 Minuten `npm run doctor -- --report` ein, mit einem systemd-Timer oder, wo es systemd nicht verwenden kann, mit einer cron-Zeile. `DOCTOR_SCHEDULE` in `config.env` legt fest, wie oft: `5m`, `10m`, `15m`, `30m` oder `1h`, oder `off`.
- Auf Kubernetes führt der doctor-CronJob des Helm-Charts alle 15 Minuten `diagnose.sh` im Namespace von OneUptime aus. Seine Rolle liest dort die Pods, Events, Jobs, Deployments, Volume Claims und Autoscaler von OneUptime, und weder ein Secret noch ein Log noch eine Shell. `doctor.schedule.everyMinutes` in Ihren Helm-Werten legt fest, wie oft, und `doctor.schedule.enabled: false` schaltet ihn ab.

### Vom Host oder vom Cluster aus gesehen

Jeder Befund nennt, was der Doctor gefunden hat, und seine Lösung. Eine Prüfung, die nicht laufen konnte, steht darunter, mit dem Grund und dem, was zu tun ist. Konnte der Doctor nichts prüfen, ist das der Befund, mit dem Grund und dem, was er braucht. Führen Sie den Doctor aus, um jeden vollständig zu sehen:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Beheben Sie, was er meldet. Der nächste Bericht lässt weg, was behoben ist, und der Befund verschwindet.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Beheben Sie, was er meldet. Der nächste Bericht des CronJobs lässt weg, was behoben ist, und der Befund verschwindet.
:::

### Kein Bericht vom geplanten Doctor

„OneUptime-Zustand“ meldet es, wenn für die doppelte Dauer des Zeitplans kein Bericht kam: Was nur der Host oder der Cluster sieht, wird nicht geprüft, bis einer kommt.

:::tabs
@tab Docker Compose
Prüfen Sie, ob der Zeitplan läuft und warum ein Lauf nicht berichtet hat:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Ohne systemd zeigt `crontab -l` seine Zeile, oder als root `/etc/cron.d/oneuptime-doctor`. `npm start` stellt den Zeitplan wieder her. Um ihn zu stoppen, setzen Sie `DOCTOR_SCHEDULE=off` in `config.env` und führen Sie `npm start` aus.
@tab Kubernetes
Sehen Sie sich die letzten Läufe des CronJobs an, und lesen Sie das Log eines Laufs:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Ein fehlgeschlagener Job nennt den Grund in seinem Log. Während OneUptime installiert oder aktualisiert wird, endet ein Lauf, der es noch nicht bereit vorfindet, ohne Fehler, und der nächste Lauf prüft erneut. Kubernetes löscht einen fehlgeschlagenen Job einen Tag nach seinem Ende.

Um ihn zu stoppen, setzen Sie `doctor.schedule.enabled` in Ihren Helm-Werten auf `false` und führen Sie `helm upgrade` aus. „OneUptime-Zustand“ wartet 7 Tage nach dem letzten Bericht nicht mehr auf seine Berichte.
:::

## Prüfungen, die nicht laufen konnten

OneUptime meldet, wenn es nicht lesen konnte, was es prüft, statt es für in Ordnung zu erklären: die Uhren seiner Datenspeicher, ob es Telemetrie abweist, oder ob `ENCRYPTION_SECRET` der Schlüssel ist, mit dem die Datenbank verschlüsselt wurde. Der Grund steht im Log der App, in einer Zeile, die `AdminHealth` nennt. Meist hat ein Datenspeicher nicht geantwortet: Beheben Sie zuerst diesen Befund. Wählen Sie dann **Erneut prüfen**.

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

## Befunde mit eigener Anleitung

Diese Befunde verlinken auf die Anleitung, die sie behandelt, für Docker Compose und Kubernetes:

| Befund | Anleitung |
| --- | --- |
| Datenbankmigrationen, die fehlgeschlagen sind oder noch laufen, und ein abgebrochenes Upgrade | [Die Migrationen erneut ausführen](/docs/installation/upgrading#die-migrationen-erneut-ausführen) |
| Hintergrundjobs, Warteschlangen-Worker, geplante Jobs und die eigenen Prüfungen von OneUptime | [Wenn kein Server die Warteschlangen abarbeitet](/docs/self-hosted/architecture#wenn-kein-server-die-warteschlangen-abarbeitet) |
| Hintergrundjobs, die immer wieder fehlschlagen | [Wenn Hintergrundjobs immer wieder fehlschlagen](/docs/self-hosted/architecture#wenn-hintergrundjobs-immer-wieder-fehlschlagen) |
| Geplante Jobs, die nicht laufen, immer wieder fehlschlagen oder übersprungen werden | [Wenn ein geplanter Job stehen bleibt oder immer wieder fehlschlägt](/docs/self-hosted/architecture#wenn-ein-geplanter-job-stehen-bleibt-oder-immer-wieder-fehlschlägt) |
| Neustarts von Prozessen, Arbeitsspeicher, Event Loop und fehlende Prozesse | [Wenn ein Prozess immer wieder neu startet](/docs/self-hosted/architecture#wenn-ein-prozess-immer-wieder-neu-startet) |
| Gemischte Versionen, Einstellungen, die sich zwischen Pods unterscheiden, und das Release einer globalen Sonde | [Wenn Teile von OneUptime mit verschiedenen Releases oder Einstellungen laufen](/docs/self-hosted/architecture#wenn-teile-von-oneuptime-mit-verschiedenen-releases-oder-einstellungen-laufen) |
| Globale Runner | [Wenn ein globaler Runner keinen Heartbeat mehr sendet](/docs/runbooks/agents#wenn-ein-globaler-runner-keinen-heartbeat-mehr-sendet) |
| Von ClickHouse abgewiesene Einfügungen, schreibgeschützte Tabellen, Keeper und verteilte Einfügungen | [Wenn ClickHouse Telemetrie abweist](/docs/self-hosted/clickhouse-disk#wenn-clickhouse-telemetrie-abweist) |
| Telemetrie über ihre Aufbewahrung hinaus | [Telemetrie über ihre Aufbewahrung hinaus](/docs/self-hosted/clickhouse-disk#telemetrie-über-ihre-aufbewahrung-hinaus) |
| Datenträger von ClickHouse, der laut Prognose voll wird | [Wann er voll ist](/docs/self-hosted/clickhouse-disk#wann-er-voll-ist) |
| Heartbeat | [OneUptime von außen überwachen](/docs/installation/docker-compose#oneuptime-von-außen-überwachen), auf [Kubernetes](/docs/installation/kubernetes#oneuptime-von-außen-überwachen) |
| Kein Empfang und verlorene Telemetrie | [Wenn OneUptime keine Daten empfängt](/docs/monitor/when-oneuptime-is-not-receiving) |
| Globale Sonden im Rückstand und Arbeitsverteilung an Sonden | [Eine Sonde ist im Rückstand](/docs/probe/custom-probe#eine-sonde-ist-im-rückstand) |
| Adresse und das Zertifikat, das Personen dort erhalten | [HTTPS einschalten](/docs/installation/self-hosting-guide#https-einschalten) |
| DNS und Netzwerk | [Andere ausgehende Verbindungen](/docs/self-hosted/private-network-access#andere-ausgehende-verbindungen) |
| Verschlüsselungsgeheimnis | [Wenn ENCRYPTION_SECRET nicht zur Datenbank passt](/docs/self-hosted/secrets#wenn-encryption_secret-nicht-zur-datenbank-passt), und [ENCRYPTION_SECRET rotieren](/docs/self-hosted/secrets#encryption_secret-rotieren) für das, mit dem OneUptime ausgeliefert wurde |
| Registrierung globaler Sonden | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Cluster-Schlüssel | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Datenspeicher-Passwörter | [Datenspeicher-Passwörter](/docs/self-hosted/secrets#datenspeicher-passwörter) |
| Eingehende E-Mail | [OneUptime konfigurieren](/docs/self-hosted/sendgrid-inbound-email#oneuptime-konfigurieren) |
| Abgewiesene Twilio-Callbacks | [Netzwerkzugriff konfigurieren](/docs/self-hosted/twilio-integration#3-netzwerkzugriff-konfigurieren) |
| Twilio-Callbacks, die diesen Server nicht erreichen | [Callbacks aus einer privaten Installation veröffentlichen](/docs/self-hosted/twilio-integration#callbacks-aus-einer-privaten-installation-veröffentlichen) |
| Helm-Chart, auf Kubernetes | [Wovor das Chart warnt](/docs/installation/kubernetes#wovor-das-chart-warnt) |
| Schreiben von Telemetrie | [Einstellungen mit geändertem Standardwert](/docs/installation/upgrading#einstellungen-mit-geändertem-standardwert) |
| Version, ein laufendes Upgrade und eine Datenbank, die eine neuere Version migriert hat | [Aktualisierung](/docs/installation/upgrading), beim eigenständigen Schnellstart [Den Schnellstart aktualisieren](/docs/installation/docker-compose#den-schnellstart-aktualisieren) |
| Versionen der Datenspeicher: älter als die, auf denen OneUptime läuft, am Ende ihres Lebenszyklus oder neuer als die, mit denen OneUptime getestet ist | [Versionen der Datenspeicher](/docs/installation/upgrading#versionen-der-datenspeicher) |
