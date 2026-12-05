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

Um das aus dem Cluster heraus zu prüfen, führen Sie `helm test my-oneuptime --logs` aus. Es fragt OneUptime, was mit ihm selbst nicht stimmt, etwa eine Datenbank, die es nicht erreicht, oder eine fehlgeschlagene Migration, und gibt jedes Problem mit seiner Behebung aus. Die Einrichtungsschritte, die bei einem neuen Server noch offen sind, etwa E-Mail und HTTPS, werden aufgelistet und lassen den Test nicht fehlschlagen.

### Das Admin-Konto anlegen

Das erste Konto auf einem neuen Server wird sein Master-Admin, und nur der Registrierungslink, der das Einrichtungstoken des Servers enthält, kann es anlegen. Das Chart bewahrt das Token im Secret `my-oneuptime-secrets` auf, und `helm install` gibt den Befehl aus, der den Link ausgibt:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Damit OneUptime das Konto beim Start anlegt, ohne Browser, legen Sie sein Passwort in einem Secret ab und nennen Sie es in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Sobald der Server ein Konto hat, wird keines von beiden mehr verwendet, und Sie können dieses Secret löschen. Damit die Registrierung vom ersten Start an aus ist und nur Personen, die in ein Projekt eingeladen wurden, ein Konto anlegen können, setzen Sie außerdem `disableSignup: true`. OneUptime liest es einmal, solange der Server neu ist: Danach entscheidet **Registrierung erlauben** unter **Einstellungen > Authentifizierung** im Admin Dashboard.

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

OneUptime sieht keine Backups, die außerhalb von OneUptime entstehen. Sobald Ihre laufen, klicken Sie beim Punkt Backups auf der Seite **Server-Einrichtung** des Admin Dashboard auf **Dieser Server wird gesichert**. [Notfallwiederherstellung](/docs/installation/disaster-recovery) sagt, wie viel jeder Weg verlieren kann und wie Sie eine Wiederherstellung proben.

## Ihre Schlüssel aufbewahren

Was OneUptime verschlüsselt, lässt sich nur mit dem `encryptionSecret` lesen, mit dem es verschlüsselt wurde. Setzen Sie `oneuptimeSecret` und `encryptionSecret` selbst in der `values.yaml`, damit kein Upgrade sie ersetzt, und bewahren Sie eine Kopie bei Ihren Backups auf, außerhalb des Clusters:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime von außen überwachen

OneUptime benachrichtigt seine Master-Admins, wenn seine E-Mail, seine Sonden oder seine Datenbanken ausfallen, aber es benachrichtigt sie von innen. Fallen der Cluster, PostgreSQL, Valkey oder die Worker-Pods aus, kann niemand darin jemanden benachrichtigen. Überwachen Sie es daher auch von anderswo: von OneUptime Cloud, von einem zweiten OneUptime oder von einem beliebigen Uptime-Dienst.

Senden Sie einen Heartbeat: eine Anfrage, die OneUptime jede Minute sendet, solange es ihm gut geht, also solange PostgreSQL, ClickHouse und Valkey antworten und ein Server seine Hintergrundjobs übernimmt. Legen Sie auf OneUptime Cloud oder einem anderen OneUptime [einen Monitor für eingehende Anfragen an](/docs/monitor/incoming-request-monitor#einen-monitor-für-eingehende-anfragen-erstellen), der offline geht, wenn keine Anfrage eingeht, wie unter [Warnen, wenn Pings ausbleiben](/docs/monitor/incoming-request-monitor#als-offline-markieren-wenn-10-minuten-kein-heartbeat-kommt-ein-totmannschalter). Tragen Sie seine Heartbeat-URL in `values.yaml` ein und wenden Sie die Änderung dann an:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Jede Anfrage ist ein POST mit der Version von OneUptime und nichts weiter. Oben auf **OneUptime-Zustand** im Admin Dashboard steht, wann die letzte gesendet wurde und was die URL geantwortet hat.

Richten Sie außerdem einen HTTP-Monitor auf `https://<host>/status/health`. Er antwortet mit `200`, solange auf **OneUptime-Zustand** nichts zu beheben ist, und mit `503`, solange etwas zu beheben ist oder OneUptime es nicht sagen kann. Er braucht keine Anmeldung und sagt daher nicht mehr als `ok`, `degraded` oder `unknown`. `/status/database`, `/status/global-cache` und `/status/analytics-database` antworten mit `200`, solange PostgreSQL, Valkey und ClickHouse antworten.

## Nächste Schritte

:::cards
- [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide): Von einem leeren Cluster zu einem Server, der Sie alarmiert.
- [Aktualisierung](/docs/installation/upgrading): Vor jedem Upgrade ein Backup erstellen.
- [Backups](/docs/installation/backups): Die geplanten Backups der Enterprise Edition.
- [OneUptime umziehen](/docs/installation/move): Von Docker Compose oder einem anderen Cluster, mit Ihren Daten und Ihren Schlüsseln.
:::
