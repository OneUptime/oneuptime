# Ingestion-Budgets

Ein Ingestion-Budget begrenzt, wie viel Telemetrie ein Projekt an einem Tag sendet, damit ein lauter Dienst oder eine außer Kontrolle geratene Protokollschleife Ihren Speicher nicht füllen kann. Der Instanzadministrator legt für jedes Signal ein Tagesbudget fest, für alle Projekte oder für ein einzelnes Projekt, und wer einen Ingestion-Schlüssel bearbeiten darf, kann dem Schlüssel ein kleineres eigenes Budget geben. Jedes Budget kann zusätzlich ein Ratenlimit pro Sekunde haben.

:::cards
- [Wie Budgets funktionieren](#wie-budgets-funktionieren): Drei Ebenen, gezählt, während Telemetrie eintrifft.
- [Die Standardbudgets aller Projekte festlegen](#die-standardbudgets-aller-projekte-festlegen): In den Einstellungen des Admin Dashboards.
- [Einem Ingestion-Schlüssel ein eigenes Budget geben](#einem-ingestion-schlüssel-ein-eigenes-budget-geben): Ein Anteil am Budget des Projekts.
- [Einem Team oder einer Beschriftung ein eigenes Budget geben](#einem-team-oder-einer-beschriftung-ein-eigenes-budget-geben): Für die Dienste, Hosts und anderen Ressourcen, die dem Team gehören oder die Beschriftung tragen.
- [Warnungen für ein Budget einrichten](#warnungen-für-ein-budget-einrichten): Bevor es aufgebraucht ist, und wenn es so weit ist.
:::

## Wie Budgets funktionieren

Telemetrie wird beim Eintreffen angerechnet: auf das Budget ihres Projekts für ihr Signal und, wenn ihr Ingestion-Schlüssel eines hat, auf das des Schlüssels. Sobald ein Tagesbudget aufgebraucht ist, wird dieses Signal abgelehnt, bis das Budget zurückgesetzt wird.

```mermaid title="Was OneUptime prüft, bevor es Telemetrie speichert"
flowchart TB
    request["Telemetrie kommt mit<br/>Ingestion-Schlüssel an"] --> budget{"Heutiges Budget<br/>aufgebraucht?"}
    budget -->|"Ja"| refused["Abgelehnt mit 403<br/>bis zum Zurücksetzen"]
    budget -->|"Nein"| rate{"Schneller als<br/>das Ratenlimit?"}
    rate -->|"Ja"| throttled["Abgelehnt mit 429:<br/>Der Sender versucht<br/>es erneut"]
    rate -->|"Nein"| counted["Gezählt, dann<br/>gespeichert"]
```

- **Drei Ebenen.** Der Standard der Instanz gilt für jedes Projekt. Der Instanzadministrator kann einem Projekt stattdessen ein eigenes Budget geben oder gar kein Limit. Das Budget eines Schlüssels unterteilt nur das seines Projekts: Es kann kleiner sein, nie größer.
- **Fünf Signale.** Protokolle, Traces, Metriken, Profile und Sicherheitsereignisse haben jeweils ein eigenes Budget. Sitzungswiedergaben haben eigene Limits: siehe [Sitzungswiedergabe](/docs/telemetry/session-replay).
- **Optionales Gesamtbudget.** Ein Instanzadministrator kann unter **Standard-Gesamtbudget** oder **Gesamtbudget für dieses Projekt** ein gemeinsames Tagesbudget und Ratenlimit für alle Signale zusammen festlegen (angezeigt als Zeile **Alle Signale** und veröffentlicht unter `signal` `total`).
- **Signalaufteilung durch Projektadministratoren.** Projektinhaber und Projektadministratoren können einzelne Signale innerhalb des Projekttagesbudgets unter **Signalbudgets** auf der Nutzungsseite begrenzen, damit ein lautes Signal nicht das gesamte Budget verbraucht.
- **Bytes werden so gezählt, wie sie gespeichert werden.** Ein Budget zählt die Zeilen, in denen Telemetrie gespeichert wird, bevor ClickHouse sie komprimiert, wie es auch die [Telemetrie-Nutzung](/docs/telemetry/usage) und die Abrechnung tun. In einer Anfrage stehen die Attribute eines Dienstes oder eines Hosts einmal für alle seine Datensätze; gespeichert wiederholt jede Zeile sie. Eine Anfrage kann daher ein Vielfaches ihrer eigenen Größe zählen, und sie zu komprimieren, ändert nichts. Bis ihre Zeilen gespeichert sind, zählt sie ihre eigene Größe, dekomprimiert. Ein GB sind 1024³ Bytes und ein MB 1024² Bytes.
- **Was nicht gespeichert wird, zählt nicht.** Was ein [Drop-Filter](/docs/telemetry/drop-filters-and-scrub-rules) entfernt, belastet das Budget nicht mehr, sobald die Anfrage verarbeitet ist. Ein Ratenlimit zählt eine Anfrage so, wie sie ankommt, gleich, was davon gespeichert wird.
- **Die letzte Anfrage wird vollständig gespeichert.** Eine Anfrage, die eintrifft, solange ein Budget noch Platz hat, wird ganz gespeichert, daher kann ein aufgebrauchtes Budget etwas über 100% zeigen.
- **Nichts wird begrenzt, bevor ein Budget festgelegt ist.** Jede Installation startet ohne Budgets, und ein Projekt ohne Budget wird gar nicht gezählt.
- **Änderungen erreichen jeden Server innerhalb einer Minute.**
- **Telemetrie wird angenommen, wenn sie nicht gezählt werden kann.** Die Budgets werden in Valkey gezählt. Solange Valkey nicht erreichbar ist, speichert OneUptime Telemetrie, ohne sie zu zählen, statt sie abzulehnen, und die Budgetseiten weisen darauf hin.

## Bevor Sie beginnen

- **Für die Budgets der Instanz und eines Projekts das Admin Dashboard.** Auf einer selbst gehosteten Installation legt nur der Instanzadministrator sie fest. Die Projektinhaber und Projektadministratoren eines Projekts sehen seine Budgets, können sie aber nicht ändern.
- **Für das eigene Budget eines Schlüssels eine Rolle, die Ingestion-Schlüssel bearbeiten darf.** Projektinhaber oder Projektadministrator, oder eine eigene Rolle mit der Berechtigung Edit Ingestion Key.
- **Für das Budget eines Teams oder einer Beschriftung: Projektinhaber oder Projektadministrator.**
- **Um die Budgets zu sehen, eine Rolle, die die Nutzung des Projekts sieht.** Die Rollen, die die Seite [Telemetrie-Nutzung](/docs/telemetry/usage) sehen, sehen dort auch die Budgets des Projekts.

## Die Standardbudgets aller Projekte festlegen

:::steps
### Ingestion-Budgets öffnen

Gehen Sie im Admin Dashboard zu **Einstellungen → Server → Ingestion-Budgets**. **Server** ist im Seitenmenü anfangs eingeklappt: Klicken Sie darauf, um es zu öffnen.

### Die Tagesbudgets festlegen

Klicken Sie auf der Karte **Standard-Tagesbudgets** auf **Standard-Tagesbudgets bearbeiten**, geben Sie für jedes zu begrenzende Signal eine Anzahl GB ein, etwa unter **Protokolle (GB pro Tag)**, und klicken Sie auf **Änderungen speichern**. Lassen Sie ein Signal für kein Limit leer.

Um eine Zahl zu wählen, sehen Sie sich im Admin Dashboard unter [Telemetrie-Nutzung](/docs/telemetry/usage) einen Tag an, an dem das Projekt viel gesendet hat: Dort werden dieselben Bytes gezählt.

### Die Ratenlimits festlegen, wenn Sie sie brauchen

Klicken Sie auf der Karte **Standard-Ratenlimits** auf **Standard-Ratenlimits bearbeiten** und geben Sie für ein Signal eine Anzahl MB pro Sekunde ein, etwa unter **Protokolle (MB pro Sekunde)**. Ein Ratenlimit verhindert, dass ein einzelner Schub das Budget eines Tages in Minuten aufbraucht.
:::

Die Karte **Warnung und Zurücksetzen** enthält die Warnschwelle und die Uhrzeit, zu der der Budgettag zurückgesetzt wird: siehe [Die Warnung und das Zurücksetzen](#die-warnung-und-das-zurücksetzen).

## Die Budgets eines Projekts festlegen

:::steps
### Das Projekt öffnen

Gehen Sie im Admin Dashboard zu **Projekte**, klicken Sie auf das Projekt und dann in seinem Seitenmenü auf **Ingestion-Budgets**. Die Seite öffnet mit dem, was das Projekt heute von seinen Budgets verbraucht hat.

### Seine Tagesbudgets festlegen

Klicken Sie auf der Karte **Tagesbudgets für dieses Projekt** auf **Tagesbudgets bearbeiten**. Geben Sie für ein Signal anstelle des Standards der Instanz eine Anzahl GB ein, oder 0 für gar kein Limit. Lassen Sie ein Signal leer, um den Standard der Instanz zu behalten.

### Seine Ratenlimits festlegen

Klicken Sie auf der Karte **Ratenlimits für dieses Projekt** auf **Ratenlimits bearbeiten** und legen Sie sie auf dieselbe Weise fest: eine Anzahl MB pro Sekunde, 0 für kein Limit oder leer für den Standard der Instanz.
:::

Die Mitglieder des Projekts sehen diese Budgets auf ihrer Seite [Telemetrie-Nutzung](/docs/telemetry/usage), nur lesend.

## Einem Ingestion-Schlüssel ein eigenes Budget geben

Das Budget eines Schlüssels ist ein Anteil am Budget seines Projekts: Ein Sender, der seinen eigenen Schlüssel flutet, stoppt am Budget des Schlüssels, während die anderen Schlüssel des Projekts weiter senden.

:::steps
### Den Schlüssel öffnen

Gehen Sie zu **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel** und klicken Sie auf den Schlüssel. **Telemetrie & APM** ist im Seitenmenü anfangs eingeklappt: Klicken Sie darauf, um es zu öffnen.

### Seine Budgets festlegen

Klicken Sie auf der Karte **Ingestion-Budgets** auf **Ingestion-Budgets bearbeiten**. Geben Sie im Schritt **Tagesbudgets** für jedes zu begrenzende Signal eine Anzahl GB pro Tag ein und im Schritt **Ratenlimits** eine Anzahl MB pro Sekunde. Lassen Sie ein Signal leer, damit der Schlüssel dafür kein eigenes Budget hat.

### Die Budgets speichern

Klicken Sie auf **Änderungen speichern**. Das Budget eines Schlüssels kann nicht höher sein als das seines Projekts: OneUptime lehnt es ab und nennt den höchstmöglichen Wert.
:::

- **Beide Budgets zählen.** Mit dem Schlüssel gesendete Telemetrie wird auf das Budget des Schlüssels und auf das des Projekts angerechnet, und das zuerst aufgebrauchte lehnt sie ab.
- **Ein gesenktes Projektbudget gilt auch für den Schlüssel.** Wird das Budget des Projekts unter das eines Schlüssels gesenkt, gilt für den Schlüssel das des Projekts.

## Einem Team oder einer Beschriftung ein eigenes Budget geben

Auch das Budget eines Teams oder einer Beschriftung ist ein Anteil am Budget seines Projekts, für die Dienste, Hosts, Cluster und anderen Ressourcen, die dem Team gehören oder die Beschriftung tragen: Der außer Kontrolle geratene Dienst oder Host eines Teams stoppt am Budget seines Teams, während der Rest des Projekts weiter sendet, selbst über denselben Collector und denselben Ingestion-Schlüssel.

:::steps
### Die Seite Nutzung öffnen

Gehen Sie zu **Projekteinstellungen → Telemetrie & APM → Nutzung**, und öffnen Sie **Weitere Einstellungen** am Ende der Seite.

### Das Budget hinzufügen

Klicken Sie auf der Karte **Team- und Beschriftungsbudgets** auf **Budget erstellen**. Wählen Sie unter **Team oder Beschriftung** das Team oder die Beschriftung, und geben Sie unter **Protokolle (GB pro Tag)** eine Anzahl GB pro Tag ein. Die anderen Signale stehen unter **Weitere Felder**. Lassen Sie ein Signal leer, damit es kein eigenes Budget hat.

### Das Budget speichern

Klicken Sie auf **Budget erstellen**. Das Budget eines Teams oder einer Beschriftung kann nicht höher sein als das seines Projekts: OneUptime lehnt es ab und nennt den höchstmöglichen Wert.
:::

- **Was es zählt.** Die Protokolle, Traces, Metriken und Profile jedes Dienstes, Hosts, Clusters und jeder anderen Ressource, die dem Team gehören oder die Beschriftung tragen, ob sie über OpenTelemetry (OTLP) gesendet werden oder, bei Protokollen, von Fluent Bit, Fluentd oder Syslog, einschließlich des Syslogs, das Netzwerkgeräte an eine Sonde senden. Sicherheitsereignisse zählen nur gegen die Budgets des Projekts und des Schlüssels.
- **Wem eine Ressource gehört.** Ein Dienst, ein Host oder eine andere Ressource zählt zu einem Team, wenn das Team zu ihren Eigentümern gehört, und zu einer Beschriftung, wenn sie die Beschriftung trägt: dieselben Eigentümer und Beschriftungen, die entscheiden, wer ihre Telemetrie lesen darf. Eine Änderung daran zählt innerhalb einer Minute.
- **Ist es aufgebraucht, wird die Telemetrie verworfen.** Ihre Telemetrie dieses Signals wird bis zum Zurücksetzen verworfen, und der Sender erfährt nichts davon: Er hat seine Antwort schon beim Eintreffen der Telemetrie erhalten. Was verworfen wird, zählt nicht mehr gegen das Budget des Projekts oder des Schlüssels.
- **Wer benachrichtigt wird.** Die Projektinhaber erhalten eine E-Mail, wenn das Budget die Warnschwelle überschreitet und wenn es aufgebraucht ist.
- **Nur ein Tagesbudget.** Ein Team oder eine Beschriftung hat kein Ratenlimit.
- **Jedes Budget zählt.** Die Telemetrie eines Dienstes zählt gegen die Budgets seiner Teams und seiner Beschriftungen sowie des Schlüssels und des Projekts, und was zuerst aufgebraucht ist, stoppt sie. Wird das Budget des Projekts unter das eines Teams oder einer Beschriftung gesenkt, gilt das des Projekts.

## Was Sender sehen

| Wann | Über HTTP | Über OTLP/gRPC | Was der Sender tut |
| --- | --- | --- | --- |
| Ein Tagesbudget ist aufgebraucht | `403` | `RESOURCE_EXHAUSTED` | Verwirft den Batch: Ein erneuter Versuch hilft vor dem Zurücksetzen nicht |
| Ein Ratenlimit ist überschritten | `429` mit `Retry-After` | `RESOURCE_EXHAUSTED` mit einer Wartezeit bis zum erneuten Versuch | Sendet den Batch nach der Wartezeit erneut |

Jede Ablehnung nennt den Grund. Über OTLP/HTTP ist ihr Body ein `google.rpc.Status`, in protobuf oder JSON, je nachdem, wie die Anfrage gesendet wurde, daher zeigt das Protokoll des Senders einen Grund wie:

```text
This project's daily logs ingestion budget of 10 GB is used up, so OneUptime is not storing logs from this project until the budget resets at 2026-11-10 00:00 UTC.
```

- **Andere HTTP-Sender erhalten JSON.** Fluent Bit, Fluentd, Syslog und die anderen HTTP-Endpunkte erhalten `error`, `message` und `resetsAt`, bei einem Ratenlimit zusätzlich `retryAfterSeconds`.
- **Bei MQTT, Cloud-Streams und Sonden erfährt der Sender nichts.** Telemetrie, die über MQTT oder aus dem Stream eines Cloud-Anbieters eintrifft, wird verworfen, sobald ihr Budget aufgebraucht ist, und ebenso das Syslog, das Netzwerkgeräte an eine Sonde senden: Die Protokolle jedes Geräts zählen gegen das Budget seines eigenen Projekts. Für sie gilt kein Ratenlimit: Sie könnte nicht erneut gesendet werden.
- **Die Dienste eines Teams oder einer Beschriftung ebenso wenig.** Sobald das Budget eines Teams oder einer Beschriftung aufgebraucht ist, wird ihre Telemetrie angenommen und dann verworfen: siehe [Einem Team oder einer Beschriftung ein eigenes Budget geben](#einem-team-oder-einer-beschriftung-ein-eigenes-budget-geben).
- **Ablehnungen werden gezählt.** Was ein aufgebrauchtes Budget ablehnt oder verwirft, wird als verworfen gezählt, und jede Anfrage, die ein Ratenlimit ablehnt, als gedrosselt: siehe [Die heutige Nutzung und Verwerfungen ansehen](#die-heutige-nutzung-und-verwerfungen-ansehen).

## Die Warnung und das Zurücksetzen

- **Die Warnung.** Überschreitet ein Tagesbudget die Warnschwelle, 80%, sofern der Instanzadministrator sie nicht ändert, erhalten die Projektinhaber eine E-Mail, und die Explorer zeigen über den Daten dieses Signals ein Banner. Eine weitere E-Mail erhalten sie, wenn das Budget aufgebraucht ist. Jedes Budget sendet jede E-Mail höchstens einmal am Tag.
- **Das Zurücksetzen.** Jeder Budgettag beginnt um 00:00 UTC neu, sofern der Instanzadministrator das nicht ändert. Auf der Karte **Warnung und Zurücksetzen** werden **Warnschwelle (%)**, von 1 bis 99, **Rücksetzzeit**, als HH:MM, und **Zeitzone der Rücksetzzeit** festgelegt: Klicken Sie auf **Warnung und Zurücksetzen bearbeiten**.
- **Sommerzeit.** Das Zurücksetzen folgt der Uhr der Zeitzone, daher ist der Budgettag, an dem die Uhren umgestellt werden, eine Stunde kürzer oder länger. Eine Rücksetzzeit, die bei der Umstellung übersprungen wird, tritt entsprechend lange nach dem Sprung ein.
- **Ein geändertes Zurücksetzen startet einen neuen Tag.** Eine Änderung der Rücksetzzeit oder der Zeitzone startet sofort einen neuen Budgettag, an dem noch nichts gezählt ist.

## Die heutige Nutzung und Verwerfungen ansehen

Gehen Sie zu **Projekteinstellungen → Telemetrie & APM → Nutzung**. Solange für das Projekt ein Budget oder ein Ratenlimit festgelegt ist, öffnet die Seite mit der Karte **Ingestion-Budgets**, die Schlüssel mit eigenen Budgets stehen auf der Karte **Budgets der Ingestion-Schlüssel**, und die Teams und Beschriftungen mit eigenen Budgets auf der Karte **Team- und Beschriftungsbudgets heute**:

| Spalte | Was sie zeigt |
| --- | --- |
| **Signal** | Das Signal, für das die Zeile gilt. |
| **Heute verbraucht** | Was seit Beginn des Budgettags gezählt wurde, und sein Anteil am Budget. |
| **Tagesbudget** | Das geltende Budget und wo es festgelegt wurde: **Standard der Instanz**, **Für dieses Projekt festgelegt**, **Für diesen Schlüssel festgelegt**, **Für dieses Team festgelegt** oder **Für diese Beschriftung festgelegt**. |
| **Ratenlimit** | Das geltende Ratenlimit. |
| **Verworfen** | Was abgelehnt oder verworfen wurde, weil das Budget aufgebraucht war. |
| **Gedrosselt** | Wie viele Anfragen das Ratenlimit abgelehnt hat. |
| **Status** | **Im Budget**, **Warnschwelle überschritten** oder **Aufgebraucht**, **Kein Tagesbudget** für ein Signal mit nur einem Ratenlimit und **Unbekannt**, solange die Zählungen nicht lesbar sind. |

- **Auf der Seite eines Schlüssels** zeigt die Karte **Heutige Budgetnutzung**, was der Schlüssel von seinen eigenen Budgets verbraucht hat.
- **In den Explorern** zeigt ein Banner über den Daten von Protokollen, Traces, Metriken, Profilen und Sicherheitsereignissen an, wenn das Budget dieses Signals seine Warnschwelle überschritten hat oder aufgebraucht ist oder das eines Schlüssels, eines Teams oder einer Beschriftung aufgebraucht ist, mit **Budgets ansehen**, um die Seite Nutzung zu öffnen.
- **Im Admin Dashboard** zeigt die Seite **Ingestion-Budgets** eines Projekts dieselben Zahlen.

## Warnungen für ein Budget einrichten

Alle 5 Minuten schreibt OneUptime die Tageszahlen jedes Budgets als Metriken des Projekts, und ein [Metriken-Monitor](/docs/monitor/metrics-monitor) alarmiert darauf wie auf jede andere Metrik:

| Metrik | Einheit | Was sie enthält |
| --- | --- | --- |
| `oneuptime.telemetry.budget.used.bytes` | `By` | Die Bytes, die seit Beginn des Budgettags auf das Tagesbudget angerechnet wurden. |
| `oneuptime.telemetry.budget.used.percent` | `%` | Dasselbe als Prozentsatz des Tagesbudgets. Ab 100 wird das Signal bis zum Zurücksetzen abgelehnt. |
| `oneuptime.telemetry.budget.dropped.bytes` | `By` | Die Bytes, die seit Beginn des Budgettags abgelehnt oder verworfen wurden, weil das Budget aufgebraucht war. |
| `oneuptime.telemetry.budget.throttled.requests` | `{request}` | Die Anfragen, die das Ratenlimit seit Beginn des Budgettags abgelehnt hat. |

Jeder Punkt trägt diese Attribute:

| Attribut | Wert |
| --- | --- |
| `projectId` | Die ID des Projekts. |
| `signal` | `logs`, `traces`, `metrics`, `profiles` oder `security-events`. |
| `scope` | `project`, `ingestion-key` beim eigenen Budget eines Schlüssels, oder `team` oder `label` beim Budget eines Teams oder einer Beschriftung. |
| `ingestionKeyId` | Die ID des Schlüssels, beim eigenen Budget eines Schlüssels. |
| `ingestionKeyName` | Der Name des Schlüssels, als der Punkt geschrieben wurde, beim eigenen Budget eines Schlüssels. |
| `teamId` | Die ID des Teams, beim Budget eines Teams. |
| `teamName` | Der Name des Teams, als der Punkt geschrieben wurde, beim Budget eines Teams. |
| `labelId` | Die ID der Beschriftung, beim Budget einer Beschriftung. |
| `labelName` | Der Name der Beschriftung, als der Punkt geschrieben wurde, beim Budget einer Beschriftung. |

Um bei 90% des Protokollbudgets des Projekts benachrichtigt zu werden, erstellen Sie einen Metriken-Monitor auf `oneuptime.telemetry.budget.used.percent`, gefiltert nach `signal` `logs` und `scope` `project`, der alarmiert, wenn das Maximum über 90 liegt:

- **Mit dem Maximum aggregieren.** Jede Zahl steigt während eines Budgettags nur an.
- **Ein Zeitfenster von 15 Minuten oder mehr verwenden.** Alle 5 Minuten wird ein Punkt geschrieben, und ein Zeitfenster ohne Punkt löst die Warnung auf.
- **Mit Lücken rechnen, nicht mit Nullen.** Für eine Zahl, die 0 ist, wird nichts geschrieben, ebenso wenig, solange die Zählungen nicht lesbar sind.
- **Sie kosten nichts.** Diese Metriken werden auf kein Budget angerechnet und nicht als Telemetrie-Nutzung gezählt, und sie werden so lange aufbewahrt wie Monitor-Metriken: 30 Tage, sofern der Instanzadministrator das nicht ändert. Metriknamen, die mit `oneuptime.telemetry.budget.` beginnen, sind ihnen vorbehalten: Metriken, die Ihre Anwendungen unter einem solchen Namen senden, werden verworfen.

## Fehlerbehebung

:::details Ein Collector protokolliert 403 für seine Exporte
Das Tagesbudget des Projekts oder des Schlüssels für dieses Signal ist aufgebraucht, und der Collector verwirft, was er bis zum Zurücksetzen des Budgets nicht senden kann. Sehen Sie sich **Heute verbraucht** auf der Seite Nutzung an. Bitten Sie den Instanzadministrator, das Budget des Projekts zu erhöhen, senden Sie weniger, oder fügen Sie einen Drop-Filter hinzu, damit unwichtige Datensätze nicht gespeichert werden.
:::

:::details Die Telemetrie eines Teams kommt nicht mehr an, und kein Sender protokolliert einen Fehler
Das Tagesbudget des Teams oder einer Beschriftung seiner Dienste ist für dieses Signal aufgebraucht, und ihre Telemetrie wird verworfen, bis das Budget zurückgesetzt wird. Sehen Sie sich **Heute verbraucht** auf der Karte **Team- und Beschriftungsbudgets heute** auf der Seite Nutzung an, und erhöhen Sie das Budget unter **Weitere Einstellungen**.
:::

:::details Ein Collector protokolliert 429 und versucht es erneut
Er sendet schneller, als ein Ratenlimit erlaubt. Er versucht es nach der Wartezeit aus `Retry-After` erneut, daher geht nichts verloren, solange seine Warteschlange nicht voll wird. Erhöhen Sie das Ratenlimit oder verteilen Sie das Senden gleichmäßiger.
:::

:::details „Heute verbraucht“ zeigt mehr als die Seite Telemetrie-Nutzung
Beide zählen dieselben Bytes, aber nicht denselben Tag. Ein Budget zählt den heutigen Tag, ab der Uhrzeit, zu der sein Tag zurückgesetzt wird. Die Seite Nutzung zählt einen Tag, sobald er in UTC zu Ende ist, am Tag danach. Eine Anfrage, deren Zeilen noch nicht gespeichert sind, zählt ihre eigene Größe.
:::

:::details Die Budgets melden, dass die heutigen Zählungen nicht gelesen werden konnten
OneUptime kann Valkey, wo die Budgets gezählt werden, nicht erreichen. Bis es wieder erreichbar ist, wird Telemetrie gespeichert, ohne gezählt zu werden, und kein Budget wird durchgesetzt.
:::

## Nächste Schritte

:::cards
- [Telemetrie-Nutzung](/docs/telemetry/usage): Sehen, was jedes Projekt und jeder Dienst sendet.
- [Drop-Filter & Scrub-Regeln](/docs/telemetry/drop-filters-and-scrub-rules): Die Telemetrie, die Sie nicht brauchen, gar nicht erst speichern.
- [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys): Ein Schlüssel für jeden Sender, damit jeder ein Budget haben kann.
- [Metriken-Überwachung](/docs/monitor/metrics-monitor): Auf die Budgetmetriken alarmieren.
:::
