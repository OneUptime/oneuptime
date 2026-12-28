# CloudWatch-Metriken und -Protokolle streamen

Ein verbundenes AWS-Konto kann seine CloudWatch-Metriken und -Protokolle über Amazon Data Firehose an OneUptime streamen. Metriken kommen dann wenige Minuten, nachdem CloudWatch sie hat, an statt erst beim nächsten Lesevorgang der Verbindung, und CloudWatch Logs kommen als OneUptime-Protokolle an, jedes unter der Ressource abgelegt, um die es geht. Ein Befehl in AWS CloudShell richtet alles ein, und es gibt nichts zu betreiben.

:::cards
- [So funktioniert es](#so-funktioniert-es): Ein Metrik-Stream und Protokollabonnements in jeder Region, zugestellt von Firehose.
- [Streaming einrichten](#streaming-einrichten): Wählen Sie, was gestreamt wird, erstellen Sie einen Stream-Schlüssel und führen Sie einen Befehl aus.
- [Was ankommt](#was-ankommt): Metriken an den Ressourcen, die sie messen, und Protokolle an den Ressourcen, von denen sie stammen.
- [Was der Stack anlegt](#was-der-stack-anlegt): Jede Ressource und jede Berechtigung, die der Befehl in Ihrem Konto anlegt.
- [Streaming beenden](#streaming-beenden): Schalten Sie die Schlüssel ab und löschen Sie dann die Stacks.
:::

## So funktioniert es

```mermaid title="Von CloudWatch zu OneUptime"
flowchart TB
    metrics["CloudWatch-Metriken"] --> stream["Metrik-Stream"]
    logs["CloudWatch Logs"] --> filters["Abonnementfilter"]
    stream --> firehose["Amazon Data Firehose"]
    filters --> firehose
    firehose -->|"HTTPS, mit dem<br/>Stream-Schlüssel"| ou["OneUptime"]
    firehose -.->|"was es nicht<br/>zustellen konnte"| bucket["S3-Bucket"]
```

- **Ein Stack in jeder Region.** Der Befehl stellt in jeder Region, aus der Sie streamen, einen CloudFormation-Stack bereit. Sein Metrik-Stream und seine Protokoll-Abonnementfilter übergeben alles an zwei Firehose-Streams, und Firehose stellt es über HTTPS an OneUptime zu.
- **Der Stream-Schlüssel sagt, wem es gehört.** Firehose sendet mit jeder Zustellung den Stream-Schlüssel der Verbindung. Der Schlüssel benennt die Verbindung und damit das Projekt: Nichts in einer Zustellung entscheidet, wohin sie geschrieben wird. OneUptime speichert nur den SHA-256 des Schlüssels.
- **Die Lesevorgänge überlassen gestreamte Metriken dem Stream.** Solange ein Stream einen Namespace einer Region zustellt, lesen und schreiben die Lesevorgänge der Verbindung keine wichtige Metrik davon mehr, die der Stack des Streams enthält, sodass CloudWatch das Lesen dessen, was der Stream sendet, nicht mehr berechnet und kein Datenpunkt doppelt gezählt wird. Auch der Zustand einer Ressource und ihre Kennzahlen-Kacheln beruhen auf dem Stream: Jeder Wert ist die Statistik des Lesevorgangs über fünf Minuten des Streams, also derselbe Wert, den ein Lesevorgang erhalten würde. Hat der Stream einer Region 10 Minuten lang nichts zugestellt, lesen die Lesevorgänge diese Metriken wieder aus CloudWatch, und der letzte Lesevorgang der Verbindung weist darauf hin. Die wichtigen Metriken, die ein Stream ihnen überlässt, schreiben sie weiter, etwa die tägliche Größe eines S3-Buckets und die, die ein vor ihnen erstellter Stack nicht enthält. Die Lesevorgänge finden weiter Ressourcen, ihren Zustand und ihre Änderungen, und übernehmen einen Namespace nach 15 Minuten ohne Zustellung wieder.
- **Nichts geht verloren, während OneUptime es nicht annehmen kann.** Firehose sendet ein abgelehntes Paket bis zu eine Stunde lang erneut und bewahrt es dann 30 Tage lang im S3-Bucket des Stacks auf.

## Bevor Sie beginnen

- **Ein verbundenes AWS-Konto.** Verbinden Sie es zuerst unter **Cloud → Verbinden**: siehe [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts).
- **Ein Projektinhaber, Projektadministrator oder Cloud-Administrator.** Nur sie können einen Stream-Schlüssel erstellen und das Streaming beenden.
- **AWS CloudShell in diesem Konto**, angemeldet als jemand, der CloudFormation-Stacks und IAM-Rollen anlegen darf.
- **Eine HTTPS-Adresse, bei einem selbst gehosteten OneUptime.** Firehose stellt nur an `https://`-Adressen auf Port 443 zu, mit einem Zertifikat, dem AWS vertraut, und die Adresse muss von AWS aus erreichbar sein.

## Streaming einrichten

:::steps
### Den Streaming-Dialog öffnen

Gehen Sie zu **Cloud → Verbinden** und wählen Sie in der Zeile des AWS-Kontos **Metriken und Protokolle streamen**.

### Wählen, was gestreamt wird

**Metriken** streamt jede Schlüsselmetrik jeder Ressource, einmal pro Minute: die Metriken, die OneUptime für jede Ressource darstellt und nach denen es sie bewertet. **Metriken und Protokolle** fügt CloudWatch Logs hinzu, und **Protokolle** streamt nur CloudWatch Logs.

Für Protokolle geben Sie die **Protokollgruppen** an, eine pro Zeile, mit Namen in der **Region** daneben oder mit ARN in ihrer eigenen Region, oder wählen Sie **Jede Protokollgruppe des Kontos, auch neue**. Ein Befehl abonniert höchstens 50 Protokollgruppen mit Namen, in höchstens 10 Regionen.

AWS erlaubt pro Region ein kontoweites Protokollabonnement und pro Protokollgruppe zwei Abonnementfilter. Bevor der Befehl etwas bereitstellt, prüft er beides: Wenn ein anderes Tool, etwa ein SIEM, das kontoweite Abonnement einer Region bereits belegt oder eine von Ihnen genannte Protokollgruppe nicht existiert oder bereits zwei Abonnementfilter hat, sagt er, welche, und richtet nichts ein.

### Einen Stream-Schlüssel erstellen

Wählen Sie **Stream-Schlüssel erstellen**. Der Schlüssel wird nur dieses eine Mal angezeigt, im Befehl: OneUptime speichert nur seinen SHA-256.

### Den Befehl in AWS CloudShell ausführen

Kopieren Sie den Befehl, führen Sie ihn in AWS CloudShell aus und warten Sie, bis er fertig ist. Er schreibt die Vorlage nach `oneuptime-stream.json` und stellt sie in jeder Region bereit, mit dem Schlüssel als Parameter, der nie wieder angezeigt wird.

### Auf die erste Zustellung warten

Der Dialog fragt alle paar Sekunden, was angekommen ist. Firehose stellt innerhalb weniger Minuten nach Abschluss des Befehls zu; der Dialog sagt dann, was woher kam, und die Zeile der Verbindung sagt **Streamt**.
:::

**Weitere Felder** enthält den Rest:

| Feld | Was es bewirkt |
| --- | --- |
| **Jede Metrik, nicht nur die Schlüsselmetriken** | Streamt jede Metrik, die CloudWatch für das Konto hat, auch Ihre eigenen. AWS berechnet jede Metrikaktualisierung, die ein Stream sendet, daher kann es ein Vielfaches kosten |
| **Regionen** | Woher gestreamt wird: zunächst die Regionen, in denen die Verbindung Ressourcen gefunden hat. Leer gelassen, streamt der Befehl aus der eigenen Region von AWS CloudShell. Höchstens 30 |
| **Jedes Konto der Organisation** | Für eine Verbindung, die eine AWS Organization liest: Der Befehl, im Verwaltungskonto ausgeführt, legt über ein StackSet dieselben Stacks auch in jedem Mitgliedskonto an, auch in später beitretenden Konten. Alle Protokollgruppen oder keine: Benannte Protokollgruppen gehören zu einem Konto |
| **Auf andere Weise einrichten** | Die Endpunkte für Metriken und Protokolle und der Schlüssel, um die Streams mit Terraform oder der Konsole einzurichten |

**Vorlage herunterladen** speichert die Vorlage, die der Befehl bereitstellt, um sie auf Ihre eigene Weise bereitzustellen.

## Was ankommt

| Was | Wo es landet |
| --- | --- |
| Metriken | An den Cloud-Ressourcen, die sie messen, mit den Namen und Attributen, die ihnen die Lesevorgänge der Verbindung geben |
| Protokolle | Im Protokoll-Explorer, unter dem Telemetriedienst der Verbindung, mit Konto, Region und Protokollgruppe als Attributen |
| Protokolle einer Protokollgruppe, die AWS nach einer Ressource benennt | Auch an dieser Ressource: Ihre Seite in Cloud erhält einen Tab **Protokolle** |
| Protokolle eines App-Runner-Dienstes, einer Elastic-Beanstalk-Umgebung oder eines ECS-Tasks oder -Clusters | Auch an ihrer Umgebung in App-Plattformen: auf deren Tab **Protokolle** |

Eine Protokollgruppe wird unter einer Ressource abgelegt, wenn AWS sie nach einer benannt hat:

| Protokollgruppe | Ressourcentyp |
| --- | --- |
| `/aws/lambda/<function>` | `AWS::Lambda::Function` |
| `/aws/rds/instance/<instance>/<log>` | `AWS::RDS::DBInstance` |
| `/aws/rds/cluster/<cluster>/<log>` | `AWS::RDS::DBCluster` |
| `/aws/docdb/<cluster>/<log>` | `AWS::DocDB::DBCluster` |
| `/aws/neptune/<cluster>/<log>` | `AWS::Neptune::DBCluster` |
| `/aws/redshift/cluster/<cluster>/<log>` | `AWS::Redshift::Cluster` |
| `/aws/OpenSearchService/domains/<domain>/<log>` | `AWS::OpenSearchService::Domain` |
| `/aws/aes/domains/<domain>/<log>` | `AWS::OpenSearchService::Domain` |
| `/aws/apprunner/<service>/<service-id>/<log>` | `AWS::AppRunner::Service` |
| `/aws/elasticbeanstalk/<environment>/<log>` | `AWS::ElasticBeanstalk::Environment` |
| `/aws/ecs/containerinsights/<cluster>/performance` | `AWS::ECS::Cluster` |
| `/aws/vendedlogs/states/<state-machine>-Logs` | `AWS::StepFunctions::StateMachine` |

Jedes Protokoll trägt die ID der Ressource als `cloud.resource_id`, und die Protokolle einer Lambda-Funktion tragen zusätzlich `faas.name`, sodass sie auch an der Funktion unter Serverless erscheinen. Eine Protokollgruppe mit einem anderen Namen wird trotzdem gestreamt, unter ihrem Konto und ihrer Region. Der Schweregrad eines Protokolls ist der, den seine Nachricht nennt, so wie Lambda, PostgreSQL oder MySQL ihn schreibt.

Die Protokolle eines App-Runner-Dienstes, einer Elastic-Beanstalk-Umgebung und eines ECS-Clusters tragen außerdem `cloud.platform`, ebenso die eines ECS-Tasks aus der Protokollgruppe, die die ECS-Konsole `/ecs/<task-definition-family>` nennt, mit `aws.ecs.task.family`. Mit Konto und Region landen sie damit an ihrer Umgebung in App-Plattformen, die mit ihnen erscheint, falls noch keine App an sie gemeldet hat. Eine App entsteht daraus nicht: Eine App wird nach ihrer eigenen Telemetrie benannt, wie [Cloud-Umgebungen](/docs/telemetry/cloud-environments) beschreibt.

## Was der Stack anlegt

Der Stack heißt `OneUptimeStream-` gefolgt von den ersten 8 Zeichen der ID der Verbindung. Er gibt OneUptime keinen Zugriff auf Ihr Konto: Daten fließen nur hinaus.

| Ressource | Was sie darf |
| --- | --- |
| Ein CloudWatch-Metrik-Stream im Format OpenTelemetry 1.0 | Nur Datensätze in den Firehose-Stream für Metriken schreiben |
| Protokoll-Abonnementfilter oder eine kontoweite Abonnementrichtlinie für jede Protokollgruppe | Nur Datensätze in den Firehose-Stream für Protokolle schreiben |
| Zwei Firehose-Streams, `OneUptime-<suffix>-metrics` und `OneUptime-<suffix>-logs` | An OneUptime zustellen, mit GZIP, einem Puffer von 1 MiB oder 60 Sekunden und einer Stunde Wiederholungen, und was sie nicht zustellen konnten, in den Bucket schreiben |
| Ein S3-Bucket für das, was nicht zugestellt werden konnte | Öffentlicher Zugriff blockiert, verschlüsselt, nach 30 Tagen geleert und beim Löschen des Stacks behalten |
| Eine Protokollgruppe, `/aws/kinesisfirehose/OneUptime-<suffix>` | Enthält die eigenen Zustellfehler von Firehose und wird nie gestreamt |
| Drei IAM-Rollen | Jede vertraut einem AWS-Dienst dieses Kontos und erlaubt nur, was die Zeilen darüber sagen |

AWS berechnet den Metrik-Stream für jede Metrikaktualisierung, die er sendet, und Firehose für das, was es zustellt. Streamen Sie nur die Metriken und Protokollgruppen, die Sie brauchen.

## Streaming beenden

:::steps
### Die Schlüssel abschalten

Wählen Sie in der Zeile des Kontos unter **Cloud → Verbinden** **Streaming beenden**. Jeder Stream-Schlüssel der Verbindung funktioniert sofort nicht mehr, OneUptime lehnt ab, was die Streams zustellen, und die Verbindung liest wieder alle Metriken nach ihrem Zeitplan. Was die Streams zugestellt haben, bleibt erhalten.

### Die Stacks löschen

Die Streams bleiben in AWS, und AWS berechnet sie, bis ihre Stacks gelöscht sind. Der Dialog zeigt den Befehl, für die Regionen, aus denen die Streams geliefert haben, und die, in denen die Verbindung Ressourcen gefunden hat:

```bash
for REGION in us-east-1 eu-west-1; do
  aws cloudformation delete-stack --region "$REGION" --stack-name OneUptimeStream-6f1c3a2e
done
```

Führen Sie bei einer Verbindung, die eine AWS Organization liest, den Befehl des Dialogs im Verwaltungskonto aus: Wurde die Organisation gestreamt, löscht er auch die Stacks jedes Mitgliedskontos und das StackSet.
:::

Um zu ändern, was ein Stack streamt, öffnen Sie erneut **Metriken und Protokolle streamen**, wählen Sie **Neuen Schlüssel erstellen** und führen Sie den neuen Befehl aus. Der Schlüssel, den er ersetzt, funktioniert noch 24 Stunden, sodass keine Zustellung abgelehnt wird, während die Stacks aktualisiert werden. Höchstens 3 ersetzte Schlüssel funktionieren gleichzeitig.

Wenn die Zeile des Kontos **Stream aktualisieren** anzeigt, wurden seine Stacks erstellt, bevor OneUptime jede wichtige Metrik streamte, und bis sie aktualisiert sind, liest die Verbindung die wichtigen Metriken, die sie nicht enthalten, aus CloudWatch, sodass keine fehlt. Wählen Sie **Stream aktualisieren**: Der Dialog zeigt einen Befehl, der jeden Stack direkt aktualisiert, ohne neuen Schlüssel. Er liest die eigene Vorlage des Stacks aus CloudFormation zurück, gibt ihrem Metrik-Stream die aktuellen Filter für wichtige Metriken und ihrem Firehose-Stream für Metriken die gemeinsamen Attribute der Vorlage und stellt sie mit dem vorhandenen Schlüssel bereit, sodass der Stack seine Protokollgruppen behält. Er braucht `jq`, das AWS CloudShell mitbringt. Führen Sie ihn bei einer Verbindung, die eine AWS Organization liest, im Verwaltungskonto aus: Er aktualisiert das StackSet und damit auch die Stacks jedes Mitgliedskontos. AWS startet einen Metrik-Stream neu, dessen Filter sich ändern, und sendet nur die Datenpunkte, die danach kommen.

## Auf andere Weise einrichten

Geben Sie jedem Firehose-Stream ein HTTP-Endpunktziel mit diesen Werten und dem Metrik-Stream das Ausgabeformat OpenTelemetry 1.0:

| Einstellung | Wert |
| --- | --- |
| Metrik-Endpunkt | `https://oneuptime.com/telemetry/aws-firehose/v1/metrics` |
| Protokoll-Endpunkt | `https://oneuptime.com/telemetry/aws-firehose/v1/logs` |
| Zugriffsschlüssel | Der Stream-Schlüssel, gesendet als `X-Amz-Firehose-Access-Key` |
| Inhaltskodierung | `GZIP` |
| Puffer | 1 MiB oder 60 Sekunden |
| Wiederholungsdauer | 3600 Sekunden, mit einem S3-Bucket für das, was nicht zugestellt werden konnte |
| Gemeinsame Attribute | Am Firehose-Stream für Metriken `oneuptime-stream-template` auf `3` und `oneuptime-stream-metrics` auf `key` gesetzt, oder auf `all` bei einem Stream aller Metriken. Nur wenn die Filter des Metrik-Streams denen der Vorlage entsprechen, die **Vorlage herunterladen** zum Kopieren bereitstellt |

Ersetzen Sie bei einem selbst gehosteten OneUptime `https://oneuptime.com` durch die HTTPS-Adresse Ihres OneUptime. Der Metrik-Endpunkt nimmt auch einen Metrik-Stream im JSON-Format an. Ohne die gemeinsamen Attribute nimmt OneUptime von einem so eingerichteten Metrik-Stream an, dass er nur die wichtigen Metriken enthält, mit denen die Streams begannen, und liest die übrigen aus CloudWatch. Mit ihnen überlässt es dem Stream jede wichtige Metrik, die die Vorlage enthält, wie bei einem Stack, den der Befehl erstellt hat.

OneUptime beantwortet jede Zustellung so, wie Firehose es erwartet:

| Antwort | Wann | Was Firehose tut |
| --- | --- | --- |
| `200` | Die Zustellung wurde angenommen, oder sie wurde schon früher angenommen | Macht weiter |
| `400` | Es ist keine Firehose-Zustellung, die OneUptime lesen kann, etwa eine, deren Inhalt nicht das JSON von Firehose ist | Sendet sie bis zu eine Stunde lang erneut |
| `401` | Der Schlüssel gehört nicht zu denen der Verbindung | Sendet sie bis zu eine Stunde lang erneut |
| `402` | Das Projekt kann nicht für Telemetrie abgerechnet werden | Sendet sie bis zu eine Stunde lang erneut |
| `403` | Die Verbindung ist ausgeschaltet, oder das Projekt kann keine Telemetrie annehmen | Sendet sie bis zu eine Stunde lang erneut |
| `413` | Die Anfrage ist größer als 4 MiB, sie wird entpackt größer als 32 MiB, oder ihre Datensätze belegen mehr als 256 MiB Speicher | Bewahrt sie im Bucket auf |
| `429` | Die Streams der Verbindung haben mehr als 600 Zustellungen in einer Minute gesendet, oder OneUptime speichert noch zuvor gesendete Telemetrie | Sendet sie später erneut |

## Fehlerbehebung

:::details Der Dialog wartet weiter auf die erste Zustellung
Prüfen Sie, ob der Befehl in jeder Region ohne Fehler fertig wurde: `aws cloudformation describe-stacks --stack-name OneUptimeStream-6f1c3a2e` nennt den Status des Stacks. Ein Metrik-Stream stellt nur Metriken zu, die CloudWatch hat, daher sendet eine Region ohne Ressourcen nichts. Prüfen Sie bei einem selbst gehosteten OneUptime, ob AWS seine Adresse über HTTPS auf Port 443 erreicht.
:::

:::details Die Verbindung sagt Stream abgelehnt
Der Dialog und der Tooltip der Zeile sagen, warum. Ein falscher Schlüssel bedeutet, dass die Stacks mit einem Schlüssel laufen, der nicht mehr funktioniert: Erstellen Sie einen neuen Schlüssel und führen Sie den Befehl erneut aus. Firehose sendet weiter, was es hält, und es wird angenommen, sobald der Schlüssel stimmt.
:::

:::details Der Befehl meldet `Nothing was set up`
Die Zeilen darüber sagen, warum, jeweils mit ihrer Region oder Protokollgruppe. Wenn ein anderes Tool das kontoweite Protokollabonnement einer Region belegt, geben Sie stattdessen die zu streamenden Protokollgruppen an oder entfernen Sie die Richtlinie dieses Tools. Wenn eine Protokollgruppe bereits zwei Abonnementfilter hat, entfernen Sie einen davon oder lassen Sie die Gruppe weg. Wenn es keine solche Protokollgruppe gibt, prüfen Sie ihren Namen und ihre Region oder geben Sie ihren ARN an. Führen Sie den Befehl dann erneut aus.
:::

:::details Die Protokolle einer Lambda-Funktion erscheinen nicht auf ihrer Seite
Die Seite zeigt die Protokolle der Protokollgruppe, die nach der Funktion benannt ist, `/aws/lambda/<function>`. Eine Funktion, die in eine Protokollgruppe mit einem anderen Namen schreibt, streamt ihre Protokolle nur unter ihrem Konto und ihrer Region.
:::

## Nächste Schritte

:::cards
- [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts): Was eine Verbindung liest, und wie oft.
- [Cloud-Ressourcen (IaaS & PaaS)](/docs/telemetry/cloud-resources): Jeder Ressourcentyp, den OneUptime erkennt.
- [Protokoll-Explorer](/docs/telemetry/logs-explorer): Durchsuchen und filtern Sie, was die Streams zugestellt haben.
:::
