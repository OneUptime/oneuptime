# Opsgenie

Senden Sie OneUptime-Vorfälle an [Opsgenie](https://www.atlassian.com/software/opsgenie). Ein Workflow legt einen Opsgenie-Warnung an, wenn ein OneUptime-Vorfall gemeldet wird, und ein zweiter schließt ihn, wenn der OneUptime-Vorfall behoben ist. Nutzen Sie das, solange Opsgenie Ihr Team noch alarmiert und OneUptime Ihre Systeme überwacht.

:::cards
- [Den API-Schlüssel speichern](#den-api-schlüssel-speichern): Halten Sie den Schlüssel von Opsgenie aus Ihren Workflows heraus.
- [Opsgenie-Warnungen anlegen](#für-jeden-vorfall-einen-opsgenie-warnung-anlegen): Ein Workflow, zwei Bausteine.
- [Sie schließen](#den-opsgenie-warnung-schließen): Ein zweiter Workflow, der dem Status des Vorfalls folgt.
- [Fehlerbehebung](#fehlerbehebung): Wenn Opsgenie eine Anfrage ablehnt.
:::

> [!IMPORTANT]
> Atlassian hat den Verkauf von Opsgenie im Juni 2025 eingestellt und beendet den Support im April 2027. OneUptime alarmiert auch selbst, mit Bereitschaftsrichtlinien, Bereitschaftsplänen und Eskalationsregeln. Um Ihr Team herüberzuholen, siehe [Wechsel von Opsgenie](/docs/moving-to-oneuptime/opsgenie): Ein Import bringt Ihre Benutzer, Teams, Bereitschaftspläne und Eskalationen herüber.

## So funktioniert es

```mermaid title="Zwei Workflows, ein Opsgenie-Alarm"
flowchart TB
    declared["Vorfall gemeldet"] --> create["Workflow 1:<br/>Bei Erstellung:<br/>Vorfall"]
    create -->|"POST /v2/alerts"| og["Opsgenie-Alarm"]
    resolved["Vorfall behoben"] --> update["Workflow 2:<br/>Bei Aktualisierung:<br/>Vorfall"]
    update -->|"nach Alias schließen"| og
```

Beide Workflows rufen die [Opsgenie Alert API](https://docs.opsgenie.com/docs/alert-api) auf. Der erste gibt der Warnung einen `alias`, gebildet aus der ID des OneUptime-Vorfalls, und der zweite schließt die Warnung über diesen Alias.

## Bevor Sie beginnen

- Eine Opsgenie-Integration vom Typ **API** und ihr **API Key**. Legen Sie eine in Opsgenie unter **Settings → Integrations** an, oder unter den **Integrations** eines Teams, um Warnungen an dieses Team zu senden.
- Ihre Opsgenie-Region. Konten in Europa, die sich unter `app.eu.opsgenie.com` anmelden, nutzen `api.eu.opsgenie.com`. Alle anderen nutzen `api.opsgenie.com`.
- In OneUptime das Recht, Workflows und globale Variablen anzulegen. In OneUptime Cloud brauchen Workflows den Tarif **Growth** oder höher.

## Den API-Schlüssel speichern

:::steps
1. Gehen Sie zu **Arbeitsabläufe → Globale Variablen** und klicken Sie auf **Arbeitsablaufvariable erstellen**.
2. Nennen Sie sie `OPSGENIE_KEY` und klicken Sie auf **Weiter**.
3. Fügen Sie den API-Schlüssel in **Inhalt** ein, schalten Sie **Geheimnis** ein und klicken Sie auf **Arbeitsablaufvariable erstellen**.
:::

Eine geheime Variable wird in den Ausführungsprotokollen durch `[REDACTED]` ersetzt, der Schlüssel erscheint also nie in einer Ausführung.

## Für jeden Vorfall einen Opsgenie-Warnung anlegen

:::steps
### Den Workflow anlegen

Gehen Sie zu **Arbeitsabläufe**, klicken Sie auf **Arbeitsablauf erstellen** und dann auf **Ohne Vorlage beginnen**. Nennen Sie ihn `Incidents to Opsgenie` und klicken Sie auf **Arbeitsablauf erstellen**.

### Den Trigger hinzufügen

Klicken Sie auf den gestrichelten Baustein **Wählen Sie, was diesen Arbeitsablauf startet** und wählen Sie **Bei Erstellung: Vorfall**. Klicken Sie auf den Trigger: Seine **Weiterzugebende Felder** beginnen mit **Titel**, also klicken Sie auf **Feld hinzufügen** und wählen Sie **Beschreibung**.

### Die Warnung anlegen

Klicken Sie auf **Komponente hinzufügen**, fügen Sie einen **API-Aufruf POST (JSON)**-Baustein hinzu und verbinden Sie den Punkt **Erfolg** des Triggers damit. Setzen Sie seine **URL** auf `https://api.opsgenie.com/v2/alerts`, in Europa auf `https://api.eu.opsgenie.com/v2/alerts`. Setzen Sie unter **Weitere Felder** seine **Anfrage-Header** auf:

```json
{ "Authorization": "GenieKey {{global.variables.OPSGENIE_KEY}}" }
```

Und seinen **Anfragetext** auf:

```json
{
  "message": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "alias": "oneuptime-{{local.components.incident-on-create-1.returnValues.model._id}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}",
  "priority": "P1",
  "source": "OneUptime"
}
```

### Testen und dann einschalten

Klicken Sie auf **Arbeitsablauf ausführen**, wählen Sie unter **Vorfall** einen Testvorfall aus und führen Sie ihn aus. Der Schritt **API-Aufruf POST (JSON)** zeigt eine `202`-Antwort, und die Warnung erscheint einen Moment später in Opsgenie. Schalten Sie danach oben im **Editor** **Aktiviert** ein.
:::

Das Schema von Opsgenie ist das Wort `GenieKey`, ein Leerzeichen, dann der Schlüssel. Opsgenie begrenzt `message` auf 130 Zeichen, und seine Prioritäten reichen von `P1` bis `P5`: Um die jeweils eigene Priorität jedes Vorfalls zu senden, siehe [Prioritäten zuordnen](#prioritäten-zuordnen).

## Den Opsgenie-Warnung schließen

Ein Workflow hat einen Trigger, das Schließen braucht also einen zweiten Workflow, der startet, wenn sich der Status eines Vorfalls ändert.

:::steps
### Den Trigger „Bei Aktualisierung: Vorfall“ hinzufügen

Legen Sie einen Workflow namens `Close Opsgenie alerts` an und wählen Sie **Bei Aktualisierung: Vorfall** als Trigger. Klicken Sie in **Beobachtete Felder** auf **Feld hinzufügen** und wählen Sie **Aktueller Vorfallsstatus**, damit er nur läuft, wenn sich der Status ändert. Fragen Sie in **Weiterzugebende Felder** ab, ob der neue Status ein behobener ist: Klicken Sie auf **Feld hinzufügen**, öffnen Sie **Aktueller Vorfallsstatus** und wählen Sie **Ist Behoben-Status**. Oder klicken Sie auf **Als JSON bearbeiten** und ersetzen Sie das JSON durch:

```json
{ "_id": true, "currentIncidentState": { "isResolvedState": true } }
```

### Prüfen, ob der Vorfall behoben ist

Fügen Sie nach dem Trigger einen **Wenn / Sonst**-Baustein hinzu. Setzen Sie **Zu prüfender Wert** auf `{{local.components.incident-on-update-1.returnValues.model.currentIncidentState.isResolvedState}}` und **Vergleich** auf **ist wahr**.

### Die Warnung schließen

Fügen Sie nach der Seite **Ja** einen **API-Aufruf POST (JSON)**-Baustein hinzu, mit denselben **Anfrage-Header** und dieser **URL**:

```text
https://api.opsgenie.com/v2/alerts/oneuptime-{{local.components.incident-on-update-1.returnValues.model._id}}/close?identifierType=alias
```

Setzen Sie seinen **Anfragetext** auf `{ "source": "OneUptime", "note": "Resolved in OneUptime" }`.

### Ihn einschalten

Schalten Sie **Aktiviert** ein und beheben Sie dann einen Testvorfall in OneUptime. Opsgenie schließt seine Warnung.
:::

`identifierType=alias` sagt Opsgenie, dass die Adresse die Warnung über seinen Alias benennt, nicht über seine eigene ID.

## Prioritäten zuordnen

Um den Schweregrad jedes Vorfalls als Opsgenie-Priorität zu senden, fügen Sie zwischen dem Trigger und dem **API-Aufruf POST (JSON)**-Baustein einen **Eigenes JavaScript ausführen**-Baustein hinzu.

1. Klicken Sie in den **Weiterzugebende Felder** des Triggers auf **Feld hinzufügen**, öffnen Sie **Vorfallsschweregrad** und wählen Sie **Name**.
2. Setzen Sie die **Argumente** des Bausteins auf `{ "severity": "{{local.components.incident-on-create-1.returnValues.model.incidentSeverity.name}}" }` und seinen **JavaScript-Code** auf:

   ```javascript
   // Your incident severities, by name, to Opsgenie's priorities.
   const PRIORITY = {
     "Critical Incident": "P1",
     "Major Incident": "P2",
     "Minor Incident": "P3",
   };

   return { priority: PRIORITY[args.severity] || "P3" };
   ```

3. Setzen Sie im Request-Body `"priority"` auf `"{{local.components.javascript-1.returnValues.returnValue.priority}}"`.

Die Namen oben sind die drei Schweregrade, mit denen ein neues Projekt beginnt. Verwenden Sie Ihre eigenen, wenn Sie sie umbenannt haben.

## Fehlerbehebung

:::details Opsgenie antwortet mit 401 oder 403
Der Schlüssel ist falsch oder gehört zur anderen Region. Prüfen Sie, dass der Header `GenieKey`, ein Leerzeichen und den Schlüssel enthält, dass der Schlüssel zu einer **API**-Integration gehört und dass der Host zu Ihrer Region passt: `api.opsgenie.com` oder `api.eu.opsgenie.com`.
:::

:::details Das Schließen antwortet mit 404
Keine Warnung hat diesen Alias. Beide Workflows müssen den Alias gleich bilden, `oneuptime-`, gefolgt von der `_id` des Vorfalls, und die URL muss auf `?identifierType=alias` enden.
:::

:::details Die Warnung erscheint nie, obwohl der Schritt 202 zeigt
Opsgenie antwortet mit `202`, bevor es die Anfrage verarbeitet, eine Anfrage, die es später ablehnt, zeigt also trotzdem `202`. Suchen Sie die Anfrage in den Protokollen von Opsgenie, um zu sehen, warum sie abgelehnt wurde, etwa weil die Integration ausgeschaltet ist.
:::

:::details Der Workflow läuft nie
Prüfen Sie, dass er eingeschaltet ist: **Aktiviert**, oben in seinem **Editor**. Öffnen Sie dann **Ausführungen**: Eine Ausführung, die die Seite **Nein** des **Wenn / Sonst**-Bausteins genommen hat, ist eine Aktualisierung, die keine Behebung war.
:::

## Nächste Schritte

:::cards
- [Wechsel von Opsgenie](/docs/moving-to-oneuptime/opsgenie): Bringen Sie Ihr Team, Ihre Bereitschaftspläne und Eskalationen herüber, bevor Opsgenie endet.
- [Eskalationsregeln](/docs/on-call/escalation-rules): Alarmieren Sie Menschen direkt aus OneUptime.
- [PagerDuty](/docs/integrations/pagerduty): Dieselben zwei Workflows für PagerDuty.
- [Integrationsübersicht](/docs/integrations/index): Die Muster hinter jeder Integration.
:::
