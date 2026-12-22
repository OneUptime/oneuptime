# Datensicherheit

Datensicherheit findet die sensiblen Daten, die Ihr Unternehmen aufbewahrt - in Cloud-Buckets, Datenbanken und Warehouses und in der Telemetrie, die Sie an OneUptime senden - und sagt Ihnen, was daran nicht stimmt, wie sie aufbewahrt werden. Sie findet die Datenspeicher selbst, liest, wie jeder eingerichtet ist, nimmt Stichproben von dem, was er enthält, und eröffnet für jeden Mangel ein Problem, nach Risiko geordnet.

Sie beantwortet vier Fragen:

:::cards
- [Wo sind unsere sensiblen Daten?](/docs/data-security/data-types): 143 Datentypen, von Kartennummern und nationalen Ausweisnummern bis zu API-Schlüsseln, gefunden in Buckets, Tabellen und Telemetrie.
- [Sind sie exponiert?](/docs/data-security/checks-and-issues): 35 Prüfungen jedes Datenspeichers: öffentlicher Zugriff, Verschlüsselung, Backups, Protokollierung, Geheimnisse und Kopien.
- [Wer kann sie erreichen, und wohin gelangen sie?](/docs/data-security/flows-access-residency): Jede Identität, die einen Datenspeicher erreichen kann, die riskanteste zuerst, welche Dienste ihn nutzen und welche KI-Anbieter und Hosts seine Daten erreichen.
- [Entsprechen sie unseren Regeln?](/docs/data-security/compliance): Residenzregeln und neun Compliance-Rahmenwerke, bewertet anhand dessen, was die Scans gefunden haben.
:::

## So funktioniert es

```mermaid title="Von Ihren Konten zu einem Problem, das jemand behebt"
flowchart TB
    sources["Cloud-Konten, Datenbanken<br/>und Ihre Telemetrie"] --> discover["Die Erkennung findet<br/>jeden Datenspeicher"]
    discover --> read["Konfiguration gelesen<br/>und Inhaltsstichproben"]
    read --> classify["Datentypen gefunden,<br/>Stichproben maskiert"]
    classify --> checks["Prüfungen jedes Datenspeichers"]
    checks --> issues["Probleme, nach Risiko geordnet"]
    issues --> soc["Sicherheitsfälle"]
    issues --> oncall["Warnungen und Bereitschaft"]
    issues --> owners["E-Mail an die Eigentümer"]
```

1. Die **Erkennung** findet die Datenspeicher, die OneUptime bereits kennt: Ihr Cloud-Inventar, die Datenbanken, die das Produkt Database überwacht, die Datenbanken, mit denen Ihre Dienste laut Dienstkarte sprechen, und die Telemetrie jedes Dienstes. Einen Datenspeicher fügen Sie nur dann von Hand hinzu, wenn keine Quelle ihn aufführt.
2. **Das Lesen der Konfiguration** fragt jede Cloud, wie jeder Datenspeicher eingerichtet ist: wer ihn erreichen kann und wie er verschlüsselt, gesichert und protokolliert wird. Es liest Einstellungen, nie Daten.
3. **Inhaltsstichproben** lesen ein wenig von dem, was ein Datenspeicher enthält, wo Sie es erlauben: einige Objekte jeder Art in einem Bucket, einige Zeilen jeder Tabelle, die neuesten Datensätze der Telemetrie jedes Dienstes.
4. Die **Klassifizierung** findet sensible Werte in den Stichproben und behält Zählungen und maskierte Stichproben, nie einen Wert.
5. **Prüfungen** entscheiden, was an jedem Datenspeicher nicht stimmt und wie schlimm das für die Daten ist, die er enthält. Jede fehlschlagende Prüfung eröffnet ein Problem, das sich von selbst schließt, sobald die Prüfung besteht.

## Was sie anders macht

