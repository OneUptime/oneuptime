# ClickHouse-Datenträger

ClickHouse speichert die gesamte Telemetrie eines Servers: seine Logs, Metriken, Traces, Ausnahmen und Profile. Wenn einer seiner Datenträger voll ist, speichert ClickHouse keine Telemetrie mehr. OneUptime prüft jeden ClickHouse-Datenträger alle fünf Minuten und benachrichtigt die Master-Admins, bevor einer voll ist.

:::cards
- [Was Ihnen mitgeteilt wird](#was-ihnen-mitgeteilt-wird): Eine E-Mail, dann eine Ausfallbenachrichtigung.
- [Wann er voll ist](#wann-er-voll-ist): Die Prognose und die letzten 30 Tage jedes Datenträgers.
- [Die Benachrichtigung ändern oder ausschalten](#die-benachrichtigung-ändern-oder-ausschalten): Ein Schalter auf der ClickHouse-Seite.
- [ClickHouse mehr Platz geben](#clickhouse-mehr-platz-geben): Ein größerer Datenträger oder weniger Telemetrie.
- [Automatische Bereinigung](#automatische-bereinigung): Die älteste Telemetrie löschen, um Platz zu schaffen.
- [Aus Ihrer Konfiguration setzen](#aus-ihrer-konfiguration-setzen): Helm-Werte oder `config.env`, für einen neuen Server.
- [Wenn ClickHouse Telemetrie abweist](#wenn-clickhouse-telemetrie-abweist): Schreibgeschützte Tabellen und Keeper.
- [Telemetrie über ihre Aufbewahrung hinaus](#telemetrie-über-ihre-aufbewahrung-hinaus): Was ClickHouse hätte löschen sollen, und wie Sie den Platz freigeben.
:::

## Was Ihnen mitgeteilt wird

Es zählt der vollste Datenträger: In einem Cluster ist das der vollste Datenträger aller Shards und Replikate. Ebenso zählt ein Datenträger, der laut Prognose innerhalb von 14 Tagen voll ist, egal wie voll er ist: siehe [Wann er voll ist](#wann-er-voll-ist).

| Belegung des Datenträgers | Was passiert |
| --- | --- |
| 80 %, die Benachrichtigungsschwelle | **OneUptime-Zustand > Kapazität** zeigt **ClickHouse-Festplatte** als nahe am Grenzwert, mit der Einstellung, die ihr mehr Platz gibt. Jeder Master-Admin erhält eine E-Mail. |
| Laut Prognose innerhalb von 14 Tagen voll | Dasselbe wie bei der Schwelle. Die E-Mail sagt, wann der Datenträger voll ist. |
| Laut Prognose innerhalb von 3 Tagen voll | Jeder Master-Admin erhält die zweite E-Mail, als kritisch markiert. |
| 90 % | Jeder Master-Admin erhält die zweite E-Mail, als kritisch markiert, und eine Ausfallbenachrichtigung per Push und SMS, über die Kanäle, die unter **OneUptime-Zustand > Ausfallbenachrichtigungen** im Admin-Dashboard gewählt sind. |
| 5 Punkte unter der Schwelle (75 %) | Wieder fehlerfrei. Wenn sich der Datenträger das nächste Mal füllt, werden Sie erneut benachrichtigt. |
| Unter 85 % nach einer Ausfallbenachrichtigung | Eine Ausfallbenachrichtigung meldet, dass der Datenträger wieder Platz hat. |

Jede E-Mail wird einmal gesendet. Die Ausfallbenachrichtigung, dass der Datenträger wieder Platz hat, wird innerhalb von 5 Minuten gesendet, jede andere höchstens einmal pro Stunde.

Das ist auf jedem Server eingeschaltet, ob neu oder aktualisiert. Ein Server, der von einem Release aktualisiert wird, in dem es ausgeschaltet war, schaltet es ein: siehe [Aktualisierung](/docs/installation/upgrading#weitere-änderungen-in-18).

## Wann er voll ist

OneUptime sagt voraus, wann jeder ClickHouse-Datenträger voll ist, aus dem, was ClickHouse bereits weiß: wie viel Platz ein Tag Telemetrie auf dem Datenträger belegt, über die letzten sieben vollständigen Tage, und wie lange ein Tag davon bleibt, bevor seine Aufbewahrung ihn löscht. Ein Datenträger, der sich noch bis zu dem füllt, was seine Aufbewahrung behält, gilt deshalb nicht als bald voll: Telemetrie, die 15 Tage aufbewahrt wird, lässt den Datenträger nicht mehr wachsen, sobald ihr erster Tag gelöscht ist. Die Vorhersage umfasst nur Telemetrie. Was sonst auf dem Datenträger wächst, bei Docker Compose etwa PostgreSQL, Images und Backups, zählt zu seinem Füllstand und damit für die E-Mails bei 80 % und 90 %.

- **OneUptime-Zustand > Kapazität** und **OneUptime-Zustand > ClickHouse** zeigen die letzten 30 Tage jedes Datenträgers und sagen, wann er voll ist, etwa „Bei 40 GB pro Tag ist er um den … voll (noch 5 Tage)“, oder wo seine Telemetrie nicht weiter wächst, etwa „Die Telemetrie wächst nach Ablauf ihrer Aufbewahrungsdauer nicht weiter. Der Datenträger ist dann mit etwa 480 GB von 500 GB belegt, sofern nichts anderes darauf wächst“.
- **OneUptime-Zustand > Kapazität** sagt unter **Kapazitätsplan**, ob der Datenträger Platz für das Anderthalbfache dessen hat, worauf sich seine Daten einpendeln, und welche Größe das schafft: mit dem `helm upgrade`, das sie auf Kubernetes setzt, oder als die Größe, auf die Sie den Datenträger des Servers unter Docker Compose vergrößern.
- Ein Datenträger, der laut Prognose innerhalb von 14 Tagen voll ist, ist nahe am Grenzwert, egal wie voll er ist: Jeder Master-Admin erhält die E-Mail, die sagt, wann er voll ist, und OneUptime-Zustand zeigt einen Befund **ClickHouse-Festplatte** mit dem Tag. Innerhalb von 3 Tagen erhalten sie die zweite E-Mail, als kritisch markiert, und der Befund muss behoben werden. Die Ausfallbenachrichtigung per Push und SMS geht weiterhin bei 90 % Belegung hinaus.
- Ein neuer Server meldet, dass es noch nicht genug Verlauf gibt: Die Prognose braucht drei Tage Telemetrie auf dem Datenträger.
- Wo sich die Parts von ClickHouse nicht lesen lassen, etwa auf einem Knoten, der nicht antwortet, liest die Prognose stattdessen die eigenen Stichproben des Datenträgers: den Median seiner Änderungen von einem Tag zum nächsten über die letzten zwei Wochen.
- Für eine Tabelle mit Telemetrie, die ClickHouse hätte löschen sollen, sagt die Prognose voraus, dass sie alles davon behält, da ihre Aufbewahrung nicht angewendet wird: siehe [Telemetrie über ihre Aufbewahrung hinaus](#telemetrie-über-ihre-aufbewahrung-hinaus).

OneUptime speichert einmal pro Stunde eine Stichprobe jedes Datenträgers und jedes anderen Grenzwerts auf der Seite „Kapazität“, 400 Tage lang. Die Worker löschen ältere.

Um einem Datenträger, der sich füllt, mehr Platz zu geben, erhöhen Sie auf Kubernetes `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` mit dem Altinity-Operator) und führen `helm upgrade` aus. Mit Docker Compose vergrößern Sie den Datenträger des Servers, auf dem es läuft. Oder bewahren Sie weniger Telemetrie auf: siehe [ClickHouse mehr Platz geben](#clickhouse-mehr-platz-geben).

## Die Benachrichtigung ändern oder ausschalten

:::steps
### Die ClickHouse-Seite öffnen
Öffnen Sie im Admin-Dashboard **OneUptime-Zustand** und dann **ClickHouse**.

### Die Kapazitätsrichtlinie bearbeiten
Wählen Sie **Kapazitätsrichtlinie bearbeiten**. Schalten Sie **Bei hoher Auslastung benachrichtigen** aus, oder ändern Sie **Benachrichtigungsschwelle (%)**, und speichern Sie dann.
:::

- Ausgeschaltet wird weder eine E-Mail noch eine Ausfallbenachrichtigung zum Datenträger von ClickHouse gesendet. **OneUptime-Zustand > Kapazität** zeigt weiterhin, wie voll er ist.
- Bei einer Schwelle über 90 % gehen die zweite E-Mail und die Ausfallbenachrichtigung stattdessen bei der Schwelle hinaus.

## ClickHouse mehr Platz geben

| Installation | Was zu tun ist |
| --- | --- |
| Kubernetes (Helm) | Erhöhen Sie `clickhouse.persistence.size`, oder mit dem Altinity-Operator `clickhouseOperator.altinity.persistence.size`, und führen Sie `helm upgrade` aus. Das Chart vergrößert das Volume an Ort und Stelle, wenn seine Storage Class das zulässt. |
| Docker Compose | Vergrößern Sie den Datenträger des Servers, auf dem Docker Compose läuft. ClickHouse speichert seine Daten im Volume `clickhouse` auf diesem Datenträger. |
| Jede | Bewahren Sie weniger Telemetrie auf: Senken Sie ihre Aufbewahrung unter **Projekteinstellungen > Telemetrie & APM > Datenaufbewahrung**. Siehe [Datenaufbewahrung](/docs/telemetry/data-retention). |

## Automatische Bereinigung

Die automatische Bereinigung ist aus, solange Sie sie nicht auf der ClickHouse-Seite einschalten.

Ist sie eingeschaltet, löscht OneUptime die ältesten Telemetrie-Partitionen im ganzen Cluster endgültig, sobald ein Datenträger den Bereinigungsauslöser erreicht (90 %, sofern nicht geändert), bis jeder Datenträger wieder beim Bereinigungsziel ist (80 %, sofern nicht geändert). Gelöschte Telemetrie lässt sich nur mit einem Backup zurückholen.

Jeder Lauf steht unter **OneUptime-Zustand > Zustandsprotokoll**, zusammen damit, wie viel des belegten Platzes auf dem vollsten Datenträger Telemetrie war. War das meiste etwas anderes, wie bei Docker Compose mit PostgreSQL, Images und Backups auf demselben Datenträger, erreicht die Bereinigung ihr Ziel womöglich nie: [Legen Sie die Daten von OneUptime auf einen eigenen Datenträger](/docs/installation/docker-compose#die-daten-von-oneuptime-auf-einen-eigenen-datenträger-legen), oder entfernen Sie die Images früherer Versionen mit `npm run cleanup`.

## Aus Ihrer Konfiguration setzen

Ein mit Helm oder Docker Compose installierter Server kann mit diesen Einstellungen bereits gesetzt starten. Setzen Sie sie in den Werten `clickhouseCapacity` des Helm-Charts oder mit Docker Compose in `config.env`:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm-Wert | `config.env` | Was er annimmt |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` oder `false`. Ein, außer bei `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | Ein ganzer Prozentwert von 1 bis 100. 80, wenn nicht gesetzt |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` oder `false`. Aus, außer bei `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | Ein ganzer Prozentwert von 1 bis 100. 90, wenn nicht gesetzt |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | Ein ganzer Prozentwert von 1 bis 100, unter dem Auslöser. 80, wenn nicht gesetzt |

- Sie werden einmal gelesen, wenn der Server neu ist. Von da an hält die ClickHouse-Seite die Einstellungen und zeigt die geltenden an.
- Ein Wert, der später in der Konfiguration geändert wird, wird nicht angewendet. Ändern Sie ihn auf der Seite.
- Jeder Wert wird so geprüft, wie die Seite ihn prüft. Einer, der abgewiesen würde, etwa ein Ziel über dem Auslöser, wird ausgelassen, und das Log des Servers nennt den Grund. Die anderen werden trotzdem gesetzt.
- Lassen Sie einen Wert leer, um den Standard von OneUptime zu behalten.

## Wenn ClickHouse Telemetrie abweist

Jede ClickHouse-Tabelle, in der OneUptime Telemetrie speichert, ist repliziert, und ClickHouse Keeper koordiniert sie, auch auf einem einzelnen Server. Dort läuft Keeper innerhalb von ClickHouse und speichert sein Log auf dem Datenträger von ClickHouse, sodass ein voller Datenträger Keeper anhalten kann. Eine Tabelle, deren Keeper-Sitzung verloren geht, wird schreibgeschützt, und ClickHouse weist jede Einfügung in sie ab, obwohl es weiterhin antwortet. Die Übersicht von OneUptime-Zustand und `npm run doctor` melden das:

| Befund | Was er bedeutet |
| --- | --- |
| **Von ClickHouse abgewiesene Einfügungen** | In den letzten 10 Minuten hat ClickHouse Telemetrie abgewiesen und nennt den Grund: `NOT_ENOUGH_SPACE` (ein voller Datenträger), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` oder `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (es akzeptiert das ClickHouse-Passwort von OneUptime nicht mehr). Dort steht auch, ob OneUptime diese Telemetrie aufbewahrt und speichert, sobald ClickHouse sie annimmt, oder ob sie nicht gespeichert wurde. |
| **Schreibgeschützte ClickHouse-Tabellen** | Die Tabellen, die ClickHouse schreibgeschützt hält, mit ihren Namen. |
| **ClickHouse Keeper** | ClickHouse kann Keeper nicht erreichen. |
| **Verteilte Einfügungen in ClickHouse** | Telemetrie, die ClickHouse für seine Shards zurückhält und nicht weitersenden konnte, mit der Tabelle. |

Führen Sie die folgenden Anweisungen in `clickhouse-client` aus, und lesen Sie den Fehler im Log von ClickHouse nach, je nach Installation:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Verwenden Sie den Namen Ihres Releases anstelle von `my-oneuptime`. Mit dem Altinity-Operator listet `kubectl get pods` seine ClickHouse- und Keeper-Pods auf.
:::

So holen Sie schreibgeschützte Tabellen zurück:

:::steps
### ClickHouse Platz geben
Wenn ein Datenträger voll ist, [geben Sie ClickHouse zuerst mehr Platz](#clickhouse-mehr-platz-geben).

### Keeper prüfen
Auf einem einzelnen Server ist Keeper ClickHouse selbst: Suchen Sie im Log von ClickHouse nach dem Keeper-Fehler. Prüfen Sie mit dem Altinity-Operator die Pods `<release>-clickhouse-keeper`.

### Die schreibgeschützten Tabellen neu starten
Listen Sie sie in `clickhouse-client` auf, und starten Sie dann jede einzelne neu:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Meldet ClickHouse, dass die Metadaten einer Tabelle in Keeper verloren sind, führen Sie stattdessen `SYSTEM RESTORE REPLICA` für sie aus.
:::

Für Telemetrie, die für die Shards zurückgehalten wird, lesen Sie nach, warum sie nicht weitergesendet werden konnte:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Beheben Sie, was `last_exception` nennt, etwa einen ausgefallenen Shard, eine schreibgeschützte Tabelle oder einen vollen Datenträger. ClickHouse sendet die Dateien dann von selbst; `SYSTEM FLUSH DISTRIBUTED` für die Tabelle sendet sie sofort.

## Telemetrie über ihre Aufbewahrung hinaus

ClickHouse löscht Telemetrie, deren Aufbewahrung abgelaufen ist, in seinen Hintergrund-Merges: Die Zeilen eines Tages mit derselben Aufbewahrung werden zusammen gelöscht, in der ersten Mitternacht nach dem Ende ihrer Aufbewahrung. Auf einem fast vollen Datenträger können keine Merges laufen, und eine fehlgeschlagene Mutation kann sie aufhalten. Dann bleibt die Telemetrie, und der Datenträger füllt sich schneller, als die Aufbewahrungseinstellungen erlauben.

OneUptime-Zustand meldet es, wenn ClickHouse noch Telemetrie behält, die es vor mindestens zwei Tagen hätte löschen sollen, mit den Tabellen, ihren Partitionen und der Größe. **OneUptime-Zustand > ClickHouse** zeigt als **Über die Aufbewahrung hinaus**, wie viel der ClickHouse-Datenträger sie belegt, die Kopie jedes Replikats mitgezählt.

- Eine Partition zählt nur, wenn sie vollständig über ihre Aufbewahrung hinaus ist, auf jedem Knoten. Ein Tag, der auf irgendeinem Shard noch Telemetrie innerhalb ihrer Aufbewahrung enthält, zählt nicht.
- Es wird aus den Parts von ClickHouse gelesen, auf jedem Knoten. Solange ein Knoten nicht antwortet, zeigt **Über die Aufbewahrung hinaus** einen Strich: Es lässt sich nicht sagen.

Führen Sie die folgenden Anweisungen in `clickhouse-client` aus, je nach Installation:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Verwenden Sie den Namen Ihres Releases anstelle von `my-oneuptime`. Mit dem Altinity-Operator listet `kubectl get pods` seine ClickHouse- und Keeper-Pods auf.
:::

So geben Sie diesen Platz frei:

:::steps
### ClickHouse mergen lassen
Wenn ein Datenträger fast voll ist, [geben Sie ClickHouse mehr Platz](#clickhouse-mehr-platz-geben). Suchen Sie dann in `clickhouse-client` nach einer fehlgeschlagenen Mutation, und beheben oder beenden Sie sie:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Die Aufbewahrung anwenden
Lassen Sie ClickHouse die Aufbewahrung auf jede Partition anwenden, die OneUptime-Zustand nennt, die älteste zuerst. Es zeigt den Befehl für die älteste, mit Ihrer Datenbank und Ihrem Cluster, etwa:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Er löscht nur die Zeilen, deren Aufbewahrung abgelaufen ist. Verfolgen Sie ihn in `system.mutations`, bis er fertig ist:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Oder die Partition löschen
Um den Platz sofort freizugeben, löschen Sie stattdessen die Partition, auf jedem Knoten. `max_partition_size_to_drop = 0` hebt den Schutz von ClickHouse gegen das Löschen einer Partition über 50 GB auf, nur für diese Anweisung:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Nächste Schritte

:::cards
- [Dimensionierung & Kapazitätsplanung](/docs/installation/sizing): Wie viel Datenträgerplatz ClickHouse braucht.
- [Datenaufbewahrung](/docs/telemetry/data-retention): Wie lange Telemetrie aufbewahrt wird.
:::
