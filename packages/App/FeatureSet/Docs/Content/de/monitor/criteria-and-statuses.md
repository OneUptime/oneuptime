# Kriterien & Status

Die Kriterien eines Monitors entscheiden, was jede Prüfung bedeutet: ob der Monitor erreichbar ist oder ausgefallen, und ob OneUptime einen Vorfall deklariert oder eine Warnung erstellt. Status sind die Liste Ihres Projekts, in der ein Monitor sein kann, von **Betriebsbereit** bis **Offline**. Diese Seite erklärt beides für jeden Monitortyp; die eigene Seite jedes Typs nennt die Filter, die er anbietet.

:::cards
- [Wie Kriterien entscheiden](#wie-kriterien-entscheiden): Von oben nach unten: Der erste Treffer handelt, und der erste, der den Status ändert, setzt ihn.
- [Was ein Kriterium enthält](#was-ein-kriterium-enthält): Filter, eine Abgleichsbedingung, Aktionen und Einstellungen.
- [Ein Fenster von Prüfungen bewerten](#ein-fenster-von-prüfungen-bewerten): Fehlgeschlagene Prüfungen zählen, Flattern erkennen, ein Perzentil lesen.
- [Die Kriterien eines Monitors ändern](#die-kriterien-eines-monitors-ändern): Kriterien bearbeiten, hinzufügen, umsortieren und testen.
- [Monitorstatus](#monitorstatus): Die vordefinierten Status und eigene Status.
:::

## Wie Kriterien entscheiden

Bei jeder Prüfung eines Monitors bewerten seine Kriterien das Ergebnis von oben nach unten. Das erste Kriterium, dessen Filter zutreffen, entscheidet, was passiert: Es deklariert seine Vorfälle, erstellt seine Warnungen und ändert, wenn es dafür eingestellt ist, den Status des Monitors. Die Kriterien darunter werden nur betrachtet, wenn es keinen Status ändert, und dann nur für den Status. Trifft keines zu, geht der Monitor in seinen **Standard-Überwachungsstatus**. Hat ein Kriterium, das ihn zurückbringt, noch nicht zugetroffen, behält er stattdessen seinen Status: siehe [Wann sich ein Kriterium erholt](#wann-sich-ein-kriterium-erholt).

```mermaid title="Wie jede Prüfung bewertet wird"
flowchart TB
    R["Das Ergebnis<br/>einer Prüfung"] --> C1{"Erstes<br/>Kriterium:<br/>treffen seine<br/>Filter zu?"}
    C1 -->|"Ja"| A["Dieses Kriterium handelt:<br/>Es deklariert Vorfälle<br/>und erstellt Warnungen"]
    C1 -->|"Nein"| C2{"Nächstes<br/>Kriterium:<br/>treffen seine<br/>Filter zu?"}
    C2 -->|"Ja"| A
    C2 -->|"Keines traf zu"| D["Der Monitor<br/>geht in<br/>seinen<br/>Standardstatus"]
    A --> Q{"Ändert es<br/>den Status?"}
    Q -->|"Ja"| S["Es setzt<br/>den Status"]
    Q -->|"Nein"| N["Das erste Kriterium<br/>darunter, das zutrifft<br/>und den Status ändert,<br/>setzt ihn, oder der<br/>Monitor geht in seinen<br/>Standardstatus"]
```

Die Reihenfolge gehört zur Regel. Ein neuer Monitor listet seine Kriterien vom schlimmsten Fall an: offline, dann eine Warnung, wo sein Typ eine hat (ein Zertifikat oder eine Domäne, die bald abläuft), dann online. Ein breites gesundes Kriterium wie **Ist online** auf **Wahr** trifft auf fast jede Prüfung zu, deshalb kommt es zuletzt: über den anderen würde es jedes Mal zuerst zutreffen, und sie würden nie handeln.

Ein Kriterium, das zutrifft, aber keinen Status ändert, etwa eines, das nur eine Warnung erstellt, entscheidet keinen Status. Seine Warnung wird geöffnet und behoben wie die jedes Kriteriums, und die Kriterien darunter, die den Status ändern, werden allein für den Status bewertet, in ihrer Reihenfolge: Das erste von ihnen, das zutrifft, setzt den Status und öffnet bei dieser Prüfung nichts. Trifft keines von ihnen zu, geht der Monitor in seinen **Standard-Überwachungsstatus**, wie wenn kein Kriterium zutrifft. Eine Website, die wieder erreichbar, aber langsam ist, steht also auf **Betriebsbereit**, mit offener Warnung, welchen Status auch immer eine frühere Prüfung hinterlassen hat. Bei einem neuen Monitor ist der Standard **Betriebsbereit**; ändern Sie ihn unter **Weitere Felder** unterhalb der Kriterien.

Ein Monitor, der über die API oder Terraform geschrieben wird, kann mehrere Schritte haben, die jeweils nach eigenen Kriterien geprüft und bewertet werden. Er hat den schlechtesten Status, zu dem die letzte Prüfung eines seiner Schritte führt: Ein Schritt, dem es gut geht, verdeckt also keinen, der ausgefallen ist. Sobald es allen Schritten gut geht, kehrt er zu seinem **Standard-Überwachungsstatus** zurück.

> [!NOTE]
> Ein Kriterium, das zuerst zutraf und keinen Status änderte, ließ den Monitor früher in dem Status, den er hatte, solange es weiter zutraf: Ein Switch, den das empfohlene Warnungspaket überwacht, verpasste eine Abfrage, kam mit einem Port über 80 % zurück und blieb **Offline**, seine Statusseite rot, solange der Port ausgelastet war. Jetzt entscheiden nur die Kriterien, die den Status ändern, über ihn. Ein Monitor, dessen Kriterien alle den Status ändern, wird genau wie zuvor bewertet. Ebenso, welches Kriterium die Vorfälle einer Prüfung deklariert und ihre Warnungen erstellt: Bei einem Monitor, der beim ersten Treffer stoppt, ist es weiterhin das erste Kriterium, das zutrifft.

> [!NOTE]
> Ein Monitor, der pro Host, Container, Festplatte oder Schnittstelle einen eigenen Vorfall oder eine eigene Warnung auslöst, bewertet bei jeder Prüfung alle Kriterien, sodass zwei Hosts gleichzeitig zwei verschiedene Kriterien treffen können. Das ist ein Monitor, dessen Abfrage ein **Gruppieren nach** hat, etwa ein Metrik- oder Log-Monitor, oder ein Kriterium, das `*` für jede Festplatte oder Schnittstelle nennt. Das gilt auch für einen Metrik-Monitor, der einen PromQL-Ausdruck überwacht: Jede Reihe, die der Ausdruck liefert, wird für sich beurteilt. Ein Monitor für eingehende Anfragen, der Vorfälle nach einem Payload-Feld gruppiert, hält trotzdem beim ersten Treffer an.
>
> Ein solcher Monitor hat trotzdem einen einzigen Status, den das erste passende Kriterium unter denen festlegt, die den Status ändern. Ein Kriterium, das ihn nur auf seinen **Standard-Überwachungsstatus** zurückbringt und keinen Vorfall und keine Warnung eröffnet, wartet auf die Hosts, die ein Kriterium erfüllt haben, das einen anderen Status setzt: Es greift, sobald jeder von ihnen es erfüllt, egal was die anderen Hosts tun. Bis dahin behält der Monitor seinen Status, auch wenn kein Kriterium passt, das den Status ändert, während die Vorfälle und Warnungen jedes Hosts weiterhin für sich aufgelöst werden.
>
> Kriterien, die dasselbe prüfen, sind Stufen derselben Prüfung: Sie lesen dieselben Werte, etwa dieselbe Metrik, Festplatte, Schnittstelle oder Tabelle, und unterscheiden sich nur in ihren Schwellenwerten, wie eine kritische Stufe über 95 % und eine Warnstufe über 80 %. Ein Host in beiden Stufen erhält nur einen Vorfall und nur eine Warnung, von der ersten Stufe, die auf ihn zutrifft, führen Sie die schwerwiegendste Stufe also zuerst auf; die **Überwachungsprotokolle** des Hosts sagen, welcher Stufe die andere ihn überlassen hat. Kriterien, die Verschiedenes prüfen, eröffnen jeweils ihren eigenen Vorfall oder ihre eigene Warnung für den Host: Eine heiße CPU und ein voller Arbeitsspeicher sind zwei Warnungen, ebenso ein ausgelasteter Port und ein Port, der Fehler protokolliert, auf einem Netzwerkgerät. Früher war es eine einzige, weil das erste passende Kriterium den Host für sich nahm, egal was es prüfte, sodass sich die zweite Warnung erst öffnete, wenn die erste nicht mehr zutraf.

## Was ein Kriterium enthält

Öffnen Sie ein Kriterium: Es hat einen Namen und drei Abschnitte, die sich jeweils zu einer einzeiligen Zusammenfassung einklappen lassen.

| Teil | Was er enthält |
| --- | --- |
| **Kriterienname** | Der Name in der Kriterienliste und in der Ursache jedes Vorfalls und jeder Warnung, die das Kriterium öffnet. **Kriterien hinzufügen** benennt ein neues Kriterium nach seinen Filtern, und der Name folgt ihnen, bis Sie einen eigenen eintippen. |
| **Filter** | Was die Prüfung zeigen muss, als ein oder mehrere Filter. Kubernetes- und Metrik-Monitore nennen sie **Warnungsregeln**. |
| **Aktionen** | Was passiert, wenn die Filter zutreffen: den Status ändern, eine Warnung erstellen, einen Vorfall deklarieren oder eine beliebige Kombination davon. |
| **Einstellungen** | **Diese Kriterien aktivieren**, eine optionale **Beschreibung**, wann es sich erholt und wann es bewertet wird, und, bei Monitoren für eingehende Anfragen, **Vorfälle und Warnungen nach einem Payload-Feld gruppieren**. |

### Filter

Ein Filter liest eine Sache aus der Prüfung und vergleicht sie: einen **Filtertyp** (was gelesen wird, etwa **Antwort-Statuscode**), eine **Filterbedingung** (wie verglichen wird, etwa **Größer als**) und einen **Wert**. Monitore, die Metriken vergleichen, etwa Kubernetes- und Metrik-Monitore, fragen stattdessen nach einer **Bedingung** und einem **Schwellenwert**. Jeder Monitortyp bietet eigene Filtertypen an, die auf seiner Seite aufgeführt sind, zum Beispiel [Website-Überwachung](/docs/monitor/website-monitor#überwachungskriterien).

Ab zwei Filtern erscheint darunter die **Abgleichsbedingung**: **Alle** bedeutet, dass jeder Filter zutreffen muss, **Beliebig**, dass einer genügt. Nennt ein Filter `*` für jede Festplatte oder Schnittstelle, trifft **Alle** für jede zu, für die alle Filter zutreffen. Bei **Beliebig** zählt jeder Filter für das, worum es in ihm geht: Jede Schnittstelle, die ausgefallen ist, bekommt einen eigenen Vorfall, ein Gerät, das Pakete verliert, nur einen, und jeder wird für sich behoben. Ein neues Kriterium beginnt mit **Alle**.

Filter, die jede Prüfung messen, etwa **Ist online**, **Antwort-Statuscode** und **Antwortzeit (in ms)**, bieten **Diese Kriterien über einen Zeitraum hinweg auswerten** an. Damit wird ein Fenster der letzten Prüfungen statt nur der neuesten bewertet; es beginnt mit den letzten 5 Minuten und **Alle Werte**, was erst zutrifft, wenn jede Prüfung im Fenster zugetroffen hat. Das Fenster kann bis zu 24 Stunden lang sein und die Prüfungen zählen, wie [Ein Fenster von Prüfungen bewerten](#ein-fenster-von-prüfungen-bewerten) erklärt. Siehe [Auswertung über einen Zeitraum](/docs/monitor/website-monitor#über-einen-zeitraum-auswerten).

Ein Monitor kann bis zu 500 Kriterien mit zusammen bis zu 1.000 Filtern haben, und der Wert eines Filters kann bis zu 10.000 Zeichen lang sein. Bei einem Monitor mit mehreren Schritten gilt das für jeden Schritt. Teilen Sie einen größeren auf mehrere Monitore auf.

### Aktionen

Jede Aktion ist ein Schalter unter **Aktionen**:

| Schalter | Was er tut |
| --- | --- |
| **Wenn Filter übereinstimmen, Monitorstatus ändern.** | Setzt den Monitor in den Status, der unter **Überwachungsstatus ändern in** gewählt ist. |
| **Wenn Filter übereinstimmen, eine Warnung erstellen.** | Erstellt die Warnungen, die unter **Warnung erstellen** eingerichtet sind. Eine Warnung informiert Ihr Team und erscheint nie auf einer Statusseite. |
| **Wenn Filter übereinstimmen, einen Vorfall deklarieren.** | Deklariert die Vorfälle, die unter **Vorfall erstellen** eingerichtet sind. Ihre Statusseiten können sie anzeigen. |

Ein Vorfall oder eine Warnung fragt nach einem Titel, einem **Schweregrad** und, eingeklappt, nach einer Beschreibung, Eigentümern, Labels und Bereitschaftsrichtlinien. Titel und Beschreibungen können Werte aus der Prüfung enthalten, etwa `{{monitorName}}`: siehe [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating). Um jemanden zu alarmieren, wenn das Kriterium zutrifft, wählen Sie eine Richtlinie unter **Bereitschaft**: siehe [Bereitschaftsrichtlinien](/docs/on-call/policies).

### Einstellungen

**Diese Kriterien aktivieren** ist bei jedem neuen Kriterium eingeschaltet. Schalten Sie es aus, um ein Kriterium zu behalten, ohne es zu verwenden: Es wird bei jeder Prüfung übersprungen, ändert keinen Status, öffnet nichts, und sein Kopf zeigt **Deaktiviert**.

**Vorfälle und Warnungen nach einem Payload-Feld gruppieren** öffnet einen Vorfall pro Wert, der in einer eingehenden Anfrage gefunden wird, sodass eine Webhook-Adresse mehrere Vorfälle offen halten kann. Siehe [Vorfallgruppierung einschalten](/docs/monitor/incoming-request-monitor#die-vorfallgruppierung-einschalten).

**Nur erholen, wenn eine eigene Bedingung erfüllt ist** und **Diese Kriterien nur an bestimmten Tagen und zu bestimmten Zeiten auswerten** sind bei einem neuen Kriterium ausgeschaltet. Siehe [Wann sich ein Kriterium erholt](#wann-sich-ein-kriterium-erholt) und [Nur an bestimmten Tagen und zu bestimmten Zeiten](#nur-an-bestimmten-tagen-und-zu-bestimmten-zeiten).

## Ein Fenster von Prüfungen bewerten

Ist **Diese Kriterien über einen Zeitraum hinweg auswerten** angehakt, legt **Auswerten** fest, wie die Prüfungen des Fensters bewertet werden, und **Für die letzten**, wie lang das Fenster ist, von 2 Minuten bis 24 Stunden. Die eigene Bedingung des Filters, etwa **Ist online** auf **Falsch**, sagt, was jede Prüfung zeigen muss.

| Auswerten | Trifft zu, wenn |
| --- | --- |
| **Alle Werte** | Jede Prüfung des Fensters die Bedingung erfüllt hat. |
| **Beliebiger Wert** | Mindestens eine Prüfung des Fensters die Bedingung erfüllt hat. |
| **Durchschnitt**, **Summe**, **Maximalwert**, **Minimalwert** | Dieser Wert aus den Werten des Fensters die Bedingung erfüllt, etwa eine durchschnittliche Antwortzeit über 300 ms. |
| **Perzentil** | Das unter **Perzentil** gewählte Perzentil, von p50 bis p99, die Bedingung erfüllt: p95 über 300 ms heißt, die langsamsten 5 % der Prüfungen liegen über 300 ms. |
| **Anzahl** | Die Zahl der Prüfungen, die die Bedingung erfüllt haben, so abschneidet, wie unter **Zutreffende Prüfungen** eingestellt: etwa **Größer als** 30. |
| **Prozentsatz** | Ihr Anteil an den Prüfungen des Fensters so abschneidet, wie unter **Anteil zutreffender Prüfungen** eingestellt: etwa **Größer als** 10 %. |
| **Statuswechsel** | Die Zahl der Wechsel der Prüfungen zwischen Erfüllen und Nichterfüllen der Bedingung so abschneidet, wie unter **Anzahl der Wechsel** eingestellt. Ein Gerät, das ausfällt und wieder hochkommt, wechselt zweimal. |
| **Vorherige Prüfung** | Diese Prüfung, verglichen mit der vorherigen Prüfung derselben Sonde: etwa eine Antwortzeit, die mehr als 50 % darüber liegt, oder eine Website, die jetzt ausgefallen ist und es vorher nicht war. Siehe [Eine Prüfung mit der vorherigen vergleichen](#eine-prüfung-mit-der-vorherigen-vergleichen). |

Ein Satz unter den Einstellungen des Fensters gibt den Filter so wieder, wie er eingestellt ist: „Prüfen: "Ist online" ist falsch bei mehr als 30 Prüfungen der letzten 8 Stunden“.

- **Jede Sonde für sich.** **Anzahl**, **Prozentsatz** und **Statuswechsel** zählen die Prüfungen der Sonde, die die Prüfung durchgeführt hat. Ein von drei Sonden geprüfter Monitor zählt also nicht dreimal so schnell, und seine Sonden müssen sich dann einig sein wie bei jedem Kriterium.
- **Ein Fenster, das noch nicht voll ist.** Bis die Prüfungen an den Anfang des Fensters zurückreichen, hat ein gerade gestarteter Monitor weniger Prüfungen, als er haben wird. **Anzahl** und **Statuswechsel** treffen früh zu, wenn sie **Größer als** oder **Größer als oder gleich** schon überschritten haben, da weitere Prüfungen sie nur erhöhen; alles andere wartet auf ein volles Fenster.
- **Ein Fenster ohne Prüfungen.** Solange das Fenster keine Prüfungen hat oder noch nicht voll ist, entscheidet **Bei keinen Daten**: **Ignore** wartet, **Auslöser** trifft zu, und **Treat As Zero** bewertet es so, als hätten die fehlenden Prüfungen die Bedingung nicht erfüllt.

Die Durchschnitte und Perzentile lesen die Werte der Prüfungen aller Sonden, wie **Durchschnitt** es schon immer tut. **Anzahl**, **Prozentsatz** und **Statuswechsel** werden für jeden Filter angeboten, dem ein Fenster angeboten wird: bei Website-, API-, Ping-, IP- und Port-Monitoren, für CPU, Arbeitsspeicher, Festplatten und Last eines Servers, für **SNMP-Gerät ist online** und die Antwortzeit eines Netzwerkgeräts, für **Tage bis zum Ablauf** einer SSL-Zertifikat-Überwachung sowie bei DNS-, NTP-, Datenbank-, Monitoren für externe Statusseiten und Sondenstatus-Monitoren. **Ist online** eines Server-Monitors wird nicht gezählt: Es wird nach der Zeit seit der letzten Meldung des Servers bewertet. Metrik- und andere Telemetrie-Monitore bewerten stattdessen den Zeitraum ihrer Abfrage, mit deren eigener Aggregation, die auch Perzentile liest.

### Beispiel: ein Access Point, der ausgefallen ist, und einer, der instabil ist

Ein Ping-Monitor prüft jede Minute einen Access Point im Büro. Bevor Fenster Prüfungen zählen konnten, sah ein Access Point, der immer wieder ausfiel, wie einer aus, der ausgefallen war, oder nach gar nichts. Diese drei Kriterien, in dieser Reihenfolge, unterscheiden die beiden:

| Kriterium | Filter | Auswerten | Ändert den Status auf |
| --- | --- | --- | --- |
| Access Point ist ausgefallen | **Ist online** ist **Falsch** | **Alle Werte**, **Für die letzten** 5 Minuten | **Offline**, und meldet einen Ausfall-Vorfall |
| Access Point ist instabil | **Ist online** ist **Falsch** | **Statuswechsel**, **Größer als** 5, **Für die letzten** 1 Stunde | **Beeinträchtigt**, und meldet einen Instabilitäts-Vorfall |
| Access Point ist online | **Ist online** ist **Wahr** | Nicht über einen Zeitraum | **Betriebsbereit** |

Schalten Sie beim zweiten **Nur erholen, wenn eine eigene Bedingung erfüllt ist** mit **Statuswechsel**, **Kleiner als oder gleich** 1, **Für die letzten** 1 Stunde ein: Der Instabilitäts-Vorfall bleibt offen, bis der Access Point eine Stunde lang stabil war, statt in der ersten Minute zu schließen, in der er erreichbar ist. Um zu alarmieren, wenn er in 8 Stunden mehr als 30 Pings verfehlt, stellen Sie das zweite Kriterium stattdessen auf **Anzahl**, **Größer als** 30, **Für die letzten** 8 Stunden.

### Eine Prüfung mit der vorherigen vergleichen

**Vorherige Prüfung** vergleicht jede Prüfung mit der vorherigen Prüfung derselben Sonde, bei der Belegung eines Datenträgers auch desselben Datenträgers. **Für die letzten** gibt an, wie lange diese Prüfung zurückliegen darf; wählen Sie den Zeitraum daher länger als das Überwachungsintervall. Angeboten wird es für dieselben Filter wie **Anzahl**. Außerdem wird es für **DNS-Eintragswert** angeboten, wo es die ganze DNS-Antwort mit der der vorherigen Prüfung vergleicht, mit **Ungleich** oder **Gleich**: siehe [Wenn sich die DNS-Antwort ändert](/docs/monitor/dns-monitor#wenn-sich-die-dns-antwort-ändert).

Ein gemessener Wert, etwa eine Antwortzeit, trifft zu, wenn er um mehr als die unter **Änderung gegenüber der vorherigen Prüfung** eingestellte Änderung über der vorherigen Prüfung liegt (mit **Größer als**) oder darunter (mit **Kleiner als**). Die Änderung ist ein **Wert in der Einheit der Prüfung**, etwa 200 ms, oder ein **Prozent der vorherigen Prüfung**, etwa 50 %, und 0 trifft bei jedem Anstieg oder Rückgang zu. **Gleich** und **Ungleich** vergleichen mit dem vorherigen Wert selbst.

Ein Filter, der wahr oder falsch ist, etwa **Ist online**, und ein Filter auf den Body, einen Header oder einen Ausdruck treffen bei der Prüfung zu, die die Bedingung zu erfüllen begann: **Ist online** auf **Falsch** trifft bei der Prüfung zu, bei der die Website ausfiel, und erst beim nächsten Ausfall wieder.

In beiden Fällen trifft es bei einer Prüfung zu, und bei der nächsten wirkt das Kriterium nicht mehr. Damit es den gesetzten Status hält oder seinen Vorfall offen lässt, geben Sie ihm eine eigene Wiederherstellungsbedingung: siehe [Wann sich ein Kriterium erholt](#wann-sich-ein-kriterium-erholt).

Gibt es im Fenster keine vorherige Prüfung, etwa bei der ersten Prüfung des Monitors, bei einer gerade hinzugefügten Sonde oder nach einer Lücke, entscheidet **Bei keinen Daten**: **Ignore** trifft nicht zu, **Auslöser** trifft zu, und **Treat As Zero** vergleicht so, als hätte die vorherige Prüfung 0 ergeben oder die Bedingung nicht erfüllt.

Der Satz unter den Einstellungen des Fensters gibt es wieder: „Prüfen: "Antwortzeit (in ms)" liegt mehr als 50 % über der vorherigen Prüfung“ oder „Prüfen: "Ist online" ist falsch bei dieser Prüfung, aber nicht bei der vorherigen“.

## Wann sich ein Kriterium erholt

Ein Kriterium hört auf zu wirken, sobald seine Filter nicht mehr zutreffen: Bei dieser Prüfung werden sein Vorfall und seine Warnung behoben, wenn **Vorfall automatisch beheben** und **Warnung automatisch beheben** eingeschaltet sind, und der Status des Monitors folgt den Kriterien, die dann zutreffen.

**Nur erholen, wenn eine eigene Bedingung erfüllt ist** hält das Kriterium wirksam, nachdem seine Filter nicht mehr zutreffen, bis die Filter unter **Erholt, wenn** zutreffen. Sie beginnen als Gegenteil der Filter des Kriteriums, über die letzten 10 Minuten, und können alles nutzen, was ein Filter bietet, etwa ein Fenster, das Prüfungen zählt. Ein Kriterium ist wirksam, solange der Monitor den Status hat, den es setzt, oder ein Vorfall oder eine Warnung offen ist, die es gemeldet hat. Solange es hält, ist es ein Treffer an seiner Stelle in der Liste: Ein Kriterium darüber, das zutrifft, übernimmt trotzdem.

Trifft kein Kriterium zu, das den Status ändert, behält ein Monitor, den ein Kriterium von seinem **Standard-Überwachungsstatus** weggebracht hat, seinen Status, solange er auch ein Kriterium hat, das ihn nur in diesen Status zurückbringt und nichts öffnet. Das ist der Erholungsabstand: Die Vorlagen lösen über 90 % aus und kommen bei höchstens 81 % zurück, sodass der Monitor bei 89 % bleibt, wo er ist. Seine Vorfälle und Warnungen werden trotzdem behoben, wenn ihr eigenes Kriterium nicht mehr zutrifft. Ein Monitor ohne ein solches Kriterium geht wie immer in seinen **Standard-Überwachungsstatus**.

## Nur an bestimmten Tagen und zu bestimmten Zeiten

**Diese Kriterien nur an bestimmten Tagen und zu bestimmten Zeiten auswerten** legt die Tage, eine **Startzeit** und eine **Endzeit** sowie eine **Zeitzone** fest, die mit Ihrer beginnt. Außerhalb dieser Zeiten wird das Kriterium wie ein deaktiviertes übersprungen: Es trifft auf nichts zu, also wird behoben, was es geöffnet hat, und das Auswertungsprotokoll vermerkt, dass es außerhalb seiner Zeiten lag. Die Zeiten werden auf der Uhr dieser Zeitzone gelesen, sodass 08:00 nach der Zeitumstellung 08:00 bleibt, und Zeiten, die früher enden, als sie beginnen, reichen bis in den nächsten Morgen.

Aktive Stunden, die über die API, Terraform oder den MCP-Server geschrieben werden, liegen an den Tagen, die sie nennen: `startTime` und `endTime` jedes wöchentlichen Fensters müssen in der `activeHoursTimezone` des Kriteriums auf seinen `startDay` und `endDay` fallen, sonst wird das Schreiben mit einem `400` abgelehnt, der das Kriterium und das Fenster nennt und eine Zeit am genannten Tag angibt, die gesendet werden kann. Ein weggelassener Tag wird aus seiner Zeit ergänzt. Ein Upgrade von OneUptime verschob jedes gespeicherte Fenster, dessen Zeiten auf einen anderen Tag fielen als den, den es nannte, und in keiner Zeitzone auf diesen Tag, zur selben Uhrzeit auf den Tag, den es nennt, und vermerkte das im Feed des Monitors. Ein Fenster, das eine Zeitzone erklären könnte, blieb unverändert, sodass das Kriterium weiter wie bisher ausgewertet wird: Das Kriterium zeigt **Aktive Stunden zu prüfen** neben seinen Zeiten, und seine Einstellungen sagen, als was das Fenster gespeichert wurde. Wählen Sie die gemeinten Tage und speichern Sie dann den Monitor.

## Wann Vorfälle und Warnungen öffnen und schließen

Ein Kriterium, das Vorfälle deklariert, öffnet einen, wenn es zutrifft. Sobald sich der Monitor erholt, schließt sich der Vorfall von selbst, wenn das Kriterium es so vorsieht.

```mermaid title="Das Leben eines Vorfalls, den ein Kriterium deklariert"
flowchart TB
    M["Eine Prüfung trifft<br/>das Kriterium"] --> Q{"Ist sein deklarierter<br/>Vorfall noch offen?"}
    Q -->|"Ja"| N["Nichts Neues öffnet sich"]
    Q -->|"Nein"| O["Ein neuer Vorfall<br/>öffnet sich"]
    O --> K["Spätere Prüfung trifft<br/>ein anderes oder keines"]
    N --> K
    K --> R{"Automatisch beheben<br/>eingeschaltet?"}
    R -->|"Ja"| X["Der Vorfall wird behoben"]
    R -->|"Nein"| H["Er bleibt offen, bis<br/>jemand ihn behebt"]
```

- **Einer nach dem anderen.** Solange ein Vorfall, den ein Kriterium deklariert hat, noch offen ist, deklariert dasselbe Kriterium bei einem erneuten Treffer keinen weiteren. Warnungen funktionieren genauso. Ein Monitor, der nach Host oder Payload-Feld gruppiert, hält einen pro Host oder Wert offen, und ein Kriterium eines Monitors für eingehende E-Mails mit **Für jede E-Mail einen neuen Vorfall eröffnen** öffnet einen pro E-Mail.
- **Schließen.** Bei einer späteren Prüfung, bei der ein anderes Kriterium zutrifft oder keines, wird ein Vorfall behoben, dessen Kriterium **Vorfall automatisch beheben** eingeschaltet hat, und ebenso eine Warnung mit **Warnung automatisch beheben**. Beide stehen unter **Weitere Felder** im Vorfall oder in der Warnung, und die Kriterien, mit denen ein neuer Monitor beginnt, haben sie eingeschaltet.
- **Wenn frühere Daten nicht gelesen werden können.** Manche Filter brauchen Daten aus der Zeit vor der Prüfung: einer, der ein Fenster von Prüfungen betrachtet, oder einer, der mit dem Normalen vergleicht. Solange OneUptime diese Daten nicht lesen kann, wird ein solches Kriterium nicht bewertet, außer seine anderen Filter entscheiden es: Es öffnet nichts, was es geöffnet hat, bleibt offen, und ein Status, den es gesetzt hat, bleibt bestehen. Die **Überwachungsprotokolle** sagen, welcher Filter es war. Dauert das eine Stunde, werden die Eigentümer des Monitors einmal benachrichtigt. Dasselbe gilt für einen [JavaScript-Ausdruck](/docs/monitor/javascript-expression), der mehr Zeit oder Speicher braucht, als er haben darf.
- **Das Kriterium, das handelt.** Bei einem Monitor, der beim ersten Treffer stoppt, deklariert das erste zutreffende Kriterium die Vorfälle der Prüfung und erstellt ihre Warnungen, auch wenn es keinen Status ändert und ein Kriterium darunter den Status setzt. Dieses öffnet bei der Prüfung nichts: Stellen Sie die Kriterien, die den Status ändern, über die, die nur warnen, das Schlimmste zuerst, wie bei einem neuen Monitor, dann kommen der Status einer Prüfung und ihr Vorfall vom selben Kriterium.
- **Mehrere Sonden.** Ein Monitor, den mehr als eine Sonde prüft, ändert sich nur, wenn seine Sonden übereinstimmen. Siehe [Wie Kriterien ausgewertet werden](/docs/monitor/create-monitor#wie-kriterien-ausgewertet-werden).
- **Ein übergeordneter Monitor, der ausgefallen ist.** Auf der Seite **Konfiguration → Abhängigkeiten** eines Monitors nennt **Hängt von Monitoren ab** die Monitore, auf die er angewiesen ist. Solange einer davon in einem Status ist, der unter **Unterdrücken, wenn der übergeordnete Status ist** steht (jeder Offline-Status, wenn das leer bleibt), öffnet der Monitor keine Vorfälle oder Warnungen. Sein Status ändert sich weiterhin, und was offen ist, wird weiterhin behoben.
- **Geplante Wartung.** Ein Monitor in einem laufenden Wartungsereignis wird nicht geprüft, daher laufen seine Kriterien nicht. Siehe [Geplante Wartung – Übersicht](/docs/scheduled-maintenance/index).

Um zu sehen, wie eine Prüfung bewertet wurde, öffnen Sie die **Übersicht** des Monitors: Die Karte **Monitor-Zusammenfassung** zeigt, welches Kriterium zutraf und was jedes getan hat, einschließlich eines Vorfalls, der übersprungen wurde, weil schon einer offen war. Bei einem Monitor, der Metriken prüft (ein Metrik-Monitor oder ein Monitor für einen Host, Kubernetes, Docker, Proxmox oder andere Infrastruktur), zeichnet die Karte oben in der Übersicht diese Metriken als Diagramm, mit dem Wert jedes Kriteriums als Linie. So sehen Sie, wie nah sie einem Treffer sind.

## Wer benachrichtigt wird, wenn der Monitor ausfällt

**Wenn das ausfällt** sagt in wenigen Sätzen, was passiert, wenn der Monitor ausfällt, und wer benachrichtigt wird: den Status, den er setzt, den Vorfall oder die Warnung, die er eröffnet, wer darüber eine E-Mail erhält und wen er alarmiert, mit Namen. Alles, was verhindern würde, dass jemand benachrichtigt wird, steht in einer eigenen Zeile, mit einem Link zu der Seite, auf der es sich beheben lässt. Sie finden es in der **Übersicht** eines Monitors, unter seinen Kriterien auf seiner Seite **Kriterien**, im Kriterienschritt von **Monitor erstellen** für den Monitor, den Sie gerade einrichten, und in der geführten Einrichtung für Websites.

Es ermittelt die Kette so, wie ein echter Vorfall oder eine echte Warnung sie durchläuft: mit den Eigentümerregeln, Datenschutzregeln, Beschriftungsregeln und Bereitschaftsregeln Ihres Projekts, der Vorfallsregel für Warnungen, die aus einer Warnung einen Vorfall macht, und damit, wen die erste Eskalationsregel jeder Bereitschaftsrichtlinie gerade erreicht. Eine Bereitschaftsregel, die nach den Eigentümern einer Warnung fragt (**Eigentümer der Warnung**), wird mit den Eigentümern abgeglichen, die die Warnung haben wird: den Personen und Teams, die ihre Kriterien nennen, den Eigentümern des Netzwerkgeräts, das der Monitor überwacht, und denen, die Eigentümerregeln hinzufügen. Ein Platzhalter im Titel, den erst eine Prüfung füllt, wird so angezeigt, wie er geschrieben ist. **Kette anzeigen** öffnet sie Zeile für Zeile:

| Zeile | Was sie sagt |
| --- | --- |
| **Status** | Der Status, den die Kriterien setzen. |
| **Öffnet** | Der Vorfall oder die Warnung, der Schweregrad in Klammern und der Titel. |
| **E-Mails** | Wen die E-Mail zur Erstellung erreicht: die Eigentümer, die Eigentümer, die Eigentümerregeln hinzufügen, oder die Projektinhaber, wenn es keine gibt. Wen die Alarmierung zuerst erreicht, der erhält nicht zusätzlich eine E-Mail als Eigentümer. |
| **Eigentümerregeln** | Die Eigentümerregeln, die Eigentümer hinzufügen. |
| **Privat** | Warum es privat ist: eine Datenschutzregel oder die Kriterien. Ein privater Vorfall erscheint auf keiner Statusseite und benachrichtigt keine Abonnenten, und nur seine Eigentümer, die Projektinhaber und die Projektadministratoren können ihn sehen. |
| **Beschriftungsregeln** | Die Beschriftungsregeln, deren Beschriftungen ändern, welche Bereitschaftsregeln alarmieren. |
| **Bereitschaftsregeln** | Die Bereitschaftsregeln, die darauf passen. Bei einer Regel, die auf die Eigentümer einer Warnung prüft, steht, welcher Eigentümer sie passen lässt. |
| **Bereitschaftsrichtlinie** | Jede Richtlinie, die diese Regeln ausführen: wen ihre erste und ihre späteren Eskalationsregeln gerade erreichen und auf welchem Weg, ob sie sich wiederholt, und wen sie nicht erreicht, und warum. |
| **Statusseiten** | Die Statusseiten, die es zeigen, jede mit der Monitor-Gruppe, über die sie den Monitor zeigt. |
| **Chat-Kanäle** | Passende Slack-, Microsoft Teams-, Mattermost- und Matrix-Benachrichtigungsregeln, die bei Statusänderungen, Vorfällen oder Warnungen senden. |
| **Gruppierungsregel** | Die Warnungs- oder Vorfalls-Gruppierungsregel, die den Vorfall oder die Warnung zu einer Episode gruppiert, und wen diese Episode alarmiert: die Episoden-Bereitschaftsregeln, die darauf passen, die Episoden-Beschriftungsregeln, deren Beschriftungen sie passen lassen, und jede Richtlinie, über die sie alarmiert, mit den Personen, die diese gerade erreicht. Die Zeile sagt auch, wen die eigene E-Mail zur Erstellung der Episode erreicht, welche Episoden-Eigentümerregeln ihre Eigentümer hinzufügen und welche Chat-Benachrichtigungsregeln über sie posten. Eine Regel, die die Episode erst öffnet, wenn mehrere passende Vorfälle oder Warnungen offen sind, nennt, wie viele. Ist bei einer Warnungs-Gruppierungsregel **Bei Episode statt jeder einzelnen Warnung benachrichtigen** eingeschaltet, sagt die Zeile auch, dass die Warnungen in der Episode nicht selbst alarmieren, keine E-Mails an Eigentümer senden und nichts im Chat posten. Ist bei einer Vorfalls-Gruppierungsregel **Episoden auf der Statusseite anzeigen** eingeschaltet, sagt die Zeile auch, welche Statusseiten die Episode zeigen, oder dass keine sie zeigt, weil sie privat ist. |
| **Vorfallsregel** | Bei einer Warnung: die Vorfallsregel für Warnungen, die daraus einen Vorfall eröffnet, sofort oder wenn die Warnung offen bleibt, und dieser Vorfall, beschrieben wie jeder Vorfall. |
| **Arbeitsabläufe** | Aktivierte Arbeitsabläufe, die ausgelöst werden, wenn dieser Monitor seinen Status ändert oder einen öffentlichen Vorfall, eine öffentliche Warnung oder eine öffentliche Episode eröffnet. |
| **Abhängigkeiten** | Übergeordnete Monitore, von denen dieser Monitor abhängt, mit Hinweis, wenn einer derzeit Warnungen unterdrückt. |
| **Wartung** | Laufende oder bevorstehende geplante Wartungsfenster, die diesen Monitor betreffen. |

### Was verhindert, dass jemand benachrichtigt wird

| Was es verhindert | Link |
| --- | --- |
| Keine Kriterien ändern den Status oder eröffnen einen Vorfall oder eine Warnung. | **Kriterien öffnen** |
| Niemand wird alarmiert: Keine Bereitschaftsregel passt, oder das Projekt hat noch keine Bereitschaftsrichtlinie. | **Alarmierung einrichten** |
| Der Monitor eröffnet Warnungen, und nur Vorfälle haben Bereitschaftsregeln. | **Alarmierung einrichten** |
| Eine Warnungs-Gruppierungsregel benachrichtigt bei der Episode statt bei jeder einzelnen Warnung, und für die Episode läuft keine Bereitschaftsrichtlinie. | **Gruppierungsregeln öffnen** |
| Eine Bereitschaftsrichtlinie hat keine Eskalationsregeln. | **Bereitschaftsrichtlinie öffnen** |
| Eine Bereitschaftsrichtlinie erreicht gerade niemanden. | **Bereitschaftsrichtlinie öffnen** |
| Eine Bereitschaftsrichtlinie erreicht gerade in einer späteren Eskalationsstufe niemanden. | **Bereitschaftsrichtlinie öffnen** |
| Bei einer Bereitschaftsrichtlinie ist die Wiederholung mit 0 Wiederholungen aktiviert, sodass sie nach einem Durchlauf stoppt. | **Bereitschaftsrichtlinie öffnen** |
| Jemand, den eine Richtlinie alarmiert, ist nicht erreichbar: Er hat sich abgemeldet, hat keine verifizierte Methode, wird nur dort alarmiert, wo die letzten Alarmierungen nicht zugestellt wurden, oder hat keine Regel für den Schweregrad in einem Projekt ohne Rückfallebene. | **Einsatzbereitschaft öffnen** |
| SMS, Anrufe, WhatsApp oder Telegram sind im Projekt ausgeschaltet. | **Benachrichtigungskanäle öffnen** |
| Das Projekt hat kein Guthaben mehr für SMS und Anrufe (OneUptime Cloud). | **Abrechnung öffnen** |
| Der Server kann noch keine E-Mails, SMS oder Anrufe senden, oder Push-Benachrichtigungen sind auf ihm ausgeschaltet. | **Admin-Dashboard öffnen**, für die Administratoren des Servers |

Eine Warnung, die eine Vorfallsregel für Warnungen in einen Vorfall verwandelt, der jemanden alarmiert, ist keine Unterbrechung: Stattdessen werden die Richtlinien des Vorfalls geprüft. Ebenso wenig ein Vorfall oder eine Warnung, für die nur die Episode alarmiert, die ihre Gruppierungsregel öffnet: Stattdessen werden die Richtlinien der Episode geprüft.

Eigentümer, die keine E-Mail erhalten, stehen nach den Unterbrechungen, jeweils mit dem Grund und der Stelle, an der sie genannt sind: jemand, der kein Mitglied des Projekts ist, ein Team, in dem niemand Mitglied ist (**Team öffnen**), oder ein Team eines anderen Projekts, genannt in den Kriterien (**Kriterien öffnen**), beim Netzwerkgerät, das der Monitor überwacht (**Netzwerkgerät öffnen**), oder durch eine Eigentümerregel (**Eigentümerregeln öffnen**). Die Eigentümer einer Episode stehen dort ebenso, genannt in ihrer Gruppierungsregel (**Gruppierungsregeln öffnen**) oder durch eine Episoden-Eigentümerregel. Die E-Mail geht trotzdem hinaus, an die Eigentümer, die sie erreicht, oder an die Projektinhaber, daher sind sie keine Unterbrechungen. Der Einrichtungsstatus listet sie ebenfalls auf, als Punkte, die behoben werden sollten.

### Erneut prüfen, und was Sie sehen

Die Antwort ist höchstens eine Minute alt, und **Erneut prüfen** ermittelt sie neu. Schlägt eine erneute Prüfung fehl, behält die Karte die letzte Antwort und sagt darunter, warum.

Die Karte nennt nur, was Sie lesen dürfen. Eine Bereitschaftsrichtlinie, eine Regel, eine Statusseite oder eine Monitor-Gruppe, die Sie nicht sehen können, behält ihren Platz ohne ihren Namen. Zu einem privaten Vorfall, einer privaten Warnung oder einer privaten Episode, die Sie nicht sehen werden, steht dort nur, dass sie geöffnet wird, wie schwer sie ist und dass sie privat ist, mit der Datenschutzregel, die sie privat macht. Wenn ein Eigentümer von einem Netzwerkgerät, Host, Cluster oder Dienst kommt, den Sie nicht sehen können, sagt die Karte, dass auch Eigentümer, die Sie nicht sehen können, eine E-Mail erhalten, ohne ihre Namen.

## Was ein Vorfall oder eine Warnung von der Prüfung behält

Ein Vorfall oder eine Warnung, die ein Monitor öffnet, behält die Prüfung, die sie geöffnet hat, sodass Sie das Warum noch sehen, lange nachdem die eigenen Protokolle des Monitors gelöscht sind. Unter der Grundursache nennt der Abschnitt **Auswertungsdetails** das Kriterium, das zutraf, und für jeden Filter, der zutraf, was die Prüfung gefunden hat. **Details anzeigen** ergänzt den Rest der Belege, die Filter, die nicht zutrafen, und die Prüfung selbst: die Anfrage, wann sie lief, von welcher Sonde und was zurückkam. Was ein Filter gefunden hat, kann Folgendes sein:

- **Das Feld.** Wo ein Filter **Antworttext** in einem JSON-Inhalt zutraf, etwa `checks[1].status`, oder der Header, in dem ein Filter **Antwort-Header-Wert** zutraf.
- **Die Werte.** Was jeder Wert, den ein **JavaScript-Ausdruck** liest, bei der Auswertung enthielt, etwa `responseBody.status = "down"`.
- **Ein Auszug.** Ein kurzes Stück der Antwort rund um die Übereinstimmung, die Übereinstimmung markiert: nie der ganze Inhalt.

Geheimnisse und personenbezogene Daten werden maskiert, bevor etwas behalten wird: Header wie `Authorization`, `Cookie` und `Set-Cookie`, Felder, deren Namen `password`, `token`, `key`, `session` oder `email` sagen, und Text, der wie ein Bearer-Token, ein JWT, eine Kartennummer oder eine E-Mail-Adresse aussieht. Die URL der Anfrage ist die, mit der der Monitor eingerichtet wurde, also bleibt `{{monitorSecrets.NAME}}` ein Name, und ein geheimer Abfragewert wird maskiert. Die **Überwachungsprotokolle** des Monitors und jeder Wert, den eine Grundursache zitiert, werden auf dieselbe Weise maskiert. Ein Vorfall oder eine Warnung, die von Hand geöffnet wurde oder bevor Auswertungsdetails behalten wurden, hat keine.

> [!TIP]
> Wenn die Antworten eines Website- oder API-Monitors selbst vertraulich sind, schalten Sie **Antwortinhalt behalten** auf der Karte **Antwortinhalt** seiner Seite **Erweitert → Einstellungen** aus. Seine Überwachungsprotokolle, Vorfälle und Warnungen behalten dann, welche Filter zutrafen, den Statuscode und die Antwortzeit, und keinen Teil der Antwort. Ein Monitor für eingehende Anfragen hat denselben Schalter für die Anfragen, die er empfängt: **Anfrageinhalt behalten**, auf der Karte **Anfrageinhalt**. Der Schalter gilt für die Prüfungen, die nach Ihrer Änderung laufen, und die Vorfälle und Warnungen, die danach geöffnet werden. Die letzte Anfrage in der Übersicht eines Monitors für eingehende Anfragen folgt dem Schalter sofort. Die eigene Datenbank von OneUptime enthält die letzte Prüfung jeder Sonde und die letzte Anfrage weiterhin vollständig, bis die nächste eintrifft, weil sie erneut beurteilt werden; was der Schalter weglässt, wird niemandem angezeigt.

## Wie lange jede Prüfung dauert

Die Auswertungszusammenfassung jeder Prüfung, unter **Zusammenfassung anzeigen** auf der Seite **Überwachungsprotokolle** des Monitors und für die letzte Prüfung auf seiner **Übersicht**, sagt, wann die Prüfung ausgewertet wurde, wie lange ihre Auswertung dauerte und, bei einem Monitor, der jeden Host, jeden Container oder jede Gruppe für sich beurteilt, wie viele Reihen sie beurteilt hat. Die Zeit läuft ab dem Moment, in dem OneUptime begann, die Daten der Prüfung zu lesen, bis es das Protokoll der Prüfung schrieb: das Lesen der Daten, das Beurteilen der Kriterien und das Öffnen von Vorfällen und Warnungen.

In den **Überwachungsprotokolle** zeigt die Spalte **Prüfdauer**, wie lange jede Prüfung dauerte, und markiert langsame Prüfungen. Ein Strich bedeutet, dass die Prüfdauer nicht aufgezeichnet wurde.

Wenn eine Auswertung für ihren Monitor zu lange dauert, warnt Sie ihre Zusammenfassung. Zu lange ist mehr als ein Zehntel der Zeit zwischen den Prüfungen des Monitors, nie weniger als 5 Sekunden und nie mehr als eine Minute:

| Monitor geprüft | Warnt nach |
| --- | --- |
| Jede Minute | 6 Sekunden |
| Alle 5 Minuten | 30 Sekunden |
| Alle 10 Minuten oder seltener | 1 Minute |
| Wenn seine Ergebnisse eintreffen, etwa bei eingehenden Anfragen und E-Mails | 5 Sekunden |

Ein Zehntel lässt einem Monitor Raum, um das Zehnfache zu wachsen, bevor seine Prüfungen einander in die Quere kommen und in Rückstand geraten, sodass Sie es früh erfahren. Unter 5 Sekunden ist eine Prüfung in Ordnung, wie groß sie auch ist: 16.000 Reihen zu beurteilen dauert etwa 2,5 Sekunden. Über eine Minute belegt sie so lange einen Worker und die Datenbanken, die sie liest, unabhängig von ihrem Intervall. Um sie zu beschleunigen, grenzen Sie die Filter ihrer Abfragen ein, gruppieren Sie nach weniger Attributen oder prüfen Sie seltener.

## Wann Sonden prüfen

Eine Sonde prüft nicht alle ihre Monitore im selben Moment. Jeder Monitor hat seine eigene Minute in seinem Intervall, berechnet aus der ID des Monitors: Einer, der alle 5 Minuten geprüft wird, ist zum Beispiel um :01, :06 und :11 an der Reihe, ein anderer um :03, :08 und :13. So hat eine Sonde in jeder Minute etwa gleich viele Monitore zu prüfen, statt viermal pro Stunde alle auf einmal, die alle 15 Minuten geprüft werden. Die Minute bleibt dieselbe, wenn OneUptime neu startet und nach einem Upgrade, und alle Sonden eines Monitors prüfen ihn in derselben Minute, damit sie sich über seinen Status einig werden können.

Jeder Monitor behält sein Intervall: Seine Prüfungen liegen genau so weit auseinander wie zuvor. Was sich verschiebt, ist, wann in seinem Intervall sie laufen, und zwar um weniger als eine Stunde: Ein Monitor, der jeden Tag geprüft wird, wird in der ersten Stunde nach Mitternacht UTC geprüft. Ein Monitor, der jede Minute geprüft wird, hat keine andere Minute, in die er rücken könnte, für ihn ändert sich nichts. Die **Übersicht** des Monitors zeigt, wann seine nächste Prüfung fällig ist.

Soll ein Monitor zu genauen Zeiten geprüft werden, setzen Sie sein Intervall über die [API](/docs/api-reference/api-reference) oder [Terraform](/docs/terraform/quick-start) auf einen Cron-Ausdruck, der sie nennt, in UTC. OneUptime hält ihn genau so ein, wie er geschrieben ist:

| Cron-Ausdruck | Wann der Monitor geprüft wird |
| --- | --- |
| `0,15,30,45 * * * *` | Jede Stunde um :00, :15, :30 und :45 |
| `0 0-23 * * *` | Jede Stunde, zur vollen Stunde |
| `0 0 * * 0-6` | Jeden Tag um 00:00 |
| `0 9 * * 1-5` | Montag bis Freitag um 09:00 |

Einer, der nur sagt, wie oft, wird verteilt, denn ihn setzt die Intervallliste im Dashboard: `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` oder `0 0 * * *`.

Direkt nach dem Upgrade auf eine Version von OneUptime, die diese Prüfungen verteilt, wird jeder Monitor noch einmal zu der Zeit geprüft, zu der ihn der alte Zeitplan fällig hatte, und von da an in seiner eigenen Minute.

## Wann Telemetrie-Monitore prüfen

Monitore, die Telemetrie lesen, etwa Logs-, Metriken-, Traces-, Kubernetes-, Host- und Docker-Monitore, werden nicht alle im selben Moment geprüft. Jeder hat seinen eigenen Moment in seinem Intervall, berechnet aus der ID des Monitors: Ein Monitor, der jede Minute geprüft wird, läuft in derselben Sekunde jeder Minute, einer, der alle 5 Minuten geprüft wird, im selben Moment jedes 5-Minuten-Abschnitts, und einer, der stündlich oder seltener geprüft wird, in den ersten 5 Minuten der Stunde oder des Tages, die sein Intervall nennt. Der Moment bleibt derselbe, wenn OneUptime neu startet, und auf jedem Server, sodass der Telemetriespeicher über die Minute verteilt nach und nach gelesen wird statt von allen Monitoren gleichzeitig.

Jeder Monitor behält sein Intervall: Seine Prüfungen liegen genau so weit auseinander wie zuvor. Jede Prüfung beurteilt das Zeitfenster, das in ihrem Moment endet, auch wenn sie später läuft, etwa während OneUptime ausgelastet ist oder wenn eine fehlgeschlagene Prüfung einige Sekunden später wiederholt wird. So deckt ein Fenster, das so lang ist wie das Intervall, genau die Zeit seit der vorigen Prüfung ab: Keine Daten werden zweimal beurteilt, und keine werden ausgelassen. Ein Fenster schließt seinen Anfang ein, aber nicht sein Ende, sodass Daten mit einem Zeitstempel genau in dem Moment, in dem ein Fenster endet und das nächste beginnt, einmal beurteilt werden, von der späteren Prüfung. Die Auswertungszusammenfassung einer Prüfung, unter **Zusammenfassung anzeigen** auf der Seite **Überwachungsprotokolle** des Monitors, sagt, welches Fenster sie beurteilt hat, und das sagt auch die Grundursache eines Vorfalls oder einer Warnung, die sie öffnet. Solange OneUptime beim Lesen der empfangenen Telemetrie mehr als eine Minute im Rückstand ist, endet das Fenster einer Prüfung stattdessen dort, wo OneUptime mit dem Lesen steht, sodass eine Prüfung nie Daten beurteilt, die noch darauf warten, gelesen zu werden. Wenn OneUptime so weit in Rückstand gerät, dass die nächste Prüfung eines Monitors fällig ist, bevor die vorige begonnen hat, läuft nur die vorige, für ihr eigenes Fenster, und das Fenster danach wird nicht geprüft.

Agents und Collectors senden Telemetrie in Paketen, daher treffen die letzten Sekunden eines Fensters erst nach seinem Ende ein. Eine Prüfung wartet auf sie, wenn die nächste sie nicht noch einmal liest, etwa bei einem Fenster von 1 Minute, das jede Minute geprüft wird: Sie beurteilt ihr Fenster 20 Sekunden nach dessen Ende, oder bis zu einer Minute danach, solange OneUptime das Empfangene noch speichert. Bei einem längeren Fenster, etwa von 5 Minuten bei einer Prüfung jede Minute, urteilt eine Prüfung sofort, und die nächste zählt mit, was verspätet eintrifft. Telemetrie zählt nach der Zeit, die sie trägt, nicht danach, wann sie eintrifft: Trifft Ihre mehr als 20 Sekunden verspätet ein, wählen Sie ein längeres Fenster. Sicherheitsereignisse zählen ab ihrem Eintreffen, ebenso ein Absturz, ein ANR oder ein Hänger einer mobilen App, der oft erst gesendet wird, wenn die App das nächste Mal geöffnet wird. Was mehr als einen Tag nach seinem Auftreten eintrifft, wird nicht gezählt.

Was sich verschiebt, ist, wann in seinem Intervall eine Prüfung läuft: bis zu ein Intervall später und nie mehr als 5 Minuten später. Ein Vorfall oder eine Warnung kann bis zu so viel später geöffnet werden, als wenn jede Prüfung zu Beginn ihres Intervalls liefe, und manchmal früher. Die **Übersicht** des Monitors zeigt, wann seine nächste Prüfung fällig ist.

Ein neuer Monitor wird wenige Sekunden nach dem Erstellen geprüft, für das Fenster, das dann endet, und danach in seinem eigenen Moment. Das gilt auch für einen Monitor, der Prüfungen verpasst hat, während er ausgeschaltet war oder während OneUptime gestoppt war. Wenn Sie das Intervall eines Monitors ändern, wechselt seine nächste Prüfung auf das neue Intervall. Direkt nach dem Upgrade auf eine Version von OneUptime, die Prüfungen verteilt, wird jeder Monitor noch einmal zu der Zeit geprüft, zu der ihn der alte Zeitplan fällig hatte, und von da an in seinem eigenen Moment.

## Die Kriterien eines Monitors ändern

:::steps
### Die Kriterienseite öffnen

Gehen Sie zu **Monitore** und öffnen Sie den Monitor. Klappen Sie in seinem Seitenmenü **Konfiguration** auf und klicken Sie auf **Kriterien**. Die Karte **Kriterien** zeigt jedes Kriterium, was es prüft und was es tut.

### Auf Überwachungskriterien bearbeiten klicken

Der Editor zeigt jedes Kriterium aufgeklappt. Klicken Sie auf den Kopf eines Kriteriums, um es auf eine Zeile einzuklappen: seinen Namen, wie viele Filter es hat und was es tut.

### Kriterien hinzufügen, ändern oder umsortieren

**Kriterien hinzufügen** fügt unten eines hinzu, aufgeklappt und nach seinem Filter benannt. Ziehen Sie ein Kriterium am Griff links, um es zu verschieben: Der erste Treffer gewinnt, setzen Sie also den schlimmsten Fall an den Anfang. **Kriterien löschen** entfernt eines; ein Monitor behält mindestens ein Kriterium.

### Die Kriterien speichern

Klicken Sie auf **Änderungen speichern**. Die nächste Prüfung wird nach den neuen Kriterien bewertet. Ein offener Vorfall oder eine offene Warnung, deren Kriterien Sie gelöscht haben, wird beim Speichern behoben, sofern sie sich automatisch beheben sollten, denn danach könnte nichts sie mehr beheben: Ihre Zeitleiste nennt den Grund.

### Den Monitor testen

Bei einem Monitor, den Sonden prüfen, klicken Sie auf der Karte auf **Monitor testen**: Der Test beginnt auf einer Sonde, die den Monitor prüft. Wählen Sie bei Bedarf unter **Sonde auswählen** eine andere und klicken Sie dann auf **Test ausführen**. **Überwachungs-Testergebnis** zeigt, was die Prüfung gefunden hat. Es sagt auch, welches Kriterium die Antwort erfüllt und was folgen würde: der Status, der Vorfall oder die Warnung und wer benachrichtigt wird.
:::

Ein manueller Monitor hat keine Kriterien: Sie setzen seinen Status selbst. Siehe [Status aktualisieren](/docs/monitor/manual-monitor#den-status-aktualisieren).

## Monitorstatus

Ein Monitor ist immer in einem der Status Ihres Projekts. Ein neues Projekt hat drei, vom gesündesten bis zum schlimmsten:

| Status | Platz | Farbe | Was OneUptime damit macht |
| --- | --- | --- | --- |
| **Betriebsbereit** | 1 | Grün | Neue Monitore beginnen darin, und er ist der **Standard-Überwachungsstatus** eines neuen Monitors. Vordefiniert. |
| **Beeinträchtigt** | 2 | Gelb | Nichts von selbst: Ein Kriterium von Ihnen setzt einen Monitor hierher. |
| **Offline** | 3 | Rot | Das Offline-Kriterium eines neuen Monitors setzt ihn hierher, und OneUptime behandelt einen Monitor darin als ausgefallen. Vordefiniert. |

Die Liste ist eine Reihenfolge. Wo Monitore gemeinsam angezeigt werden, gewinnt der Status, der in der Liste am weitesten unten steht: Eine Monitor-Gruppe, eine Statusseitengruppe und der Gesamtstatus einer Statusseite zeigen jeweils den schlimmsten Status ihrer Monitore.

### Wo ein Status zählt

| Wo | Was der Status entscheidet |
| --- | --- |
| Die Liste **Monitore** | Den aktuellen Status jedes Monitors. **Nicht betriebsbereit** listet die Monitore in jedem Status außer dem betriebsbereiten, mit einer roten Zahl daneben. Monitore mit ausgeschalteter Überwachung fehlen dort: Nichts prüft sie, und **Deaktiviert** listet sie. **Deaktiviert** steht im Seitenmenü unter **Alle Monitore**, mit einer grauen Zahl: Die Überwachung auszuschalten ist eine Entscheidung, kein Fehler. Neben **Nicht betriebsbereit**, unter **Aufmerksamkeit erforderlich**, listet **Sonden getrennt** die Monitore, deren aktivierte Sonden alle getrennt sind, und **Keine Sonde aktiviert** die Monitore, die keine aktivierte Sonde prüft: Ihre Sonden sind alle deaktiviert, oder sie haben keine. |
| Statusseiten | Die Farbe jeder Zeile und ihre Verfügbarkeit: Nur die Status in **Zählt als Ausfallzeit** der Seite zählen dagegen. Eine neue Statusseite beginnt mit jedem Status außer dem betriebsbereiten. Siehe [Auswählen, was auf der Seite angezeigt wird](/docs/status-pages/index#auswählen-was-auf-der-seite-erscheint). |
| Monitor-Gruppen | Den Status der Gruppe: den schlimmsten ihrer Monitore. Siehe [Monitor-Gruppen](/docs/monitor/monitor-groups). |
| Netzwerkstandorte | Die Integrität des Standorts, an dem der Monitor ist: Sein Status zählt dort neben den Netzwerkgeräten. Siehe [Monitore an einem Standort](/docs/monitor/network-sites#monitore-an-einem-standort). |
| SLOs | Die Ausfallzeit, die ein SLO zählt, aus seiner eigenen Liste von Status. Siehe [Welche Status als Ausfallzeit zählen](/docs/slo/introduction#welche-status-als-ausfallzeit-zählen). |
| Abhängigkeiten | Ob ein übergeordneter Monitor die Vorfälle und Warnungen seiner abhängigen Monitore zurückhält: standardmäßig, solange er in einem Offline-Status ist. |

Ein Status, den Sie später hinzufügen, wird nicht in die Liste **Zählt als Ausfallzeit** einer bestehenden Statusseite aufgenommen: Fügen Sie ihn dort selbst hinzu.

### Einen eigenen Status hinzufügen

:::steps
### Monitor-Status öffnen

Gehen Sie zu **Monitore → Einstellungen → Monitor-Status**. **Einstellungen** ist im Seitenmenü eingeklappt: Klappen Sie es zuerst auf. Die Karte **Monitorstatus** listet die Status vom gesündesten bis zum schlimmsten.

### Den Status erstellen

Klicken Sie auf **Monitor-Status erstellen** und füllen Sie **Name**, **Beschreibung** und **Farbe** aus. Der neue Status kommt direkt über den Offline-Status, sodass ein Ausfall weiterhin als das Schlimmste gilt.

### An seinen Platz setzen

Ziehen Sie den Status an seinem Griff. Ein Status weiter unten in der Liste gilt als schlimmer als jeder Status darüber.

### In einem Kriterium verwenden

Ein Status bewirkt nichts, bis ein Kriterium Monitore in ihn setzt. Wählen Sie ihn unter **Überwachungsstatus ändern in** bei dem Kriterium, das ihn setzen soll.
:::

Der betriebsbereite und der Offline-Status sind als **Vordefiniert** markiert: Sie können sie umbenennen und ihre Farbe ändern, aber nicht löschen. Über die API und Terraform können Sie weitere Status als betriebsbereit oder offline markieren, und ein Projekt behält von jeder Art immer mindestens einen. In OneUptime Cloud erfordert das Erstellen oder Ändern eines Status den Growth-Plan. Status verwalten können die Rollen Projektinhaber, Projektadministrator oder Monitor-Administrator oder eine benutzerdefinierte Rolle mit der passenden Berechtigung für Monitorstatus.

### Die Status-Zeitachse

Jede Statusänderung wird in der **Status-Zeitachse** des Monitors festgehalten: wann sie begann, wie lange sie dauerte, und **Ursache anzeigen** für das Kriterium, das sie gesetzt hat. **Monitor-Statusereignis erstellen** fügt einen Status von Hand hinzu. Ein Status, der dabei schon vorbei war, gehört nur zum Verlauf: Den Eigentümern des Monitors wird nicht gesagt, dass er diesen Status hat. Bei einem Monitor, den Sonden prüfen, setzt die nächste Prüfung, die ein Kriterium mit einem Status trifft, diesen Status wieder.

Eine Änderung des Monitorstatus benachrichtigt seine Eigentümer nur, wenn sie **Überwachungsstatus geändert** in ihren Benachrichtigungseinstellungen eingeschaltet haben: Es ist zu Beginn aus. Siehe [Was für ein neues Mitglied eingeschaltet ist](/docs/notifications/notification-settings#was-für-ein-neues-mitglied-eingeschaltet-ist).

## Einen Monitorstatus archivieren

Archivieren Sie einen Status, den Ihr Team nicht mehr verwenden soll, statt ihn zu löschen. Das Archivieren ändert keinen Monitor: Ein Monitor in diesem Status bleibt darin, bis sich sein Status ändert, und seine Statuszeitachse zeigt ihn weiterhin.

- **Archivieren** steht im Menü **⋯** der Zeile. Es fragt zuerst nach und listet die Monitorkriterien, Vorlagen und Statusseiten auf, die so eingerichtet sind, dass sie den Status verwenden: Sie verwenden ihn weiter, bis Sie sie ändern.
- **Niemand kann ihn erneut auswählen.** Ein Kriterium, das Statusmenü eines Monitors, der Monitorstatus eines Vorfalls oder Wartungsereignisses und die Ausfallstatus einer Statusseite lassen ihn weg. Die API, Terraform und MCP lehnen ihn ab.
- **Archivierte Status werden getrennt aufgeführt**, im eingeklappten Abschnitt **Archivierte Monitor-Status** unter der Tabelle. **Aus dem Archiv holen** stellt einen so wieder her, wie er war.
- **Die eingebauten Status lassen sich nicht archivieren.** Neue Monitore beginnen im Betriebsstatus, und OneUptime behandelt einen Monitor im Offline-Status als ausgefallen. Ihr **Archivieren** ist gesperrt, mit Begründung.

## Fehlerbehebung

:::details Die Website ist ausgefallen, aber der Monitor bleibt betriebsbereit
Ein Kriterium weiter oben in der Liste hat zuerst zugetroffen. Öffnen Sie **Konfiguration → Kriterien** und prüfen Sie die Reihenfolge: Das gesunde Kriterium kommt zuletzt. Prüfen Sie außerdem, dass beim Offline-Kriterium **Diese Kriterien aktivieren** eingeschaltet ist und seine Aktion **Wenn Filter übereinstimmen, Monitorstatus ändern.** mit einem gewählten Status eingeschaltet ist.
:::

:::details Kein Vorfall wurde geöffnet, als der Monitor ausfiel
Prüfen Sie das Kriterium, das zutraf: **Wenn Filter übereinstimmen, einen Vorfall deklarieren.** muss eingeschaltet sein. Ein Vorfall wird nicht deklariert, solange der Vorfall desselben Kriteriums noch offen ist, solange ein übergeordneter Monitor in **Hängt von Monitoren ab** ausgefallen ist oder solange der Monitor in geplanter Wartung ist. Die Karte **Monitor-Zusammenfassung** in der **Übersicht** des Monitors sagt, was davon zutraf.

Ein Kriterium darüber, das keinen Status ändert, etwa eine Warnung bei langsamen Antworten, kann zuerst zutreffen: Es erstellt seine Warnung, das Kriterium darunter setzt den Status und deklariert seinen Vorfall nur bei einer Prüfung, bei der es der erste Treffer ist. Ziehen Sie die Kriterien, die den Status ändern, über die, die nur warnen.
:::

:::details Der Monitor ging in seinen Standardstatus zurück, während eine Warnung offen blieb
Das Kriterium der Warnung ändert keinen Status, also hält es den Monitor nicht in dem Status, den eine frühere Prüfung gesetzt hat. Das erste Kriterium, das zutrifft und den Status ändert, setzt ihn, und wenn keines das tut, geht der Monitor in seinen **Standard-Überwachungsstatus**. Um einen Status zu halten, solange ein Problem andauert, geben Sie dem Kriterium, das ihn setzt, eine eigene Erholungsbedingung: siehe [Wann sich ein Kriterium erholt](#wann-sich-ein-kriterium-erholt).
:::

:::details Der Vorfall bleibt offen, nachdem sich der Monitor erholt hat
Öffnen Sie das Kriterium des Vorfalls und klappen Sie in seinem Vorfall **Weitere Felder** auf: **Vorfall automatisch beheben** muss eingeschaltet sein. Wird das Kriterium eines Vorfalls gelöscht oder eine Vorlage synchronisiert, die es nicht mehr hat, wird der Vorfall behoben, sofern er sich automatisch beheben sollte, und ebenso, wenn Sie den Vorfall über die API, Terraform oder die Synchronisierung einer Vorlage aus einem Kriterium herausnehmen, das Sie behalten. Einen, der von einer solchen Änderung in einer früheren Version von OneUptime offen geblieben ist oder von Hand behoben werden soll, beheben Sie selbst.
:::

:::details Die Schaltfläche zum Löschen von Offline ist gesperrt
**Betriebsbereit** und **Offline** sind vordefiniert: OneUptime setzt Monitore in sie, daher können sie umbenannt, aber nicht gelöscht werden. Löschen Sie stattdessen einen eigenen Status oder benennen Sie den vordefinierten um.
:::

## Nächste Schritte

:::cards
- [Einen Monitor erstellen](/docs/monitor/create-monitor): Die drei Schritte eines neuen Monitors.
- [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating): Werte aus der Prüfung in Titel und Beschreibungen einsetzen.
- [Monitor-Gruppen](/docs/monitor/monitor-groups): Mehrere Monitore zu einem Status zusammenfassen.
- [Vorfälle – Übersicht](/docs/incidents/index): Was passiert, nachdem ein Kriterium einen Vorfall deklariert.
:::
