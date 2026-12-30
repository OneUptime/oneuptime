# Vorfalleinstellungen & Automatisierung

Die Vorfallkonfiguration liegt in **Vorfälle**, nicht in den **Projekteinstellungen**: die Status und Schweregrade, Vorlagen, benutzerdefinierten Felder, Rollen, Messungen und die Nummerierung sowie die Regeln, die auf jeden neuen Vorfall wirken. Diese Seite ist die Referenz für jede dieser Seiten und für das, was von selbst läuft, sobald ein Vorfall gemeldet wird.

:::cards
- [Vorfall-Vorlagen](#vorfall-vorlagen): Dieselbe Art von Vorfall jedes Mal vorausgefüllt melden.
- [Benutzerdefinierte Felder](#benutzerdefinierte-felder): Eigene Felder an jedem Vorfall, beim Melden abgefragt.
- [Messungen](#messungen): Zeit bis zur Bestätigung, Behebung oder Eindämmung, für jeden Vorfall berechnet.
- [Regeln](#regeln-die-beim-anlegen-eines-vorfalls-laufen): Eigentümer, Beschriftungen, Alarmierung und Episoden, automatisch gesetzt.
:::

## Wo die Vorfalleinstellungen liegen

Öffnen Sie **Vorfälle** im Menü **Produkte** in der oberen Leiste und klappen Sie dann unten in seinem Seitenmenü **Einstellungen** auf. **Regeln** und **Einstellungen** sind beide anfangs eingeklappt; klappen Sie sie also auf, bevor die Seiten unten erscheinen. Alles hier gilt pro Projekt: Vorlagen, Rollen, benutzerdefinierte Felder und Regeln gehören zu einem Projekt und gelten für jeden darin gemeldeten Vorfall, unter Routen, die mit `/dashboard/{projectId}/incidents/settings/` beginnen.

| Seite                         | Was Sie dort tun                                                                                   |
| ----------------------------- | -------------------------------------------------------------------------------------------------- |
| **Status & Schweregrade** | Vorfallsstatus und Schweregrade hinzufügen, umbenennen, neu einfärben und neu anordnen sowie festlegen, ob manuell gemeldete Vorfälle bestätigt beginnen. |
| **Vorlagen & Notizen** | Vorfallsvorlagen, Notizvorlagen, Genehmigung öffentlicher Notizen, Standardeinstellungen für Abonnentenbenachrichtigungen sowie Postmortem-Vorlagen und -Status verwalten. |
| **Felder & Workflow** | Benutzerdefinierte Felder, Vorfallsrollen, Messungen, das Verhalten verknüpfter Warnungen und Episodenzugehörigkeit konfigurieren. |
| **Nummerierung**              | Der Text vor Vorfall- und Episodennummern, etwa `INC-` in `INC-42`, und die Nummer, die als Nächstes vergeben wird. |
| **Datenaufbewahrung**         | Wie lange behobene Vorfälle aufbewahrt werden, bevor sie gelöscht werden. Bis Sie eine Dauer wählen, bleiben alle erhalten. |

Was OneUptime AI selbstständig tut, wird nicht hier eingestellt: Dafür gibt es einen eigenen Abschnitt, **Vorfälle → KI**, unter Routen, die mit `/dashboard/{projectId}/incidents/ai/` beginnen. Seine Seite **Einstellungen** schaltet das Untersuchen neuer Vorfälle, ihr automatisches Beheben (aus, bis Sie es einschalten) und Postmortem-Entwürfe ein oder aus, und jeder Schalter speichert, sobald Sie ihn umlegen. Die KI-Regeln, die eingrenzen, welche Vorfälle untersucht und behoben werden und mit welchen Code-Repositorys und Pull Requests, die Postmortem-Regeln, die festlegen, welche gelösten Vorfälle einen Entwurf erhalten und welchen Vorlagen er folgt, und die optionalen Grenzen, unter denen die KI arbeitet, sind unter **Weitere Einstellungen** eingeklappt, und keine davon gilt, bevor Sie sie setzen. Daneben liegen **Einblicke** und **Aktivität**: was die KI aus Ihren Vorfällen gelernt und was sie alles getan hat. Siehe [AI SRE](/docs/ai/ai-sre).

**Vorfallsstatus** und **Vorfallsschweregrad** werden ausführlich unter [Vorfallstatus & Schweregrade](/docs/incidents/states-and-severities) behandelt – der Rest dieser Seite setzt bei **Vorfall-Vorlagen** an. Formulare, mit denen Leute außerhalb Ihres Teams Vorfälle melden, sind ein eigenes Produkt: siehe [Formulare](/docs/forms/index). Werkzeuge, die von selbst Vorfälle öffnen, etwa [Huntress](/docs/integrations/huntress), werden als Workflows eingerichtet.

Klappen Sie **Regeln** auf, kommen neun weitere Seiten dazu: **Gruppierungsregeln**, **Bereitschaftsregeln**, **Eigentümerregeln**, **Runbook-Regeln**, **Datenschutzregeln**, **Beschriftungsregeln**, **SLA-Regeln**, **Erinnerungsregeln** und **Audit-Protokolle**: wer eine dieser Regeln erstellt, geändert oder gelöscht hat, was geändert wurde und wann, gelöschte Regeln eingeschlossen. Die Regeln werden weiter unten behandelt.

## Vorfall-Vorlagen

Eine Vorfall-Vorlage ist das gespeicherte Gerüst eines Vorfalls. Statt jedes Mal, wenn der Payments-Cluster wackelt, denselben Titel, dieselbe Monitorliste und dieselbe Bereitschaftsrichtlinie neu einzutippen, speichern Sie das einmal und melden daraus. In OneUptime Cloud brauchen Vorfall-Vorlagen den Plan **Growth** oder höher.

:::steps
1. Gehen Sie zu **Vorfälle → Einstellungen → Vorlagen & Notizen → Vorfall-Vorlagen** (`/dashboard/{projectId}/incidents/settings/templates`). Die Karte heißt **Vorfall-Vorlagen**.
2. Klicken Sie auf **Vorfallsvorlage erstellen**. Benennen Sie die Vorlage auf **Vorlageninformationen** und füllen Sie dann auf **Vorfalldetails** den Vorfall aus, den sie meldet: einen **Titel**, einen **Vorfallsschweregrad** und eine **Beschreibung**.
3. Gehen Sie mit **Weiter** durch die optionalen Schritte – die betroffenen Ressourcen, ihre benutzerdefinierten Felder und ihre Bereitschaftsrichtlinien – und füllen Sie aus, was jeder Vorfall dieser Art gemeinsam hat.
4. Klicken Sie im letzten Schritt auf **Vorfallsvorlage erstellen**. Ab jetzt bietet **Aus Vorlage erstellen** in der Vorfallliste die Vorlage an.
:::

Das Anlegen führt Sie durch einen vierstufigen Assistenten, mit zwei weiteren Schritten, wenn Ihr Projekt benutzerdefinierte Vorfallfelder hat. Nur die ersten beiden fragen etwas, das Sie beantworten müssen: **Weiter** führt durch die optionalen Schritte danach, und **Vorfallsvorlage erstellen** steht im letzten Schritt.

- **Vorlageninformationen** – **Vorlagenname** und **Vorlagenbeschreibung**. Sie benennen die Vorlage selbst und erscheinen nie am Vorfall.
- **Vorfalldetails** – **Titel**, **Beschreibung** (Markdown) und **Vorfallsschweregrad**. Unter **Weitere Felder**, dessen eingeklappte Überschrift die drei nennt und jedes gesetzte zeigt:
  - **Anfänglicher Vorfallstatus** – der Status, in dem aus der Vorlage gemeldete Vorfälle beginnen. Er beginnt leer, wie im Meldeformular, und seine Optionen sind in Statusreihenfolge aufgelistet. Bleibt er leer, beginnen sie, wie sein Platzhalter sagt, im üblichen Startstatus: dem Erstellungsstatus des Projekts, in dem jeder neue Vorfall beginnt. Eine mit einem Status gespeicherte Vorlage behält ihn.
  - **Eigentümer** – die Personen und Teams, denen die aus der Vorlage gemeldeten Vorfälle gehören. **Eigentümer hinzufügen** öffnet eine Liste mit beiden, dieselbe Liste wie auf der Seite **Eigentümer** eines Vorfalls; jede Auswahl erscheint als Chip, den Sie entfernen können. Eine bestehende Vorlage zeigt sie auf einer Karte **Eigentümer**.
  - **Beschriftungen** – die Beschriftungen, mit denen aus der Vorlage gemeldete Vorfälle beginnen.
- **Betroffene Ressourcen** – wie im Meldeformular: **Monitore**, dann **Monitor-Status ändern in**, dann **Andere betroffene Ressourcen** für Hosts, Cluster und Dienste, mit **Auf diese Statusseiten beschränken** unter **Weitere Felder**. Eine Vorlage fragt immer nach **Monitor-Status ändern in**, ob Monitore gewählt sind oder nicht: Es gilt auch für die Monitore, die beim Melden eines Vorfalls aus der Vorlage gewählt werden, wo das Meldeformular es zeigt, sobald der erste Monitor gewählt ist. Die Karte **Betroffene Ressourcen** einer bestehenden Vorlage fragt genauso und zeigt den Status, den die Vorlage wählt, oder **Monitore behalten ihren Status.**, wenn sie keinen wählt. **Auf diese Statusseiten beschränken** beschränkt die aus der Vorlage gemeldeten Vorfälle auf einige der Statusseiten, die ihre Monitore listen – eine Vorlage `Region East outage` kann die Seiten des Standorts Ost mitführen. Eine bestehende Vorlage zeigt das auf einer Karte **Statusseiten-Umfang**, mit **Statusseiten-Umfang bearbeiten**. Siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience).
- **Benutzerdefinierte Felder** – nur, wenn Ihr Projekt benutzerdefinierte Vorfallfelder hat: die Werte, mit denen aus dieser Vorlage gemeldete Vorfälle beginnen. Hier wird jedes Feld angeboten, nicht nur die, nach denen der Schritt **Details** fragt, und keines ist Pflicht. Eine bestehende Vorlage hat eine Karte **Benutzerdefinierte Felder**, um sie zu ändern.
- **Benutzerdefinierte Felder beim Erstellen** – ebenfalls nur, wenn Ihr Projekt benutzerdefinierte Vorfallfelder hat: nach welchen davon der Schritt **Details** fragt, wenn ein Vorfall aus dieser Vorlage gemeldet wird, und welche ausgefüllt werden müssen. Eine bestehende Vorlage hat eine Karte **Benutzerdefinierte Felder beim Erstellen**, um sie zu ändern. Siehe [Benutzerdefinierte Felder beim Erstellen](#benutzerdefinierte-felder-beim-erstellen).
- **Bereitschaft** – **Bereitschaftsrichtlinie**, die Richtlinien, die ausgeführt werden, wenn ein aus dieser Vorlage erstellter Vorfall gemeldet wird.

Ein paar knappe Regeln:

- Die Vorlagenliste zeigt nur **Name** und **Beschreibung**. Zeilen lassen sich aus der Liste heraus weder bearbeiten noch löschen – öffnen Sie eine Vorlage (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`), um sie zu ändern.
- Jeder, der eine Vorlage bearbeiten kann, kann ihre Details und ihre betroffenen Ressourcen ändern, **Anfänglicher Vorfallstatus** und **Monitor-Status ändern in** eingeschlossen: Projektinhaber, Projektadministratoren und Projektmitglieder, Vorfall-Administratoren und Vorfall-Mitglieder sowie eine Rolle mit **Edit Incident Template**.
- Vorlagen unterstützen JSON-Import und -Export, Sie können eine also zwischen Projekten verschieben.
- Gibt es keine Vorlagen, sagt die Liste **Noch keine Vorfallvorlagen**, mit **Vorfallsvorlage erstellen** direkt darunter.
- Gibt es ebenfalls keine, öffnet **Aus Vorlage erstellen** in der Vorfallliste einen Dialog **Keine Vorfallvorlagen**, der sagt, wo Vorlagen angelegt werden, und seine Schaltfläche **Vorlage erstellen** öffnet **Vorfälle → Einstellungen → Vorlagen & Notizen → Vorfall-Vorlagen**.

### Wie eine Vorlage angewendet wird

Es gibt zwei Wege, und beide führen auf dieselbe Weise zusammen.

```mermaid title="Zwei Wege, auf denen eine Vorlage einen Vorfall erreicht"
flowchart TB
    template["Vorfall-Vorlage"] --> dashboard["Dashboard: Aus Vorlage erstellen"]
    template --> server["Server: ein Formular oder ein Workflow-Schritt"]
    dashboard --> prefill["Füllt das Meldeformular vor"]
    server --> merge["Füllt, was die Anfrage ausgelassen hat"]
    prefill --> incident["Neuer Vorfall"]
    merge --> incident
```

- **Im Dashboard** – die Schaltfläche **Aus Vorlage erstellen** in der Vorfallliste öffnet die Auswahl **Vorfallvorlage auswählen**, und die Meldeseite liest die Vorlage aus dem Query-String-Parameter `incidentTemplateId` und füllt das Formular dann mit der Vorlage samt ihren Eigentümer-Teams und Eigentümer-Benutzern vor. Ihr Schritt **Details** folgt den [benutzerdefinierten Feldern beim Erstellen](#benutzerdefinierte-felder-beim-erstellen) der Vorlage. Die Eigentümer werden ohne Benachrichtigung Eigentümer des Vorfalls, bevor die Slack- und Microsoft-Teams-Kanäle des Vorfalls angelegt werden, sodass eine Benachrichtigungsregel, die nach den Eigentümern des Vorfalls fragt, auf sie zutrifft und eine, die Vorfalleigentümer in einen neuen Kanal einlädt, auch sie einlädt.
- **Auf dem Server** – ein [Formular](/docs/forms/on-submit#die-vorfallsvorlage) mit einer **Vorfallsvorlage** und der Workflow-Schritt **Vorfall erstellen (einzeln)** mit gewählter Einstellung **Vorfallsvorlage** melden den Vorfall auf dem Server aus der Vorlage. Der Schritt liest die Vorlage als Projektadministrator des Workflow-Projekts, sodass eine Vorlage aus einem anderen Projekt oder eine gelöschte abgelehnt wird, und in einem Tarif ohne Vorfall-Vorlagen wird der Schritt mit dem nötigen Tarif abgelehnt. Die Eigentümer der Vorlage werden Eigentümer des Vorfalls, wie im Dashboard. Siehe [Einen Vorfall aus einer Vorlage melden](/docs/workflows/components#einen-vorfall-aus-einer-vorlage-melden).

Ein auf dem Server gemeldeter Vorfall hält die Vorlage in `createdIncidentTemplateId` fest. Nur OneUptime setzt diese Spalte, für ein Formular oder einen Workflow-Schritt, der eine Vorlage nennt: Ein API-Schlüssel oder ein angemeldeter Benutzer kann es nicht, und eine Anfrage, die `createdIncidentTemplateId` sendet, wird abgelehnt. Um über die API aus einer Vorlage zu melden, lesen Sie sie aus `/api/incident-templates` und senden ihre Werte in der Anfrage.

> [!IMPORTANT]
> Entscheidend ist die Zusammenführungsregel: **Eine Vorlage füllt nur ein Feld, das Sie undefiniert gelassen haben.** Titel, Beschreibung, Vorfallsschweregrad, anfänglicher Vorfallstatus, der Monitor-Status hinter **Monitor-Status ändern in**, Monitore, Hosts, Kubernetes-Cluster, Docker-Hosts, Podman-Hosts, Dienste, Bereitschaftsrichtlinien, Beschriftungen und Statusseiten werden nur dann aus der Vorlage übernommen, wenn Aufrufer oder Formular nichts geliefert haben. Was Sie ausdrücklich setzen, gewinnt immer, auch ein Status: Ein Vorfall, der seinen Status nennt, beginnt darin und übernimmt trotzdem alles andere aus der Vorlage, wie im Dashboard. Werte benutzerdefinierter Felder werden Feld für Feld zusammengeführt: Die Vorlage füllt die Felder, ohne die der Vorfall gemeldet wurde, und ein Wert, den Sie setzen – `0`, `false` und `null` eingeschlossen –, gewinnt gegenüber dem der Vorlage.

### Benutzerdefinierte Felder beim Erstellen

Die Einstellungen des Projekts entscheiden, was der Schritt **Details** beim Melden eines Vorfalls fragt: **Beim Erstellen anzeigen** fragt nach einem Feld, und **Beim Erstellen erforderlich** macht es zur Pflicht. Eine Vorlage kann beides für die aus ihr gemeldeten Vorfälle ändern. Ihre Karte **Benutzerdefinierte Felder beim Erstellen** – und der gleichnamige Schritt des Assistenten – listet jedes benutzerdefinierte Vorfallfeld in seiner **Reihenfolge**, mit je einer Einstellung:

| Einstellung      | Wenn ein Vorfall aus dieser Vorlage gemeldet wird                                                                                   |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| **Standard**     | Das Feld folgt seinem eigenen **Beim Erstellen anzeigen** und **Beim Erstellen erforderlich**. Die Option sagt, welches, etwa **Standard (Erforderlich)**. |
| **Erforderlich** | Der Schritt **Details** fragt nach dem Feld, und es muss ausgefüllt werden. Ein Ja/Nein-Feld muss eingeschaltet sein.                |
| **Optional**     | Der Schritt fragt nach dem Feld, und es darf leer bleiben – auch wenn das Projekt es verlangt.                                      |
| **Ausgeblendet** | Der Schritt fragt nicht nach dem Feld, auch wenn das Projekt es anzeigt oder verlangt. Der eigene Wert der Vorlage dafür wird trotzdem angewendet. |

Auf der Karte zeigt ein Feld, das die Vorlage auf **Erforderlich**, **Optional** oder **Ausgeblendet** setzt, unter seinem Typ auch, was das Projekt damit macht: **Projektstandard: Erforderlich**, **Projektstandard: Optional** oder **Projektstandard: Nicht angezeigt**. Jeder, der die Vorlage sehen kann, sieht das.

Nutzen Sie das, wenn die Vorfälle einer Vorlage eine Antwort brauchen, die andere nicht brauchen – etwa eine Kundenstufe bei einer Vorlage `Customer data exposure` –, oder um eine Frage, die das Projekt überall stellt, aus einer Vorlage herauszuhalten, in die sie nicht passt.

- **Nach der Vorlagenvariable geschlüsselt.** Jede Einstellung wird unter der **Vorlagenvariable** des Felds gespeichert, die sich nie ändert, sodass ein umbenanntes Feld seine Einstellung behält. Ein Feld, das gelöscht und mit demselben Namen neu angelegt wird, bekommt seine Einstellung zurück – anders als die Fragen eines Formulars, die ein Feld über seine ID nennen, sodass ein gelöschtes und neu angelegtes Feld erst wieder gefragt wird, wenn es erneut hinzugefügt wird.
- **Bearbeiten und Speichern lesen sie neu.** **Bearbeiten** auf der Karte liest die Felder und die Einstellungen der Vorlage erneut, mit einer Ladeanzeige im Dialog, und **Speichern** liest sie noch einmal und schreibt nur die Felder, die Sie darin geändert haben. So bleibt eine Änderung, die ein anderer Admin inzwischen an anderen Feldern vorgenommen hat, erhalten – auch eine Einstellung für ein Feld, das angelegt wurde, während Ihr Dialog offen war –, und eine Änderung an einem inzwischen gelöschten Feld wird nicht geschrieben. Die Karte listet die Felder dann so, wie sie sind. Lassen sie sich beim Drücken von **Bearbeiten** nicht lesen, sagt der Dialog warum und bietet **Erneut versuchen** statt **Speichern**; beim Drücken von **Speichern** sagt er warum, speichert nichts und behält Ihre Auswahl.
- **Nur das Dashboard wendet sie an.** Wie **Beim Erstellen erforderlich** prägen die Einstellungen das Formular **Vorfall melden** und sonst nichts. Über die API, durch einen Workflow, einen Monitor, Slack, Microsoft Teams oder KI gemeldete Vorfälle sind nicht an sie gebunden, und [Formulare](/docs/forms/building) stellen eigene Fragen. Siehe [„Beim Erstellen erforderlich“ prüft nur das Dashboard](#beim-erstellen-erforderlich-prüft-nur-das-dashboard).
- **Ein von einem benutzerdefinierten Monitorfeld kopiertes Feld** wird weiterhin nicht gefragt, sobald der Vorfall einen Monitor hat, was auch immer die Vorlage sagt.
- **Jeder, der Vorfall-Vorlagen bearbeiten kann, kann sie ändern** – Projektmitglieder und Vorfall-Mitglieder eingeschlossen –, auch für ein Feld, das ein Projektadministrator für das ganze Projekt **Beim Erstellen erforderlich** gemacht hat. Die projektweiten Einstellungen selbst brauchen einen Projektinhaber, einen Projektadministrator oder die Berechtigung **Edit Incident Custom Field**.
- **Sie reisen mit der Vorlage.** Der JSON-Export einer Vorlage enthält sie, und in dem Projekt, in das Sie sie importieren, gelten sie für die Felder mit derselben **Vorlagenvariable**.

Über die API sind sie die `customFieldSettings` der Vorlage: ein Objekt, geschlüsselt nach der **Vorlagenvariable** jedes Felds, mit `Required`, `Optional`, `Hidden` oder `Default` für jedes Feld.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Ein nicht aufgeführtes Feld folgt seinen eigenen Einstellungen, wie bei `Default`. Eine Anfrage wird mit einem Fehler `400` abgelehnt, wenn ein Schlüssel keine gültige **Vorlagenvariable** ist – Kleinbuchstaben, Ziffern und Unterstriche – oder ein Wert keiner der vier ist. Ein Schlüssel, der zu keinem Feld passt, wird behalten und ignoriert.

## Notiz-Vorlagen

Notiz-Vorlagen geben Respondern fertigen Text für Vorfall-Updates an die Hand, damit ein Statusseiten-Update um 3 Uhr nachts nicht von jemandem im Halbschlaf frei formuliert werden muss. In OneUptime Cloud brauchen Notiz-Vorlagen den Plan **Growth** oder höher.

:::steps
1. Gehen Sie zu **Vorfälle → Einstellungen → Vorlagen & Notizen → Notiz-Vorlagen** (`/dashboard/{projectId}/incidents/settings/note-templates`). Die Karte heißt **Vorlagen für öffentliche oder private Notizen für Vorfälle** – eine Bibliothek bedient beide Notiztypen.
2. Klicken Sie auf **Notizvorlage für Vorfälle erstellen** und füllen Sie seine eine Seite aus: **Vorlagenname** und **Vorlagenbeschreibung**, beide Pflicht, dann die **Notiz** selbst, in Markdown, Pflicht: der Text, mit dem eine Notiz beginnt, wenn die Vorlage gewählt wird.
3. Speichern Sie sie. Die Vorlage wird über **Vorlagen** auf beiden Notizseiten angeboten und über **Notizvorlage auswählen** in den Dialogen **Vorfall bestätigen** und **Vorfall beheben**.
:::

Wie bei Vorfall-Vorlagen werden Zeilen angelegt und angesehen, nicht direkt in der Liste bearbeitet; öffnen Sie eine Vorlage, um sie zu ändern.

**Variablen.** Eine Notiz-Vorlage kann Variablen enthalten, die beim Wählen der Vorlage mit den Werten des Vorfalls gefüllt werden, sodass der Verfasser den fertigen Text vor dem Posten sieht – und noch ändern kann:

| Variable                            | Gefüllt mit                                                             |
| ----------------------------------- | ----------------------------------------------------------------------- |
| `{{incident.title}}`                | Dem Titel des Vorfalls.                                                 |
| `{{incident.number}}`               | Seiner Nummer, zum Beispiel `INC-42` oder `#42`.                        |
| `{{incident.severity}}`             | Seinem Schweregrad.                                                     |
| `{{incident.state}}`                | Seinem aktuellen Status.                                                |
| `{{incident.startedAt}}`            | Wann er gemeldet wurde, in der Zeitzone des Verfassers, mit genannter Zone. |
| `{{incident.labels}}`               | Seinen Beschriftungen, durch Kommas getrennt.                           |
| `{{incident.affectedStatusPages}}`  | Den Statusseiten, auf denen er erscheint und die er benachrichtigt, soweit der Verfasser sie sehen kann. |
| `{{incident.customFields.<key>}}`   | Dem Wert eines benutzerdefinierten Felds, über die **Vorlagenvariable** des Felds, die der Editor **Notiz** unter **Vorlagenvariablen** mit dem Namen des Felds listet. |

Benutzerdefinierte Felder wurden früher `{{customFields.<key>}}` geschrieben; Vorlagen, die das noch verwenden, werden genauso gefüllt. Eine Variable ohne Wert oder eine, die nicht in der Liste steht, bleibt genau so stehen, wie sie geschrieben ist, damit der Verfasser sie ausfüllt. Werte werden als Text eingesetzt: Ein Vorfalltitel kann in der geposteten Notiz nicht zu einem Bild, zu HTML oder zu einem Link werden, dessen Text verbirgt, wohin er führt, auch wenn eine Adresse darin weiterhin als Link auf diese Adresse erscheint. Ein benutzerdefiniertes Feld vom Typ **Formatierter Text (Markdown)** wird als das Markdown eingesetzt, das es ist.

> [!IMPORTANT]
> Die Variablen für benutzerdefinierte Felder, Beschriftungen und Statusseiten setzen die eigenen Datensätze Ihres Teams ein, jedes benutzerdefinierte Feld, ob es **In Abonnentenbenachrichtigungen aufnehmen** hat oder nicht, und eine Bibliothek bedient auch öffentliche Notizen, die auf den Statusseiten des Vorfalls erscheinen und an deren Abonnenten gemailt werden. Lesen Sie den ausgefüllten Text, bevor Sie eine öffentliche Notiz posten.

**Eine Variable einsetzen.** Sie müssen nie den Namen einer Variable tippen. Der Editor **Notiz** bietet die Variablen auf drei Wegen an, und jeder setzt die Variable an der Cursorposition ein:

- **Vorlagenvariablen**, eingeklappt unter dem Editor: Öffnen Sie es, um jede Variable mit dem zu sehen, womit sie gefüllt wird – die benutzerdefinierten Vorfallfelder des Projekts mit ihrem Namen –, und klicken Sie auf eine.
- **Variable einfügen**, am Ende der Werkzeugleiste des Editors: dieselbe Liste, mit einem Suchfeld.
- Das Tippen von `{{` in der Notiz öffnet die Liste unter dem Cursor. Tippen Sie weiter, um sie einzugrenzen, wählen Sie mit den Pfeiltasten und drücken Sie Enter oder Tab, um die Variable einzusetzen; Escape schließt die Liste.

Dieselbe Liste, Schaltfläche und `{{` gibt es bei den anderen Vorlagen mit Variablen: den Notiz-Erinnerungen einer SLA-Regel, dem Episodentitel und der Episodenbeschreibung einer Gruppierungsregel für Vorfälle oder Warnungen, der Vorfall- und Warnungsbeschreibung und den Behebungsnotizen einer Monitorregel, den Vorlagen einer SLO-Burn-Rate-Regel und den eigenen Abonnenten-Benachrichtigungsvorlagen einer Statusseite.

Notiz-Vorlagen tauchen dort auf, wo Sie sie wirklich brauchen: Die Bestätigungsdialoge **Vorfall bestätigen** und **Vorfall beheben** bieten beide über dem Feld **Öffentliche Notiz** die Auswahl **Notizvorlage auswählen**, eingeklappt unter **Öffentliche Notiz hinzufügen**. Wie sich öffentliche und private Notizen unterscheiden, steht unter [Vorfallnotizen, Eigentümer & Feed](/docs/incidents/notes-owners-and-feed).

## Genehmigung öffentlicher Notizen

**Genehmigung öffentlicher Notizen** lässt öffentliche Notizen zu Vorfällen und Vorfall-Episoden genehmigen, bevor sie veröffentlicht werden, für die Updates, die ein zweites Paar Augen brauchen, bevor Kunden sie lesen. Sie ist in jedem Projekt aus, bis Sie sie einschalten.

:::steps
1. Gehen Sie zu **Vorfälle → Einstellungen → Vorlagen & Notizen → Genehmigung öffentlicher Notizen** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. Klicken Sie unter **Wer genehmigt** auf **Genehmigungsschritt hinzufügen** und wählen Sie die **Genehmigende** des Schritts: Personen, Teams oder beides, von denen jede eine Notiz für den Schritt genehmigen kann. Ein **Name**, etwa Rechtsabteilung, ist optional: Notizen, die auf den Schritt warten, zeigen ihn.
3. Schalten Sie **Genehmigung verlangen, bevor öffentliche Notizen veröffentlicht werden** ein. Von da an wartet eine neue öffentliche Notiz, ebenso wie die Bearbeitung einer veröffentlichten, bis sie genehmigt ist.
:::

Die meisten Projekte brauchen einen Schritt. Fügen Sie einen weiteren hinzu, wenn eine Notiz eine zweite Genehmigung braucht, zum Beispiel von Ihrer Rechtsabteilung nach Ihrer Support-Leitung. Die Schritte werden in der Reihenfolge der Liste genehmigt, die Sie per Ziehen umordnen, und eine Notiz wird veröffentlicht, wenn der letzte sie genehmigt.

- **Jeder Schritt nennt jemanden.** Ein Schritt braucht mindestens eine Person oder ein Team, und die Genehmigung lässt sich erst einschalten, wenn ein Schritt jemanden nennt.
- **Der letzte Schritt bleibt, solange die Genehmigung eingeschaltet ist.** Um ihn zu löschen, schalten Sie zuerst die Genehmigung aus oder fügen einen weiteren Schritt hinzu.
- **Änderungen gelten sofort.** Wer genehmigen darf, wird gelesen, wenn jemand entscheidet, und Notizen, die bereits warten, folgen Ihren Änderungen. Wenn Sie Schritte hinzufügen, löschen oder neu ordnen oder ändern, wen ein Schritt nennt, wird jeder, der eine wartende Notiz jetzt genehmigen kann und noch nicht zu ihr gefragt wurde, über seine Benachrichtigungseinstellungen gefragt, ebenso jemand, der einem Team beitritt, das der Schritt nennt, auf den eine Notiz wartet. Niemand wird zweimal zum selben Schritt einer Notiz gefragt. Wer vom Schritt oder aus seinem Team entfernt wird, kann nicht mehr über die Notiz entscheiden, und seine Nachricht dazu in Slack, Microsoft Teams oder Mattermost sagt das. Eine Notiz behält die Genehmigungen, die sie hat.
- **Niemand genehmigt die eigene Notiz oder zwei Schritte einer Notiz.** Wer eine Notiz zur Genehmigung gesendet hat, kann sie weder genehmigen noch ablehnen, und wer einen ihrer Schritte genehmigt hat, kann keinen weiteren genehmigen.
- **Einrichtung, bevor Genehmigende an Bord sind.** Weisen Sie den Schritt einem eigenen Team zu (mit Leseberechtigung für Vorfälle und öffentliche Notizen) — lassen Sie es leer, um alle öffentlichen Notizen zurückzuhalten, bis Genehmigende beitreten, oder nehmen Sie mindestens zwei vorübergehende Ersatz-Genehmigende hinein und entfernen Sie sie, sobald die festen Genehmigenden eingearbeitet sind. Solange ein Schritt noch keine aktiven Projektmitglieder hat (ein leeres Team, offene Einladungen oder ehemalige Mitglieder), wird er mit **Noch keine aktiven Genehmigenden** markiert, und der Schalter, das Eingabefeld und wartende Notizen weisen darauf hin, dass Notizen warten, bis jemand beitritt.

Nur Projektinhaber und Projektadministratoren können diese Einstellungen ändern, und alle, die die Notizen lesen, sehen, wer sie genehmigt. **Geplante Wartung → Einstellungen → Genehmigung öffentlicher Notizen** ist dieselbe Seite für Wartungsereignisse, mit eigenem Schalter und eigenen Schritten. Was eine Notiz tut, während sie wartet, und wie Genehmigende entscheiden, steht unter [Genehmigung öffentlicher Notizen](/docs/incidents/notes-owners-and-feed#genehmigung-öffentlicher-notizen).

## Abonnentenbenachrichtigungen

Wenn jemand einen Vorfall meldet, beginnt **Statusseiten-Abonnenten benachrichtigen** angehakt, sodass die Abonnenten der Statusseite von dem Vorfall erfahren, es sei denn, die meldende Person entfernt den Haken. Wenn Ihr Team an einem Vorfall arbeitet, bevor jemand außerhalb davon erfährt, lassen Sie das Kästchen stattdessen ohne Haken beginnen: Gehen Sie zu **Vorfälle → Einstellungen → Vorlagen & Notizen → Abonnentenbenachrichtigungen** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`) und schalten Sie **Statusseiten-Abonnenten standardmäßig benachrichtigen** aus. Der Schalter ist in jedem Projekt an, bis Sie ihn ausschalten, und speichert beim Umlegen sofort. Nur Projektinhaber und Projektadministratoren können ihn ändern; für alle anderen ist der Schalter gesperrt und nennt die nötige Berechtigung.

Solange er aus ist, beginnt das Kästchen auf **Neuen Vorfall melden** ohne Haken, ob der Vorfall aus der Vorfallsliste, aus einer Vorlage, aus einer Warnung oder von einem Monitor gemeldet wird, und seine Beschreibung sagt, dass es in diesem Projekt standardmäßig nicht aktiviert ist. Abonnenten werden nur benachrichtigt, wenn die meldende Person es anhakt. Auf der Zusammenfassung vor dem Absenden steht neben seinem **Nein** **Auf Ja ändern**: Das hakt das Kästchen an, ohne dass Sie zu **Betroffene Ressourcen** zurückkehren. Für einen privaten Vorfall, den keine Statusseite zeigt, gibt es das nicht. Der Schalter ändert nur, wie das Kästchen beginnt: Der Vorfall speichert, wie das Kästchen belassen wurde, und einer, der ohne Benachrichtigung gemeldet wurde, bleibt still, wie [Einen Vorfall melden](/docs/incidents/declaring-incidents) beschreibt.

Die Vorfallformulare von Slack und Microsoft Teams fragen ebenfalls: Ihr Kästchen beginnt so, wie der Schalter es vorgibt, der Vorfall wird so gemeldet, wie es gelassen wird, und die Nachricht, die ihn bestätigt, sagt, ob Statusseiten-Abonnenten benachrichtigt werden, und nennt die Statusseiten, oder warum nicht. Ein Vorfall, den Sie von OneUptime AI melden lassen, folgt dem Schalter: Dort fragt nichts nach den Abonnenten, daher wird er, solange der Schalter aus ist, ohne Benachrichtigung gemeldet, und Sie können die Abonnenten später mit einer öffentlichen Notiz informieren. Vorfälle, die auf anderem Weg entstehen – durch Monitore oder über die API, Terraform oder Workflows –, behalten ihr eigenes `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, das Abonnenten benachrichtigt, solange es nicht `false` ist. Über die API ist der Schalter das Feld `notifyStatusPageSubscribersOfNewIncidentsByDefault` des Projekts.

## Postmortem-Vorlagen

Eine Postmortem-Vorlage ist das Gerüst der Aufarbeitung, die Sie nach einem Vorfall schreiben – Ihre Überschriften, Ihre Denkanstöße, Ihre Standardfragen –, damit jede Nachbetrachtung im Projekt derselben Form folgt. In OneUptime Cloud brauchen Postmortem-Vorlagen den Plan **Growth** oder höher.

:::steps
1. Gehen Sie zu **Vorfälle → Einstellungen → Vorlagen & Notizen → Postmortem-Vorlagen** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). Die Karte heißt **Postmortem-Vorlagen**.
2. Klicken Sie auf **Postmortem-Vorlage für Vorfälle erstellen** und füllen Sie seine eine Seite aus: **Vorlagenname** und **Vorlagenbeschreibung**, beide Pflicht, dann **Postmortem-Vorlage**, den Text selbst, in Markdown, Pflicht.
3. Speichern Sie sie. Die Seite **Postmortem** jedes Vorfalls bietet nun **Vorlage anwenden** an: im Menü **⋯** der Karte **Postmortem** und, solange das Postmortem leer ist, bei **Beginnen mit** darunter.
:::

Angewendet wird eine Vorlage vom Vorfall aus, nicht aus den Einstellungen. Öffnen Sie einen Vorfall, wählen Sie **Postmortem** in seinem Seitenmenü (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`) und nutzen Sie **Vorlage anwenden**. Das öffnet den Dialog **Postmortem-Vorlage anwenden** mit dem Dropdown **Vorlage auswählen**; ein leeres Postmortem übernimmt die gewählte Vorlage sofort, für alle, die daran schreiben, und Sie ändern sie wie Ihre eigenen Worte. Ist es schon geschrieben, fragt es zuerst mit **Postmortem ersetzen?** nach und bewahrt, was es sagte, in seinem Versionsverlauf auf, sodass Sie es wiederherstellen können. Vorfall-Episoden haben ebenfalls eine Seite **Postmortem** und greifen auf dieselbe Vorlagenbibliothek zu: Dort öffnet sich die Vorlage im Dialog **Postmortem bearbeiten**, damit Sie sie vor dem Speichern ändern. **Vorlage anwenden** erscheint erst, wenn das Projekt eine Postmortem-Vorlage hat; gibt es nur eine, ist sie bereits gewählt. Eine Vorlage ändert nur, was das Postmortem sagt – ob es auf der Statusseite steht, wann es veröffentlicht wurde und seine Anhänge bleiben unverändert.

## Postmortem-Status

Das Postmortem jedes Vorfalls hat einen der Postmortem-Status des Projekts, sodass **Vorfälle → Postmortem-Analysen** zeigen kann, welche Postmortems noch ausstehen. Bearbeiten Sie sie unter **Vorfälle → Einstellungen → Vorlagen & Notizen → Postmortem-Status** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`): Ein neues Projekt hat **Nicht gestartet**, **Entwurf**, **Abgeschlossen** und **Nicht erforderlich**, und eigene, etwa **In Prüfung**, legen Sie mit **Postmortem-Status erstellen** an. In OneUptime Cloud braucht das Hinzufügen oder Ändern eines Status den Plan **Growth** oder höher.

**Nicht gestartet**, **Entwurf** und **Abgeschlossen** sind vordefiniert: OneUptime verschiebt Postmortems in sie, während sie geschrieben und veröffentlicht werden, daher können sie umbenannt, aber nicht gelöscht oder archiviert werden. Die Position eines Status bestimmt, ob ein Postmortem darin noch aussteht, angezeigt unter **Zählt als**. Siehe [Postmortem-Analysen](/docs/incidents/postmortems#verfolgen-wo-jedes-postmortem-steht).

## Benutzerdefinierte Felder

Mit benutzerdefinierten Feldern führen Sie eigene Metadaten an jedem Vorfall mit – einen internen Dienstnamen, die Referenz auf ein Change-Ticket, eine Kundenstufe – und stellen bei jedem gemeldeten Vorfall dieselben Fragen, etwa nach seiner Auswirkung und wann er voraussichtlich behoben ist. In OneUptime Cloud brauchen benutzerdefinierte Felder den Plan **Growth** oder höher.

:::steps
1. Gehen Sie zu **Vorfälle → Einstellungen → Felder & Workflow → Benutzerdefinierte Felder** (`/dashboard/{projectId}/incidents/settings/custom-fields`). Die Seite heißt **Benutzerdefinierte Vorfall-Felder** und listet die Felder in ihrer **Reihenfolge**, jedes nur mit **Feldname** und **Feldtyp**.
2. Klicken Sie auf **Benutzerdefiniertes Vorfallsfeld erstellen** und füllen Sie **Feldname**, **Feldbeschreibung** und **Feldtyp** aus – und bei einem Dropdown-Typ seine Optionen, direkt unter dem Typ.
3. Um bei jedem gemeldeten Vorfall nach dem Feld zu fragen, öffnen Sie **Weitere Felder** und schalten **Beim Erstellen anzeigen** ein, und **Beim Erstellen erforderlich**, wenn es beantwortet werden muss.
4. Speichern Sie es und ziehen Sie die Zeile dann an ihrem Griff dorthin, wo das Feld stehen soll. **Bearbeiten** in der Zeile eines Felds öffnet seine übrigen Einstellungen.
:::

Das Anlegen eines Felds fragt auf einer Seite nach **Feldname**, **Feldbeschreibung** und **Feldtyp** – und bei einem Dropdown-Typ nach seinen Optionen, direkt unter dem Typ. Die Werte eines neuen Felds werden eingetippt. Alles andere steht unter **Weitere Felder**, das beim Anlegen wie beim Bearbeiten eines Felds eingeklappt beginnt; eingeklappt nennt seine Überschrift, was darin steht, und zeigt, was gesetzt ist. Um ein Feld anzulegen, das seinen Wert stattdessen aus einem benutzerdefinierten Monitorfeld kopiert, öffnen Sie das Menü **Mehr** (**⋯**) neben **Benutzerdefiniertes Vorfallsfeld erstellen** und wählen **Zugeordnetes benutzerdefiniertes Feld erstellen** – siehe [Von einem Monitor kopierte Felder](#von-einem-monitor-kopierte-felder).

Jede Definition hat:

- **Feldname** – Pflicht, mindestens zwei Zeichen. Der Platzhalter schlägt einen Slug-artigen Namen wie `internal-service` vor.
- **Feldbeschreibung** – optional.
- **Feldtyp** – Pflicht. Er bestimmt, wie Daten eingegeben werden; die Typen sind unten aufgeführt. Dropdown-Typen brauchen zusätzlich ihre Optionen.
- **Dropdown-Optionen** – die Werte, die im Dropdown erscheinen, jeder mit einer optionalen Farbe: Die kleine Schaltfläche neben einer Option zeigt ihre Farbe und öffnet dieselben benannten Farben wie jedes andere Farbfeld, mit **Keine Farbe** zuerst und **Benutzerdefinierte Farbe** für einen genauen Code. Ziehen Sie eine Option am Griff am Anfang ihrer Zeile, um zu ändern, wo sie aufgeführt ist. Optionen lassen sich hinzufügen, umbenennen und entfernen, auch wenn Vorfälle schon Werte haben; siehe [Die Optionen eines Dropdowns ändern](#die-optionen-eines-dropdowns-ändern).
- **Reihenfolge** – wo das Feld unter den benutzerdefinierten Feldern des Vorfalls erscheint: auf der Seite **Benutzerdefinierte Felder** des Vorfalls, im Schritt **Details** und in Abonnentennachrichten. Es gibt keine Zahl einzutippen: Ziehen Sie ein Feld am Griff am Anfang seiner Zeile nach oben oder unten, und ein neues Feld wird ans Ende angefügt. Ziehen ist aus, solange ein Filter oder eine Suche die Liste eingrenzt.
- **Beim Erstellen anzeigen** – unter **Weitere Felder**. Fragt im Schritt **Details** nach dem Feld, wenn ein Vorfall aus dem Dashboard gemeldet wird (siehe [Einen Vorfall melden](/docs/incidents/declaring-incidents)). Eine Vorfall-Vorlage kann jedem Feld einen Startwert geben, ob es beim Erstellen angezeigt wird oder nicht, und für die aus ihr gemeldeten Vorfälle nach einem Feld fragen oder es auslassen – siehe [Benutzerdefinierte Felder beim Erstellen](#benutzerdefinierte-felder-beim-erstellen). [Formulare](/docs/forms/building#benutzerdefinierte-felder) folgen dem nicht: Ein Formular fragt nur die Felder, die ihm hinzugefügt wurden.
- **Beim Erstellen erforderlich** – unter **Weitere Felder**, angeboten, sobald **Beim Erstellen anzeigen** an ist. Der Schritt **Details** lässt Sie den Vorfall erst melden, wenn das Feld ausgefüllt ist, und ein Feld vom Typ **Boolescher Wert** muss eingeschaltet sein. Nur das Dashboard prüft das; siehe [„Beim Erstellen erforderlich“ prüft nur das Dashboard](#beim-erstellen-erforderlich-prüft-nur-das-dashboard).
- **In Abonnentenbenachrichtigungen aufnehmen** – unter **Weitere Felder**. Sendet das Feld und seinen Wert mit den Nachrichten des Vorfalls an Statusseiten-Abonnenten: die Standard-E-Mail, die Slack- und Microsoft-Teams-Nachrichten und Webhooks, aber nicht SMS. Abonnenten stehen meist außerhalb Ihres Teams; schalten Sie es also nur für Felder ein, die gefahrlos geteilt werden können. Siehe [Abonnenten & Ankündigungen](/docs/status-pages/subscribers#vorfälle).
- **Vorlagenvariable** – der Schlüssel, über den eine Vorlage das Feld erreicht, `{{incident.customFields.<key>}}`, in Notiz-Vorlagen und eigenen Abonnenten-Benachrichtigungsvorlagen. Er wird beim Anlegen des Felds aus dessen Namen gebildet – Kleinbuchstaben, Ziffern und Unterstriche, sodass `Expected Resolution` zu `expected_resolution` wird, mit angehängtem `_2`, `_3` und so weiter, wenn ein anderes Feld den Schlüssel schon hat – und er ändert sich nicht, wenn das Feld umbenannt wird. Niemand setzt ihn von Hand: Die API ignoriert einen dafür gesendeten Wert. Mit dem älteren `{{customFields.<key>}}` geschriebene Vorlagen funktionieren weiter. Nachschlagen müssen Sie ihn nie: Die Editoren, die ihn einsetzen – die **Notiz** einer Notiz-Vorlage und die eigenen Abonnenten-Benachrichtigungsvorlagen einer Statusseite für Vorfallereignisse –, listen die Variable jedes Felds unter **Vorlagenvariablen**, mit dem Namen des Felds. Auch das Formular **Bearbeiten** eines Felds zeigt sie, schreibgeschützt, unten in **Weitere Felder**, mit einer Schaltfläche, die sie kopiert.

**Reihenfolge**, **Beim Erstellen anzeigen**, **Beim Erstellen erforderlich**, **In Abonnentenbenachrichtigungen aufnehmen** und **Vorlagenvariable** gibt es nur bei benutzerdefinierten Vorfallfeldern. Die benutzerdefinierten Felder von Monitoren, Warnungen, Wartungsereignissen und den anderen Ressourcen haben sie nicht.

Die Definitionen liegen in einem eigenen Modell; die Werte liegen am Vorfall selbst in der Spalte `customFields`. An einem einzelnen Vorfall füllen Sie sie über **Benutzerdefinierte Felder** im Seitenmenü des Vorfalls aus (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), wo die Felder in ihrer **Reihenfolge** aufgeführt sind. Vorfall-Vorlagen halten Werte für dieselben Felder in ihren eigenen `customFields`.

**Eine Lücke, die man kennen sollte.** Definitionen benutzerdefinierter Vorfallfelder sind der einzige Teil der Vorfall-Familie ohne Workflow-Trigger – siehe den Workflow-Abschnitt weiter unten.

### Feldtypen

| Feldtyp                         | Eingegeben als                                        | Gut für                                              |
| ------------------------------- | ----------------------------------------------------- | ---------------------------------------------------- |
| **Text**                        | Eine Textzeile                                        | Eine Change-Ticket-Referenz, einen internen Dienstnamen |
| **Zahl**                        | Eine Zahl                                             | Geschätzte Dauer in Minuten, betroffene Benutzer     |
| **Boolescher Wert**             | Ein Ja/Nein-Schalter                                  | Eine Bestätigung, „kundenseitig“                     |
| **Dropdown (Einfachauswahl)**   | Eine Option aus einer Liste                           | Auswirkung, Region                                   |
| **Dropdown (Mehrfachauswahl)**  | Mehrere Optionen aus einer Liste                      | Betroffene Systeme                                   |
| **Datum**                       | Ein Datum                                             | Ein Vertragsverlängerungsdatum                       |
| **Datum und Uhrzeit**           | Ein Datum und eine Uhrzeit                            | Voraussichtliche Behebung                            |
| **Langer Text**                 | Mehrere Zeilen reiner Text                            | Betroffene Benutzer oder Systeme, zusätzliche Informationen |
| **Formatierter Text (Markdown)** | Formatierter Text, im Markdown-Editor mit seinem visuellen Modus | Ein Workaround mit Links und Listen        |
| **Datei** | Eine Datei, auf das Feld gezogen oder ausgewählt | Ein unterschriebener Änderungsantrag, ein Screenshot |
| **Mehrere Dateien** | Bis zu 10 Dateien | Screenshots, Logs und Paketmitschnitte |

**Langer Text** und **Formatierter Text (Markdown)** stehen für die benutzerdefinierten Felder jeder Ressource zur Verfügung, nicht nur für Vorfälle. Ein formatierter Wert wird als das Markdown gespeichert, in dem er geschrieben wurde. Es gibt keinen Typ für Optionsfelder oder Kontrollkästchengruppen: Verwenden Sie ein **Dropdown (Einfachauswahl)**, ein **Dropdown (Mehrfachauswahl)** oder einen **Boolescher Wert**.

### Dateifelder

Ein Feld vom Typ **Datei** hält eine Datei, ein Feld vom Typ **Mehrere Dateien** bis zu 10. Ziehen Sie auf der Seite **Benutzerdefinierte Felder** des Vorfalls Dateien auf das Feld, oder klicken Sie darauf, um sie auszuwählen: **Ersetzen** tauscht die Datei in einem Feld vom Typ **Datei** aus, und **Entfernen** nimmt eine Datei heraus. Die Seite listet jede Datei mit Namen und Größe, und ein Klick darauf lädt sie herunter. Die benutzerdefinierten Felder jeder anderen Ressource nehmen Dateien genauso an.

| Was | Grenze |
| --- | --- |
| Eine Datei | 10 MB |
| Ein Feld vom Typ **Mehrere Dateien** | 10 Dateien, zusammen 50 MB |
| Dateiarten | PDF-, Word-, RTF-, Excel-, PowerPoint- und OpenDocument-Dateien, Bilder (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF und HEIC), reiner Text, Markdown-, CSV- und JSON-Dateien, ZIP-Archive und Paketmitschnitte |

- **Geprüft nach dem, was sie enthält.** Eine Datei muss enthalten, was ihr Typ sagt, deshalb wird eine Webseite, die in `report.pdf` umbenannt wurde, abgelehnt. SVG-Bilder werden nicht angenommen, weil sie Skripte enthalten können.
- **Nur Dateien Ihres Projekts.** Ein Feld nimmt nur Dateien an, die im eigenen Projekt des Vorfalls hochgeladen wurden.
- **Heruntergeladen, nie in der Seite geöffnet.** Nur wer den Vorfall und seine benutzerdefinierten Felder sehen darf, kann seine Dateien herunterladen.
- **Überall sonst benannt, nicht verlinkt.** Die Vorfallliste und ihr CSV-Export, der Feed, Notizvorlagen und Abonnentennachrichten zeigen ein Dateifeld als die Namen seiner Dateien. Der Filter der Liste fragt, ob das Feld **Hat Dateien** oder **Keine Dateien** hat. Slack und Microsoft Teams lassen Dateifelder bei den benutzerdefinierten Feldern weg, die sie bearbeiten lassen: Fügen Sie Dateien in OneUptime hinzu.
- **Gelöscht, sobald nichts sie mehr hält.** Eine Datei, die entfernt oder ersetzt wird, und die Dateien eines gelöschten Vorfalls werden gelöscht, es sei denn, etwas anderes, etwa ein anderer Vorfall oder eine Vorlage, hält sie noch.
- **Über die API und Terraform.** Laden Sie die Datei mit `POST /api/file` im Projekt des Vorfalls hoch, mit ihrem `name`, ihrem `fileType` und den Bytes als Base64 in `file`, und setzen Sie das Feld dann auf die zurückgegebene `_id`. Das Feld liest sich als die Dateien zurück, die es hält, jede mit ihrer `fileId`, `name`, `fileType` und `size`. Schreiben Sie in Terraform jede Datei als `{ fileId = oneuptime_file.contract.id }`, damit der Plan dem entspricht, was das Feld zurückliefert.

### „Beim Erstellen erforderlich“ prüft nur das Dashboard

**Beim Erstellen erforderlich** hält das Formular **Vorfall melden** zurück, und sonst nichts. Vorfälle, die ein Monitor, die API, Slack, Microsoft Teams oder KI öffnet, können kein Formular ausfüllen, also werden sie mit leerem Feld angelegt. Sobald ein Vorfall existiert, bleibt jedes Feld auf seiner Seite **Benutzerdefinierte Felder** optional, sodass ein Responder, der mitten im Ausfall einen Wert korrigiert, nie nach allen anderen gefragt wird. Verstehen Sie es als Aufforderung an die Leute, die Vorfälle melden, nicht als Versprechen, dass jeder Vorfall einen Wert hat.

Die [benutzerdefinierten Felder beim Erstellen](#benutzerdefinierte-felder-beim-erstellen) einer Vorlage sind genauso: Sie prägen das Formular **Vorfall melden** und sonst nichts. [Formulare](/docs/forms/building#erforderliche-fragen) sind die Ausnahme, denn der Server prüft die **Erforderlich**-Fragen eines Formulars, wenn das Formular abgesendet wird.

### Von einem Monitor kopierte Felder

Ein benutzerdefiniertes Feld kann seinen Wert aus einem benutzerdefinierten Feld der Monitore des Vorfalls übernehmen, statt ihn eintippen zu lassen – etwa eine Region oder eine Kundenstufe, die Ihre Monitore schon festhalten. Um eines anzulegen, öffnen Sie das Menü **Mehr** (**⋯**) neben **Benutzerdefiniertes Vorfallsfeld erstellen** und wählen **Zugeordnetes benutzerdefiniertes Feld erstellen**. Es fragt nach drei Dingen:

- **Monitorfeld** – das zu kopierende benutzerdefinierte Monitorfeld. Jedes wird angeboten, jedes mit seinem Typ unter dem Namen. Das neue Feld bekommt diesen Typ und bei einem Dropdown dessen Optionen, sodass die beiden immer zusammenpassen.
- **Feldname** – beginnt mit dem Namen des Monitorfelds, bis Sie einen anderen tippen.
- **Feldbeschreibung** – optional.

Der Wert wird ausgefüllt, wenn ein Vorfall mit einem Monitor angelegt wird, und aktuell gehalten, wenn sich der Wert des Monitors ändert. Haben die Monitore eines Vorfalls unterschiedliche Werte, bleibt ein Feld mit einem Wert, wie es ist, und ein Mehrfachauswahlfeld bekommt alle. Kopieren leert nie einen Wert: Ein Vorfall ohne Monitor behält, was darin eingetippt ist, und das Leeren des Monitorwerts lässt die Kopien in Ruhe. Der Schritt **Details** fragt nicht nach einem kopierten Feld, sobald der Vorfall einen Monitor hat.

Um den Wert eines bestehenden Felds aus einem Monitor zu kopieren, das kopierte Monitorfeld zu wechseln oder wieder zum Eintippen zurückzukehren, öffnen Sie **Bearbeiten** in der Zeile des Felds und nutzen **Wert übernehmen von** unter **Weitere Felder**. Benutzerdefinierte Felder von Warnungen und geplanten Wartungen können auf dieselbe Weise aus ihren Monitoren kopieren.

### Werte benutzerdefinierter Felder über die API

Bei `POST /api/incident` und bei Updates eines Vorfalls ist `customFields` ein Objekt, geschlüsselt nach dem **Feldname** jedes Felds:

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

Ein Update ersetzt die Werte aller benutzerdefinierten Felder des Vorfalls: Jedes Feld, das es auslässt, verliert seinen Wert, und eine Datei, die nur dieses Feld enthielt, wird mit ihm gelöscht. Um ein Feld zu ändern und die anderen zu behalten, lesen Sie die `customFields` des Vorfalls, ändern Sie darin Ihr Feld, und senden Sie alle.

Wenn ein Benutzer oder ein API-Schlüssel einen Vorfall anlegt oder ändert, muss jeder Wert, den die Anfrage setzt oder ändert, zu seinem Feld passen, sonst wird die Anfrage mit einem Fehler `400` abgelehnt, der das Feld und den gesendeten Wert nennt:

| Feldtyp                                                     | Akzeptiert                                                     |
| ----------------------------------------------------------- | -------------------------------------------------------------- |
| **Text**, **Langer Text**, **Formatierter Text (Markdown)** | Text. Eine Zahl, `true` oder `false` wird so gespeichert, wie sie gesendet wurde. |
| **Zahl**                                                    | Eine Zahl oder Text, der eine ist, etwa `"42"`.                |
| **Boolescher Wert**                                         | `true` oder `false`, oder den Text `"true"` oder `"false"`.    |
| **Datum**, **Datum und Uhrzeit**                            | Ein Datum, vorzugsweise als ISO-8601-Text.                     |
| **Dropdown (Einfachauswahl)**                               | Eine seiner Optionen.                                          |
| **Dropdown (Mehrfachauswahl)**                              | Eine Liste seiner Optionen oder eine einzelne Option für sich. |
| **Datei** | Die ID einer Datei oder `{ "fileId": "<id>" }`, einer im Projekt des Vorfalls hochgeladenen Datei. |
| **Mehrere Dateien** | Eine Liste davon, bis zu 10, oder eine einzelne für sich. |

Bei einem **Dropdown (Mehrfachauswahl)** nennt die Ablehnung die ersten 10 Einträge, die nicht zu seinen Optionen gehören, und dann, wie viele es darüber hinaus sind.

Was nicht geprüft wird, damit bestehende Integrationen weiter funktionieren:

- **Werte, die die Anfrage lässt, wie sie sind.** Die Karte **Benutzerdefinierte Felder** sendet beim Speichern eines Werts alle Werte zurück, sodass ein Wert, der gespeichert wurde, bevor es diese Prüfungen gab, oder eine inzwischen entfernte Dropdown-Option Sie nie daran hindert, die anderen zu speichern. Eine Mehrfachauswahl behält die Einträge, die sie schon hatte.
- **Schlüssel, die nicht der Name eines benutzerdefinierten Vorfallfelds sind**, etwa der `jiraIssueKey`, den die [Jira-Integration](/docs/integrations/jira) schreibt.
- **Leere Werte.** `null` oder ein leerer String leert ein Feld.
- **Aus einem benutzerdefinierten Monitorfeld kopierte Werte** und Schreibvorgänge von OneUptime selbst.
- **Beim Erstellen erforderlich.** Die API fragt nie nach einem Feld.

Ein Vorfall, den ein Formular oder der Workflow-Schritt **Vorfall erstellen (einzeln)** aus einer Vorlage meldet (`createdIncidentTemplateId`), beginnt mit den Werten der benutzerdefinierten Felder der Vorlage, Feld für Feld unter die zusammengeführt, die er sendet (siehe [Wie eine Vorlage angewendet wird](#wie-eine-vorlage-angewendet-wird)). Ein API-Schlüssel kann nicht aus einer Vorlage melden: Eine Anfrage, die `createdIncidentTemplateId` sendet, wird abgelehnt.

### Ein Feld umbenennen

Werte werden unter dem Namen des Felds gespeichert, also muss ein Umbenennen sie verschieben. Wenn Sie einen neuen **Feldname** speichern, verschiebt OneUptime den Wert des Felds an jedem Vorfall und jeder Vorfall-Vorlage im Projekt auf den neuen Namen und aktualisiert die gespeicherten Ansichten der Vorfallliste, die das Feld zeigen oder danach filtern. Das Verschieben startet keinen Workflow **Bei Aktualisierung: Vorfall** und ändert bei keinem Vorfall den Zeitpunkt der letzten Änderung. Die **Vorlagenvariable** des Felds bleibt, wie sie war, sodass Notiz-Vorlagen, eigene Abonnenten-Benachrichtigungsvorlagen und Webhook-Integrationen, die sie verwenden, weiter funktionieren. Die benutzerdefinierten Felder jeder anderen Ressource werden genauso umbenannt, und ein Feld, das ein Monitorfeld kopiert, kopiert es unter dem neuen Namen weiter.

Zwei Umbenennungen werden abgelehnt: eine auf einen Namen, den schon ein anderes benutzerdefiniertes Vorfallfeld hat (ohne Rücksicht auf Groß- und Kleinschreibung verglichen), und eine API-Anfrage, die mehrere Felder auf einmal umbenennen würde. Workflows und API-Clients, die einen Wert über den alten Namen des Felds lesen oder schreiben, müssen auf den neuen umgestellt werden.

Nach einer Umbenennung enthält das Feld nur seine eigenen Werte. Das Löschen eines Felds lässt seine Werte an den Vorfällen, die sie hatten; Vorfälle können also unter dem neuen Namen noch Werte eines gelöschten Felds haben. Die Umbenennung leert diese, statt sie als Antworten dieses Felds zu zeigen oder an Abonnenten zu senden. Jeder Vorfall und jede Vorlage werden gemeinsam verschoben: Schlägt das Verschieben fehl, ändert sich keiner davon, das Feld behält seinen alten Namen, und das Speichern meldet einen Fehler, sodass Sie es einfach erneut versuchen können. Ein Feld, das mit dem Namen eines gelöschten Felds **angelegt** wird, ist anders: Es zeigt die Werte, die jenes Feld hinterlassen hat, und sendet sie an Abonnenten, sobald **In Abonnentenbenachrichtigungen aufnehmen** an ist.

Das Löschen eines Felds lässt die Fragen danach auf jedem [Formular](/docs/forms/building#benutzerdefinierte-felder) des Projekts stehen, aber sie werden nicht mehr gestellt: Der Formular-Builder markiert jede zum Löschen. Ein mit demselben Namen neu angelegtes Feld ist ein neues Feld und wird auf einem Formular erst gefragt, wenn jemand es dort hinzufügt. Vorfall-Vorlagen behalten ihre Einstellung **Benutzerdefinierte Felder beim Erstellen** dafür.

### Die Optionen eines Dropdowns ändern

Die Optionen eines Felds vom Typ **Dropdown (Einfachauswahl)** oder **Dropdown (Mehrfachauswahl)** lassen sich jederzeit ändern: Öffnen Sie **Bearbeiten** in der Zeile des Felds. Ein Vorfall speichert den Text der Option, die er erhalten hat; was eine Änderung mit den Vorfällen macht, die eine Option haben, hängt deshalb von der Änderung ab:

| Was Sie mit einer Option tun            | Was mit den Vorfällen geschieht, die sie haben                                                                                   |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| **Hinzufügen**                          | Nichts. Sie wird ab jetzt angeboten.                                                                                             |
| **Umbenennen** (ihren Text ändern)      | Sie zeigen den neuen Namen. Unter der Option sagt das Formular, wie viele Vorfälle das betrifft.                                 |
| **Entfernen** (der Papierkorb daneben)  | Sie behalten sie, angezeigt als _keine Option mehr_, außer Sie wählen unter **Keine Optionen mehr** eine andere Option für sie.  |
| **Ziehen** an ihrem Griff               | Nichts. Nur die Reihenfolge, in der die Optionen aufgeführt sind, ändert sich.                                                   |

Beim Öffnen zählt das Formular, wie viele Vorfälle jeden Wert haben. **Keine Optionen mehr** listet jede entfernte Option, die ein Vorfall noch hat, und jeden Wert, den Vorfälle haben, der nie eine Option war (etwa einer, der über die API geschrieben wurde), jeweils mit der Zahl der Vorfälle, die ihn haben. Behalten Sie ihn jeweils, wie er ist, oder wählen Sie die Option, die diese Vorfälle stattdessen haben sollen. **Rückgängig** holt eine versehentlich entfernte Option zurück.

Beim Speichern werden eine umbenannte Option und ein Wert, für den Sie eine Option wählen, verschoben: an jedem Vorfall und jeder Vorfall-Vorlage im Projekt, in den gespeicherten Ansichten der Vorfallliste, die danach filtern, und in den Antworten, die [Formularvorlagen](/docs/forms/building) für das Feld geben. Eine Frage eines Formulars, die nur bei dieser Option erscheint, erscheint weiterhin bei ihr. Wie bei einem umbenannten Feld startet das Verschieben keinen Workflow **Bei Aktualisierung: Vorfall** und ändert bei keinem Vorfall den Zeitpunkt der letzten Änderung; schlägt es fehl, wird nichts verschoben, und das Feld behält seine alten Optionen. Workflows, API-Clients und Terraform-Konfigurationen, die eine Option mit ihrem alten Text schreiben, brauchen den neuen Text.

Ein Vorfall, dessen Wert sein Feld nicht mehr anbietet, zeigt den Wert, markiert als _keine Option mehr_, auf seiner Seite **Benutzerdefinierte Felder** und in der Vorfallliste. Das Bearbeiten seiner anderen Felder behält ihn; wählen Sie eine andere Option, um ihn zu ändern.

Die benutzerdefinierten Felder jeder anderen Ressource funktionieren genauso: Monitore, Warnungen, Wartungsereignisse, Statusseiten, Bereitschaftsrichtlinien, Teams, Teammitglieder und Inventarelemente. Wird eine Option eines Monitorfelds umbenannt oder hinzugefügt, geschieht dasselbe in den Vorfall-, Warnungs- und Wartungsfeldern, die es kopieren (siehe [Von einem Monitor kopierte Felder](#von-einem-monitor-kopierte-felder)), damit sie weiterhin jeden Wert anbieten, den sie kopieren.

Über die API senden Sie die neue Liste als `dropdownOptions` und die Umbenennungen in `miscDataProps`:

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Jedes `to` muss nach dem Speichern eine der Optionen des Felds sein, und jedes `from` kann nur einmal umbenannt werden. Ohne `renamedDropdownOptions` ändert sich die Liste, und jeder gespeicherte Wert bleibt, wie er ist – genau das tut auch das Ändern von `dropdown_options` in Terraform.

### Terraform

Die Einstellungen stehen an der Ressource `oneuptime_incident_custom_field` als `sort_order`, `show_on_create`, `is_required_on_create` und `include_in_subscriber_notifications`. `variable_key` ist schreibgeschützt: der Schlüssel, den OneUptime beim Anlegen des Felds gebildet hat.

Lassen Sie `sort_order` weg, kommt ein neues Feld ans Ende der Liste. Eine Zahl, die Sie angeben, wird so behalten, wie Sie sie geschrieben haben, und kein anderes Feld rückt dafür weiter, auch wenn ein anderes Feld sie schon hat: Von den beiden wird das ältere zuerst angezeigt.

## Messungen

Eine Messung ist die Zeit zwischen zwei Zeitpunkten eines Vorfalls. Die **Zeit bis zur Bestätigung** ist die Zeit vom Melden eines Vorfalls, bis ihn jemand bestätigt; die **Zeit bis zur Behebung** läuft vom Melden bis zur Behebung. Sie richten eine Messung einmal ein, und OneUptime berechnet sie für jeden Vorfall, vergangene eingeschlossen, und stellt sie als Diagramm dar, sodass Sie sehen, ob Ihr Team schneller wird.

Gehen Sie zu **Vorfälle → Einstellungen → Felder & Workflow → Messungen** (`/dashboard/{projectId}/incidents/settings/measurements`) und wählen Sie **Vorfallsmessung erstellen**. Jede Definition hat einen **Namen**, einen **Startpunkt** und einen **Endpunkt**. Ihr dauerhafter **Schlüssel** wird beim Tippen aus dem Namen gebildet – „Time to Detect“ ergibt `time-to-detect` –, es gibt also nichts auszufüllen. Um einen eigenen Schlüssel zu wählen, klicken Sie vor dem Anlegen der Messung daneben auf **Bearbeiten**.

```mermaid title="Eine Messung ist die Zeit zwischen zwei Zeitpunkten"
flowchart TB
    declared["Der Vorfall wird gemeldet"] -->|"Zeit bis zur Bestätigung"| acknowledged["Der Vorfall wird bestätigt"]
    declared -->|"Zeit bis zur Behebung"| resolved["Der Vorfall wird behoben"]
    resolved -->|"Zeit bis zum Postmortem"| postmortem["Das Postmortem wird veröffentlicht"]
```

Warnungen und Wartungsereignisse haben dieselbe Funktion, unter **Warnungen → Einstellungen → Vorlagen & Felder → Messungen** und **Geplante Wartung → Einstellungen → Messungen**. Alles Folgende gilt für alle drei, jeweils mit ihren eigenen Zeitpunkten.

### Vorgefertigte Messungen

Das Formular öffnet mit **Was möchten Sie messen?**. Wählen Sie eine dieser Messungen, und Name, Beschreibung und beide Zeitpunkte werden ausgefüllt: **Weiter** zeigt die Zeitpunkte, und die Messung wird in diesem letzten Schritt angelegt.

| Wo                   | Messung                                           | Beginnt, wenn                              | Endet, wenn                           |
| -------------------- | ------------------------------------------------- | ------------------------------------------ | ------------------------------------- |
| Vorfälle             | **Zeit bis zur Bestätigung**                      | Der Vorfall wird gemeldet                  | Der Vorfall wird bestätigt            |
| Vorfälle             | **Zeit bis zur Bestätigung nach der Alarmierung** | Jemand wird zum ersten Mal alarmiert        | Der Vorfall wird bestätigt            |
| Vorfälle             | **Zeit bis zur Behebung**                         | Der Vorfall wird gemeldet                  | Der Vorfall wird behoben              |
| Vorfälle             | **Zeit bis zum Postmortem**                       | Der Vorfall wird behoben                   | Das Postmortem wird veröffentlicht    |
| Warnungen            | **Zeit bis zur Bestätigung**                      | Die Warnung wird erstellt                  | Die Warnung wird bestätigt            |
| Warnungen            | **Zeit bis zur Bestätigung nach der Alarmierung** | Jemand wird zum ersten Mal alarmiert        | Die Warnung wird bestätigt            |
| Warnungen            | **Zeit bis zur Behebung**                         | Die Warnung wird erstellt                  | Die Warnung wird behoben              |
| Geplante Wartung     | **Startverzögerung**                              | Die Wartung soll laut Plan beginnen        | Die Wartung beginnt                   |
| Geplante Wartung     | **Überziehung**                                   | Die Wartung soll laut Plan enden           | Die Wartung endet                     |
| Geplante Wartung     | **Wartungsdauer**                                 | Die Wartung beginnt                        | Die Wartung endet                     |

Wählen Sie **Etwas anderes**, um die zwei Zeitpunkte selbst zu wählen. Ein Name, den Sie getippt haben, bleibt erhalten, wenn Sie eine dieser Messungen wählen.

### Die zwei Zeitpunkte wählen

Der zweite Schritt, **Beginn und Ende**, hat **Beginnt, wenn** und **Endet, wenn**. Jedes listet in einfachen Worten die Zeitpunkte, an denen eine Messung beginnen oder enden kann. Eine neue Messung beginnt, wenn der Vorfall gemeldet wird; meistens wählen Sie also nur, wo sie endet.

| Zeitpunkt                                    | Wann er eintritt                                                             | In der API gespeichert als                            |
| -------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **Der Vorfall wird gemeldet**                | Wann der Vorfall in OneUptime begann: als er angelegt wurde, sofern niemand eine frühere Zeit gesetzt hat. | `Declared At` (`Timeline Start` ist derselbe Augenblick) |
| **Jemand wird zum ersten Mal alarmiert**      | Wann eine Bereitschaftsrichtlinie oder eine direkte Alarmierung zum ersten Mal jemanden über den Vorfall benachrichtigt – siehe unten. | `First Paged At`                                      |
| **Der Vorfall wird bestätigt**               | Wann er Ihren bestätigten Status oder einen Status danach erreicht (auch ein Beheben direkt vom Start zählt). | `State Role Entered`, Rolle `Acknowledged`            |
| **Der Vorfall wird behoben**                 | Wann er Ihren behobenen Status erreicht.                                     | `State Role Entered`, Rolle `Resolved`                |
| **Das Postmortem wird veröffentlicht**       | Wann das Postmortem des Vorfalls veröffentlicht wird.                        | `Postmortem Posted At`                                |
| **Der Vorfall erreicht einen von Ihnen gewählten Status** | Jeder Ihrer Vorfallsstatus. Das Formular fragt dann, welcher.   | `State Entered`, mit dem Status                       |
| **Die Auswirkung beginnt**                   | Wann Kunden zum ersten Mal betroffen waren – siehe unten.                    | `Impact Started At`                                   |
| **Der Vorfall erreicht seinen ersten Status** | Wann er den Status erreicht, in dem neue Vorfälle beginnen, etwa Identifiziert. | `State Role Entered`, Rolle `Created`              |
| **Der Vorfall wird in OneUptime erstellt**   | Meist derselbe Augenblick, in dem er gemeldet wird.                          | `Created At`                                          |

Warnungen beginnen mit **Die Warnung wird erstellt** und haben kein Postmortem; geplante Wartung ergänzt **Die Wartung soll laut Plan beginnen** und **Die Wartung soll laut Plan enden**, das geplante Fenster, neben **Die Wartung beginnt**, **Die Wartung endet** und **Die Wartung wird abgeschlossen**.

Das Erreichen von **bestätigt** oder **behoben** folgt dem Status, der diese Rolle spielt, sodass es weiter funktioniert, wenn Sie den Status umbenennen oder ersetzen. **Ein von Ihnen gewählter Status** ist an genau diesen einen Status gebunden.

### Weitere Felder

Ein paar Optionen, die die meisten Messungen nie ändern, sind am Ende des Schritts **Beginn und Ende** unter **Weitere Felder** eingeklappt, auf die Standardwerte gesetzt, die auch die API verwendet. Eingeklappt nennt seine Überschrift sie und zeigt die geänderten.

- **Wenn der Beginn mehrmals eintritt** und **Wenn das Ende mehrmals eintritt** erscheinen für einen Zeitpunkt, der einen Status erreicht. Ein wiedereröffneter Vorfall kann denselben Status erneut erreichen. **Das erste Mal verwenden** ist der Standard und entspricht den eingebauten Vorfallzeiten; **Das letzte Mal verwenden** folgt einem wiedereröffneten Vorfall bis zu seinem letzten Durchgang.
- **Dauern anzeigen in** ist die Einheit, die die Diagramme der Messung verwenden. **Automatisch** ist der Standard: Es zeichnet Sekunden auf, die Diagramme mit wachsenden Zahlen als Sekunden, Minuten, Stunden oder Tage zeigen. **Minuten**, **Stunden** oder **Tage** halten ein Diagramm in einer Einheit. Jeder Punkt wird in der gewählten Einheit geschrieben, und eine Änderung schreibt die Punkte der Messung in der neuen Einheit neu.
- **Diagramm-Zusammenfassung** ist, wie **Diagramm anzeigen** viele Vorfälle zusammenfasst: standardmäßig **Durchschnitt**, oder **Median**, das 90., 95. oder 99. Perzentil, **Längste** oder **Kürzeste**.
- **Auf Vorfallseiten anzeigen** zeigt die Messung in der Karte **Messungen** auf der Seite jedes Vorfalls (siehe unten). Es ist standardmäßig an; schalten Sie es für eine Messung aus, die Sie nur als Diagramm wollen. Warnungen und geplante Wartung nennen es **Auf Warnungsseiten anzeigen** und **Auf Seiten von Wartungsereignissen anzeigen**.

Beim Bearbeiten einer Messung kommt ein Schalter **Aktiviert** hinzu: Schalten Sie ihn aus, um das Messen von Vorfällen zu beenden. Die Zahlen der Messung verschwinden aus den Diagrammen und von den Seiten der Vorfälle, auch der früheren, bis Sie ihn wieder einschalten.

### Was eine Messung meldet

| Status             | Bedeutung                                                                                     |
| ------------------ | --------------------------------------------------------------------------------------------- |
| **Aufgezeichnet**  | Beide Zeitpunkte sind eingetreten. Die Dauer steht am Vorfall und im Diagramm.                |
| **Ausstehend**     | Ein Zeitpunkt ist noch nicht eingetreten, kann es aber noch – der Vorfall ist noch offen.     |
| **Not Applicable** | Ein Zeitpunkt kann nie eintreten – der Status wurde übersprungen, oder die Zeit wurde nie festgehalten. |
| **Invalid**        | Beide Zeitpunkte sind eingetreten, aber das Ende liegt vor dem Beginn. Ihre festgehaltenen Zeiten widersprechen sich. |

Nur **Aufgezeichnet**-Werte werden zu Diagrammpunkten. Ein übersprungener Zeitpunkt schreibt nichts statt einer Null, sodass er keinen Durchschnitt zu sich hinziehen kann.

**Invalid** ist der Status, den man im Auge behalten sollte. Ihn meldet eine Messung, wenn die Zeitachse, aus der sie berechnet wurde, falsch ist – etwa ein Ende 17 Minuten vor seinem Beginn. Das ist bewusst lauter als eine plausibel wirkende Zahl, die niemand hinterfragt.

### Auf der Seite jedes Vorfalls

Die Seite jedes Vorfalls zeigt seine eigenen Messungen in einer Karte **Messungen**, direkt unter **Vorfalldetails**, in der Reihenfolge der Liste auf dieser Einstellungsseite. Jede sagt, was sie misst – **Gemeldet → Bestätigt** –, und was sie für diesen Vorfall anzeigt:

| Sie zeigt                         | Wann                                                                                                                              |
| --------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| Eine Dauer, etwa **4 Minuten**    | Beide Zeitpunkte sind eingetreten (**Aufgezeichnet**). Sie steht in der Einheit der Messung: **Automatisch** liest sich wie die anderen Zeiten der Seite, **1 Stunde, 5 Minuten**, und **Stunden** liest sich **1,5 Stunden**. |
| **Läuft bereits 12 Minuten**      | Die Uhr läuft, und das Ende ist noch nicht eingetreten. Sie zählt hoch, solange die Seite offen ist.                              |
| **Noch nicht gestartet**          | Der Beginn ist noch nicht eingetreten oder ist eine noch kommende Zeit, etwa der geplante Beginn eines Wartungsereignisses.        |
| **Nicht erreicht**                | Der Vorfall ist behoben, und der Zeitpunkt, auf den die Messung wartete, kam nie – ein Vorfall, der ohne Bestätigung oder ohne Alarmierung behoben wurde. |
| **Nicht gemessen**                | Ein Zeitpunkt kann nie eintreten (**Not Applicable**), mit dem Grund, etwa einem übersprungenen Status.                           |
| **Endet vor dem Start**           | Die festgehaltenen Zeiten widersprechen sich (**Invalid**), mit dem Abstand zwischen ihnen.                                       |
| **Noch nicht berechnet**          | OneUptime hat sie für diesen Vorfall noch nicht berechnet, etwa direkt nach dem Anlegen der Messung.                              |

Eine Messung, deren Beginn oder Ende Sie ändern, zeigt an jedem Vorfall weiter ihren alten Wert, bis OneUptime sie neu berechnet hat, wie es auch ihr Diagramm tut. Direkt nach einem Statuswechsel aus der Kopfzeile des Vorfalls zeigt die Karte die neuen Werte, sobald OneUptime sie berechnet hat, meist sofort.

Warnungen und Wartungsereignisse haben dieselbe Karte auf ihren Seiten. Bei einem Wartungsereignis kommt **Nicht erreicht**, sobald das Ereignis beendet ist: sobald es im beendeten oder im abgeschlossenen Status ist oder in einem eigenen Status nach dem beendeten Status. Seine Zeitpunkte richten sich nach denselben Positionen: **Die Wartung beginnt**, **Die Wartung endet** und **Die Wartung wird abgeschlossen** sind die Wechsel in einen Status, in dem das Ereignis läuft, vorbei oder abgeschlossen ist, aus einem, in dem es das nicht war. Ein Ereignis, das direkt aus dem laufenden Status abgeschlossen wird, endet also dort, ein Ereignis, das aus dem beendeten Status direkt in einen eigenen Status nach dem abgeschlossenen Status wechselt, wird dort abgeschlossen, und ein Wechsel vom abgeschlossenen Status in einen solchen Status schließt nichts erneut ab. Siehe [Wartungsereignisse](/docs/status-pages/subscribers#wartungsereignisse). Die Karte entfällt, wenn keine aktivierte Messung **Auf Vorfallseiten anzeigen** eingeschaltet hat, und für jemanden, der Messungen nicht lesen darf.

### Beginn der Auswirkung, und warum es leer ist

**Beginn der Auswirkung** ist ein Feld am Vorfall und an der Warnung. Es ist standardmäßig leer, und OneUptime füllt es nie selbst. Festgehalten wird es von einem Vorfallformular, das fragt, wann die Auswirkung begann (siehe [Formulare](/docs/forms/index)), oder über die API. Bis es festgehalten ist, hat eine Messung, die bei **Die Auswirkung beginnt** beginnt oder endet, für diesen Vorfall keine Zahl.

Genau darum geht es. `Declared At` hält fest, wann OneUptime davon erfahren hat, und das ist bei einem von einem Monitor ausgelösten Vorfall der Zeitpunkt, zu dem die Kriterien verarbeitet wurden – nicht der Beginn der Auswirkung. Würde „Time to Detect“ seinen Beginn standardmäßig auf denselben Zeitstempel setzen, den sein Ende verwendet, würde jeder Vorfall null melden, und das Diagramm würde „wir erkennen sofort“ sagen. Ein leeres Feld und eine **Not Applicable**-Messung sagen das Wahre: Niemand hat festgehalten, wann es begann.

### Zeit bis zur Bestätigung nach der Alarmierung

Die **Zeit bis zur Bestätigung** zählt ab dem Melden des Vorfalls, sodass ein Vorfall, zu dem erst am Morgen jemand alarmiert wird, als stundenlanges Warten erscheint, das niemand in Bereitschaft gesehen hat. Die **Zeit bis zur Bestätigung nach der Alarmierung** zählt stattdessen ab **Jemand wird zum ersten Mal alarmiert**: dem ersten Mal, dass eine Bereitschaftsrichtlinie oder eine direkte Alarmierung jemanden über den Vorfall benachrichtigt hat. Sie endet, wenn der Vorfall bestätigt wird, nach derselben Regel wie die Zeit bis zur Bestätigung.

OneUptime hält diesen Zeitpunkt am Vorfall und an der Warnung als `First Paged At` fest, einmal, und verschiebt ihn nie. Es zählt nur eine Alarmierung, die tatsächlich hinausging: in der **Zeitachse der Ausführung** einer Bereitschaftsrichtlinie oder einer direkten Alarmierung eine Person, deren Alarmierung gesendet, bestätigt oder eskaliert wurde. Ein Schritt, der als **Übersprungen** markiert ist oder mit **Fehler** endete, zählt nicht, ebenso wenig eine Richtlinie, die gestartet ist, aber niemanden alarmiert hat, etwa eine, in deren Bereitschaftsplan niemand Bereitschaft hatte. Vorfälle, zu denen alarmiert wurde, bevor es `First Paged At` gab, erhalten ihren Zeitpunkt aus den Läufen ihrer Bereitschaftsrichtlinien.

Ein Vorfall, zu dem niemand alarmiert wurde, hat keinen Wert: **Noch nicht gestartet**, solange er offen ist, und **Nicht erreicht**, sobald er behoben ist. Das Diagramm lässt sich nach Schweregrad aufteilen, sodass Sie sehen, wie schnell auf jeden Schweregrad reagiert wird, sobald jemand alarmiert ist. Auch die Seite des Vorfalls zeigt es: Unter dem Status, der ihn bestätigt hat, ergänzt die Kopfzeile, wie lange nach der ersten Alarmierung das war, etwa **4 Minuten nach der Alarmierung**. Die Metrik der Zeit bis zur Bestätigung und die MTTA in Slack- und Microsoft-Teams-Zusammenfassungen zählen weiterhin ab dem Melden des Vorfalls.

### Einen falschen Zeitstempel korrigieren

Jede Messung wird von Grund auf neu berechnet, sobald sich die Daten darunter ändern – ein Eintrag der Statuszeitachse angelegt, bearbeitet oder gelöscht, `Impact Started At`, `Declared At` oder `Postmortem Posted At` am Vorfall korrigiert, oder seine erste Alarmierung gesendet. Nichts wird schrittweise geflickt; es gibt also keinen veralteten Wert zu reparieren.

Das Feld **Beginnt am** eines Eintrags der Statuszeitachse ist bearbeitbar. Wurde ein Vorfall um 09:12 bestätigt, der Eintrag sagt aber 09:29, korrigieren Sie den Eintrag, und jede daraus abgeleitete Messung bewegt sich mit. Der Eintrag davor endet dann zur neuen Zeit, die zwischen den Anfängen der Einträge davor und danach liegen muss.

### Diagramme, API und Terraform

Wählen Sie **Diagramm anzeigen** an einer Messung, um ihr Diagramm im Metrik-Explorer zu öffnen, über den letzten Monat, auf ihre Weise zusammengefasst. Jede aktivierte Messung schreibt eine Metrik namens `oneuptime.incident.measurement.<key>`, die Sie auch jedem Dashboard hinzufügen können. Warnungen verwenden `oneuptime.alert.measurement.<key>` und geplante Wartung `oneuptime.scheduled-maintenance.measurement.<key>`. Die standardmäßig ausgeblendete Spalte **Schlüssel** der Liste zeigt den Schlüssel jeder Messung.

Definitionen sind gewöhnliche API-Ressourcen, sodass der Terraform-Provider sie als `oneuptime_incident_measurement`, `oneuptime_alert_measurement` und `oneuptime_scheduled_maintenance_measurement` verwaltet. Berechnete Werte sind schreibgeschützt und erscheinen als Datenquellen. Weggelassen nehmen die Optionen unter **Weitere Felder** dieselben Standardwerte an wie im Dashboard: `unit` ist `seconds` (oder `minutes`, `hours`, `days`), `aggregation_type` ist `Avg` (oder `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), und `start_state_occurrence` und `end_state_occurrence` sind `First` (oder `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) ist `true`.

Der **Schlüssel** ist dauerhaft, weil er Teil des Metriknamens ist – ihn zu ändern würde die Reihe verwaisen lassen. Benennen Sie die Messung nach Belieben um; der Schlüssel bleibt.

Über die API und in Terraform kann der Schlüssel ebenfalls weggelassen werden: Er wird aus dem Namen gebildet, mit angehängtem `-2`, `-3` und so weiter, wenn eine andere Messung des Projekts ihn schon hat. Ein Schlüssel, den Sie senden, wird so behalten, wie Sie ihn geschrieben haben. Er muss aus Kleinbuchstaben, Ziffern und Bindestrichen bestehen, mit einem Buchstaben oder einer Ziffer beginnen, höchstens 50 Zeichen haben, und keine andere Messung des Projekts darf ihn haben.

### Von einer anderen Vorfallplattform umsteigen

Wenn Sie von einem Werkzeug mit deklarativen Messdefinitionen kommen, lassen sich diese direkt übertragen:

| Deren Messung           | Hier einrichten als                                                                                 |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Etwas anderes**: **Die Auswirkung beginnt** → **Der Vorfall wird gemeldet**                       |
| Time to Acknowledge     | Die vorgefertigte **Zeit bis zur Bestätigung**                                                      |
| Time to Mitigate        | **Etwas anderes**: **Der Vorfall wird gemeldet** → **Der Vorfall erreicht einen von Ihnen gewählten Status**, ein Status **Eingedämmt**, den Sie zwischen Bestätigt und Behoben einfügen |
| Time to Resolve         | Die vorgefertigte **Zeit bis zur Behebung**                                                         |

Time to Mitigate braucht einen Status, den es standardmäßig nicht gibt. Fügen Sie ihn unter **Vorfälle → Einstellungen → Status & Schweregrade → Vorfallsstatus** hinzu – ein neuer Status wird direkt über dem behobenen Status eingefügt, und Sie können ihn an jede Stelle zwischen den anderen ziehen.

> [!NOTE]
> **Eine Sache zur Historie.** Eine Messung, die Sie heute anlegen, wird im Hintergrund auch für vergangene Vorfälle berechnet: der Wert an jedem Vorfall und sein Punkt im Diagramm. Wer ändert, wo eine Messung beginnt oder endet, oder ihre Einheit, lässt sie für jeden Vorfall neu berechnen. Um die alten Zahlen zu behalten, legen Sie stattdessen eine neue Messung an.

## Vorfallsrollen

Vorfallsrollen sind die benannten Aufgaben, denen Sie während einer Reaktion Personen zuweisen. Definieren Sie sie unter **Vorfälle → Einstellungen → Felder & Workflow → Vorfallsrollen** (`/dashboard/{projectId}/incidents/settings/roles`). Die Tabelle listet Name und Beschreibung jeder Rolle.

Ein neues Projekt beginnt mit einer Rolle, **Vorfall-Kommandant**, der Person, die die Reaktion leitet. OneUptime besetzt sie für Sie: Melden Sie einen Vorfall aus dem Dashboard, ohne jemanden für die Rolle zu wählen, werden Sie sein Vorfall-Kommandant, und ein Vorfall, der noch keinen hat, bekommt die erste Person, die seinen Status ändert, sofern sie nicht schon eine andere Rolle darin hat. Vorfall-Kommandant lässt sich umbenennen, aber nicht löschen, und wird immer von einer Person besetzt. Sein **Löschen** ist gesperrt und sagt warum.

Fügen Sie mit **Vorfallsrolle erstellen** die anderen Rollen hinzu, die Ihr Team verwendet, etwa Responder, Kommunikationsverantwortlicher oder Protokollführer. Das Formular ist eine Seite: ein Name und eine Beschreibung, dann **Weitere Felder**, eingeklappt, mit **Mehrere Benutzer zulassen**, dem Symbol der Rolle und ihrer Farbe. Die Farbe einer neuen Rolle ist bereits gewählt, eine, die die Rollen der Liste noch nicht verwenden, und das Symbol ist optional; Sie öffnen **Weitere Felder** also nur, um sie zu ändern. Eine Rolle wird pro Vorfall von einer Person besetzt, sofern Sie nicht **Mehrere Benutzer zulassen** einschalten. Solange jemand sie innehat, wird eine zweite Person abgelehnt, auch über die API und in einem Workflow, mit dem Namen der Person, die sie innehat: Übergeben Sie die Rolle stattdessen mit **Neu zuweisen**. Projekte, die mit früheren Versionen von OneUptime angelegt wurden, begannen außerdem mit Responder, Communications Lead und Observer. Sie behalten diese, bis Sie sie löschen. In OneUptime Cloud braucht das Hinzufügen oder Ändern einer Rolle den Plan **Growth** oder höher.

Rollen sind nur Definitionen. Personen weisen Sie ihnen pro Vorfall zu – der Meldeassistent fragt im Schritt **Bereitschaft & Rollen** mit einem Feld **Vorfallrollen zuweisen**, und jeder Vorfall hat eine Seite **Rollen** in seinem Seitenmenü. Die Kriterien eines Monitors und eine Gruppierungsregel für Vorfälle können vorab Personen dafür wählen. Jedes dieser Formulare fragt mit denselben Karten, eine pro Rolle: Eine als **Primär** markierte Rolle ist Vorfall-Kommandant oder eine andere primäre Rolle, und eine Rolle für eine Person blendet ihre Auswahl aus, sobald sie eine hat. Auf der Karte **Rollen** eines Vorfalls bietet eine Rolle für mehrere Personen **Weitere hinzufügen** an. **Neu zuweisen** übergibt eine Rolle in einem Schritt von der Person, die sie innehat, an jemand anderen und braucht die Berechtigung, die Rollen des Vorfalls zu ändern (**Edit Incident Member** in einer benutzerdefinierten Rolle); **Entfernen** nimmt jemandem eine Rolle ab und braucht **Delete Incident Member**. Auf einem Vorfall, den Ihre Berechtigung nicht erreicht, weil sie auf einige Beschriftungen oder auf Ihre eigenen Vorfälle beschränkt ist, sind sie gesperrt und sagen, warum.

### Eine Rolle archivieren

Archivieren Sie eine Rolle, die Ihr Team nicht mehr verwendet, über das Menü **⋯** ihrer Zeile, statt sie zu löschen. Wer sie bei einem Vorfall innehat, behält sie, aber niemand kann sie erneut erhalten: Die Rollenauswahlen lassen sie weg oder zeigen sie nur mit den Personen, die sie innehaben, und die API lehnt sie ab. Die primäre Rolle und jede Rolle, die sich nicht löschen lässt, lassen sich nicht archivieren. Archivierte Rollen werden getrennt aufgeführt, im eingeklappten Abschnitt **Archivierte Vorfallsrollen**, wo **Aus dem Archiv holen** eine wiederherstellt.

## Nummernpräfixe

Jeder Vorfall bekommt eine Nummer aus einem Zähler pro Projekt. Ohne Präfix erscheint sie als `#42`, mit einem als `INC-42`. Wenn Ihr Team „INC-42“ laut ausspricht, lassen Sie es auch das Produkt sagen. Neue Projekte beginnen mit `INC-` für Vorfälle und `IE-` für Vorfall-Episoden.

Gehen Sie zu **Vorfälle → Einstellungen → Nummerierung** (`/dashboard/{projectId}/incidents/settings/numbering`). Die Karte **Nummernpräfix** hat eine Zeile für **Vorfälle** und eine für **Vorfallsepisoden**. Jede zeigt ihr Präfix und ein Beispiel für die Nummer, die es bildet: `INC-`, dann **Beispiel:** `INC-42`. Ein Projekt ohne Präfix zeigt **Kein Präfix** und `#42`.

:::steps
1. Klicken Sie auf **Aktualisieren**. Der Dialog **Nummernpräfix bearbeiten** öffnet sich, mit zwei Feldern: **Vorfallnummern-Präfix** (Platzhalter `INC-`) und **Nummernpräfix der Vorfall-Episode** (Platzhalter `IE-`).
2. Tippen Sie das Präfix. Unter jedem Feld zeigt **Vorschau:** die Nummer beim Tippen, sodass Sie `OPS-42` sehen, bevor Sie `OPS-` speichern. Lassen Sie ein Feld leer, um zu `#` zurückzukehren.
3. Klicken Sie auf **Änderungen speichern**. Ab jetzt angelegte Vorfälle und Episoden bekommen das neue Präfix.
:::

Ein Präfix:

- hat bis zu 20 Zeichen;
- verwendet Buchstaben (jedes Alphabets), Ziffern und `-` `_` `.` `/` `:` `#` – keine Leerzeichen und nichts, was Markdown, Slack oder HTML als Formatierung lesen würde;
- endet nicht mit einer Ziffer, die mit der Nummer verschmelzen würde: `SEV1` würde Vorfall 42 zu `SEV142` machen.

Der Dialog sagt vor dem Speichern, was falsch ist, und die API lehnt dieselben Präfixe ab. Leerzeichen um ein Präfix werden abgeschnitten.

**Was ein neues Präfix ändert.** Nur Vorfälle und Episoden, die nach dem Speichern angelegt werden, bekommen das neue Präfix. Jeder bestehende behält die Nummer, die er bekommen hat: Der Wert mit Präfix wird am Vorfall als `incidentNumberWithPrefix` gespeichert, und genau den verwenden die Vorfallliste, die Kopfzeile des Vorfalls, Benachrichtigungen und die Namen der Slack- und Microsoft-Teams-Kanäle des Vorfalls. Der Zähler läuft weiter: War der letzte Vorfall `INC-41` und wechseln Sie zu `OPS-`, ist der nächste `OPS-42`.

Projektinhaber, Projektadministratoren und jeder mit **Edit Project** können die Präfixe ändern. Alle anderen sehen sie, mit gesperrter Schaltfläche **Aktualisieren**.

Warnungen und Wartungsereignisse haben dieselbe Seite: **Warnungen → Einstellungen → Nummerierung** für Warnungs- und Warnungsepisodennummern (`ALT-` und `AE-` für neue Projekte) und **Geplante Wartung → Einstellungen → Nummerierung** für Ereignisnummern (`SM-`). In allen dreien funktionieren die alten Adressen der Seite weiter und öffnen **Nummerierung**: **Weitere Einstellungen** (`…/settings/more`) und **Nummernpräfix** (`…/settings/number-prefix`).

## Nächste Nummern

Jeder neue Vorfall bekommt die Nummer nach der höchsten bisher vergebenen, und jede neue Episode ebenso: `INC-1`, `INC-2`, `INC-3` ab dem ersten eines Projekts. Sie wechseln von einem anderen Tool? Lassen Sie die Nummern von OneUptime nach der letzten Nummer dieses Tools beginnen, damit eine Nummer nie zwei verschiedene Vorfälle bezeichnet: Ein Team, dessen letzter Vorfall im alten Tool `INC-2345` war, setzt die nächste Nummer auf `2346` oder auf `10000`, um seine Vorfälle in OneUptime auf einen Blick zu unterscheiden.

Die Karte **Nächste Nummer** unter **Nummernpräfix** auf derselben Seite hat eine Zeile für **Vorfälle** und eine für **Vorfallsepisoden**. Jede zeigt die Nummer, die als Nächstes vergeben wird, mit ihrem Präfix, dann **Bisher höchste Nummer:** und die höchste vergebene Nummer oder **Noch keine vergeben**.

:::steps
1. Klicken Sie auf der Karte **Nächste Nummer** auf **Aktualisieren**. Der Dialog **Nächste Nummer bearbeiten** öffnet sich mit **Nächste Vorfallnummer** und **Nächste Nummer der Vorfallsepisode**, jeweils mit der Nummer gefüllt, die als Nächstes kommt, und mit dem Hinweis, über welcher Nummer sie liegen muss.
2. Tippen Sie die Nummer ein, die als Nächstes vergeben werden soll. Unter jedem Feld zeigt **Vorschau:** sie mit ihrem Präfix, sodass Sie `INC-10000` sehen, bevor Sie `10000` speichern.
3. Klicken Sie auf **Änderungen speichern**. Der nächste Vorfall bekommt diese Nummer, und die folgenden zählen von dort weiter: `INC-10000`, `INC-10001`.
:::

Eine nächste Nummer:

- ist eine ganze Zahl von 1 bis 1.000.000.000;
- muss höher sein als die höchste bisher vergebene Nummer — gelöschte Vorfälle zählen mit —, damit eine Nummer nie zweimal vergeben wird;
- kann wieder gesenkt werden, solange kein Vorfall sie benutzt hat: Ein Tippfehler wie `100000` statt `10000` wird behoben, indem Sie `10000` speichern.

Der Dialog sagt vor dem Speichern, was falsch ist, und gespeichert werden nur die Nummern, die Sie geändert haben. Der Server prüft dieselben Regeln, und hat ein Vorfall die Nummer genommen, während der Dialog offen war, sagt er es, und der Dialog zeigt die neue höchste Nummer.

**Was eine neue nächste Nummer ändert.** Bestehende Vorfälle und Episoden behalten ihre Nummern. Der Server vergibt jede Nummer in einem Schritt, während der Datensatz angelegt wird, sodass Vorfälle, die im selben Moment gemeldet werden — von einem Monitor, einem Workflow und einer Person —, jeweils eine eigene Nummer bekommen, auch während jemand die nächste Nummer ändert. Über die API und in Terraform ist die nächste Nummer der Punkt, an dem die Nummern beginnen: `incidentNumbersStartAt` und `incidentEpisodeNumbersStartAt` des Projekts (`incident_numbers_start_at` und `incident_episode_numbers_start_at` in Terraform). Ein Wert bei oder unter der höchsten vergebenen Nummer wird abgelehnt, und der bereits gesetzte Wert wird, erneut gesendet, angenommen, sodass ein Terraform-Apply weiter gelingt, nachdem Vorfälle ihn überholt haben.

Projektinhaber, Projektadministratoren und jeder mit **Edit Project** können die nächsten Nummern ändern, so wie die Präfixe. Alle anderen sehen sie, mit gesperrter Schaltfläche **Aktualisieren**.

Warnungen und Wartungsereignisse haben dieselbe Karte auf ihren Seiten **Nummerierung**: **Nächste Warnungsnummer** und **Nächste Nummer der Warnungsepisode** sowie **Nächste Nummer der geplanten Wartung**. [Import aus anderem Tool](/docs/moving-to-oneuptime/incident-io) übernimmt Ihre Einrichtung, nicht Ihre vergangenen Vorfälle, und lässt die Nummern daher, wie sie sind: Legen Sie die nächsten Nummern fest, bevor in OneUptime der erste Vorfall gemeldet wird.

## Schalter für verknüpfte Warnungen

Warnungen mit einem Vorfall zu verknüpfen ändert für sich allein nie ihren Status. Drei Projektschalter auf der Karte **Verknüpfte Warnungen** unter **Vorfälle → Einstellungen → Felder & Workflow → Verknüpfte Warnungen** (`/dashboard/{projectId}/incidents/settings/linked-alerts`) halten den Vorfall und seine verknüpften Warnungen im Gleichschritt: Die ersten beiden lassen den Vorfall seine verknüpften Warnungen mitnehmen, und der dritte lässt die Warnungen den Vorfall beheben:

- **Verknüpfte Warnungen bestätigen, wenn der Vorfall bestätigt wird** – das Bestätigen des Vorfalls bestätigt jede noch nicht bestätigte verknüpfte Warnung, was die Bereitschaftseskalationen dieser Warnungen stoppt.
- **Verknüpfte Warnungen beheben, wenn der Vorfall behoben wird** – das Beheben des Vorfalls behebt jede noch nicht behobene verknüpfte Warnung, außer einer Warnung, die noch mit einem anderen, nicht behobenen Vorfall verknüpft ist.
- **Vorfall beheben, wenn alle verknüpften Warnungen behoben sind** – das Beheben der letzten noch nicht behobenen Warnung, die mit einem offenen Vorfall verknüpft ist, behebt auch den Vorfall. Eine Warnung, die mit mehreren Vorfällen verknüpft ist, behebt jeden von ihnen, dessen übrige verknüpfte Warnungen schon behoben sind.

Die ersten beiden sind in neuen Projekten an; ein Projekt, das angelegt wurde, bevor sie standardmäßig an waren, behält die Einstellung, die es hatte. Der dritte ist aus, bis Sie ihn einschalten, denn das Beheben eines Vorfalls kann seine Statusseiten aktualisieren und deren Abonnenten benachrichtigen. Jeder ist ein Schalter, der beim Umlegen sofort speichert. Nur Projektinhaber und Projektadministratoren können sie ändern; für alle anderen sind die Schalter gesperrt und nennen die nötige Berechtigung. Status werden nach ihrer Reihenfolge verglichen, eigene Status zählen also mit; Warnungen bewegen sich nie rückwärts, das Wiedereröffnen eines Vorfalls öffnet seine Warnungen nicht wieder, und eine Warnung, die mit einem schon bestätigten oder behobenen Vorfall verknüpft wird, wird beim Verknüpfen angeglichen. Einen der ersten beiden einzuschalten übergibt die Status der verknüpften Warnungen an den Vorfall: Wer den Status eines Vorfalls ändern oder eine Warnung mit einem schon bestätigten oder behobenen Vorfall verknüpfen kann, bewegt auch die Warnungen, ohne die Berechtigung zum Bearbeiten von Warnungen zu brauchen. Den dritten einzuschalten übergibt das Beheben des Vorfalls an seine Warnungen: Wer die letzte von ihnen behebt, behebt den Vorfall, ohne die Berechtigung zu brauchen, ihn zu ändern. [Verknüpfte Warnungen](/docs/incidents/linked-alerts) enthält die vollständigen Regeln, auch, warum das Beheben einer Warnung, deren Monitor noch fehlschlägt, den Monitor eine neue auslösen lässt.

## Episodenzugehörigkeit

Ein Vorfall kann gleichzeitig in mehreren Episoden sein. **Vorfälle → Einstellungen → Felder & Workflow → Episodenzugehörigkeit** (`/dashboard/{projectId}/incidents/settings/episode-membership`) hat einen Schalter, **Ein Vorfall kann nur in einer Episode sein**: Solange er an ist, wird ein Vorfall, der in einer Episode ist, keiner anderen hinzugefügt, weder im Dashboard noch über die API, einen Workflow oder eine Gruppierungsregel, bis er aus dieser Episode entfernt ist. Er ist aus, bis Sie ihn einschalten, und speichert beim Umlegen sofort. Nur Projektinhaber und Projektadministratoren können ihn ändern; für alle anderen ist der Schalter gesperrt und nennt die nötige Berechtigung. Das Einschalten nimmt keinen Vorfall aus einer Episode heraus. [Eine Episode pro Vorfall](/docs/incidents/episodes#eine-episode-pro-vorfall) beschreibt, was jeder Weg zum Hinzufügen tut, solange er an ist.

## Bereitschaftsrichtlinie

Die Auswahl einer Bereitschaftsrichtlinie beim Melden eines Vorfalls ist standardmäßig optional. **Vorfälle → Einstellungen → Felder & Workflow → Bereitschaftsrichtlinie** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) enthält einen Schalter, **Bereitschaftsrichtlinie beim Melden eines Vorfalls verlangen**: Ist er aktiviert, muss jeder, der einen offenen Vorfall von Hand meldet — im Dashboard, in Slack oder in Microsoft Teams — mindestens eine Bereitschaftsrichtlinie auswählen oder eine Vorfallsvorlage verwenden, die bereits eine festlegt. Er ist standardmäßig deaktiviert und speichert sofort beim Umschalten. Nur Projektinhaber und Projektadministratoren können ihn ändern; für alle anderen ist er gesperrt und nennt die erforderliche Berechtigung. Zum Aktivieren muss mindestens eine aktive Bereitschaftsrichtlinie im Projekt vorhanden sein, und solange der Schalter aktiv ist, kann die letzte aktive Richtlinie weder gelöscht noch archiviert werden. Beim Erfassen eines Vorfalls, der bereits bestätigt oder behoben beginnt, bleibt die Bereitschaftsrichtlinie optional, und Vorfälle aus Monitoren, Regeln, Workflows, Formularen oder der API sind nicht betroffen. Solange der Schalter aktiviert ist, hat **Manuell gemeldete Vorfälle als bestätigt starten** keine Wirkung, da jeder von Hand gemeldete offene Vorfall eine Bereitschaftsrichtlinie alarmiert. Über die API ist der Schalter das Projektfeld `requireOnCallPolicyWhenDeclaringIncident`.

## Datenaufbewahrung

Behobene Vorfälle bleiben, bis jemand sie löscht, jeder mit seiner Zustands-Zeitachse, seinen Notizen, seinem Feed und seinen Benachrichtigungsprotokollen, sodass die Datenbank eines aktiven Projekts immer weiter wächst. **Vorfälle → Einstellungen → Datenaufbewahrung** (`/dashboard/{projectId}/incidents/settings/data-retention`) löscht sie, sobald sie lange genug behoben sind. Die Karte **Behobene Vorfälle** dort fragt nach **Löschen nach**: **Nie**, womit jedes Projekt beginnt, oder einer Dauer von 30 Tagen bis 3 Jahren. Die Auswahl wird sofort gespeichert, und eine Dauer, die mehr löscht als zuvor, fragt erst nach, mit **Alte Vorfälle löschen**. Die Rückfrage nennt, wie viele Vorfälle dabei jetzt gelöscht werden, etwa **Dadurch werden jetzt 4.512 Vorfälle gelöscht.** oder **Noch ist nichts alt genug, um gelöscht zu werden.**; über 10.000 hinaus sagt sie, dass die Änderung mehr als so viele löscht.

Stündlich wird jeder Vorfall, der länger als diese Dauer behoben ist, mit allem gelöscht, was zu ihm gehört: Zustands-Zeitachse, Notizen, Feed, Eigentümer, Benachrichtigungsprotokolle und Bereitschaftsläufe sowie die Dateien, die an seine Notizen und sein Postmortem angehängt sind. Eine Datei bleibt, solange etwas anderes sie noch verwendet, etwa eine Notiz eines anderen Vorfalls. Wenn Sie einen Vorfall selbst löschen, gehen diese Dateien auf dieselbe Weise mit. Die Dauer zählt ab der letzten Zustandsänderung des Vorfalls, sodass einer, der ein Jahr lang offen war und letzte Woche behoben wurde, die ganze Dauer bleibt. Eine Episode wird gelöscht, sobald sie ebenso lange behoben ist und keiner ihrer Vorfälle mehr übrig ist. Statusseiten zeigen gelöschte Vorfälle nicht mehr an, nichts Gelöschtes lässt sich wiederherstellen, und Vorfallnummern werden nie erneut vergeben. Ein Projekt mit Jahren behobener Vorfälle holt in einigen stündlichen Läufen auf.

Egal, wie lange seine Behebung zurückliegt, ein Vorfall bleibt:

- solange er nicht behoben ist;
- solange **Vorfälle mit abgeschlossenem Postmortem behalten** an ist und sein Postmortem einen der **Postmortem-Status, bei denen ein Vorfall erhalten bleibt** hat: **Abgeschlossen**, sofern Sie keine anderen wählen. Fügen Sie eigene Status hinzu, die bedeuten, dass ein Postmortem geschrieben ist, etwa einen Status **Veröffentlicht**; **Nicht erforderlich** behält nichts, solange Sie ihn nicht hinzufügen. Dieser Schalter liegt auf derselben Karte, ist standardmäßig an und fragt nach, bevor er ausgeschaltet wird, ebenso wie beim Herausnehmen eines Status. Solange er an ist, bleibt auch eine Episode mit geschriebenem Postmortem;
- solange er in einer Episode ist, die noch offen ist oder vor kürzerer Zeit als der gewählten Dauer behoben wurde.

Nur Projektinhaber und Projektadministratoren können diese Einstellungen ändern. Über die API sind es `incidentRetentionInDays` des Projekts, `0` für **Nie**, `keepIncidentsWithCompletedPostmortem` und `keepIncidentsInPostmortemStatusIds`, die IDs der Postmortem-Status, bei denen ein Vorfall erhalten bleibt, leer für den Status **Abgeschlossen**. Warnungen haben eine eigene Einstellung: siehe [Warnungsregeln & Einstellungen](/docs/alerts/settings#datenaufbewahrung).

### Ein Limit für den ganzen Server

Auf einem selbst gehosteten Server kann ein Master-Admin unter **Admin-Dashboard → Einstellungen → Server → Datenaufbewahrung** jedes Projekt an ein Limit binden. Die Karten **Behobene Vorfälle** und **Behobene Warnungen** fragen dort jeweils nach **Höchstens behalten**, der längsten Dauer, die ein Projekt sie behält, auch wenn es auf **Nie** steht, und nach **Neue Projekte löschen nach**, womit ein neues Projekt startet. Sie stehen anfangs auf **Kein Limit** und **Nie**, sodass sich nichts ändert, bis ein Master-Admin eine Dauer wählt, und wer ein Limit setzt, erfährt zuerst, wie viele Projekte es betrifft. Unter einem Limit zeigt **Löschen nach** in einem Projekt die Dauer, für die es Vorfälle tatsächlich behält, mit **Nie** und den längeren Dauern gesperrt und einer Zeile wie **Ihr Server bewahrt behobene Vorfälle höchstens 1 Jahr auf.** Die eigene Einstellung des Projekts bleibt erhalten, sodass sie zurückkehrt, wenn das Limit aufgehoben wird. Solange ein Projekt Vorfälle mit abgeschlossenem Postmortem behält, bleiben diese auch unter dem Limit.

> [!NOTE]
> Bei einer selbst gehosteten Installation verwendet PostgreSQL den Platz gelöschter Zeilen wieder, gibt ihn aber nicht an die Festplatte zurück. Um die Datenbank nach einer großen ersten Bereinigung zu verkleinern, führen Sie in einem Wartungsfenster `VACUUM FULL` für die größten Tabellen aus, das jede Tabelle sperrt, während es sie neu schreibt, oder verwenden Sie `pg_repack`, das das nicht tut.

## Regeln, die beim Anlegen eines Vorfalls laufen

**Vorfälle → Regeln** enthält acht Regelwerke, und **Vorfälle → KI → Einstellungen** ein weiteres, unter **Weitere Einstellungen**: **KI-Regeln**. Alle erledigen dieselbe Aufgabe – einen Vorfall im Moment seines Anlegens ansehen und handeln, wenn er passt –, aber sie unterscheiden sich darin, was sie tun und wie mehrere passende Regeln aufgelöst werden. Eine zweite Tabelle dort unter **Weitere Einstellungen**, **Postmortem-Regeln**, sieht sich einen Vorfall stattdessen an, wenn er gelöst wird: für welche gelösten Vorfälle OneUptime AI ein Postmortem entwirft und welchen Vorlagen der Entwurf folgen darf. Siehe [Postmortem-Analysen](/docs/incidents/postmortems#festlegen-welche-vorfälle-einen-entwurf-erhalten-und-mit-welcher-vorlage).

```mermaid title="Die Regeln, die ein neuer Vorfall durchläuft, in Reihenfolge"
flowchart TB
    created["Vorfall angelegt"] --> privacy["Datenschutzregeln: privat oder nicht"]
    privacy --> owner["Eigentümerregeln: Eigentümer hinzufügen"]
    owner --> label["Beschriftungsregeln: Beschriftungen hinzufügen"]
    label --> oncall["Bereitschaftsregeln: Richtlinien hinzufügen"]
    oncall --> runbook["Runbook-Regeln: Runbooks starten"]
    runbook --> execute["Bereitschaftsrichtlinien werden ausgeführt"]
```

Gruppierungs-, SLA-, Erinnerungs- und KI-Regeln wirken ebenfalls auf den neuen Vorfall, jede für sich: siehe die einzelnen Regeln unten.

- **Gruppierungsregeln** – fassen zusammengehörige Vorfälle zu Episoden zusammen. Regeln werden von oben nach unten ausgewertet; ziehen Sie eine Regel, um ihre Position zu ändern. Ausführlich weiter unten.
- **Bereitschaftsregeln** – führen Bereitschaftsrichtlinien für passende Vorfälle aus. Ausführlich weiter unten.
- **Eigentümerregeln** – weisen Eigentümer automatisch zu.
- **Runbook-Regeln** – starten ein [Runbook](/docs/runbooks/index), wenn ein Vorfall passt.
- **KI-Regeln**, unter **KI** → **Einstellungen** – welche neuen Vorfälle OneUptime AI untersucht und, solange **Neue Vorfälle automatisch beheben** an ist, welche es behebt, und wie: mit oder ohne Rückfrage vor dem Beheben, und welche Runbooks OneUptime AI ausführen darf. Ohne Regel wird jeder neue Vorfall untersucht und, solange das Beheben an ist, behoben. Eine Regel kann OneUptime AI auch warten lassen und nur die Vorfälle untersuchen lassen, die nach so vielen Minuten noch offen sind. Ist für den Vorfall eine KI-Untersuchung eingereiht, beginnt das Beheben, sobald sie fertig ist, mit ihrer Analyse in der Hand. Siehe [AI SRE](/docs/ai/ai-sre).
- **Datenschutzregeln** – entscheiden, ob ein passender Vorfall privat ist.
- **Beschriftungsregeln** – vergeben Beschriftungen automatisch.
- **SLA-Regeln** – verfolgen Reaktions- und Behebungszeiten. Regeln werden von oben nach unten ausgewertet; ziehen Sie eine Regel, um ihre Position zu ändern.
- **Erinnerungsregeln** – erinnern die Eigentümer eines Vorfalls regelmäßig, solange er offen ist. Regeln werden von oben nach unten ausgewertet, und die erste passende Regel gewinnt; ziehen Sie eine Regel, um ihre Position zu ändern. Die Regel eines Vorfalls wird erneut abgeglichen, und die Wartezeit bis zu seiner nächsten Erinnerung beginnt von vorn, wenn sich sein Schweregrad oder seine Beschriftungen ändern oder sein Schalter **Erinnerungen senden** umgelegt wird. Das Speichern des Schweregrads und der Beschriftungen, die er schon hat – jedes Speichern der Karte **Vorfalldetails** sendet sie –, lässt seine nächste Erinnerung, wo sie war. Warnungen funktionieren genauso.

> [!IMPORTANT]
> **Die Reihenfolgesemantik ist nicht einheitlich.** Gruppierungsregeln, SLA-Regeln und Erinnerungsregeln werden in Reihenfolge ausgewertet, und ihre Listen werden durch Ziehen geordnet: Eine neue Regel wird ans Ende angefügt. Bereitschaftsregeln nicht – jede passende Regel feuert. Gehen Sie nicht davon aus, dass ein Modell für alle neun gilt.

Die Seiten **Bereitschaftsregeln**, **Eigentümerregeln**, **Beschriftungsregeln** und **Datenschutzregeln** haben Tabs – einen Tab **Vorfallsregeln** und einen Tab **Episodenregeln**, jeder mit eigener Tabelle. Konfigurieren Sie den Tab **Vorfallsregeln**, sofern Sie nicht ausdrücklich Episoden meinen. **Gruppierungsregeln**, **Runbook-Regeln**, **KI-Regeln**, **SLA-Regeln** und **Erinnerungsregeln** sind einzelne Tabellen.

Eigentümer-, Beschriftungs- und Datenschutzregeln wirken nur auf Vorfälle und Episoden, die nach der Regel angelegt werden. Um eine davon auf bereits vorhandene Vorfälle anzuwenden, nutzen Sie **Jetzt ausführen** in der Zeile der Regel, auf ihrer eigenen Seite oder über die Massenaktionen der Tabelle – siehe [Regeln für bestehende Ressourcen ausführen](/docs/configuration/run-rules-now). Bereitschafts-, Runbook-, KI-, Gruppierungs-, SLA- und Erinnerungsregeln lassen sich nicht auf bestehende Vorfälle anwenden.

**Eine neue Regel beginnt eingeschaltet.** Das Anlegen einer Regel fragt nicht, ob sie aktiviert sein soll: Sie beginnt aktiviert, genau wie eine über die API oder Terraform angelegte, und jeder andere Schalter im Formular beginnt so, wie die API ihn speichern würde – **Eigentümer benachrichtigen** an einer Eigentümerregel ist etwa an. Um eine Regel anzuhalten, ohne sie zu löschen, schalten Sie **Aktiviert** in ihrem Bearbeitungsformular aus; die Liste zeigt für jede Regel ein grünes Etikett **Aktiviert** oder ein graues **Deaktiviert**. Gruppierungsregeln sind die Ausnahme: Ihr Erstellungsformular zeigt den Schalter **Aktiviert**, bereits eingeschaltet.

**Eine Regel nennt nur die Datensätze Ihres Projekts.** Die Monitore, Beschriftungen, Schweregrade, Bereitschaftsrichtlinien, Rollen und Teams, die eine Regel wählt, sind die Ihres Projekts, und die Personen sind seine Mitglieder – die Auswahlen des Formulars bieten nichts anderes an. Über die API, Terraform oder einen Workflow gespeicherte Regeln werden genauso gehalten: Eine Regel, die einen Datensatz aus einem anderen Projekt, einen nicht existierenden Datensatz oder jemanden nennt, der kein Mitglied des Projekts ist, wird abgelehnt, und der Fehler nennt das Feld und die ID. Das Bearbeiten einer Regel prüft nur, was die Bearbeitung hinzufügt, sodass sich eine Regel, die jemanden nennt, der das Projekt inzwischen verlassen hat, weiterhin speichern lässt. Wenn eine Regel läuft, fügt sie nur die eigenen Teams Ihres Projekts als Eigentümer hinzu und alarmiert nur über die eigenen Bereitschaftsrichtlinien Ihres Projekts.

### Wenn die Datensätze gelöscht werden, auf die eine Regel beschränkt ist

Eine Regel, die auf bestimmte Datensätze beschränkt ist, gilt nie plötzlich für alle Datensätze, weil diese gelöscht werden. Wird der letzte Datensatz in einer ihrer Listen gelöscht, etwa ihr einziger Monitor, Schweregrad oder ihre einzige Beschriftung, oder das einzige Runbook, Code-Repository oder der einzige MCP-Server, den eine KI-Regel verwenden darf, deaktiviert OneUptime die Regel im selben Löschvorgang, ganz gleich, wer oder was löscht. Eine Regel, die einen anderen Datensatz in der Liste behält, behält ihre Einschränkung, eine absichtlich mit leerer Liste gespeicherte Regel bleibt, wie sie ist, und eine Bedingung, die einen gelöschten Datensatz nennt, trifft auf ihn einfach nicht mehr zu.

Die Zeile der Regel zeigt dann neben ihrem Status **Auf gelöschte Datensätze beschränkt**: welche Liste welche Datensätze verloren hat und wann. Ihr Bearbeitungsformular sagt dasselbe über dem, wofür sie gilt, und das Audit-Log verzeichnet die Änderung als Änderung dessen, der die Datensätze gelöscht hat. Um die Regel wieder zu nutzen, bearbeiten Sie sie, um festzulegen, wofür sie gilt, und aktivieren Sie sie dann. Sie unverändert zu aktivieren, aus der Liste oder über die API, wird abgelehnt, solange die Liste leer ist; senden Sie über die API die Liste im selben Update mit, leer, wenn die Regel für alle Datensätze gelten soll.

Eine Regel, die eine Löschung geleert hat, bevor OneUptime solche Regeln deaktivierte, bleibt, wie sie ist: Nichts unterscheidet sie von einer absichtlich leer gespeicherten Regel. Die Ausnahme ist eine Regel, deren Liste noch Datensätze enthält, die alle gelöscht sind; das Upgrade deaktiviert sie und kennzeichnet sie auf dieselbe Weise. Wenn Sie Monitore, Beschriftungen oder Schweregrade gelöscht haben, auf die Regeln beschränkt waren, prüfen Sie die Regeln, die für alle Datensätze gelten.

## Beschriftungs- und Eigentümerregeln für Vorfälle

**Vorfälle → Regeln → Beschriftungsregeln** hängt passenden neuen Vorfällen Beschriftungen an, und **Eigentümerregeln** fügt ihnen Eigentümer-Benutzer und -Teams hinzu. **Warnungen → Regeln** und **Geplante Wartung → Regeln** haben dieselben zwei Seiten und funktionieren genauso. Das Anlegen einer Regel hat zwei Schritte: **Übereinstimmung**, die Bedingungen, die ein Vorfall erfüllen muss, dann **Beschriftungen** (oder **Eigentümer**), was die Regel hinzufügt. Ihr **Name** wird aus Ihrer Auswahl gefüllt, bis Sie einen eigenen Namen tippen, und die optionale **Beschreibung** (und **Eigentümer benachrichtigen** einer Eigentümerregel) wartet unter **Weitere Felder**. Beschriftungs-, Eigentümer- und Datenschutzregeln können auch nach **Monitortyp** auswählen: Ein Vorfall passt, wenn einer seiner Monitore von diesem Typ ist.

**Eine Regel kann erben.** Unter **Hinzuzufügende Beschriftungen** (oder **Eigentümer**) enthält der eingeklappte Abschnitt **Beschriftungen erben** (oder **Eigentümer erben**) sechs Schalter, die auch die Beschriftungen (oder Eigentümer) der Monitore, Hosts, Kubernetes-Cluster, Docker-Hosts, Podman-Hosts und Dienste des Vorfalls weitergeben. Eine Regel, die erbt, kann **Hinzuzufügende Beschriftungen** leer lassen und wird dann nach dem benannt, wovon sie erbt (_Beschriftungen erben von: Monitore, Hosts_); eine neue Regel, die weder etwas nennt noch etwas erbt, lässt sich nicht speichern – weder aus dem Formular noch über die API oder Terraform. Episodenregeln, auf dem Tab **Episodenregeln**, haben keine Erbschalter. Bei einer Eigentümerregel für Vorfälle oder Warnungen endet **Eigentümer erben** mit **Team des Erstellers**: Von den dort aufgeführten Teams wird jedes, in dem die Person ist, die den Vorfall meldet oder die Warnung erstellt, ebenfalls Eigentümer.

Auch eine Eigentümerregel für Vorfälle kann Teams gehören: **Zuständige Teams** unter **Weitere Felder** legt fest, wer die Regel bearbeiten oder löschen darf – nur die Mitglieder dieser Teams und Projektadministratoren –, nicht, wen die Regel zu Eigentümern macht. Siehe [Regeln, die Teams gehören](/docs/permissions/index#regeln-die-teams-gehören).

**Ältere Regeln, die nichts hinzufügen** – gespeichert, bevor OneUptime fragte, was sie hinzufügen –, lassen sich weiterhin umbenennen, ausschalten oder löschen, und die Liste markiert jede mit **Fügt nichts hinzu**. [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules) erklärt das Formular Schritt für Schritt.

## Gruppierungsregeln für Vorfälle

**Vorfälle → Regeln → Gruppierungsregeln** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) fasst zusammengehörige Vorfälle zu einer Episode zusammen. Fällt eine Datenbank aus und öffnen 20 Monitore binnen fünf Minuten Vorfälle, kann eine Regel alle 20 in eine Episode legen, die Ihr Team gemeinsam bestätigt und behebt. **Warnungen → Regeln → Gruppierungsregeln** tut dasselbe für Warnungen.

**Mit einer Vorlage beginnen.** Ein Projekt ohne Gruppierungsregeln sieht anstelle der leeren Liste sieben vorgefertigte Regeln; sobald es Regeln gibt, öffnet **Aus Vorlage erstellen** auf der Karte dieselben sieben. **Regel hinzufügen** speichert eine mit einem Klick – aktiviert, am Ende der Liste und für jeden neuen Vorfall geltend. Bearbeiten Sie sie danach wie jede andere Regel.

| Vorlage                                         | Gruppiert                                                    | Zeitfenster |
| ----------------------------------------------- | ------------------------------------------------------------ | ----------- |
| **Vorfälle desselben Monitors gruppieren**      | Eine Episode pro Monitor                                     | 30 Minuten  |
| **Vorfälle für dieselbe betroffene Ressource gruppieren** | Eine Episode pro betroffene Ressource, auch über Monitore hinweg | 30 Minuten  |
| **Gleichzeitige Vorfälle gruppieren**           | Eine gemeinsame Episode, unabhängig vom Monitor              | 10 Minuten  |
| **Vorfälle verbundener Dienste gruppieren** | Eine Episode für Dienste, die sich auf der Dienstkarte gegenseitig aufrufen | 30 Minuten  |
| **Vorfälle nach Schweregrad gruppieren**        | Eine Episode pro Schweregrad                                 | 30 Minuten  |
| **Wiederholungen desselben Vorfalls gruppieren** | Eine Episode pro Vorfalltitel, Zahlen und Groß-/Kleinschreibung ignoriert | 1 Stunde |
| **Flappende Vorfälle zusammenführen** | Eine Episode pro Monitor mit 10 Minuten Behebungsverzögerung und 30 Minuten Wiederöffnungsfenster | 30 Minuten |

**Oder zwei Fragen beantworten.** **Eigene Regel erstellen** oder die Erstellen-Schaltfläche der Karte öffnet ein Formular, das als funktionierende Regel beginnt:

- **Gruppierung** – **Vorfälle gruppieren nach**: **Monitor**, **Betroffene Ressource**, **Alles zusammen**, **Verbundene Dienste**, **Schweregrad**, **Titel** oder **Benutzerdefiniert**. Benutzerdefiniert fügt einen Schritt **Gruppieren nach** mit den sieben Schaltern unter den Antworten hinzu: **Gruppieren nach Überwachung**, **Gruppieren nach Vorfallschweregrad**, **Gruppieren nach Vorfalltitel**, **Gruppieren nach Vorfallbeschriftungen**, **Gruppieren nach Überwachungsbeschriftungen**, **Gruppieren nach verbundenen Diensten** und **Nach betroffener Ressource gruppieren**. Beschriftungen gruppieren nach ihrer genauen Menge. **Nur Vorfälle gruppieren, die kurz nacheinander eintreffen** ist standardmäßig an: Ein Vorfall tritt einer Episode nur bei, wenn er innerhalb des Zeitfensters nach dem vorigen Vorfall der Episode eintrifft. Ausgeschaltet treten passende Vorfälle der offenen Episode weiter bei, bis sie behoben ist. **Name** folgt der Antwort, bis Sie einen eigenen tippen, und **Aktiviert** ist an.
- **Welche Vorfälle** – **Alle Vorfälle**, womit eine neue Regel beginnt, gruppiert jeden neuen Vorfall. **Nur Vorfälle, die den Bedingungen entsprechen** öffnet die Bedingungen, die die Regel eingrenzen.

Alles andere, was eine Regel kann, ist am Ende des Schritts **Gruppierung** unter **Weitere Felder** eingeklappt, in drei Gruppen: **Bereitschaft & Eigentümerschaft** (die Bereitschaftsrichtlinien, die laufen, wenn die Regel eine Episode öffnet, **Episoden-Eigentümer** und Rollenzuweisungen der Episode), **Episodenlebenszyklus** (vor dem Öffnen einer Episode auf weitere Vorfälle warten – ein Schalter mit einer Anzahl –, dann kürzlich behobene Episoden wiedereröffnen, vor dem Beheben einer Episode warten und ruhige Episoden beheben – jeweils ein Schalter mit seinen Minuten) und **Details** (die Beschreibung der Regel, die Vorlagen für Episodentitel und -beschreibung, das Anzeigen von Episoden auf Statusseiten und Episodenbeschriftungen). Eingeklappt nennt seine Überschrift, was es enthält, und jede Einstellung, die eine Regel nutzt, sagt, worauf sie steht – "Bereitschaftsrichtlinien: 2", "Kürzlich behobene Episoden wieder öffnen: 30 Minuten" –, sodass das Bearbeiten einer Regel nie verbirgt, was sie tut. Das Öffnen fügt keinen Schritt hinzu: **Gruppierungsregel für Vorfälle erstellen** steht auf **Welche Vorfälle**, dem letzten Schritt. Das Warnungsformular hat keine Statusseiten- oder Episodenrollen-Einstellungen.

Das Wiedereröffnen kürzlich behobener Episoden ist der einzige Weg, auf dem eine Episode in der Liste ihrer Status wieder nach oben rückt. Trifft innerhalb der eingestellten Minuten ein passender Vorfall ein, verschiebt OneUptime die behobene Episode zurück in Ihren Erstellungsstatus und fügt ihr den Vorfall hinzu. Niemand sonst kann das: Ein Statuswechsel einer Episode ist genau wie der eines Vorfalls an die Reihenfolge Ihrer Vorfallstatus gebunden, ob im Dashboard, in Slack, in Microsoft Teams, über die API oder über Terraform (siehe [Die Reihenfolge ist eine echte Einschränkung](/docs/incidents/states-and-severities#die-reihenfolge-ist-eine-echte-einschränkung-keine-anzeigevorliebe)). Das Wiedereröffnen verschiebt auch die Vorfälle der Episode nicht zurück: Bereits behobene bleiben behoben. Gruppierungsregeln für Warnungen eröffnen Warnungsepisoden auf dieselbe Weise wieder. Eine wieder geöffnete Episode führt ihre Bereitschaftsrichtlinien erneut aus, so wie eine neue.

**Vorfälle, die eine Regel hinzufügt, werden gemeinsam gemeldet.** Die Vorfälle, die eine Gruppierungsregel einer Episode in den 10 Sekunden nach dem Hinzukommen eines Vorfalls hinzufügt, werden in einem Eintrag im Feed der Episode genannt, der auf den Zeitpunkt datiert ist, zu dem der erste von ihnen hinzukam, und dieser Eintrag wird einmal in den Slack- oder Microsoft-Teams-Kanal der Episode gepostet. Ein Sturm von tausend Vorfällen ist eine Nachricht, nicht tausend. Vorfälle, die Sie selbst, über die API oder einen Workflow hinzufügen, werden gepostet, sobald Sie sie hinzufügen. Gruppierungsregeln für Warnungen melden die Warnungen, die sie hinzufügen, auf dieselbe Weise.

**Die Alarmierungen einer neuen Episode kommen zuerst.** Ihre Regeln und Alarmierungen laufen sofort, auf dem Server, der sie geöffnet hat. Ihre Slack- und Microsoft-Teams-Kanäle und ihre Nachricht **Episode erstellt** laufen danach in einem Hintergrundjob, und jeder Worker führt eine feste Anzahl dieser Jobs gleichzeitig aus (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, standardmäßig 20): In einem Sturm warten sie in der Warteschlange, bis sie an der Reihe sind, Alarmierungen warten dort nie. Eine Episode, die behoben ist, bevor ihr Job läuft, bekommt keinen eigenen Kanal; ihre Nachricht **Episode erstellt** geht trotzdem an die Kanäle, die Ihre Regeln nennen. Stoppt dieser Server mittendrin (ein Deployment oder ein Absturz), übernimmt der Job etwa eine Minute später. Er führt jeden Schritt aus, der nicht fertig wurde, und eine Richtlinie, die bereits alarmiert hat, alarmiert nicht noch einmal. Warnungsepisoden verhalten sich genauso.

**Verbundene Dienste** gruppiert Vorfälle nach der [Dienstkarte](/docs/telemetry/topology), die OneUptime aus Ihren Traces zeichnet. Ein Vorfall tritt einer offenen Episode der Regel bei, wenn einer seiner Dienste – die unter **Betroffene Ressourcen** mit ihm verknüpften und die mit seinen Monitoren verknüpften – ein Dienst eines Vorfalls in der Episode ist, ihn aufruft oder von ihm aufgerufen wird. So teilen sich die Vorfälle eines Fehlers, der sich auf seine Aufrufer ausbreitet, eine Episode. Verbunden heißt einen Aufruf entfernt: Zwei Dienste, die nur dieselbe Datenbank oder dieselbe externe API aufrufen, sind nicht verbunden. Ein Vorfall ohne Dienst wird nach seinem ersten Monitor gruppiert. Die Spalte **Gruppierung** der Liste sagt „Vorfälle verbundener Dienste teilen sich eine Episode“. Über die API und Terraform heißt es `groupByConnectedServices`, auch bei Gruppierungsregeln für Warnungen.

**Auf weitere Vorfälle warten** hält einen einzelnen Vorfall aus einer Episode heraus. Es ist aus, bis Sie es einschalten, und fragt dann, wie viele: **Episode öffnen, sobald 3 passende Vorfälle laufen**, von 2 bis 100. Solange es an ist, öffnet ein Vorfall, der keine offene Episode seiner Gruppe zum Beitreten und keine behobene zum Wiedereröffnen findet, keine Episode: Er wartet für sich und alarmiert nur über seine eigenen Bereitschaftsrichtlinien, wie ein Vorfall, auf den keine Regel zutrifft. Sobald so viele Vorfälle der Gruppe laufen, den gerade eintreffenden eingerechnet, öffnet die Regel eine Episode mit jedem Vorfall, der gewartet hat, und dem zuletzt eingetroffenen. Die Episode übernimmt Titel, Monitor und Schweregrad vom ersten von ihnen und steigt auf den schwersten Schweregrad, und die Vorfälle danach treten ihr wie gewohnt bei. Nur Vorfälle, die noch laufen, zählen, sodass ein Monitor, der immer wieder ausfällt und sich erholt, nie von sich aus eine Episode öffnet, und solange **Nur Vorfälle gruppieren, die kurz nacheinander eintreffen** an ist, müssen sie außerdem innerhalb seines Fensters zueinander eingetroffen sein. Kombinieren Sie es mit **Alles zusammen**, um eine Episode nur bei einem Ausfall zu öffnen, der mehrere Monitore zugleich auslöst. Es funktioniert mit jeder Antwort auf **Vorfälle gruppieren nach**: Mit **Titel** bekommt ein Problem eine Episode, sobald es erneut auftritt, während das erste noch offen ist. Die Spalte **Gruppierung** der Liste sagt „Öffnet eine Episode, sobald 3 passende Vorfälle laufen“. Über die API und Terraform heißt es `enableMinimumIncidentCount` und `minimumIncidentCount`, bei einer Gruppierungsregel für Warnungen `enableMinimumAlertCount` und `minimumAlertCount`.

> [!WARNING]
> Ein Vorfall, der wartet, alarmiert nur über seine eigenen Bereitschaftsrichtlinien. Sind die **Bereitschaftsrichtlinien** der Regel die einzigen, die für diese Vorfälle alarmieren, alarmiert ein einzelner Vorfall niemanden, bis genug davon laufen.

Die Spalte **Gruppierung** der Liste sagt, was jede Regel tut – „Eine Episode pro Monitor“, „Neue Vorfälle kommen hinzu, solange sie innerhalb von 30 Minuten nach dem letzten eintreffen“ –, mit einem Hinweis für jede eingeschaltete Lebenszyklus-Einstellung, für die Bereitschaftsrichtlinien, die sie ausführt, und für das Anzeigen von Episoden auf Statusseiten. **Übereinstimmungskriterien** zeigt, für welche Vorfälle sie gilt, und **Status**, ob sie an ist.

**Episoden-Eigentümer** ist eine Auswahl für Personen und Teams, geöffnet mit **Eigentümer hinzufügen**. Jeder, den Sie wählen, wird Eigentümer jeder Episode, die die Regel öffnet: auf der Seite **Eigentümer** der Episode aufgeführt und wie jeder andere Eigentümer benachrichtigt. Diese Eigentümer werden hinzugefügt, bevor Slack und Microsoft Teams von der Episode erfahren, sodass eine Benachrichtigungsregel, die nach den Eigentümern einer Episode fragt, deren Erstellungsnachricht postet. Nur die Teams und Mitglieder Ihres Projekts lassen sich wählen, und die API lehnt eine Regel ab, die ein Team aus einem anderen Projekt oder jemanden nennt, der kein Mitglied ist. Wer das Projekt später verlässt, wird übersprungen, und wessen Einladung noch aussteht, wird Eigentümer der Episoden, die nach seinem Beitritt geöffnet werden. Eigentümer gelten für Episoden, die die Regel nach dem Speichern öffnet; zuvor geöffnete Episoden behalten ihre Eigentümer.

:::details Regeln, die mit einem Standard-Zuständigen gespeichert wurden
Regeln, die gespeichert wurden, bevor das Formular nach Eigentümern fragte, können noch ein Standard-Team und einen Standard-Benutzer haben, nach denen das Formular früher als Default Assign To Team und Default Assign To User fragte. Nichts in OneUptime zeigte diesen Standard-Zuständigen, also machte er niemanden verantwortlich. Das Bearbeiten einer solchen Regel sagt das in der eingeklappten Überschrift von **Weitere Felder** – **Standard-Zuständiger** und ein Satz darunter, der Sie bittet, es zu klären –, und das Aufklappen zeigt unter **Episoden-Eigentümer** eine Zeile **Standard-Zuständiger**, die sie nennt: **Als Eigentümer hinzufügen** macht sie zu Eigentümern der Episoden, die die Regel von da an öffnet, und **Entfernen** verwirft die alte Einstellung. Beides wirkt beim Speichern. Bis jemand es tut, behält die Regel sie: Die API gibt sie weiterhin als `defaultAssignToUser` und `defaultAssignToTeam` zurück, und jede neue Episode trägt sie weiterhin als `assignedToUser` und `assignedToTeam`, solange sie ein Mitglied und eines der Teams Ihres Projekts nennt, aber sie macht niemanden zum Eigentümer und benachrichtigt niemanden.
:::

## Bereitschaftsregeln für Vorfälle

**Vorfälle → Regeln → Bereitschaftsregeln** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) ist der Ort, an dem Sie die Alarmierung automatisieren. Die Karte **Vorfalls-Bereitschaftsregeln** sagt, was sie tun: bei passenden Vorfällen automatisch über Bereitschaftsrichtlinien alarmieren, zum Bearbeiten oder als Beobachter, die auf dem Laufenden bleiben. Die Seite hat zwei Tabs: **Vorfallsregeln** und **Episodenregeln**.

Das Erstellungsformular hat zwei Schritte:

:::steps
1. **Übereinstimmung** – **Alle Vorfälle**, womit eine neue Regel beginnt, oder **Nur Vorfälle, die den Bedingungen entsprechen**, was die Bedingungen der Regel öffnet. Jede Bedingung wählt ein Kriterium – **Monitore**, **Vorfallsschweregrade**, **Vorfall-Beschriftungen**, **Überwachungs-Beschriftungen**, **Vorfalltitel**, **Vorfallbeschreibung**, **Überwachungsname** oder **Überwachungsbeschreibung** –, einen Operator und einen Wert und liest sich wie ein Satz: „Wenn **Vorfalltitel** `database` enthält“, „Und **Überwachungs-Beschriftungen** hat eines von _Production_“.
2. **Bereitschaftsrichtlinien** – die Richtlinien, über die diese Regel alarmiert, und der **Name** der Regel, aus ihnen gebildet („Platform on-call alarmieren“), bis Sie einen eigenen eingeben; die **Beschreibung** wartet unter **Weitere Felder**. Die Regel beginnt aktiviert; ihr Bearbeitungsformular ergänzt den Schalter **Aktiviert**, und die Liste zeigt pro Regel ein grünes Etikett **Aktiviert** oder ein graues **Deaktiviert**.
:::

Eine Regel alarmiert, sobald ein Vorfall zu ihr passt. Damit sie stattdessen auf die Arbeitszeiten wartet, beantworten Sie **Wann soll diese Regel alarmieren?** unter **Weitere Felder** mit **Nur während der Arbeitszeiten**. Die **Arbeitszeiten** beginnen mit Montag bis Freitag, 09:00 bis 17:00, in Ihrer eigenen Zeitzone: Wählen Sie andere Tage, eine andere **Startzeit** oder **Endzeit** oder eine andere **Zeitzone**, und ein Satz unter der Auswahl sagt, was passiert. In der Liste zeigt die Regel ihre Zeiten unter ihrem Namen. Ein Vorfall, der außerhalb dieser Zeiten passt, bekommt einen Lauf, der als **Wartet** wartet und niemanden alarmiert; sobald die Arbeitszeiten beginnen, alarmiert die Richtlinie über ihre erste Eskalationsregel und eskaliert wie gewohnt. Wird der Vorfall vorher bestätigt oder behoben, wird niemand alarmiert. Ändert sich der Vorfall, während er wartet, und passt er nun zu einer Regel, die sofort alarmiert, etwa weil sein Schweregrad erhöht wurde, beginnt der Lauf umgehend zu alarmieren, und der Feed des Vorfalls sagt, warum.

Arbeitszeiten können auch die Feiertage eines Teams ausnehmen: Wählen Sie unter **Feiertage**, unterhalb der Zeiten, einen Feiertagskalender (siehe [Bereitschaftspläne](/docs/on-call/schedules)), und ein Vorfall, der an einem seiner Feiertage passt, wartet auf den nächsten Arbeitstag. Mit Arbeitszeiten von Montag bis Freitag, 08:00 bis 16:00, in Europe/Copenhagen und einem Kalender mit dem 25. Dezember wird für einen Vorfall um 17:00 am Donnerstag, dem 24. Dezember, erst am Montag, dem 28. Dezember, um 08:00 alarmiert. In der Liste sagt die Regel unter ihrem Namen, dass sie an Feiertagen nicht alarmiert. Über die API ist der Kalender die `workingHoursHolidayCalendarId` der Regel.

Arbeitszeiten, die über die API, Terraform oder den MCP-Server geschrieben werden, liegen an den Tagen, die sie nennen: `startTime` und `endTime` jedes wöchentlichen Fensters müssen auf seinen `startDay` und `endDay` in der `workingHoursTimezone` der Regel fallen, sonst wird das Schreiben mit einem `400` abgelehnt, der das Fenster nennt und eine Zeit am genannten Tag angibt, die gesendet werden kann. Ein weggelassener Tag wird aus seiner Zeit ergänzt, und eine neue `workingHoursTimezone`, die ohne die Arbeitszeiten geschrieben wird, behält diese auf ihrer Uhr, wie es das Formular tut. Ein Upgrade von OneUptime verschob jedes gespeicherte Fenster, dessen Zeiten auf einen anderen Tag fielen als den, den es nannte, und in keiner Zeitzone auf diesen Tag, zur selben Uhrzeit auf den Tag, den es nennt, und vermerkte das im Feed jeder Bereitschaftsrichtlinie, die die Regel alarmiert. Ein Fenster, das eine Zeitzone erklären könnte, blieb unverändert, sodass es weiter wie bisher alarmiert: Die Regel zeigt **Arbeitszeiten zu prüfen** unter ihrem Namen, und ihr Formular sagt, als was das Fenster gespeichert wurde. Wählen Sie die gemeinten Tage und speichern Sie dann die Regel. Das gilt auch für Regeln für Warnungen, Warnungsepisoden und Vorfall-Episoden.

Eine Regel alarmiert die Personen ihrer Richtlinien, damit sie den Vorfall bearbeiten: Wer die Alarmierung bestätigt, bestätigt den Vorfall. Um ein Team auf dem Laufenden zu halten, während ein anderes den Vorfall bearbeitet, etwa ein Aufsichtsteam, das von jedem kritischen Vorfall erfahren soll, beantworten Sie **Die Personen dieser Richtlinien alarmieren als** unter **Weitere Felder** mit **Beobachter**. Ihre Alarmierung sagt, dass sie Beobachter sind, und wer sie bestätigt, sagt damit nur, dass er sie gesehen hat: Der Vorfall wird nicht bestätigt, keine andere Alarmierung endet, und niemand wird sein Vorfall-Kommandant. Ihre Alarmierung läuft weiter, bis einer von ihnen antwortet oder der Vorfall behoben ist, und eine Slack- oder Microsoft-Teams-Regel, die Bereitschaftspersonen in den Kanal des Vorfalls einlädt, lässt sie aus. In der Liste sagt die Regel unter ihrem Namen, dass sie als Beobachter alarmiert. Eine Richtlinie, die eine passende Regel zum Bearbeiten und eine andere als Beobachter alarmiert, alarmiert zum Bearbeiten.

Regeln laufen, wenn ein Vorfall gemeldet wird, und erneut, sobald sich sein Schweregrad oder seine Labels ändern, solange er offen ist. Wird er auf einen Schweregrad hochgestuft, zu dem eine Regel passt, oder bekommt er ein Label, zu dem eine passt, alarmieren die Richtlinien dieser Regel dann, zum Bearbeiten oder als Beobachter, und der Feed des Vorfalls sagt, dass die Regel nun zu ihm passt, und warum. Eine Richtlinie, die zu dem Vorfall bereits alarmiert hat, alarmiert nicht noch einmal, außer sie hat als Beobachter alarmiert und soll ihn nun bearbeiten. Nichts wird rückgängig gemacht, wenn der Vorfall nicht mehr passt, und ein geänderter Titel, eine geänderte Beschreibung oder ein geänderter Monitor lässt die Regeln nicht erneut laufen.

Eine Regel kann Teams gehören. **Zuständige Teams** unter **Weitere Felder** beschränkt sie auf die Teams, die Sie auswählen: Nur deren Mitglieder und Projektadministratoren können sie bearbeiten oder löschen, alle anderen, die Regeln sehen, sehen sie schreibgeschützt. Eine Regel, die keinem Team gehört, können alle ändern, die Bereitschaftsregeln bearbeiten dürfen, und auch Episodenregeln können Teams gehören. Siehe [Regeln, die Teams gehören](/docs/permissions/index#regeln-die-teams-gehören).

### Wie der Abgleich aufgelöst wird

Die Regeln, die die Seite selbst mitbringt, sollten Sie verinnerlichen:

- Bei zwei oder mehr Bedingungen wählen Sie **Alle müssen zutreffen** (jede Bedingung muss wahr sein) oder **Eine muss zutreffen** (eine genügt). Eine Regel ohne Bedingungen passt auf jeden Vorfall.
- Ein Listenkriterium – **Monitore**, **Vorfallsschweregrade**, **Vorfall-Beschriftungen**, **Überwachungs-Beschriftungen** – verwendet **Hat eines von**, **Hat alle von** oder **Hat keines von** der gewählten Werte.
- Ein Textkriterium – Titel und Beschreibung des Vorfalls, Namen und Beschreibungen seiner Monitore – verwendet **Enthält**, **Enthält nicht**, **Gleich**, **Ungleich**, **Beginnt mit** oder **Endet mit**, ohne Rücksicht auf Groß- und Kleinschreibung, oder **Entspricht Muster** / **Entspricht nicht dem Muster** für einen regulären Ausdruck ohne Rücksicht auf Groß- und Kleinschreibung oder einen Platzhalter `*`. Eine neue Textbedingung beginnt mit **Enthält**.
- **Alle passenden Regeln feuern.** Es gibt keine Priorität und keinen Kurzschluss.
- Die Menge der tatsächlich ausgeführten Richtlinien ist die Vereinigung der Richtlinien jeder passenden Regel plus aller Richtlinien, die dem Vorfall von Hand oder durch eine Vorlage angehängt wurden, dedupliziert, sodass jede Richtlinie höchstens einmal läuft. Lösen zwei passende Regeln dieselbe Richtlinie aus, alarmiert sie, sobald eine von beiden es zulässt: Sofort hat Vorrang vor den Arbeitszeiten.

> [!NOTE]
> Der Schweregrad ist hier ein Übereinstimmungskriterium und nirgends sonst. Ein Vorfallsschweregrad hat kein Bereitschaftsfeld – „Kritischer Vorfall“ zu wählen alarmiert für sich allein niemanden. Soll der Schweregrad die Alarmierung steuern, schreiben Sie eine Bereitschaftsregel, die darauf abgleicht.

## Bereitschaftsrichtlinien direkt anhängen

Regeln sind nicht der einzige Weg. Jeder Vorfall hat eine eigene Liste von Bereitschaftsrichtlinien, sichtbar als Feld **Bereitschaftsrichtlinie** im Schritt **Bereitschaft & Rollen** des Meldeassistenten und im Schritt **Bereitschaft** einer Vorfall-Vorlage. Seine Beschreibung sagt, wann darüber alarmiert wird: sobald der Vorfall gemeldet ist.

Wenn ein Vorfall angelegt wird, führt OneUptime die Beschriftungsregeln aus, dann die Bereitschaftsregeln (die ihre passenden Richtlinien in die Liste des Vorfalls übernehmen), dann die Runbook-Regeln – und ist die resultierende Liste nicht leer, wird jede Richtlinie darin ausgeführt. Ausführungen laufen parallel und werden unabhängig abgeschlossen, sodass das Scheitern einer Richtlinie die anderen nicht aufhält. Jede Ausführung ist mit dem auslösenden Vorfall und mit dem Benachrichtigungsereignistyp für angelegte Vorfälle markiert.

Um zu sehen, was passiert ist, öffnen Sie den Vorfall und wählen **Bereitschaftsausführungen** in seinem Seitenmenü (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Vorfälle aus Workflows steuern

Workflow-Trigger für Vorfälle sind nicht von Hand geschrieben – OneUptime erzeugt sie aus den Datenmodellen, sodass jedes Modell der Vorfall-Familie die Komponenten **Bei Erstellung: X**, **Bei Aktualisierung: X**, **Bei Erstellung oder Aktualisierung: X** und **Bei Löschung: X** bekommt, benannt nach dem Singularnamen des Modells. Die wichtigsten sind **Bei Erstellung: Vorfall**, **Bei Aktualisierung: Vorfall**, **Bei Erstellung oder Aktualisierung: Vorfall** und **Bei Löschung: Vorfall**. Sie finden sie im Panel **Auslöser hinzufügen** unter `/dashboard/{projectId}/workflows`, unter **OneUptime-Ressourcen** → **Vorfall**; die ersten beiden stehen auch unter **Beliebt**.

Dieselbe Erzeugung liefert Trigger für die Konfiguration selbst: **Bei Erstellung: Vorfallsstatus**, **Bei Aktualisierung: Vorfallsschweregrad**, **Bei Erstellung: Vorfallsvorlage**, **Bei Erstellung: Notizvorlage für Vorfälle**, **Bei Erstellung: Statuszeitachse des Vorfalls**, **Bei Erstellung: Öffentliche Vorfallsnotiz**, **Bei Erstellung: Interne Vorfallsnotiz**, **Bei Erstellung: Bereitschaftsregel für Vorfälle**, **Bei Erstellung: Vorfallsrolle**, **Bei Erstellung: Vorfall-Mitglied** und weitere. Jedes Modell bekommt außerdem passende Aktionskomponenten – **Vorfall finden (einzeln)**, **Vorfall erstellen (einzeln)**, **Vorfall aktualisieren (einzeln)**, **Vorfall löschen (einzeln)** und ihre Gegenstücke für viele Zeilen –, sodass ein Trigger und eine Aktion mit ähnlichen Namen in derselben Kategorie nebeneinanderstehen. **Bei Erstellung: Vorfall** startet einen Workflow; **Vorfall erstellen (einzeln)** öffnet einen Vorfall.

Ein paar Details, die beim Verdrahten wichtig sind:

- **Bei Aktualisierung: X** nimmt ein optionales Argument **Beobachtete Felder**, das den Trigger auf Updates eingrenzt, die bestimmte Felder ändern, worauf auch immer: Ein ausgeschalteter Schalter oder ein geleertes Feld zählt ebenfalls. Ein Feld, das mit dem Wert gespeichert wird, den es schon hat, ist keine Änderung, sodass ein Bearbeitungsformular, das es bei jedem Speichern zurücksendet, den Workflow nicht weckt. Lassen Sie es leer, um bei jeder Änderung zu feuern. Kommt ein Update ohne Aufzeichnung, welche Felder sich geändert haben, wird der Filter übersprungen und der Workflow läuft trotzdem.
- **Bei Erstellung oder Aktualisierung: X** läuft einmal für jeden neuen Datensatz und einmal für jedes Update, das seine eigenen **Beobachtete Felder** durchlassen, sodass ein Workflow beides abdeckt. Neben dem Datensatz reicht er `what-happened` weiter: `created` oder `updated`.
- **Bei Erstellung: X**, **Bei Aktualisierung: X** und **Bei Erstellung oder Aktualisierung: X** nehmen ein Pflichtargument **Weiterzugebende Felder**; **Bei Löschung: X** nimmt keine Argumente.
- Alle vier haben einen einzigen Ausgang **Erfolg**, und jeder akzeptiert ein ID-Argument, sodass Sie den Workflow von Hand gegen einen Datensatz ausführen können.
- Namen kommen vom Singularnamen des Modells, nicht vom Tabellennamen – deshalb sehen Sie **Bei Erstellung: Team-Eigentümer des Vorfalls** und **Bei Erstellung: Benutzer-Eigentümer des Vorfalls** statt tabellenförmiger Namen.
- Für Definitionen benutzerdefinierter Vorfallfelder gibt es keine Trigger. Dieses Modell ist das eine Mitglied der Vorfall-Familie mit deaktivierten Workflows.

Wie Sie den Rest des Workflows bauen, steht unter [Einen Workflow erstellen](/docs/workflows/authoring) und [Workflow-Variablen](/docs/workflows/variables).

## Wo Sie als Nächstes lesen sollten

:::cards
- [Einen Vorfall melden](/docs/incidents/declaring-incidents): Wo Vorlagen, benutzerdefinierte Felder und Rollen beim Melden auftauchen.
- [Vorfallstatus & Schweregrade](/docs/incidents/states-and-severities): Die Einstellungsseiten für Status und Schweregrade, und was die Kennzeichen tun.
- [Verknüpfte Warnungen](/docs/incidents/linked-alerts): Was die Schalter für verknüpfte Warnungen mit den Warnungen eines Vorfalls tun.
- [Workflows – Übersicht](/docs/workflows/index): Auf den Vorfall-Triggern aufbauend automatisieren.
:::