- **Ihre Telemetrie ist ein Datenspeicher.** Die Logs, Traces, Metriken, Ausnahmen, Sitzungswiedergaben und KI-Unterhaltungen jedes Dienstes werden wie ein Bucket geprüft, jede Stunde. Eine E-Mail-Adresse in einer Logzeile ist ein Fund, und **Bereinigen** maskiert sie von da an bei der Aufnahme. Siehe [Sensible Daten in der Telemetrie](/docs/data-security/telemetry).
- **Datenflüsse stammen aus echtem Verkehr.** Die Dienstkarte sagt, welcher Dienst welche Datenbank nutzt, KI-Aufrufe nennen den Anbieter, den sie erreichen, und Kopien von Produktionsdaten werden durch den Vergleich von Fingerabdrücken gefunden. Siehe [Datenflüsse, Zugriff und Residenz](/docs/data-security/flows-access-residency).
- **Zugriff wird von beiden Seiten gelesen.** Datensicherheit liest, wen die eigenen Einstellungen jedes Datenspeichers hereinlassen, und bei AWS, was jede Rolle und jeder Benutzer über die eigenen IAM-Richtlinien erreichen darf und wann sie zuletzt verwendet wurden. **Zugriff** ordnet jede Identität nach dem Schaden, den sie anrichten könnte, und Zugriff auf sensible Daten, der seit 90 Tagen nicht verwendet wurde, ist ein Problem. Siehe [Wer einen Datenspeicher erreichen kann](/docs/data-security/flows-access-residency#wer-einen-datenspeicher-erreichen-kann).
- **Belege werden immer maskiert.** Ein Fund behält Zählungen und höchstens drei maskierte Stichproben, etwa `j***@e******.com`, maskiert im Scanner, bevor irgendetwas ihn verlässt. Schalten Sie Stichproben aus, und er behält nur Zählungen.
- **Der Scanner ist Open Source.** Muster, Prüfsumme, Kontextwörter und Testwerte jedes Datentyps stehen im Quellcode von OneUptime, sodass Sie genau nachlesen können, was einen Fund ausmacht. Derselbe Code läuft auf den Workern von OneUptime, auf einer Sonde und im Feld **Testen**.
- **Sie arbeitet mit dem Rest von OneUptime zusammen.** Ein kritisches Problem eröffnet einen Sicherheitsfall zum Datenspeicher, sodass [Security Operations](/docs/telemetry/security-cases) ihn wie jede andere Bedrohung bearbeitet, und jeder Sicherheitsfall zeigt die sensiblen Daten, die seine Benutzer und Rollen erreichen können. Sie kann eine Warnung auslösen, die alarmiert, wer gerade Bereitschaft hat, und sie schickt den Eigentümern des Datenspeichers eine E-Mail. Siehe [Integrationen der Datensicherheit](/docs/data-security/integrations).
- **OneUptime AI hilft beim Beheben.** **Problem analysieren** sagt, ob ein Problem echt ist, was es gefährdet, was die Korrektur beeinträchtigen würde und was der kürzeste Weg zur Behebung ist, **Mit KI beheben** öffnet einen Pull Request in Ihrem Infrastrukturcode, und OneUptime AI schlägt vor, was ein Feld enthält, das kein Detektor zuordnen konnte, damit ein Mensch es bestätigt. Ihre Daten werden ihm nie gesendet: siehe [OneUptime AI in der Datensicherheit](/docs/data-security/ai).

## Bevor Sie beginnen

- **Eine Rolle, die sie einrichten darf.** Projektinhaber, Projektadministratoren und Sicherheits-Administratoren ändern die Einstellungen der Datensicherheit. Sicherheits-Mitglieder bearbeiten Probleme und scannen Datenspeicher, und Sicherheits-Betrachter lesen, was sie gefunden hat. Andere Rollen sehen nichts davon, sofern ihr Team nicht die entsprechenden Berechtigungen erhält: Welche Buckets Kartennummern enthalten, ist genau das, was ein Angreifer wissen will. Siehe [Rollen](/docs/permissions/reference#rollen).
- **Ein Cloud-Konto zum Lesen oder ein Datenspeicher, den Sie betreiben.** Datensicherheit liest ein Cloud-Konto über eine [Cloud-Verbindung](/docs/telemetry/cloud-accounts) und eine Datenbank oder einen Such-Cluster, die Sie betreiben, über eine schreibgeschützte Verbindungszeichenfolge. Telemetrie braucht nichts: Sie wird jede Stunde gescannt.

## Schnellstart

:::steps
### Ein Cloud-Konto verbinden

Öffnen Sie **Cloud → Verbinden** und wählen Sie Ihre Cloud. Ist das Konto bereits verbunden, wählen Sie stattdessen **Bearbeiten** an seiner Verbindung. [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts) führt durch jede Cloud.

### Die Stufe der Datensicherheit wählen

Setzen Sie unter **Weitere Felder** die Option **Datensicherheit** auf **Nur Konfiguration**, um zu prüfen, wie jeder Datenspeicher eingerichtet ist, oder auf **Konfiguration und Inhaltsstichproben**, um auch die sensiblen Daten darin zu finden. Der Befehl, den das Formular zeigt, ändert sich mit Ihrer Wahl: Führen Sie ihn in der Shell Ihrer Cloud aus, wie das Formular es sagt. [Datensicherheit einrichten](/docs/data-security/setup) listet genau auf, was jede Stufe gewährt, und [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts#datensicherheit) zeigt den Befehl jeder Stufe.

### Die Probleme durchsehen

Öffnen Sie **Datensicherheit**. Datenspeicher erscheinen unter **Datenspeicher**, sobald die Erkennung sie findet, alle 15 Minuten, und die Konfiguration einer Verbindung wird innerhalb einer Stunde gelesen. Probleme öffnen sich unter **Probleme**, sobald ein Lesen oder ein Scan abgeschlossen ist, jedes mit seinem Risikowert, und die **Übersicht** zeigt die fünf riskantesten. Jedes Problem sagt, was nicht stimmt, warum es wichtig ist und wie es sich beheben lässt, mit den Befehlen für Ihre Cloud.
:::

## Was als Datenspeicher zählt

| Wo | Datenspeicher | Inhaltsstichproben |
| --- | --- | --- |
| AWS | AWS S3 Bucket, AWS RDS Instance, AWS Aurora Cluster, AWS RDS Snapshot, AWS DynamoDB Table, AWS Redshift Cluster, AWS DocumentDB Cluster, AWS OpenSearch Domain, AWS ElastiCache Cluster, AWS EFS File System, Amazon Athena | AWS S3 Bucket |
| Azure | Azure Storage Account, Azure SQL Database, Azure Cosmos DB Account, Azure PostgreSQL Server, Azure MySQL Server | Azure Storage Account |
| Google Cloud | Google Cloud Storage Bucket, Google Cloud SQL Instance, Google BigQuery Dataset, Google Firestore Database, Google Spanner Instance, Google Bigtable Instance | Google Cloud Storage Bucket, Google BigQuery Dataset |
| Datenspeicher, die Sie betreiben | PostgreSQL, MySQL, MongoDB, SQL Server, Oracle, Redis, Elasticsearch, OpenSearch, Snowflake, ClickHouse, Databricks, Microsoft Dataverse | PostgreSQL, MySQL, SQL Server, Elasticsearch, OpenSearch |
| OneUptime | Protokolle, Traces, Ausnahmen, Sitzungswiedergaben, KI-Unterhaltungen, Metriken, Sicherheitsereignisse, Netzwerk-Flows, Sicherheits-Adresstresor, Sicherheits-Benutzertresor | Protokolle, Traces, Ausnahmen, Sitzungswiedergaben, KI-Unterhaltungen, Metriken |

Jeder Datenspeicher erhält die Prüfungen, die für seine Art gelten, nach dem, was OneUptime von ihm lesen kann. Ein Datenspeicher in einem Cloud-Konto wird aus den eigenen Einstellungen seiner Cloud gelesen und daher geprüft, ob sich von seinem Inhalt Stichproben nehmen lassen oder nicht: Ein öffentlicher Bucket oder eine unverschlüsselte Datenbank ist ein Problem, egal was darin liegt. Ein Datenspeicher, den Sie betreiben, hat keine solchen Einstellungen, die OneUptime lesen könnte: Ein Elasticsearch- oder OpenSearch-Cluster wird bei jedem Inhaltsscan an seiner eigenen Adresse gefragt, ob er ohne Anmeldedaten antwortet, und wie die anderen Arten erreichbar sind, wird nicht geprüft (siehe [Was OneUptime bei einem Datenspeicher prüft, den Sie betreiben](/docs/data-security/setup#was-oneuptime-bei-einem-datenspeicher-prüft-den-sie-betreiben)). Die **Einstellungen** jedes Datenspeichers sagen unter **Was OneUptime prüft**, was an ihm geprüft wird und was nicht. Sicherheitsereignisse, Netzwerk-Flows und Sicherheits-Adresstresor sind OneUptimes eigene, für Ihre Sicherheit geführt: deklariert, nie gescannt und nie geprüft (siehe [Datenspeicher, die OneUptime für Ihre Sicherheit führt](/docs/data-security/compliance#datenspeicher-die-oneuptime-für-ihre-sicherheit-führt)).

Ein Datenspeicher wird mit seinem Verlauf archiviert, sobald seine Quelle ihn nicht mehr aufführt, und seine offenen Probleme werden behoben: **Archivierte Datenspeicher**, am Ende des Menüs der Datensicherheit, bewahrt ihn auf. Er kehrt von selbst zurück, wenn seine Quelle ihn wieder aufführt, und ein Problem, dessen Prüfung noch fehlschlägt, öffnet sich erneut.

Die **Zeitachse** eines Datenspeichers sagt, was mit ihm geschah und wer es getan hat: wann er gefunden oder hinzugefügt wurde, jede Änderung seiner Einstellungen und Eigentümer, wann er archiviert wurde oder zurückkam, und jede Änderung über seine Cloud-Verbindung, aus einem Problem oder einem Playbook.

## Wie oft sie läuft

| Was | Wann |
| --- | --- |
| Neue Datenspeicher finden | Alle 15 Minuten |
| Die Konfiguration einer Cloud-Verbindung lesen | Einmal am Tag, und innerhalb einer Stunde, nachdem CloudTrail eine Änderung an Zugriff, Verschlüsselung, Backups oder Freigabe eines Datenspeichers in einem ihrer AWS-Konten aufgezeichnet hat, aber frühestens 3 Stunden nach dem letzten Lesen dieses Kontos. In einer AWS-Organisation werden dabei nur die Konten mit einer solchen Änderung gelesen |
| Stichproben vom Inhalt eines Datenspeichers nehmen | Alle 24 Stunden, oder so oft, wie **Scan-Intervall (Stunden)** angibt |
| Stichproben von der Telemetrie jedes Dienstes nehmen | Jede Stunde, aus der jeweils letzten Stunde |
| Einen Such-Cluster, den Sie betreiben, fragen, ob er ohne Anmeldedaten antwortet | Bei jedem seiner Inhaltsscans |
| Jeden Datenspeicher erneut prüfen | Nach jedem Lesen und jedem Scan, nachdem Sie etwas ändern, wovon eine Prüfung abhängt, und einmal am Tag |

**Jetzt scannen** an einem Datenspeicher nimmt sofort Stichproben seines Inhalts und fragt einen Such-Cluster, den Sie betreiben, erneut, ob er ohne Anmeldedaten antwortet. **Jetzt prüfen** liest die Konfiguration eines Datenspeichers in einem Cloud-Konto erneut und führt die Prüfungen des Datenspeichers erneut aus.

## Nächste Schritte

:::cards
- [Datensicherheit einrichten](/docs/data-security/setup): Die drei Stufen, die Berechtigungen, die jede gewährt, und das Scannen Ihrer eigenen Datenbanken.
- [Sensible Datentypen](/docs/data-security/data-types): Wie ein Wert gefunden wird, und jeder Datentyp, den Datensicherheit kennt.
- [Prüfungen und Probleme der Datensicherheit](/docs/data-security/checks-and-issues): Jede Prüfung, der Risikowert und was mit einem Problem geschieht.
- [Integrationen der Datensicherheit](/docs/data-security/integrations): Sicherheitsfälle, Warnungen, Eigentümer, Workflows und OneUptime AI.
:::
