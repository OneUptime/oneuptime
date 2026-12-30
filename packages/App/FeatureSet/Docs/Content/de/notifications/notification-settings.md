# Benachrichtigungseinstellungen

Benachrichtigungseinstellungen entscheiden, welche Neuigkeiten Sie erreichen, zu den Datensätzen, die Ihnen gehören, etwa einem Vorfall, einer Überwachung oder einer Statusseite, und zu Ihren eigenen Bereitschaftsschichten, und über welche Kanäle. Sie alarmieren Sie nie: Alarmieren ist die Aufgabe Ihrer Bereitschaftsregeln. Sie legen sie unter **Benutzereinstellungen → Benachrichtigungseinstellungen** fest, mit einem Schalter pro Ereignis und Kanal.

:::cards
- [So funktionieren die Einstellungen](#so-funktionieren-die-einstellungen): Ein Schalter pro Ereignis und Kanal, gesendet an jede verifizierte Methode.
- [Eine Einstellung ändern](#eine-einstellung-ändern): Drei Klicks, sofort gespeichert.
- [Was für ein neues Mitglied eingeschaltet ist](#was-für-ein-neues-mitglied-eingeschaltet-ist): Die Voreinstellungen, Tab für Tab.
- [Weniger E-Mails](#weniger-e-mails): Schübe zusammenfassen oder die Routine-E-Mails weglassen.
:::

## So funktionieren die Einstellungen

```mermaid title="Eine Neuigkeit zu einem Datensatz, der Ihnen gehört, und wohin sie geht"
flowchart TB
    event["Eine Neuigkeit, etwa eine<br/>Notiz zu Ihrem Vorfall"] --> setting["Ihre Einstellung<br/>für dieses Ereignis"]
    setting -->|"E-Mail an"| emails["Jede verifizierte<br/>E-Mail-Adresse"]
    setting -->|"alles aus"| nothing["Nichts wird gesendet"]
```

- Jede Zeile ist ein Ereignis und jede Spalte ein Kanal: E-Mail, SMS, Anruf, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost und Webhook. Slack, Microsoft Teams und Mattermost sind nur dann Spalten, wenn das Projekt sie verbunden hat. Ein Kanal, den Sie noch nicht eingerichtet haben, ist keine Spalte: Er steht oberhalb der Tabs unter **Noch nicht eingerichtete Kanäle**, als Link zum Einrichten.
- WhatsApp stellt nur Nachrichten zu, die Meta genehmigt hat, und OneUptime hat solche für Neuigkeiten zu Vorfällen, Warnungen, Episoden, Monitoren, Sonden, KI-Agenten, Statusseiten, Wartungsereignissen und den meisten Bereitschaftsschichten. Andere Neuigkeiten, etwa der Status eines SLO, ein verpasster Anruf, ein Sicherheitsfall oder dass Sie Eigentümer eines Dienstes wurden, haben keinen WhatsApp-Schalter, und ihre Karte sagt, dass WhatsApp nicht verfügbar ist. Sie erreichen Sie über Ihre anderen Kanäle.
- Ein eingeschalteter Kanal sendet an jede verifizierte Methode, die Sie darauf in diesem Projekt haben, nicht nur an eine.
- Ein eingeschalteter Kanal ohne verifizierte Methode dahinter sendet nichts. Seine Spalte zeigt unter ihrem Namen **Einrichten**, und seine Schalter lassen sich nur ausschalten. **Ihre Einrichtungs-Checkliste** sagt das auch, unter **Auf dem Laufenden bleiben**.
- Eine Neuigkeit geht an die Eigentümer des Datensatzes: die als Eigentümer genannten Personen und die Mitglieder seiner Eigentümer-Teams. Hat ein Datensatz keine Eigentümer, geht sie stattdessen an die Projektinhaber. Wer vom Bereitschaftsalarm eines neuen Vorfalls, einer neuen Warnung oder einer neuen Episode schon erreicht wurde, wird nicht noch einmal benachrichtigt, dass der Datensatz erstellt wurde. Ein Ereignis darüber, als Eigentümer hinzugefügt worden zu sein, geht nur an die hinzugefügte Person. Hält OneUptime an, während es eine Neuigkeit an die Eigentümer eines Datensatzes sendet, bekommen die Personen, zu denen es noch nicht gekommen war, sie, sobald OneUptime wieder läuft, ein paar Minuten später, und niemand bekommt sie zweimal. Der Feed eines Vorfalls, einer Warnung, einer Episode oder eines Wartungsereignisses nennt unter **Eigentümer anzeigen** die Eigentümer, die eine Neuigkeit erreicht hat, und die, die sie nicht erreicht hat, mit dem Grund, etwa dass die Neuigkeit in ihren Einstellungen ausgeschaltet ist.
- Sicherheitsfälle haben keine Eigentümer. Ein neuer Fall geht an alle, die die Fälle des Projekts sehen können, ab der Priorität, die jede Person für sich wählt, und ein zugewiesener Fall an die Personen, denen er zugewiesen ist. Siehe [Sicherheitsfälle](/docs/telemetry/security-cases#benachrichtigungen).
- Jede E-Mail an Eigentümer endet mit einem Link "Manage notification preferences", der hierher zurückführt.

## Eine Einstellung ändern

:::steps
### Ihre Einstellungen öffnen

Gehen Sie zu **Benutzereinstellungen → Benachrichtigungseinstellungen**. Die Tabs sind **Vorfälle**, **Warnungen**, **Überwachung**, **Statusseiten**, **Geplante Wartung**, **Bereitschaft** und **Sicherheit**.

### Das Ereignis finden

Jeder Tab enthält eine oder mehrere Karten, etwa **Vorfallsepisoden** auf dem Tab **Vorfälle**. Jede Zeile ist ein Ereignis, mit einer Zeile, die sagt, wann es gesendet wird. Über den Karten sagt der Tab, über wie viele seiner Ereignisse Sie benachrichtigt werden und über welche Kanäle.

### Einen Kanal anklicken

Klicken Sie auf den Schalter eines Kanals, um ihn einzuschalten, und erneut, um ihn auszuschalten. Die erste Zeile einer Karte, **Alle Ereignisse**, schaltet einen Kanal für jedes Ereignis der Karte ein oder aus. Jede Änderung wird sofort gespeichert, und die Karte zeigt **Gespeichert**.
:::

## Was für ein neues Mitglied eingeschaltet ist

Wenn Sie einem Projekt beitreten, sind diese Ereignisse per E-Mail eingeschaltet. Alles andere beginnt ausgeschaltet und sendet nichts, bis Sie einen Kanal einschalten.

| Tab | Per E-Mail eingeschaltet | Aus, bis Sie sie einschalten |
| --- | --- | --- |
| **Vorfälle** | **Vorfall erstellt**, **Vorfallsstatus geändert**, **Vorfallserinnerung**, **SLA eines Vorfalls verletzt**, **Vorfallsepisode erstellt**, **Status der Vorfallsepisode geändert**, **Vorfall zur Vorfallsepisode hinzugefügt**, und zusätzlich per Push: **In einem Postmortem erwähnt** | **Vorfallsnotiz veröffentlicht**, **Als Eigentümer des Vorfalls hinzugefügt**, **Einem Vorfall zugewiesen**, **Notiz zur Vorfallsepisode veröffentlicht**, **Als Eigentümer der Vorfall-Episode hinzugefügt** |
| **Warnungen** | **Warnung erstellt**, **Warnungsstatus geändert**, **Warnungserinnerung**, **Warnungs-Episode erstellt**, **Status der Warnungs-Episode geändert**, **Warnung zur Warnungs-Episode hinzugefügt** | **Warnungsnotiz veröffentlicht**, **Als Eigentümer der Warnung hinzugefügt**, **Notiz zur Warnungs-Episode veröffentlicht**, **Als Eigentümer der Warnungs-Episode hinzugefügt** |
| **Überwachung** | **Sondenstatus für Ihre Überwachung geändert**, **Überwachung hat keine aktiven Sonden**, **SLO-Status geändert**, **Als SLO-Eigentümer hinzugefügt**, **Mir zugewiesene Ausnahme**, **Sondenstatus geändert**, **Sonde eine Hauptversion zurück**, **Als Eigentümer der Sonde hinzugefügt**, **Als Eigentümer der Tabelle hinzugefügt**, **Als Eigentümer der Pipeline hinzugefügt**, **Als Eigentümer eines Dienstes oder von Infrastruktur hinzugefügt**, **Cloud-Budget überschreitet einen Schwellenwert**, **Als Eigentümer des Dashboards hinzugefügt**, **Als Eigentümer des Arbeitsablaufs hinzugefügt**, **Arbeitsablauf schlägt fehl**, **Als Eigentümer des Runbooks hinzugefügt**, **Als Eigentümer der Monitor-Gruppe hinzugefügt**, **Als Eigentümer des Runners hinzugefügt**, **Runner-Status geändert**, **XCP-ng-API-Token läuft bald ab** | **Überwachung erstellt**, **Überwachungsstatus geändert**, **Als Eigentümer der Überwachung hinzugefügt**, **Status des KI-Agenten geändert**, **Als Eigentümer des KI-Agenten hinzugefügt**, **Cloud-Kostenbericht** |
| **Statusseiten** | **Meine öffentliche Notiz genehmigt oder abgelehnt**, und zusätzlich per Push: **Öffentliche Notiz wartet auf meine Genehmigung** | **Statusseite erstellt**, **Statusseiten-Ankündigung veröffentlicht**, **Als Eigentümer der Statusseite hinzugefügt** |
| **Geplante Wartung** | **Wartungserinnerung** | **Wartungsereignis erstellt**, **Wartungsstatus geändert**, **Wartungsnotiz veröffentlicht**, **Als Eigentümer der Wartung hinzugefügt** |
| **Bereitschaft** | **Ihr Bereitschaftsdienst beginnt**, **Sie sind als Nächstes im Bereitschaftsdienst**, **Ihr Bereitschaftsdienst endet**, **Zur Bereitschaftsdienst-Richtlinie hinzugefügt**, **Aus Bereitschaftsrichtlinie entfernt**, **Verpasster Anruf**, **Als Eigentümer der Bereitschaftsrichtlinie hinzugefügt**, **Als Eigentümer des Bereitschaftszeitplans hinzugefügt**, **Als Eigentümer der Richtlinie für eingehende Anrufe hinzugefügt**, und zusätzlich per Push: **Bevor meine Bereitschaftsschicht beginnt**, **Meine bevorstehende Bereitschaftsschicht wird neu zugewiesen** | Keine |
| **Sicherheit** | **Als Eigentümer des Datenspeichers hinzugefügt**, und zusätzlich per Push: **Neuer Sicherheitsfall** (Fälle mit Priorität Hoch und Kritisch), **Mir zugewiesener Sicherheitsfall**, **Playbook-Schritt wartet auf meine Genehmigung**, **Reaktionsziel eines Sicherheitsfalls**, **Mir zugewiesene Aufgabe eines Sicherheitsfalls**, **Schritt eines Sicherheitsfalls hält nicht mehr**, **OneUptime AI hat einen Sicherheitsfall an Menschen übergeben**, **Bedrohungssuche hat Sicherheitsereignisse gefunden** | Keine |

> [!IMPORTANT]
> **Überwachungsstatus geändert** beginnt ausgeschaltet. Um zu erfahren, wenn eine Überwachung, die Ihnen gehört, ausfällt oder wieder läuft, schalten Sie es auf dem Tab **Überwachung** ein.

**Als Eigentümer eines Dienstes oder von Infrastruktur hinzugefügt**, auf der Karte **Dienste und Infrastruktur**, ist ein Schalter für jeden Dienst, jede RUM-Anwendung, Datenbank, Warteschlange, jeden Host, Cluster, jede Cloud-Ressource und jede andere Infrastruktur, deren Eigentümer Sie werden. Die Nachricht sagt, um welche es sich handelt.

**Als Eigentümer der Monitor-Gruppe hinzugefügt**, auf der Karte **Monitore**, und **Als Eigentümer des Runners hinzugefügt**, auf der Karte **Dashboards & Automatisierung**, sagen Ihnen, wenn jemand Sie als Eigentümer einer Monitor-Gruppe oder eines Runners hinzufügt.

**Runner-Status geändert**, auf der Karte **Dashboards & Automatisierung**, sagt Ihnen einmal, wenn ein Runner, der Ihnen gehört, nach 5 Minuten ohne Heartbeat offline geht, und einmal, wenn er wieder da ist. Ein Runner, der immer wieder ausfällt und zurückkommt, sagt es Ihnen einmal, nicht jedes Mal. Ein Runner ohne Eigentümer sagt es den Projektinhabern. Nachdem OneUptime selbst ausgefallen war, haben Runner 5 Minuten Zeit, sich wieder zu verbinden, bevor einer als offline gemeldet wird.

**Arbeitsablauf schlägt fehl**, auf der Karte **Dashboards & Automatisierung**, sagt Ihnen einmal, wenn ein Workflow, der Ihnen gehört, beginnt fehlzuschlagen, und einmal, wenn er wieder funktioniert. Ein Workflow, der ab und zu fehlschlägt, sagt es Ihnen einmal, nicht jedes Mal. Ein Workflow ohne Eigentümer sagt es den Projektinhabern. Siehe [Erfahren, wenn ein Workflow fehlschlägt](/docs/workflows/runs-and-logs#erfahren-wenn-ein-workflow-fehlschlägt).

**Sonde eine Hauptversion zurück**, auf der Karte **Sonden**, sagt Ihnen einmal, wenn eine benutzerdefinierte Sonde, deren Eigentümer Sie sind, eine Hauptversion oder mehr hinter OneUptime zurückfällt, mit dem, was ihr bis zur Aktualisierung fehlt. Eine Sonde ohne Eigentümer benachrichtigt die Projektinhaber.

## Ihre Schichten

Der Tab **Bereitschaft** handelt von Ihnen und von den Bereitschaftsdatensätzen, die Ihnen gehören:

- **Ihr Bereitschaftsdienst beginnt**, **Sie sind als Nächstes im Bereitschaftsdienst** und **Ihr Bereitschaftsdienst endet** folgen Ihren Diensten in den Bereitschaftsplänen, in denen Sie sind. Auf einer Ebene mit aktiven Stunden folgen sie dem Dienst, nicht jedem seiner Zeitfenster: Ihr Bereitschaftsdienst beginnt mit seinem ersten Zeitfenster und endet mit seinem letzten. Um vor jedem Zeitfenster Bescheid zu bekommen, verwenden Sie **Bevor meine Bereitschaftsschicht beginnt**.
- **Zur Bereitschaftsdienst-Richtlinie hinzugefügt** und **Aus Bereitschaftsrichtlinie entfernt** sagen Ihnen, wann eine Bereitschaftsrichtlinie beginnt oder aufhört, Sie zu alarmieren: wenn eine ihrer Eskalationsregeln Sie nennt oder nicht mehr nennt, wenn Sie dem Projekt beitreten und wenn Sie einem Team beitreten oder es verlassen, das eine ihrer Regeln nennt. Ein Beitritt oder Austritt sagt es Ihnen einmal pro Richtlinie, mit jeder ihrer Regeln, die sich geändert hat. Werden Sie aus einer Regel genommen oder verlassen Sie ein Team, erfahren Sie es nur, wenn Sie zwei Minuten später nichts anderes in dieser Richtlinie mehr alarmiert. Wechseln Sie in eine andere Regel oder ein anderes Team, hören Sie also nur davon. Nichts wird gesendet, bevor Sie einem Projekt beitreten, oder wenn Sie aus einem entfernt werden.
- **Bevor meine Bereitschaftsschicht beginnt** sendet Erinnerungen vor Ihren Schichten (standardmäßig 1 Tag vorher), zu den Zeiten, die Sie direkt darunter wählen oder unter **Benutzereinstellungen → Profil und Kalender → Kalender-Feed**, und **Meine bevorstehende Bereitschaftsschicht wird neu zugewiesen** sagt Ihnen, wann jemand anderes eine Schicht übernimmt, an die Sie erinnert wurden. Siehe [Kalender-Feeds](/docs/on-call/calendar-feeds#erinnerungen-und-neuzuweisungs-hinweise).
- **Verpasster Anruf**, auf der Karte **Richtlinien für eingehende Anrufe**, sagt den Eigentümern einer Richtlinie für eingehende Anrufe, dass ein Anrufer niemanden erreicht hat. Siehe [Richtlinie für eingehende Anrufe](/docs/on-call/incoming-call-policy#verpasste-anrufe).
- **Als Eigentümer der Bereitschaftsrichtlinie hinzugefügt**, **Als Eigentümer des Bereitschaftszeitplans hinzugefügt** und **Als Eigentümer der Richtlinie für eingehende Anrufe hinzugefügt** sagen Ihnen, wann Sie zum Eigentümer eines solchen Datensatzes werden, durch eine Eigentümerregel oder durch eine Person auf seiner Seite Eigentümer.

## Sicherheitsfälle

Der Tab **Sicherheit** handelt von den Sicherheitsfällen, die Sie sehen können:

- **Neuer Sicherheitsfall** hat unter seinem Namen eine Priorität: die niedrigste Priorität, ab der ein Fall Sie benachrichtigt. Sie steht auf **Hoch und höher**, sofern Sie nicht **Nur Kritisch**, **Mittel und höher**, **Niedrig und höher** oder **Jeder Fall** wählen.
- **Mir zugewiesener Sicherheitsfall** folgt den Fällen, die Ihnen und den Teams, in denen Sie sind, zugewiesen sind.
- **Playbook-Schritt wartet auf meine Genehmigung** bittet Sie, einen Playbook-Schritt an einem Fall zu genehmigen oder abzulehnen, bei dem Sie genehmigen dürfen.

Siehe [Sicherheitsfälle](/docs/telemetry/security-cases#benachrichtigungen).

## Genehmigung öffentlicher Notizen

Die Karte **Genehmigung öffentlicher Notizen** auf dem Tab **Statusseiten** betrifft öffentliche Notizen, die vor ihrer Veröffentlichung auf eine Genehmigung warten, in einem Projekt, das das verlangt:

- **Öffentliche Notiz wartet auf meine Genehmigung** sagt Ihnen, dass eine öffentliche Notiz oder ihre Bearbeitung auf einen Schritt wartet, den Sie genehmigen, namentlich oder über ein Team. Sie werden nicht zu einer Notiz gefragt, die Sie gesendet haben, und nicht zu einem Schritt nach einem, den Sie genehmigt haben. Zu jedem Schritt werden Sie einmal gefragt: wenn die Notiz ihn erreicht, oder wenn Sie zu seinen Genehmigenden werden, während die Notiz wartet, weil sich die Genehmigungsschritte geändert haben oder Sie einem Team beigetreten sind, das ein Schritt nennt. Sie ist anfangs per E-Mail und per Push eingeschaltet, und **E-Mail-Zusammenfassung** hält sie nie zurück: Die Kunden, für die die Notiz geschrieben ist, warten auf sie.
- **Meine öffentliche Notiz genehmigt oder abgelehnt** sagt Ihnen, dass eine Notiz, die Sie zur Genehmigung gesendet haben, genehmigt und veröffentlicht oder abgelehnt wurde, mit dem Grund. Sie ist anfangs per E-Mail eingeschaltet.

Siehe [Genehmigung öffentlicher Notizen](/docs/incidents/notes-owners-and-feed#genehmigung-öffentlicher-notizen).

## Weniger E-Mails

Diese Schalter entscheiden, welche Neuigkeiten Sie erreichen, nicht wie viele E-Mails daraus werden. **Benutzereinstellungen → E-Mail-Einstellungen** hat dafür zwei Karten, beide nur für Sie, in diesem Projekt:

- **E-Mail-Zusammenfassung** fasst einen Schub von Neuigkeiten in einer E-Mail zusammen: Die ersten kommen weiterhin einzeln, der Rest gemeinsam einige Minuten später.
- **Weniger Routine-E-Mails** schaltet mit **Routine-E-Mails reduzieren** die E-Mails zu Notizen, neuen Eigentümern, neuen Überwachungen und Statusseiten, Ergänzungen von Episoden und Änderungen an Bereitschaftsrichtlinien aus.

Siehe [Benachrichtigungs-Zusammenfassung](/docs/emails/notification-rollup).

## Fehlerbehebung

:::details Ein Schalter ist an, aber nichts kommt an
Prüfen Sie, ob Sie auf diesem Kanal eine verifizierte Methode unter **Benutzereinstellungen → Benachrichtigungsmethoden** haben. Für SMS, Anruf, WhatsApp und Telegram muss auch das Projekt den Kanal eingeschaltet haben.
:::

:::details Für eine Neuigkeit gibt es keinen WhatsApp-Schalter
WhatsApp stellt nur Nachrichten zu, die Meta genehmigt hat, und OneUptime hat für diese Neuigkeit keine, deshalb sagt ihre Karte, dass WhatsApp nicht verfügbar ist. Wählen Sie dafür einen anderen Kanal, etwa SMS oder Push.
:::

:::details Mir gehört eine Überwachung, aber ich erfahre nie, wenn sie ausfällt
**Überwachungsstatus geändert** beginnt ausgeschaltet. Schalten Sie dafür einen Kanal ein, auf dem Tab **Überwachung**.
:::

:::details Ich bekomme weiter E-Mails, obwohl ich alles ausgeschaltet habe
Alarme folgen Ihren Bereitschaftsregeln, nicht diesen Schaltern, und E-Mails zu Anmeldung, Sicherheit und Abrechnung sind keine Neuigkeiten zu Datensätzen. Jedes Projekt hat eigene Einstellungen, prüfen Sie also das Projekt, aus dem die E-Mail kam. Siehe [Wie ich erreichbar bin](/docs/notifications/on-call-rules).
:::

## Nächste Schritte

:::cards
- [Benachrichtigungsmethoden](/docs/notifications/notification-methods): Fügen Sie die Methoden hinzu, an die Ihre Einstellungen senden.
- [Wie ich erreichbar bin](/docs/notifications/on-call-rules): Legen Sie fest, wie ein Alarm Sie erreicht.
- [Benachrichtigungs-Zusammenfassung](/docs/emails/notification-rollup): Weniger, vollere E-Mails während eines Schubs.
- [Wie OneUptime Sie erreicht](/docs/notifications/index): Wie Methoden, Regeln und Einstellungen zusammenpassen.
:::
