# Kubernetes und Helm

Betreiben Sie OneUptime mit dem Helm-Chart auf Ihrem eigenen Kubernetes-Cluster. Ihr OneUptime-Server liefert diese Seite selbst aus: Sie öffnet sich auch ohne Weg ins Internet und beschreibt das Chart der Version, die Sie betreiben. Jeden Wert, den das Chart annimmt, finden Sie in der Dokumentation des Charts auf [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Das Chart installieren](#das-chart-installieren): Eine Werte-Datei und zwei Befehle.
- [Ihre Daten sichern](#ihre-daten-sichern): PostgreSQL und ClickHouse, in Speicher außerhalb des Clusters.
- [Ihre Schlüssel aufbewahren](#ihre-schlüssel-aufbewahren): Ohne was sich Ihre Backups nicht lesen lassen.
- [OneUptime von außen überwachen](#oneuptime-von-außen-überwachen): Erfahren Sie von anderswo, wenn es ausfällt.
:::

## Das Chart installieren

Legen Sie eine `values.yaml` mit dem Domainnamen oder der IP-Adresse an, die man verwenden wird, ohne `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Installieren Sie dann das Chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Es hat funktioniert, wenn** `kubectl get pods` jeden Pod als `Running` zeigt und die Adresse OneUptime öffnet. Die [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide) macht von dort aus weiter: HTTPS, das Admin-Konto sowie E-Mail, SMS und Anrufe.

Um es aus dem Cluster heraus zu prüfen, führen Sie `helm test my-oneuptime --logs` aus. Der Test fragt OneUptime, was mit ihm nicht stimmt, etwa eine Datenbank, die es nicht erreicht, oder eine fehlgeschlagene Migration, und gibt jedes Problem mit seiner Lösung aus. Die Einrichtungsschritte, die bei einem neuen Server noch offen sind, etwa E-Mail und HTTPS, werden aufgelistet und lassen den Test nicht fehlschlagen.

### Das Admin-Konto anlegen

Das erste Konto auf einem neuen Server wird sein Master-Admin, und nur der Registrierungslink mit dem Einrichtungstoken des Servers kann es anlegen. Das Chart bewahrt das Token im Secret `my-oneuptime-secrets` auf, und `helm install` gibt den Befehl aus, der den Link ausgibt:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Damit OneUptime das Konto beim Start anlegt, ganz ohne Browser, legen Sie sein Passwort in einem Secret ab und nennen Sie dieses in der `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Sobald der Server ein Konto hat, wird keines von beiden mehr verwendet, und Sie können dieses Secret löschen. Damit die Registrierung schon beim ersten Start aus ist und nur Personen, die zu einem Projekt eingeladen wurden, ein Konto anlegen können, setzen Sie außerdem `disableSignup: true`. OneUptime liest den Wert einmal, solange der Server neu ist: Danach entscheidet **Registrierung erlauben** unter **Einstellungen > Authentifizierung** im Admin Dashboard.

## Ihre Daten sichern

OneUptime legt seine Daten auf den Persistent Volumes des Clusters ab: PostgreSQL enthält Ihre Projekte, Monitore, Vorfälle, Statusseiten und Benutzer, ClickHouse Ihre Logs, Traces und Metriken. Sichern Sie beide in Speicher außerhalb des Clusters, auf eine dieser Arten:

- **Geplante Backups der Enterprise Edition.** Richten Sie sie im Admin Dashboard unter **Einstellungen > Backups** ein. Siehe [Backups](/docs/installation/backups).
- **Die Backups der Persistent Volumes durch Ihren Cloud-Anbieter**, etwa geplante Snapshots der PostgreSQL- und ClickHouse-Datenträger.
- **Die Volume-Snapshot-Backups von CloudNativePG**, wenn PostgreSQL auf dem CloudNativePG-Operator läuft. Schalten Sie sie in der `values.yaml` ein und wenden Sie die Änderung dann an:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Mit diesem Zeitplan wird PostgreSQL jeden Tag um 03:00 gesichert. CloudNativePG löscht alte Volume-Snapshots nicht: Löschen Sie die, die Sie nicht mehr brauchen, selbst.

### OneUptime über Ihre Backups informieren

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Der Punkt Backups auf der Seite **Server-Einrichtung** des Admin Dashboard zeigt dann, wann das letzte Backup fertig wurde. Er sagt es, wenn das letzte fehlgeschlagen ist, und zeigt Ihre Backups als veraltet, wenn 7 Tage lang keines fertig wurde.

Mit eingeschalteten CloudNativePG-Backups informiert das Chart OneUptime für Sie: Jede Stunde meldet ein kleiner CronJob, wie das neueste gelaufen ist. Um das auszuschalten, setzen Sie `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Mit Velero fügen Sie Ihrem Schedule einen Post-Backup-Hook hinzu. Velero führt ihn im App-Pod von OneUptime aus, der den Cluster-Schlüssel hat, nachdem es diesen Pod gesichert hat. Er sagt OneUptime, dass ein Backup gelaufen ist, aber nicht, ob jeder Teil davon funktioniert hat:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## Ihre Schlüssel aufbewahren

Was OneUptime verschlüsselt, lässt sich nur mit dem `encryptionSecret` lesen, mit dem es verschlüsselt wurde. Setzen Sie `oneuptimeSecret` und `encryptionSecret` selbst in der `values.yaml`, damit kein Upgrade sie ersetzt, und bewahren Sie eine Kopie bei Ihren Backups auf, außerhalb des Clusters:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime von außen überwachen

OneUptime sagt seinen Master-Admins Bescheid, wenn seine E-Mail, seine Sonden oder seine Datenbanken ausfallen, aber es sagt es von innen. Wenn der Cluster, PostgreSQL, Valkey oder die Worker-Pods stehen bleiben, kann nichts in ihm jemandem Bescheid sagen. Überwachen Sie es deshalb auch von woanders aus: von OneUptime Cloud, von einem zweiten OneUptime oder von einem beliebigen Uptime-Dienst.

Senden Sie einen Heartbeat: eine Anfrage, die OneUptime jede Minute sendet, solange es gesund ist, also solange PostgreSQL, ClickHouse und Valkey antworten und ein Server seine Hintergrundjobs übernimmt. Legen Sie in OneUptime Cloud oder einem anderen OneUptime [einen Monitor für eingehende Anfragen an](/docs/monitor/incoming-request-monitor#einen-monitor-für-eingehende-anfragen-erstellen), der offline geht, wenn keine Anfrage kommt, wie unter [Alarm, wenn die Pings ausbleiben](/docs/monitor/incoming-request-monitor#als-offline-markieren-wenn-10-minuten-kein-heartbeat-kommt-ein-totmannschalter). Tragen Sie seine Heartbeat-URL in die `values.yaml` ein und wenden Sie die Änderung dann an:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Jede Anfrage ist ein POST der OneUptime-Version und sonst nichts. Oben auf **OneUptime-Zustand** im Admin Dashboard steht, wann die letzte gesendet wurde und was die URL geantwortet hat.

Richten Sie außerdem einen HTTP-Monitor auf `https://<host>/status/health` ein. Er antwortet `200`, solange auf **OneUptime-Zustand** nichts zu beheben ist, und `503`, solange etwas zu beheben ist oder OneUptime es nicht sagen kann. Er braucht keine Anmeldung und sagt deshalb nicht mehr als `ok`, `degraded` oder `unknown`. `/status/database`, `/status/global-cache` und `/status/analytics-database` antworten `200`, solange PostgreSQL, Valkey und ClickHouse antworten.

## Nächste Schritte

:::cards
- [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide): Von einem leeren Cluster zu einem Server, der Sie alarmiert.
- [Aktualisierung](/docs/installation/upgrading): Vor jedem Upgrade ein Backup erstellen.
- [Backups](/docs/installation/backups): Die geplanten Backups der Enterprise Edition.
:::
