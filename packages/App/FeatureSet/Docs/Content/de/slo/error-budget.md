# Fehlerbudgets

Das Fehlerbudget ist die Ausfallzeit, die das Ziel eines SLO erlaubt. Ein Ziel von 99,9 % bedeutet nicht „nie ausfallen“, sondern „Sie dürfen in 30 Tagen bis zu 43 Minuten ausfallen, also gehen Sie klug damit um“. Diese Seite erklärt, wie OneUptime das Budget zählt, wie lange es reicht, wie es zurückkommt und wer davon erfährt.

:::cards
- [Wie das Budget berechnet wird](#wie-das-budget-berechnet-wird): Die Formel und das Budget für gängige Ziele.
- [Budget-Reichweite](#budget-reichweite): Wie lange das Budget beim aktuellen Tempo reicht.
- [Wie sich das Budget erholt](#wie-sich-das-budget-erholt): Rollierende Zeitfenster und Kalendermonate.
- [Benachrichtigung der Eigentümer](#benachrichtigung-der-eigentümer): Wer erfährt, wenn das Budget knapp wird.
:::

## Wie das Budget berechnet wird

Das Gesamtbudget ist der Anteil des Zeitfensters, den Ihr Ziel nicht verspricht:

```text
total budget = (100% − target) × window length
```

| Ziel | 7-Tage-Fenster | 28-Tage-Fenster | 30-Tage-Fenster | 90-Tage-Fenster |
| --- | --- | --- | --- | --- |
| 99 % | 1 Std., 40 Min. und 48 Sek. | 6 Std., 43 Min. und 12 Sek. | 7 Std., 12 Min. | 21 Std., 36 Min. |
| 99,5 % | 50 Min., 24 Sek. | 3 Std., 21 Min. und 36 Sek. | 3 Std., 36 Min. | 10 Std., 48 Min. |
| 99,9 % | 10 Min., 5 Sek. | 40 Min., 19 Sek. | 43 Min., 12 Sek. | 2 Std., 9 Min. und 36 Sek. |
| 99,95 % | 5 Min., 2 Sek. | 20 Min., 10 Sek. | 21 Min., 36 Sek. | 1 Std., 4 Min. und 48 Sek. |
| 99,99 % | 1 Min., 0 Sek. | 4 Min., 2 Sek. | 4 Min., 19 Sek. | 12 Min., 58 Sek. |

Die Seite **Einstellungen** des SLO zeigt das Budget, das sein Ziel erlaubt, neben dem Ziel an, zum Beispiel „43 Min., 12 Sek. Ausfallzeit pro Zeitfenster von 30 Tagen“.

### Das Budget eines SLO mit mehreren Monitoren

Im Modus **Beliebiger Monitor ausgefallen** ist das Budget `(100% − target) × window`, egal wie viele Monitore das SLO misst: Das Zeitfenster ist eine einzige Zeitleiste.

Im Modus **Durchschnitt der Monitorsekunden** wird das Budget in Monitorsekunden gezählt, summiert über alle Monitore, und wächst daher mit der Zahl der Monitore: Ein SLO mit drei Monitoren und 99,9 % über 30 Tage hat etwa 129 Minuten Budget statt 43. Die Prozentwerte (SLI, verbleibendes Budget, Burn-Rate) bedeuten dasselbe; nur die Dauern ändern sich.

### Das Budget eines Kalendermonats

Ein Kalendermonat-SLO hat vom ersten Tag an das Budget des ganzen Monats: Ein SLO mit 99,9 % in einem Monat mit 31 Tagen hat am 1. seine vollen 44 Min., 38 Sek. zur Verfügung. Das Budget wird nicht nach dem bereits vergangenen Teil des Monats anteilig berechnet, ein einminütiger Ausfall am Morgen des 1. verbraucht also eine Minute des Monatsbudgets.

### Das Budget der Servicezeiten

Ein SLO mit [Servicezeiten](/docs/slo/introduction#servicezeiten) hat nur ein Budget für seine Servicezeiten: `(100% − target) × service hours in the window`. In 30 Tagen liegen etwa 170 Stunden Servicezeit von Montag bis Freitag von 09:00 bis 17:00, sodass ein Ziel von 99,9 % darin etwa 10 Minuten Ausfallzeit erlaubt und nicht 43. Ausfallzeit außerhalb davon verbraucht nichts. Wie viele Stunden ein Zeitfenster enthält, ändert sich mit seinen Wochenenden und Feiertagen, deshalb geben die **Einstellungen** das Budget als Anteil an: „0,1 % der Servicezeiten“.

## Verbleibendes Budget

Während sich Ausfallzeit ansammelt, zeigt die **Übersicht** das verbleibende Budget auf ihrer Kachel **Verbleibendes Fehlerbudget**:

- als Prozentsatz des Gesamtbudgets, der auch den Status des SLO bestimmt und den Balken füllt. Der Balken hat eine Markierung an der Risikoschwelle des SLO;
- als Dauer, zum Beispiel "Noch 31 Min., 4 Sek. von 43 Min., 12 Sek.".

Ist das Budget aufgebraucht, zeigt die Kachel **Kein Budget mehr**. Geht die Ausfallzeit darüber hinaus, zeigt die Kachel **Budget überschritten** und die Überziehung als Zeit, zum Beispiel "4 Tg., 23 Min. über dem Budget · 5 Min., 47 Sek. erlaubt": Das SLO hat alle 5 Minuten und 47 Sekunden seines Budgets verbraucht und weitere 4 Tage und 23 Minuten dazu. Der Balken bleibt leer und rot.

Das verbleibende Budget wird für Berechnungen und Verlaufsdiagramme als Zahl mit Vorzeichen gespeichert, ein überzogenes Budget erscheint dort also als negativer Prozentsatz. Ein großer negativer Prozentsatz bedeutet, dass die Überziehung im Vergleich zum Budget groß ist; er ist nicht der Anteil der Zeit, in der der Dienst ausgefallen war.

Welche Sekunden als Ausfallzeit zählen, bestimmen die Ausfall-Status des SLO und, bei einem SLO mit mehreren Monitoren, sein Multi-Monitor-Modus, beide unter **Einstellungen** → **Berechnung der Ausfallzeit**. Siehe [SLOs – Übersicht](/docs/slo/introduction).

## Budget-Reichweite

Die Kachel **Budget-Reichweite** auf der **Übersicht** beantwortet „Wenn es so weitergeht, wann ist das Budget aufgebraucht?“. Sie teilt das verbleibende Budget durch die Burn-Rate der letzten 60 Minuten:

```text
runway = budget left ÷ (burn rate × (100% − target))
```

| Die Kachel zeigt | Bedeutung |
| --- | --- |
| Eine Dauer, etwa **~2 Tg., 5 Std.** | Beim aktuellen Tempo ist das Budget in etwa dieser Zeit aufgebraucht. Gelb, und rot, sobald es einen Tag oder weniger sind. **Unter 1 Min.** bedeutet weniger als eine Minute. |
| **Kein Verbrauch** | In den letzten 60 Minuten wurde kein Budget verbraucht. |
| **Tragfähig** | Nur rollierende Zeitfenster: Die Reichweite ist mindestens ein ganzes Zeitfenster, das Budget wird also nicht schneller verbraucht, als alte Ausfallzeit herausfällt. Bei diesem Tempo kann es nicht aufgebraucht werden. |
| **Reicht bis zum Zurücksetzen** | Nur Kalendermonate: Das Budget wird zu Beginn des nächsten Monats zurückgesetzt, bevor es aufgebraucht wäre. |
| **Überzogen** | Das Budget ist bereits verbraucht. Die Kachel sagt, um wie viel es überzogen ist. |

Bei Kalendermonat-SLOs sagt die Kachel außerdem, wann das Budget zurückgesetzt wird.

Die Reichweite ist eine gerade Linie. In einem rollierenden Zeitfenster gibt herausfallende alte Ausfallzeit Budget zurück, was die Linie nicht berücksichtigt, lesen Sie sie also als die kürzeste Zeit, die Ihnen bleibt. Sie wird vor der ersten Auswertung nicht angezeigt, ebenso wenig für SLOs im Modus **Durchschnitt der Monitorsekunden**, deren Budget in Monitorsekunden statt in Uhrzeit gezählt wird. Bei einem SLO mit [Servicezeiten](/docs/slo/introduction#servicezeiten) wird sie in Servicezeit gezählt: 16 Stunden sind zwei Tage von 09:00 bis 17:00.

## Fehlerbudget-Burn-down

Das Diagramm **Fehlerbudget-Burn-down** auf der **Übersicht** zeigt das verbleibende Budget in Prozent über das aktuelle Compliance-Zeitfenster:

- Eine Linie bei 0 % markiert, wo das Budget aufgebraucht ist, und eine gestrichelte Linie markiert die Risikoschwelle des SLO.
- Hat das SLO eine Fehlerbudget-Richtlinie, markiert außerdem eine beschriftete Linie den Schwellenwert jeder Stufe: siehe [Fehlerbudget-Richtlinie](/docs/slo/error-budget-policy).
- Bei Kalendermonat-SLOs verläuft eine blasse Linie gleichmäßig von einem vollen Budget zu Monatsbeginn bis zu einem leeren beim Zurücksetzen. Liegt die Kurve darunter, verbraucht der Monat sein Budget zu schnell.
- Bei jeder Auswertung, alle 5 Minuten, wird ein Punkt erfasst, das Diagramm eines neuen SLO bleibt also bis zu seiner ersten Auswertung leer.
- Ziehen Sie über das Diagramm, um in einen Teil des Zeitfensters zu zoomen. Doppelklicken Sie oder klicken Sie auf **Zoom zurücksetzen**, um wieder das ganze Zeitfenster zu sehen.

**Metriken öffnen** öffnet die Seite **Metriken** des SLO, deren Tab **Verlauf des Fehlerbudgets** bis zu 400 Tage zurückreicht. Siehe [SLO-Metriken und -Dashboards](/docs/slo/metrics).

## Wie sich das Budget erholt

Wie das Budget zurückkommt, hängt vom Typ des Zeitfensters des SLO ab:

:::tabs
@tab Rollierend
Ein rollierendes Zeitfenster schaut immer gleich weit ab jetzt zurück, Ausfallzeit fällt also heraus: Ein Ausfall zählt genau ein Zeitfenster, nachdem er passiert ist, nicht mehr. Ein 30-minütiger Ausfall am 1. Juni ist am 1. Juli aus den Büchern eines 30-Tage-SLO, und das Budget kommt nach und nach zurück, während jede Sekunde Ausfallzeit das Fenster verlässt, nicht auf einmal.

Erholung wird also verdient, nicht geplant. Passieren immer wieder kleine Ausfälle, fällt alte Ausfallzeit heraus, während neue hinzukommt, und das Budget pendelt, statt sich zu erholen.
@tab Calendar Month
Ein Kalendermonat-SLO wird am Ersten jedes Monats um Mitternacht in seiner Zeitzone zurückgesetzt. Das ganze Budget kommt auf einmal zurück, und der vorige Monat ist abgeschlossen. Nichts wird übertragen, in keine Richtung: Ein schlechter Monat belastet den nächsten nicht, und ein guter Monat polstert ihn nicht.
:::

### Junge SLOs

Ein SLO mit rollierendem Zeitfenster, das jünger ist als sein Fenster, wird über die bisher vorhandenen Daten gemessen, und sein Gesamtbudget wächst mit: Ein 30-Tage-SLO, das vor einer Woche erstellt wurde, hat vorerst ein 7-Tage-Budget. Bis das Fenster voll ist, zeigt die **Übersicht**, wie voll es ist, mit einem Chip **Fenster zu 23 % gefüllt** und demselben Hinweis auf der Kachel **Verbleibendes Fehlerbudget**. Rechnen Sie damit, dass sich die Zahlen beruhigen, während sich das Fenster füllt.

## Statusänderungen und die Risikoschwelle

Das verbleibende Budget bestimmt den Status des SLO:

| Status | Wann |
| --- | --- |
| **Fehlerfrei** | Es ist mehr als die Risikoschwelle des Budgets übrig. |
| **Gefährdet** | Das verbleibende Budget liegt bei der Risikoschwelle oder darunter: standardmäßig 20 %. |
| **Budget ausgeschöpft** | Das verbleibende Budget liegt bei null oder darunter. |

Legen Sie die Risikoschwelle unter **Einstellungen** → **Ziel** fest.

Rollierende Zeitfenster erholen sich Sekunde für Sekunde, ein SLO nahe einer Grenze könnte also zwischen Status hin- und herspringen. Damit jede Statusänderung etwas bedeutet, verlässt ein SLO einen Status erst, wenn es deutlich über die Grenze hinaus ist:

```mermaid title="Wie der Status dem verbleibenden Budget folgt"
stateDiagram-v2
    state "Fehlerfrei" as Healthy
    state "Gefährdet" as AtRisk
    state "Budget ausgeschöpft" as Exhausted
    Healthy --> AtRisk: bei oder unter der Schwelle
    AtRisk --> Healthy: 5 Punkte über der Schwelle
    AtRisk --> Exhausted: bei oder unter 0 %
    Healthy --> Exhausted: bei oder unter 0 %
    Exhausted --> AtRisk: 2 % des Budgets zurück
```

Mit der Standardschwelle von 20 % wird ein gefährdetes SLO bei 25 % verbleibendem Budget wieder fehlerfrei, und ein SLO mit ausgeschöpftem Budget wird bei 2 % wieder gefährdet. Jede Statusänderung erscheint im **Feed** des SLO, mit SLI, Budget und Burn-Rate dahinter.

Ein Status sagt, wie viel Budget übrig ist, nicht, was Ihr Team dagegen tut. Um das für jede Höhe des verbleibenden Budgets festzuhalten, etwa bei der Risikoschwelle oder sobald das Budget aufgebraucht ist, geben Sie dem SLO eine [Fehlerbudget-Richtlinie](/docs/slo/error-budget-policy).

## Benachrichtigung der Eigentümer

Wenn ein SLO **Gefährdet** oder **Budget ausgeschöpft** wird, benachrichtigt OneUptime seine Eigentümer:

- Eigentümer sind die Benutzer und die Mitglieder der Teams auf der Seite **Eigentümer** des SLO, die noch Mitglieder des Projekts sind. Ein SLO ohne Eigentümer benachrichtigt stattdessen die Projektinhaber.
- Jeder Eigentümer bekommt standardmäßig eine E-Mail und die Benachrichtigung auf jedem weiteren Kanal, den er für **SLO-Status geändert** unter **Benutzereinstellungen** → **Benachrichtigungseinstellungen** → **Überwachung** einschaltet.
- Der Betreff der E-Mail nennt den Status und das SLO, zum Beispiel `[SLO At Risk] API Availability`.

Damit ein SLO nahe einer Grenze nicht immer wieder benachrichtigt, werden seine Eigentümer höchstens einmal pro Stunde benachrichtigt. Ein Wechsel zu **Budget ausgeschöpft** wird immer gesendet, auch innerhalb dieser Stunde.

> [!TIP]
> Die Benachrichtigungen der Eigentümer sagen den Verantwortlichen eines SLO, dass sein Budget in Schwierigkeiten ist. Um Ihr Bereitschaftsteam über Eskalationsrichtlinien zu alarmieren, verwenden Sie [Burn-Rate-Warnungen und -Vorfälle](/docs/slo/burn-rate-alerts). Eine Burn-Rate-Regel kann die Eigentümer des SLO auch zu jeder Warnung und jedem Vorfall hinzufügen, die sie erzeugt.

## Nächste Schritte

:::cards
- [Burn-Rate-Warnungen und -Vorfälle](/docs/slo/burn-rate-alerts): Ihr Team alarmieren, wenn das Budget zu schnell verbrennt.
- [Fehlerbudget-Richtlinie](/docs/slo/error-budget-policy): Festhalten, was das Team tut, während das Budget schrumpft.
- [SLO-Metriken und -Dashboards](/docs/slo/metrics): Das Budget über die Zeit als Diagramm darstellen.
- [SLOs – Übersicht](/docs/slo/introduction): Ziele, Zeitfenster und Ausfall-Status.
:::
