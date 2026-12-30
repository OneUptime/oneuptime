# Warnungsepisoden & Gruppierungsregeln

Fällt eine Datenbank aus, können zwanzig Monitore innerhalb von Minuten zwanzig Warnungen auslösen. Eine Episode fasst sie in einem Datensatz zusammen, den Ihr Team gemeinsam bestätigt und behebt, und eine Gruppierungsregel entscheidet, welche Warnungen hineingehören. Diese Seite zeigt, wie das Gruppieren funktioniert, wie Sie eine Regel einrichten und wie sich eine Episode verhält, sobald sie offen ist.

:::cards
- [So funktioniert das Gruppieren](#so-funktioniert-das-gruppieren): Regeln, Gruppierungsschlüssel und Zeitfenster.
- [Eine Gruppierungsregel erstellen](#eine-gruppierungsregel-erstellen): Aus einer Vorlage mit einem Klick, oder Ihre eigene.
- [So verhält sich eine Episode](#so-verhält-sich-eine-episode): Ihr Schweregrad, ihre Status und wann sie behoben wird.
- [Wen eine Episode alarmiert](#wen-eine-episode-alarmiert): Die Bereitschaftsrichtlinien der Regel und die der Warnungen selbst.
:::

## So funktioniert das Gruppieren

Das Gruppieren läuft einmal für jede neue Warnung, direkt nachdem ihre Bereitschaftsrichtlinien gelaufen sind. Die Warnung wird mit Ihren aktivierten Gruppierungsregeln abgeglichen, von oben nach unten in der Liste, und die erste Regel, die auf sie zutrifft, bestimmt ihre Episode. Eine Warnung, auf die keine Regel zutrifft, bleibt für sich.

```mermaid title="Wohin eine neue Warnung geht"
flowchart TB
    alert["Neue Warnung"] --> rule["Die erste Regel,<br/>die auf sie zutrifft"]
    rule --> open(["Eine offene Episode<br/>mit ihrem Schlüssel?"])
    open -->|Ja| join["Tritt ihr bei"]
    open -->|Nein| reopen(["Eine behobene im<br/>Wiederöffnungsfenster?"])
    reopen -->|Ja| reopened["Öffnet sie wieder"]
    reopen -->|Nein| enough(["Genug passende<br/>Warnungen laufen?"])
    enough -->|Ja| created["Öffnet eine neue Episode<br/>mit ihnen allen"]
    enough -->|Noch nicht| waits["Wartet für sich"]
```

- **Die Bedingungen der Regel** entscheiden, für welche Warnungen sie gilt. Eine Regel ohne Bedingungen gilt für jede neue Warnung.
- **Der Gruppierungsschlüssel** entscheidet, welche Warnungen sich eine Episode teilen: die mit demselben Monitor, derselben betroffenen Ressource, demselben Schweregrad, demselben Titel, die bei Diensten, die sich auf der Dienstkarte gegenseitig aufrufen, oder der Mischung, nach der die Regel gruppiert. Eine Regel, die nach nichts gruppiert, legt jede Warnung, auf die sie zutrifft, in eine einzige Episode.
- **Das Zeitfenster** entscheidet, wie lange eine Episode Warnungen aufnimmt. Ist es eingeschaltet, tritt eine Warnung nur bei, wenn sie innerhalb des Fensters nach der letzten Warnung der Episode eintrifft. Ist es ausgeschaltet, treten passende Warnungen bei, bis die Episode behoben ist.
- **Auf weitere Warnungen warten** entscheidet, wann eine neue Episode geöffnet wird. Ist es ausgeschaltet, womit eine neue Regel beginnt, öffnet die erste passende Warnung eine. Ist es eingeschaltet, wartet eine Warnung für sich, bis die von Ihnen eingestellte Anzahl passender Warnungen ihrer Gruppe läuft, und dann öffnet sich eine Episode mit ihnen allen. Siehe [Eine Episode nur für mehrere Warnungen öffnen](#eine-episode-nur-für-mehrere-warnungen-öffnen).

Gruppiert wird, wenn eine Warnung erstellt wird. Eine Regel, die Sie heute hinzufügen, gruppiert die danach erstellten Warnungen; die bereits vorhandenen gruppiert sie nicht neu.

> [!NOTE]
> Eine Warnung, die bereits bestätigt erstellt wird, kann einer offenen Episode beitreten, öffnet aber nie eine, und eine behoben erstellte Warnung wird gar nicht gruppiert. Siehe [Bereits bestätigt oder behoben erstellt](/docs/alerts/index#bereits-bestätigt-oder-behoben-erstellt).

## Eine Gruppierungsregel erstellen

Gehen Sie zu **Warnungen → Regeln → Gruppierungsregeln**. Der Bereich **Regeln** im Seitenmenü ist zunächst eingeklappt, klappen Sie ihn also zuerst auf.

### Mit einer Vorlage beginnen

Ein Projekt ohne Gruppierungsregeln sieht statt einer leeren Liste sieben fertige Regeln; sobald Sie Regeln haben, öffnet **Aus Vorlage erstellen** auf der Karte sie. **Regel hinzufügen** speichert eine mit einem Klick, aktiviert, am Ende der Liste und für jede neue Warnung geltend. Bearbeiten Sie sie danach wie jede andere Regel.

| Vorlage                                         | Gruppiert                                                                    | Zeitfenster |
| ----------------------------------------------- | ---------------------------------------------------------------------------- | ----------- |
| **Warnungen desselben Monitors gruppieren**     | Eine Episode pro Monitor                                                     | 30 Minuten  |
| **Warnungen für dieselbe betroffene Ressource gruppieren** | Eine Episode pro betroffene Ressource, auch über Monitore hinweg | 30 Minuten  |
| **Gleichzeitige Warnungen gruppieren**          | Eine gemeinsame Episode, egal welcher Monitor                                | 10 Minuten  |
| **Warnungen verbundener Dienste gruppieren** | Eine Episode für Dienste, die sich auf der Dienstkarte gegenseitig aufrufen | 30 Minuten  |
| **Warnungen nach Schweregrad gruppieren**       | Eine Episode pro Schweregrad                                                 | 30 Minuten  |
| **Wiederholungen derselben Warnung gruppieren** | Eine Episode pro Warnungstitel, Zahlen und Groß-/Kleinschreibung ignoriert   | 1 Stunde    |
| **Flappende Warnungen zusammenführen** | Eine Episode pro Monitor mit Flapping-Erkennung, Abklingzeit und Unterdrückung einzelner Warnungen | 30 Minuten |

### Eine eigene erstellen

:::steps
#### Festlegen, wie gruppiert wird

Klicken Sie unter den Vorlagen auf **Eigene Regel erstellen** oder, sobald Sie Regeln haben, auf der Karte auf **Gruppierungsregel für Warnungen erstellen**. Im Schritt **Gruppierung** stellt **Warnungen gruppieren nach** eine Frage: **Monitor**, **Betroffene Ressource**, **Alles zusammen**, **Verbundene Dienste**, **Schweregrad**, **Titel** oder **Benutzerdefiniert**. Der **Name** folgt Ihrer Antwort, bis Sie einen eigenen eingeben.

#### Das Zeitfenster festlegen

**Nur Warnungen gruppieren, die kurz nacheinander eintreffen** ist eingeschaltet, mit einem Fenster von 30 Minuten. Ändern Sie die Minuten, oder schalten Sie es aus, damit eine Episode offen bleibt, bis sie behoben ist.

#### Felder kombinieren, für Benutzerdefiniert

**Benutzerdefiniert** fügt einen Schritt **Gruppieren nach** mit acht Schaltern hinzu: **Gruppieren nach Überwachung**, **Gruppieren nach Warnungsschweregrad**, **Gruppieren nach Warnungstitel**, **Gruppieren nach Warnungsbeschriftungen**, **Gruppieren nach Überwachungsbeschriftungen**, **Gruppieren nach verbundenen Diensten**, **Nach betroffener Ressource gruppieren** und **Nach Warnungsserie gruppieren**. Beschriftungen gruppieren nach ihrer genauen Zusammenstellung.

#### Eingrenzen

Unter **Welche Warnungen** gruppiert **Alle Warnungen**, womit eine neue Regel beginnt, jede neue Warnung. Um sie einzugrenzen, wählen Sie **Nur Warnungen, die den Bedingungen entsprechen** und fügen Bedingungen zu Monitoren, Schweregraden, Beschriftungen, Titeln und Beschreibungen hinzu. Klicken Sie dann auf **Gruppierungsregel für Warnungen erstellen**.
:::

Alles Weitere, was eine Regel kann, ist unter **Weitere Felder** am Ende des Schritts **Gruppierung** eingeklappt, in drei Gruppen. Eingeklappt nennt seine Kopfzeile, was er enthält, und sagt, worauf jede Einstellung steht, die die Regel nutzt, sodass beim Bearbeiten einer Regel nie verborgen bleibt, was sie tut.

| Gruppe                                | Einstellungen                                                                                              |
| ------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **Bereitschaft & Eigentümerschaft**   | **Bereitschaftsrichtlinien**, die laufen, wenn die Regel eine Episode öffnet, und **Episoden-Eigentümer**, **Bei Episode statt jeder einzelnen Warnung benachrichtigen**. |
| **Episodenlebenszyklus**              | **Auf weitere Warnungen warten**, ein Schalter mit einer Anzahl, dann **Kürzlich behobene Episoden wieder öffnen**, **Vor dem Beheben einer Episode warten** und **Ruhige Episoden beheben**, **Flapping erkennen und dämpfen**, jeweils ein Schalter mit seinen Minuten. |
| **Details**                           | Die **Beschreibung** der Regel, die **Episodentitelvorlage**, die **Episodenbeschreibungsvorlage** und **Episoden-Beschriftungen**. |

Regeln werden von oben nach unten geprüft, und der erste Treffer gewinnt: Ziehen Sie eine Regel, um ihren Platz zu ändern. Setzen Sie spezifische Regeln über allgemeine. Die Spalte **Gruppierung** der Liste sagt in einem Satz, was jede Regel tut, etwa „Eine Episode pro Monitor“.

### Eine Episode nur für mehrere Warnungen öffnen

**Auf weitere Warnungen warten** unter **Episodenlebenszyklus** hält eine einzelne Warnung aus einer Episode heraus. Schalten Sie es ein und legen Sie fest, wie viele: **Episode öffnen, sobald 3 passende Warnungen laufen**, von 2 bis 100.

- **Bis dahin wartet jede Warnung für sich.** Eine Warnung, die keine offene Episode ihrer Gruppe zum Beitreten und keine behobene zum Wiederöffnen findet, öffnet nichts und führt nur ihre eigenen Bereitschaftsrichtlinien aus, wie eine Warnung, auf die keine Regel zutrifft.
- **Dann öffnet sich eine Episode mit ihnen allen.** Die Warnung, mit der die Anzahl erreicht ist, öffnet die Episode mit jeder Warnung, die gewartet hat. Die Episode übernimmt Titel, Monitor und Schweregrad von der ersten von ihnen und steigt auf den schwersten Schweregrad, und die Warnungen danach treten ihr wie gewohnt bei.
- **Nur laufende Warnungen zählen.** Eine zwischendurch behobene ist vorbei, sodass ein Monitor, der immer wieder ausfällt und sich erholt, nie von sich aus eine Episode öffnet. Solange **Nur Warnungen gruppieren, die kurz nacheinander eintreffen** eingeschaltet ist, müssen die Warnungen außerdem innerhalb seines Fensters zueinander eingetroffen sein.
- **Es zählt pro Gruppe.** Mit **Alles zusammen** zählen alle passenden Warnungen, sodass sich eine Episode nur bei einem Ausfall öffnet, der mehrere Monitore zugleich auslöst. Mit **Monitor** öffnet sich die Episode eines Monitors, sobald dieser Monitor mehrere laufende Warnungen hat.

Die Spalte **Gruppierung** der Liste sagt „Öffnet eine Episode, sobald 3 passende Warnungen laufen“. Über die API und Terraform heißt es `enableMinimumAlertCount` und `minimumAlertCount`.

### Warnungen verbundener Dienste gruppieren

Wenn ein Dienst ausfällt, fallen auch die Dienste aus, die ihn aufrufen, und jeder löst auf seinem eigenen Monitor eine Warnung aus. **Verbundene Dienste** legt diese Warnungen in eine Episode und nutzt dafür die [Dienstkarte](/docs/telemetry/topology), die OneUptime aus Ihren Traces zeichnet.

- Die Dienste einer Warnung sind die, die unter **Betroffene Ressourcen** mit ihr verknüpft sind, und die, die mit ihrem Monitor verknüpft sind.
- Eine Warnung tritt einer offenen Episode der Regel bei, wenn einer ihrer Dienste ein Dienst einer Warnung in der Episode ist, ihn aufruft oder von ihm aufgerufen wird. So bleibt ein Fehler, der sich ausbreitet, in einer Episode.
- Verbunden heißt einen Aufruf entfernt: Zwei Dienste, die nur dieselbe Datenbank oder dieselbe externe API aufrufen, sind nicht verbunden. Sonst würde eine Abhängigkeit, die die Hälfte Ihrer Dienste aufruft, jede Warnung in eine Episode legen.
- Eine Warnung ohne Dienst wird nach ihrem Monitor gruppiert, so wie **Monitor** gruppiert.

Ein Aufruf, der 30 Tage lang nicht gesehen wurde, verschwindet von der Dienstkarte und mit ihm die Verbindung. Die Spalte **Gruppierung** der Liste sagt „Warnungen verbundener Dienste teilen sich eine Episode“. Über die API und Terraform heißt es `groupByConnectedServices`.

## Episodentitel

Ohne Vorlage wird eine Episode nach dem Monitor ihrer ersten Warnung benannt oder, wenn diese keinen Monitor hat, nach den ersten 50 Zeichen ihres Titels. Mit einer **Episodentitelvorlage** oder einer **Episodenbeschreibungsvorlage** werden diese Variablen ausgefüllt. Geben Sie `{{` in einem der beiden Felder ein, um eine zu wählen.

| Variable               | Gefüllt mit                                                                                   |
| ---------------------- | --------------------------------------------------------------------------------------------- |
| `{{alertTitle}}`       | Dem Titel der ersten Warnung.                                                                 |
| `{{alertDescription}}` | Der Beschreibung der ersten Warnung.                                                          |
| `{{alertSeverity}}`    | Dem Schweregrad der ersten Warnung.                                                           |
| `{{monitorName}}`      | Dem Namen des Monitors der ersten Warnung.                                                    |
| `{{alertCount}}`       | Der Anzahl der Warnungen in der Episode, neu geschrieben, wenn Warnungen beitreten oder gehen. |

Eine Variable, für die die erste Warnung keinen Wert hat, oder eine, die nicht in dieser Liste steht, wird weggelassen. Ist die erste Warnung privat, lauten `{{alertTitle}}` und `{{alertDescription}}` „Private alert“, weil die Episode nicht privat ist. Eine Beschreibung bleibt vollständig erhalten, egal wie lang sie ist, und ein Titel mit mehr als 500 Zeichen wird passend gekürzt und endet auf „…“. Passt eine Regel zu einer Warnung, kann aber keine Episode für sie öffnen, zeigt der Feed der Warnung **Episode nicht geöffnet** mit dem Grund, und Sie können die Warnung aus der Warnungsliste einer Episode hinzufügen.

## So verhält sich eine Episode

Eine Episode durchläuft Ihre Warnungsstatus, dieselbe Liste wie Warnungen, und hat eigene Eigentümer, Notizen, eine eigene Grundursache und eigene Behebungs-Notizen.

- **Ihr Schweregrad steigt mit ihren Warnungen.** Sie beginnt mit dem Schweregrad ihrer ersten Warnung und übernimmt den jeder schwereren Warnung, die ihr beitritt, wobei „schwerer“ heißt: weiter oben unter **Warnungen → Einstellungen → Status & Schweregrade → Warnungsschweregrad**.
- **Ihr Status bewegt ihre Warnungen.** Bestätigen oder beheben Sie eine Episode oder setzen Sie sie in einen eigenen Status, dann wechselt jede Warnung in ihr mit, außer einer, die schon in diesem Status oder danach ist. Jeder dieser Wechsel steht in der Zeitachse und im Feed der Warnung selbst. In Slack und Microsoft Teams sagt der Statuswechsel der Episode selbst, wie viele ihrer Warnungen mitgewechselt sind: eine Nachricht, nicht eine pro Warnung. Eine Warnung mit einem eigenen Kanal erfährt dort auch von ihrem Wechsel, wie wenn sie allein wechselt. Ein Kanal, in den Ihre Warnungsregeln posten und der nichts von der Episode erfährt, erfährt einmal von den Warnungen, die sie bewegt hat, in einer Nachricht, die sie nennt.
- **Sie behebt sich selbst**, sobald jede Warnung in ihr behoben ist. **Vor dem Beheben einer Episode warten** hält sie zuvor so viele Minuten offen, falls eine Warnung zurückkommt. Sie bestätigt sich außerdem selbst, sobald jede Warnung in ihr bestätigt oder behoben ist, wodurch ihre Bereitschaftsrichtlinien stoppen.
- **Sie kann sich wieder öffnen.** Ist **Kürzlich behobene Episoden wieder öffnen** eingeschaltet, öffnet eine passende Warnung, die innerhalb der Minuten nach dem Beheben der Episode eintrifft, sie wieder, statt eine neue zu öffnen. Das ist der einzige Schritt zurück nach oben in der Statusliste, und er öffnet die Warnungen der Episode nicht wieder. Ihre Bereitschaftsrichtlinien laufen dann erneut wie bei einer neuen Episode, außer wenn sie flappt.
- **Hinzukommende Warnungen werden gemeinsam gemeldet.** Die Warnungen, die eine Gruppierungsregel der Episode in den 10 Sekunden nach dem Hinzukommen einer Warnung hinzufügt, werden in einem Eintrag in ihrem Feed genannt, der auf den Zeitpunkt datiert ist, zu dem die erste von ihnen hinzukam, und dieser Eintrag wird einmal in den Slack- oder Microsoft-Teams-Kanal der Episode gepostet. Ein Sturm von tausend Warnungen ist eine Nachricht, nicht tausend. Warnungen, die Sie selbst, über die API oder einen Workflow hinzufügen, werden gepostet, sobald Sie sie hinzufügen.
- **Ihre Alarmierungen kommen zuerst.** Die Regeln und Alarmierungen einer neuen Episode laufen sofort, auf dem Server, der sie geöffnet hat. Ihre Slack- und Microsoft-Teams-Kanäle und ihre Nachricht **Episode erstellt** laufen danach in einem Hintergrundjob, und jeder Worker führt eine feste Anzahl dieser Jobs gleichzeitig aus (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, standardmäßig 20): In einem Sturm von Warnungen warten sie in der Warteschlange, bis sie an der Reihe sind, Alarmierungen warten dort nie. Eine Episode, die behoben ist, bevor ihr Job läuft, bekommt keinen eigenen Kanal; ihre Nachricht **Episode erstellt** geht trotzdem an die Kanäle, die Ihre Regeln nennen. Stoppt dieser Server mittendrin (ein Deployment oder ein Absturz), übernimmt der Job etwa eine Minute später. Er führt jeden Schritt aus, der nicht fertig wurde, und eine Richtlinie, die bereits alarmiert hat, alarmiert nicht noch einmal.

> [!WARNING]
> **Ruhige Episoden beheben** behebt eine Episode, wenn ihr für die eingestellten Minuten keine neue Warnung beigetreten ist, und behebt auch jede Warnung, die in ihr noch offen ist. Nutzen Sie es für Rauschen, bei dem Sie sicher sind, dass es keine Antwort braucht.

## Wen eine Episode alarmiert

Eine neue Warnung wird zuerst gruppiert. Ihre eigenen Bereitschaftsrichtlinien laufen direkt danach, egal ob sie einer Episode beitritt. Eine Episode fügt ihre eigenen hinzu:

```mermaid title="Eine Warnung, die eine Episode öffnet, alarmiert zweimal; eine, die beitritt, einmal"
flowchart TB
    alert["Neue Warnung"] --> grouped{"Gruppierung"}
    grouped -->|"Öffnet eine Episode"| ep["Die Richtlinien<br/>der Episode laufen"]
    grouped -->|"Tritt einer Episode bei"| own["Die eigenen Richtlinien<br/>der Warnung laufen"]
    ep --> own
```

- **Eine neue Episode** führt die **Bereitschaftsrichtlinien** der Regel aus, dazu die jeder passenden Regel auf dem Tab **Episodenregeln** unter **Warnungen → Regeln → Bereitschaftsregeln**.
- **Eine Warnung, die einer offenen Episode beitritt,** führt nur ihre eigenen Richtlinien aus. Die der Episode laufen nicht noch einmal. Ist **Bei Episode statt jeder einzelnen Warnung benachrichtigen** eingeschaltet, führt weder sie noch die Warnung, die die Episode geöffnet hat, ihre eigenen Richtlinien aus: Nur die Episode alarmiert.
- **Eine Warnung, die auf weitere Warnungen wartet,** führt ebenfalls nur ihre eigenen Richtlinien aus. Ist **Auf weitere Warnungen warten** eingeschaltet und sind die Richtlinien der Regel die einzigen, die alarmieren, alarmiert eine einzelne Warnung niemanden, bis genug von ihnen laufen.
- **Wer auf die Alarmierung einer Episode antwortet,** bestätigt die Episode und damit jede Warnung in ihr.

> [!TIP]
> Um einmal pro Problem statt einmal pro Warnung zu alarmieren, legen Sie Bereitschaftsrichtlinien auf Ihre Gruppierungsregeln und lassen Sie sie bei den Warnungen weg: in den Kriterien des Monitors, im Erstellformular und in Ihren Bereitschaftsregeln für Warnungen.

Auch die Eigentümer der Episode erfahren davon: **Warnungs-Episode erstellt**, **Status der Warnungs-Episode geändert** und **Warnung zur Warnungs-Episode hinzugefügt** sind standardmäßig per E-Mail eingeschaltet, unter **Benutzereinstellungen → Benachrichtigungseinstellungen** auf dem Tab **Warnungen**. Die **Episoden-Eigentümer** der Regel werden Eigentümer jeder Episode, die sie öffnet, und werden wie jeder andere Eigentümer benachrichtigt. Sie werden hinzugefügt, bevor Slack und Microsoft Teams von der Episode erfahren, sodass eine Benachrichtigungsregel, die nach den Eigentümern einer Episode fragt, deren Erstellungsnachricht postet.

## Eine Episode von Hand erstellen

:::steps
### Das Formular öffnen

Gehen Sie zu **Warnungen → Alle Episoden** und klicken Sie auf **Episode erstellen**. Das Formular **Neue Warnungsepisode erstellen** öffnet sich.

### Die Episode beschreiben

Füllen Sie unter **Episodendetails** den **Titel** aus und, wenn Sie möchten, einen **Warnungsschweregrad** und eine **Beschreibung**. **Anfangsstatus** und **Beschriftungen** warten unter **Weitere Felder**.

### Wählen, wer alarmiert wird und wem sie gehört

Wählen Sie unter **Bereitschaft & Eigentümer** eine **Bereitschaftsrichtlinie**, die beim Erstellen der Episode läuft, und ihre **Eigentümer**. Klicken Sie dann auf **Episode erstellen**.

Jedes Team, in dem Sie Mitglied sind, ist unter **Eigentümer** nur einen Klick entfernt, und die Zusammenfassung nennt die Eigentümerregeln, die weitere hinzufügen. Die Eigentümer, die Sie wählen, die der Eigentümerregeln und die Beschriftungen der passenden Beschriftungsregeln werden hinzugefügt, bevor Slack und Microsoft Teams von der Episode erfahren, sodass auch eine Benachrichtigungsregel, die nach den Eigentümern oder Beschriftungen einer Episode fragt, sie postet.

### Die Warnungen hinzufügen

Öffnen Sie die Seite **Mitglieder-Warnungen** der Episode, klicken Sie auf **Warnungen hinzufügen** und haken Sie die Warnungen an, die dazugehören, so viele Sie auf einmal brauchen. Um stattdessen bei den Warnungen zu beginnen, wählen Sie sie in der Liste **Warnungen** aus und wählen unter **Massenaktionen** den Eintrag **Zu neuer Episode hinzufügen** (siehe [Episoden](/docs/incidents/episodes)).
:::

Eine Episode, die Sie erstellen, hat keine Gruppierungsregel, deshalb zeigt die Liste ihre **Gruppierungsregel** als **Manuell**, und keine Lebenszyklus-Einstellung gilt für sie. Sie behebt sich trotzdem selbst, sobald jede Warnung in ihr behoben ist.

## Was jede Seite einer Episode zeigt

| Bereich im Seitenmenü | Seiten                                                                         |
| --------------------- | ------------------------------------------------------------------------------ |
| **Übersicht** | **Übersicht**, **Zustands-Zeitachse**, **Mitglieder-Warnungen**, **Eigentümer** |
| **Untersuchung** | **Beschreibung**, **Grundursache**, **Behebung**, **Private Notizen** |
| **Entwickler** | **Terraform**, **Crossplane**, **API**, **CLI**, **KI-Assistenten** |
| **Erweitert** | **Audit-Protokolle**, **Episode löschen** |

**Entwickler** und **Erweitert** sind zunächst eingeklappt. In der **Übersicht** nennt die Kopfzeile die **Eigentümer** der Episode, Teams zuerst, und sagt unter jedem Ihrer Status, wann die Episode ihn erreicht hat und durch wen – **Automatisch** unter dem ersten, wenn eine Gruppierungsregel sie eröffnet hat. Die Karte **Hergang** führt die Seite an – die Beschreibung der Episode und ihre **Grundursache** –, dann folgen **Warnungen in dieser Episode** und der **Episoden-Feed**, neben der Karte **Episodendetails**: Nummer, Anzahl der Warnungen, Gruppierungsregel und Bereitschaftsrichtlinien. Ihr Kopfbereich hat **Bestätigen** und **Beheben**, und **Als {{state}} markieren** für Ihre eigenen Status, wie der einer Warnung.

Die Seite **Grundursache** zeigt neben der Grundursache die Metriken hinter der Episode: die ihrer ersten Warnung, der am frühesten erstellten, so wie die Telemetriekarte ihrer **Übersicht** sie zeigt, rund um den Beginn der Episode und mit ihren Zeitpunkten markiert, sodass Sie sie über jeden Zeitraum rund um die Episode lesen können, während Sie festhalten, warum sie eingetreten ist. Hat diese Warnung keine Momentaufnahme einer Metrikprüfung behalten (etwa eine, die von Hand für einen Metrik-Monitor erstellt wurde), zeigt die Seite die Metriken dieses Monitors so, wie der Monitor sie jetzt liest, und sagt das.

**Warnungen → Aktive Episoden** listet die Episoden, die noch nicht behoben sind, und das Abzeichen daneben zählt sie.

## Fehlerbehebung

:::details Eine neue Warnung ist nicht der erwarteten Episode beigetreten
Prüfen Sie der Reihe nach: Die Regel ist aktiviert; keine Regel darüber hat zuerst auf die Warnung zugetroffen; die Warnung erfüllt die Bedingungen der Regel; sie hat denselben Gruppierungsschlüssel wie die Warnungen der Episode, etwa denselben Monitor; und bei eingeschaltetem Zeitfenster ist sie innerhalb des Fensters nach der letzten Warnung der Episode eingetroffen. Eine bereits bestätigt erstellte Warnung öffnet nie eine Episode, und eine behoben erstellte wird nie gruppiert.
:::

:::details Wir wurden für ein Problem zweimal alarmiert
Die eigene Bereitschaftsrichtlinie der Warnung lief, und die Richtlinie der neuen Episode lief auch. Lassen Sie die Richtlinien auf der Gruppierungsregel und nehmen Sie sie aus den Kriterien, dem Formular oder den Bereitschaftsregeln der Warnung heraus.
:::

:::details Eine Episode wurde von selbst behoben
Jede Warnung in ihr war behoben, deshalb wurde die Episode behoben, sobald ihre Wartezeit vorbei war. Ist **Ruhige Episoden beheben** eingeschaltet, behebt es auch eine Episode, der so lange keine neue Warnung beigetreten ist.
:::

## Nächste Schritte

:::cards
- [Warnungsregeln & Einstellungen](/docs/alerts/settings): Die anderen Regeln, die auf neue Warnungen und Episoden wirken.
- [Warnungsstatus & Schweregrade](/docs/alerts/states-and-severities): Die Status, die eine Episode durchläuft.
- [Eskalationsregeln](/docs/on-call/escalation-rules): Wie die Richtlinien, die eine Episode ausführt, Menschen alarmieren.
- [Vorfalleinstellungen & Automatisierung](/docs/incidents/settings): Gruppierungsregeln für Vorfälle.
:::
