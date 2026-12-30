# Prüfungen und Probleme der Datensicherheit

Datensicherheit führt an jedem Datenspeicher 35 Prüfungen aus, in neun Gruppen. Eine Prüfung liest, was über einen Datenspeicher bekannt ist - wie er konfiguriert ist, was darin gefunden wurde, wer ihn erreichen kann, wo er liegt - und besteht, schlägt fehl oder kann es nicht feststellen. Eine fehlschlagende Prüfung eröffnet ein Problem an diesem Datenspeicher, und das Problem schließt sich von selbst, sobald die Prüfung besteht. Diese Seite listet jede Prüfung auf, wie Schweregrad und Risikowert eines Problems ermittelt werden und was mit einem Problem im Lauf seines Lebens geschieht. Sicherheitsereignisse, Netzwerk-Flows und Sicherheits-Adresstresor sind OneUptimes eigene, für Ihre Sicherheit geführt: deklariert, nie gescannt und nie geprüft (siehe [Datenspeicher, die OneUptime für Ihre Sicherheit führt](/docs/data-security/compliance#datenspeicher-die-oneuptime-für-ihre-sicherheit-führt)).

:::cards
- [Wie eine Prüfung entscheidet](#wie-eine-prüfung-entscheidet): Bestanden, fehlgeschlagen oder nicht feststellbar, und wie schlimm ein Fehlschlag ist.
- [Jede Prüfung](#jede-prüfung): Alle 35, mit dem, was jede prüft, und wie Sie den Mangel beheben.
- [Risikowert](#risikowert): Wie Probleme innerhalb eines Schweregrads geordnet werden.
- [Was mit einem Problem geschieht](#was-mit-einem-problem-geschieht): Offen, behoben, akzeptiert, kein Problem, wie jedes behoben wurde, und Korrekturen, die bis in die Produktion verfolgt werden.
- [Die Analyse von OneUptime AI](#die-analyse-von-oneuptime-ai): Ob ein Problem echt ist, was es gefährdet, was die Korrektur beeinträchtigen würde und der kürzeste Weg zur Behebung.
- [Hier beheben](#hier-beheben): Eine Exponierung schließen oder einen fehlenden Schutz einschalten, mit einem Klick.
- [Probleme mit einer Ursache](#probleme-mit-einer-ursache): Die Probleme, die ein Fehler verursacht hat, gruppiert, und ihre Ursache einmal behoben.
:::

## Wie eine Prüfung entscheidet

Jede Prüfung liest Fakten über einen Datenspeicher und antwortet auf eine von vier Arten:

| Antwort | Was sie bedeutet | Was mit dem Problem geschieht |
| --- | --- | --- |
| Bestanden | Die Prüfung findet nichts, was nicht stimmt. | Ein offenes oder akzeptiertes Problem wird behoben. |
| Fehlgeschlagen | Die Prüfung findet den Mangel und sagt in einem Satz, was sie gesehen hat: den Beleg des Problems. | Ein Problem öffnet sich, oder das offene wird aktualisiert. |
| Nicht feststellbar | Ein Fakt konnte nicht gelesen werden: eine Berechtigung, die die Rolle nicht hat, ein Aufruf, der fehlgeschlagen ist. | Nichts ändert sich: Ein offenes Problem bleibt offen, denn niemand darf schließen, ein Mangel sei behoben, wenn OneUptime nicht nachsehen konnte. |
| Nicht zutreffend | Die Art des Datenspeichers hat keine solche Einstellung. | Ein offenes Problem wird behoben. |

Ein Fakt, der sich von dort, wo er gelesen wurde, nicht feststellen lässt, wird ebenfalls nie geraten: ob das Internet einen Datenspeicher erreicht, der von innerhalb Ihres Netzwerks gefragt wurde, oder ob der anonyme Benutzer eines Clusters schreiben darf, was nur ein Schreibzugriff zeigen würde. Seine Prüfung kann es nicht feststellen, und diese Zeile der **Konfiguration** des Datenspeichers zeigt **Nicht prüfbar**.

### Der Schweregrad folgt den Daten

Derselbe Mangel wiegt bei sensibleren Daten schwerer. Jede Prüfung gibt für jede Sensibilitätsstufe einen Schweregrad an, und ein Problem übernimmt den für seinen Datenspeicher: Ein öffentlicher Bucket mit Kartennummern ist Kritisch, ein öffentlicher Bucket mit Website-Bildern nur Niedrig. Ein Strich bedeutet überhaupt kein Problem. Die Sensibilität eines Datenspeichers stammt aus seinen Funden (siehe [Sensible Datentypen](/docs/data-security/data-types#sensibilität)), sodass Inhaltsstichproben die Schweregrade richtig machen.

Einige Prüfungen setzen den Schweregrad stattdessen anhand dessen, was sie gesehen haben. **Darin sind Geheimnisse gespeichert** ist an jedem Datenspeicher Hoch, und Kritisch an einem Datenspeicher, der öffentlich oder mit anderen Konten geteilt ist.

## Jede Prüfung

Der Schweregrad wird für eingeschränkte, vertrauliche, interne und öffentliche Daten angegeben, in dieser Reihenfolge. Die Seite jedes Problems zeigt die vollständige Behebung für seinen eigenen Datenspeicher - die Schritte in der Konsole, den CLI-Befehl und, wo es passt, das Terraform -, mit Name und Region des Datenspeichers ausgefüllt.

### Exponierung

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Jeder im Internet kann ihn lesen (`public-read`) | Objektspeicher, Warehouse, Suche | Richtlinie, ACL oder IAM-Bindungen des Datenspeichers erlauben jedem, seine Daten ohne Anmeldung zu lesen. | Kritisch / Kritisch / Hoch / Niedrig | Entfernen Sie jede Berechtigung für anonyme oder alle authentifizierten Prinzipale. Dateien, die öffentlich sein müssen, gehören in einen als **Absichtlich öffentlich** markierten Datenspeicher, der sonst nichts enthält. |
| Jeder im Internet kann ihn ändern (`public-write`) | Objektspeicher, Warehouse, Suche | Richtlinie, ACL oder IAM-Bindungen des Datenspeichers erlauben jedem, seine Daten zu schreiben oder zu löschen. | Kritisch / Kritisch / Kritisch / Hoch | Entfernen Sie jede Schreib- oder Löschberechtigung für anonyme oder alle authentifizierten Prinzipale. |
| Öffentlicher Zugriff ist nicht gesperrt (`public-access-not-blocked`) | AWS S3 Bucket | S3 Block Public Access ist für den Bucket oder sein Konto nicht vollständig eingeschaltet, sodass eine einzige Richtlinienänderung ihn öffentlich machen kann. | Hoch / Mittel / Niedrig / — | Schalten Sie alle vier Einstellungen von Block Public Access für den Bucket ein. |
| Die Datenbank nimmt Verbindungen aus dem Internet an (`internet-reachable`) | Datenbank, Warehouse, Suche, Cache | Die Datenbank hat einen öffentlichen Endpunkt, oder der öffentliche Netzwerkzugriff ist eingeschaltet. | Hoch / Hoch / Mittel / Niedrig | Schalten Sie den öffentlichen Endpunkt aus, und erreichen Sie die Datenbank über ein privates Netzwerk oder einen Bastion-Host. |
| Seine Firewall lässt jede Adresse herein (`open-to-all-addresses`) | Datenbank, Warehouse, Suche, Cache | Eine Firewallregel oder ein autorisiertes Netzwerk erlaubt 0.0.0.0/0 oder den ganzen Adressbereich. | Kritisch / Kritisch / Hoch / Mittel | Ersetzen Sie die Regel, die alles erlaubt, durch die Adressen oder Netzwerke, die Zugriff brauchen. |
| Ein Snapshot davon kann von jedem wiederhergestellt werden (`snapshot-public`) | Datenbank, Snapshot | Ein Datenbank-Snapshot ist öffentlich geteilt, sodass jedes Cloud-Konto eine vollständige Kopie wiederherstellen kann. | Kritisch / Kritisch / Kritisch / Hoch | Machen Sie den Snapshot privat. |
| Ein Snapshot davon ist mit anderen Konten geteilt (`snapshot-shared-externally`) | Datenbank, Snapshot | Ein Datenbank-Snapshot ist mit Konten außerhalb Ihrer verbundenen Konten geteilt. | Hoch / Hoch / Mittel / Niedrig | Beenden Sie die Freigabe des Snapshots für die Konten, die ihn nicht haben sollen. |
| Konten außerhalb Ihrer Organisation können ihn erreichen (`shared-with-external-accounts`) | Jeder Datenspeicher außer Telemetrie | Die Richtlinie des Datenspeichers gewährt Zugriff für Konten, Mandanten oder Projekte, die nicht mit OneUptime verbunden sind. | Hoch / Hoch / Mittel / Niedrig | Prüfen Sie jeden externen Prinzipal, und entfernen Sie die, die keinen Zugriff brauchen. |
| Jeder, der ihn erreicht, kann ihn ohne Anmeldedaten lesen (`readable-without-credentials`) | Suche | Er hat OneUptime ohne Anmeldedaten geantwortet: Wer seine Adresse erreichen kann, kann seine Daten lesen und sie auch ändern, wenn er gar keine Zugriffskontrolle hat. | Kritisch / Hoch / Mittel / Niedrig | Schalten Sie die Sicherheit des Clusters ein, nehmen Sie seinem anonymen Benutzer jede Rolle, und geben Sie jeder Anwendung einen eigenen Benutzer mit reinem Lesezugriff. Ein Cluster, der Schreibzugriffe ohne Anmeldedaten annimmt, ist bei eingeschränkten und vertraulichen Daten Kritisch und bei allen anderen Hoch. |

### Verschlüsselung

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Seine Daten sind im Ruhezustand nicht verschlüsselt (`not-encrypted-at-rest`) | Jeder Datenspeicher außer Telemetrie | Die Speicherverschlüsselung ist ausgeschaltet. | Hoch / Mittel / Niedrig / — | Schalten Sie die Verschlüsselung im Ruhezustand ein. Eine RDS-Instanz lässt sich nicht nachträglich verschlüsseln: Stellen Sie eine verschlüsselte Kopie ihres Snapshots wieder her. |
| Eingeschränkte Daten stehen nicht unter Ihrem eigenen Schlüssel (`no-customer-managed-key`) | Jeder Datenspeicher außer Telemetrie | Der Datenspeicher enthält eingeschränkte Daten, ist aber mit dem Standardschlüssel des Anbieters verschlüsselt, nicht mit einem kundenverwalteten Schlüssel. | Mittel / — / — / — | Verschlüsseln Sie den Datenspeicher mit einem Schlüssel, den Sie in Ihrem Schlüsseldienst verwalten. |
| Unverschlüsselte Verbindungen sind erlaubt (`encryption-in-transit-not-enforced`) | Jeder Datenspeicher außer Telemetrie | Der Datenspeicher akzeptiert Verbindungen, die kein TLS verwenden. | Hoch / Mittel / Niedrig / — | Verlangen Sie TLS für jede Verbindung. Lehnen Sie bei S3 jede Anfrage ab, bei der `aws:SecureTransport` false ist. |
| Er akzeptiert TLS älter als 1.2 (`weak-tls`) | Jeder Datenspeicher außer Telemetrie | Die minimale TLS-Version ist 1.0 oder 1.1. | Mittel / Mittel / Niedrig / — | Setzen Sie die minimale TLS-Version auf 1.2 oder höher. |

### Wiederherstellung

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Er hat keine Backups oder bewahrt sie weniger als 7 Tage auf (`no-backups`) | Datenbank, Warehouse | Automatische Backups sind aus oder werden weniger als 7 Tage aufbewahrt. | Hoch / Mittel / Niedrig / — | Schalten Sie automatische Backups ein, und bewahren Sie sie mindestens 7 Tage auf. |
| Point-in-Time-Wiederherstellung ist aus (`no-point-in-time-recovery`) | AWS DynamoDB Table, Azure Cosmos DB Account | Die Tabelle oder Datenbank lässt sich nicht auf einen Moment vor einem Fehler wiederherstellen. | Mittel / Niedrig / — / — | Schalten Sie die Point-in-Time-Wiederherstellung ein. |
| Er kann in einem Schritt gelöscht werden (`deletion-protection-off`) | Datenbank, Warehouse | Der Löschschutz ist aus. | Mittel / Niedrig / — / — | Schalten Sie den Löschschutz ein. |
| Gelöschte oder überschriebene Dateien lassen sich nicht wiederherstellen (`deleted-data-not-recoverable`) | Objektspeicher | Versionierung und vorläufiges Löschen sind beide aus. | Mittel / Niedrig / — / — | Schalten Sie Versionierung oder vorläufiges Löschen ein. |

### Sichtbarkeit

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Niemand wüsste, wer ihn gelesen hat (`access-not-logged`) | Jeder Datenspeicher außer Telemetrie | Lesezugriffe auf den Datenspeicher werden nicht protokolliert: keine Zugriffsprotokolle, keine Audit-Logs für Datenzugriffe. | Hoch / Mittel / Niedrig / — | Schalten Sie Zugriffs- oder Audit-Protokollierung für Lesezugriffe ein: S3-Serverzugriffsprotokolle oder CloudTrail-Datenereignisse, Azure-Diagnoseprotokolle für StorageRead, Data-Access-Audit-Logs von Cloud Storage. |

### Zugriff

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Jeder mit dem Kontoschlüssel kann alles lesen (`shared-key-access`) | Azure Storage Account | Das Speicherkonto erlaubt den Zugriff per gemeinsam genutztem Schlüssel, der Microsoft Entra ID umgeht und keinen Audit-Trail pro Person hinterlässt. | Mittel / Niedrig / — / — | Stellen Sie Anwendungen auf Microsoft Entra ID um, und schalten Sie dann den Zugriff per Speicherkontoschlüssel aus. |
| Objekte können eigene Zugriffsregeln tragen (`object-acls-enabled`) | AWS S3 Bucket, Google Cloud Storage Bucket | Objekt-ACLs sind eingeschaltet, sodass ein einzelnes Objekt öffentlich gemacht werden kann, während der Bucket privat aussieht. | Niedrig / Niedrig / — / — | Setzen Sie bei S3 Object Ownership auf Bucket owner enforced. Schalten Sie bei Cloud Storage den einheitlichen Zugriff auf Bucket-Ebene ein. |
| Mehr als 25 Identitäten können eingeschränkte Daten lesen (`many-readers`) | Jeder Datenspeicher außer Telemetrie | Mehr Identitäten, als die meisten Teams überprüfen können, haben Lesezugriff auf den Datenspeicher. | Mittel / — / — / — | Öffnen Sie die Seite **Wer ihn erreichen kann** des Datenspeichers, und entfernen Sie den Zugriff, der ungenutzt oder breiter als nötig ist. |
| Identitäten, die seit 90 Tagen nicht verwendet wurden, können ihn noch erreichen (`unused-access`) | Jeder Datenspeicher außer Telemetrie | Rollen und Benutzer, die seit 90 Tagen nicht verwendet wurden, haben noch Zugriff auf die sensiblen Daten des Datenspeichers. | Mittel / Niedrig / — / — | Öffnen Sie die Seite **Wer ihn erreichen kann** des Datenspeichers, wo sie als **Seit 90 Tagen nicht verwendet** markiert sind, und entfernen Sie den Zugriff, den jede nicht mehr braucht. |

### Datenhygiene

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Darin sind Geheimnisse gespeichert (`secrets-stored`) | Jeder Datenspeicher außer Telemetrie | In den Daten des Datenspeichers wurden Passwörter, API-Schlüssel, Tokens oder private Schlüssel gefunden. | Hoch / Hoch / Hoch / Hoch | Rotieren Sie jedes gefundene Geheimnis, als wäre es abgeflossen. Verschieben Sie Geheimnisse in einen Secret Manager, und löschen Sie sie aus dem Datenspeicher. |
| Kartenprüfnummern werden gespeichert (`card-security-codes-stored`) | Jeder Datenspeicher außer Telemetrie | CVV- oder CVC-Codes wurden gefunden. PCI DSS verbietet, sie nach der Autorisierung einer Zahlung aufzubewahren, verschlüsselt oder nicht. | Kritisch / Kritisch / Kritisch / Kritisch | Stoppen Sie den Code, der sie schreibt, löschen Sie die gespeicherten Codes, und prüfen Sie, dass keine in Backups verbleiben. |
| Kartennummern werden lesbar gespeichert (`card-numbers-readable`) | Jeder Datenspeicher außer Telemetrie | Vollständige Kartennummern wurden in lesbarer Form gefunden. PCI DSS verlangt, dass sie überall, wo sie gespeichert sind, unlesbar sind. | Hoch / Hoch / Hoch / Hoch | Tokenisieren Sie Kartennummern bei Ihrem Zahlungsanbieter oder verschlüsseln Sie sie auf Feldebene, und löschen Sie die lesbaren Kopien. |
| Passwörter werden im Klartext gespeichert (`plaintext-passwords`) | Jeder Datenspeicher außer Telemetrie | Ein Passwortfeld enthält Werte, die keine Passwort-Hashes sind (bcrypt, argon2, scrypt oder PBKDF2). | Kritisch / Kritisch / Kritisch / Kritisch | Hashen Sie Passwörter mit bcrypt, scrypt oder argon2, migrieren Sie die gespeicherten, und lassen Sie jedes Konto sein Passwort zurücksetzen. |
| Produktionsdaten wurden in einen Nicht-Produktions-Datenspeicher kopiert (`production-data-in-non-production`) | Jeder Datenspeicher außer Telemetrie | Werte, die in einem Produktions-Datenspeicher gefunden wurden, wurden auch hier gefunden, in einem Entwicklungs-, Test- oder Staging-Datenspeicher. | Hoch / Mittel / — / — | Ersetzen Sie die Kopie durch maskierte oder synthetische Daten, und löschen Sie die echten Daten aus dem Nicht-Produktions-Datenspeicher. |
| Sensible Daten, die seit 90 Tagen niemand genutzt hat (`stale-sensitive-data`) | Jeder Datenspeicher außer Telemetrie | Der Datenspeicher enthält sensible Daten, und seit 90 Tagen wurde kein Dienst gesehen, der ihn nutzt. | Mittel / Niedrig / — / — | Bestätigen Sie, dass die Daten nicht mehr gebraucht werden, und archivieren Sie sie dann mit einem Aufbewahrungsdatum, oder löschen Sie sie. |
| Eine neue Spalte enthält personenbezogene Daten (`new-personal-data-column`) | Jeder Datenspeicher außer Telemetrie | Eine in den letzten 14 Tagen hinzugefügte Spalte hat einen Namen, der besagt, dass sie personenbezogene Daten enthält. | Hoch / Hoch / Mittel / Mittel | Bestätigen Sie, dass die Spalte diese Daten enthalten soll, und halten Sie fest, warum. Falls nicht, löschen Sie sie oder hören Sie auf, in sie zu schreiben. |
| Dieser sensible Datenspeicher hat keinen Eigentümer (`no-owner`) | Jeder Datenspeicher | Der Datenspeicher enthält sensible Daten und hat keinen Eigentümer. | Mittel / Niedrig / — / — | Fügen Sie auf der Seite **Eigentümer** des Datenspeichers einen Eigentümer hinzu, oder eine Eigentümerregel, die auf seine Tags passt. |

Ob ein Datenspeicher noch genutzt wird, zeigen die Traces Ihrer Dienste: Der letzte Aufruf, den sie zeigen, ist die **Letzte Aktivität** in der **Übersicht** des Datenspeichers. `stale-sensitive-data` kann es nicht feststellen, wenn nie ein Dienst dabei gesehen wurde, wie er den Datenspeicher aufruft, und bei keinem Datenspeicher, sobald Ihre Traces eine Woche lang keinen Aufruf einer Datenbank oder eines externen Hosts gezeigt haben.

### Telemetrie

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Sensible Daten gelangen in Ihre Telemetrie (`sensitive-data-in-telemetry`) | Telemetrie | Logs, Traces, Metriken, Ausnahmen, Wiedergaben oder KI-Unterhaltungen enthalten sensible Daten, die keine Regel bei der Aufnahme maskiert. | Hoch / Mittel / Niedrig / — | Klicken Sie bei jedem Fund auf **Bereinigen**, um die Daten bei der Aufnahme zu maskieren, und beheben Sie dann den Code, der sie schreibt. |
| Geheimnisse gelangen in Ihre Telemetrie (`secrets-in-telemetry`) | Telemetrie | Passwörter, API-Schlüssel oder Tokens erscheinen in Logs, Traces, Metriken, Ausnahmen oder KI-Unterhaltungen. | Kritisch / Kritisch / Kritisch / Kritisch | Rotieren Sie zuerst das Geheimnis, klicken Sie dann auf **Bereinigen**, und beheben Sie den Code, der es schreibt. |

### Residenz

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Daten werden außerhalb der Regionen gespeichert, in denen sie liegen dürfen (`residency-violation`) | Jeder Datenspeicher außer Telemetrie | Die Region des Datenspeichers oder eine Region, in die seine Daten repliziert werden, verstößt gegen eine Residenzregel. | Hoch / Hoch / Mittel / — | Verschieben Sie die Daten in eine erlaubte Region, oder beenden Sie das Kopieren in die andere. Ist die Übertragung rechtmäßig, akzeptieren Sie das Problem und halten Sie den Grund fest. |

### KI

| Prüfung | Läuft auf | Was sie prüft | Schweregrad | So beheben Sie es |
| --- | --- | --- | --- | --- |
| Sensible Daten werden an einen KI-Anbieter gesendet (`sensitive-data-to-ai`) | KI-Unterhaltungen | In OneUptime aufgezeichnete KI-Unterhaltungen tragen sensible Daten zu einem Modellanbieter. | Kritisch / Hoch / Niedrig / — | Schwärzen Sie sensible Werte, bevor Prompts gesendet werden, oder senden Sie diese Aufrufe an ein Modell, das Sie selbst hosten. |
| Eingeschränkte Daten liegen in einem Datenspeicher, der für KI genutzt wird (`sensitive-data-in-ai-store`) | Jeder Datenspeicher außer Telemetrie | Ein Datenspeicher, der als Trainings- oder Retrieval-Daten für KI getaggt ist, enthält eingeschränkte Daten. | Hoch / Mittel / — / — | Entfernen oder maskieren Sie die eingeschränkten Daten, bevor sie zum Trainieren oder Grounding eines Modells verwendet werden. |

## Risikowert

Der Schweregrad sagt, wie schlimm ein Problem ist. Der Risikowert, von 0 bis 100, ordnet die Probleme eines Schweregrads nach dem, was denselben Mangel schlimmer macht:

```text
risk = severity + 10 × exposure + 6 × volume + 5 × activity + 4 × production, at most 100
```

| Faktor | Punkte |
| --- | --- |
| Schweregrad | 75 für Kritisch, 50 für Hoch, 25 für Mittel, 0 für Niedrig |
| Exponierung | 10 für Öffentlich, 8 für Andere Konten, 6 für Aus dem Internet erreichbar, 3 für Unbekannt, Noch nicht geprüft oder Nicht prüfbar, 0 für Privat |
| Volumen | Bis zu 6, nach den geschätzten sensiblen Datensätzen des Datenspeichers auf einer logarithmischen Skala: 1 für 10 Datensätze, 3 für 1.000, 5 für eine Million, 6 für zehn Millionen oder mehr |
| Aktivität | 5, wenn Security Operations in der letzten Woche Erkennungen am Datenspeicher gesehen hat |
| Produktion | 4 für einen Datenspeicher in Produktion |

Die Zusätze bringen höchstens 25 Punkte, sodass ein Problem nie niedriger bewertet wird als ein Problem eines niedrigeren Schweregrads. Ein öffentlicher Produktions-Bucket mit einer Million Datensätzen eingeschränkter Daten erzielt bei einem kritischen Problem 75 + 10 + 5 + 4 = 94. Jedes Problem listet die Faktoren auf, die zu seinem Wert beigetragen haben, mit ihren Punkten, und der Datenspeicher zeigt den Wert seines schlimmsten offenen Problems.

Die Umgebung eines Datenspeichers - Produktion, Staging, Development, Test oder Unbekannt - stammt aus seinen Tags (`env`, `environment`, `stage`, `tier` und Ähnlichen) oder, ohne solche, aus den Wörtern in seinem Namen, etwa `prod`, `staging`, `dev` oder `qa`. Legen Sie sie am Datenspeicher fest, wenn keins von beidem sie nennt.

## Was mit einem Problem geschieht

```mermaid title="Der Lebenslauf eines Problems"
stateDiagram-v2
    state "Offen" as Open
    state "Akzeptiert" as Accepted
    state "Behoben" as Resolved
    state "Kein Problem" as NotAnIssue
    [*] --> Open: Eine Prüfung<br/>schlägt fehl
    Open --> Resolved: Die Prüfung<br/>besteht
    Open --> Accepted: Jemand akzeptiert<br/>das Risiko
    Open --> NotAnIssue: Jemand sagt, es<br/>sei kein Problem
    Accepted --> Open: Die Akzeptanz<br/>läuft ab
    Accepted --> Resolved: Die Prüfung<br/>besteht
    Resolved --> Open: Die Prüfung<br/>schlägt erneut fehl
```

OneUptime eröffnet, aktualisiert und behebt Probleme, während die Prüfungen laufen. Was ein Mensch mit einem Problem tut, ist zu entscheiden, was als Nächstes geschieht:

| Status | Wie es dorthin kommt | Was folgt |
| --- | --- | --- |
| **Offen** | Seine Prüfung schlägt jetzt am Datenspeicher fehl. | Es zählt in der Übersicht, in der Zusammenfassung des Datenspeichers und in der Compliance, bis die Prüfung besteht. |
| **Behoben** | Seine Prüfung hat bei einem späteren Lauf bestanden, gilt nicht mehr oder wurde ausgeschaltet, oder sein Datenspeicher wurde archiviert. Jemand kann auch **Als behoben markieren** wählen: Der Datenspeicher wird dann sofort erneut geprüft. | Es sagt, wie es behoben wurde (siehe unten). Es öffnet sich wieder, wenn die Prüfung erneut fehlschlägt, und das Problem zählt, wie oft es wieder geöffnet wurde. |
| **Akzeptiert** | Jemand hat **Risiko akzeptieren** gewählt, mit einem **Grund** und einem Datum unter **Akzeptiert bis**, höchstens ein Jahr entfernt. | Es bleibt bis zu diesem Datum geschlossen und öffnet sich dann wieder, wenn die Prüfung noch fehlschlägt. Akzeptieren Sie es dann erneut, wenn der Grund noch gilt. |
| **Kein Problem** | Jemand hat **Kein Problem** gewählt und unter **Grund** gesagt, warum: Der Fund war falsch. | Es bleibt geschlossen, auch solange die Prüfung fehlschlägt, und behält den Grund. **Wieder öffnen** öffnet es erneut. |

Sicherheits-Mitglieder, Sicherheits-Administratoren, Projektadministratoren und Projektinhaber können den Status eines Problems ändern und es mit **Zuweisen** einer Person oder einem Team zuweisen. Jede Änderung wird in die **Zeitachse** des Problems geschrieben: wann es sich geöffnet hat, jede Änderung des Schweregrads, jede Statusänderung und wer sie vorgenommen hat, die angeforderten erneuten Prüfungen und was die Integrationen getan haben.

Ein Problem, das sich wieder öffnet, behält seinen Verlauf. Akzeptierte Risiken werden jeden Tag erneut betrachtet, sodass eines pünktlich abläuft, auch wenn nichts gescannt wurde.

### Wie es behoben wurde

Ein behobenes Problem zeigt oben auf seiner Seite und in der Problemliste, wie es behoben wurde, und die Liste kann unter **Lösung** danach filtern:

| Lösung | Was es bedeutet |
| --- | --- |
| **Im Code korrigiert** | Der Pull Request einer Code-Korrektur wurde ausgeliefert, und die neue Version des Dienstes schreibt die Daten nicht mehr. Das Problem nennt ihn und den Zeitpunkt: „Im Pull Request #482 behoben, in Version 2.4.1 deployt, verifiziert“. |
| **Im Infrastrukturcode korrigiert** | Ein Pull Request an den Terraform-, CloudFormation- oder Bicep-Code, der den Datenspeicher deklariert, wurde zusammengeführt, und der Datenspeicher hat seine Prüfung bestanden, sobald die Änderung angewendet war. |
| **Von hier aus korrigiert** | Eine Reaktionsaktion ([Hier beheben](#hier-beheben)) hat den Datenspeicher geändert, und seine Prüfung hat danach bestanden. |
| **Bei der Aufnahme eingedämmt** | Jeder Fund eines Telemetrie-Problems wird von einer Bereinigungsregel verborgen, bevor er gespeichert wird. Das ist keine Korrektur: Der Code schreibt die Daten weiterhin, nach stdout und an jeden anderen Ort, an den der Dienst seine Telemetrie sendet. Das Problem sagt das in Gelb, mit dem, was die Regel in der letzten Woche geändert hat, und bietet **Code korrigieren** an. |
| **Prüfung bestanden** | Seine Prüfung besteht, ohne dass OneUptime etwas geändert hat. |
| **Von einer Person behoben** | Jemand hat **Als behoben markieren** gewählt. Der Datenspeicher wird sofort erneut geprüft, und das Problem öffnet sich wieder, wenn seine Prüfung noch fehlschlägt. |
| **Nicht mehr geprüft** | Seine Prüfung wurde ausgeschaltet oder gilt für den Datenspeicher nicht mehr. |
| **Datenspeicher archiviert** | Sein Datenspeicher ist aus seiner Quelle verschwunden. |

Die Übersicht zählt die Probleme, die dort behoben wurden, wo sie entstehen, getrennt von den Lecks, die nur bei der Aufnahme eingedämmt sind, und **In Ihrer Telemetrie** zeigt einen eingedämmten Fund weiter an, als **Bereinigt** markiert, bis der Code aufhört, ihn zu schreiben.

### Korrekturen bis in die Produktion verfolgt

Ein Pull Request, den OneUptime AI für ein Problem geöffnet hat (**Mit KI beheben** oder ein Pull Request für eine [Gruppe von Problemen](#probleme-mit-einer-ursache)), hat beim Zusammenführen noch nichts behoben. OneUptime verfolgt ihn, bis die Produktion es beweist:

- **Ein Leck im Code.** OneUptime wartet auf einen aufgezeichneten Deploy des Dienstes, der den Merge enthält, und beobachtet dann dessen neue Version. Wo eine Bereinigungsregel die Daten verbirgt, darf die Regel in dieser Version keinen Wert ändern; wo keine Regel das tut, darf kein Eintrag dieser Version die Daten an den Stellen enthalten, an denen sie gefunden wurden. Die neue Version muss außerdem einen Tag laufen und mindestens so viele Logs oder Spans senden wie die alte in der Stunde, in der das Leck zuletzt gesehen wurde. Dann ist das Problem **Im Code korrigiert**. Ein geänderter Wert oder ein Eintrag, der die Daten noch enthält, bedeutet, dass die Korrektur das Leck nicht gestoppt hat, und über eine Version, die in einer Woche zu wenig sendet, lässt sich nichts sagen. Deploys werden über ihren Commit zugeordnet: Zeichnen Sie sie mit `oneuptime deploy` auf, oder senden Sie `vcs.ref.head.revision` (siehe [Deploys und Änderungen](/docs/telemetry/change-events)).
- **Ein Leck in Metriken oder Sitzungswiedergaben.** Es wird ebenso nachgewiesen, anhand der Version, die jeden Datensatz geschrieben hat: Die Datenpunkte einer Metrik nennen sie unter ihren Attributen, die Browser-Protokolle und -Spans einer RUM-Anwendung über das Release, für das ihre Source Maps hochgeladen wurden, und ihre Sitzungen über die App-Version, die der Sitzungsrecorder sendet. Daten einer Metrik, die eine Pipeline-Regel entfernt oder deren Datenpunkte sie verwirft, hinterlassen nichts zu lesen, sodass dieses Leck nicht beurteilt werden kann; eine Regel **Attribut schwärzen** hinterlässt ihren Ersatzwert zum Lesen.
- **Die Konfiguration eines Datenspeichers.** Wenn der Pull Request zusammengeführt wird, werden seine Datenspeicher sofort neu gelesen. Jedes Problem, dessen Prüfung danach besteht, ist **Im Infrastrukturcode korrigiert**. Besteht ein Datenspeicher seine Prüfung noch immer nicht, wenn er einen Tag nach dem Merge erneut gelesen wird, wurde die Korrektur **gemergt, nicht angewendet**: Die Eigentümer des Datenspeichers und die Person, die den Pull Request angefordert hat, erhalten einmalig eine E-Mail, und die Zeitachsen des Problems und des Datenspeichers vermerken es. Meist fehlt nur noch ein Apply.
- **Die Bereinigungsregel bleibt.** Nach einer verifizierten Code-Korrektur bleibt die Bereinigungsregel, die das Leck eingedämmt hat, bestehen, sodass eine Regression verborgen wird, sobald sie auftritt. Das Problem sagt, dass die Regel seit der Korrektur nichts geändert hat, und bietet **Regel entfernen** an.
- **Eine Regression.** Eine verifizierte Korrektur wird weiter beobachtet: Ändert eine beibehaltene Regel wieder Werte oder findet der Scan die Daten wieder, öffnet sich das Problem erneut und nennt die Version, die sie zurückgebracht hat. Es bleibt offen, bis es erneut behoben ist, auch solange eine Regel die Daten verbirgt.

Jeder Schritt steht in der **Zeitachse** des Problems und in der des Datenspeichers, und KI-Ergebnisse zählt die verifizierten Korrekturen nach Art (siehe [Wie gut OneUptime AI abschneidet](/docs/ai/ai-sre#wie-gut-oneuptime-ai-abschneidet)).

### Ihren eigenen Pull Request verknüpfen

Eine Korrektur, die Sie selbst geschrieben haben, wird ebenso verfolgt. Auf der Seite des Problems nimmt **Pull Request verknüpfen** die Adresse eines Pull Requests in einem unter **Code** verbundenen Repository entgegen – auf GitHub, GitLab, Forgejo oder Gitea –, und das Problem listet ihn unter **Verknüpfte Pull Requests** mit der Angabe, ob er gemergt wurde. OneUptime verfolgt ihn bis zu seinem Merge, dem Deployment, das ihn ausliefert, und dem Nachweis aus der Produktion, wie oben, und das Problem wird unter seiner Nennung gelöst. Jeder Schritt steht in der **Zeitachse** des Problems. Ein ohne Merge geschlossener Pull Request wird nicht weiter verfolgt, und wird er vom Problem entfernt, endet die Verfolgung. Jeder, der das Problem geöffnet hat, sieht einen verknüpften oder entfernten Pull Request, seinen Merge, sein Deployment und den Nachweis aus der Produktion, sobald sie geschehen, ohne neu zu laden, sofern er die verknüpften Pull Requests des Problems lesen darf.

Wer das Problem ändern darf, darf einen verknüpfen, in einem Repository, das er unter **Code** lesen darf. Ein Problem nimmt bis zu 10 auf. Eine Adresse, die zu keinem Pull Request gehört, ein Repository, das nicht verbunden ist oder das die Person nicht lesen darf, ein ohne Merge geschlossener oder bereits verknüpfter Pull Request und ein Problem, dessen Risiko akzeptiert wurde oder das kein Problem ist, werden abgelehnt, jeweils mit dem Grund.

## Die Analyse von OneUptime AI

Solange **An neuen Problemen arbeiten** unter **Datensicherheit → KI** eingeschaltet ist, analysiert OneUptime AI jedes neue oder wieder geöffnete Problem mit dem Schweregrad Kritisch oder Hoch von selbst, bevor es jemand öffnet; Ihre KI-Regeln für Datensicherheit können andere Probleme wählen. Jedes Problem lässt sich auf seiner Seite mit **Problem analysieren** analysieren. Die Analyse eröffnet die **Übersicht** des Problems unter **OneUptime AI-Analyse** und antwortet aus dem, was Datensicherheit weiß:

- ob es echt ist: **Echt**, **Wahrscheinlich absichtlich**, **Wahrscheinlich ein falscher Fund** oder **Nicht feststellbar**, und warum;
- was es gefährdet: die Daten und etwa wie viele Datensätze, wer sie erreichen kann, Kopien davon in anderen Datenspeichern und die Sicherheitsfälle dazu;
- was die Korrektur beeinträchtigen würde: die Dienste, die den Datenspeicher nutzen, die Identitäten, die ihren Zugriff in den letzten 90 Tagen genutzt haben, und die Freigaben, die die Korrektur entfernt und die noch etwas nutzt;
- der kürzeste Weg zur Behebung: was es jetzt eindämmt, der Code, der den Datenspeicher deklariert, und wer es tun sollte.

Jede Zeile nennt die Fakten, auf denen sie beruht; eine Schaltfläche darunter wie **Die 3 Fakten anzeigen, auf denen sie beruht** listet sie auf. Eine Zeile, die auf keinem Fakt beruht, entfällt, eine Einschätzung, deren Grund auf keinem beruht, lautet **Nicht feststellbar**, und ein Datenspeicher mit eingeschränkten Daten ist auf das Wort von OneUptime AI hin nie **Wahrscheinlich absichtlich**. Eine Zeile, die auf etwas beruht, das Sie nicht lesen dürfen, etwa wer den Datenspeicher erreichen kann, wird Ihnen ausgeblendet und sagt das.

OneUptime AI ändert das Problem nie: Status und Schweregrad bleiben bei seiner Prüfung und bei Ihnen. Bei **Wahrscheinlich absichtlich** bietet es **Risiko akzeptieren** mit vorformuliertem Grund an und für einen öffentlichen Datenspeicher **Absichtlich öffentlich**; bei **Wahrscheinlich ein falscher Fund** **Kein Problem** mit vorformuliertem Grund. Nichts ändert sich, bis Sie sich entscheiden.

Die Analyse wird am Problem gespeichert, mit einem Eintrag in seiner **Zeitachse** bei jeder neuen Analyse, in der Sprache, die die meisten Mitglieder Ihres Projekts gewählt haben (**Erneut analysieren** schreibt sie in Ihrer). Sie wird nur neu geschrieben, wenn sich etwas geändert hat, worauf sie beruht; das Öffnen des Problems fragt OneUptime AI also nichts, **Erneut analysieren** fragt trotzdem. **Probleme** filtert und zeigt Probleme nach **Einschätzung von OneUptime AI**. Was sie sendet und nie sendet, steht unter [OneUptime AI in Datensicherheit](/docs/data-security/ai). Mit ausgeschalteter KI gibt es keine Analyse.

## Hier beheben

Ein offenes Problem, das eine einzige Änderung an den Einstellungen eines Datenspeichers behebt - ein öffentlicher Bucket, ein geteilter Snapshot, ein Bucket, dessen gelöschte Dateien sich nicht wiederherstellen lassen -, lässt sich von seiner Seite aus beheben. Über den Schritten für die Konsole bietet **Hier beheben** die Änderung an, die es behebt:

| Das Problem | Sein Datenspeicher | Die Schaltfläche | Was sie ändert |
| --- | --- | --- | --- |
| `public-read`, `public-write` oder `public-access-not-blocked` | Ein S3-Bucket, ein Azure-Speicherkonto oder ein Cloud-Storage-Bucket | **Öffentlichen Zugriff sperren** | Schaltet die vier Einstellungen von Block Public Access des Buckets ein, schaltet den anonymen Blobzugriff des Speicherkontos aus oder erzwingt die Verhinderung des öffentlichen Zugriffs für den Bucket |
| `snapshot-public` oder `snapshot-shared-externally` | Ein RDS-Snapshot, eine RDS-Datenbank oder ein Aurora- oder DocumentDB-Cluster | **Freigabe widerrufen** | Beendet die Freigabe des Snapshots, oder jedes geteilten manuellen Snapshots der Datenbank, für alle und für Konten außerhalb der von Ihnen verbundenen |
| `deleted-data-not-recoverable` | Ein S3-Bucket oder ein Cloud-Storage-Bucket | **Versionierung einschalten** | Behält die frühere Version jedes Objekts, das überschrieben oder gelöscht wird, bis eine Lebenszyklusregel sie entfernt |
| `deleted-data-not-recoverable` | Ein Azure-Speicherkonto | **Vorläufiges Löschen einschalten** | Behält gelöschte Blobs und Container 14 Tage lang, sodass sie wiederhergestellt werden können |
| `object-acls-enabled` | Ein S3-Bucket | **Objekt-ACLs ausschalten** | Setzt Object Ownership auf Bucket owner enforced, sodass allein die Richtlinie des Buckets entscheidet, wer ihn liest |
| `object-acls-enabled` | Ein Cloud-Storage-Bucket | **Einheitlichen Zugriff einschalten** | Schaltet den einheitlichen Zugriff auf Bucket-Ebene ein, sodass allein die IAM-Richtlinie des Buckets entscheidet, wer ihn liest |
| `encryption-in-transit-not-enforced` oder `weak-tls` | Ein Azure-Speicherkonto | **Sichere Übertragung vorschreiben** | Schaltet die sichere Übertragung ein und setzt die minimale TLS-Version auf 1.2, sodass das Konto nur noch HTTPS mit TLS 1.2 oder neuer annimmt |
| `no-point-in-time-recovery` | Eine DynamoDB-Tabelle | **Point-in-Time-Wiederherstellung einschalten** | Lässt die Tabelle auf jede Sekunde der letzten 35 Tage wiederherstellen |

Es fragt zuerst und sagt, was sich ändert, was dann nicht mehr funktioniert und was es kostet. Es ändert die Einstellungen des Datenspeichers, nie seine Daten, und ändert nichts, was schon so ist, wie es sein soll. Ein als **Absichtlich öffentlich** markierter Datenspeicher wird nie gesperrt.

Es handelt über die Cloud-Verbindung des Datenspeichers, also muss an der Verbindung **Datensicherheitsreaktion** eingeschaltet und ihr Einrichtungsbefehl erneut ausgeführt sein (siehe [Datensicherheit einrichten](/docs/data-security/setup#datensicherheit-eine-exponierung-schließen-lassen)). Bis dahin sagt das Panel, was einzuschalten ist. Der Datenspeicher wird direkt danach erneut geprüft, und das Problem wird von selbst behoben, sobald seine Prüfung besteht. Die **Zeitachse** des Problems und die **Zeitachse** des Datenspeichers sagen, was getan wurde und wer es getan hat.

## Probleme mit einer Ursache

Ein Terraform-Modul, das Zugriffsprotokolle ausschaltet, erzeugt vierzig Buckets mit vierzig Problemen. Datensicherheit fasst die Probleme zusammen, die ein Fehler verursacht hat, damit ihre Ursache einmal behoben wird.

**Nach Ursache gruppieren** unter **Probleme** zeigt jede Gruppe über der Liste: „40 Probleme, eine Ursache: das Modul static-site“, was ihre Prüfung findet, wie viele behoben und wie viele übrig sind. Ihre Datenspeicher klappen darunter auf, jeder mit einem Link zu seinem Problem, und die Filter der Liste grenzen sie ein, wie sie die Zeilen eingrenzen. Die Probleme ohne Gruppe stehen unter den Gruppen. Die Gruppierung ist eingeschaltet, sobald eine Gruppe fünf Probleme enthält, und Ihr Browser merkt sich Ihre Wahl.

Fakten bilden eine Gruppe, nie OneUptime AI. Probleme einer Prüfung, an Datenspeichern einer Cloud, sind eine Gruppe, wenn ihre Datenspeicher eines davon gemeinsam haben, das Stärkste zuerst:

| Fakt | Wo er gelesen wird |
| --- | --- |
| Der Code, der sie deklariert | Eine Datei in einem verbundenen Repository, benannt nach dem Modul oder Stack, das ihre Tags nennen |
| Ihr Stack | Das eigene Tag des CloudFormation-Stacks oder ein Tag, das einen Stack nennt |
| Ein Tag | Ein Tag, das das Modul, den Stack oder die Komponente nennt, die sie erzeugt hat, etwa `module` oder `component` |
| Wer sie erstellt hat | Die Identität, die sie laut Änderungsprotokoll der Cloud erstellt hat, für Datenspeicher, deren Tags nichts nennen, was sie erzeugt hat |
| Ein Namensmuster | Ein Teil ihrer Namen, den wenige andere Datenspeicher haben, etwa `static-site-*` |

Eine Gruppe enthält mindestens zwei Probleme, ein Problem gehört zu höchstens einer Gruppe, und ein Problem bleibt in seiner Gruppe, solange sein Datenspeicher den Fakt der Gruppe teilt. Ein Namensteil, den viele Ihrer Datenspeicher in derselben Cloud haben, etwa der Name Ihres Unternehmens, bildet keine Gruppe. Solange **An neuen Problemen arbeiten** unter **Datensicherheit → KI** eingeschaltet ist, benennt OneUptime AI jede Gruppe aus ihren Fakten, etwa „das Modul static-site schaltet Zugriffsprotokolle aus“, und ein Name, der etwas sagt, was ihre Fakten nicht sagen, wird nicht übernommen. Sonst wird eine Gruppe nach ihrem Fakt benannt.

**Ursache beheben** an einer Gruppe sagt, was es ändert, was es auslässt und warum, bevor sich etwas ändert:

- **Ein Pull Request**, für die als Code deklarierten Datenspeicher: OneUptime AI ändert das Modul oder die Datei, die sie deklariert, in dem Repository, das Sie bestätigen, statt jeden Datenspeicher einzeln. Der Pull Request listet jeden Datenspeicher und jedes Problem auf, das er behebt, und erscheint unter **Code** und in der **Zeitachse** jedes Problems. Er braucht, was **Mit KI beheben** braucht: die Berechtigung, Datensicherheitsprobleme zu ändern, und ein Repository, in dem OneUptime AI arbeiten darf.
- **Eine Genehmigung**, für die in der Konsole erstellten Datenspeicher: an jedem die Änderung, die [Hier beheben](#hier-beheben) für seine Art von Datenspeicher vornimmt, über seine Cloud-Verbindung. Die Änderungen werden Art für Art aufgeführt, jede mit dem, was sie ändert, was danach nicht mehr funktioniert und was sie kostet, so wie Hier beheben es sagt (ein geteilter Snapshot wird nicht mehr geteilt, eine Datenbank teilt keinen ihrer manuellen Snapshots mehr), und eine Genehmigung nimmt sie alle vor. Sie braucht die Berechtigung, Datenspeicher zu bearbeiten.
- **Ausgelassen**: Ein als **Absichtlich öffentlich** markierter Datenspeicher wird nie gesperrt. Ein Datenspeicher, dessen Analyse sagt, dass die Behebung Zugriff entziehen würde, den noch etwas nutzt, wartet darauf, dass Sie **Trotzdem beheben** anhaken. Ein Datenspeicher, den keine Cloud-Verbindung Datensicherheit ändern lässt, bleibt seiner Konsole überlassen, mit dem Grund.

Hat eine Gruppe beide Arten von Datenspeichern, nimmt ein Klick beide Teile vor, und jeder lässt sich auslassen. Jedes Problem wird von selbst gelöst, sobald seine Prüfung besteht, und die Gruppe sagt, wie viele übrig sind, bis keines mehr übrig ist. Eine Gruppe, deren Probleme alle behoben sind, bleibt sieben Tage in der Liste.

Eine Behebung, die OneUptime AI für eine Gruppe vorgenommen hat, gilt als nachgewiesen, sobald jedes Problem, das sie behoben hat, durch diese Behebung geschlossen wurde: bei einem Pull Request jedes Problem, das er auflistet, durch ihn als **Im Infrastrukturcode korrigiert** gelöst; bei der einen Genehmigung jedes Problem, dessen Datenspeicher sie geändert hat, als **Von hier aus korrigiert** gelöst, durch die Änderung, die sie vorgenommen hat. Ein akzeptiertes, als kein Problem markiertes, von einer Person gelöstes oder gelöschtes Problem weist nichts nach, und auf einen Datenspeicher, den die Genehmigung ausgelassen oder schon im richtigen Zustand vorgefunden hat, wird nicht gewartet. [KI-Ergebnisse](/docs/ai/ai-sre#wie-gut-oneuptime-ai-abschneidet) zählt eine nachgewiesene Behebung zu den Änderungen, die gewirkt haben.

OneUptime AI schlägt die Behebung jeder Gruppe so vor, wie Ihre KI-Regeln für Datensicherheit es sagen: Ohne Regeln wartet der Pull Request unter **Datensicherheit → KI** auf Sie, und eine Regel, deren **Behebung** **Ohne Rückfrage** ist, öffnet ihn von selbst. Eine Änderung über die Cloud-Verbindungen wartet immer auf Sie. Jedes offene Problem, für das ein Vorschlag gilt, sagt das in seiner **Zeitachse**, wenn OneUptime AI die Behebung der Gruppe vorschlägt, und noch einmal, wenn jemand den Vorschlag verwirft oder er abläuft. Ein neuerer Vorschlag, der einen noch wartenden ersetzt, sagt es nur den Problemen, denen der frühere es nicht gesagt hat, und eine Gruppe mit mehr als 200 offenen Problemen bleibt still. In einem Datensicherheitsfall fordert der Schritt **Fix the code with AI** eines Playbooks den Pull Request der Gruppe des Falls an und für jedes Problem des Falls, das in keiner Gruppe ist, einen eigenen Pull Request. Ein Problem in einer Gruppe sagt das unter **OneUptime AI-Analyse**, mit **Ursache beheben**.

Personen, deren Lesezugriff auf Datensicherheitsprobleme auf Labels beschränkt ist, sehen jede Gruppe auf die Datenspeicher zugeschnitten, die sie lesen dürfen: Ihre Zahlen umfassen nur die Probleme dieser Datenspeicher, und sie heißt nach ihrem Fakt, wie diese Datenspeicher ihn ergeben, nie nach dem Namen von OneUptime AI, der von Datenspeichern sprechen kann, die sie nicht lesen dürfen. Eine Gruppe, von der sie nur ein einziges Problem lesen dürfen, wird nicht gezeigt, und dieses Problem bleibt in ihrer Liste. **Ursache beheben** ändert jeden Datenspeicher, den die Ursache erzeugt hat, und braucht deshalb Lesezugriff auf die Datensicherheitsprobleme im ganzen Projekt: Sie sehen, was es tun würde und warum sie es nicht vornehmen können.

## Wo die Daten eines Telemetrie-Problems gefunden wurden

Ein Telemetrie-Problem - **Sensible Daten gelangen in Ihre Telemetrie** oder **Geheimnisse gelangen in Ihre Telemetrie** - nennt in seinem Befund jede Art von Daten, die keine Bereinigungsregel maskiert, etwa "2 kinds of sensitive data are not scrubbed: IP address, Ireland PPS number." Seine Seite zeigt unter **Wo es gefunden wurde**, wo jede davon steckt:

- **Was und wo.** Jeder Datentyp mit seiner Sensibilität und die Stelle in der Telemetrie, an der er steckt: ein Attribut wie `attributes.user.pps`, der Text einer Protokollzeile, die Nachricht einer Ausnahme, ein Prompt. Darunter, wie viele der Stichprobenwerte übereinstimmten, wann ein Scan ihn zuletzt gesehen hat, und seine maskierten Stichproben. Der Dienst oder die RUM-Anwendung verlinkt auf ihre Protokolle, Traces, Metriken, Ausnahmen oder Sitzungswiedergaben.
- **Die Einträge, in denen die Daten stehen.** **Einträge mit diesen Daten anzeigen** zeigt genau die Einträge, in denen der letzte Scan die Daten gefunden hat - jeder Scan hebt bis zu 10 davon mit dem Fund auf - oder, bei einem Fund aus der Zeit, bevor Scans sie aufhoben, die Einträge aus der Stunde, die dieser Scan gelesen hat. Jeder zeigt seine Zeile - eine Protokollzeile, das Attribut eines Spans, die Nachricht einer Ausnahme, einen Prompt - zugeschnitten auf die Stelle mit den Daten, die hervorgehoben sind, und jeder sensible Wert darin ist maskiert wie die Stichproben eines Funds; dazu, was der Eintrag ist (eine Protokollzeile und ihr Schweregrad, ein Span und sein Name, eine Ausnahme und ihr Typ, ein KI-Aufruf, eine Sitzung, der Datenpunkt einer Metrik und seine Metrik), wann er geschrieben wurde und welcher Dienst ihn gesendet hat. Jeder öffnet sich dort, wo OneUptime ihn bereits zeigt: **Trace öffnen** richtet die Trace-Ansicht auf den Span aus, **In Protokollen öffnen** öffnet genau diese Zeile im Protokoll-Explorer, über den Zeilen ihres Spans in den Minuten um sie herum, **Ausnahme öffnen** zeigt die Gruppe der Ausnahme, **Sitzungswiedergabe öffnen** spielt die Sitzung ab, und **In Metriken öffnen** öffnet den Metrik-Explorer auf der Metrik des Punkts, gruppiert nach dem Attribut, unter dem die Daten stehen. Die ersten drei Einträge werden gezeigt, die übrigen sind einen Klick entfernt, und der erste Fund zeigt seine Einträge, sobald die Seite geöffnet wird. Sobald die Aufbewahrung der Telemetrie sie nicht mehr hält, sagt der Fund das und zeigt stattdessen seine maskierten Stichproben.
- **Bereinigen.** Neben jedem noch nicht maskierten Fund erstellt **Bereinigen** die Regel, die ihn bei der Aufnahme maskiert (siehe [Bereinigen](/docs/data-security/telemetry#bereinigen)). Wo das keine Regel kann, etwa beim Namen einer Metrik oder beim Benutzer, den Merkmalen und den Attributen einer Sitzung, sagt es stattdessen, warum. Beim Namen einer Metrik kann **Diese Metrik verwerfen** das Speichern dieser Metriken beenden, bis der Code behoben ist (siehe [Diese Metrik verwerfen](/docs/data-security/telemetry#diese-metrik-verwerfen)). Ein bereits bereinigter Fund bleibt in der Liste, als **Bereinigt** (beim Namen einer Metrik **Verworfen**) markiert, damit Sie sehen, was noch übrig ist. Das Problem wird von selbst behoben, sobald jeder Fund dahinter bereinigt ist und der Datenspeicher erneut geprüft wird.

**Datensicherheit > In Ihrer Telemetrie** listet die Funde aus der Telemetrie aller Dienste auf, zuerst die, die keine Regel maskiert. **Einträge anzeigen** in jeder Zeile öffnet dieselben Einträge neben der Liste, mit **Bereinigen** darunter, für alle, die maskierte Stichproben lesen dürfen.

Die Liste enthält die Funde, die die Prüfung zählt: die mindestens mittelsicheren, zu denen ein Wert passte oder die eine Person bestätigt hat, in den letzten 30 Tagen gesehen und nicht als nicht sensibel markiert. Ein Wert wird hier nie vollständig gezeigt: Öffnen Sie den Eintrag, um ihn zu sehen - dafür braucht es dieselbe Berechtigung wie zum Lesen dieser Telemetrie an jeder anderen Stelle. Die Einträge sieht also, wer maskierte Stichproben lesen darf - Sicherheits-Mitglieder und höher - und die Protokolle, Traces, Metriken, Ausnahmen oder Sitzungen dieses Dienstes lesen darf; Sicherheits-Betrachter sehen, was wo gefunden wurde, ohne Stichproben oder Einträge. Ein Wert, der nur ein Testwert ist, ein Wert, den das Projekt erlaubt, oder einer, den eine Bereinigungsregel bei der Aufnahme bereits maskiert hat, ist kein Treffer.

## Einstellungen der Prüfungen

**Datensicherheit → Einstellungen → Prüfungen** listet jede Prüfung nach Gruppe auf, mit dem, wonach sie sucht, und dem Schweregrad, den ein Fehlschlag für jede Sensibilität erhält. Jede Prüfung lässt sich für das Projekt anpassen, und jede Änderung wird sofort gespeichert:

- **Ihr Schalter** schaltet die Prüfung aus, wenn sie nicht zu Ihrer Arbeitsweise passt. Ihre offenen und akzeptierten Probleme werden behoben und sagen, dass die Prüfung nicht mehr läuft.
- **Ihr Schweregrad** ist ab Werk **Nach Sensibilität**, oder ein einziger Schweregrad, den jeder Fehlschlag der Prüfung erhält, egal was ihr Datenspeicher enthält. Er gilt auch für die offenen Probleme der Prüfung, und eines, das dadurch kritisch wird, löst dann seinen Fall und seine Warnung aus (siehe [Integrationen der Datensicherheit](/docs/data-security/integrations)).

Um eine Prüfung nur an einem Datenspeicher stummzuschalten, akzeptieren Sie das Risiko am Problem dieses Datenspeichers, oder markieren Sie das Problem als kein Problem. Bei einem Fund, der falsch ist, statt eines Mangels, der keine Rolle spielt, markieren Sie stattdessen den Fund als nicht sensibel (siehe [Sensible Datentypen](/docs/data-security/data-types#nicht-sensibel-und-nie-sensibel)).

**Jetzt prüfen** an einem Datenspeicher liest seine Konfiguration erneut und führt seine Prüfungen aus. **Jetzt scannen** nimmt Stichproben seines Inhalts, und seine Prüfungen laufen, wenn der Scan endet.

## Nächste Schritte

:::cards
- [Integrationen der Datensicherheit](/docs/data-security/integrations): Sicherheitsfälle, Warnungen und E-Mails an Eigentümer, wenn sich ein Problem öffnet.
- [Datenflüsse, Zugriff und Residenz](/docs/data-security/flows-access-residency): Der Zugriff, die Kopien und die Regionen, die mehrere Prüfungen lesen.
- [Compliance der Datensicherheit](/docs/data-security/compliance): Die Anforderungen der Rahmenwerke, für die jede Prüfung als Beleg dient.
:::
