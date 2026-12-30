# Kubernetes und Helm

Betreiben Sie OneUptime mit dem Helm-Chart auf Ihrem eigenen Kubernetes-Cluster. Ihr OneUptime-Server liefert diese Seite selbst aus: Sie öffnet sich auch ohne Weg ins Internet und beschreibt das Chart der Version, die Sie betreiben. Jeden Wert, den das Chart annimmt, finden Sie in der Dokumentation des Charts auf [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Das Chart installieren](#das-chart-installieren): Eine Werte-Datei und zwei Befehle.
- [Ihre Daten sichern](#ihre-daten-sichern): PostgreSQL und ClickHouse, in Speicher außerhalb des Clusters.
- [Ihre Schlüssel aufbewahren](#ihre-schlüssel-aufbewahren): Ohne was sich Ihre Backups nicht lesen lassen.
- [OneUptime von außen überwachen](#oneuptime-von-außen-überwachen): Erfahren Sie von anderswo, wenn es ausfällt.
- [Fehlerbehebung](#fehlerbehebung): diagnose.sh, die Logs der Pods, OneUptime-Zustand und was zuerst zu prüfen ist.
:::

## Das Chart installieren

Legen Sie eine `values.yaml` mit dem Domainnamen oder der IP-Adresse an, die man verwenden wird, ohne `http://`, und mit der Größe, die laufen soll:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` dimensioniert jeden Pod und jedes Volume. `small` betreibt einen Pod je Dienst, für ein Team oder einen Test. `medium` betreibt zwei je Dienst, mit Autoscaling, für die Produktion. Mit `scale: auto` wählt das Chart anhand der Knoten Ihres Clusters zwischen beiden. [Dimensionierung & Kapazitätsplanung](/docs/installation/sizing) sagt, wie viel Telemetrie jedes aufbewahrt. Ohne `scale` betreibt jeder Dienst einen Pod mit wenig CPU und Arbeitsspeicher, und die Installationshinweise sagen, was dabei fehlt. Oder lassen Sie ein Skript Ihren Cluster auslesen und `values.yaml` für Sie schreiben: siehe [Oder lassen Sie configure.sh sie schreiben](#oder-lassen-sie-configuresh-sie-schreiben).

Installieren Sie dann das Chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Es hat funktioniert, wenn** `kubectl get pods` jeden Pod als `Running` zeigt und die Adresse OneUptime öffnet. Die [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide) macht von dort aus weiter: HTTPS, das Admin-Konto sowie E-Mail, SMS und Anrufe.

Um das aus dem Cluster heraus zu prüfen, führen Sie `helm test my-oneuptime --logs` aus. Es fragt OneUptime, was mit ihm selbst nicht stimmt, etwa eine Datenbank, die es nicht erreicht, oder eine fehlgeschlagene Migration, und gibt jedes Problem mit seiner Behebung aus. Die Einrichtungsschritte, die bei einem neuen Server noch offen sind, etwa E-Mail und HTTPS, werden aufgelistet und lassen den Test nicht fehlschlagen.

### Oder lassen Sie configure.sh sie schreiben

`configure.sh` liest Ihren Cluster aus, stellt die gleichen Fragen wie das Docker-Compose-Installationsskript und schreibt eine kommentierte `values.yaml` für das Chart:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Es fragt nach der Adresse, die Personen öffnen; wie sie OneUptime erreichen (über den eigenen Load Balancer des Charts, Ihren Ingress-Controller, Ihr Gateway oder einen Port auf jedem Knoten); wo HTTPS endet (am Gateway des Charts mit einem Zertifikat von Let's Encrypt, an Ihrem Ingress-Controller, Gateway oder Proxy, oder nirgends); der Größe; eigenen Datenbanken, falls vorhanden; und ob ein GitOps-Werkzeug das Chart installiert. Jede Frage schlägt die Antwort vor, die zu dem gelesenen Cluster passt.

Es liest den Cluster des aktuellen `kubectl`-Kontexts mit `kubectl get` aus und ändert dort nichts:

- die Knoten, um zu sehen, in welcher Cloud sie laufen und was `scale: auto` daraus wählen würde;
- ob ein `LoadBalancer`-Service dort eine Adresse erhält: die Load Balancer einer Cloud, MetalLB oder Cilium;
- die Ingress-Klassen, Gateways und ClusterIssuer von cert-manager;
- die StorageClasses: Wenn keine der Standard ist, sagt es das und bietet die vorhandenen an;
- das Pod-Security-Niveau des Namespace und ob der Cluster OpenShift oder GKE Autopilot ist;
- ob KEDA oder CloudNativePG dort bereits laufen;
- worauf die Adresse aufgelöst wird.

Die geschriebenen Werte nennen mit je einem Wort, `exposure` und `tls`, wie Personen OneUptime erreichen und wo TLS endet, mit einem Kommentar zu jeder Einstellung. Es prüft sie mit `helm template` gegen das Chart und gibt dann den `helm upgrade --install`-Befehl aus, der OneUptime damit installiert. Es fragt nach keinem Passwort und schreibt keines in eine Datei. Eigene Datenbanken und ein GitOps-Werkzeug, das das Chart mit `helm template` rendert, benötigen Secrets; dafür schreibt es `oneuptime-secrets.sh`, die `kubectl create secret`-Befehle, die vor der ersten Installation einmal ausgeführt werden.

Um es ohne Rückfragen auszuführen, etwa in CI, setzen Sie `ONEUPTIME_HOST` und jede weitere Antwort als Variable; `bash configure.sh --help` listet sie auf:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Es benötigt `kubectl` und `helm` sowie bash 3.2 oder neuer, das `/bin/bash` von macOS. Ohne einen erreichbaren Cluster schreibt es die Werte allein aus Ihren Antworten.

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

### Ihre Installation prüfen

Wenn etwas nicht funktioniert, führen Sie `diagnose.sh` auf einem Rechner aus, dessen `kubectl` den Cluster erreicht. Es prüft eine Helm-Installation so, wie der Doctor Docker Compose prüft: jeden Pod und warum einer nicht startet, ein Upgrade, das hängt, PostgreSQL, ClickHouse und Valkey, was OneUptime an sich selbst für falsch hält, die Adresse, die Personen öffnen, und ihr Zertifikat sowie den Ingress. Es liest nur und endet mit dem, was es gefunden hat, das Schlimmste zuerst, jeweils mit der Lösung. Jedes OneUptime liefert das Skript seines eigenen Releases aus:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Es findet das Release und seinen Namespace selbst; nennen Sie sie mit `--namespace` und `--release`, wenn es das nicht kann. Solange OneUptime nicht antwortet, laden Sie das Skript von `https://oneuptime.com/install/diagnose` herunter, das des neuesten Releases, das auch frühere Releases prüft. Es endet mit `1`, wenn etwas zu beheben ist, und mit `2`, wenn es eine Prüfung nicht ausführen konnte.

### Ohne bash prüfen

Auf einem Rechner ohne bash, Windows eingeschlossen, prüft die [OneUptime CLI](/docs/cli/index) das Release allein mit `kubectl`:

```bash
oneuptime doctor --kubernetes
```

Sie findet das Release und seinen Namespace wie `diagnose.sh` und nimmt `--namespace`, `--release`, `--context`, `--logs` und `--json` wie dieses an. Sie prüft, was zuerst schiefgeht, mit den IDs, die `diagnose.sh` seinen Befunden gibt, und denselben Exit-Codes: jeden Pod und warum einer nicht startet, die Nodes, den Migrations-Job eines Upgrades, die Volumes, das Autoscaling, was das Chart in Ihren Werten gefunden hat, was OneUptime an sich selbst für falsch hält, und die Adresse, die Personen öffnen, von Ihrem Rechner aus. `diagnose.sh` prüft außerdem die Datenbanken aus ihren Pods heraus, die Ressourcennutzung und den Ingress und schreibt das Support-Paket.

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

Mit diesem Zeitplan wird PostgreSQL jeden Tag um 03:00 gesichert. CloudNativePG löscht alte Volume-Snapshots nicht: Löschen Sie die, die Sie nicht mehr brauchen, selbst. [Notfallwiederherstellung](/docs/installation/disaster-recovery) sagt, wie viel jeder Weg verlieren kann und wie Sie eine Wiederherstellung üben.

### OneUptime über Ihre Backups informieren

OneUptime sieht Ihre Snapshots nicht, solange sie es ihm nicht mitteilen. Lassen Sie Ihr Backup-Tool diesen Befehl jedes Mal ausführen, wenn ein Backup fertig ist, mit `failed` anstelle von `succeeded` für eines, das fehlgeschlagen ist:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

Der Befehl läuft im App-Pod von OneUptime, der den Cluster-Schlüssel hat, und teilt OneUptime mit, dass gerade eben ein Backup fertig wurde. Führen Sie ihn überall aus, wo `kubectl` Ihren Cluster erreicht.

Der Befehl kann auch sagen, wie groß das Backup war, mit `--size-bytes`, und wann es fertig wurde, mit `--finished-at`, etwa `--finished-at 2026-12-04T03:00:00Z`. Ohne `--finished-at` nimmt OneUptime die Zeit, zu der der Befehl läuft.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Beenden Sie bei jedem anderen Tool das Skript, das Ihre Backups ausführt, mit dem Befehl, damit auch ein fehlgeschlagenes Backup das meldet:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Können Ihre Backups den Befehl nicht ausführen, klicken Sie stattdessen beim Punkt Backups auf **Dieser Server wird gesichert**, und OneUptime verlässt sich auf Ihr Wort.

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

Wenn das Projekt des Monitors [bei jeder Anfrage ein Geheimnis verlangt](/docs/monitor/incoming-request-monitor#bei-jeder-anfrage-ein-geheimnis-verlangen) oder ein anderer Dienst ein Bearer-Token erwartet, setzen Sie auch dieses Geheimnis. Jede Anfrage trägt es dann als `Authorization: Bearer`, und keine andere Adresse bekommt es:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Ohne Geheimnis oder mit einem falschen antwortet ein solches Projekt mit `401`, und **OneUptime-Zustand** meldet es.

Die URL enthält den Schlüssel des Monitors. Das Chart bewahrt sie deshalb wie das Geheimnis in einem Secret auf, und die Pods von OneUptime lesen beides dort. Möchten Sie stattdessen ein eigenes Secret verwenden, legen Sie die URL darin unter dem Schlüssel `heartbeatUrl` ab und das Geheimnis, falls es eines gibt, unter `heartbeatSecret`. Nennen Sie dann nur dieses Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Richten Sie außerdem einen HTTP-Monitor auf `https://<host>/status/health`. Er antwortet mit `200`, solange auf **OneUptime-Zustand** nichts zu beheben ist, und mit `503`, solange etwas zu beheben ist oder OneUptime es nicht sagen kann. Er braucht keine Anmeldung und sagt daher nicht mehr als `ok`, `degraded` oder `unknown`. `/status/database`, `/status/global-cache` und `/status/analytics-database` antworten mit `200`, solange PostgreSQL, Valkey und ClickHouse antworten.

## Fehlerbehebung

Beginnen Sie mit [`diagnose.sh`](#ihre-installation-prüfen), auf einem Rechner, dessen `kubectl` den Cluster erreicht. Es prüft die Pods, die Datenbanken, die Volumes, den Ingress und die Adresse, die Personen öffnen, und gibt dann aus, was OneUptime an sich selbst für falsch hält, jeweils mit der Lösung und einem Link zur Anleitung:

```bash
bash diagnose.sh
```

Das Admin-Dashboard listet dieselben Befunde oben auf **OneUptime-Zustand** auf, und [OneUptime-Zustand](/docs/self-hosted/oneuptime-health) erklärt jeden davon, mit den Befehlen, die ihn bestätigen und beheben. `helm test my-oneuptime --logs` fragt OneUptime aus dem Cluster heraus danach, ohne etwas herunterzuladen.

Um auch die Fehler zu sehen, die jeder Pod von OneUptime in der letzten Stunde protokolliert hat, jede Zeile mit ihrem Pod und ihrer Zeit, fügen Sie `--logs` hinzu. `--since` liest weiter zurück, und `--component` liest die Pods einer Komponente, etwa die von nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Es liest jedes Replikat und jeden Container, auch Init-Container, und bei einem Container, der neu gestartet ist, den Lauf vor dem Neustart, dessen Log sagt, warum er angehalten hat. Jede Komponente zeigt ihre letzten 10 Fehler und wie viele es waren. Ohne das Skript liest `kubectl` dieselben Logs, da jeder Pod von OneUptime das Label `appname=oneuptime` trägt:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Mit einem Label liest `kubectl logs` nur die letzten 10 Zeilen jedes Logs, sofern `--tail=-1` nichts anderes sagt, und hält beim ersten Pod an, der noch startet, sofern `--ignore-errors` nichts anderes sagt.

### Wovor das Chart warnt

`helm install` und `helm upgrade` enden mit den Warnungen des Charts zu Ihren Werten: eingehende E-Mail, die abgewiesen wird, Einstellungen, die den Cache nicht mehr erreichen, ein zweiter Zugang an Ihrem Ingress-Controller vorbei, Autoscaling, das nicht funktionieren kann, und mehr. In einem CI-Log scrollen sie weg, und Argo CD und Flux zeigen sie nie an. Das Chart schreibt sie außerdem in die ConfigMap `<release>-chart-findings`, die die App-Pods einbinden: **OneUptime-Zustand** listet jede Warnung mit ihrer Lösung auf, und `diagnose.sh` gibt sie vor allem anderen aus.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Ändern Sie den Wert, den jede Warnung nennt, in Ihren Helm-Werten und führen Sie `helm upgrade` aus, oder synchronisieren Sie die Anwendung in Argo CD: Eine Warnung verschwindet, sobald das Chart ohne sie gerendert wird. Wenn **OneUptime-Zustand** sagt, dass es sie nicht lesen konnte, führen Sie `helm upgrade` oder die Synchronisierung erneut aus, damit das Chart die ConfigMap neu schreibt.

### Pods sind nicht bereit

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** Kein Knoten hat die CPU oder den Arbeitsspeicher, die der Pod anfordert, oder sein Volume Claim ist nicht gebunden. `kubectl describe pod` sagt, was davon.
- **Running, aber nicht bereit:** Beim Start wartet jeder Pod der App, der Worker, des Telemetrie-Writers und von Ingest, bis PostgreSQL antwortet, damit Kubernetes ihn nicht neu startet. Sein Log sagt, warum er wartet, etwa wegen eines Passworts, das die Datenbank abweist. Beheben Sie in Ihren Helm-Werten, was die Zeile nennt, und führen Sie dann `helm upgrade` aus. Auf ClickHouse oder Valkey wartet kein Pod: Antwortet eines davon nicht, sagen es das Log des Pods und **OneUptime Health**. Nach einem Upgrade warten die neuen Pods außerdem auf die Migrationen des Releases: siehe [Der migrate-Job ist fehlgeschlagen](#der-migrate-job-ist-fehlgeschlagen).
- **CrashLoopBackOff:** Das Log des Laufs vor dem letzten Neustart sagt, warum er angehalten hat, und `diagnose.sh` nennt den Container, wie sein letzter Lauf endete und die erste Fehlerzeile im Log dieses Laufs. `OOMKilled` in `kubectl describe pod` bedeutet, dass er mehr Arbeitsspeicher braucht: Erhöhen Sie `resources.limits.memory` in seinem Abschnitt Ihrer Helm-Werte und führen Sie dann `helm upgrade` aus.
- **ImagePullBackOff:** Der Cluster kann das Image nicht ziehen. Prüfen Sie, ob seine Knoten die Registry erreichen.

Worauf die Pods der App warten, in ihrem Log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Der migrate-Job ist fehlgeschlagen

Mit dem Standardwert des Charts `migrate.hook: false` kehrt `helm upgrade` sofort zurück: Der migrate-Job wendet die Datenbankmigrationen des neuen Releases im Hintergrund an, und die neuen Pods warten nicht bereit auf sie, während die alten Pods weiter bedienen. Mit `migrate.hook: true` wartet `helm upgrade` auf den Job und schlägt fehl, wenn er fehlschlägt. `diagnose.sh` meldet, wenn der Job fehlgeschlagen ist, mit dem Ende seines Logs, oder wenn er länger als 15 Minuten gelaufen ist. Lesen Sie sein Log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Beheben Sie, was das Log nennt, und führen Sie dann die Migrationen erneut aus, wie [Die Migrationen erneut ausführen](/docs/installation/upgrading#die-migrationen-erneut-ausführen) zeigt.

### Die Adresse öffnet sich nicht, oder ihrem Zertifikat wird nicht vertraut

`diagnose.sh` fragt die Adresse an, die Personen öffnen, aus dem Cluster heraus und von Ihrem Rechner aus, und sagt, was es gefunden hat. Sehen Sie sich dann an, was vor OneUptime steht:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Mit Ihrem eigenen Ingress-Controller (`ingress.enabled`) prüfen Sie, ob der Ingress eine Adresse hat und sein Host Ihr `host` ist. Mit cert-manager sagt `kubectl describe certificate`, warum ein Zertifikat nicht ausgestellt oder erneuert wurde. [HTTPS einschalten](/docs/installation/self-hosting-guide#https-einschalten) behandelt jeden Weg.

### Ein Volume ist voll

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Erhöhen Sie die Größe des Volumes in Ihren Helm-Werten, `postgresql.primary.persistence.size` oder `clickhouse.persistence.size`, und führen Sie dann `helm upgrade` aus: Das Chart vergrößert den Claim an Ort und Stelle, wenn seine Storage-Klasse das erlaubt. Die automatische Bereinigung auf der Seite **ClickHouse** unter „OneUptime-Zustand“ verhindert, dass sich der Datenträger von ClickHouse füllt.

### Hintergrundjobs laufen nicht

Die `app`-Pods führen die Hintergrundjobs aus, sofern `worker.enabled` sie nicht auf `my-oneuptime-worker`-Pods verschiebt. Solange kein Pod die Jobs einer Warteschlange übernimmt, warten Alarmierungen und Benachrichtigungen:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Wenn kein Server die Warteschlangen abarbeitet](/docs/self-hosted/architecture#wenn-kein-server-die-warteschlangen-abarbeitet) sagt, wie Sie sie wieder übernehmen lassen.

### Live-Aktualisierungen erreichen den Browser nicht

Seiten aktualisieren sich von selbst über einen WebSocket zu `/realtime/socket` oder per Long-Polling, wo sich kein WebSocket öffnen lässt. Das Gateway des Charts leitet beides weiter und hält die Long-Polling-Anfragen jeder Seite auf einem App-Pod. Hinter Ihrem eigenen Ingress-Controller prüfen Sie, ob:

- der Ingress auf das Gateway zeigt, wie er es tut, sofern Sie nicht `ingress.serviceName` setzen;
- der Controller die Header `Upgrade` und `Connection` weiterleitet: ingress-nginx und Traefik tun das standardmäßig;
- der Controller eine Verbindung länger als eine Minute offen hält. Mit `ingress.className: nginx` setzt das Chart Timeouts von 300 Sekunden. Für einen anderen Controller setzen Sie seine Lese- und Sende-Timeouts in `ingress.annotations` auf über 60 Sekunden und führen dann `helm upgrade` aus.

Oben auf **OneUptime-Zustand** werden Live-Aktualisierungen aus Ihrem Browser getestet, und dort steht, was sie aufgehalten hat.

## Nächste Schritte

:::cards
- [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide): Von einem leeren Cluster zu einem Server, der Sie alarmiert.
- [Aktualisierung](/docs/installation/upgrading): Vor jedem Upgrade ein Backup erstellen.
- [Backups](/docs/installation/backups): Die geplanten Backups der Enterprise Edition.
- [OneUptime umziehen](/docs/installation/move): Von Docker Compose oder einem anderen Cluster, mit Ihren Daten und Ihren Schlüsseln.
:::
