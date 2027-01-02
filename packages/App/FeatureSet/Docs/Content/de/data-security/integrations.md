# Integrationen der Datensicherheit

Datensicherheit betreibt keinen eigenen Pager und keine eigene Sicherheitswarteschlange. Sie übergibt, was sie findet, an die Teile von OneUptime, die das bereits tun: Ein kritisches Problem wird zu einem Sicherheitsfall, es kann alarmieren, wer gerade Bereitschaft hat, oder einen Vorfall melden, und jedes neue Problem wird per E-Mail an die Eigentümer des Datenspeichers geschickt. Workflows, OneUptime AI, die API, Terraform und der MCP-Server erreichen alles, was sie aufbewahrt.

:::cards
- [Security Operations](#security-operations): Ein Sicherheitsfall für jeden Datenspeicher mit einem kritischen Problem.
- [War es eine Datenschutzverletzung?](#war-es-eine-datenschutzverletzung): Jede kritische Exponierung bewertet: wie lange, wer die Daten lesen konnte, wessen Daten es waren und welche Gesetze zu Datenschutzverletzungen gelten können.
- [Warnungen und Bereitschaft](#warnungen-und-bereitschaft): Alarmieren, wer gerade Bereitschaft hat, wenn sich ein Problem als kritisch öffnet oder kritisch wird.
- [Vorfälle](#vorfälle): Einen Vorfall für eine Datenpanne melden, die Ihren Vorfallsprozess durchlaufen soll.
- [Eigentümer](#eigentümer): Wem jeder Datenspeicher gehört, von Hand oder durch Regeln festgelegt, und welche E-Mail die Eigentümer bekommen.
- [OneUptime AI](#oneuptime-ai): Ein Problem analysieren, einen Pull Request öffnen, der es behebt, oder „KI fragen“ nach Ihren Daten fragen und mit Ihrer Zustimmung handeln lassen.
- [Eine Exponierung schließen](#eine-exponierung-schließen): Öffentlichen Zugriff sperren oder eine Freigabe beenden, aus einem Problem oder einem Playbook, und einen fehlenden Schutz aus einem Problem einschalten.
:::

## So funktioniert es

```mermaid title="Was auf ein Problem folgt"
flowchart TB
    issue["Ein Problem<br/>öffnet sich<br/>oder öffnet<br/>sich erneut"] --> critical{"Ist es Kritisch?"}
    worse["Ein offenes<br/>Problem wird<br/>Kritisch"] --> critical
    critical -->|"Ja"| soc["Ein<br/>Sicherheitsfall<br/>zum<br/>Datenspeicher"]
    critical -->|"Ja, wenn<br/>Warnungen an sind"| alert["Eine Warnung,<br/>die alarmiert,<br/>wer Bereitschaft<br/>hat"]
    critical -->|"Ja, wenn<br/>Vorfälle an sind"| incident["Ein Vorfall,<br/>der Ihren<br/>Prozess<br/>durchläuft"]
    issue --> owners["Eine E-Mail an<br/>die Eigentümer<br/>des<br/>Datenspeichers"]
    issue --> flows["Workflows, die<br/>Probleme<br/>beobachten"]
```

Jede davon läuft, wenn eine Auswertung ein Problem eröffnet oder erneut öffnet, und keine wartet, bis die anderen Datenspeicher des Projekts geprüft sind. Ein offenes Problem, das kritisch wird, etwa wenn ein Scan in einem bereits öffentlichen Bucket Kartennummern findet, löst seinen Fall, seine Warnung und seinen Vorfall in diesem Moment aus. Was ein Problem auslöst, wird zusammen mit dem Problem geschrieben: Antwortet die Datenbank gerade dann nicht oder startet der Server neu, versucht OneUptime es eine Viertelstunde lang erneut. Der Fall, die Warnung, der Vorfall und die E-Mail kommen jedes Mal, wenn sich das Problem öffnet, einmal, und nicht ein zweites Mal, weil jemand in der Zwischenzeit etwas davon behoben oder gelöscht hat oder weil das Problem eine Zeit lang weniger schwer war. Die Warnung eines Problems, das sich schließt, wird auf dieselbe Weise behoben. Was jede getan hat und was nicht möglich war, wird in die **Zeitachse** des Problems geschrieben, und die Seite des Problems verlinkt den Fall, die Warnung und den Vorfall, die es ausgelöst hat.

| Einstellung | Standard | Was sie tut |
| --- | --- | --- |
| **Sicherheitsfälle eröffnen** | An | Ein kritisches Problem eröffnet einen Sicherheitsfall, gruppiert nach Datenspeicher. |
| **Warnungen auslösen** | Aus | Ein kritisches Problem löst eine Warnung aus, die alarmiert, wer gerade Bereitschaft hat. |
| **Warnungsschweregrad** | Leer | Der Schweregrad dieser Warnungen. Leer ist der höchste des Projekts. |
| **Vorfälle melden** | Aus | Ein kritisches Problem meldet einen Vorfall, der Ihren Vorfallsprozess durchläuft. |
| **Vorfallsschweregrad** | Leer | Der Schweregrad dieser Vorfälle. Leer ist der höchste des Projekts. |
| **Eigentümer benachrichtigen** | An | Jedes neue Problem wird per E-Mail an die Eigentümer seines Datenspeichers geschickt. |

## Security Operations

Jeder Datenspeicher ist in Security Operations eine eigene Entität vom Typ **Datenspeicher**. Ist **Sicherheitsfälle eröffnen** eingeschaltet, wird ein kritisches Problem als Erkennung zum Datenspeicher an Security Operations gesendet:

- ihre Quelle ist **Datensicherheit**, und ihre Regel ist nach der Prüfung benannt, etwa `Data Security: public-read`;
- sie ist Kritisch, sodass der Fall, den sie eröffnet, die kritische Priorität des Projekts erhält;
- sie wird nach Datenspeicher gruppiert: Ein zweites kritisches Problem am selben Datenspeicher kommt zum offenen Fall dazu, statt einen weiteren zu eröffnen.

Von da an wird der Fall wie jeder andere bearbeitet: zugewiesen, kommentiert, geschlossen und von den Playbooks des Projekts beantwortet. Die Erkennungen des Datenspeichers zählen zu seinem Risiko unter [Entitätsrisiko](/docs/telemetry/security-entity-risk), wie bei jeder Entität. Siehe [Sicherheitsfälle und Playbooks](/docs/telemetry/security-cases).

Jeder Sicherheitsfall, gleich was ihn eröffnet hat, zeigt unter **Auswirkungen** die gefährdeten Daten: die Datenspeicher mit sensiblen Daten, um die es im Fall geht, und jeden Datenspeicher, den seine Benutzer und Rollen erreichen können, den sensibelsten zuerst, mit dem, was jeder enthält, etwa wie vielen Einträgen, wie exponiert er ist und wie viele Identitäten ihn erreichen können. Eine übernommene Rollensitzung, die der Fall nennt, zählt als ihre Rolle, und eine E-Mail-Adresse als die Cloud-Benutzer, zu denen sie gehört. Gelesen wird mit den eigenen Berechtigungen des Lesers, sodass eine Rolle, die Datensicherheit nicht lesen darf, sieht, dass dieser Teil fehlt.

Änderungen an Ihren sensibelsten Datenspeichern erreichen Security Operations als [Sicherheitsereignisse](/docs/telemetry/security-events). Zeigt das Aktivitätsprotokoll eines verbundenen AWS-Kontos eine Änderung daran, wer einen Datenspeicher mit Daten der Sensibilität **Eingeschränkt** oder **Vertraulich** erreichen kann, an seinem Schutz oder an seinen Snapshots, wird aus der Änderung ein Ereignis: was getan wurde, an welchem Datenspeicher, wie sensibel er ist, wann und von wem, und ob OneUptime es selbst war. Vier fertige Regeln unter **Datensicherheit** in der **Regelbibliothek** finden die Änderungen, bei denen Sie handeln sollten: ein öffentlich gemachter Bucket, ein freigegebener Datenbank-Snapshot, eine exportierte Datenbank und die ausgeschaltete Verschlüsselung, Versionierung oder Zugriffsprotokollierung eines Buckets.

## War es eine Datenschutzverletzung?

Bei einer kritischen Exponierung eines Datenspeichers mit Daten der Sensibilität **Eingeschränkt** oder **Vertraulich** - offen für jeden im Internet, für Konten außerhalb Ihrer eigenen freigegeben oder ein Snapshot, den andere wiederherstellen können - wird der Fall von selbst bewertet, sobald er eröffnet wird. Jeder andere Fall zu einem Datenspeicher wird bewertet, wenn eine Person **Diese Exponierung bewerten** auf seiner **Übersicht** drückt. Einfacher Code ermittelt die Bewertung aus dem, was OneUptime aufgezeichnet hat, und ermittelt sie bei jedem Lesen neu:

- **Wie lange er offen war**: ab der Änderung im Protokoll Ihrer Cloud, die den Datenspeicher exponiert hat, wenn eine solche in den 30 Tagen vor der Entdeckung der Exponierung protokolliert wurde, sonst mindestens seit Datensicherheit sie entdeckt hat; bis die eigene Reaktion der Datensicherheit ihn geschlossen hat, eine Änderung ihn geschlossen hat oder eine Prüfung ergab, dass er geschlossen war.
- **Wer ihn lesen konnte**: ob der Datenspeicher Lesezugriffe protokolliert hat. Wo nicht, sagt die Bewertung „Lesezugriffe wurden nicht protokolliert. Behandeln Sie die Daten als gelesen.“ Sie zählt die Konten außerhalb Ihres Unternehmens, die den Datenspeicher lesen konnten, und wie viele davon ihren Zugriff genutzt haben, während er offen war, ohne sie je zu nennen. Ist der Datenspeicher ein S3-Bucket, der seine Serverzugriffe protokolliert, liest **Zugriffsprotokolle lesen** diese Protokolle für den Zeitraum, und Data Security liest sie selbst, bevor OneUptime AI die Bewertung ausformuliert: wie viele Lesezugriffe von jedem im Internet, von Konten außerhalb Ihres Unternehmens und von Anfragenden kamen, die es nicht zuordnen kann, wie viele Objekte gelesen und wie viel gesendet wurde. Wer lesen darf, wer den Datenspeicher erreichen kann, sieht, welche externen Konten ihn gelesen haben; der Fall, OneUptime AI und ein Export behalten nur die Zahlen. Nur teilweise gelesene Protokolle zeigen nie, dass niemand die Daten gelesen hat.
- **Wessen Daten es waren**: was der Datenspeicher enthält, etwa wie viele Datensätze, wen sie betreffen und wo die Betroffenen leben, wie die Daten es zeigen und wie eine Person es angibt. Eine Person nennt eine Region oder jeden US-Bundesstaat, den District of Columbia, Puerto Rico, Guam und die Amerikanischen Jungferninseln. Eine Person gibt außerdem an, ob Ihre Organisation die Daten für eine andere Organisation aufbewahrt, als deren Auftragnehmer, Dienstleister oder Auftragsverarbeiter: Erst dann kommen die Meldungen hinzu, die das Gesetz von einem solchen Verwahrer an den Eigentümer der Daten verlangt.
- **Die zu rotierenden Geheimnisse**: jedes Geheimnis, das im Datenspeicher gefunden wurde, während er offen war, nach seinem Typ und seinem Fundort, nie sein Wert.
- **Die Gesetze zu Datenschutzverletzungen, die gelten können**: jede Zeile der Tabelle der Gesetze zu Datenschutzverletzungen von OneUptime, mit dem, was sie verlangt und von wem, ihrer Frist, gerechnet ab der Entdeckung der Exponierung durch Datensicherheit, und dem, was eine Person noch prüft, bevor das Gesetz gilt.

Die Tabelle deckt GDPR Artikel 33 und 34, UK GDPR Artikel 33 und 34, die Breach Notification Rule von HIPAA, die Anforderung 12.10.1 von PCI DSS mit den eigenen veröffentlichten Regeln der Kartenmarken daneben - von Visa, Mastercard und American Express -, die brasilianische LGPD, die indischen DPDP Rules und die Anordnungen von CERT-In sowie die Gesetze zu Datenschutzverletzungen aller US-Bundesstaaten außer West Virginia und des District of Columbia, Puerto Ricos, Guams und der Amerikanischen Jungferninseln ab. Für jeden Bundesstaat gibt es seine Benachrichtigung der Betroffenen und, wo sein Gesetz sie von einem Unternehmen verlangt, seine Meldungen an die Generalstaatsanwaltschaft oder eine andere Behörde des Bundesstaats und an die Auskunfteien, jede aus dem Wortlaut des Gesetzes gelesen. Für eine Organisation, die die Daten für eine andere aufbewahrt, gibt es außerdem die Meldung jedes Bundesstaats an den Eigentümer der Daten, mit ihrer Frist, wie das Gesetz sie nennt - sofort, so bald wie möglich oder innerhalb einer Zahl von Stunden oder Tagen -, sowie die Meldung eines Auftragsverarbeiters an seinen Verantwortlichen nach GDPR und UK GDPR und die eines Business Associate an seine Covered Entity nach HIPAA. Eine Meldung, die das Gesetz sofort verlangt, ist die zuerst fällige. Wo sich der Wortlaut eines Gesetzes an einem festen Tag ändert, hat die Tabelle eine Zeile für jeden Wortlaut, und der Tag, an dem Datensicherheit die Exponierung entdeckt hat, entscheidet, welcher gilt: Der Wortlaut von Vermont ab dem 1. Januar 2027 gilt für eine ab diesem Tag entdeckte Exponierung, der Wortlaut davor für eine früher entdeckte. Jede Zeile verlinkt den Wortlaut des Gesetzes, ihre Quelle, und nennt den Tag, an dem sie zuletzt damit abgeglichen wurde. Solange niemand angegeben hat, in welchen Bundesstaaten die Betroffenen leben, stehen die Gesetze der Bundesstaaten auf der Karte zusammen, die Meldungen jedes Bundesstaats unter seinem Namen, und OneUptime AI erfährt nur, wie viele gelten können. Was die Tabelle nicht abdeckt - ein anderes Land; West Virginia, dessen Gesetz sich nicht aus einer amtlichen Quelle lesen ließ; die Meldungen an den Eigentümer der Daten, solange niemand angegeben hat, wessen Daten es sind; die Kartenmarken, die keine Frist veröffentlichen; wo Ihre Organisation niedergelassen ist; Ihre Verträge -, sagt die Bewertung in klaren Worten.

OneUptime AI formuliert die Bewertung aus, wie Ihre KI-Regeln der Datensicherheit es erlauben, oder wenn eine Person darum bittet: was sie bedeutet, eine Meldung an die Behörde, eine Benachrichtigung der Betroffenen und eine interne Zusammenfassung sowie, wo Ihre Organisation die Daten für eine andere aufbewahrt, eine Meldung an den Eigentümer der Daten mit der Frist jedes Gesetzes und dem, was das Gesetz in ihr verlangt (siehe [OneUptime AI in der Datensicherheit](/docs/data-security/ai)). Jeder Entwurf wird an den Fakten der Bewertung gemessen: Nennt er eine Zahl oder ein Gesetz, das in keinem davon steht, wird er verworfen. Nichts wird irgendwohin gesendet: Eine Meldung ist Text, den eine Person bearbeitet und kopiert, und die Bewertung und jeder Entwurf sagen, dass sie keine Rechtsberatung sind.

Die Bewertung sehen die Leser des Falls, die auch den Datenspeicher und seine Funde lesen dürfen, da sie nennt, was der Datenspeicher enthält. Bewerten, Entwerfen, das Bearbeiten einer Meldung und die Angabe, wo die Betroffenen leben und wessen Daten es sind, erfordern außerdem die Berechtigung, den Fall zu bearbeiten. Siehe [War es eine Datenschutzverletzung?](/docs/telemetry/security-cases#war-es-eine-datenschutzverletzung) für die Karten des Falls.

## Warnungen und Bereitschaft

Ist **Warnungen auslösen** eingeschaltet, löst ein kritisches Problem eine Warnung aus, benannt mit „Data Security:“ sowie dem Titel und dem Datenspeicher des Problems. Die Warnung alarmiert über ihre eigenen Regeln, wer gerade Bereitschaft hat, wie jede andere Warnung (siehe [Warnungen](/docs/alerts/index) und [Bereitschaft](/docs/on-call/index)). Ein Problem hat höchstens eine offene Warnung gleichzeitig, egal wie oft es ausgewertet wird. **Warnungsschweregrad** legt den Schweregrad der Warnung fest; bleibt er leer, ist es der höchste des Projekts.

Eine Warnung endet mit ihrem Problem: Sobald das Problem nicht mehr offen ist - seine Prüfung besteht, oder jemand markiert es als behoben, akzeptiert sein Risiko oder sagt, es sei kein Problem -, wird die Warnung behoben, und die **Zeitachse** des Problems vermerkt das. Ein Problem, das sich erneut öffnet, löst eine neue Warnung aus.

Warnungen sind standardmäßig aus, weil die meisten Teams einen Fund der Datensicherheit zuerst in einem Sicherheitsfall sehen wollen. Schalten Sie sie ein, wenn ein öffentlicher Bucket mit Kartennummern jemanden wecken soll.

## Vorfälle

Ist **Vorfälle melden** eingeschaltet, meldet ein kritisches Problem einen Vorfall, benannt wie seine Warnung, für eine Datenpanne, die Ihren Vorfallsprozess durchlaufen soll: Bereitschaft, Workspace-Kanäle, Statusseiten und ein Postmortem (siehe [Vorfälle](/docs/incidents/index)). Ein Problem hat höchstens einen offenen Vorfall gleichzeitig. **Vorfallsschweregrad** legt den Schweregrad des Vorfalls fest; bleibt er leer, ist es der höchste des Projekts.

Datensicherheit behebt nie einen Vorfall, auch nicht, wenn sein Problem behoben ist: Ein Vorfall kann eine Statusseite und ein Postmortem haben, also schließt ihn, wer ihn leitet. Ein Sicherheitsfall ist der andere Weg zu einem Vorfall: **Vorfall melden** am Fall eröffnet einen, der mit ihm verknüpft ist (siehe [Einen Vorfall melden](/docs/telemetry/security-cases#einen-vorfall-melden)).

## Eigentümer

Die Eigentümer eines Datenspeichers sind Personen und Teams, auf der Seite **Eigentümer** des Datenspeichers. Für sie ist ein Problem gedacht: Sie erhalten die E-Mail, und **Dieser sensible Datenspeicher hat keinen Eigentümer** schlägt an einem sensiblen Datenspeicher fehl, der keinen hat.

Ist **Eigentümer benachrichtigen** eingeschaltet, schickt jede Auswertung, die an einem Datenspeicher Probleme eröffnet, seinen Eigentümern eine E-Mail - den Personen, denen er gehört, und den Mitgliedern der Teams, denen er gehört, bis zu 50 -, betitelt mit der Zahl der neuen Probleme des Datenspeichers, etwa „Data Security: 2 new issues on orders-db“. Sie listet Schweregrad und Titel jedes neuen Problems und die Sensibilität des Datenspeichers auf und verlinkt den Datenspeicher. Sie enthält nie eine Stichprobe. Die **Zeitachse** des Problems sagt, an wie viele der Eigentümer die E-Mail ging.

Solange OneUptime AI von selbst an neuen Problemen arbeitet, wartet die E-Mail bis zu 10 Minuten auf ihre Analyse und gibt jedem analysierten Problem zwei weitere Zeilen: seine Einschätzung mit Begründung und den kürzesten Weg zur Behebung. Jeder Eigentümer erhält die Zeilen, die er lesen darf: Ein Eigentümer, der das Problem nicht lesen darf, erhält keine, und eine Zeile, die auf etwas beruht, das er nicht lesen darf, entfällt.

### Eigentümerregeln und Beschriftungsregeln

Regeln legen Eigentümer und Beschriftungen für Sie fest, sobald Datenspeicher gefunden werden:

| Regel | Wo | Was sie tut |
| --- | --- | --- |
| **Eigentümerregeln** | **Datensicherheit → Regeln → Eigentümerregeln** | Fügt jedem passenden Datenspeicher Eigentümer hinzu, Benutzer und Teams |
| **Beschriftungsregeln** | **Datensicherheit → Regeln → Beschriftungsregeln** | Fügt jedem passenden Datenspeicher Beschriftungen hinzu |

Eine Regel passt auf einen Datenspeicher über seine Beschriftungen, über ein Muster seines Namens oder seiner Beschreibung oder über **Cloud-Tag-Muster**: ein Muster, das mit jedem Cloud-Tag des Datenspeichers abgeglichen wird, geschrieben als `key=value`. `^team=payments$` passt auf jeden Datenspeicher mit dem Tag `team=payments` und `^env=` auf jeden Datenspeicher mit einem Tag `env`. Ein neuer Datenspeicher erhält die Regeln des Projekts in dem Moment, in dem er gefunden wird, und **Eigentümer benachrichtigen** einer Eigentümerregel sagt, ob die Eigentümer, die sie hinzufügt, benachrichtigt werden. [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules) erklärt, wie jede Regel passt und wann Regeln laufen.

### Eigentümer, die OneUptime AI vorschlägt

Ein Datenspeicher ohne Eigentümer kann sie von OneUptime AI erhalten. Sie liest, was schon auf einen Eigentümer hinweist - die Cloud-Tags des Datenspeichers, die Dienste, die ihn nutzen, die Code-Eigentümer der Datei, die ihn deklariert, und wer ihn geändert oder hinzugefügt hat - und schlägt daraus die eigenen Teams und Personen Ihres Projekts vor. Nichts ändert sich, bis eine Person es unter **Zu prüfende Eigentümer** genehmigt, unter **Datenspeicher** oder **Datensicherheit → KI**, und die hinzugefügten Eigentümer werden benachrichtigt wie jeder Eigentümer. Beruhen die Eigentümer von drei oder mehr Datenspeichern auf einem Tag oder einem Namensanfang, schlägt sie auch die Eigentümerregel vor, die den nächsten solchen Datenspeicher mit Eigentümern versorgt und nach der Genehmigung zu den **Eigentümerregeln** kommt. [OneUptime AI in der Datensicherheit](/docs/data-security/ai) sagt, was sie sendet und wann sie läuft.

## Workflows

**Datenspeicher** und **Datensicherheitsproblem** sind Workflow-Auslöser, jeweils mit **Beim Erstellen**, **Beim Aktualisieren**, **Beim Erstellen oder Aktualisieren** und **Beim Löschen**. Wählen Sie sie im Panel **Auslöser hinzufügen** unter **OneUptime-Ressourcen**.

- **Datensicherheitsproblem → Beim Erstellen** läuft, wenn sich ein Problem zum ersten Mal öffnet. Lesen Sie seinen Schweregrad in einem Block **Wenn / Sonst**, und posten Sie kritische Probleme in einen Kanal oder eröffnen Sie ein Ticket in Ihrem Tracker.
- **Datensicherheitsproblem → Beim Aktualisieren**, mit **Beobachtete Felder** auf seinen Status gesetzt, läuft, wenn ein Problem behoben, akzeptiert oder erneut geöffnet wird.
- **Datenspeicher → Beim Erstellen** läuft, wenn die Erkennung einen Datenspeicher findet, zum Beispiel, um ein Team über jeden neuen Bucket zu informieren.
- **Datenspeicher → Beim Aktualisieren**, mit **Exponierung** und **Empfindlichkeit** unter **Beobachtete Felder**, läuft, wenn OneUptime feststellt, dass ein Datenspeicher jetzt öffentlich ist oder empfindlichere Daten enthält als zuvor. Beobachten Sie **Archiviert**, um zu erfahren, dass ein Datenspeicher aus Ihrer Cloud verschwunden oder wieder da ist.

OneUptime sieht sich jeden Datenspeicher immer wieder an. Was sich dabei jedes Mal ändert, startet nur einen Workflow, der genau dieses Feld beobachtet: wann der Datenspeicher zuletzt gesehen, gelesen, gescannt oder benutzt wurde, wann er das nächste Mal gescannt wird, wie viel er enthält und wann seine Tabellen zuletzt erfasst wurden, wie viele es waren und was ausgelassen wurde. Ein Workflow ohne **Beobachtete Felder** läuft bei jeder anderen Änderung.

Siehe [Workflow-Auslöser](/docs/workflows/triggers) für die Felder, die jeder Auslöser weitergibt.

## Pull Requests

Ein Leck lässt sich am günstigsten beheben, bevor es gemergt wird. In einem unter **Code** verbundenen Repository mit eingeschalteten Produktionsprüfungen hat die Prüfung jedes Pull Requests einen Abschnitt **Sensible Daten**, aus seinem Diff gelesen: Code, der personenbezogene Daten oder ein Geheimnis in die Telemetrie schreibt, in ein Log, einen Span, eine Metrik, die Nachricht einer Ausnahme, den Bericht eines Error-Trackers oder den Benutzer oder die Tags einer aufgezeichneten Sitzung, Infrastrukturcode, der einen Datenspeicher öffentlich macht oder seine Verschlüsselung, Backups oder Protokollierung abschaltet, und Migrationen, die Spalten für personenbezogene Daten, Passwörter oder Kartendaten hinzufügen. Jeder Punkt nennt die Prüfung der Datensicherheit, die die Änderung nicht bestehen würde, sobald sie ausgeliefert ist, und Ihre eigenen Datentypen werden an ihren Namenshinweisen erkannt, so wie die Scans sie lesen. Siehe [Produktionsprüfung von Pull Requests](/docs/ai/ai-agent#produktionsprüfung-von-pull-requests).

Was die Datensicherheit weiß, macht diese Punkte schärfer, im Kommentar eines privaten Repositorys und in Code für alle, die sämtliche Funde der Datensicherheit lesen dürfen: wo die Telemetrie des Dienstes in den letzten 7 Tagen dieselbe Art von Daten enthielt - oder, beim Code einer Web- oder Mobil-App, die Sitzungswiedergaben ihrer RUM-Anwendung - die Bereinigungsregel, die sie bei der Aufnahme maskiert, und der Datenspeicher, der eine Ressource ist, mit seiner Sensibilität. Bei einer Migration, nur in einem privaten Repository, nennt der Punkt den Datenspeicher, in dem die Tabelle liegt, was dieser Datenspeicher enthält, ob der Datenspeicher von außen erreichbar oder im Ruhezustand nicht verschlüsselt ist, und die Spalten der Tabelle, in denen bereits dieselbe Art von Daten gefunden wurde. Ein als **Absichtlich öffentlich** markierter Datenspeicher ergibt keinen Punkt dafür, dass er öffentlich ist. Der Kommentar eines öffentlichen Repositorys sagt nur, was der Diff zeigt.

**Vor dem Merge erkannte Lecks** unter **Projekteinstellungen → KI → KI-Ergebnisse** zählt die Lecks, die Prüfungen in Pull Requests erkannt haben, dort behoben oder noch nicht, neben den Problemen, die die Scans nach der Auslieferung des Codes zu denselben Prüfungen geöffnet haben.

## OneUptime AI

Zwei Aktionen an einem Problem bitten OneUptime AI um Hilfe. Beide senden OneUptime AI Titel und Schweregrad des Problems, Name, Art und Region des Datenspeichers, seine Sensibilität und Datentypen, jeden mit seinem Namen - Ihre eigenen Datentypen mit dem Namen, den Sie ihnen gegeben haben -, den Beleg, warum die Prüfung wichtig ist, und die Schritte, die es beheben - nie die Stichproben eines Funds. Bei einem Telemetrieproblem senden sie auch, wo jede Art von Daten gefunden wurde: den Datentyp und das Attribut, den Log-Text oder den Prompt, in dem er steht, nie eine Stichprobe oder einen Datensatz. Beide laufen unter den Schaltern und Grenzen des Projekts für OneUptime AI. Was jede sendet, was sie nie sendet und auf welchem Modell sie läuft, steht unter [OneUptime AI in der Datensicherheit](/docs/data-security/ai).

- **Problem analysieren** oben auf der Seite des Problems lässt OneUptime AI seine Analyse schreiben: ob das Problem echt ist, was es gefährdet, was die Korrektur beeinträchtigen würde und den kürzesten Weg zur Behebung (siehe [Prüfungen und Probleme der Datensicherheit](/docs/data-security/checks-and-issues)). Sie sendet außerdem, wer den Datenspeicher erreichen kann - jede Freigabe und ungefähr, wann sie zuletzt genutzt wurde, und die Dienste, die ihn nutzen -, Kopien seiner Daten in anderen Datenspeichern, seine Sicherheitsfälle, die Reaktionsaktion, die das Problem behebt, das Repository und die Dateien, die den Datenspeicher deklarieren, und wie viele Eigentümer er hat, nie wer sie sind. Die Analyse wird am Problem gespeichert, ihre Einschätzung in der **Zeitachse** des Problems. Weder was gesendet wurde noch die Antwort wird unter **Projekteinstellungen → KI → KI-Aktivität** gespeichert, die jedes Projektmitglied und jeder Betrachter lesen kann: Dieser Eintrag sagt nur, dass der Aufruf erfolgt ist und was er gekostet hat. Wer das Problem lesen kann, kann fragen, und **Mit KI erklären** über die API und den MCP-Server antwortet mit derselben Analyse.
- **Mit KI beheben** bittet OneUptime AI, das Problem in Ihrem Infrastrukturcode zu beheben - Terraform, CloudFormation, Bicep oder Ähnlichem - mit der kleinsten Änderung, die die Prüfung bestehen lässt, und einen Pull Request zu öffnen. Bei einem Telemetrieproblem bittet es stattdessen um eine Änderung am Code des Dienstes, der die Daten schreibt, an jeder Stelle, an der sie gefunden wurden: den Wert weglassen oder ihn maskieren oder hashen, bevor er protokolliert oder an einen Span gehängt wird. Dafür muss das Repository mit dem Infrastrukturcode des Datenspeichers - oder, bei einem Telemetrieproblem, mit dem Code des Dienstes - unter **Code** verbunden sein: Wählen Sie es unter **Repository**, wenn Sie in mehreren anfragen dürfen. Der Pull Request erscheint unter **Code** (siehe [Code](/docs/ai/ai-agent)). Sicherheits-Mitglieder und höher können es anfordern, in einem Repository, das sie unter **Code** ändern dürfen, wie es eine Anfrage an die KI dort verlangt: Eine Sicherheitsrolle liest und ändert von sich aus kein Repository, geben Sie ihrem Team also auch **Read Code Repository** und **Edit Code Repository**. Kann die KI gerade nicht arbeiten - sie ist ausgeschaltet, das Projekt hat kein KI-Guthaben mehr, seine Tageslimits sind erreicht oder kein Runner ist online -, sagt Mit KI beheben, was zu beheben ist, und startet nichts. Bei einem Problem in der Telemetrie eines Dienstes zeigt es zuerst einen Pull Request für jedes Leck des Dienstes, mit dem Ort, an dem es laut seinen Einträgen geschrieben wird - nie einem Wert -, und wo die Daten an mehr als drei Stellen geschrieben werden, fügt es stattdessen einen Schwärzungsschritt mit einem Test hinzu: siehe [Im Code beheben](/docs/data-security/telemetry#im-code-beheben).

OneUptime AI arbeitet außerdem von sich aus an jedem neuen Problem, wie Ihre KI-Regeln es erlauben: siehe [OneUptime AI in der Datensicherheit](/docs/data-security/ai).

### KI fragen

**KI fragen** liest Datensicherheit und handelt darin mit Ihrer Zustimmung. Fragen Sie auf jeder Seite der Datensicherheit, welche Datenspeicher Kartennummern enthalten, was zuerst zu beheben ist oder welche Datenspeicher eine Rolle erreichen könnte, wenn sie abhandenkäme; auf der Seite eines Datenspeichers oder eines Problems liest es zuerst diesen Datensatz. Es liest mit diesen Werkzeugen, die mit Ihren eigenen Berechtigungen laufen:

| Werkzeug | Was es liest |
| --- | --- |
| `query_data_stores` | Die Datenspeicher, die riskantesten zuerst, nach Sensibilität, Datentyp, Exponierung, Anbieter oder Name - oder ein Datenspeicher mit dem, was wo gefunden wurde, wer ihn erreichen kann, und seinen offenen Problemen |
| `query_data_security_issues` | Die Probleme, die riskantesten zuerst, nach Status, Schweregrad, Datenspeicher oder Prüfung - oder ein Problem mit seinem Beleg und der Behebung für seine Cloud |
| `query_data_store_access` | Wer einen Datenspeicher erreichen kann, oder jeder Datenspeicher, den ein Prinzipal erreichen kann |

Sie lesen Datentypen, Orte und Zählungen, nie die Stichproben eines Befunds, ob maskiert oder nicht. Zwei weitere lesen, woran OneUptime AI arbeitet: `query_data_security_proposals` listet, was es vorschlägt, und die Datentypen, die es gefunden hat und nach denen Scans noch nicht suchen, jeweils mit der Art, wie sie belegt wurden, und den Feldern, in denen sie stehen, nie mit einem Wert; `draft_data_security_rule` entwirft aus Ihrem Satz eine Regel und sagt, welche Datenspeicher sie heute trifft. Es speichert nichts.

KI fragen tut, was die Schaltflächen der Datensicherheit tun, jeweils indem es genau die Änderung vornimmt, die seine Schaltfläche vornimmt, als Sie und mit Ihren Berechtigungen:

| Aktion | Was sie tut | Fragt Sie zuerst |
| --- | --- | --- |
| `scrub_data_security_finding` | **Bereinigen** für einen Befund in der Telemetrie: seine geprüfte, enge Bereinigungsregel | In **Vor Aktionen fragen**, und in jedem Modus, wenn etwas liest, was sie verbirgt |
| `judge_data_security_finding` | **Bestätigen**, oder **Nicht sensibel** mit Ihrer Begründung, und dasselbe für ähnliche Befunde | **Nicht sensibel** in jedem Modus; **Bestätigen** in jedem Modus, wenn ein kritisches Problem in Ihrem Projekt jemanden alarmiert |
| `change_data_security_issue` | **Risiko akzeptieren** mit Ihrer Begründung und einem Enddatum, **Kein Problem** mit Ihrer Begründung, **Wieder öffnen** oder **Zuweisen** | **Risiko akzeptieren** und **Kein Problem** in jedem Modus |
| `set_data_store_owners` | Fügt die Eigentümer eines Datenspeichers hinzu oder entfernt sie | In jedem Modus |
| `save_data_security_rule` | Speichert eine aus Ihrem Satz entworfene Residenz-, Eigentümer- oder Beschriftungsregel und wendet eine Eigentümer- oder Beschriftungsregel auf die Datenspeicher an, die sie heute trifft | In jedem Modus |
| `respond_on_data_store` | Eine Reaktionsaktion über die Cloud-Verbindung des Datenspeichers, etwa **Öffentlichen Zugriff sperren** | In jedem Modus |
| `fix_data_security_issue_with_ai` | **Mit KI beheben**: ein Pull Request, den jemand prüft und zusammenführt. Eine bereits laufende Korrektur wird nicht ein zweites Mal gestartet | In **Vor Aktionen fragen** |
| `decide_data_security_proposal` | **Genehmigen** oder **Verwerfen** für einen Vorschlag von OneUptime AI. Ein gefundener Datentyp wird über sein Formular in **Einstellungen → Datentypen** hinzugefügt, hier kann er also nur abgelehnt werden | In jedem Modus |

Jede Aktion zeigt zuerst eine Karte, die in einfachen Worten sagt, was sich ändert, was nicht mehr funktioniert und was es kostet. In **Vor Aktionen fragen** erlauben oder überspringen Sie jede Aktion. In **Automatisch ausführen** warten die oben genannten Aktionen, die in jedem Modus fragen, weiterhin auf Sie: Sie ändern, wer Ihre Daten erreichen kann, lassen einen Befund oder ein Problem nicht mehr zählen, ändern, wer über einen Datenspeicher informiert wird, oder ließen OneUptime AI seinen eigenen Vorschlag genehmigen. Namen von Datenspeichern, Orte von Befunden und Belege stammen aus Ihren Clouds und von jedem, der in sie schreibt, daher handelt KI fragen nie, weil ein solcher Text es verlangt, und jede Aktion wird beim Ausführen erneut mit Ihren Berechtigungen geprüft.

## Eine Exponierung schließen

Zwei Änderungen schließen die Exponierung eines Cloud-Datenspeichers, jede über die Cloud-Verbindung des Datenspeichers, an der **Datensicherheitsreaktion** eingeschaltet ist (siehe [Datensicherheit einrichten](/docs/data-security/setup#datensicherheit-eine-exponierung-schließen-lassen)), und sechs weitere schalten eine Einstellung ein, die einen Datenspeicher schützt, nur aus seinem Problem:

- **Öffentlichen Zugriff sperren**, an einem S3-Bucket, einem Azure-Speicherkonto oder einem Cloud-Storage-Bucket.
- **Freigabe widerrufen**, an einem RDS-Snapshot oder an den geteilten manuellen Snapshots einer RDS-Datenbank, eines Aurora-Clusters oder eines DocumentDB-Clusters.
- **Versionierung einschalten**, **Vorläufiges Löschen einschalten**, **Objekt-ACLs ausschalten**, **Einheitlichen Zugriff einschalten**, **Sichere Übertragung vorschreiben** und **Point-in-Time-Wiederherstellung einschalten**, an den Datenspeichern, die [Hier beheben](/docs/data-security/checks-and-issues#hier-beheben) auflistet.

Eine Person führt eine davon aus einem offenen Problem aus, das sie behebt, mit **Hier beheben** (siehe [Prüfungen und Probleme der Datensicherheit](/docs/data-security/checks-and-issues#hier-beheben)). Ein Playbook von Security Operations führt sie als Schritte der Kategorie **Eindämmen** aus, **Öffentlichen Zugriff auf Datenspeicher sperren** und **Freigabe von Datenspeichern widerrufen**: an jedem Datenspeicher, um den es im Fall geht, höchstens 10, jeder ein Schritt, bei dem **Genehmigung erforderlich** zu Beginn eingeschaltet ist. Ein als **Absichtlich öffentlich** markierter Datenspeicher wird nie gesperrt. So oder so sagt die Zeitachse des Datenspeichers, was getan wurde, und der Datenspeicher wird sofort erneut geprüft, sodass das Problem behoben wird, sobald die Änderung gegriffen hat.

Die Playbook-Vorlage **Eine Datenpanne schließen** beantwortet die Fälle, die Datensicherheit eröffnet: Sie schickt den Eigentümern des Datenspeichers eine E-Mail, sperrt den öffentlichen Zugriff und widerruft die Freigabe, sobald ein Mensch den jeweiligen Schritt genehmigt, und fügt dem Fall die Checkliste der Reaktion als Aufgaben hinzu - wer die Daten gelesen hat, während sie exponiert waren, ob es eine meldepflichtige Datenpanne ist, welche Geheimnisse zu rotieren sind und was beim Schließen des Falls festzuhalten ist. Fügen Sie sie über **Aus Vorlage erstellen** bei den Playbooks des Projekts hinzu. Die Karte **War es eine Datenschutzverletzung?** des Falls beantwortet jede dieser Aufgaben (siehe [War es eine Datenschutzverletzung?](#war-es-eine-datenschutzverletzung)).

## API, Terraform und MCP

Alles, was Datensicherheit aufbewahrt, ist ein Datensatz der OneUptime-API, gelesen mit denselben Berechtigungen wie im Dashboard (siehe die [API-Referenz](/docs/api-reference/api-reference)):

| Datensätze | API-Pfad |
| --- | --- |
| Datenspeicher, ihre Zeitachsen, ihre Funde, wer sie erreichen kann und jede Identität, die das tut | `/data-store`, `/data-store-feed`, `/data-store-finding`, `/data-store-access`, `/data-security-identity` |
| Probleme, ihre Zeitachsen, ihre verknüpften Pull Requests und Datenflüsse | `/data-security-issue`, `/data-security-issue-feed`, `/data-security-issue-pull-request`, `/data-security-flow` |
| Scans | `/data-security-scan` |
| Benutzerdefinierte Datentypen, Prüfungseinstellungen, Compliance-Einstellungen und Residenzregeln | `/data-security-custom-data-type`, `/data-security-check-setting`, `/data-security-compliance-setting`, `/data-security-residency-rule` |
| Die Einstellungen des Projekts | `/data-security-setting` |
| Eigentümer, Eigentümerregeln und Beschriftungsregeln | `/data-store-owner-user`, `/data-store-owner-team`, `/data-store-owner-rule`, `/data-store-label-rule` |
| Was OneUptime AI für ein Problem vorschlägt, und warum sie bei einem gehandelt hat oder nicht | `/data-security-ai-proposal`, `/data-security-ai-decision` |

Einige Antworten werden auf Anfrage berechnet, statt gespeichert zu werden. Jede ist ein `POST`. Ein API-Schlüssel bekommt, was seine Berechtigungen und Beschriftungen ihn lesen lassen. Was eine Person erfordert, etwa eine von OneUptime AI vorgeschlagene Änderung zu genehmigen, lehnt einen API-Schlüssel ab und sagt das.

| Pfad | Was er tut | Wer ihn aufrufen kann |
| --- | --- | --- |
| `/data-security/overview` | Die Zahlen der Übersicht: Datenspeicher nach Sensibilität und Kategorie, offene Probleme nach Schweregrad, die riskantesten Probleme und die Probleme der letzten 30 Tage | Eine Person oder ein API-Schlüssel |
| `/data-security/compliance` | Bewertung und Anforderungen jedes Rahmenwerks | Eine Person oder ein API-Schlüssel |
| `/data-security/resource-scope` | Die Datenspeicher einer Ressource - eines Kubernetes-Clusters, eines Docker- oder Podman-Hosts, einer Datenbank, eines Dienstes oder einer Cloud-Ressource - und welcher Ressource sie bei den Compliance-Schaltern folgen | Eine Person oder ein API-Schlüssel |
| `/data-security/resource-compliance` | Die Rahmenwerke einer Ressource: ihre Bewertungen für die Datenspeicher der Ressource und was für sie ausgeschaltet ist | Eine Person oder ein API-Schlüssel |
| `/data-security/record-of-processing` | Das GDPR-Verzeichnis von Verarbeitungstätigkeiten, eine Zeile für jeden Datenspeicher, der personenbezogene Daten enthält. Ein Datenspeicher, den OneUptime für Ihre Sicherheit führt, hat ein Objekt `declared`: seinen eigenen Zweck und seine eigene Aufbewahrung, und wer ihn lesen darf | Eine Person oder ein API-Schlüssel |
| `/data-store/<id>/declared` | Was das Verzeichnis über einen Datenspeicher sagt, den OneUptime für Ihre Sicherheit führt: was er enthält, warum, wie lange und wer ihn lesen darf | Eine Person oder ein API-Schlüssel |
| `/data-store/<id>/scan-now` | **Jetzt scannen**: nimmt sofort Stichproben vom Inhalt des Datenspeichers | Eine Person oder ein API-Schlüssel |
| `/data-store/<id>/check-now` | **Jetzt prüfen**: liest die Konfiguration des Datenspeichers erneut und führt seine Prüfungen aus | Eine Person oder ein API-Schlüssel |
| `/data-store-finding/<id>/scrub` | **Bereinigen** an einem Telemetrie-Fund | Eine Person |
| `/data-store-finding/<id>/drop-metric-impact` | Was **Diese Metrik verwerfen** an einem Fund im Namen einer Metrik verwerfen würde: wie viele Metriken, und die Monitore, Dashboards, SLOs und Aufzeichnungsregeln, die sie lesen | Eine Person oder ein API-Schlüssel |
| `/data-store-finding/<id>/drop-metric` | **Diese Metrik verwerfen**: eine Metrik-Pipeline-Regel, die die neuen Datenpunkte dieser Metriken des Dienstes endgültig verwirft. Sie nimmt `{"confirmDataLoss": true}` entgegen | Eine Person |
| `/data-security-issue/<id>/explain` | **Mit KI erklären**: die Analyse eines Problems durch OneUptime AI, wie **Problem analysieren** sie schreibt. Sie liefert die am Problem gespeicherte Analyse, wenn sich nichts geändert hat, worauf sie beruht, und schreibt sonst eine neue; `{"force": true}` schreibt eine neue, wie **Erneut analysieren** | Eine Person |
| `/data-security-issue/<id>/analysis` | Die am Problem gespeicherte Analyse, so wie Sie sie lesen dürfen. Sie fragt OneUptime AI nie | Eine Person oder ein API-Schlüssel |
| `/data-security-issue/<id>/fix-with-ai` | **Mit KI beheben** an einem Problem | Eine Person |
| `/data-store/<id>/response-actions` | Welche Reaktionsaktionen am Datenspeicher jetzt möglich sind, und warum nicht | Eine Person oder ein API-Schlüssel |
| `/data-store/<id>/respond` | Eine Reaktionsaktion am Datenspeicher, etwa **Öffentlichen Zugriff sperren** oder **Versionierung einschalten**, mit dem Problem, aus dem sie ausgeführt wurde | Eine Person |
| `/data-security-ai-proposal/<id>/approve` | **Genehmigen** für eine Änderung, die OneUptime AI vorschlägt, und die damit mit Ihren eigenen Berechtigungen vorgenommen wird. Es nimmt den `expectedPlanFingerprint` des Vorschlags, der Ihnen gezeigt wurde, und lehnt einen ab, der sich seitdem geändert hat | Eine Person |
| `/data-security-ai-proposal/<id>/dismiss` | **Vorschlag verwerfen**, mit `{"reason": "..."}`, das in die Zeitachse des Problems kommt | Eine Person |
| `/data-security-ai-proposal/<id>/undo` | **Rückgängig** für eine Änderung, die OneUptime AI vorgenommen hat: Sie wird zurückgenommen, und der Datenspeicher wird erneut geprüft | Eine Person |
| `/security-case/<id>/exposure-assessment` | Die Bewertung der Exponierung eines Sicherheitsfalls, so wie Sie sie lesen dürfen: was einfacher Code aus dem Datenspeicher ermittelt, um den es geht, und die Ausarbeitung von OneUptime AI | Eine Person oder ein API-Schlüssel |
| `/security-case/<id>/exposure-assessment/assess` | **Diese Exponierung bewerten**: startet die Bewertung des Falls, für den Datenspeicher, den `{"dataStoreId": "..."}` nennt, wenn es im Fall um mehr als einen geht | Eine Person |
| `/security-case/<id>/exposure-assessment/draft` | **Mit OneUptime AI entwerfen**: OneUptime AI formuliert jeden Teil aus, den keine Person bearbeitet hat. Es wird nichts gesendet | Eine Person |
| `/security-case/<id>/exposure-assessment/edit` | Ein Teil in den eigenen Worten einer Person, etwa `{"part": "regulatorNotice", "markdown": "..."}`, der nie neu entworfen wird | Eine Person |
| `/security-case/<id>/exposure-assessment/people` | Wo die Betroffenen leben, etwa `{"places": ["EEA", "GB"]}`; eine leere Liste nimmt die Antwort zurück | Eine Person |
| `/security-case/<id>/exposure-assessment/held-for` | Ob Ihre Organisation die Daten für eine andere Organisation aufbewahrt, `{"forAnother": true}` oder `false`; `null` nimmt die Antwort zurück | Eine Person |

Der [Terraform-Provider](/docs/terraform/index) hat eine Ressource für jede Art von Datensatz, die Sie erstellen - Datenspeicher, die Sie selbst hinzufügen, benutzerdefinierte Datentypen, Prüfungseinstellungen, Compliance-Einstellungen, Residenzregeln, Eigentümer- und Beschriftungsregeln -, benannt nach dem Datensatz, etwa `oneuptime_residency_rule`.

Der [MCP-Server](/docs/ai/mcp-server) hat Tools zum Anlegen, Abrufen, Auflisten, Aktualisieren, Löschen und Zählen für diese Datensätze: Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Custom Data Type, Check Setting, Compliance Setting, Residency Rule und Data Security Setting. Ein KI-Assistent kann dann mit Ihren Berechtigungen fragen, welche Datenspeicher Kartennummern enthalten oder was an einem Bucket offen ist. Er hat außerdem [die Aktionen von KI fragen](#ki-fragen), je ein Aufruf, und jede nimmt genau die Änderung vor, die ihre Schaltfläche vornimmt, als Sie. Der MCP-Server kann niemandem eine Karte zeigen, daher wird eine Aktion, bei der KI fragen in jedem Modus fragt, dort abgelehnt: Die Antwort sagt, warum, und nennt die Seite in OneUptime, auf der Sie die Änderung vornehmen. Ebenso wird ein Schreibvorgang an einem dieser Datensätze abgelehnt, der dieselbe Änderung vornimmt, etwa wenn der `status` eines Problems über `update_data_security_issue` auf `Accepted` gesetzt, ein Datentyp ausgeschaltet oder eine Stelle aus den Scans eines Datenspeichers ausgenommen wird; jedes andere Feld ändert sich wie bisher.

## Nächste Schritte

:::cards
- [Sicherheitsfälle und Playbooks (SOAR)](/docs/telemetry/security-cases): Die Fälle bearbeiten, die Datensicherheit eröffnet.
- [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules): Wie Regeln passen und wann sie laufen.
- [Workflow-Auslöser](/docs/workflows/triggers): Einen Workflow ausführen, wenn sich ein Problem öffnet oder ein Datenspeicher gefunden wird.
- [Prüfungen und Probleme der Datensicherheit](/docs/data-security/checks-and-issues): Was jedes Problem bedeutet und wie Sie es beheben.
:::
