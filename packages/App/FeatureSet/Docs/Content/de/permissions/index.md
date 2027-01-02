# Benutzer, Teams & Berechtigungen

Alles in OneUptime liegt innerhalb eines **Projekts**. Wer darin was tun darf, ergibt sich aus drei Dingen: den **Benutzern** im Projekt, den **Teams**, denen diese Benutzer angehören, und den **Berechtigungen**, die diesen Teams erteilt wurden.

> [!IMPORTANT]
> **Benutzer besitzen niemals direkt Berechtigungen.** Der Zugriff eines Benutzers ist die Vereinigung der Berechtigungen aller Teams, denen er in diesem Projekt angehört. Wenn Sie ändern möchten, was jemand tun darf, ändern Sie seine Teamzugehörigkeit oder die Berechtigungen dieses Teams.

**Eigentümer** sind etwas anderes. Ein Eigentümer ist derjenige, der für eine bestimmte Ressource zuständig ist — einen Monitor, einen Vorfall, ein Dashboard. Eigentümer werden über ihre Ressourcen benachrichtigt, und Berechtigungen lassen sich optional auf „nur die Dinge, die mir gehören" eingrenzen.

## So funktioniert der Zugriff

```mermaid title="Wie eine Person und ein API-Schlüssel Zugriff erhalten"
flowchart TB
    User["Ein Benutzer<br/>(ein Konto)"]
    subgraph Project["Ein Projekt"]
        direction TB
        Key["Ein API-<br/>Schlüssel"]
        Team["Team"]
        Allow["Erlaubt-<br/>Berechtigungen,<br/>jeweils mit<br/>Geltungsbereich:<br/>Alle, Eigene<br/>oder Labels"]
        Block["Sperr-<br/>Berechtigungen,<br/>die immer<br/>gewinnen"]
        KeyRules["Die eigenen<br/>Erlaubt- und<br/>Sperr-<br/>Berechtigungen<br/>des Schlüssels"]
        Resources["Monitore,<br/>Vorfälle,<br/>Statusseiten<br/>und mehr"]
    end
    User -->|"Mitglied von"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"erreichen"| Resources
    KeyRules -->|"erreichen"| Resources
    Block -.->|"nehmen weg"| Resources
    Allow ~~~ Block
```

| Begriff | Bedeutung |
| --- | --- |
| Benutzer | Ein einzelnes OneUptime-Konto. Eine Anmeldung, beliebig viele Projekte. |
| Projekt | Die Mandantengrenze. Monitore, Vorfälle, Teams und Daten gehören zu genau einem Projekt. |
| Team | Eine benannte Gruppe innerhalb eines Projekts, die Berechtigungen trägt. |
| Teammitglied | Ein Benutzer, der in ein Team eingeladen wurde und angenommen hat. |
| Berechtigung | Eine einzelne Fähigkeit, z. B. `CreateProjectMonitor`, oder eine Rolle, die viele bündelt, z. B. `MonitorAdmin`. |
| Benutzerdefinierte Rolle | Eine Reihe von Berechtigungen, die Sie einmal benennen und Teams und API-Schlüsseln geben. |
| Geltungsbereich | Wie weit eine Erlaubt-Berechtigung reicht: alle Ressourcen, nur eigene oder nur gelabelte. |
| Eigentümer | Ein Benutzer oder Team, der bzw. das für eine konkrete Ressource verantwortlich ist. |
| Label | Eine Markierung an Ressourcen, mit der Berechtigungen eingeschränkt und Ressourcen organisiert werden. |

## Benutzer

Ein Benutzerkonto gilt für die gesamte OneUptime-Instanz — dieselbe Anmeldung funktioniert in jedem Projekt, in das der Benutzer eingeladen wurde.

Ein Benutzer ist „in" einem Projekt, sobald er Mitglied **mindestens eines Teams** darin ist. Es gibt keinen separaten Schritt „Benutzer zum Projekt hinzufügen": Wer in ein Projekt eingeladen wird, wird in ein Team eingeladen.

:::steps
1. Öffnen Sie **Benutzer** im Menü **Produkte** unter **Einstellungen** und klicken Sie auf **Benutzer einladen**. Die Liste zeigt alle Personen im Projekt samt Einladungsstatus.
2. Geben Sie die **E-Mail** ein. Wer noch kein OneUptime-Konto hat, wird außerdem nach einem **Name** gefragt.
3. Wählen Sie das **Team**, das bestimmt, was die Person tun darf, und klicken Sie auf **Einladen**.
4. Die Person nimmt die Einladung über die Glocke oben rechts auf der Seite **Projekteinladungen** an und ist ab dann im Projekt.
:::

