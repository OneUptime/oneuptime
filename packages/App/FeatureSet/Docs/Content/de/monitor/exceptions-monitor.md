# Ausnahmen-Überwachung

Ein Ausnahmen-Monitor zählt die Ausnahmen, die Ihre Dienste an OneUptime melden und die zu Ihren Filtern passen – Meldung, Ausnahmetyp, Umgebung, Dienst –, über ein Zeitfenster. Erfüllt die Anzahl Ihre Kriterien, ändert er den Status des Monitors, erstellt eine Warnung oder eröffnet einen Vorfall. Damit warnen Sie bei jedem neuen Absturz in der Produktion, bei einem bestimmten Ausnahmetyp oder bei einem plötzlichen Anstieg der Fehler.

:::cards
- [Den Monitor erstellen](#einen-ausnahmen-monitor-erstellen): Wählen, welche Ausnahmen gezählt werden und wann gewarnt wird.
- [Umgebungen](#umgebungen): Den Monitor auf `production` beschränken.
- [Wie er ausgewertet wird](#wie-er-ausgewertet-wird): Was gezählt wird und was das Beheben einer Ausnahme bewirkt.
- [Kriterien](#kriterien): Die Bedingungen und die Voreinstellungen.
:::

## So funktioniert es

```mermaid title="Jede Minute zählt und prüft ein Ausnahmen-Monitor"
flowchart TB
    App["Ihre Dienste"] -->|OpenTelemetry| Store[("Ausnahmen in OneUptime")]
    Store --> Skip["Behobene und archivierte<br/>Ausnahmen auslassen"]
    Skip --> Count["Passende Ausnahmen<br/>im Zeitfenster zählen"]
    Count --> Check{"Kriterien erfüllt?"}
    Check -->|"Erster Treffer"| Act["Status ändern,<br/>Warnung oder Vorfall"]
    Check -->|Keiner| Default["Standardstatus"]
```

Jede Minute zählt OneUptime die Ausnahmen, die zu den Filtern des Monitors passen und innerhalb seines Zeitfensters aufgetreten sind, und lässt dabei Ausnahmen aus, die Sie als behoben markiert oder archiviert haben. Diese Anzahl prüft es von oben nach unten gegen die Kriterien des Monitors, und das erste passende Kriterium entscheidet, was geschieht. Passt keines, kehrt der Monitor zu seinem Standardstatus zurück.

## Bevor Sie beginnen

- Ihre Dienste senden Ausnahmen über OpenTelemetry an OneUptime. Siehe [OpenTelemetry](/docs/telemetry/open-telemetry).
- Um einen Monitor auf eine Umgebung zu beschränken, müssen Ihre Dienste das Ressourcenattribut `deployment.environment` setzen.

## Einen Ausnahmen-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**. Oder klicken Sie auf der Seite einer Ausnahme neben **Beheben** auf **Monitor erstellen**: Der neue Monitor überwacht von Anfang an den Typ dieser Ausnahme in ihrem Dienst und alarmiert, wenn sie wieder auftritt.

### Exceptions wählen

Klicken Sie unter **Monitortyp** auf **Weitere Monitortypen** und wählen Sie **Ausnahmen** unter **Telemetrie**, oder tippen Sie `exceptions` in das Suchfeld. Geben Sie einen **Name** ein und klicken Sie dann auf **Weiter**.

### Wählen, worüber der Monitor informiert

Wählen Sie unter **Worüber soll dieser Monitor Sie informieren?** **Jede Ausnahme** oder **Zu viele Ausnahmen**. Jede Wahl füllt die Regel aus, die Sie darunter ändern können. Wählen Sie **Etwas anderes**, um sie selbst einzurichten. **Eine neue Ausnahme**, **Eine behobene Ausnahme kommt zurück** und **Ausnahmen steigen sprunghaft** alarmieren bei einer Ausnahme, die zum ersten Mal auftritt, bei einer, die nach ihrer Behebung zurückkommt, und bei einem Anstieg weit über das, was für diese Stunde der Woche normal ist.

### Die zu zählenden Ausnahmen wählen

Legen Sie in **Zu überwachende Ausnahmen** die Felder **Meldung enthält**, **Ausnahmetypen** und **Umgebungen** fest. Ein leer gelassener Filter passt auf jede Ausnahme. **Passende Ausnahmen** unter den Filtern zeigt die Ausnahmen, auf die sie gerade passen.

### Weiter eingrenzen (optional)

Öffnen Sie **Weitere Felder**, um nach Telemetrie-Dienst oder Infrastruktur-Entität zu filtern, um nur nicht behandelte Ausnahmen zu zählen oder einige Typen auszuschließen, oder um auch behobene und archivierte Ausnahmen zu zählen.

### Festlegen, wann alarmiert wird

Wählen Sie in **Wann alarmieren** eine **Bedingung**, die **Anzahl der Ausnahmen** und ein **Zeitfenster**. Der Satz darunter gibt die Regel in einfachen Worten wieder. Das Diagramm darunter zählt die passenden Ausnahmen in jedem Fenster der letzten Stunden, zeichnet die Zahl der Regel als Linie ein und sagt, wie oft die Regel alarmiert hätte. Seine Schaltfläche schlägt eine Zahl vor, die die Regel in dieser Zeit nicht überschritten hätte. **Warnung bei** legt fest, was die Regel vergleicht: **Ausnahmen**, **Neue Ausnahmen**, **Zurückgekommene Ausnahmen** oder **Ein Anstieg über das Übliche**. Das Diagramm wird nur für **Ausnahmen** gezeichnet. Mit **Ungewöhnlich hoch**, wie es **Ausnahmen steigen sprunghaft** einrichtet, gibt es keine Zahl einzugeben: Wählen Sie stattdessen eine **Empfindlichkeit**.

### Wählen, was passiert

Wählen Sie in **Was passiert** **Warnung erstellen**, **Vorfall melden** oder **Beide**, und geben Sie ihr einen Titel und einen Schweregrad. Solange die Regel zutrifft, zeigt der Monitor den Status unter **Weitere Felder**; trifft sie nicht mehr zu, kehrt der Monitor zu seinem Standardstatus zurück, und die Warnung oder der Vorfall behebt sich selbst.

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. Der Monitor öffnet sich auf seiner Seite **Übersicht**, und seine erste Auswertung läuft innerhalb einer Minute.
:::

## Was er abfragt

| Feld | Worauf es passt | Standard |
| --- | --- | --- |
| **Meldung enthält** | Ausnahmen, deren Meldung diesen Text enthält, ohne Beachtung der Groß-/Kleinschreibung. | Leer: jede Ausnahme |
| **Ausnahmetypen** | Ausnahmen eines dieser Typen, durch Kommas getrennt, etwa `TypeError, NullReferenceException`. Der Typname muss genau übereinstimmen. | Leer: jeder Typ |
| **Umgebungen** | Ausnahmen aus einer dieser Umgebungen, durch Kommas getrennt – siehe [Umgebungen](#umgebungen). | Leer: jede Umgebung |
| **Zeitfenster** (in **Wann alarmieren**) | Ausnahmen der letzten 5 Sekunden bis zu den letzten 24 Stunden. | **Letzte 5 Minuten** |
| **Nach Dienst filtern** (unter **Weitere Felder**) | Ausnahmen von einem der gewählten Dienste. | Leer: jeder Dienst |
| **Nach Infrastruktur-Entität filtern** (unter **Weitere Felder**) | Ausnahmen von einem der gewählten Hosts, Pods, Container und anderen Entitäten. | Leer: jede Entität |
| **Nur nicht behandelte Ausnahmen** (unter **Weitere Felder**) | Nur die Ausnahmen, die nicht abgefangen wurden, etwa ein Absturz: die, die der Ausnahmen-Explorer als **Nicht behandelt** markiert. Eine Ausnahme, die nicht angibt, ob sie abgefangen wurde, zählt als behandelt. | Aus |
| **Ausnahmetypen ausschließen** (unter **Weitere Felder**) | Nicht die Ausnahmen dieser Typen, durch Kommas getrennt, etwa `ANR, Hang`. Der Typname muss genau übereinstimmen. Ein hier aufgeführter Typ wird auch dann ausgeschlossen, wenn **Ausnahmetypen** ihn ebenfalls aufführt. | Leer: kein Typ wird ausgeschlossen |
| **Behobene Ausnahmen einbeziehen** (unter **Weitere Felder**) | Auch Ausnahmen zählen, die als behoben markiert sind. | Aus |
| **Archivierte Ausnahmen einbeziehen** (unter **Weitere Felder**) | Auch Ausnahmen zählen, die archiviert sind. | Aus |

Alle Filter, die Sie festlegen, müssen passen, damit eine Ausnahme gezählt wird.

### Umgebungen

Umgebungen stammen aus dem OpenTelemetry-Ressourcenattribut `deployment.environment` jeder Ausnahme – demselben Wert, nach dem der Ausnahmen-Explorer mit `env:production` filtert. Geben Sie eine Umgebung oder mehrere durch Kommas getrennt ein; eine Ausnahme wird gezählt, wenn ihre Umgebung zu einer davon passt.

Der Abgleich ist exakt und unterscheidet Groß-/Kleinschreibung: `production` passt nicht auf `Production` oder `prod`. Ausnahmen ohne Umgebung werden nicht gezählt, wenn dieser Filter gesetzt ist. Lassen Sie ihn leer, um Ausnahmen aus jeder Umgebung zu zählen, auch solche ohne Umgebung.

Der Umgebungsfilter wird mit jedem anderen Filter kombiniert, sodass ein Monitor, der auf einen Telemetrie-Dienst und `production` beschränkt ist, nur die Produktionsausnahmen dieses Dienstes zählt.

Wenn Sie den Monitor über die API erstellen, setzen Sie `environments` im `exceptionMonitor` des Schritts auf eine Liste von Umgebungsnamen:

```json
{
  "exceptionMonitor": {
    "telemetryServiceIds": [],
    "environments": ["production"],
    "exceptionTypes": [],
    "message": "",
    "includeResolved": false,
    "includeArchived": false,
    "lastXSecondsOfExceptions": 300
  }
}
```

Über die API ist **Nur nicht behandelte Ausnahmen** `unhandledOnly` und **Ausnahmetypen ausschließen** `excludedExceptionTypes`, eine Liste von Typnamen. Die Empfehlung **App Crashes** einer mobilen App setzt beides, um ihre Abstürze zu zählen und nicht ihre Hänger:

```json
{
  "exceptionMonitor": {
    "unhandledOnly": true,
    "excludedExceptionTypes": ["ANR", "Hang"]
  }
}
```

## Wie er ausgewertet wird

- **Jede Minute.** Ein Ausnahmen-Monitor wird nicht von Sonden geprüft, deshalb hat er kein Intervall zum Einstellen und keine Seite **Sonden & Intervall**.
- **Vorkommen, nicht Ausnahmetypen.** Der Monitor zählt jedes Mal, wenn eine passende Ausnahme innerhalb des **Zeitfenster** aufgetreten ist. Eine Ausnahme, die 40-mal geworfen wurde, zählt 40.
- **Der Absturz einer mobilen App zählt, wenn er eintrifft.** Eine App, die abstürzt, sendet den Absturz, wenn sie das nächste Mal geöffnet wird, oft Stunden später, mit dem Zeitpunkt, zu dem er passiert ist. Deshalb zählen ihre Abstürze, ANRs und Hänger in dem Fenster, in dem sie eintreffen, jeder einmal, auch für **Neue Ausnahmen** und die Anteile der Sitzungen und der Installationen, und die Warnung sagt, wann sie passiert sind. Was mehr als einen Tag nach seinem Auftreten eintrifft, wird nicht gezählt, sodass eine Schublade alter Geräte, die eingeschaltet werden, niemanden alarmiert. Das gilt auch für Abstürze, die [die SDKs von Sentry](/docs/telemetry/compatible-endpoints#sentry-sdks) melden.
- **Behobene und archivierte Ausnahmen werden ausgelassen.** Sofern Sie nicht **Behobene Ausnahmen einbeziehen** oder **Archivierte Ausnahmen einbeziehen** einschalten, zählen die Vorkommen einer Ausnahme, die Sie als behoben markiert oder archiviert haben, nicht. Eine Ausnahme als behoben zu markieren kann daher den Vorfall schließen, den sie eröffnet hat. Tritt eine behobene Ausnahme erneut auf, wird sie automatisch wieder auf unbehoben gesetzt und wieder gezählt.
- **Keine Ausnahmen ergeben die Anzahl 0.**
- **Die eigene Ausfallzeit von OneUptime ist keine Stille.** Solange das Zeitfenster Zeit enthält, in der OneUptime selbst keine Daten empfangen hat – weil es neu startete, aktualisiert wurde oder einen Rückstand aufholte –, wartet die Prüfung: Der Status ändert sich nicht, und kein Vorfall und keine Warnung wird eröffnet oder behoben. Siehe [Wenn OneUptime keine Daten empfängt](/docs/monitor/when-oneuptime-is-not-receiving).
- **Kriterien von oben nach unten.** Das erste passende Kriterium entscheidet; stellen Sie also das schwerwiegendste nach oben.

Jede Statusänderung wird mit ihrem Grund in der **Status-Zeitachse** des Monitors festgehalten.

## Kriterien

Die Kriterien eines Ausnahmen-Monitors haben acht Arten von **Filtertyp**: **Anzahl der Ausnahmen**, die Anzahl der Ausnahmen, die im Fenster gepasst haben, sowie **Neue Ausnahmen**, **Erneut aufgetretene Ausnahmen**, **Anstieg der Ausnahmen (in %)**, **Sitzungen mit Ausnahmen (in %)**, **Sitzungen**, **Installationen mit Ausnahmen (in %)** und **Installationen**, die unten beschrieben sind. **Wann alarmieren** richtet ein Kriterium ein, dessen **Bedingung** **Mehr als**, **Mindestens**, **Weniger als**, **Höchstens**, **Genau**, **Ungewöhnlich hoch**, **Ungewöhnlich niedrig** oder **Ungewöhnlich hoch oder niedrig** lautet. Für mehrere Kriterien oder eines mit mehr als einem Filter klicken Sie in **Was passiert** unter **Weitere Felder** auf **Als eigene Kriterien bearbeiten**: Jedes Kriterium dort hat eine **Filterbedingung** und einen **Wert**.

| Filterbedingung | Passt, wenn die Anzahl der Ausnahmen … |
| --- | --- |
| **Größer als** | über dem Wert liegt |
| **Größer als oder gleich** | den Wert erreicht oder darüber liegt |
| **Kleiner als** | unter dem Wert liegt |
| **Kleiner als oder gleich** | den Wert erreicht oder darunter liegt |
| **Gleich** | genau dem Wert entspricht |
| **Ungleich** | alles außer dem Wert ist |
| **Anomal hoch** | über dem Bereich liegt, der für diese Stunde der Woche erwartet wird |
| **Anomal niedrig** | unter diesem Bereich liegt |
| **Anomal** | außerhalb dieses Bereichs liegt, in die eine oder andere Richtung |

Die Anomaliebedingungen haben keinen **Wert**. Wählen Sie eine **Empfindlichkeit** – Niedrig, Mittel (der Standard) oder Hoch – und, in den eigenen Kriterien, ein **Baseline-Fenster** von 14 (der Standard), 28, 60 oder 90 Tagen. Nur **Anzahl der Ausnahmen** hat sie: siehe [Sprünge gegenüber dem Normalen](#sprünge-gegenüber-dem-normalen).

Ein in „Monitor erstellen“ angelegter Ausnahmen-Monitor beginnt mit der Regel dessen, was Sie unter **Worüber soll dieser Monitor Sie informieren?** gewählt haben:

| Auswahl | Regel | Was passiert |
| --- | --- | --- |
| **Jede Ausnahme** | **Mehr als** `0` in **Letzte 5 Minuten** | Erstellt eine Warnung, die sich selbst behebt |
| **Zu viele Ausnahmen** | **Mehr als** `20` in **Letzte 5 Minuten** | Erstellt eine Warnung, die sich selbst behebt |
| **Eine neue Ausnahme** | **Neue Ausnahmen**: **Mehr als** `0` in **Letzte 10 Minuten** | Erstellt eine Warnung, die sich selbst behebt |
| **Eine behobene Ausnahme kommt zurück** | **Zurückgekommene Ausnahmen**: **Mehr als** `0` in **Letzte 10 Minuten** | Erstellt eine Warnung, die sich selbst behebt |
| **Ausnahmen steigen sprunghaft** | **Ungewöhnlich hoch** in **Letzte 15 Minuten** | Erstellt eine Warnung, die sich selbst behebt |

Ein über die API oder Terraform angelegter Ausnahmen-Monitor hat nur die Kriterien, die Sie ihm geben. Ohne Kriterien wird er nie ausgewertet und bleibt in dem Status, in dem er begonnen hat. Diese beiden sind ein Anfang:

| Kriterium | Filter | Wirkung |
| --- | --- | --- |
| Prüfen, ob bei … Ausnahmen auftreten | **Anzahl der Ausnahmen** **Größer als** `0` | Setzt den Monitor auf offline und eröffnet einen Vorfall, der automatisch behoben wird |
| Prüfen, ob bei … keine Ausnahmen auftreten | **Anzahl der Ausnahmen** **Gleich** `0` | Setzt den Monitor auf online |

## Neue, zurückgekommene und sprunghaft steigende Ausnahmen

Neben der Anzahl der Ausnahmen kann ein Ausnahmen-Monitor bei dem alarmieren, womit ein Error-Tracker beginnt. Jedes wird nur gelesen, wenn ein Kriterium es prüft.

| Filtertyp | Was es im Fenster zählt |
| --- | --- |
| **Neue Ausnahmen** | Passende Ausnahmen, die zum ersten Mal gesehen wurden und weder behoben noch archiviert sind. |
| **Erneut aufgetretene Ausnahmen** | Passende Ausnahmen, die Sie behoben haben, die zurückkamen und noch offen sind. |
| **Anstieg der Ausnahmen (in %)** | Wie weit die Anzahl passender Ausnahmen über der üblichen liegt: der Tag vor dem Fenster, je Fenster seiner Länge, mindestens eine. Zehn Ausnahmen nach einem ruhigen Tag ergeben 900 %. |

Neue und zurückgekommene Ausnahmen werden nach Dienst, Ausnahmetyp, Umgebung und Meldung gefiltert und auch nach Infrastruktur-Entität: Eine Ausnahme zählt, wenn eines ihrer Vorkommen im Fenster von einer der gewählten Entitäten kam.

## Ein Anteil der Sitzungen

Eine App auf Tausenden von Handys hat immer einige Abstürze, deshalb will ihr Team erfahren, wenn die Rate steigt. Für eine App, deren Spans `session.id` tragen, etwa eine mobile App, kann ein Ausnahmen-Monitor beim Anteil der Sitzungen alarmieren, in denen eine Ausnahme aufgetreten ist. Beide werden nur gelesen, wenn ein Kriterium sie prüft.

| Filtertyp | Was es im Fenster liest |
| --- | --- |
| **Sitzungen mit Ausnahmen (in %)** | Der Anteil der Sitzungen des Fensters, in denen eine passende Ausnahme aufgetreten ist. Ohne Sitzung im Fenster gibt es keinen Anteil, und kein Kriterium, das ihn prüft, trifft zu. |
| **Sitzungen** | Die Sitzungen des Fensters: die verschiedenen `session.id` der Spans der Dienste des Monitors. Kombinieren Sie diesen Filtertyp mit dem Anteil, damit der Anteil weniger Sitzungen keine Warnung auslöst. |

Mit eingeschaltetem **Nur nicht behandelte Ausnahmen** und ausgeschlossenen Typen `ANR` und `Hang` ist der Anteil die Absturzrate einer mobilen App. Die Empfehlung **App Crash Rate** einer mobilen App alarmiert, wenn mehr als 1,09 % der Sitzungen einer Stunde abstürzen, die Rate, die Android vitals als schlechtes Verhalten wertet, sobald die Stunde mindestens 250 Sitzungen hat. **App ANR Rate** zählt nur `ANR` und `Hang`, über 0,47 %. Um eine solche Regel selbst zu schreiben, wählen Sie in **Wann alarmieren** unter **Warnung bei** die Option **Ein Anteil der Sitzungen**.

## Ein Anteil der Installationen

Auf einen Tag gerechnet ist die Rate, die Android vitals bewertet und die Play Console anzeigt, der Anteil der Installationen einer App, die abgestürzt sind: Stürzt die App einer Person fünfmal ab, ist das eine abgestürzte Installation. Für eine mobile App, deren Telemetrie ihre Installation nennt, kann ein Ausnahmen-Monitor bei diesem Anteil alarmieren, neben dem Anteil der Sitzungen oder an seiner Stelle.

| Filtertyp | Was es im Fenster liest |
| --- | --- |
| **Installationen mit Ausnahmen (in %)** | Der Anteil der Installationen des Fensters, auf denen eine passende Ausnahme aufgetreten ist. Ohne Installation im Fenster gibt es keinen Anteil, und kein Kriterium, das ihn prüft, trifft zu. |
| **Installationen** | Die Installationen des Fensters: die verschiedenen Installationen, die die Spans der Dienste des Monitors nennen. Kombinieren Sie diesen Filtertyp mit dem Anteil, damit der Anteil weniger Installationen keine Warnung auslöst. |

Eine Installation ist, was die Ressource der App angibt: die `app.installation.id`, die OpenTelemetry Android ab Version 1.1 setzt, sonst die `device.id` einer iOS-App, ihre Anbieter-ID. Eine Android-Installation endet, wenn die App deinstalliert wird, daher ist eine Neuinstallation eine neue Installation. Eine iOS-Installation besteht, solange eine der Apps des Anbieters auf dem Gerät bleibt: Wird die einzige neu installiert, ist das eine neue Installation, wird eine von zweien neu installiert, nicht. Eine Installation gehört zum Fenster, wenn ihre App darin einen Span gesendet hat. Ein Absturz zählt auch dann, wenn seine Installation keinen gesendet hat, wie ein iOS-Absturz, den MetricKit einen Tag später meldet, und der Anteil übersteigt nie 100 %.

**Daily Crash Rate** alarmiert, wenn an einem Tag mehr als 1,09 % von mindestens 250 Installationen abstürzen, und **Daily ANR Rate**, wenn mehr als 0,47 % von ihnen einen ANR oder einen Hänger haben. Um eine solche Regel selbst zu schreiben, wählen Sie in **Wann alarmieren** unter **Warnung bei** die Option **Ein Anteil der Installationen**.

## Sprünge gegenüber dem Normalen

**Ausnahmen steigen sprunghaft** vergleicht das Fenster mit denselben Stunden der Wochen davor, nicht mit einer festen Zahl. Eine Spitze am Montagmorgen ist an einem Montagmorgen normal, dieselbe Anzahl um 3 Uhr an einem Sonntag nicht, und ein langsamer Anstieg über mehrere Tage zeigt sich, sobald er den Bereich der letzten Woche verlässt.

| Einstellung | Was sie bewirkt | Standard |
| --- | --- | --- |
| **Empfindlichkeit** | Wie weit außerhalb des üblichen Bereichs ein Fenster liegen muss: 4 Standardabweichungen bei Niedrig, 3 bei Mittel, 2 bei Hoch. | Mittel |
| **Baseline-Fenster** (unter **Weitere Felder**) | Aus wie viel Verlauf gelernt wird: 14, 28, 60 oder 90 Tage. | 14 Tage |
| **Standardabweichungen** (unter **Weitere Felder**) | Eine eigene Zahl anstelle dessen, was **Empfindlichkeit** festlegt. | Leer |
| **Mindestzahl an Ausnahmen** (unter **Weitere Felder**) | Die wenigsten Ausnahmen in einem Fenster, die alarmieren können: 20 bei Niedrig, 10 bei Mittel, 5 bei Hoch. | Leer |

- **Es nutzt Ihre Filter.** Der Verlauf wird mit den eigenen Filtern des Monitors gelesen, daher wird ein Monitor auf einen Ausnahmetyp mit dem Verlauf dieses Typs verglichen, und behobene und archivierte Ausnahmen bleiben bei beidem außen vor.
- **Ruhige Zeit zählt.** Ein Fenster ohne Ausnahmen gehört zum Normalen, daher bleibt der Bereich eines ruhigen Dienstes klein. Seine ersten Ausnahmen alarmieren wegen **Mindestzahl an Ausnahmen** nicht, ein echter Schub schon.
- **Ein neuer Dienst wartet.** Bis ein Dienst zwei Wochen Verlauf hat, lernt das Kriterium noch und löst nicht aus, egal wie viele Ausnahmen er wirft. Der Verlauf reicht nur so weit zurück, wie OneUptime Ausnahmen aufbewahrt: 15 Tage, sofern Sie das nicht geändert haben, und ein Dienst mit weniger als zwei Wochen Aufbewahrung hat nie genug.
- **Die Warnung sagt, warum.** Sie nennt den erwarteten Bereich und wie weit das Fenster außerhalb lag. Jede Prüfung schreibt dasselbe in die **Status-Zeitachse**, oder dass sie noch lernt.

## Ein Beispiel: nur Produktionsausnahmen

Sie wollen einen Vorfall, wann immer die API in der Produktion eine Ausnahme wirft, und nichts für Staging. Sie wählen **Jede Ausnahme**, setzen **Umgebungen** auf `production`, belassen das **Zeitfenster** bei **Letzte 5 Minuten** und wählen unter **Was passiert** **Vorfall melden**. In den letzten fünf Minuten:

| Ausnahmen | Umgebung | Zustand | Gezählt? |
| --- | --- | --- | --- |
| `TypeError` × 3 | `production` | Aktiv | Ja: 3 |
| `TypeError` × 40 | `staging` | Aktiv | Nein: eine andere Umgebung |
| `TimeoutError` × 2 | keine | Aktiv | Nein: keine Umgebung |
| `NullReferenceException` × 4 | `production` | Nach ihrem Auftreten behoben | Nein: behoben |

Die **Anzahl der Ausnahmen** ist 3, also passt **Mehr als** `0`: Der Monitor geht offline, und ein Vorfall wird eröffnet. Sobald fünf Minuten ohne aktive Produktionsausnahme vergangen sind, trifft die Regel nicht mehr zu, der Monitor kehrt zu seinem Standardstatus zurück und der Vorfall behebt sich selbst.

## Fehlerbehebung

:::details Ausnahmen erscheinen im Explorer, aber der Monitor zählt 0
Vergleichen Sie den Wert von **Umgebungen** mit dem Filter `env:` des Explorers: Der Abgleich ist exakt und unterscheidet Groß-/Kleinschreibung, und Ausnahmen ohne Umgebung werden ausgelassen, wenn der Filter gesetzt ist. Prüfen Sie dann, ob diese Ausnahmen behoben oder archiviert sind. Öffnen Sie die Seite **Kriterien** des Monitors (unter **Konfiguration**) und klicken Sie auf **Kriterien bearbeiten**: **Passende Ausnahmen** zeigt, worauf die Filter passen.
:::

:::details Der Vorfall wurde behoben, als ich die Ausnahme behoben habe
Das ist so gewollt. Behobene Ausnahmen werden nicht gezählt, also fiel die Anzahl, und das Kriterium passte nicht mehr. Tritt die Ausnahme erneut auf, wird sie wieder auf unbehoben gesetzt und wieder gezählt. Schalten Sie **Behobene Ausnahmen einbeziehen** ein, um sie trotzdem zu zählen.
:::

:::details Ein Filter nach Ausnahmetyp passt auf nichts
**Ausnahmetypen** werden exakt abgeglichen, mit dem Typnamen, mit dem die Ausnahme gemeldet wurde, etwa `TypeError`. Kopieren Sie den Typ aus dem Ausnahmen-Explorer.
:::

:::details Eine Regel für sprunghaft steigende Ausnahmen alarmiert nie
Sehen Sie in der **Status-Zeitachse** nach: Dort steht der erwartete Bereich, die Anzahl, die für eine Warnung nötig ist, oder dass die Regel noch lernt. Ein Dienst braucht zwei Wochen Verlauf, eine Aufbewahrung von unter zwei Wochen lässt ihn also weiter lernen. Bleibt die Anzahl unter **Mindestzahl an Ausnahmen**, senken Sie sie unter **Weitere Felder** oder wählen Sie eine höhere **Empfindlichkeit**.
:::

## Nächste Schritte

:::cards
- [Traces-Überwachung](/docs/monitor/traces-monitor): Auf fehlschlagende Spans und Endpunkte warnen.
- [Logs-Überwachung](/docs/monitor/logs-monitor): Auf Log-Volumen und -Inhalt warnen.
- [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating): Nützliche Titel und Beschreibungen für Warnungen schreiben.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Ausnahmen an OneUptime senden.
:::
