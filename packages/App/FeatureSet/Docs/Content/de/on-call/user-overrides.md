# Benutzerüberschreibungen

Solange jemand abwesend ist, schickt eine Benutzerüberschreibung die Alarme, die diese Person erreichen würden, für eine festgelegte Zeit an die Person, die sie vertritt. Ist niemand als Vertretung genannt, überspringt sie die Person stattdessen: Jede ihrer Schichten in einem Bereitschaftsplan geht an die nächste Person in der Rotation. Nutzen Sie sie für einen Urlaub, einen Krankheitstag oder eine getauschte Schicht.

:::cards
- [Wie eine Überschreibung einen Alarm ändert](#wie-eine-überschreibung-einen-alarm-ändert): Wer stattdessen alarmiert wird, und wann.
- [Eine Überschreibung hinzufügen](#eine-überschreibung-hinzufügen): Wer abwesend ist, wer vertritt, ab wann und bis wann.
- [Eine Überschreibung bearbeiten](#eine-überschreibung-bearbeiten): Ändern, wer vertritt, oder wann sie beginnt und endet.
- [Eine Überschreibung früher beenden](#eine-überschreibung-früher-beenden): Jemanden zurückholen, bevor die Überschreibung endet.
- [Ein Bereitschaftsplan, eine Richtlinie oder alle](#ein-bereitschaftsplan-eine-richtlinie-oder-alle): Wo Sie eine Überschreibung hinzufügen und welche gewinnt.
- [Weitere Wege, eine hinzuzufügen](#weitere-wege-eine-hinzuzufügen): Aus einem Bereitschaftsplan und aus Ihren bevorstehenden Schichten.
:::

## Wie eine Überschreibung einen Alarm ändert

```mermaid title="Was eine Überschreibung mit einem Alarm macht"
flowchart TB
    page["Eine Regel alarmiert<br/>eine Person"] --> away{"Gilt für sie eine<br/>Überschreibung?"}
    away -->|"Nein"| them["Sie wird<br/>alarmiert"]
    away -->|"Ja"| cover{"Nennt sie, wer<br/>vertritt?"}
    cover -->|"Ja"| covering["Die Vertretung wird<br/>stattdessen alarmiert"]
    cover -->|"Nein"| skip["Sie wird<br/>übersprungen"]
```

Solange eine Überschreibung gilt, von ihrem Beginn bis zu ihrem Ende:

- Steht jemand unter **Wer vertritt?**, bekommt diese Person alle Alarme der abwesenden Person, aus jedem Plan, jedem Team und jeder Regel, für die die Überschreibung gilt. Der Alarm erreicht sie so, wie es bei ihr unter „Wie ich erreichbar bin“ steht.
- Vertritt niemand, wird die Person übersprungen. In einem Bereitschaftsplan geht jede ihrer Schichten an die nächste Person in der Rotation, die nicht abwesend ist; sind alle in einer Ebene abwesend, übernehmen die Ebenen darunter. Auch eine Regel, die sie direkt oder über ein Team nennt, alarmiert sie nicht, außer die Überschreibung gilt nur für einen Plan, und der Lauf der Richtlinie sagt, dass sie abwesend ist, und bis wann.
- Überschreibungen verketten sich nicht. Ist die Vertretung selbst abwesend, wird trotzdem sie für die Person alarmiert, die sie vertritt.
- Jemand, der eingeladen, dem Projekt aber noch nicht beigetreten ist, kann unter **Wer vertritt?** gewählt werden, doch nichts alarmiert die Person, bis sie ihre Einladung annimmt, und bis dahin bleibt die abwesende Person in Bereitschaft und wird weiterhin alarmiert. Das Formular sagt es, sobald Sie die Person wählen, und ebenso die Zeile, die die Kanäle und der Feed der Richtlinie bekommen: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." Beginnt eine Schicht der abwesenden Person, oder beginnt die Überschreibung während einer Schicht, erfährt sie, dass sie Bereitschaft hat, und warum. Tritt Ivy während der Schicht bei, übernimmt Ivy sie, und beide erfahren es.

Endet die Überschreibung, gehören die Alarme wieder der Person. Die **Zeitachse der Bereitschaftspläne**, die Ebenen eines Plans und die Kalender-Feeds zeigen alle, wer jede vertretene Schicht hat.

## Eine Überschreibung hinzufügen

:::steps
### Die Überschreibungen öffnen

Um jemanden in einem Plan zu vertreten, öffnen Sie die Seite **Überschreibungen** des Plans und klicken Sie auf **Überschreibung hinzufügen**. Um in jeder Bereitschaftsrichtlinie zu vertreten, gehen Sie zu **Bereitschaft → Bereitschaftspläne → Benutzerüberschreibungen**; um in einer Richtlinie zu vertreten, zur eigenen Seite **Benutzerüberschreibungen** der Richtlinie, unter **Erweitert**. Klicken Sie dort auf **Benutzervertretung hinzufügen**.

### Sagen, wo sie gilt

Auf der Seite eines Plans steht **Gilt für** zuerst auf **Dieser Bereitschaftsplan**: Die Überschreibung ändert, wer in diesem Plan Bereitschaft hat, egal welche Richtlinien ihn verwenden, und in keinem anderen Plan. Wählen Sie **Alle Richtlinien** für jemanden, der ganz abwesend ist, oder eine der Richtlinien, die den Plan verwenden, nur für die Alarme aus dieser Richtlinie. Eine Seite **Benutzerüberschreibungen** fragt nichts: Ihre Überschreibungen gelten für jede Richtlinie oder für die Richtlinie, auf deren Seite Sie sind.

### Sagen, wer abwesend ist

**Wer ist abwesend?** steht zuerst auf Ihnen, denn die eigene Abwesenheit einzutragen ist der häufigste Fall. Wählen Sie jemand anderen, um eine Vertretung für diese Person einzutragen.

### Sagen, wer vertritt

Lassen Sie **Wer vertritt?** auf **Nächste Person in der Rotation**, um die Person zu überspringen, oder wählen Sie die Kollegin oder den Kollegen, der alle ihre Alarme übernimmt. Die abwesende Person wird nicht angeboten.

### Die Zeit festlegen

**Beginnt** steht auf jetzt, wenn Sie keine andere Zeit wählen. Setzen Sie **Endet** auf den Zeitpunkt, an dem die Person zurück ist: Er muss nach dem Beginn liegen. Klicken Sie auf **Benutzervertretung hinzufügen**.
:::

Jede Überschreibung ist eine Zeile: **Abwesend**, **Vertreten durch**, **Beginnt** und **Endet**, filterbar nach Beginn und Ende. **Vertreten durch** zeigt bei einem Überspringen **Nächste Person in der Rotation**. Die Seite **Überschreibungen** eines Bereitschaftsplans listet jede Überschreibung, die ändert, wer in ihm Bereitschaft hat, und **Gilt für** sagt, für welchen Plan oder welche Richtlinie jede ist und was sie sonst noch ändert.

## Eine Überschreibung bearbeiten

Klicken Sie in der Zeile einer Überschreibung auf **Bearbeiten**, auf der Seite **Überschreibungen** eines Bereitschaftsplans, auf einer der beiden Seiten **Benutzerüberschreibungen** oder in der Liste der Benutzerüberschreibungen auf der Seite **Ebenen** eines Plans. Das Formular öffnet sich mit der Überschreibung, wie sie gespeichert wurde: Ändern Sie sie und klicken Sie auf **Änderungen speichern**.

- **Wer vertritt?** lässt sich ändern, bis die Überschreibung endet. Stellen Sie es wieder auf **Nächste Person in der Rotation**, um die Person stattdessen zu überspringen.
- **Beginnt** lässt sich verschieben, bis die Überschreibung beginnt, und bleibt danach, wie es ist. **Endet** lässt sich verschieben, bis die Überschreibung endet: Um sie jetzt zu beenden, nutzen Sie **Jetzt beenden**. Keines von beiden lässt sich in die Vergangenheit verschieben.
- **Wer ist abwesend?** lässt sich nicht ändern, und ebenso wenig, wo die Überschreibung gilt. Fügen Sie dafür eine neue Überschreibung hinzu.

Eine beendete Überschreibung lässt sich nicht mehr ändern: Ihr **Bearbeiten** ist gesperrt und sagt, warum. Die OneUptime-Mobil-App bearbeitet Überschreibungen nach denselben Regeln.

## Eine Überschreibung früher beenden

Um jemanden zurückzuholen, bevor die Überschreibung endet, klicken Sie auf **Jetzt beenden**: im Menü der Zeile der Überschreibung auf der Seite **Überschreibungen** eines Bereitschaftsplans oder auf einer der beiden Seiten **Benutzerüberschreibungen**, daneben in der Liste der Benutzerüberschreibungen auf der Seite **Ebenen** eines Plans oder unter **Endet** in ihrem Bearbeitungsformular. Es fragt zuerst und sagt, was mit der verbleibenden Zeit geschieht: Wer vertritt, hört auf zu vertreten, oder die Person wird nicht mehr übersprungen, und ihre Alarme gehören ab dann wieder ihr. Die Überschreibung endet dann sofort.

**Jetzt beenden** wird nur angeboten, solange eine Überschreibung läuft: Eine, die noch nicht begonnen hat, hat nichts zu beenden, löschen Sie sie stattdessen. Die Mobil-App beendet eine laufende auf dieselbe Weise.

## Ein Bereitschaftsplan, eine Richtlinie oder alle

| Hinzugefügt unter | Karte | Gilt für |
| --- | --- | --- |
| **Überschreibungen** eines Bereitschaftsplans | **Überschreibungen** | Nur dieser Plan, egal welche Richtlinien ihn verwenden |
| **Bereitschaft → Bereitschaftspläne → Benutzerüberschreibungen** | **Globale Benutzervertretungen** | Jede Bereitschaftsrichtlinie im Projekt, in jedem Plan |
| **Benutzerüberschreibungen** einer Richtlinie | **Benutzervertretungen der Bereitschaftsrichtlinie** | Nur diese Richtlinie, in jedem Plan, den sie verwendet |

Eine Überschreibung in einem Bereitschaftsplan bleibt bei ihm: Jede Richtlinie, die ihn verwendet, folgt ihr, auch eine, die ihn erst später verwendet. Sie ändert nur, wer dort Bereitschaft hat; eine Regel, die die Person direkt oder über ein Team nennt, alarmiert sie also weiter. Um eine Schicht in einem Plan zu vertreten, fügen Sie die Überschreibung dort hinzu: Die eigene Überschreibung einer Richtlinie ändert jeden Plan, den die Richtlinie verwendet.

Zwei Überschreibungen für dieselbe Person dürfen sich im selben Bereitschaftsplan und in derselben Richtlinie nicht überschneiden, und auch nicht, wenn beide global sind. Das Formular und **Überspringen bis…** in den Ebenen eines Plans sagen es neben den Zeiten, sobald sie gewählt sind, mit **Diese Vertretung bearbeiten**, um stattdessen jene zu ändern. Eine kann enden, wenn die nächste beginnt.

Eine, die weniger erreicht, darf sich mit einer überschneiden, die mehr erreicht, und wird verwendet, solange beide gelten: zuerst die eigene Überschreibung eines Bereitschaftsplans, dann, bei einem Alarm aus einer Richtlinie, deren eigene, dann eine globale. Das Formular sagt es. Ein Alarm ohne Richtlinie, aus einem Workflow oder aus dem Chat, folgt keiner Überschreibung einer Richtlinie.

Überschreibungen, die sich schon vor dieser Regel überschnitten, bleiben, wie sie sind. Beide sind mit **Überschneidet sich** markiert, und die Markierung sagt, welche verwendet wird: eine, die eine Vertretung nennt, vor einem Überspringen, dann die, die früher beginnt, dann die, die zuerst hinzugefügt wurde. Jede der beiden lässt sich trotzdem verkürzen oder mit **Jetzt beenden** beenden: Nur eine Änderung, die Zeit hinzufügt, unterliegt der Regel.

## Weitere Wege, eine hinzuzufügen

- Aus einem Bereitschaftsplan: Klappen Sie auf der Seite **Ebenen** eines Plans eine Ebene auf und klicken Sie neben einer Person auf **Überspringen bis…**. Das öffnet dasselbe Formular für diesen Plan, mit ihr als abwesend und der Rotation als Vertretung. Siehe [Wenn jemand abwesend ist](/docs/on-call/schedules#wenn-jemand-abwesend-ist).
- Aus Ihren bevorstehenden Schichten: **Vertretung finden** an einer Ihrer Schichten, unter **Benutzereinstellungen → Profil und Kalender → Kalender-Feed**, öffnet das Formular im Bereitschaftsplan der Schicht, mit Ihnen als abwesend für ihre Zeiten, sodass nur noch **Wer vertritt?** bleibt. Siehe [Bevorstehende Schichten und Vertretung](/docs/on-call/calendar-feeds#bevorstehende-schichten-und-vertretung).

Verlässt jemand das Projekt, wird jede Überschreibung gelöscht, die ihn nennt und noch nicht geendet hat, auf beiden Seiten.

## Wer Überschreibungen hinzufügen darf

**Projektinhaber**, **Projektadministrator**, **Projektmitglied**, **Bereitschafts-Administrator** und **Bereitschafts-Mitglied** dürfen Überschreibungen hinzufügen, bearbeiten und löschen; **Betrachter** und **Bereitschafts-Betrachter** dürfen sie sehen. In einer eigenen Rolle heißen die Berechtigungen **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** und **Read On-Call Policy User Override**. Auf der **Zeitachse der Bereitschaftspläne** sehen nur Personen, die Überschreibungen lesen dürfen, wessen Schicht vertreten wird.

Eine Überschreibung in einem Plan oder in einer Richtlinie folgt dessen Geltungsbereich. Geben Sie einem Team **Bereitschafts-Mitglied**, beschränkt auf das, was ihm gehört, oder auf sein Label, dann fügen seine Mitglieder Überschreibungen nur in diesen Plänen und Richtlinien hinzu und bearbeiten und löschen sie nur dort. Eine globale Überschreibung gilt für jede Richtlinie, auch für die eines anderen Teams; sie hinzuzufügen, zu bearbeiten oder zu löschen braucht deshalb die Berechtigung für Überschreibungen über das ganze Projekt. Mit einer engeren sind **Benutzervertretung hinzufügen**, **Bearbeiten**, **Jetzt beenden** und **Löschen** unter **Bereitschaft → Bereitschaftspläne → Benutzerüberschreibungen** gesperrt und sagen, warum. Die Seite **Überschreibungen** eines Plans, **Überspringen bis…** in seinen Ebenen, **Vertretung finden** an Ihren bevorstehenden Schichten und die Vertretung in der Mobil-App bieten nur an, wofür Sie Überschreibungen hinzufügen dürfen, den Plan oder die Richtlinien, die ihn verwenden; wo Sie für nichts davon eine hinzufügen dürfen, sind sie gesperrt und sagen, warum. Dasselbe gilt für die API: Eine Überschreibung ohne `onCallDutyPolicyScheduleId` und ohne `onCallDutyPolicyId` wird für eine Berechtigung abgelehnt, die auf Labels oder auf das beschränkt ist, was einem Team gehört.

Damit ein Team Vertretungen nur unter seinen eigenen Leuten regelt, geben Sie ihm **Manage On-Call Policy User Overrides for Own Team**, direkt oder über eine eigene Rolle. Seine Mitglieder fügen Überschreibungen dann nur hinzu, bearbeiten und löschen sie nur, wenn die abwesende und die vertretende Person jeweils in einem ihrer Teams sind, denen diese Berechtigung gegeben wurde; ihre anderen Teams zählen nicht. **Wer ist abwesend?** und **Wer vertritt?** zeigen nur die Leute dieser Teams und sagen, warum, und **Bearbeiten**, **Jetzt beenden** und **Löschen** sind bei einer Überschreibung, die jemand anderen nennt, gesperrt und sagen, warum. **Überspringen bis…** in den Ebenen eines Bereitschaftsplans ist neben allen anderen gesperrt und sagt, warum, und die Mobil-App zeigt und sperrt ebenso. Um die Überschreibungen zu sehen, brauchen sie weiterhin **Read On-Call Policy User Override** oder eine Rolle, die sie enthält, etwa **Bereitschafts-Betrachter**. Für die API, Terraform und die Mobil-App gilt dieselbe Regel; ein API-Schlüssel gehört zu keinem Team und erreicht damit niemanden. Wer außerdem **Bereitschafts-Mitglied** oder eine andere Berechtigung hat, die alle erreicht, wird dadurch nicht eingeschränkt.

In OneUptime Cloud brauchen Benutzerüberschreibungen den Plan **Growth**.

## API

Benutzerüberschreibungen sind die Ressource `/api/on-call-duty-policy-user-override`:

| Feld | Was es enthält |
| --- | --- |
| `overrideUserId` | Die abwesende Person. Pflichtfeld. |
| `routeAlertsToUserId` | Die Person, die vertritt. Lassen Sie das Feld weg, um die Person stattdessen zu überspringen. |
| `startsAt`, `endsAt` | Wann die Überschreibung beginnt und endet. Beide sind Pflicht, und das Ende liegt nach dem Beginn. |
| `onCallDutyPolicyScheduleId` | Der Bereitschaftsplan, für den sie gilt, egal welche Richtlinien ihn verwenden. Nennen Sie einen Plan oder eine Richtlinie, nicht beides. |
| `onCallDutyPolicyId` | Die Richtlinie, für die sie gilt. Lassen Sie Bereitschaftsplan und Richtlinie beide weg für eine globale Überschreibung. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

Eine Überschreibung, deren abwesende Person und Vertretung dieselbe ist, wird abgelehnt, ebenso eine, die vor ihrem Beginn endet oder die sowohl einen Bereitschaftsplan als auch eine Richtlinie nennt. Ebenso eine, die sich mit einer anderen Überschreibung für dieselbe Person im selben Plan oder in derselben Richtlinie überschneidet, oder wenn beide global sind: Die Ablehnung nennt die, mit der sie sich überschneidet.

Eine Überschreibung in einem Bereitschaftsplan hat keine `onCallDutyPolicyId`, so wie eine globale keine hat. Um nur die globalen aufzulisten, fragen Sie nach denen, die weder eine `onCallDutyPolicyId` noch eine `onCallDutyPolicyScheduleId` haben.

Um eine Überschreibung zu ändern, senden Sie `PUT /api/on-call-duty-policy-user-override/<override-id>` mit den zu ändernden Feldern in `data`: `routeAlertsToUserId` (`null`, um die Person stattdessen zu überspringen), `startsAt` und `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` und `onCallDutyPolicyId` lassen sich nicht ändern. Eine beendete Überschreibung lässt sich nicht ändern, ebenso wenig der Beginn einer, die schon begonnen hat, und eine geänderte Zeit lässt sich nicht in die Vergangenheit verschieben.

Um eine laufende Überschreibung zu beenden, senden Sie `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Sie endet nach der Uhr des Servers, und die Antwort nennt ihr neues `endsAt`. Eine, die noch nicht begonnen hat oder schon geendet hat, wird abgelehnt.

## Fehlerbehebung

:::details Die Person im Urlaub wurde trotzdem alarmiert
Prüfen Sie, wo die Überschreibung gilt. Eine für einen Plan vertritt nur die Schichten in diesem Plan, und eine auf der Seite **Benutzerüberschreibungen** einer Richtlinie gilt nur für diese Richtlinie; die anderen alarmieren die Person also weiter: Fügen Sie sie unter **Bereitschaft → Bereitschaftspläne → Benutzerüberschreibungen** hinzu, um die Person überall zu vertreten. Prüfen Sie auch **Beginnt** und **Endet**: Zeiten werden in Ihrer Zeitzone angezeigt.
:::

:::details Eine Vertretung in einem Bereitschaftsplan hat einen anderen geändert
Die Überschreibung war in einer Richtlinie oder global, und beide ändern jeden Plan, den sie erreichen. Löschen Sie sie, oder beenden Sie sie mit **Jetzt beenden**, und fügen Sie eine auf der Seite **Überschreibungen** des Plans hinzu, wo **Gilt für** zuerst auf **Dieser Bereitschaftsplan** steht.
:::

:::details Die Vertretung wurde auch nicht alarmiert
Sie wird über ihr „Wie ich erreichbar bin“ und ihre verifizierten Methoden erreicht. Suchen Sie sie unter **Bereitschaft → Einsatzbereitschaft** und prüfen Sie den Lauf in den **Ausführungsprotokolle** der Richtlinie.
:::

:::details Ich kann keine Überschreibung hinzufügen
Dafür braucht es eine der Rollen oben, und in OneUptime Cloud den Plan **Growth**. Eine globale Überschreibung braucht die Rolle über das ganze Projekt: Ist die Rolle Ihres Teams auf das beschränkt, was ihm gehört, oder auf einige Labels, fügen Sie die Überschreibung auf der Seite **Überschreibungen** des Bereitschaftsplans hinzu oder auf der eigenen Seite **Benutzerüberschreibungen** der Richtlinie. **Überspringen bis…**, **Vertretung finden** und die Mobil-App bieten dann nur den Plan und die Richtlinien an, für die Sie Überschreibungen hinzufügen dürfen, und sind gesperrt, wo Sie für nichts davon eine hinzufügen dürfen.
:::

:::details Eine Überschreibung lässt sich nicht speichern, weil sie sich mit einer anderen überschneidet
Die Person hat zu einigen dieser Zeiten bereits eine Überschreibung: im selben Bereitschaftsplan, in derselben Richtlinie, oder eine globale, wenn auch diese global ist. Klicken Sie unter **Endet** auf **Diese Vertretung bearbeiten**, um stattdessen jene zu ändern, oder wählen Sie Zeiten, die sich nicht mit ihr überschneiden.
:::

## Nächste Schritte

:::cards
- [Bereitschaftspläne](/docs/on-call/schedules): Rotationen, Ebenen und jemanden in einer Ebene überspringen.
- [Zeitachse der Bereitschaftspläne](/docs/on-call/schedule-timeline): Jede vertretene Schicht über alle Pläne hinweg sehen.
- [Kalender-Feeds](/docs/on-call/calendar-feeds): Eine Vertretung für eine Ihrer eigenen Schichten finden.
:::