- Einladungen erzeugen ein ausstehendes Teammitglied. Der Benutzer zählt erst als Projektmitglied — und erhält erst dann irgendeine Berechtigung —, **nachdem er die Einladung angenommen hat.** Auf einem selbst gehosteten Server, der [Personen ohne Einladung hinzufügt](/docs/permissions/inviting-people#personen-ohne-einladung-hinzufügen), zählt er sofort dazu.
- **Benutzer einladen** beginnt mit dem Mitglieder-Team des Projekts: dem Team, das `ProjectMember` für das ganze Projekt hält, also **Members**, sofern Sie es nicht umbenannt haben. Wählen Sie ein anderes Team, um der Person mehr oder weniger Zugriff zu geben. Es ist nichts vorausgewählt, wenn Sie selbst nicht in dieses Team einladen dürften — wer jemanden einlädt, gibt ihm die Berechtigungen des Teams weiter, und Sie können nur Berechtigungen weitergeben, die Sie selbst haben — oder wenn das Projekt kein solches Team hat. Das Admin-Dashboard beginnt mit demselben Team, wo immer ein Instanzadministrator jemanden zu einem Projekt hinzufügt: **Benutzer einladen** bei einem Projekt, **Zu Projekt hinzufügen** bei einem Benutzer und bei mehreren Benutzern zugleich, sowie die Projekte, die einem [globalen SSO-Anbieter](/docs/identity/global-sso) zugeordnet sind.
- Wird ein Benutzer aus allen Teams eines Projekts entfernt, verliert er den Zugriff darauf, ab seiner nächsten Anfrage — auch während er angemeldet ist. Sein Konto und seine anderen Projekte sind nicht betroffen. Er wird aus den Bereitschaftsplänen, Eskalationsregeln und Vertretungen des Projekts genommen, aus den Rollen seiner offenen Vorfälle und Episoden und aus den Eigentümern seiner Ressourcen; gelöste Vorfälle behalten den Nachweis, wer sie besaß und leitete.
- Wird einer Person auf einer selbst gehosteten Installation im Admin-Dashboard der Master-Admin-Zugriff entzogen, verliert sie ihn ab ihrer nächsten Anfrage — auch während sie angemeldet ist. Sie bleibt angemeldet und behält die Projekte, in denen sie Mitglied ist.
- Wer ein Projekt verlässt, erhält keine Benachrichtigungen mehr daraus. Seine eigenen Benachrichtigungsmethoden, -regeln und -einstellungen für das Projekt werden mit dem letzten Team entfernt — E-Mail, SMS, Anruf, WhatsApp, Telegram, Push, Webhook, Slack und Microsoft Teams, die E-Mail-Zusammenfassung samt noch nicht versendeter E-Mail, die Nummer für eingehende Anrufe und die Schicht-Erinnerungen —, sodass ein erneuter Beitritt mit den Standardwerten beginnt. Wo die Person danach noch genannt wird, etwa als Benutzer, den eine Regel für eingehende Anrufe anruft, oder als Besitzer eines gelösten Vorfalls, wird sie nicht mehr benachrichtigt: Im Namen eines Projekts wird nichts an jemanden gesendet, der kein Mitglied ist, und eine ausstehende Einladung ist noch keine Mitgliedschaft. Diese Stellen zeigen **Kein Mitglied mehr** neben dem Namen, damit Sie jemand anderen eintragen können. Wer eingeladen ist und noch nicht angenommen hat, erscheint stattdessen mit **Einladung noch nicht angenommen**. Leitet eine Vertretung die Benachrichtigungen einer Person an jemanden weiter, der das Projekt verlassen hat, wird stattdessen die vertretene Person benachrichtigt. Mit dem Verlassen werden auch die MCP-Clients getrennt, die die Person mit dem Projekt verbunden hat, und ihr persönlicher Link zum Bereitschaftskalender zeigt ab dann einen leeren Kalender. Auf OneUptime Cloud bestätigt jemand, der über das Single Sign-On des Projekts zurückkommt, es erneut aus seinem Postfach.
- Wenn Ihr Projekt SSO erzwingt und ein Benutzer sich noch nicht über den Identity Provider authentifiziert hat, gilt er als nicht autorisierter SSO-Benutzer und sieht nichts, bis er es tut. Siehe [SSO](/docs/identity/sso).
- Mit eingerichtetem SCIM kann Ihr Identity Provider Benutzer und deren Teamzugehörigkeiten automatisch anlegen, aktualisieren und entfernen. Siehe [SCIM](/docs/identity/scim).

## Teams

Über Teams gelangen Berechtigungen zu Personen. Jedes neue Projekt startet mit dreien:

| Team | Berechtigung | Bearbeitbar |
| --- | --- | --- |
| Owners | `ProjectOwner` | Nein. Hat immer mindestens ein Mitglied. |
| Admin | `ProjectAdmin` | Nein |
| Members | `ProjectMember` | Ja — dieses Team ist ein Ausgangspunkt, ändern Sie es nach Bedarf |

Die Teams **Owners** und **Admin** sind bewusst gesperrt: Ihre Berechtigungen lassen sich nicht bearbeiten, und die Teams können weder gelöscht noch umbenannt werden. Genau das verhindert, dass sich ein Projekt versehentlich selbst aussperrt. Das Owners-Team muss immer mindestens ein Mitglied behalten.

`ProjectOwner` ist die höchste Zugriffsstufe: Abrechnung, Löschen des Projekts und alles, was ein Admin kann. `ProjectAdmin` umfasst alles außer Abrechnung und Löschen des Projekts.

SMS, Telefonanrufe, WhatsApp oder Telegram für das Projekt ein- oder auszuschalten gilt als Abrechnung, weil jede Nachricht Geld kostet. Nur `ProjectOwner`, die Rolle `BillingAdmin` (**Abrechnungs-Administrator**) und die Berechtigung `ManageProjectBilling` (**Manage Billing**) können diese Schalter unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** ändern — nicht `ProjectAdmin`.

Das Aufladen der vorausbezahlten Guthaben des Projekts gilt ebenfalls als Abrechnung. In OneUptime Cloud werden SMS, Telefonanrufe, WhatsApp und Telegram vom Guthaben unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** bezahlt und KI vom KI-Guthaben unter **Projekteinstellungen > KI > KI-Guthaben**. Nur ein Projektinhaber oder jemand mit **Manage Billing** kann sie aufladen oder ihr **Automatisches Aufladen** ändern — ein Projektadministrator kann es nicht. Eine Meldung über ein knappes Guthaben nennt, wer es aufladen kann, und nur diese Personen bekommen eine funktionierende Schaltfläche **Guthaben aufladen** oder einen Link zur Seite.

Legen Sie beliebig viele weitere Teams an — „Frontend-Bereitschaft", „Support", „Nur-Lese-Prüfer" — und geben Sie jedem genau die Berechtigungen, die es braucht. In OneUptime Cloud braucht das Anlegen eines Teams und das Ändern seiner Berechtigungen den Scale-Tarif.

**Ein Team anlegen** fragt nach einem Namen und seinem **Zugriff**, also danach, was die Mitglieder des Teams tun dürfen:

| Zugriff | Was die Mitglieder des Teams tun dürfen |
| --- | --- |
| Projektadministrator | Alles im Projekt anlegen, ändern und löschen, seine Einstellungen eingeschlossen. Nicht die Abrechnung und nicht das Löschen des Projekts. |
| Projektmitglied | Monitore, Vorfälle, Statusseiten und die anderen Ressourcen des Projekts anlegen, ändern und löschen. |
| Betrachter | Alles im Projekt lesen und nichts ändern. |
| Berechtigungen später wählen | Noch nichts. Zu Beginn ausgewählt. |

:::steps
1. Öffnen Sie **Teams** im Menü **Produkte** unter **Einstellungen** und klicken Sie auf **Team erstellen**.
2. Geben Sie den **Name** des Teams ein und wählen Sie seinen **Zugriff**. Ein Name, den schon ein anderes Team des Projekts trägt, wird abgelehnt, unabhängig von Groß- und Kleinschreibung und Leerzeichen, damit jede Teamauswahl die Teams unterscheiden kann. Die Beschreibung liegt unter **Weitere Felder**.
3. Legen Sie das Team an. Ein Team mit einer Rolle öffnet sich auf seiner Seite **Mitglieder**, bereit, Personen einzuladen; mit **Berechtigungen später wählen** öffnet es sich auf seiner Seite **Berechtigungen**, wo Sie eine engere Rolle wie `IncidentMember` oder einzelne Berechtigungen hinzufügen.
:::

Die gewählte Rolle wird zur ersten Berechtigung des Teams, für alle Ressourcen im Projekt, sobald das Team existiert — genau so, als hätten Sie sie mit **Rolle hinzufügen** auf der Seite Berechtigungen des Teams hinzugefügt. Angeboten werden nur die Rollen, die Sie selbst haben, weil jeder, den Sie in das Team einladen, dessen Berechtigungen erhält; wer Teams anlegen, aber nicht ändern darf, was sie tun dürfen, wird gar nicht gefragt. Lässt sich die Rolle nicht hinzufügen, wird das Team trotzdem angelegt, und ein Hinweis über der Liste verlinkt darauf.

Wo Sie es finden: Öffnen Sie ein Team unter **Teams**, um zu **Mitglieder** und **Berechtigungen** zu gelangen; seine benutzerdefinierten Rollen und **Berechtigungen blockieren** liegen unter **Weitere Einstellungen** unten auf der Seite Berechtigungen, deren eingeklappte Überschrift zeigt, wie viele von beiden das Team hat. Die Liste **Teams** markiert ein Team, das noch aus der Zeit, bevor Namen verschieden sein mussten, denselben Namen wie ein anderes Team hat, mit **Gleicher Name wie ein anderes Team** und zeigt, wie viele es sind: Vergleichen Sie ihre Mitglieder, und benennen Sie dann eines davon über **Umbenennen** in seiner Zeile um.

Die Seite eines Teams hat eine Karte **Verwendet von**: die Bereitschaftsrichtlinien, deren Eskalationsregeln das Team alarmieren, und alles, was das Team besitzt, von Monitoren und Statusseiten bis zu SLOs, Dashboards, Infrastruktur und Vorfällen. Wer ein Team löscht, auf seiner Seite oder aus der Liste, sieht das zuerst: Seine Richtlinien alarmieren seine Mitglieder nicht mehr, und es besitzt nichts mehr davon. Was Sie nicht öffnen dürfen, wird gezählt, aber nicht genannt.

## Berechtigungen

Eine Berechtigung ist eine einzelne Fähigkeit. Es gibt zwei Wege, sie zu vergeben, und beide liegen auf dem Tab **Berechtigungen** des Teams.

### Rollen

Eine Rolle bündelt einen ganzen Produktbereich auf einer von drei Stufen:

- **Admin** — was der Member tut, dazu die eigene Konfiguration des Bereichs, etwa Schweregrade und Zustände von Vorfällen und Warnungen, Monitor-Status und Wartungszustände.
- **Member** — die tägliche Arbeit: die Ressourcen des Bereichs samt Notizen, Eigentümern und Vorlagen anlegen, ändern und löschen. Bei Statusseiten und Bereitschaft kann der Member alles, was der Admin kann.
- **Viewer** — nur lesend.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` und so weiter. Rollen sind fast immer die richtige Wahl — sie bleiben korrekt, wenn OneUptime Funktionen ergänzt, weil eine neue monitorbezogene Tabelle den bestehenden Monitor-Rollen zugeordnet wird, statt eine neue Zuweisung von Ihnen zu verlangen.

**Rolle hinzufügen** fragt zuerst, wie weit die Rolle reicht. **Ganzes Projekt** listet die vier Rollen, die das ganze Projekt erreichen — Projektinhaber, Projektadministrator, Projektmitglied und Betrachter —, jede mit einer Zeile dazu, wofür sie da ist. **Ein Bereich** listet die Bereiche, jeden mit dem Symbol seines Produkts: Wählen Sie einen, dann seine Stufe. **Rollen durchsuchen** findet jede Rolle nach ihrem Namen, ihrem Bereich oder dem, was sie tut.

Workflows und Runbooks sind die Ausnahme. Beide führen Code in Ihrem Projekt aus — ein Workflow seine Schritte, ein Runbook seine Skripte auf Ihren Runnern —, deshalb öffnet `WorkflowMember` Workflows und ihre Ausführungen und führt sie von Hand aus, und `RunbookMember` öffnet Runbooks und ihre Ausführungen und führt sie aus: Es startet eine Ausführung, schließt ihre Schritte ab oder überspringt sie und bricht sie ab. Keine der beiden Rollen erstellt, ändert oder löscht, was sie ausführt; `WorkflowAdmin` und `RunbookAdmin` bauen es. Eine Rolle führt nur die Runbooks aus, die ihr Geltungsbereich erreicht: Ein auf einige Labels beschränkter `RunbookMember` führt die Runbooks aus, die sie tragen. Siehe [Workflow-Berechtigungen](/docs/workflows/configuration#berechtigungen) und [Runbook-Berechtigungen](/docs/runbooks/configuration#berechtigungen).

Die Regeln eines Bereichs (Label-, Eigentümer-, Bereitschafts-, Gruppierungs- und Erinnerungsregeln), benutzerdefinierte Felder, SLAs und Geheimnisse sind Projektkonfiguration: Sie erfordern `ProjectAdmin`, gleich welche Bereichsrolle jemand hat. Das gilt auch für API-Schlüssel, Teams und ihre Berechtigungen, Labels, SSO und Domains — die Settings-Rollen betreuen die Dienste, Sonden, Infrastruktur und Integrationen des Projekts, nicht, wer was darf.

Die Abrechnung hat drei eigene Rollen. `BillingViewer` liest die Abrechnung des Projekts — Tarif und Abonnement, Rechnungen, Nutzung, Guthaben, KI-Guthaben, Zahlungsmethoden und Rechnungskontaktdaten — und ändert nichts. `BillingMember` lädt zusätzlich Rechnungen herunter und ändert die Rechnungskontaktdaten. `BillingAdmin` kann, was `BillingMember` kann, und schaltet SMS, Telefonanrufe, WhatsApp und Telegram ein und aus. Tarif, Zahlungsmethoden oder Guthaben zu ändern und Rechnungen zu bezahlen erfordert `ProjectOwner` oder **Manage Billing**; auf den Abrechnungsseiten sind diese Schaltflächen für alle anderen gesperrt und nennen, wer sie nutzen darf.

Alle {{PERMISSION_ROLE_COUNT}} Rollen sind in der [Berechtigungsreferenz](/docs/permissions/reference) aufgeführt.

### Produktstufen

Eine Produktstufe gibt einem Team ein Produkt, auf einer Stufe, und sonst nichts vom Projekt: `CloudAdmin`, `NetworkViewer`, `HostMember`. Jede Stufe tut mit den eigenen Datensätzen des Produkts, was eine projektweite Rolle mit jedem Datensatz tut:

- **Betrachter** liest dort, was die Rolle Betrachter liest, und ändert nichts.
- **Mitglied** erstellt, ändert und löscht außerdem die Datensätze des Produkts, wie es ein Projektmitglied tut.
- **Administrator** tut dort außerdem, was ein Projektadministrator tut: die Einstellungen des Produkts, seine Verbindungen und Zugangsdaten sowie seine Label- und Eigentümerregeln.

Eine Stufe erreicht nie ein anderes Produkt und auch nicht die Einstellungen, Teams, Mitglieder, API-Schlüssel, SSO oder die Abrechnung des Projekts.

:::steps
1. Öffnen Sie die Seite **Berechtigungen** des Teams.
2. Wählen Sie unter **Produktzugriff** eine Stufe für jedes Produkt, mit dem das Team arbeitet. Leeren Sie die Stufe eines Produkts, um dem Team das Produkt wieder zu nehmen.
:::

- **Monitore, Vorfälle und die anderen Bereiche mit eigenen Rollen** vergeben Sie mit **Rolle hinzufügen** unter **Ein Bereich**. Ebenso die Telemetrie-Rollen für Protokolle, Metriken, Traces, Profile und Ausnahmen sowie die Security-Rollen.
- **KI / LLM, Inventar und Formulare** haben nur eine Betrachter- und eine Administratorstufe, weil ein Projektmitglied dort nichts ändert.
- **Eine Stufe ist eine Berechtigung wie jede andere.** Sie können sie in der Tabelle der Berechtigungen auf einige Labels oder auf eigene Datensätze beschränken, sie sperren, in eine benutzerdefinierte Rolle aufnehmen oder einem API-Schlüssel geben. Eine Stufe können Sie wie jede Berechtigung nur vergeben, wenn Sie sie selbst haben, es sei denn, Sie sind Projektinhaber. Entzieht Ihnen eine Sperre einen Teil einer Stufe, können Sie auch diese Stufe nicht vergeben; ein Projektinhaber kann es weiterhin, aber nicht an einen API-Schlüssel. Ein Workflow handelt als Projektadministrator, sofern unter [Ausführen als](/docs/workflows/configuration#ausführen-als) nichts anderes gewählt ist; dasselbe gilt deshalb für alles, womit jemand im ganzen Projekt Workflows bauen kann, etwa Projektmitglied oder `WorkflowAdmin`, wenn Ihnen eine Sperre einen Teil von Projektadministrator entzieht.
- **Eine Stufe liest die Datensätze des Produkts, nicht seine Telemetrie.** Ein Team mit `HostViewer` sieht die Hosts des Projekts und braucht für deren Diagramme zusätzlich `TelemetryViewer`.
- **Monitorstatus und Sonden gehören dem ganzen Projekt.** Jedes Mitglied liest, wie ein Status heißt, so wie es Labels liest. Wer etwas einrichten darf, für das eine Sonde arbeitet, etwa ein Netzwerkgerät, ein vCenter oder eine Datenbank, wählt dafür eine der Sonden des Projekts.

### Granulare Berechtigungen

Jede einzelne Fähigkeit ist auch für sich vergebbar — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` und {{PERMISSION_TOTAL_COUNT}} weitere. Nutzen Sie diese, wenn eine Rolle zu breit ist und Sie genau eine Sache vergeben möchten.

Eine Berechtigung zum Ändern oder Löschen reicht nur so weit, wie Sie auch lesen dürfen; vergeben Sie deshalb die passende Leseberechtigung mit: `EditProjectIncident` ändert ohne `ReadProjectIncident` keinen Vorfall. Ein Datensatz, der über einen anderen gelesen wird, etwa eine Notiz zu einem Vorfall, braucht außerdem eine Berechtigung, diesen anderen Datensatz zu lesen: `ReadIncidentInternalNote` erreicht ohne eine Berechtigung zum Lesen von Vorfällen keine Notiz, und `CreateIncidentInternalNote` fügt eine Notiz nur einem Vorfall hinzu, den Sie lesen dürfen. Die Rollen enthalten beides bereits.

Es sind zugleich die Schlüssel, die Sie beim Anlegen von API-Schlüsseln verwenden, und die die API und der Terraform-Provider erwarten.

Die vollständige Liste steht in der [Berechtigungsreferenz](/docs/permissions/reference).

### Benutzerdefinierte Rollen

Eine benutzerdefinierte Rolle ist eine Reihe von Berechtigungen, die Sie einmal benennen und Teams und API-Schlüsseln geben: etwa ein „Vorfallbearbeiter“ aus `IncidentMember`, `AlertMember` und `OnCallViewer` oder eine „Teamleitung“. Jedes Team und jeder Schlüssel, dem Sie sie geben, erhält dieselben Berechtigungen, und Sie ändern sie für alle an einer Stelle. In OneUptime Cloud brauchen benutzerdefinierte Rollen den Scale-Tarif, wie das Ändern der Berechtigungen eines Teams. Selbst gehostet gehören sie zur Enterprise Edition: In der Community Edition gelten die Rollen, die Ihre Teams und API-Schlüssel bereits haben, weiter und lassen sich einem Team oder Schlüssel entziehen oder löschen, aber nicht anlegen oder ändern.

:::steps
1. Öffnen Sie **Teams** im Menü **Produkte** unter **Einstellungen**. Klappen Sie **Einstellungen** im Seitenmenü auf, wählen Sie **Rollen** und klicken Sie auf **Benutzerdefinierte Rolle erstellen**.
2. Geben Sie ihren **Name** ein und wählen Sie unter **Berechtigungen** die vordefinierten Rollen, die sie bündelt, für jede Ressource im Projekt. Die Beschreibung liegt unter **Weitere Felder**.
3. Legen Sie die Rolle an. Sie öffnet sich auf ihrer Seite, wo **Rolle hinzufügen** eine weitere vordefinierte Rolle hinzufügt und **Berechtigung hinzufügen** (im Menü **⋯** der Karte) eine einzelne Berechtigung, jeweils mit Geltungsbereich und Beschriftungen, wie bei einem Team.
4. Klicken Sie unter **Teams mit dieser Rolle** auf **Einem Team geben** oder unter **API-Schlüssel mit dieser Rolle** auf **Einem API-Schlüssel geben**. Auch die Seite **Berechtigungen** eines Teams und die Seite eines API-Schlüssels haben **Benutzerdefinierte Rolle hinzufügen**, unter **Weitere Einstellungen**, und **Team erstellen** und **API-Schlüssel erstellen** bieten unter **Zugriff** die benutzerdefinierten Rollen an, die Sie vergeben könnten.
:::

- Die Mitglieder eines Teams erhalten jede Berechtigung seiner benutzerdefinierten Rollen, mit demselben Geltungsbereich und denselben Beschriftungen, genau so, als hätte das Team sie selbst. Eine Sperre auf dem Team gewinnt weiterhin.
- Eine Rolle bleibt mit den Teams und API-Schlüsseln verbunden, die sie haben: Eine Änderung an ihr erreicht sie alle sofort, und die Seite der Rolle sagt, wie viele Teams, Personen und Schlüssel das sind. Sie erreicht auch die Workflows, die mit ihr laufen; die Seite der Rolle listet sie unter **Arbeitsabläufe, die als diese Rolle laufen** auf. **Entfernen** nimmt einem Team oder Schlüssel die Rolle. Das Löschen der Rolle nimmt ihre Berechtigungen jedem Team und Schlüssel, die sie haben; sie behalten alles andere, was sie haben. Workflows, die mit der Rolle laufen, würden stoppen, deshalb listet ihr Löschen sie auf und fragt, womit sie von nun an laufen: mit den Standardberechtigungen oder mit einer anderen Rolle, die Sie einem Team geben könnten. Wer Workflows nicht bearbeiten darf, kann sie erst löschen, wenn sie geändert wurden.
- In eine Rolle aufnehmen und einem Team oder API-Schlüssel als Rolle geben können Sie nur, was Sie ihm auch direkt geben könnten: Eine Rolle mit einer Berechtigung, die Sie nicht im selben oder einem weiteren Geltungsbereich haben oder von der Ihnen eine Sperre einen Teil entzieht, wird abgelehnt, und die Ablehnung nennt die Berechtigung und die Sperre. Eine Rolle enthält nie `ProjectOwner`, und **Owners** und **Admin** bekommen nie eine.
- Die Seite **Berechtigungen** eines Teams und die Seite eines API-Schlüssels zeigen ihre benutzerdefinierten Rollen unter **Weitere Einstellungen**, nach ihren eigenen Berechtigungen; die eingeklappte Überschrift sagt, wie viele sie haben. Was eine Rolle gibt, ändern Sie auf der Seite der Rolle, nicht auf der des Teams oder des Schlüssels.
- Ein API-Schlüssel erhält jede Berechtigung seiner benutzerdefinierten Rollen, mit denselben Beschriftungen, so, als hätte der Schlüssel sie selbst, und eine Sperre auf dem Schlüssel gewinnt weiterhin. Eine Berechtigung, die die Rolle auf das beschränkt, was jemandem gehört, gibt einem Schlüssel nichts: Einem Schlüssel gehört nichts.
- Die vordefinierten Rollen stehen unter **Vordefinierte Rollen** unten auf der Seite **Rollen**.

### Erlauben und sperren

Jedes Team hat zwei Listen:

- **Berechtigungen** (erlauben) — was dieses Team tun darf.
- **Berechtigungen blockieren** — was dieses Team niemals tun darf, unabhängig von jedem Erlaubt-Eintrag.

Beide liegen auf der Seite **Berechtigungen** des Teams. Nur wenige Teams brauchen eine Sperre, deshalb sind die Sperr-Berechtigungen unten auf der Seite unter **Weitere Einstellungen** eingeklappt.

> [!WARNING]
> **Sperren gewinnt immer.** Ein Sperr-Eintrag ohne Labels entzieht dem Team die Fähigkeit vollständig. Ein Sperr-Eintrag mit Labels entzieht sie nur für Ressourcen mit diesen Labels — nützlich für „dieses Team darf Monitore bearbeiten, außer den mit Production gelabelten". Ein Lauf eines Runbooks trägt keine Labels; für das Starten und Weiterbewegen von Läufen zählen daher die Labels des Runbooks.

Eine Berechtigung kann nicht gleichzeitig in beiden Listen Einschränkungs-Labels tragen; OneUptime lehnt den zweiten Eintrag mit einer Erklärung ab.

Die Erlaubt-Einträge eines Benutzers addieren sich über alle seine Teams, eine Sperre gilt aber für alles, was der Benutzer tut: Eine Sperre ohne Labels in einem Team entzieht die Fähigkeit auch dann, wenn ein anderes Team sie erlaubt, und ein Sperr-Eintrag gewährt nie etwas. Hat jemand weniger Zugriff als erwartet, prüfen Sie jedes seiner Teams auf eine Sperre; hat er mehr, prüfen Sie jedes Team auf eine Erlaubnis.

### Einen Status ändern

Ein Vorfall, eine Warnung, eine Warnungs- oder Vorfall-Episode und ein Wartungsereignis wechseln ihren Status, und ein Monitor seinen Monitorstatus, durch eine neue Zeile in ihrer Statuszeitachse. **Bestätigen**, **Beheben**, **Status ändern**, die Seite **Zustands-Zeitachse**, die API und Workflows fügen alle eine solche Zeile hinzu. Dafür braucht es die Berechtigung, Einträge dieser Zeitachse anzulegen, zusammen mit einer Berechtigung, den Datensatz zu lesen, den sie ändert:

| Um den Status zu ändern von | Braucht es |
| --- | --- |
| Einem Vorfall | **Create Incident State Timeline** |
| Einer Warnung | **Create Alert State Timeline** |
| Einer Warnungsepisode | **Create Alert Episode State Timeline** |
| Einer Vorfall-Episode | **Create Incident Episode State Timeline** |
| Einem Wartungsereignis | **Create Scheduled Maintenance State Timeline** |
| Einem Monitor (seinem Status) | **Create Monitor Status Timeline** |

Den neuen Status - und was dazugehört, etwa wann eine Episode behoben wurde oder wann ein Wartungsereignis seine Abonnenten das nächste Mal erinnert - schreibt OneUptime danach selbst in den Datensatz. Ein Statuswechsel braucht also nicht zusätzlich eine Berechtigung, den Datensatz zu bearbeiten: Eine eigene Rolle mit **Create Incident State Timeline**, aber ohne **Edit Incident** ändert den Status eines Vorfalls. Wollen Sie ein Team davon abhalten, Status zu ändern, sperren Sie die Berechtigung zum Anlegen in der Zeitachse; eine Sperre auf **Edit Incident** lässt Statuswechsel unberührt. Labels, Eigentümer und private Datensätze schränken die Berechtigung zum Anlegen in der Zeitachse ein wie jede andere, über den Datensatz, dessen Status sie ändert: siehe die Regeln zum Geltungsbereich weiter unten.

Nur der Status wird für Sie geschrieben. Eine Notiz, die mit einem Statuswechsel gesendet wird, wird als Sie gepostet und braucht die eigene Berechtigung der Notiz, wie unter [Statusseiten-Abonnenten über einen Statuswechsel informieren](/docs/incidents/states-and-severities#statusseiten-abonnenten-über-einen-statuswechsel-informieren) beschrieben. Die Warnungen eines Vorfalls beim Melden zu bestätigen, braucht dasselbe, wie jede von ihnen auf ihrer eigenen Seite zu bestätigen: **Create Alert State Timeline**, eingegrenzt über jede Warnung, und kein **Edit Alert**. Siehe [Die Warnungen beim Melden bestätigen](/docs/incidents/linked-alerts#die-warnungen-beim-melden-bestätigen).

## Geltungsbereich: wie weit eine Erlaubt-Berechtigung reicht

Jede Erlaubt-Berechtigung wird mit einem Geltungsbereich vergeben: Beim Hinzufügen steht **Geltungsbereich** unter **Weitere Felder** und beginnt mit der ersten dieser Antworten:

| Geltungsbereich | Bedeutung |
| --- | --- |
| Alle Ressourcen im Projekt | Die Voreinstellung, und was die meisten Teams brauchen. Die Berechtigung gilt für jede passende Ressource. |
| Nur Ressourcen, die ihnen gehören | Die Berechtigung gilt nur für Ressourcen, die der handelnden Person oder dem Team gehören, dem sie gegeben ist — nicht für Ressourcen, die nur einem anderen ihrer Teams gehören. |
| Nur Ressourcen mit bestimmten Beschriftungen | Die Berechtigung gilt nur für Ressourcen, die mindestens eine der gewählten Beschriftungen tragen. |

Eine Rolle bietet alle drei Antworten an. Eine einzelne Berechtigung, hinzugefügt mit **Berechtigung hinzufügen**, bietet überall dort einen Geltungsbereich an, wo einer sie einschränkt, und nur die Antworten, die das tun: **Create Workflow** lässt sich auf die Workflows beschränken, die einem Team gehören, oder auf einige Labels, genau wie **Edit Workflow**, während eine Berechtigung für etwas, das alle teilen, etwa **Create Label**, keinen Geltungsbereich anbietet, weil keiner sie einschränken würde. Die einzelne Berechtigung eines API-Schlüssels nimmt Labels überall dort, wo Labels sie einschränken. Eine Sperre ist nie auf eigene Ressourcen beschränkt: Sie nimmt eine Berechtigung überall weg oder, mit Labels, für die Ressourcen, die sie tragen.

**Eigene** ist der einfachste Weg zu einem Modell nach dem Motto „Ihr kümmert euch um eure eigenen Dienste": Geben Sie einem Team `MonitorAdmin` mit Geltungsbereich „Eigene" und machen Sie dieses Team zum Eigentümer der Monitore, für die es zuständig ist. Eingegrenzt wird jede Ressource, die Eigentümer haben kann — Monitore, Vorfälle, Dashboards, Services, Monitor-Gruppen, Bereitschaftspläne und Ähnliches — samt dem, was zu ihr gehört, etwa den Ebenen eines Bereitschaftsplans. Sonden, Runner, KI-Agenten, Bereitschaftspläne, Netzwerkstandorte sowie Vorfall- und Wartungsvorlagen sind das, womit andere Ressourcen eingerichtet werden: Eine Berechtigung mit Geltungsbereich „Eigene" liest sie deshalb weiterhin alle, und Sie können jede davon auswählen; ändern und löschen kann sie nur die, die Ihnen oder Ihren Teams gehören. Den Schlüssel eines Runners, mit dem jeder, der ihn hat, als dieser Runner auftreten kann, sieht sie nur bei den Runnern, die Ihnen oder Ihren Teams gehören. Projektkonfiguration (Vorfallzustände, Labels) hat keine Eigentümer, dort verhält sich eine „Eigene"-Rolle also ganz normal. Auch die eigenen Seiten von Data Observability halten sich daran: Die **Übersicht**, **Probleme** und die Zahl neben **Übersicht** zählen und listen nur die Tabellen, Prüfungen und Pipelines, die Sie lesen dürfen, und eine Aktion an einer einzelnen Tabelle oder Prüfung, etwa **Jetzt ausführen**, erreicht nur eine, die Sie lesen oder ändern dürfen.

Die Berechtigung mit Geltungsbereich „Eigene" eines Teams reicht so weit wie das, was diesem Team gehört, nicht wie das, was den anderen Teams der Person gehört. Wer in zwei Teams ist, von denen eines `IncidentMember` mit Geltungsbereich „Eigene" und das andere `Viewer` mit Geltungsbereich „Eigene" hat, ändert die Vorfälle, die dem ersten Team gehören, und die eigenen, und sieht sich die Vorfälle, die dem zweiten Team gehören, nur an. Eine Berechtigung mit Geltungsbereich „Eigene" fügt Eigentümer auch nur zu Ressourcen hinzu, die der Person oder dem Team gehören, dem sie gegeben ist; das erste Team lässt sich also nicht zum Eigentümer der Vorfälle des zweiten Teams machen, um das zu umgehen. Die Berechtigung mit Geltungsbereich „Eigene" einer benutzerdefinierten Rolle reicht so weit wie das, was jedem Team gehört, dem die Rolle gegeben ist.

**Labels** ist die manuellere Variante derselben Idee: Ressourcen markieren und Berechtigungen auf diese Markierungen beschränken.

Ein Detail, das nur lesen kann, wer eine Ressource ändern darf, etwa die geheimen Schlüssel eines Monitors, der Schlüssel eines Runners, die Webhook-URL eines Workflows oder die SNMP-Zugangsdaten eines Netzwerkgeräts, folgt ebenfalls den Beschriftungen. Mit `Viewer` für das ganze Projekt und `ProjectMember` beschränkt auf die Beschriftung Production öffnen Sie jeden Monitor und sehen die geheimen Schlüssel nur der Monitore mit der Beschriftung Production. Ein Filter auf ein solches Detail erreicht nur die Ressourcen, bei denen Sie es sehen dürfen, und eine Sortierung danach wird abgelehnt: Eine Liste bietet diese Sortierung nicht an, und das (i) neben seinem Namen sagt, warum. In einem Bearbeitungsformular ist ein solches Detail, das Sie bei dieser Ressource nicht sehen dürfen, zunächst leer, und lassen Sie es leer, bleibt der gespeicherte Wert erhalten. Dasselbe gilt, wenn OneUptime Ressourcen aus all Ihren Projekten auflistet, jedes Projekt nach Ihren Berechtigungen dort, und wenn ein Detail über eine andere Ressource gelesen wird, etwa der Bericht, den eine Sonde über ihren SNMP-Trap-Empfänger führt und den die **Übersicht** eines Netzwerkgeräts anzeigt: Sie sehen es nur dort, wo Ihre Berechtigung zum Lesen reicht.

**Ein Detail einer Ressource, das auf einer anderen angezeigt wird, folgt den Berechtigungen der ersten.** Die Empfindlichkeit, die Exponierung und der Risikowert eines Datenspeichers, die seine Tabellen, Probleme, Befunde, Zugriffe und Scans anzeigen, werden nur dort gelesen, wo Sie sie auf dem Datenspeicher selbst lesen dürfen: mit einer auf einige Beschriftungen beschränkten Berechtigung bei den Datenspeichern, die eine davon tragen; mit dem Geltungsbereich „Eigene" bei den Datenspeichern, die Ihnen oder Ihren Teams gehören; und nie bei einem Datenspeicher mit einer Beschriftung, die eine Sperre wegnimmt. Dasselbe gilt für jedes solche Detail, etwa die Zahlen eines Scans bei den Befunden, die er geprüft hat, die ID eines Cloud-Kontos bei seinen Datenspeichern und den Status einer Playbook-Ausführung bei den Sperren, die sie gesetzt hat, den Sie nur lesen, wenn Sie den Sicherheitsfall lesen dürfen, für den sie lief. Anderswo bleibt das Detail leer und wird nie als etwas angezeigt, das es nicht ist. Das Filtern einer Liste nach einem solchen Detail, etwa von Tabellen nach dem Risikowert ihres Datenspeichers, findet nur die Ressourcen, bei denen Sie es lesen dürfen, und das Sortieren danach wird abgelehnt, solange die Liste eine enthält, bei der Sie es nicht dürfen.

**Das Dashboard sperrt, was Ihre Berechtigung nicht erreicht, und sagt, warum.** Bei einer Ressource außerhalb ihrer Reichweite sind **Bearbeiten** und **Löschen** gesperrt, mit dem Hinweis, auf welche Beschriftungen Ihre Berechtigung beschränkt ist, dass sie auf die Ressourcen beschränkt ist, die Ihnen oder Ihren Teams gehören, oder beides. Ebenso gesperrt ist, was zur Ressource gehört, etwa ihre Eigentümer: Bei einem Monitor außerhalb Ihrer Beschriftungen oder bei einem, der weder Ihnen noch Ihren Teams gehört, wenn Ihre Berechtigung den Geltungsbereich „Eigene" hat, ist **Eigentümer hinzufügen** gesperrt, und Eigentümer lassen sich nicht entfernen. Was zu einem Monitor gehört, aber auch eine andere Ressource mit eigenen Beschriftungen nennt, etwa die Sonden, die ihn prüfen, oder die Monitore einer Statusseite, wird nach den Beschriftungen beider gesperrt: Eine auf Beschriftungen beschränkte Berechtigung erreicht es über jede der beiden, und eine Sperre mit Beschriftungen nimmt es über jede der beiden weg. So ist **Löschen** bei einer Sonde gesperrt, wenn weder der Monitor noch die Sonde eine Beschriftung trägt, auf die Ihre Berechtigung beschränkt ist, mit einem Hinweis darauf, und wenn einer der beiden eine Beschriftung trägt, die eine Sperre wegnimmt, mit dem Hinweis, welche. Über das Hinzufügen entscheidet OneUptime beim Speichern, weil die Sonde im Formular gewählt wird, und ebenso über eine Zeile, die eine Ressource nennt, die Sie nicht lesen dürfen. Um zu wissen, ob Ihnen eine Ressource gehört, fragt ihre Seite OneUptime einmal, wem sie gehört, und bietet die Schaltflächen, die von der Antwort abhängen, erst an, wenn sie eingetroffen ist; eine Liste fragt einmal für die Zeilen auf dem Bildschirm. Listen sperren jede Zeile auf dieselbe Weise, und das Löschen mehrerer Zeilen auf einmal lässt die aus, die Sie nicht löschen dürfen, und sagt, warum.

**Wer auf das ganze Projekt wirkt, braucht eine Berechtigung, die es erreicht.** **Jetzt ausführen** einer Regel wendet die Regel auf jede Ressource des Projekts an, und die Regeln eines Netzwerks für Standortzuordnung, Geräte-Labels und automatischen Import auf jedes Netzwerkgerät bzw. jeden Scan; das braucht deshalb Berechtigungen mit Geltungsbereich auf alle Ressourcen im Projekt: Eine auf Labels oder eigene Ressourcen beschränkte Berechtigung reicht nicht, und eine Sperre mit Labels auf die Ressourcen, die ein Lauf ändert, lehnt den Lauf ab, weil er auch die Ressourcen mit diesen Labels ändern würde. Eine globale Benutzerüberschreibung gilt für jede Bereitschaftsrichtlinie; sie hinzuzufügen oder zu löschen braucht deshalb ebenso die Berechtigung für Überschreibungen mit Geltungsbereich auf alle Ressourcen im Projekt, und ein Team, das auf das beschränkt ist, was ihm gehört, oder auf einige Labels, fügt Überschreibungen in diesen Bereitschaftsplänen und Richtlinien hinzu. Siehe [Wer Überschreibungen hinzufügen darf](/docs/on-call/user-overrides#wer-überschreibungen-hinzufügen-darf). Ein Feiertagskalender gehört dem ganzen Projekt; ihn oder einen Feiertag darin anzulegen, zu bearbeiten oder zu löschen braucht deshalb ebenfalls die Berechtigung für Bereitschaftspläne mit Geltungsbereich auf alle Ressourcen im Projekt, und ein Team mit engerem Geltungsbereich wählt weiterhin einen Kalender für die Ebenen seiner eigenen Bereitschaftspläne aus. Siehe [Feiertage](/docs/on-call/schedules#feiertage).

Manche Rollen sind per Definition projektweit und bieten überhaupt keinen Geltungsbereich, weil eine Eingrenzung sinnlos wäre — „Abrechnungs-Administrator, aber nur für die Abrechnung, die mir gehört" beschreibt nichts:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Eigentümer

Ein Eigentümer ist ein Benutzer oder ein Team, das einer konkreten Ressource zugeordnet ist. Die meisten Ressourcen, die etwas Betriebliches darstellen — Monitore, Vorfälle, Warnungen, Wartungsereignisse, Bereitschaftsrichtlinien, Dashboards, Services, Statusseiten, Workflows, Runbooks und SLOs — haben einen Tab **Eigentümer**.

Eigentümer erfüllen zwei Aufgaben:

1. **Benachrichtigung.** Eigentümer sind diejenigen, die OneUptime informiert, wenn mit der Ressource etwas passiert — ein Monitor fällt aus, ein Vorfall wird erstellt, ein SLO beginnt sein Fehlerbudget aufzubrauchen.
2. **Zugriff, wenn Sie es so einrichten.** Der Geltungsbereich `Owned` („Eigene") wird gegen die Eigentümerschaft aufgelöst. Ein Benutzer passt, wenn er persönlich Eigentümer ist oder wenn eines seiner Teams Eigentümer ist.

Eigentümerschaft allein gewährt nichts. Eigentümer eines Monitors zu sein erlaubt dessen Bearbeitung nur dann, wenn eines Ihrer Teams zusätzlich eine Monitor-Berechtigung hält. Eigentümerschaft grenzt Zugriff ein; sie erweitert ihn nie.

Wer eine Ressource besitzt, wird über die Ressource gelesen. Die Eigentümer eines Monitors oder einer anderen Ressource werden nur von jemandem aufgelistet, gelesen, hinzugefügt und entfernt, der diese Ressource lesen darf, und eine Berechtigung nur für Eigentümer erreicht die Eigentümer keiner Ressource, die Sie nicht lesen dürfen. Auch das Hinzufügen und Entfernen von Eigentümern hält sich an den Geltungsbereich der Berechtigung, die es erlaubt: Mit Geltungsbereich `Owned` erreicht sie nur die Ressourcen, die Ihnen oder einem Ihrer Teams bereits gehören, wie viele weitere Sie auch lesen dürfen — einen Monitor lesen zu dürfen, erlaubt Ihnen also nicht, sich zu seinem Eigentümer zu machen. Ein Eigentümer wird hinzugefügt oder entfernt, aber nie auf eine andere Ressource verschoben.

### Eigentümer von Teams

Auch ein Team hat Eigentümer: die Personen und Teams, die sich um es kümmern. Sie werden auf der Seite des Teams und in der Teamliste angezeigt und mit **Edit Team** hinzugefügt und entfernt. Die Teams **Owners** und **Admin**, die zu jedem Projekt gehören, haben keine. Um Eigentümer mehrerer Teams auf einmal hinzuzufügen oder zu entfernen, wählen Sie die Teams in der Teamliste aus und wählen **Eigentümer hinzufügen** oder **Eigentümer entfernen** unter **Massenaktionen**; **Owners** und **Admin** werden übersprungen.

Sechs Team-Berechtigungen lassen sich auf den Geltungsbereich „Eigene" beschränken: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** und **Edit Team Permissions**. Mit Geltungsbereich „Eigene" reicht jede nur so weit wie die Teams, die Ihnen oder dem Team gehören, dem sie gegeben ist, samt deren Mitgliedern, Berechtigungen, benutzerdefinierten Rollen und Compliance-Einstellungen. Wer ein Team mit **Create Team** mit Geltungsbereich „Eigene" erstellt, wird sein erster Eigentümer. Das Lesen von Teams wird nie eingegrenzt: Ein Team wird überall als Eigentümer, in der Bereitschaft und als Empfänger ausgewählt, daher sieht jeder, der Teams lesen darf, jedes Team, wer darin ist und was es darf.

Es gibt zwei Wege, Personen ihre eigenen Teams betreuen zu lassen. Machen Sie ein Team zu seinem eigenen Eigentümer, und geben Sie ihm **Invite New Members** und **Remove Team Members** mit Geltungsbereich „Eigene": Seine Mitglieder laden dann Personen in das Team ein und entfernen sie. Oder fügen Sie Personen als Eigentümer ihrer Teams hinzu, und geben Sie dem Team **Members** dieselben beiden Berechtigungen mit Geltungsbereich „Eigene": Jede Person betreut dann die Teams, die ihr gehören. Wer jemanden einlädt, gibt ihm die Berechtigungen des Teams, und weitergeben können Sie nur Berechtigungen, die Sie selbst halten: Ein Mitglied eines Teams hält dessen Berechtigungen über das Team und kann deshalb Personen dazu einladen, sofern ihm keine Sperre einen Teil dieser Berechtigungen entzieht.

**Edit Team Permissions** mit Geltungsbereich „Eigene" gibt Berechtigungen und benutzerdefinierte Rollen nur den Teams, die sie erreicht, und nimmt sie nur dort weg; wie überall können Sie nur geben, was Sie selbst halten und was Ihnen keine Sperre entzieht. Eine benutzerdefinierte Rolle selbst ändert sie nie: Eine benutzerdefinierte Rolle kann jedem Team gegeben werden, daher braucht ihre Änderung **Edit Team Permissions** für das ganze Projekt.

## Labels

Labels sind projektweite Markierungen, die Sie an Ressourcen anbringen. Sie dienen zwei Zwecken: Filtern und Gruppieren im Dashboard sowie dem Einschränken von Berechtigungen wie oben beschrieben.

Eine Label-Einschränkung ist erfüllt, wenn die Ressource **mindestens eines** der Labels der Berechtigung trägt. Eine Ressource ganz ohne Labels erfüllt keine label-eingeschränkte Berechtigung.

Ein Datensatz ohne eigene Labels, etwa eine Notiz zu einem Vorfall, eine Ankündigung einer Statusseite oder eine KI-Erkenntnis zu einem Service oder einem Host, trägt die Labels der Datensätze, zu denen er gehört oder von denen er handelt. Eine auf Labels beschränkte Berechtigung erreicht ihn, wenn einer dieser Datensätze eines ihrer Labels trägt, und eine Sperre mit Labels nimmt ihn weg, wenn einer von ihnen ein gesperrtes Label trägt – beim Lesen, Ändern und Löschen gleichermaßen. Ein Datensatz, der von keinem von ihnen handelt, etwa eine KI-Erkenntnis zum Projekt als Ganzem, gehört dem Projekt: Eine Beschränkung auf Labels grenzt ihn nicht ein, und eine Sperre mit Labels nimmt ihn nicht weg. Die Labels einer gelöschten Statusseite bleiben ihren Ankündigungen erhalten: Eine Sperre mit einem dieser Labels nimmt sie weiterhin weg, auch nachdem sie auf andere Seiten gesetzt wurden. Eine KI-Erkenntnis, die nicht sagt, wovon sie handelt, lesen nur Personen, die alle KI-Erkenntnisse lesen dürfen.

Wo Sie es finden: **Projekteinstellungen > Grundlegend > Beschriftungen**. Die Farbe eines neuen Labels ist schon gewählt, wenn sich sein Formular öffnet – eine, die die auf der Seite aufgeführten Labels noch nicht verwenden; wählen Sie eine andere, wenn Sie möchten. In OneUptime Cloud braucht das Anlegen und Ändern von Labels den Growth-Tarif.

## Telemetrie

Logs, Traces, Metriken, Ausnahmen, Profile und Session-Wiedergaben gehören zu der Ressource, die sie gesendet hat: einem Dienst, einem Host, einem Kubernetes-Cluster, einem Monitor, einer RUM-Anwendung und Ähnlichem. Eine Telemetrie-Berechtigung liest so weit, wie ihr Geltungsbereich reicht:

- **Alle Ressourcen** liest die Telemetrie aller Ressourcen im Projekt.
- **Eigene** liest die Telemetrie der Ressourcen, die Ihnen oder einem Ihrer Teams gehören, und Telemetrie, die keine Ressource nennt.
- **Labels** liest die Telemetrie der Ressourcen, die eines der Labels der Berechtigung tragen.

Eine Sperre mit Labels auf einer Telemetrie-Berechtigung lässt die Telemetrie der Ressourcen weg, die diese Labels tragen – egal, was Sie sonst haben. Das gilt überall, wo Telemetrie gelesen wird: in den Explorern mit ihren Diagrammen, Filtern und Attributlisten, in Exporten, in Session-Wiedergaben und in dem, was der KI-Assistent für Sie liest. Das gilt auch, nachdem eine Ressource gelöscht wurde, solange ihre Telemetrie aufbewahrt wird. „Eigene" und „Labels" lesen die Telemetrie einer gelöschten Ressource nicht mehr. Die Liste der Metriknamen zeigt die Metriken, die ein Dienst meldet, den Sie lesen dürfen, und die Metriken, die kein Dienst meldet, etwa Host- und Cluster-Metriken. Dürfen Sie auch die Telemetrie anderer Arten von Ressourcen lesen, etwa von Hosts oder Clustern, zeigt sie alle Metriknamen.

Das Löschen von Telemetrie bleibt bei denselben Ressourcen: Eine Löschung erreicht die Zeilen der Ressourcen, die sowohl Ihre Berechtigung zum Lesen des Signals als auch Ihre Berechtigung zum Löschen erreichen, abzüglich derer, die eine Sperre mit Labels auf einer der beiden wegnimmt, und sie erfolgt in jeweils einem Projekt.

Monitor-Logs, SLO-Verlauf, Netzwerkflüsse und Kubernetes-Kostenzuordnungen werden ebenso über den Monitor, das SLO, das Netzwerkgerät oder den Cluster gelesen, zu dem sie gehören: „Eigene" und „Labels" erreichen die Zeilen der Datensätze, die Sie lesen dürfen, und eine Sperre mit Labels lässt die Zeilen der Datensätze weg, die diese Labels tragen. Das Audit-Log und die Threat-Intelligence-Indikatoren liest projektweit, wer sie lesen darf.

## API-Schlüssel

API-Schlüssel erhalten Berechtigungen direkt am Schlüssel oder über die benutzerdefinierten Rollen, die sie haben — sie gehören keinem Team an und sind von Teamzugehörigkeiten unberührt.

- Weisen Sie dieselben granularen Berechtigungen, Rollen und benutzerdefinierten Rollen zu, die Sie einem Team geben würden.
- Schlüssel unterstützen **Sperr-Berechtigungen** und **Label-Einschränkungen** genauso wie Teams.
- Schlüssel unterstützen **keinen** Geltungsbereich „Eigene". Eigentümerschaft wird gegen einen Benutzer aufgelöst, und ein Schlüssel ist kein Benutzer — geben Sie Schlüsseln den benötigten Zugriff daher ausdrücklich. Die Berechtigung einer benutzerdefinierten Rolle mit dem Geltungsbereich „Eigene" gibt einem Schlüssel nichts.

**Einen Schlüssel anlegen** fragt nach einem Namen und seinem **Zugriff**:

| Zugriff | Was der Schlüssel tun darf |
| --- | --- |
| Projektadministrator | Alles im Projekt anlegen, ändern und löschen, seine Einstellungen eingeschlossen. Nicht die Abrechnung und nicht das Löschen des Projekts. |
| Projektmitglied | Monitore, Vorfälle, Statusseiten und die anderen Ressourcen des Projekts anlegen, ändern und löschen, wie es ein Projektmitglied kann. |
| Betrachter | Alles im Projekt lesen und nichts ändern. |
| Eine benutzerdefinierte Rolle | Alles, was die Rolle erlaubt, außer was sie auf Ressourcen beschränkt, die jemandem gehören. Aufgeführt, wenn Ihr Projekt eine hat, die Sie vergeben könnten. |
| Berechtigungen später wählen | Noch nichts. Zu Beginn ausgewählt. |

:::steps
1. Öffnen Sie **Projekteinstellungen > Erweitert > API-Schlüssel** und klicken Sie auf **API-Schlüssel erstellen**. In OneUptime Cloud brauchen API-Schlüssel den Growth-Tarif.
2. Geben Sie den **Name** des Schlüssels ein und wählen Sie seinen **Zugriff**. Die Beschreibung und das Ablaufdatum liegen unter **Weitere Felder**; ein Schlüssel läuft ein Jahr nach dem Tag seiner Erstellung ab, sofern Sie kein anderes Datum wählen, und der eingeklappte Bereich sagt das.
3. Legen Sie den Schlüssel an. OneUptime zeigt ihn einmal an, in einem Dialog: Kopieren Sie ihn dort. Danach öffnet sich seine Seite.
:::

Die gewählte Rolle wird zur ersten Berechtigung des Schlüssels, sobald der Schlüssel existiert — genau so, als hätten Sie sie auf der Seite des Schlüssels hinzugefügt. Angeboten werden nur die Rollen, die Sie selbst haben — ein Schlüssel kann nie mehr bekommen, als die Person hat, die ihn vergibt —, und wer Schlüssel anlegen, aber nicht ändern darf, was sie tun dürfen, wird gar nicht gefragt.

Auf der Seite eines Schlüssels zeigt **Benutzerdefinierte Rollen** unter **Weitere Einstellungen** die benutzerdefinierten Rollen des Schlüssels, sobald Ihr Projekt eine hat, und **Benutzerdefinierte Rolle hinzufügen** gibt ihm eine weitere. **Rolle hinzufügen** fügt eine Rolle aus derselben Liste hinzu, die der Tab Berechtigungen eines Teams anbietet, und **Berechtigung hinzufügen** (im Menü **⋯** der Karte) fügt eine einzelne granulare Berechtigung hinzu. **Berechtigungen blockieren** liegen unter **Weitere Einstellungen** unten auf der Seite, deren eingeklappte Überschrift zeigt, wie viele der Schlüssel hat.

> [!TIP]
> Geben Sie jeder Integration einen eigenen Schlüssel mit dem engstmöglichen Berechtigungssatz, damit Sie einen widerrufen können, ohne die anderen zu stören.

## Wie OneUptime entscheidet, ob eine Anfrage erlaubt ist

Für einen angemeldeten Benutzer, der Reihe nach:

```mermaid title="Wie über eine Anfrage entschieden wird"
flowchart TB
    Request["Eine Anfrage"]
    Teams["Ihre Teams in diesem Projekt<br/>(nur angenommene Einladungen)"]
    Block{"Eine Sperre ohne Labels<br/>auf diese Operation?"}
    Allow{"Eine Berechtigung,<br/>die sie erlaubt?"}
    Scope["Auf ihren Geltungsbereich eingrenzen:<br/>Alle, Eigene oder Labels"]
    LabelBlocks["Die Datensätze weglassen,<br/>die eine Sperre mit Labels wegnimmt"]
    Read["Änderungen und Löschungen auf das<br/>beschränken, was Sie lesen dürfen"]
    Refused["Abgelehnt"]
    Allowed["Erlaubt, für die<br/>übrigen Datensätze"]
    Request --> Teams --> Block
    Block -->|"ja"| Refused
    Block -->|"nein"| Allow
    Allow -->|"nein"| Refused
    Allow -->|"ja"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Die Teams ermitteln, denen der Benutzer in diesem Projekt angehört — nur angenommene Einladungen zählen. Eine Anfrage erreicht nur die Datensätze dieses Projekts: Ein Datensatz eines anderen Projekts, ob über seine ID oder in einem Filter genannt, wird behandelt, als gäbe es ihn nicht.
2. Alle Berechtigungszeilen dieser Teams sammeln — erlauben und sperren, jeweils mit Labels und Geltungsbereich.
3. Zuerst die Sperrliste prüfen. Eine Sperre ohne Labels auf irgendeiner Berechtigung, die die Zieltabelle für diese Operation akzeptiert, weist die Anfrage sofort ab – gleich, in welchem Team sie gesetzt ist.
4. Die Erlaubt-Liste prüfen. Die Anfrage braucht mindestens eine Berechtigung, die die Zieltabelle für diese Operation akzeptiert. Bei einer operativen Ressource – einem Monitor, einem Vorfall, einem Dashboard und Ähnlichem – zählt auch die passende **All Operational Resources**-Berechtigung (Create, Read, Edit oder Delete), sofern sie nicht selbst gesperrt ist.
5. Geltungsbereich anwenden. „Eigene" grenzt die Abfrage auf eigene Ressourcen ein, „Labels" auf passende Labels. Gibt es für dieselbe Operation eine breitere Zuweisung, gewinnt die breitere. Eine Zuweisung mit „Eigene" und eine mit „Labels" für dieselbe Operation, etwa auf zwei Teams, erreichen ihre Ressourcen zusammen: die Ressourcen, die eines der Labels tragen, und die Ressourcen, die Sie oder das Team der Zuweisung mit „Eigene" besitzen. Ein Datensatz ohne eigene Labels, etwa eine Notiz zu einem Vorfall, passt zu einer Zuweisung mit „Labels", wenn einer der Datensätze, zu denen er gehört, eines ihrer Labels trägt. Datensätze, die über einen solchen Datensatz gelesen werden, folgen ihm: Die Notizen eines Sicherheitsfalls werden erreicht, wenn der Vorfall, den der Fall nennt, eines der Labels der Zuweisung trägt. Eine auf Labels beschränkte **All Operational Resources**-Berechtigung grenzt genauso ein: Sie erreicht die operativen Ressourcen, die eines ihrer Labels tragen, wie es die eigene Berechtigung der Ressource mit denselben Labels täte. Ein Anlegen wird genauso eingegrenzt: Eine auf Labels beschränkte Berechtigung zum Anlegen von Statusseiten legt nur Statusseiten an, die eines ihrer Labels tragen, und eine auf Labels beschränkte Berechtigung zum Anlegen von Notizen zu Vorfällen fügt Notizen nur Vorfällen hinzu, die eines davon tragen, es sei denn, eine andere Berechtigung für das Anlegen erreicht das ganze Projekt; ein Anlegen außerhalb davon wird mit einer Meldung abgelehnt, die die erlaubten Labels nennt. Eine auf „Eigene" beschränkte Berechtigung zum Anlegen legt eine Ressource mit eigenen Eigentümern, etwa einen Monitor oder eine Statusseite, nur für eine Person an, die dann ihr Eigentümer wird, und eine Notiz nur zu einem Vorfall, dessen Eigentümer Sie oder eines Ihrer Teams sind. Eine Änderung der Labels, die ein Datensatz trägt, wird genauso eingegrenzt: Mit einer auf Labels beschränkten Berechtigung zum Ändern behält der Datensatz mindestens eines davon, es sei denn, eine andere Berechtigung zum Ändern erreicht das ganze Projekt; eine Änderung, die das letzte davon entfernt, wird mit einer Meldung abgelehnt, die die erlaubten Labels nennt. Erreicht Ihre Berechtigung zum Anlegen einer Art von Datensätzen nur, was Ihnen gehört, werden Sie zum Eigentümer dessen, was Sie anlegen, bevor irgendetwas anderes damit geschieht; gelingt das nicht, wird das Anlegen abgelehnt, und nichts bleibt zurück. Ein privater Vorfall, eine private Warnung oder eine private Episode wird weiter eingegrenzt: Nur die Berechtigungen der Teams, denen der Datensatz gehört, erreichen ihn, neben jeder Berechtigung einer Person, die als sein Eigentümer genannt ist. Siehe [Private Vorfälle, Warnungen und Episoden](/docs/permissions/index#private-vorfälle-warnungen-und-episoden).
6. Label-Sperren anwenden. Eine Sperre mit Labels weist die Anfrage ab, wenn die Zielressource eines davon trägt. Eine Sperre mit Labels auf einer **All Operational Resources**-Berechtigung nimmt die Ressourcen mit diesen Labels aus dem heraus, was diese Berechtigung gewährt. Hat ein Datensatz keine eigenen Labels, etwa eine Notiz zu einem Vorfall oder eine Ankündigung einer Statusseite, lässt eine Sperre mit Labels ihn beim Lesen, Ändern und Löschen weg, wenn ein Datensatz, zu dem er gehört, eines dieser Labels trägt. Eine Liste mit Datensätzen aus all Ihren Projekten zugleich, etwa die Vorfälle auf Ihrer Startseite, grenzt die Datensätze jedes Projekts mit Ihren Sperren und Zuweisungen in diesem Projekt ein. Eine Sperre mit Labels auf einer Berechtigung zum Anlegen weist einen neuen Datensatz ab, der eines ihrer Labels trägt oder, wenn er keine eigenen Labels hat, zu einem Datensatz gehört, der eines davon trägt. Eine Sperre mit Labels auf einer Berechtigung zum Ändern hindert Sie daran, einem Datensatz eines ihrer Labels zu geben oder, wenn er keine eigenen Labels hat, ihn auf einen Datensatz zu richten, der eines davon trägt.
7. Änderungen und Löschungen auf das beschränken, was Sie lesen dürfen. Eine Änderung oder Löschung wird durch Ihre Leseberechtigungen ebenso eingegrenzt wie durch die Berechtigung für die Änderung: Einen Datensatz, den Sie nicht lesen dürfen — außerhalb Ihrer Labels oder Eigentümer, oder mit einem Label, das eine Sperre auf das Lesen wegnimmt —, dürfen Sie auch nicht ändern oder löschen, und eine Sperre ohne Labels auf das Lesen einer Art von Datensätzen nimmt auch das Ändern und Löschen weg. Ein Datensatz, der über einen anderen gelesen wird, etwa eine Notiz zu einem Vorfall oder eine Ankündigung einer Statusseite, wird nur über einen Datensatz erreicht, den Sie lesen dürfen: Ohne Berechtigung zum Lesen von Vorfällen erreicht eine Berechtigung für Notizen keine Notiz, eine Sperre mit Labels auf das Lesen von Vorfällen lässt die Notizen der Vorfälle weg, die diese Labels tragen, und ist Ihre Berechtigung zum Lesen von Vorfällen auf „Eigene" beschränkt, erreicht eine Berechtigung für Notizen nur die Notizen der Vorfälle, deren Eigentümer Sie oder eines Ihrer Teams sind. Ein solcher Datensatz wird auch nur unter einem Datensatz angelegt, den Sie lesen dürfen: eine Notiz nur zu einem Vorfall, den Sie lesen dürfen, und eine Ankündigung nur auf Statusseiten, die Sie lesen dürfen, und zwar auf jeder davon; nennen Sie einen Datensatz, den Sie nicht lesen dürfen, wird das abgelehnt, als gäbe es ihn nicht. Mit einer auf „Eigene" beschränkten Berechtigung kommt eine Ankündigung nur auf Statusseiten, von denen jede Ihnen oder einem Ihrer Teams gehört. Mit einer solchen Berechtigung muss bei einer Verbindung zwischen zwei Netzwerkgeräten oder zwei Standorten mindestens ein Ende Ihnen oder einem Ihrer Teams gehören. Eine Änderung folgt derselben Regel: Ein Datensatz, der unter einen anderen verschoben wird, etwa eine Ankündigung, die auf eine andere Statusseite kommt, kommt nur unter einen Datensatz, den Sie lesen dürfen, und das, worunter er schon steht, bleibt, wie es ist. Die Datensätze, die ein Anlegen oder eine Änderung auflistet, etwa die Monitore eines Vorfalls oder die Services einer Warnung, richten sich nach Ihrer Berechtigung, sie zu lesen, wenn Sie eine haben, und in jedem Fall nach einer Sperre mit Labels auf ihr Lesen: Ein Datensatz außerhalb davon wird abgelehnt, als gäbe es ihn nicht, während einer, den der Datensatz schon auflistet, bleibt. Der eine Datensatz, den ein Anlegen oder eine Änderung in einem eigenen Feld nennt, etwa der Monitor einer Warnung oder der Monitor, den eine Statusseite zeigt, folgt derselben Regel, ebenso die Datensätze, die eine Vorlage einträgt, etwa die Monitore und Statusseiten, die eine Vorfallvorlage einem daraus gemeldeten Vorfall hinzufügt; die globalen Sonden und KI-Agenten von OneUptime bleiben für jedes Projekt offen. Eine Änderung oder Löschung eines einzelnen, über seine ID genannten Datensatzes, die nichts erreicht, wird beantwortet, als gäbe es den Datensatz nicht (`404`), wenn Sie ihn nicht lesen dürfen, und abgelehnt, wenn Sie ihn lesen, aber nicht ändern dürfen. Das Lesen eines einzelnen Datensatzes über seine ID wird ebenso mit `404` beantwortet, wenn der Datensatz nicht existiert oder Sie ihn nicht lesen dürfen.

Jedes Feld eines Datensatzes wird mit der eigenen Leseberechtigung des Datensatzes gelesen: Eine Berechtigung für eine andere Art von Datensatz öffnet es nie. Manche Felder sind bewusst enger. Geheimnisse lesen nur Personen, die den Datensatz bearbeiten oder verwalten dürfen, zu dem sie gehören – etwa die Schlüssel eines Monitors für eingehende Anfragen und eingehende E-Mails und sein Server-Agent-Schlüssel oder die Webhook- und E-Mail-Schlüssel eines Workflows. Die Aufzeichnung einer Session-Wiedergabe anzusehen braucht **Watch Session Replays**, nicht nur **List Session Replays**. Telemetrie wird Signal für Signal gelesen: **Read Logs** liest Logs, **Read Traces** liest Traces und **Read Metrics** liest Metriken, Metrikdiagramme eingeschlossen.

Felder folgen derselben Regel. Eine Sperre ohne Labels auf der Berechtigung eines Feldes entzieht das Feld, und bei einer operativen Ressource öffnet die passende **All Operational Resources**-Berechtigung jedes Feld, das alle öffnen dürfen, die den Datensatz lesen oder ändern dürfen – nicht aber ein bewusst engeres Feld wie einen geheimen Schlüssel.

Eine Einstellung, die Zugangsdaten enthält, nennt nur, wer sie lesen darf. Ein Anlegen oder eine Änderung nennt einen SMTP-Server, einen Anruf- und SMS-Anbieter, SNMP-Zugangsdaten, eine Videoanruf-Verbindung, einen API-Schlüssel oder einen externen MCP-Server – etwa den SMTP-Server, über den eine Statusseite E-Mails sendet – nur, wenn Sie diese Art von Einstellung lesen dürfen; eine, die Sie nicht lesen dürfen, wird abgelehnt, als gäbe es sie nicht, während ein Datensatz die behält, die er bereits nennt. Bei einem Anruf- und SMS-Anbieter nach Nummern zum Kauf zu suchen oder die Nummern aufzulisten, die er besitzt, braucht dieselbe Leseberechtigung. Ein Workflow-Schritt handelt als Projektadministrator, bekommt aber nie die Leseberechtigung für eine Einstellung mit Zugangsdaten geliehen: Er nennt keine davon; das muss eine Person tun, die sie lesen darf.

Dieselbe Regel entscheidet über alles andere, was fragt, ob Sie eine Berechtigung halten: Aktionen, die kein einfaches Lesen oder Schreiben sind – etwa SMS-, Anruf- oder KI-Guthaben aufladen, eine Rechnung bezahlen oder eine Benachrichtigungsregel testen – und die Schaltflächen, die OneUptime anzeigt. Eine Schaltfläche, die Sie nicht verwenden dürfen, wird gesperrt angezeigt und sagt, warum; ist eine Sperre in einem Ihrer Teams der Grund, nennt sie die gesperrte Berechtigung.

Live-Aktualisierungen folgen derselben Regel. Wird ein Datensatz angelegt, geändert oder gelöscht, benachrichtigt OneUptime die geöffneten Seiten der Personen, die diesen Datensatz lesen dürfen, und sonst niemanden. Was einschränkt, was Sie lesen dürfen, schränkt auch Ihre Live-Aktualisierungen ein: Labels, Eigentümer, eine Sperre mit Labels, ein privater Vorfall oder die KI-Unterhaltung einer anderen Person. Wenn eine Änderung Ihnen einen Datensatz entzieht, etwa weil er privat gemacht wird, werden Ihre geöffneten Seiten ebenfalls benachrichtigt, damit sie ihn nicht mehr anzeigen. Eine Änderung Ihrer Berechtigungen, eine Sperre oder der Verlust der Master-Admin-Rechte erreicht Ihre geöffneten Seiten sofort.

Live-Aktualisierungen enden auch mit der Anmeldung, die sie gestartet hat. Wenn Sie sich abmelden, Ihr Passwort ändern oder gesperrt werden, enden die Live-Aktualisierungen Ihrer geöffneten Seiten sofort. Eine geöffnete Seite erneuert ihre Anmeldung alle 15 Minuten und setzt ihre Live-Aktualisierungen danach fort; lässt sich die Anmeldung nicht erneuern, führt sie Sie zur Anmeldeseite. Ein Projekt, das SSO verlangt, schickt Live-Aktualisierungen nur an Seiten, die mit SSO angemeldet sind, wie bei allem anderen auch.

Jeder angemeldete Benutzer hält zusätzlich einen kleinen Satz automatischer Berechtigungen, die etwa das Lesen des eigenen Profils und der eigenen Benachrichtigungsregeln abdecken. Das sind keine Admin-Berechtigungen und sie geben keinen Zugriff auf fremde Daten.

Aufgelöste Berechtigungen werden pro Benutzer und Projekt zwischengespeichert und aktualisiert, wenn sich Teamzugehörigkeit oder Teamberechtigungen ändern. Sieht ein Benutzer eine Änderung nicht sofort, lassen Sie ihn neu laden.

### Private Vorfälle, Warnungen und Episoden

Ein Vorfall, eine Warnung oder eine Episode, die als privat markiert ist, ist nur für ihre Eigentümer sichtbar — die als Eigentümer genannten Personen und die Mitglieder der Eigentümer-Teams, die ihre Einladung angenommen haben — sowie für die Projektinhaber und Projektadministratoren.

Ein solcher Datensatz wird nur mit den Berechtigungen der Teams geändert, denen er gehört, und mit denen der Personen, die als seine Eigentümer genannt sind. Wer als Eigentümer genannt ist, handelt an ihm mit jeder Berechtigung, die er hält. Alle anderen handeln an ihm nur mit den Berechtigungen ihrer Teams, denen er gehört, jede mit ihrem eigenen Geltungsbereich und ihren Labels: Die Berechtigung eines anderen Teams erreicht keinen privaten Datensatz, der diesem Team nicht gehört. Das gilt für alles, was mit dem Datensatz und dem, was zu ihm gehört, geschieht — ihn bearbeiten, seinen Status ändern, seine Notizen, Eigentümer, Rollen, Labels, verknüpften Warnungen, Episodenmitglieder und Anrufe, und ihn löschen —, ob über das Dashboard, die API, Massenaktionen, Slack, Microsoft Teams oder OneUptime AI. Die Projektinhaber und Projektadministratoren ändern jeden privaten Datensatz, ein API-Schlüssel nur mit `ProjectOwner` oder `ProjectAdmin`.

| Jemand in Team 1 und Team 2 | Ein privater Vorfall, der Team 2 gehört | Ein öffentlicher Vorfall, der Team 2 gehört |
| --- | --- | --- |
| Team 1 hat `ProjectMember`, Team 2 hat `Viewer` | Sieht ihn an und ändert nichts | Ändert ihn über Team 1 |
| Team 1 hat `IncidentMember` mit Geltungsbereich „Eigene", Team 2 hat `Viewer` | Sieht ihn an und ändert nichts | Sieht ihn an und ändert nichts |
| Team 2 hat zusätzlich `IncidentMember` | Ändert ihn über Team 2 | Ändert ihn über jedes der beiden Teams |

Ein Team, dem private Datensätze gehören, das aber keine Berechtigungen hat — eines, das nur Personen gruppiert —, lässt seine Mitglieder sie sehen und keinen davon ändern. Auf der Seite eines privaten Datensatzes ist eine Änderung, die die Teams der Person, denen er gehört, nicht vornehmen dürfen, gesperrt und sagt, warum. Damit die Person sie vornehmen kann, geben Sie einem Team, dem er gehört, die Berechtigung, machen Sie ein Team mit der Berechtigung zum Eigentümer oder machen Sie die Person zum Eigentümer.

Was mit Bezug auf einen privaten Datensatz getan wird, folgt derselben Regel: jemanden zu ihm anzupiepen (**Bereitschaftsdienst-Richtlinie ausführen**, **Jetzt alarmieren** und das Anpiepen aus Slack, Microsoft Teams, Mattermost oder OneUptime AI), ein Runbook für ihn zu starten oder diesen Lauf weiterzuführen, und eine Korrektur, die OneUptime AI für ihn vorgeschlagen hat, zu genehmigen, im Probelauf zu prüfen oder zu verwerfen. Jedes davon braucht seine eigene Berechtigung, etwa Bereitschaftsrichtlinien auszulösen oder Runbook-Ausführungen zu starten, und bei einem privaten Datensatz leihen sie nur die Teams, denen er gehört, neben den Personen, die als seine Eigentümer genannt sind. Alle anderen werden mit dem Grund abgelehnt, und nichts wird angepiept, ausgeführt oder geändert.

Was mit Bezug auf einen privaten Datensatz getan und gesendet wird, lesen nur die, die den Datensatz lesen dürfen: seine Läufe von Bereitschaftsrichtlinien, seine Runbook-Läufe, die für ihn vorgeschlagenen Korrekturen und die Protokolle der E-Mails, SMS, Anrufe, Push-Benachrichtigungen, Chatnachrichten, Webhooks und KI-Anfragen, die OneUptime zu ihm gesendet hat. Die Personen, die zu ihm angepiept werden, sehen ihre Benachrichtigung weiterhin.

Wird ein privater Datensatz gelöscht, wird all das mit ihm gelöscht, wie auch immer er gelöscht wird: einzeln oder viele auf einmal, im Dashboard, über die API, Terraform oder MCP, durch die Aufbewahrung gelöster Datensätze oder mit seinem Projekt. Runbook-Läufe und Korrekturen werden mit dem Vorfall oder der Warnung gelöscht, mit dem bzw. der sie verknüpft sind, ob privat oder nicht.

Die Befehle, die ein Runner für einen Runbook-Lauf oder eine Korrektur ausgeführt hat, samt ihrer Ausgabe, lesen nur die, die den Lauf oder die Korrektur lesen dürfen. Sie werden mit dem Lauf gelöscht. Die Befehle einer gelöschten Korrektur bleiben als Nachweis dessen erhalten, was auf Ihrer Infrastruktur ausgeführt wurde, und nur Projektinhaber und Projektadministratoren lesen sie. Die Befehle, die OneUptime AI für seine eigene Arbeit ausgeführt hat, folgen dieser Arbeit. Die eines Chats, in KI fragen oder in der KI-Unterhaltung eines Vorfalls oder einer Warnung, liest nur die Person, die gefragt hat, nicht Projektinhaber oder Projektadministratoren, und niemand mehr, sobald der Chat gelöscht ist. Die einer Untersuchung lesen die, die den untersuchten Vorfall oder die untersuchte Warnung lesen dürfen, und, sobald dieser Datensatz gelöscht ist, nur Projektinhaber und Projektadministratoren. Ein API-Schlüssel liest die Befehle keines Chats.

Auch die Arbeit von OneUptime AI an Ihrem Code folgt einem privaten Vorfall oder einer privaten Warnung. Die Code-Aufgaben, die aus seiner Untersuchung oder aus einer seiner Korrekturen gestartet wurden, die Antworten darauf und die Pull Requests, die sie eröffnet haben, lesen nur die, die den Datensatz lesen dürfen, in den Listen, Filtern, Suchen und Zählungen von Code wie auf der Seite einer Aufgabe selbst, und, sobald der Datensatz gelöscht ist, nur Projektinhaber und Projektadministratoren. Einen Pull Request aus einem privaten Datensatz zu eröffnen, mit **Korrektur-Pull-Request öffnen**, mit **Pull Request für den Code eröffnen** unter einer seiner Korrekturen oder für eine der Maßnahmen seines Postmortems, braucht, was das Genehmigen seiner Korrekturen braucht, über die Teams, denen er gehört, neben den Personen, die als seine Eigentümer genannt sind. Alle anderen werden mit dem Grund abgelehnt, und auf der Seite des Datensatzes sind diese Schaltflächen gesperrt und sagen, warum. Jeder mit Zugriff auf das Repository liest den Pull Request, daher sagt einer zu einem privaten Datensatz, was die Änderung tut, und nichts über den Datensatz, weder seinen Titel noch die Analyse der Untersuchung. Ein Runner von vor dieser Änderung erhält eine solche Korrektur nicht, und die Aufgabe schlägt mit dem Hinweis fehl, den Runner zu aktualisieren.

Auch die Arbeit, die einen privaten Vorfall oder eine private Warnung nur enthält, folgt dem Datensatz: eine Code-Aufgabe, deren Anfrage oder eine Antwort darin den Datensatz als Kontext enthält, die Aufgabe einer Maßnahme aus einem Postmortem und ein Pull Request, den OneUptime AI aus der KI-Unterhaltung des Datensatzes oder aus KI fragen zu ihm eröffnet hat. Jede davon lesen nur die, die jeden Datensatz lesen dürfen, den sie enthält, und, sobald einer davon gelöscht ist, nur Projektinhaber und Projektadministratoren. Die Anfrage für die Maßnahme eines privaten Vorfalls nennt den Vorfall nur mit seiner Nummer und bittet OneUptime AI, ihn aus dem Pull Request herauszuhalten.

Was OneUptime AI gespeichert hat oder wozu eine Antwort später einen privaten Datensatz hinzugefügt hat, folgt dem Datensatz, wie er jetzt ist:

- Die Produktionsprüfung eines Pull Requests zeigt, zählt und nennt nur die Vorfälle, die Sie jetzt lesen dürfen. Die Punkte von OneUptime AI zu den anderen werden weggelassen. Der Kommentar, der schon im Pull Request steht, bleibt, wie er war.
- Ein Pull Request, den OneUptime AI aus einem Chat eröffnet, enthält auch die Vorfälle und Warnungen, die der Chat einzeln geöffnet hat, und die aus einer Liste, deren Titel der Pull Request zitiert.
- Die Korrektur einer Ausnahme, der Korrektur-Pull-Request einer Untersuchung, die Performance-Korrektur eines Traces, der Pull Request einer Korrektur für den Code und die laufende Korrektur eines KI-Insights oder einer Funktion in Profile sagen, dass eine Aufgabe ausgeblendet ist, wenn sie einen privaten Vorfall oder eine private Warnung enthält, die Sie nicht öffnen können. Sie zeigen weder ihren Fortschritt noch ihren Pull Request.

Ein Datensatz, der einen privaten nennt, ohne zu ihm zu gehören, etwa ein Data-Security-Problem, ein Sicherheitsfall, eine Formulareinsendung, eine Sitzungsaufzeichnung oder eine öffentliche Warnung oder ein öffentlicher Vorfall in einer privaten Episode, wird wie bisher gelesen. Titel und andere Felder des privaten Datensatzes sehen dort nur die, die ihn lesen dürfen: Für alle anderen findet ihn ein Filter danach nicht, und eine Liste, die ihn nennt, lässt sich nicht danach sortieren.

Workflows handeln nicht an privaten Datensätzen. Die Schritte eines Workflows handeln als Projektadministrator, bekommen dessen Sicht auf private Vorfälle, Warnungen und Episoden aber nie geliehen: Sie finden keinen, ändern keinen und fügen keinem etwas hinzu, und ein Workflow startet nicht bei einem solchen Datensatz oder bei etwas, das zu ihm gehört. Siehe [Was Workflow-Schritte dürfen](/docs/workflows/configuration#was-workflow-schritte-dürfen).

### Regeln, die Teams gehören

Eine Bereitschaftsregel für Vorfälle oder Warnungen, eine Bereitschaftsregel für Episoden, eine Eigentümerregel für Vorfälle und eine Benachrichtigungsregel für Slack oder Microsoft Teams können Teams gehören. Eine Regel, die keinem Team gehört, gehört dem Projekt: Alle, deren Berechtigungen das Ändern von Regeln dieser Art erlauben, können sie ändern. Eine Regel, die Teams gehört, wird nur mit den Berechtigungen der Teams, denen sie gehört, sowie von den Projektinhabern und Projektadministratoren geändert und gelöscht. Alle, die Regeln lesen dürfen, lesen sie weiterhin und sehen, welchen Teams sie gehört.

Wählen Sie die Teams im Formular der Regel in **Zuständige Teams** unter **Weitere Felder** aus. Dafür ist die Teams-Berechtigung der jeweiligen Regelart nötig, etwa `CreateIncidentOnCallRuleOwningTeam`, die Projektinhaber und Projektadministratoren haben. Teams einer Regel hinzuzufügen oder zu entfernen ändert die Regel; sobald Teams eine Regel gehört, ändern nur diese Teams sowie Projektinhaber und Projektadministratoren, wem sie gehört. In einer Regelliste ist eine Regel, die nur anderen Teams gehört, für Sie schreibgeschützt: Ihre Aktionen zum Bearbeiten und Löschen sind gesperrt und nennen die Teams, denen sie gehört.

Die Berechtigung eines Teams reicht bis zu den Regeln, die diesem Team gehören. Wer in zwei Teams ist, von denen eines Bereitschaftsregeln bearbeiten und das andere sie nur lesen darf, bearbeitet jede Regel, die keinem Team gehört, sowie die Regeln des ersten Teams und liest die Regeln, die nur dem zweiten Team gehören, nur. Ein API-Schlüssel ändert eine Regel, die Teams gehört, nur mit `ProjectOwner` oder `ProjectAdmin`; ein Workflow-Schritt handelt als Projektadministrator. Über die API und Terraform sind die zuständigen Teams einer Regel eigene Datensätze, etwa `oneuptime_incident_on_call_rule_owning_team`.

## Rezepte

**Ein Team, das nur zuschaut.** Legen Sie das Team mit **Betrachter** unter **Zugriff** an. Nur für einige Bereiche wählen Sie **Berechtigungen später wählen** und fügen die bereichsbezogenen `*Viewer`-Rollen hinzu, die es sehen soll.

**Bereitschaftsingenieure, die ihre eigenen Dienste betreuen.** Geben Sie dem Team `MonitorAdmin`, `IncidentMember` und `OnCallMember` mit Geltungsbereich **Eigene** und tragen Sie das Team als Eigentümer der Monitore, Bereitschaftsrichtlinien und Bereitschaftspläne ein, die es betreibt. Was seine Personen mit diesen Berechtigungen anlegen, gehört ihnen bereits.

**Externe von der Produktion fernhalten.** Geben Sie dem Team die nötigen Rollen im Geltungsbereich **Alle** und fügen Sie dann eine **Sperr-Berechtigung** (unter **Weitere Einstellungen** auf der Seite Berechtigungen des Teams) für die sensiblen Fähigkeiten hinzu, eingeschränkt auf das Label `Production`.

**Eine CI-Pipeline, die nur Deployments meldet.** Legen Sie einen API-Schlüssel mit **Berechtigungen später wählen** an und fügen Sie dann auf seiner Seite genau die granularen Berechtigungen hinzu, die sie braucht — keine Rollen.

**Jemand, der die Abrechnung nicht ändern und keine Rechnungen sehen soll.** Geben Sie ihm `ProjectMember`, nicht `ProjectAdmin`: Ein Projektadministrator kann Tarif, Zahlungsmethoden und Guthaben nicht ändern, liest Rechnungen aber und lädt sie herunter. Wer die Abrechnungsseiten nur lesen soll, bekommt `BillingViewer`.

Wenn der Zugriff nicht so ist wie erwartet:

:::details Jemand kann etwas nicht sehen oder ändern, was er sollte
Prüfen Sie, ob er die Einladung angenommen hat: Ein ausstehendes Teammitglied hat keine Berechtigungen. Öffnen Sie dann jedes seiner Teams: Eine Sperre ohne Labels in irgendeinem Team entzieht die Fähigkeit, und ein Geltungsbereich **Eigene** oder mit Labels erreicht nur eigene oder gelabelte Ressourcen. Eine gesperrte Schaltfläche nennt die Berechtigung, die sie braucht, oder die Sperre, die sie verweigert. Bei einem privaten Vorfall, einer privaten Warnung oder einer privaten Episode zählen nur die Berechtigungen der Teams, denen der Datensatz gehört, und die der Personen, die als seine Eigentümer genannt sind: siehe [Private Vorfälle, Warnungen und Episoden](/docs/permissions/index#private-vorfälle-warnungen-und-episoden).
:::

:::details Jemand darf mehr als erwartet
Sein Zugriff ist die Vereinigung aller Teams, in denen er ist; suchen Sie also in jedem Team nach einer Erlaubnis, auch in **Admin** und **Owners**. Um eine Fähigkeit wegzunehmen, egal was seine Teams erlauben, fügen Sie in einem seiner Teams eine Sperr-Berechtigung hinzu.
:::

## Nächste Schritte

:::cards
- [Berechtigungsreferenz](/docs/permissions/reference): Jede Rolle und jede granulare Berechtigung, erzeugt aus dem OneUptime-Quellcode.
- [SSO](/docs/identity/sso): Personen mit Ihrem Identity Provider anmelden lassen.
- [SCIM](/docs/identity/scim): Benutzer und Teamzugehörigkeiten von Ihrem Identity Provider anlegen lassen.
- [API-Referenz](/docs/api-reference/api-reference): Die API mit einem API-Schlüssel und seinen Berechtigungen aufrufen.
:::
