# Workflows – Übersicht

Mit Workflows automatisieren Sie Arbeit in OneUptime ohne Code. Sie setzen Bausteine auf eine Arbeitsfläche, verbinden sie, und der Workflow läuft von selbst, sobald sein Trigger auslöst: Ein Vorfall wird angelegt, ein Zeitplan ist fällig, ein anderes Tool ruft eine URL auf oder eine E-Mail trifft ein. Verbinden Sie damit OneUptime mit dem Rest Ihres Stacks und erledigen Sie Routinearbeit nebenbei, während Sie sich um das eigentliche Problem kümmern. Um zwischen einem Workflow, einem Runbook, einem Playbook und einer KI-Regel zu wählen, lesen Sie [Was nehme ich wann?](/docs/introduction/which-one#workflow-runbook-playbook-oder-ki-regel).

:::cards
- [Einen Workflow erstellen](/docs/workflows/authoring): Einen Workflow anlegen und seine Bausteine auf der Arbeitsfläche hinzufügen, verbinden und einrichten.
- [Trigger](/docs/workflows/triggers): Einen Workflow von Hand, nach Zeitplan, per Webhook, per E-Mail oder durch ein OneUptime-Ereignis starten.
- [Komponenten](/docs/workflows/components): Jeder Baustein, den Sie hinzufügen können, von API-Aufrufen bis zu OneUptime-Datensätzen.
- [Ausführungen](/docs/workflows/runs-and-logs): Sehen, was jede Ausführung getan hat, Schritt für Schritt.
:::

## So funktioniert ein Workflow

Jeder Workflow hat drei Teile:

1. **Ein Trigger** – was den Workflow startet: eine Ausführung von Hand, ein Zeitplan, ein Webhook-Aufruf, eine eingehende E-Mail oder ein Ereignis in OneUptime wie ein neuer Vorfall. Jeder Workflow hat genau einen.
2. **Komponenten** – was der Workflow tut: eine Nachricht senden, eine API aufrufen, eine Bedingung prüfen, einen OneUptime-Datensatz anlegen oder ändern.
3. **Verbindungen** – die Linien, die Sie von einem Baustein zum nächsten ziehen. Sie entscheiden, was nach was läuft.

Wenn der Trigger auslöst, startet OneUptime eine **Ausführung**. Jeder Baustein endet, indem er einen seiner Ausgänge nimmt, etwa **Erfolg** oder **Fehler**, **Ja** oder **Nein**, und nur die Bausteine, die mit diesem Ausgang verbunden sind, laufen als Nächstes. Ist mit dem genommenen Ausgang kein Baustein verbunden, endet dieser Pfad. Die Ausführung wird mit ihrem Status, dem genommenen Pfad und dem, was jeder Baustein erhalten und zurückgegeben hat, gespeichert.

```mermaid title="Was passiert, wenn ein Workflow läuft"
flowchart TB
    subgraph starts["Was eine Ausführung startet"]
        direction LR
        manual["Arbeitsablauf ausführen"]
        schedule["Zeitplan"]
        webhook["Webhook-Aufruf"]
        email["Eingehende E-Mail"]
        event["OneUptime-Ereignis"]
    end
    starts --> trigger["Trigger-Baustein"]
    trigger --> wired{"Ausgang mit einem Baustein verbunden?"}
    wired -->|"Ja"| block["Dieser Baustein läuft"]
    block -->|"nimmt einen seiner Ausgänge"| wired
    wired -->|"Nein"| saved["Ausführung mit Schritten und Protokoll gespeichert"]
```

All das bauen Sie visuell auf einer Arbeitsfläche. Die meisten Workflows brauchen überhaupt keinen Code; braucht einer doch welchen, führt ein **Eigenes JavaScript ausführen**-Baustein ein paar Zeilen JavaScript aus.

## Was Sie mit Workflows tun können

- **OneUptime mit Ihren anderen Tools verbinden** – in Slack, Microsoft Teams, Discord, Telegram, IRC oder Mattermost posten, Jira-Tickets anlegen oder eine Anfrage an jede API in Ihrem Stack senden.
- **Auf das reagieren, was in OneUptime passiert** – wenn ein Vorfall angelegt wird, den richtigen Kanal informieren und automatisch ein Ticket eröffnen.
- **Aufgaben nach Zeitplan ausführen** – alle fünf Minuten, jede Nacht, jeden Montagmorgen.
- **Daten von außen empfangen** – andere Systeme einen Workflow starten lassen, indem sie seine URL aufrufen oder an seine Adresse mailen.
- **Gemeinsame Automatisierung wiederverwenden** – einmal bauen und aus jedem anderen Workflow mit einem **Anderen Arbeitsablauf ausführen**-Baustein starten.

## Zentrale Begriffe

Die Wörter, die in ganz OneUptime verwendet werden, stehen im [Glossar](/docs/introduction/glossary).

| Begriff              | Was er bedeutet                                                                                                     |
| -------------------- | ------------------------------------------------------------------------------------------------------------------- |
| **Arbeitsablauf**         | Die ganze Automatisierung: ein Name, eine Arbeitsfläche voller Bausteine und ein Schalter zum Ein- und Ausschalten. |
| **Trigger**          | Der erste Baustein. Er entscheidet, wann der Workflow läuft. Jeder Workflow hat genau einen.                        |
| **Komponente**       | Jeder andere Baustein: Er sendet eine Nachricht, stellt eine Anfrage, prüft eine Bedingung oder ändert einen Datensatz. |
| **Ausgang**          | Ein Punkt unten an einem Baustein, etwa **Erfolg** oder **Fehler**. Linien von dort führen zu den nächsten Bausteinen. |
| **Ausführung**       | Ein Durchlauf des Workflows, gespeichert mit Status, Zeitstempeln und dem, was jeder Baustein getan hat.            |
| **Globale Variable** | Ein Wert wie ein API-Schlüssel, den Sie einmal speichern und in jedem Workflow des Projekts verwenden.               |

## Bevor Sie beginnen

- **Ein Plan, der Workflows enthält.** In OneUptime Cloud brauchen Workflows den Plan **Growth** oder höher, und jeder Plan erlaubt eine bestimmte Zahl von Ausführungen alle 30 Tage – siehe [Plan-Grenzen](/docs/workflows/configuration#plan-grenzen). Selbst gehostete Installationen ohne Abrechnung haben keine dieser Grenzen.
- **Die Berechtigung zum Bauen.** Workflows anlegen und ändern erfordert **Arbeitsablauf-Administrator**, **Projektadministrator** oder **Projektinhaber** oder eine benutzerdefinierte Rolle mit den passenden Berechtigungen. Ein **Arbeitsablauf-Mitglied** kann Workflows öffnen und von Hand ausführen, aber nicht ändern. Siehe [Berechtigungen](/docs/workflows/configuration#berechtigungen).

## Wo Sie Workflows in OneUptime finden

Öffnen Sie **Produkte** in der oberen Leiste und wählen Sie **Arbeitsabläufe** in der Gruppe **Dashboards & Automatisierung**. Das Menü enthält:

- **Arbeitsabläufe** – Ihre Liste der Workflows. Legen Sie einen neuen an oder öffnen Sie einen bestehenden.
- **Globale Variablen** – Werte, die alle Ihre Workflows gemeinsam nutzen.
- **Ausführungen** – der Ausführungsverlauf aller Workflows Ihres Projekts.
- **Einstellungen → Beschriftungsregeln** und **Eigentümerregeln** – neue Workflows automatisch beschriften und ihre Eigentümer zuweisen.
- **Erweitert → Archiviert** – Workflows, die Sie archiviert haben. Sie laufen nie und fehlen in der Liste; heben Sie die Archivierung hier auf. Siehe [Einen Workflow archivieren](/docs/workflows/configuration#einen-workflow-archivieren).
- **Entwickler** – wie Sie Workflows mit Terraform, der API oder einem KI-Assistenten verwalten.

Öffnen Sie einen einzelnen Workflow, enthält sein eigenes Menü:

- **Übersicht** – Name, Beschreibung, Beschriftungen und den Schalter **Aktiviert**.
- **Editor** – die Arbeitsfläche, auf der Sie den Workflow gestalten, mit dem Schalter **Aktiviert** oben.
- **Arbeitsablaufvariablen** – Werte, die nur für diesen einen Workflow gelten.
- **Ausführungen** – jede Ausführung dieses Workflows, mit Details.
- **Entwickler** – wie Sie diesen Workflow mit Terraform, der API oder einem KI-Assistenten verwalten.
- **Einstellungen** – duplizieren, exportieren und archivieren.
- **Eigentümer** – die Personen und Teams, die für den Workflow verantwortlich sind.

**Einstellungen** und **Eigentümer** stehen im Abschnitt **Erweitert** des Menüs, zusammen mit **Audit-Protokolle** und **Arbeitsablauf löschen**. **Erweitert** und **Entwickler** sind zunächst eingeklappt, in diesem Menü und in jedem anderen, damit die Seiten, die Sie täglich nutzen, zuerst kommen. Klicken Sie auf den Namen eines Abschnitts, um seine Seiten anzuzeigen. Er klappt von selbst auf, wenn Sie sich auf einer seiner Seiten befinden.

## Ihren ersten Workflow bauen

Jeder Workflow entsteht auf dieselbe Weise:

:::steps
1. **Anlegen** – einen Ausgangspunkt wählen und dem Workflow einen Namen geben. Siehe [Einen Workflow erstellen](/docs/workflows/authoring).
2. **Einen Trigger wählen** – von Hand, nach Zeitplan, per Webhook, per eingehender E-Mail oder durch ein Ereignis aus OneUptime. Siehe [Trigger](/docs/workflows/triggers).
3. **Komponenten hinzufügen** – Aktionen auf die Arbeitsfläche setzen und verbinden. Siehe [Komponenten](/docs/workflows/components).
4. **Testen** – im **Editor** auf **Arbeitsablauf ausführen** klicken und der Ausführung beim Ablaufen zusehen. Das geht auch, solange der Workflow noch aus ist: Es ist ein **Testlauf**.
5. **Einschalten** – den Schalter **Aktiviert** oben im **Editor** einschalten, wenn er bereit ist. Von da an startet ihn sein Trigger.
:::

Das folgende Beispiel geht diese Schritte für einen echten Workflow durch.

## Beispiel: neue Vorfälle an einen Webhook senden

Dieser Workflow sendet eine JSON-Zusammenfassung jedes neuen Vorfalls an eine URL Ihrer Wahl – ein Ticketsystem, ein Data Warehouse, alles, was einen Webhook annimmt – und schreibt den Grund ins Protokoll der Ausführung, wenn die Anfrage fehlschlägt.

```mermaid title="Das fertige Beispiel"
flowchart TB
    trigger["Bei Erstellung: Vorfall"] -->|"Erfolg"| post["API-Aufruf POST (JSON)"]
    post -->|"Fehler"| log["Protokoll"]
    post -->|"Erfolg"| done["Ausführung endet"]
```

> [!TIP]
> Die Vorlage **Forward new incidents to another system** baut diesen Workflow für Sie, ohne den Log-Baustein: Ist mit **Fehler** nichts verbunden, lässt eine fehlgeschlagene Anfrage die Ausführung fehlschlagen, und die **Schritte** der Ausführung sagen, warum. Sie finden sie unter **Vorfälle**, wenn Sie einen Workflow anlegen.

:::steps
### Den Workflow anlegen

Öffnen Sie **Arbeitsabläufe** und klicken Sie auf **Arbeitsablauf erstellen**. Klicken Sie auf **Ohne Vorlage beginnen**, nennen Sie den Workflow `Send new incidents to a webhook` und klicken Sie auf **Arbeitsablauf erstellen**.

Der neue Workflow öffnet sich im **Editor**, ausgeschaltet.

### Den Trigger hinzufügen

Klicken Sie auf den gestrichelten Baustein **Wählen Sie, was diesen Arbeitsablauf startet** und dann im Bereich **Auslöser hinzufügen** unter **Beliebt** auf **Bei Erstellung: Vorfall**.

Der Trigger nimmt den Platz des gestrichelten Bausteins ein. Die ID darauf, `incident-on-create-1`, ist der Name, mit dem spätere Bausteine auf ihn verweisen.

### Die Felder des Vorfalls wählen

Klicken Sie auf den Trigger. **Weiterzugebende Felder** beginnt mit dem Titel: Klicken Sie auf **Feld hinzufügen**, haken Sie die Beschreibung und jedes weitere Feld an, das die Anfrage enthalten soll, und klicken Sie auf **Speichern**.

Der Trigger reicht den neuen Vorfall mit diesen Feldern weiter. Ein Feld, das Sie nicht auswählen, kommt leer an.

### Den API-Baustein hinzufügen

Klicken Sie auf **Komponente hinzufügen** und dann unter **Beliebt** auf **API-Aufruf POST (JSON)**. Ziehen Sie vom Punkt **Erfolg** des Triggers nach unten zum oberen Punkt des neuen Bausteins.

### Die Anfrage ausfüllen

Klicken Sie auf den API-Baustein, auf dem **Click to set up** steht. Tragen Sie Ihren Endpunkt unter **URL** ein. Schreiben Sie unter **Anfragetext** das JSON, das gesendet werden soll, fügen Sie die Felder des Vorfalls mit **{ }** dort ein, wo Sie sie brauchen, und klicken Sie auf **Speichern**.

```json title="Request Body"
{
  "id": "{{local.components.incident-on-create-1.returnValues.model._id}}",
  "title": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}"
}
```

Jeder `{{…}}`-Verweis wird beim Ausführen durch den Wert des Vorfalls ersetzt. Die Syntax beschreibt [Variablen](/docs/workflows/variables).

### Fehler abfangen

Klicken Sie auf **Komponente hinzufügen** und dann auf **Protokoll**. Verbinden Sie den Punkt **Fehler** des API-Bausteins damit und setzen Sie den **Wert** des Log-Bausteins auf `Could not send the incident: {{local.components.api-post-1.returnValues.error}}`.

Eine Anfrage, die fehlschlägt – eine nicht erreichbare URL oder eine Antwort, die nicht 2xx ist –, nimmt jetzt diesen Pfad, und das Protokoll der Ausführung sagt, warum.

### Testen

Klicken Sie auf **Arbeitsablauf ausführen** und wählen Sie unter **Vorfall** einen Vorfall in diesem Projekt aus: Die neuesten sind aufgelistet, und wenn Sie seine Nummer oder einen Teil seines Titels eintippen, finden Sie einen anderen. Klicken Sie auf **Arbeitsablauf manuell ausführen** und bestätigen Sie mit **Ausführen**. Der Workflow ist noch aus, daher ist das ein **Testlauf**, und die Anfrage wird wirklich gesendet.

Ein Bereich **Arbeitsablauf-Ausführung** öffnet sich und verfolgt die Ausführung. Öffnen Sie den Schritt **API-Aufruf POST (JSON)**, um den gesendeten Body und die erhaltene Antwort zu sehen.

### Einschalten

Schalten Sie **Aktiviert** oben im **Editor** ein.
:::

Ab jetzt startet jeder neue Vorfall im Projekt eine Ausführung, es sei denn, er ist privat. Sie finden alle unter den [Ausführungen](/docs/workflows/runs-and-logs) des Workflows.

> [!NOTE]
> Die Anfrage geht von OneUptime aus. In OneUptime Cloud muss die URL aus dem Internet erreichbar sein. Eine selbst gehostete Installation lehnt private Netzwerkadressen ab, sofern ein Administrator sie nicht erlaubt – siehe [Ausgehender Netzwerkzugriff](/docs/workflows/configuration#ausgehender-netzwerkzugriff).

## Wie Workflows zum Rest von OneUptime passen

- **Monitore** erkennen das Problem. **Vorfälle** und **Warnungen** halten es fest. **Arbeitsabläufe** reagieren darauf.
- **Runbooks** sind Reaktionsabläufe, die Ihr Team bei einem Vorfall, einer Warnung oder einem Wartungsereignis durcharbeitet: manuelle Schritte, Freigaben und Skripte, mit Menschen in der Schleife. Workflows laufen unbeaufsichtigt. Nehmen Sie ein [Runbook](/docs/runbooks/index), wenn eine Person unterwegs Entscheidungen treffen muss, und einen Workflow, wenn jeder Schritt automatisch ist.
- **Arbeitsbereich-Verbindungen** verbinden ein Projekt mit Slack und Microsoft Teams für Vorfallkanäle und Benachrichtigungen. Auch die Slack- und Microsoft-Teams-Bausteine der Workflows posten darüber, wenn Sie einen verbundenen Kanal wählen, und sonst über eine eigene Incoming-Webhook-URL.

## Nächste Schritte

:::cards
- [Einen Workflow erstellen](/docs/workflows/authoring): Mit der Arbeitsfläche, den Bausteinen und ihren Einstellungen arbeiten.
- [Variablen](/docs/workflows/variables): Daten zwischen Bausteinen weitergeben und Geheimnisse aus Ihren Workflows heraushalten.
- [Konfiguration & Sicherheit](/docs/workflows/configuration): Berechtigungen, Grenzen und Sicherheit, bevor Sie live gehen.
:::
