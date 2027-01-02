# Vorfallnotizen, Eigentümer & Feed

Jeder Vorfall sammelt während der Arbeit daran einen schriftlichen Verlauf: Updates für Ihre Kunden, Arbeitsnotizen für Ihr Team und einen Aktivitäts-Feed mit allem, was passiert ist. Diese Seite behandelt das Schreiben öffentlicher und privater Notizen, wen jede erreicht, den Vorfall-Feed und die Eigentümer, die über jede Änderung informiert werden.

:::cards
- [Eine öffentliche Notiz posten](#eine-öffentliche-notiz-posten): Kunden mitteilen, was Sie wissen – auf der Statusseite und per Benachrichtigung.
- [Wann Abonnenten benachrichtigt werden](#wann-eine-öffentliche-notiz-die-abonnenten-tatsächlich-erreicht): Die Prüfungen, die eine öffentliche Notiz durchläuft, und ihr Badge.
- [Der Vorfall-Feed](#der-vorfall-feed): Die Zeitachse von allem, was passiert ist.
- [Eigentümer](#eigentümer): Wer verantwortlich ist und was ihnen mitgeteilt wird.
:::

## So funktioniert es

Manches, was Sie schreiben, ist für Ihre Kunden – das Update, das um 02:14 auf der Statusseite erscheint und sagt, dass Sie das fehlerhafte Deployment gefunden haben. Der Rest ist für Ihr Team – der Stacktrace, den jemand eingefügt hat, das Diagramm, das endlich Sinn ergab, die Entscheidung zum Failover. OneUptime hält diese beiden Zielgruppen auseinander und hält beides am Vorfall fest.

```mermaid title="Wer liest, was Sie an einem Vorfall schreiben"
flowchart TB
    subgraph write["Was Sie schreiben"]
        direction LR
        public["Öffentliche Notiz"]
        private["Private Notiz"]
    end
    public --> page["Statusseite<br/>und Abonnenten"]
    public --> owners["Vorfalleigentümer"]
    private --> owners
    public --> feed["Vorfalls-Feed"]
    private --> feed
```

**Öffentliche Notizen** erscheinen auf Ihrer Statusseite und können Abonnenten benachrichtigen. **Private Notizen** (das Modell `IncidentInternalNote`) bleiben im Dashboard. Unter beiden liegt der **Vorfalls-Feed**, eine nur ergänzbare Zeitachse, die alles festhält, was mit dem Vorfall passiert ist, und die Liste **Eigentümer**, die entscheidet, wer informiert wird.

All das finden Sie im Seitenmenü des Vorfalls: **Notizen → Öffentliche Notizen**, **Notizen → Private Notizen** und **Team → Eigentümer**. Der Feed liegt auf der Seite **Übersicht** des Vorfalls.

## Öffentliche und private Notizen im Vergleich

Die beiden Notizarten sehen im Dashboard ähnlich aus und verhalten sich sehr unterschiedlich.

|                          | Öffentliche Notiz                                                   | Private Notiz                                                   |
| ------------------------ | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Modell                   | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Auf Statusseiten sichtbar | Ja, als Teil der Vorfall-Zeitachse                                 | Nie – nichts in der Statusseiten-App liest sie                  |
| Zeitpunkt des Postens    | `postedAt`, den Sie selbst setzen können                            | Keiner: gestempelt und sortiert nach `createdAt`                |
| Benachrichtigt Abonnenten | Wenn **Statusseiten-Abonnenten benachrichtigen** eingeschaltet ist | Nie: Sie hat überhaupt keine Abonnentenfelder                   |
| Anhänge erreichbar für   | Besucher der Statusseite, über eine Route der Statusseite           | Nur die authentifizierte Dashboard-API                          |
| Benachrichtigt Eigentümer | Ja                                                                 | Ja                                                              |

**Was „privat“ wirklich bedeutet.** Es bedeutet „nicht auf der Statusseite veröffentlicht“ – nicht „auf eine kleinere Gruppe beschränkt“. Die eingebauten Rollen, die einen Vorfall lesen dürfen, lesen beide Notizarten; wer einen Vorfall lesen kann, kann also in der Regel auch seine privaten Notizen lesen. In einer eigenen Rolle sind das getrennte Berechtigungen, **Read Incident Status Page Note** und **Read Incident Internal Note**. Wollen Sie einschränken, wer einen Vorfall überhaupt sieht, verwenden Sie das Flag **Privater Vorfall** (`isPrivate`) am Vorfall selbst: Es verbirgt den Vorfall auf jeder Statusseite und beschränkt ihn auf seine Eigentümer-Benutzer, die Mitglieder seiner Eigentümer-Teams sowie Projektadministratoren und Projektinhaber. Ein privater Vorfall erhält überhaupt keine öffentlichen Notizen: siehe [Private Vorfälle erhalten nur private Notizen](#private-vorfälle-erhalten-nur-private-notizen).

**Eigentümer sehen beides.** Der Benachrichtigungsjob für Eigentümer fragt öffentliche und private Notizen gemeinsam ab. Eine private Notiz ist privat gegenüber Ihren Abonnenten, nicht gegenüber den Menschen, die reagieren.

| Wenn Sie …                                             | Wählen Sie       |
| ------------------------------------------------------ | ---------------- |
| Kunden sagen wollen, was Sie wissen und wann Sie mehr wissen | **Öffentliche Notiz** |
| ein Update zurückdatieren wollen, das Sie anderswo schon gesendet haben | **Öffentliche Notiz** |
| eine Hypothese, einen ausgeführten Befehl oder eine Sackgasse festhalten wollen | **Private Notiz** |
| einen Heap-Dump oder einen Screenshot eines internen Dashboards anhängen wollen | **Private Notiz** |

## Eine öffentliche Notiz posten

:::steps
### Die öffentlichen Notizen öffnen

Öffnen Sie den Vorfall und wählen Sie in seinem Seitenmenü **Notizen → Öffentliche Notizen**. Das Eingabefeld über den Notizen sagt Ihnen vor dem Posten, wer die Notiz liest: **Public · Visible on your status page**, oder **Public · No status page shows this incident yet**, solange keine Statusseite den Vorfall anzeigt.

### Das Update schreiben

Schreiben Sie die Notiz in Markdown, oder beginnen Sie mit einer Ihrer **Vorlagen** oder mit **Mit KI entwerfen**. Fügen Sie mit **Anhängen** Dateien hinzu, wenn Abonnenten sie sehen sollen.

### Entscheiden, wer informiert wird

Lassen Sie **Statusseiten-Abonnenten benachrichtigen** angehakt, um Abonnenten zu benachrichtigen, oder entfernen Sie das Häkchen, um still zu veröffentlichen. **Benachrichtigt** darunter zeigt, welche Statusseiten die Notiz erreicht, und **Vorschau** zeigt die E-Mail, die sie erhalten.

### Posten

Klicken Sie auf **Update veröffentlichen** oder drücken Sie Ctrl+Enter (⌘+Enter auf dem Mac). Die Notiz erscheint oben in der Liste, mit einem Badge, das ihre Benachrichtigung verfolgt.
:::

Dasselbe Eingabefeld öffnet sich oben im Vorfall-Feed, auf der Seite **Übersicht** des Vorfalls (siehe [Der Vorfall-Feed](#der-vorfall-feed)), eine Notiz wird also von beiden Stellen aus gleich geschrieben.

| Steuerelement                      | Zweck |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| Die Notiz                          | Der Text, in Markdown. Pflicht. |
| **Vorlagen**                       | Fügt eine Ihrer Notizvorlagen in die Notiz ein, nach dem, was Sie schon getippt haben. Siehe [Notizvorlagen](#notizvorlagen). |
| **Mit KI entwerfen**               | Entwirft die Notiz aus dem Vorfall, zum Bearbeiten. Siehe [Eine Notiz mit KI erzeugen](#eine-notiz-mit-ki-erzeugen). |
| **Anhängen**                       | Dateien, die auf der Statusseite mit Abonnenten geteilt werden. Optional. |
| **Jetzt veröffentlicht**                     | Wann die Notiz laut ihrer Angabe gepostet wurde: im Moment des Postens, sofern Sie hier keinen früheren Zeitpunkt wählen, in Ihrer aktuellen Zeitzone. |
| **Statusseiten-Abonnenten benachrichtigen** | Kontrollkästchen. Standardmäßig an, außer der Vorfall wurde gemeldet, ohne Abonnenten zu benachrichtigen – dann beginnt es aus. Schalten Sie es aus, um still zu veröffentlichen. |

**Eine angefangene Notiz bleibt erhalten, bis Sie sie posten.** Während Sie schreiben, zeigt das Eingabefeld **Entwurf gespeichert**: Ihr Browser bewahrt den Text der Notiz, ihren Zeitpunkt und Ihre Wahl zu den Abonnenten auf, getrennt für jeden Vorfall und jede Art von Notiz. **Schließen** klappt das Eingabefeld ohne Rückfrage zu, und Sie können die Seite verlassen oder den Tab schließen und dort weiterschreiben, wo Sie aufgehört haben, im Feed oder auf der Notizseite. Der Entwurf verschwindet, wenn Sie ihn posten, **Entwurf verwerfen** wählen oder sich abmelden, und von selbst sieben Tage nach Ihrer letzten Änderung. Mit **Anhängen** hinzugefügte Dateien werden nicht aufbewahrt: Fügen Sie sie nach einem Neuladen erneut hinzu.

**Stille Vorfälle bleiben still.** Wurde ein Vorfall mit ausgeschaltetem **Statusseiten-Abonnenten benachrichtigen** (oder als privater Vorfall) gemeldet, haben seine Abonnenten nie von ihm erfahren – eine öffentliche Notiz sollte also nicht das Erste sein, was sie hören. Bei einem solchen Vorfall beginnt das Kontrollkästchen aus, mit einer Zeile darunter, die erklärt, warum. Sie können es trotzdem anhaken, um Abonnenten über diese Notiz zu informieren. Notizen ohne ausdrückliche Wahl folgen derselben Regel: Notizen aus Slack und Microsoft Teams, Workflows und API-Anfragen ohne `shouldStatusPageSubscribersBeNotifiedOnNoteCreated`. Ein ausdrückliches `true` oder `false` wird immer beibehalten. Öffentliche Notizen an [Wartungsereignissen](/docs/status-pages/subscribers#wartungsereignisse) und [Vorfallsepisoden](/docs/status-pages/subscribers#vorfall-episoden) folgen einer ähnlichen Regel, je nachdem, ob das Ereignis oder die Episode selbst beim Anlegen Abonnenten benachrichtigt hat. Ein privater Vorfall oder eine private Episode erhält überhaupt keine öffentlichen Notizen.

**Sehen, wen die Notiz erreicht.** Solange **Statusseiten-Abonnenten benachrichtigen** angehakt ist, listet eine Zeile **Benachrichtigt** darunter die Statusseiten, an die die Notiz geht, mit einer „bis zu“-Abonnentenzahl je Kanal, und die Seiten, die die Monitore des Vorfalls führen, aber nicht informiert werden, mit dem Grund. Wird niemand informiert, zeigt sie nichts an, außer der Statusseiten-Umfang des Vorfalls ist der Grund; warum niemand informiert wird (der Vorfall ist verborgen, keine Statusseite zeigt ihn an oder die Seiten, die ihn anzeigen, senden nichts), sagt die Zeile unter dem Kontrollkästchen. Sie folgt dem Statusseiten-Umfang des Vorfalls: Eine Notiz an einem Vorfall, der auf zwei Standortseiten beschränkt ist, sagt, dass sie diese beiden erreicht. Siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience).

**Sehen, was sie erhalten.** Neben demselben Kontrollkästchen zeigt **Vorschau** die E-Mail, die die Abonnenten jeder dieser Statusseiten für die Notiz erhalten, die Sie gerade schreiben, und welche Vorlage sie verwendet und warum. Sie bleibt grau, bis die Notiz Text enthält. **Test an mich senden** schickt diese E-Mail an die E-Mail-Adresse Ihres eigenen Kontos und an niemanden sonst. Siehe [Abonnenten & Ankündigungen](/docs/status-pages/subscribers#die-e-mail-vor-dem-versand-in-der-vorschau-ansehen).

> [!TIP]
> **Der Zeitpunkt des Postens ist der echte Zeitstempel der Notiz.** Statusseiten sortieren und zeigen öffentliche Notizen nach `postedAt`, nicht danach, wann Sie sie getippt haben – wenn Sie die Statusseite also mit einem Update nachziehen, das Sie vor 40 Minuten verschickt haben, wählen Sie **Jetzt veröffentlicht** und setzen den tatsächlichen Zeitpunkt. Kommt eine Notiz über die API (`/api/incident-public-note`) ohne ihn an, stempelt OneUptime die aktuelle Zeit.

Jede Notiz zeigt, wer sie geschrieben hat, ihren Zeitpunkt, das gerenderte Markdown mit ihren Anhängen und in ihrer Kopfzeile den Stand ihrer Abonnentenbenachrichtigung. **Notizen durchsuchen…** findet Notizen nach ihrem Inhalt, und der Feed lässt sich mit den neuesten oder ältesten zuerst lesen. Links zu anderen Websites und zu Anhängen öffnen sich in einem neuen Tab. Zeilen, die mit `>` beginnen, werden als Zitat angezeigt; beginnen Sie es mit einer eigenen Zeile `> [!NOTE]`, `> [!TIP]` oder `> [!WARNING]`, um es stattdessen als Hinweisfeld anzuzeigen.

## Eine private Notiz posten

**Notizen → Private Notizen** ist bewusst schlichter. Es ist dasselbe Eingabefeld mit dem Hinweis **Privat · Nur wer diesen Vorfall sehen kann, kann das lesen**, mit der Notiz, **Vorlagen**, **Mit KI entwerfen** und **Anhängen** für Dateien, die nur öffnen kann, wer die Notiz lesen kann. Die Zeile **Eine private Notiz schreiben…** oben im Vorfall-Feed öffnet es dort. Über die API sind private Notizen `/api/incident-internal-note`.

Kein Zeitpunkt des Postens, kein Abonnenten-Kontrollkästchen – die Notiz wird beim Anlegen gestempelt.

Beide Notizarten werden im Markdown-Editor geschrieben, der Listeneinträge mit **Einzug vergrößern** und **Einzug verkleinern** – oder Tab und Shift+Tab – verschachtelt und Listen, Links und Formatierung von dem behält, was Sie aus Word, Google Docs oder einer anderen OneUptime-Seite einfügen. Ctrl+Z nimmt ein Ein- oder Ausrücken zurück, und im visuellen Modus auch die Blöcke und Einfügungen des Editors, in der Reihenfolge Ihres Tippens. Ein aus einer Notiz kopierter Codeblock wird wieder als Codeblock eingefügt, ein daraus kopiertes Wort als Inline-Code. Siehe [Einen Vorfall melden](/docs/incidents/declaring-incidents#schritt-1-vorfalldetails).

## Private Vorfälle erhalten nur private Notizen

Ein privater Vorfall steht auf keiner Statusseite und benachrichtigt keine Abonnenten (siehe [Einen Vorfall von der Statusseite fernhalten](/docs/incidents/states-and-severities#einen-vorfall-von-der-statusseite-fernhalten)), eine öffentliche Notiz daran würde also niemanden erreichen, für den sie geschrieben wurde. OneUptime bietet keine an:

- **Seine Seite der öffentlichen Notizen** zeigt dort, wo das Eingabefeld war, „Dieser Vorfall ist privat, daher können ihm keine öffentlichen Notizen hinzugefügt werden. Verwenden Sie eine private Notiz.“, mit einer Schaltfläche **Private Notiz hinzufügen**, die seine privaten Notizen öffnet. Im Eingabefeld oben in seinem Feed ist **Öffentlich** gesperrt und sagt dasselbe.
- **Beim Ändern seines Status** faltet der Dialog statt der öffentlichen eine private Notiz unter **Private Notiz hinzufügen** ein und fragt nicht nach Abonnenten. Die Sammelaktion **Status ändern** fügt ihre Notiz jedem privaten Vorfall, den sie bewegt, als private Notiz hinzu und benachrichtigt niemanden über sie.
- **In Slack und Microsoft Teams** speichert ein 📣 oder 📢 an einer Nachricht in seinem Kanal die Nachricht als private Notiz, und die Bestätigung sagt, warum.
- **Über die API, Workflows und OneUptime AI** wird eine öffentliche Notiz an ihm mit demselben Satz abgelehnt, und ein Statuswechsel, der mit einer solchen gesendet wird, wird vollständig abgelehnt, der Status ändert sich also nicht. Die Erinnerungen einer SLA-Regel an öffentliche Notizen warten, bis er wieder öffentlich ist; ihre privaten Erinnerungen werden wie gewohnt gepostet.

Öffentliche Notizen, die gepostet wurden, bevor der Vorfall privat wurde, bleiben. Sie können sie weiterhin lesen, bearbeiten und löschen, aber nichts bietet an, Abonnenten über sie zu informieren. Machen Sie den Vorfall wieder öffentlich und schalten Sie **Auf Statusseite sichtbar** ein, erscheinen sie wieder auf seinen Statusseiten, und neue öffentliche Notizen können hinzugefügt werden. Vorfallsepisoden funktionieren genauso.

## Anhänge an Notizen

Beide Notizarten nehmen Dateianhänge über die Schaltfläche **Anhängen** des Eingabefelds an, und beide zeigen unter dem Notiztext eine Liste der Anhänge mit einem Link **Download attachment** je Datei.

Sie unterscheiden sich darin, wer die Datei abrufen kann:

- **Anhänge öffentlicher Notizen** können Besucher der Statusseite über eine Route der Statusseite herunterladen, zusammen mit der Notiz selbst.
- **Anhänge privater Notizen** sind nur über die authentifizierte Dashboard-API erreichbar. Für sie gibt es keine Route der Statusseite.

Damit sind Anhänge dieselbe öffentlich/privat-Entscheidung wie der Notiztext. Ein Zeitachsenbild für Kunden gehört an eine öffentliche Notiz, ein Konfigurations-Dump an eine private.

Bilder folgen derselben Entscheidung. Ein Bild, das Sie in eine Notiz einfügen oder hineinziehen oder mit **Bild hochladen** hinzufügen, wird im Projekt des Vorfalls gespeichert und in der Notiz angezeigt, und wer es sehen kann, folgt der Notiz:

- **In einer privaten Notiz** – oder in einer öffentlichen Notiz, bevor sie gepostet ist – wird ein Bild nur den Mitgliedern des Projekts gezeigt, die die Notiz oder einen anderen Datensatz lesen dürfen, der das Bild zeigt, angemeldet so, wie das Projekt es verlangt, und der Person, die es hinzugefügt hat. Ein Mitglied, dessen Rolle nur Monitore lesen darf, sieht es nicht, auch nicht mit seiner Adresse. Jeder andere, der seine Adresse öffnet, sieht nichts, als gäbe es dort kein Bild.
- **In einer öffentlichen Notiz** wird ein Bild allen gezeigt, die die Notiz sehen können: auf der Statusseite und in den E-Mails, die ihre Abonnenten erhalten. Eine öffentliche Notiz wird immer mit ihrem Vorfall gezeigt, nie ohne ihn: Solange der Vorfall vor Statusseiten verborgen oder privat ist, werden auch die Bilder seiner Notizen nur den Mitgliedern des Projekts gezeigt, die sie lesen dürfen.

Jeder Upload beginnt privat, aus dem Dashboard wie aus der API. Ein Bild ist nur so lange für alle sichtbar, wie etwas, was Ihre Statusseiten zeigen, es enthält: eine öffentliche Notiz, solange ihr Vorfall, ihre Episode oder ihr Wartungsereignis auf Statusseiten gezeigt wird, eine Ankündigung ab dem Zeitpunkt, ab dem sie angezeigt wird, die Beschreibung des Vorfalls, solange der Vorfall **Auf Statusseite sichtbar** und nicht privat ist, sein Postmortem, sobald es dort ebenfalls veröffentlicht ist, die Beschreibung einer Episode oder eines Wartungsereignisses, solange sie auf Statusseiten gezeigt wird (nie, solange die Episode privat ist), und die Übersichts-, Gruppen- und Ressourcenbeschreibungen der Statusseite selbst. Endet das – der Vorfall wird verborgen oder privat gemacht, das Bild wird herausgelöscht, die Notiz oder der Vorfall wird gelöscht –, ist das Bild wieder privat, sofern nicht etwas anderes, was Ihre Statusseiten zeigen, es noch enthält. Die Beschreibung und die Dankesnachricht eines Formulars zeigen ihre Bilder auf dieselbe Weise allen, solange das Formular Einsendungen annimmt.

Ein privates Bild folgt dem, was das Mitglied lesen darf, wo immer es gezeigt wird: In einer Notiz, einer Beschreibung, einer Vorlage, einem benutzerdefinierten Feld oder den Vorfalleinstellungen eines Monitors sieht ein Mitglied es, sobald es einen der Datensätze lesen darf, die das Bild zeigen. Ein Bild, das kein Datensatz mehr zeigt – herausgelöscht, oder seine Notiz oder sein Vorfall gelöscht –, wird nur der Person gezeigt, die es hinzugefügt hat; ein Bild herauszunehmen ist also der Weg, es zurückzunehmen. Die Person, die ein Bild hinzugefügt hat, sieht es immer, sodass es angezeigt bleibt, während sie schreibt, bevor die Notiz gespeichert ist.

Das Lesen einer Notiz über die API, Terraform oder einen Workflow listet nur die Anhänge, die der Leser öffnen darf: Dateien des Projekts der Notiz und öffentliche Dateien. Ein Anhang, den eine Notiz aus einem anderen Projekt nennt, fehlt in der Liste, als hätte die Notiz ihn nicht.

## Eine Notiz mit KI erzeugen

Das Eingabefeld hat eine Schaltfläche **Mit KI entwerfen**, auf beiden Notizseiten und oben im Feed. Sie sendet den Vorfall an den [LLM-Anbieter](/docs/ai/llm-provider) Ihres Projekts und setzt das erzeugte Markdown in die Notiz, wo Sie es vor dem Posten bearbeiten – nichts wird automatisch veröffentlicht.

| Dialog                             | Was er schreibt                                                      | Vorlagen |
| ---------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Öffentliche Notiz mit KI generieren** | Eine Notiz für Kunden, aus einer Analyse der Vorfalldaten.     | **Status Update**, **Resolution Notice**, **Maintenance Update** |
| **Private Notiz mit KI generieren**  | Eine interne technische Notiz.                                     | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Hinter der Schaltfläche sendet das Dashboard an `/incident/generate-note-from-ai/{incidentId}`, mit der gewählten Vorlage und dem Notiztyp `public` oder `internal`.

Gesendet wird der Text des Vorfalls. Ein darin eingebettetes Bild oder eine Datei – etwa ein in die Beschreibung eingefügter Screenshot – wird durch einen kurzen Hinweis wie `[image omitted: PNG, 340 KB]` ersetzt, und jedes Textfeld wird auf 16.000 Zeichen gekürzt, damit ein großes Einfügen nie den Rest verdrängt. Der Vorfall selbst behält seine Bilder.

## Notizvorlagen

Schreibt Ihr Team bei jedem Ausfall dieselben drei Updates, speichern Sie sie einmal. Das Menü **Vorlagen** des Eingabefelds listet sie, auf beiden Notizseiten und oben im Feed, und ein Klick setzt eine in die Notiz.

Vorlagen werden zwischen öffentlichen und privaten Notizen geteilt: Eine einzige Vorlagenliste bedient beide, und dieselbe Vorlage lässt sich in beide Notizarten einfügen.

Platzhalter in einer Vorlage – `{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` und die anderen unter [Notizvorlagen](/docs/incidents/settings#notiz-vorlagen) aufgeführten – werden beim Auswählen mit den aktuellen Werten des Vorfalls gefüllt, sowohl auf den Notizseiten als auch in den Dialogen **Bestätigen** und **Beheben**. Was Sie schon getippt hatten, wird nie geändert, und ein Platzhalter ohne Wert bleibt, wie er geschrieben ist.

> [!IMPORTANT]
> Lesen Sie die gefüllte Notiz, bevor Sie eine öffentliche posten: `{{incident.affectedStatusPages}}` nennt jede Statusseite, die der Vorfall erreicht, und die Abonnenten aller dieser Seiten lesen sie.

Sie verwalten sie unter **Vorfälle → Einstellungen → Vorlagen & Notizen → Notiz-Vorlagen** – die Karte heißt **Vorlagen für öffentliche oder private Notizen für Vorfälle**, und ihr Formular hat eine Seite: **Vorlagenname** und **Vorlagenbeschreibung**, beide Pflicht, dann der Text. Solange Sie noch keine haben, sagt das Menü **Vorlagen** das und verlinkt dorthin.

## Notizen aus Slack oder Microsoft Teams posten

Haben Sie einen Arbeitsbereich verbunden, müssen Responder den Kanal nie verlassen. Slack und Microsoft Teams bieten beide eine Aktion zum Hinzufügen einer Notiz, die einen Dialog mit einem Dropdown **Note Type** – **Public Note** (auf der Statusseite gepostet) oder **Private Note** (nur wer den Vorfall sehen kann, kann sie lesen) – und einem Textfeld **Note** öffnet und das Ergebnis direkt an den Vorfall schreibt. Bei einem privaten Vorfall fragt er nach keinem **Note Type** und fügt eine private Notiz hinzu: siehe [Private Vorfälle erhalten nur private Notizen](#private-vorfälle-erhalten-nur-private-notizen).

Drei Details sind wissenswert:

- **Schutz vor Duplikaten** – jede Notiz hält fest, aus welcher Slack-Nachricht sie stammt (`postedFromSlackMessageId`, im Format `channel_id:message_ts`), sodass mehrere Personen, die auf dieselbe Nachricht reagieren, eine Notiz erzeugen, nicht fünf.
- **Notizen kommen zurück** – das Posten jeder Notizart schickt auch eine Nachricht in den verbundenen Vorfallkanal, weil der Feed-Eintrag der Notiz mit eingeschalteter Arbeitsbereich-Benachrichtigung angelegt wird. Eine öffentliche Notiz, die auf Genehmigung wartet, wird dort hineingeschickt, sobald sie veröffentlicht ist: siehe [Genehmigung öffentlicher Notizen](#genehmigung-öffentlicher-notizen).
- **Gepostet als die Person, die gefragt hat** – eine Notiz aus dem Dialog oder aus einer Reaktion wird mit den OneUptime-Berechtigungen dieser Person gepostet, braucht also deren Berechtigung, diese Notizart am Vorfall zu posten. Wird sie abgelehnt, erfährt die Person den Grund – per Direktnachricht in Slack und im Gespräch in Microsoft Teams (bei einer Reaktion im Thread der Nachricht) –, und nichts wird gepostet.

## Wann eine öffentliche Notiz die Abonnenten tatsächlich erreicht

Eine öffentliche Notiz mit eingeschaltetem **Statusseiten-Abonnenten benachrichtigen** anzulegen garantiert für sich noch nicht, dass eine E-Mail hinausgeht. Die Notiz muss eine Kette von Prüfungen bestehen, und jedes Scheitern hält einen konkreten Grund fest, statt einen Fehler zu werfen:

```mermaid title="Die Prüfungen, die eine öffentliche Notiz besteht, bevor Abonnenten davon erfahren"
flowchart TB
    note["Öffentliche Notiz gepostet"] --> box{"Kästchen an?"}
    box -->|"Nein"| skipped["Abonnenten nicht benachrichtigt"]
    box -->|"Ja"| incident{"Vorfall auf Statusseiten?"}
    incident -->|"Nein"| skipped
    incident -->|"Ja"| pages{"Seite im Umfang?"}
    pages -->|"Nein"| skipped
    pages -->|"Ja"| prefs{"Abonnent hat eingewilligt?"}
    prefs -->|"Ja"| sent["Nachricht gesendet"]
```

1. **Statusseiten-Abonnenten benachrichtigen** muss eingeschaltet sein. Ist es das nicht, wird die Notiz schon beim Anlegen als übersprungen gestempelt. Bei Vorfällen, die ohne Benachrichtigung der Abonnenten gemeldet wurden, beginnt es aus.
2. Die Notiz muss zu einem Vorfall gehören, der noch existiert.
3. Der Vorfall muss mindestens einen angehängten Monitor haben – ohne Monitore gibt es keine Ressource einer Statusseite, an die die Notiz gehen kann.
4. Das Flag **Auf Statusseite sichtbar** (`isVisibleOnStatusPage`) des Vorfalls muss true sein, und der Vorfall darf nicht privat sein (`isPrivate`). Ein privater Vorfall ist auf jeder Statusseite verborgen, was immer das Flag sagt – siehe [Einen Vorfall von der Statusseite fernhalten](/docs/incidents/states-and-severities#einen-vorfall-von-der-statusseite-fernhalten).
5. Jede Statusseite, die der Vorfall erreicht, muss **Vorfälle anzeigen** (`showIncidentsOnStatusPage`) eingeschaltet haben. Die Seiten, die er erreicht, sind die, die seine Monitore führen, eingeengt auf die Seiten, auf die der Vorfall beschränkt ist, falls vorhanden. Ein auf keine Seite beschränkter Vorfall überspringt die Seiten, die nur auf sie beschränkte Vorfälle zeigen. Siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience).
6. Jeder Abonnent muss seine eigenen Einstellungen bestehen – nicht abgemeldet und, wo die Seite Abonnenten wählen lässt, für diese Ressource und den Ereignistyp `Incident` angemeldet.

> [!NOTE]
> **Benachrichtigungen kommen nicht sofort.** Der Job, der sie sendet, läuft einmal pro Minute; rechnen Sie also mit bis zu etwa einer Minute zwischen dem Speichern der Notiz und dem Versand. Genau das bedeutet **Abonnenten werden in Kürze benachrichtigt** an einer Notiz und **Wird bald gesendet** an den Benachrichtigungen des Vorfalls selbst.

Die Kopfzeile einer öffentlichen Notiz verfolgt den ganzen Weg mit einem Badge. Klicken Sie darauf, um die Statusmeldung der Benachrichtigung zu lesen, die sagt, was passiert ist:

| Badge                          | Bedeutung |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Abonnenten nicht benachrichtigt** | Nichts wurde gesendet: Die Notiz wurde ohne Häkchen bei **Statusseiten-Abonnenten benachrichtigen** gepostet, oder eine der Hürden oben hat gegriffen. Der Grund ist festgehalten. |
| **Abonnenten werden in Kürze benachrichtigt** | Eingereiht, wartet auf den nächsten Lauf des Sendejobs. |
| **Abonnenten werden benachrichtigt** | Der Job arbeitet die Abonnentenliste ab. |
| **Abonnenten benachrichtigt**  | Die Nachricht jedes Abonnenten wurde gesendet. Die Statusmeldung listet pro Statusseite, wie viele auf jedem Kanal hinausgingen. |
| **Benachrichtigung fehlgeschlagen** | Nicht jeder Abonnent hat sie erhalten, oder der Job brach mit einem Fehler ab. Die Statusmeldung sagt, was davon. |

**Gesendet heißt gesendet.** Der Job wartet auf jede Nachricht: Eine E-Mail oder SMS gilt als gesendet, sobald der Mailserver oder SMS-Anbieter sie angenommen hat, eine Slack-, Microsoft-Teams- oder Webhook-Nachricht, sobald die Gegenseite geantwortet hat. Eine Nachricht, die abgelehnt wird, einen Fehler liefert oder binnen 4 Minuten keine Antwort bekommt, gilt als fehlgeschlagen, und ein Fehlschlag macht das Badge zu **Benachrichtigung fehlgeschlagen**; die übrigen Abonnenten erhalten sie trotzdem. Die Statusmeldung lautet dann etwa `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` „Gesendet“ heißt, so weit OneUptime sehen kann: Ein Mailserver kann eine E-Mail später noch zurückweisen.

:::details Große Seiten und lange Versände
Die Abonnenten einer Statusseite werden abgearbeitet, bis alle erreicht sind, und 20 Nachrichten sind gleichzeitig unterwegs. Das Abzeichen bleibt bis dahin auf **Abonnenten werden benachrichtigt**, und ein Klick darauf sagt, wie viele Nachrichten bisher gesendet wurden. Ein Versand, dessen Server mittendrin neu startet oder nicht mehr antwortet, geht von selbst mit den Abonnenten weiter, die die Benachrichtigung noch nicht bekommen haben. Siehe [Abonnenten & Ankündigungen](/docs/status-pages/subscribers#prüfen-was-gesendet-wurde).
:::

### Die Benachrichtigung einer Notiz erneut senden

Klicken Sie auf das Benachrichtigungs-Badge einer Notiz, um zu sehen, was passiert ist. Eine Notiz, deren Benachrichtigung fehlschlug, bietet **Benachrichtigung wiederholen** an, eine, deren Benachrichtigung hinausging, **Benachrichtigung erneut senden**. Beide fragen zuerst nach: Die Bestätigung listet die Statusseiten, die die Notiz jetzt erreichen würde, mit einer „bis zu“-Zahl je Kanal, oder sagt, dass sie niemanden erreichen würde, und erklärt, was passiert. Beides setzt die Notiz auf ausstehend zurück, sodass der nächste Lauf sie aufnimmt. **Benachrichtigung erneut senden** sendet sie an jede Statusseite, die der Vorfall jetzt erreicht, auch an die Abonnenten, die sie schon erhalten haben. **Benachrichtigung wiederholen** sendet sie nur an die Abonnenten, die sie noch nicht erhalten haben, außer Sie haken **Erneut an alle Abonnenten senden, auch an die, die sie bereits erhalten haben** an. Haben Sie seit dem Posten der Notiz die Seiten geändert, auf die der Vorfall beschränkt ist, geht sie an die Seiten, auf die er jetzt beschränkt ist. Eine Notiz, die ohne Häkchen bei **Statusseiten-Abonnenten benachrichtigen** gepostet wurde, bietet keine von beiden an, weil sie nie gesendet werden sollte, und keine wird angeboten, solange eine Benachrichtigung noch eingereiht ist oder gesendet wird. Öffentliche Notizen an Wartungsereignissen und Vorfallsepisoden behalten **Benachrichtigung wiederholen** nur nach einem Fehlschlag.

Die Benachrichtigung einer Notiz erneut zu senden teilt jedem Abonnenten mit, was die Notiz sagt, genau wie das Posten; es braucht daher die Berechtigung, öffentliche Notizen zu posten, die Abonnenten benachrichtigen, und die Berechtigung, öffentliche Notizen zu bearbeiten. Über die API ist es dieselbe Aktualisierung, die das Dashboard vornimmt, und setzt `subscriberNotificationStatusOnNoteCreated` zurück auf `Pending`; sie wird abgelehnt für einen Aufrufer ohne diese Berechtigungen, für eine ohne Benachrichtigung der Abonnenten gepostete Notiz und solange die Benachrichtigung der Notiz gesendet wird.

:::details Wie die Benachrichtigung „erstellt“ des Vorfalls fortsetzt
Die Benachrichtigung „erstellt“ des Vorfalls führt außerdem Buch über die Statusseiten, an die sie vollständig gesendet hat, und **Wiederholen** auf der **Übersicht** des Vorfalls überspringt sie. Auf den anderen Seiten macht sie mit den Abonnenten weiter, die sie noch nicht bekommen haben. Die Bestätigung von **Wiederholen** bietet **Erneut an jede Statusseite senden, auch an die bereits erreichten Seiten** an, was daraus **An alle Seiten erneut senden** macht, und **Erneut senden** nach einem Erfolg sendet sie erneut an jede Seite. Siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience#statusseiten-hinzufügen).
:::

### Eine öffentliche Notiz bearbeiten

**Eine öffentliche Notiz zu bearbeiten ist still, es sei denn, Sie wollen es anders.** Das Bearbeitungsformular der Notiz hat ein Kontrollkästchen **Abonnenten über diese Aktualisierung benachrichtigen**, jedes Mal ohne Häkchen. Haken Sie es für eine Änderung an, von der Abonnenten wissen müssen, und sie erhalten die bearbeitete Notiz als Aktualisierung markiert; die Notiz zeigt dann neben dem ursprünglichen ein zweites Badge für die Aktualisierung, mit eigenem **Benachrichtigung wiederholen** nach einem Fehlschlag:

| Badge der Aktualisierung | Bedeutung |
| ------------------- | --------------------------------------------------- |
| **Aktualisierung in der Warteschlange** | Wartet auf den nächsten Lauf des Sendejobs. |
| **Aktualisierung wird gesendet** | Der Job arbeitet die Abonnentenliste ab. |
| **Aktualisierung gesendet** | Jeder Abonnent hat die bearbeitete Notiz erhalten. |
| **Aktualisierung fehlgeschlagen** | Nicht jeder Abonnent hat sie erhalten. |
| **Aktualisierung nicht gesendet** | Eine der Hürden oben hat sie aufgehalten. |

Eine gesendete Aktualisierung wird nicht erneut angeboten: Bearbeiten Sie die Notiz mit angehaktem Kästchen, um den neuesten Text zu senden, oder senden Sie die Notiz selbst erneut. Wurde die ursprüngliche Benachrichtigung noch nicht gesendet, geht keine eigene Aktualisierung hinaus – die ursprüngliche trägt die Änderung. Wird sie gerade gesendet, wartet die Aktualisierung, bis sie fertig ist, und geht dann hinaus. Das Kontrollkästchen und **Benachrichtigung wiederholen** der Aktualisierung brauchen dieselben Berechtigungen wie das erneute Senden der Benachrichtigung einer Notiz; ohne sie können Sie die Notiz trotzdem bearbeiten, ohne jemanden zu benachrichtigen. Siehe [Abonnenten & Ankündigungen](/docs/status-pages/subscribers#abonnenten-über-eine-bearbeitung-informieren).

Die tatsächliche Nachricht an die Abonnenten wird pro Statusseite und pro Kanal aus einer Vorlage erzeugt – E-Mail, SMS, Slack und Microsoft Teams haben je eine eigene Vorlage für das Ereignis **Vorfallsnotiz erstellt**, mit Variablen für Name und URL der Statusseite, den Detail-Link, die betroffenen Ressourcen, Schweregrad und Titel des Vorfalls, den Notiztext, die Beschriftungen des Vorfalls, die betroffenen Statusseiten und benutzerdefinierten Felder sowie einen Abmeldelink je Abonnent. Die Standardnachrichten per E-Mail, Slack und Microsoft Teams listen außerdem die benutzerdefinierten Felder des Vorfalls, die mit **In Abonnentenbenachrichtigungen aufnehmen** markiert sind, mit ihren aktuellen Werten. Wie diese Vorlagen und Kanäle konfiguriert werden, steht unter [Abonnenten & Ankündigungen](/docs/status-pages/subscribers).

## Genehmigung öffentlicher Notizen

Ein Projekt kann seine öffentlichen Notizen genehmigen lassen, bevor Kunden sie lesen, damit jemand ein Update, etwa zu einem Sicherheitsvorfall, prüft, bevor es hinausgeht. Die Genehmigung ist aus, bis ein Projektinhaber oder Projektadministrator sie einschaltet und festlegt, wer genehmigt: unter **Vorfälle → Einstellungen → Vorlagen & Notizen → Genehmigung öffentlicher Notizen** für Vorfälle und Vorfall-Episoden und unter **Geplante Wartung → Einstellungen → Genehmigung öffentlicher Notizen** für Wartungsereignisse. Siehe [Genehmigung öffentlicher Notizen](/docs/incidents/settings#genehmigung-öffentlicher-notizen).

Solange sie eingeschaltet ist, sagt der Editor, dass die Notiz veröffentlicht wird, sobald sie genehmigt ist, und nennt, wer sie genehmigt; aus **Update veröffentlichen** wird **Zur Genehmigung senden**. Die Notiz wird mit dem Badge **Wartet auf Genehmigung** gespeichert und zeigt darunter, wer sie genehmigen kann, und bei mehreren Schritten, auf welchen sie wartet. Bis sie genehmigt ist, gilt für eine Notiz:

- Sie erscheint auf keiner Statusseite und in keinem ihrer RSS- und Atom-Feeds.
- Sie informiert keine Abonnenten: Ihre Benachrichtigung geht hinaus, wenn sie veröffentlicht wird, sofern **Statusseiten-Abonnenten benachrichtigen** angehakt war. Siehe [Öffentliche Notizen, die auf Genehmigung warten](/docs/status-pages/subscribers#öffentliche-notizen-die-auf-genehmigung-warten).
- Sie wird nicht in die Slack-, Microsoft-Teams-, Mattermost- oder Matrix-Kanäle des Vorfalls gepostet, und seine Eigentümer erfahren erst von ihr, wenn sie veröffentlicht ist.
- Sie startet keinen Workflow und bleibt außen vor, wenn OneUptime AI liest, sodass sie nie in einer entworfenen Notiz auftaucht.
- Ihre Bilder sehen nur die Mitglieder des Projekts.

Jede neue öffentliche Notiz wartet, wo auch immer sie geschrieben wird: im Dashboard, über die API, von einem Workflow oder von OneUptime AI, aus Slack, Microsoft Teams oder Mattermost, durch die Erinnerung einer SLA-Regel oder mit einem Statuswechsel.

**Genehmigen und ablehnen.** Die Personen, die der Schritt nennt, auf den eine Notiz wartet, und die Mitglieder der Teams, die er nennt, sehen an der Notiz **Genehmigen** und **Ablehnen** und erfahren über die Benachrichtigungseinstellungen, die sie gewählt haben, dass sie wartet: siehe [Genehmigung öffentlicher Notizen](/docs/notifications/notification-settings#genehmigung-öffentlicher-notizen). Beim letzten Schritt heißt **Genehmigen** stattdessen **Genehmigen und veröffentlichen**, und die Notiz wird sofort veröffentlicht, mit dem Zeitpunkt der Veröffentlichung als Datum, es sei denn, ihre Zeit wurde beim Schreiben gewählt. Veröffentlicht trägt sie das Badge **Genehmigt** und eine Zeile, die nennt, wer sie genehmigt hat, und ihr Eintrag im Feed und ihre Nachricht in den Kanälen des Vorfalls enden mit denselben Namen. **Ablehnen** fragt **Warum lehnen Sie sie ab?**, und wer die Notiz geschrieben hat, sieht den Grund. Niemand genehmigt oder lehnt eine Notiz ab, die er selbst gesendet hat, niemand genehmigt zwei Schritte derselben Notiz, und ein API-Schlüssel genehmigt nichts: Genehmigende sind Menschen.

**Erneut senden.** Eine abgelehnte Notiz bleibt von Statusseiten fern, markiert mit **Abgelehnt**. Wer sie bearbeiten darf, kann sie ändern oder sie unverändert mit **Erneut zur Genehmigung senden** senden; in beiden Fällen beginnt ihre Genehmigung wieder beim ersten Schritt. Auch das Bearbeiten einer Notiz, die noch wartet, startet ihre Genehmigung neu: Eine Genehmigung gilt den Worten, die ihr vorgelegt wurden.

**Eine veröffentlichte Notiz bearbeiten.** Auch eine Bearbeitung wartet. Das Bearbeitungsformular sagt das, und **Bearbeitung zur Genehmigung senden** speichert sie. Statusseiten zeigen die Notiz weiter so, wie sie genehmigt wurde, die Notiz zeigt die Bearbeitung unter **Vorgeschlagene Bearbeitung**, markiert mit **Bearbeitung wartet auf Genehmigung** oder, nach einer Ablehnung, mit **Bearbeitung abgelehnt**, und **Bearbeitung zurückziehen** verwirft sie. Die Dateien einer veröffentlichten Notiz können sich nicht ändern, solange die Genehmigung eingeschaltet ist: Posten Sie stattdessen eine neue Notiz mit den Dateien. Eine Bearbeitung, die gesendet wird, während jemand über die Notiz entscheidet, wird nicht gespeichert: Laden Sie die Seite neu und nehmen Sie sie noch einmal vor.

**Die Genehmigung ausschalten.** Von da an werden neue Notizen veröffentlicht, sobald sie gepostet werden. Eine Notiz, die noch wartete oder abgelehnt wurde, bietet allen, die sie bearbeiten dürfen, **Jetzt veröffentlichen** an, was sie unverändert und ohne Genehmigung veröffentlicht, und der Feed vermerkt das.

**Aus Slack, Microsoft Teams und Mattermost.** Das Formular zum Hinzufügen einer Notiz sagt, dass eine öffentliche Notiz auf der Statusseite gepostet wird, sobald sie genehmigt ist. Wer eine sendet, erfährt, dass sie zur Genehmigung gesendet wurde und auf wen sie wartet: in Slack und Mattermost in einer Nachricht, die nur diese Person sieht, und in Microsoft Teams in der Unterhaltung. Eine Notiz, die aus einer 📣- oder 📢-Reaktion gespeichert wird, sagt dasselbe in ihrer Bestätigung. Der Kanal erfährt von der Notiz, wenn sie veröffentlicht wird.

**Aus Slack, Microsoft Teams und Mattermost genehmigen.** Genehmigende, die Slack, Microsoft Teams oder Mattermost für **Genehmigung öffentlicher Notizen** unter **Benutzereinstellungen → Benachrichtigungseinstellungen** einschalten, bekommen die Notiz dort, in einer Direktnachricht von OneUptime: wer sie gesendet hat, auf welchen Schritt sie wartet, und Schaltflächen, um sie zu genehmigen, abzulehnen oder in OneUptime zu öffnen. Ein Klick entscheidet als das OneUptime-Konto, mit dem ihr Chat-Konto verbunden ist, nach denselben Regeln wie die Schaltflächen an der Notiz, und auch dort braucht eine Ablehnung einen Grund. Nur sie sehen die Antwort. Hat jemand anderes zuerst entschieden, oder haben sich die Notiz oder ihre Schritte geändert, nachdem die Nachricht gesendet wurde, wird nichts entschieden, und die Antwort sagt, was geschehen ist. Sobald über die Notiz entschieden ist, ändert sich die Nachricht jedes Genehmigenden dazu und sagt, was geschehen ist; nur der Link zu OneUptime bleibt. Ändern sich die Genehmigungsschritte, während sie wartet, ändern sich die Nachrichten zu einem Schritt, auf den sie nicht mehr wartet, genauso, ebenso die Nachricht jedes Menschen, den ihr Schritt nicht mehr fragt; wer jetzt an der Reihe ist, bekommt eine eigene Nachricht mit den Schaltflächen. Siehe [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) und [Mattermost](/docs/workspace-connections/mattermost).

Der Feed hält jeden Schritt als Eintrag vom Typ `PublicNoteApproval` fest: eine zur Genehmigung gesendete, genehmigte oder abgelehnte Notiz, eine zurückgezogene Bearbeitung oder eine ohne Genehmigung veröffentlichte Notiz. Diese Einträge werden nicht in Chat-Kanäle gepostet; die veröffentlichte Notiz schon.

## Der Vorfall-Feed

Die Karte **Vorfalls-Feed** steht unten in der linken Spalte der Seite **Übersicht** des Vorfalls. Sie erzählt die Geschichte des Vorfalls als Zeitleiste. Jeder Tag hat eine Überschrift mit seinem Datum, sagt, wenn er heute oder gestern ist, und nennt die Zeitzone, in der die Zeiten stehen: die aus Ihren Benutzereinstellungen, sonst die Ihres Browsers. Jeder Eintrag zeigt die Uhrzeit, zu der er geschah, außer der Eintrag darüber geschah in derselben Minute, und in der letzten Stunde auch, wie lange das her ist; zeigen Sie auf die Uhrzeit, um Datum und Uhrzeit vollständig zu sehen. Neben der Uhrzeit stehen das Symbol der Art des Eintrags und ein Satz, der mit Avatar und Namen dessen beginnt, der ihn ausgelöst hat. Was jemand geschrieben hat, etwa eine Notiz oder eine Grundursache, steht abgesetzt in einer Karte unter diesem Satz. Drei oder mehr Einträge derselben Art hintereinander innerhalb von fünf Minuten, etwa Bereitschafts-Updates, Benachrichtigungen an Eigentümer oder Abonnenten oder ausgeführte Regeln, werden unter dem ersten zusammengefaltet, hinter einer Schaltfläche, die den Rest zeigt. Standardmäßig stehen die neuesten Einträge oben.

Manche Einträge tragen zusätzliche Details – eine Eigentümerbenachrichtigung nennt etwa die Eigentümer, die sie erreicht hat, und die, die sie nicht erreicht hat, mit dem Grund, und eine Abonnentenbenachrichtigung jede Statusseite, an die sie ging, mit der Zahl gesendeter und fehlgeschlagener Nachrichten je Kanal und dem Betreff ihrer E-Mail, gefolgt – wenn sie welche gesendet hat – von den Werten benutzerdefinierter Felder, die sie in eine Nachricht eingesetzt hat, unter **Custom fields sent**. Diese Details klappen unter dem Eintrag auf: **Eigentümer anzeigen** bei einer Eigentümerbenachrichtigung, **Vollständigen Bericht anzeigen** bei der Grundursache, die eine KI-Untersuchung gepostet hat, und **Details anzeigen** bei den übrigen. **Details ausblenden** klappt sie wieder zu.

Eine Notiz schreiben Sie oben in der Karte, im Eingabefeld der Notizseiten, sodass der Vorfall und seine Zeitachse beim Schreiben im Blick bleiben:

- **Eine private Notiz schreiben…** – das Eingabefeld der Seite **Private Notizen**, geöffnet über die Zeile mit diesem Text: Notiz schreiben, dann **Notiz hinzufügen**.
- **Öffentliche Notiz hinzufügen** – das Eingabefeld der Seite **Öffentliche Notizen**, geöffnet neben dieser Zeile oder mit **Update veröffentlichen** oben auf der Seite: Notiz schreiben, dann **Update veröffentlichen**. Vorlagen, **Mit KI entwerfen**, Anhänge, **Statusseiten-Abonnenten benachrichtigen** samt Empfängern und **Vorschau** sind alle dabei. Die Notiz wird jetzt gepostet; um sie zurückzudatieren, wählen Sie **Jetzt veröffentlicht**.

Das offene Eingabefeld sagt immer, welche von beiden Sie schreiben. **Privat** und **Öffentlich** darin machen aus dem Geschriebenen die andere Art, es sei denn, Sie haben eine Notiz dieser Art bereits angefangen: Dann führen sie zu diesem Entwurf, und Ihr Text bleibt, wo er war. Wer nur eine Art schreiben darf, bekommt diese angeboten. Für jemanden, der keine von beiden schreiben darf, ist **Update veröffentlichen** gesperrt und nennt die fehlende Berechtigung. Nach dem Posten einer Notiz klappt das Eingabefeld zu, und der Feed zeigt sie.

Die Kopfzeile der Karte hat außerdem ein Menü **Aktionen**, damit Sie handeln können, ohne die Zeitachse zu verlassen:

- **Runbook ausführen** – startet ein [Runbook](/docs/runbooks/index) für diesen Vorfall.
- **Bereitschaftsdienst-Richtlinie ausführen** – alarmiert eine oder mehrere Richtlinien auf Abruf. Jede gewählte Richtlinie alarmiert ihre Personen, bis eine von ihnen antwortet oder der Vorfall behoben ist, auch wenn jemand den Vorfall schon bestätigt hat. Bei einem behobenen Vorfall ist sie ausgeschaltet, und archivierte Richtlinien, die niemanden alarmieren, werden nicht angeboten. Schalten Sie **Als Beobachter alarmieren** ein, um die Personen der Richtlinien stattdessen nur auf dem Laufenden zu halten: Ihre Antwort sagt nur, dass sie die Alarmierung gesehen haben, und der Vorfall wird nicht bestätigt.

Alles andere liegt hinter der Schaltfläche **⋯** daneben, derselben Schaltfläche **Weitere Optionen**, die die Kopfzeile einer Tabellenkarte hat, damit die Kopfzeile so wenige Schaltflächen wie möglich zeigt:

- **Neueste zuerst** / **Älteste zuerst** – die Reihenfolge, in der der Feed gelesen wird. Ein Häkchen markiert die verwendete, und Ihr Browser merkt sich die Wahl für den Feed jedes Vorfalls.
- **Nach Ereignistyp filtern** – ein Dialog mit den Ereignistypen des Feeds, jeder mit dem Symbol seiner Einträge, und einem Suchfeld, wenn die Liste lang ist. Haken Sie die anzuzeigenden an und wählen Sie **Filter anwenden**; ist nichts angehakt, werden alle Ereignistypen gezeigt. Solange der Feed gefiltert ist, sagt ein Kasten darüber, wie viele Ereignistypen er zeigt, mit einem Chip je Typ, **Filter bearbeiten** und **Filter löschen**. Der Filter wird nicht gespeichert: Verlassen Sie den Vorfall, zeigt sein Feed wieder alles.
- **Aktualisieren** – lädt den Feed neu.

> [!NOTE]
> **Der Feed ist nur ergänzbar – und nicht Ihr Audit-Protokoll.** Die API erlaubt das Anlegen und Lesen von Feed-Einträgen, aber nicht das Ändern oder Löschen; niemand kann die Geschichte eines Vorfalls also still umschreiben. Dauerhaft ist er aber auch nicht: In abgerechneten Installationen werden Feed-Zeilen, die älter als drei Jahre sind, entfernt. Für einen dauerhaften Nachweis, wer was geändert hat, nutzen Sie **Erweitert → Audit-Protokolle** im Seitenmenü des Vorfalls.

## Was der Feed festhält

Feed-Einträge schreiben der Vorfallsdienst selbst, beide Notizdienste, die Statuszeitachse, Eigentümer- und Mitgliederänderungen, das Verknüpfen und Lösen von Warnungen, die Regel-Engines, die Bereitschaftsausführung, die KI-Untersuchungs- und Postmortem-Läufe und die Benachrichtigungs-Cronjobs. Die Ereignistypen umfassen:

- **Den Vorfall selbst** – `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. Ein Eintrag `IncidentUpdated` hält fest, was eine Bearbeitung geändert hat: Titel, Beschreibung, Grundursache, Behebungsnotizen, Beschriftungen, Schweregrad, Monitore und der auf sie gesetzte Status sowie die Statusseiten, die dem Umfang des Vorfalls hinzugefügt oder daraus entfernt wurden. Er hat eine Zeile je geändertem Wert und keine für einen unverändert gespeicherten Wert; eine Karte ohne Änderung zu speichern oder ein API-Client oder Workflow, der den Vorfall unverändert zurückschreibt, fügt also gar keinen Eintrag hinzu. Text, der gleich lautet, ist gleich (von Zeilenenden und umgebenden Leerzeichen abgesehen), und Beschriftungen sind dieselbe Menge in beliebiger Reihenfolge; ein geleerter Wert liest sich als entfernt, und das Entfernen aller Beschriftungen als „All labels removed.“. Die Einträge **Alert updated** einer Warnung funktionieren genauso.
- **Notizen und Berichte** – `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. Ein Eintrag `PostmortemNote` wird geschrieben, wenn sich die Notiz des Postmortems ändert, nicht bei jedem Speichern des Postmortems.
- **Personen** – `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` und `ChannelMemberAdded`, angezeigt als **Kanalmitglied hinzugefügt**, für jemanden, der von der Seite des Vorfalls aus seinem Slack-, Mattermost- oder Matrix-Kanal hinzugefügt wurde. Siehe [Wer im Kanal eines Datensatzes ist](/docs/workspace-connections/slack#wer-im-kanal-eines-datensatzes-ist).
- **Verknüpfte Warnungen** – `AlertLinked` und `AlertUnlinked`, angezeigt als **Warnung verknüpft** und **Verknüpfung der Warnung aufgehoben**.
- **Benachrichtigungen** – `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automatisierung** – `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` und `EpisodeNotOpened`, angezeigt als **Episode nicht geöffnet**, wenn eine Gruppierungsregel zum Vorfall passte, aber keine Episode für ihn öffnen konnte: Der Eintrag nennt den Grund, und der Vorfall ist in keiner Episode, bis Sie ihn einer hinzufügen.
- **Videoanrufe** – `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` und `VideoCallSummary`: ein für den Vorfall gestarteter Anruf mit seinem Beitrittslink, der Grund, aus dem ein Anbieter keinen starten konnte, das Transkript eines Anrufs, von jemandem hinzugefügt, vom Anbieter gelesen oder entfernt, oder die Zusammenfassung dessen, was OneUptime AI darin gelesen hat, die auch in den Kanälen des Vorfalls gepostet wird. Siehe [Videoanrufe](/docs/workspace-connections/video-calls).

Bereitschaftseinträge sagen, wie jede Alarmierung verlief. Der Eintrag einer Alarmierung wird geschrieben, während ihre Benachrichtigungen gesendet werden, bevor OneUptime weiß, ob sie ankommen, und nennt die Kanäle, über die sie hinausgehen: „On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3.“ Eine Benachrichtigung, die nach dem „Wie ich erreichbar bin“ der Person erst später gesendet wird, etwa ein Anruf zehn Minuten danach, bekommt einen eigenen Eintrag („… is paging Nitin Kumar again via phone call …“), ebenso eine, die nicht gesendet werden konnte („… could not page Nitin Kumar via email …“). Ebenso ein Anruf, den die Person nicht angenommen hat, sobald Twilio meldet, dass er ins Leere lief oder auf eine besetzte Leitung traf: „Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3.“ Ein Anruf, den die Mailbox angenommen hat, gilt ebenfalls als nicht angenommen, und sein Eintrag sagt, ob eine Nachricht hinterlassen wurde: „… It went to voicemail, and a message was left.“ Jeder Kanal wird einmal pro Alarmierung genannt, sodass ein Push, der sich wiederholt, bis jemand antwortet, nicht jede Minute eine Zeile hinzufügt. Eine Antwort nennt die Benachrichtigung, aus der sie kam: „Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call.“ Eine Alarmierung, die auf anderem Weg bestätigt wurde, etwa in OneUptime selbst oder in der App OneUptime On-Call, nennt keinen Kanal. Der Feed sagt nie, warum eine Benachrichtigung nicht gesendet werden konnte, denn die Begründung eines Anbieters kann eine Telefonnummer oder eine E-Mail-Adresse enthalten: Die **Benachrichtigungsprotokolle** des Vorfalls und die eigenen **Bereitschaftsprotokolle** der Person zeigen, warum.

Jeder Typ hat sein eigenes Symbol, sodass Sie in einem langen Feed die Statuswechsel vom Rauschen unterscheiden. Eine von der KI erzeugte Ursachenanalyse ist eigens gekennzeichnet und wird in einem eingeschränkten Markdown-Modus dargestellt. Der Eintrag **Vorfall erstellt**, der Eintrag, der einen neuen Titel festhält, und die Einträge zum Beitreten zu einer Episode oder zum Verlassen zeigen einen Titel genau so, wie er getippt wurde: Sie maskieren `\`, `[`, `]`, `*`, `_`, `~`, Backticks und \< darin, sodass ein Titel weder zu einem Bild, rohem HTML, einer Slack-Erwähnung wie \<!here\>, einem Link, dessen Text sein Ziel verbirgt, noch zu fettem, kursivem Text oder Code werden kann. Eine Adresse in einem Titel erscheint weiterhin als Link auf genau diese Adresse.

Jeder Eintrag nennt, wer die Änderung vorgenommen hat: die Person, mit ihrem Profilbild, oder, bei einer Änderung mit einem API-Schlüssel des Projekts – etwa bei einem Vorfall, den Jira Automation über die API anlegt, oder einer Notiz, die ein Skript veröffentlicht –, den Schlüssel, unter dem Namen, den er damals hatte, und mit **API-Schlüssel** gekennzeichnet, so wie ihn das Audit-Protokoll nennt. Bei einer Änderung, die OneUptime selbst vorgenommen hat – durch eine Regel oder einen Benachrichtigungsjob –, wird niemand genannt. Seine Nachricht in den Slack- und Microsoft-Teams-Kanälen des Vorfalls beginnt mit derselben Person oder demselben Schlüssel, nie mit der Person, um die es im Eintrag geht; wer dort sein Konto verbunden hat, wird so genannt, wie ihn dieser Workspace kennt. Gibt ein Workflow oder ein Monitor jemandem eine Rolle, nennt der Eintrag den Workflow oder den Monitor, und wer sich selbst eine Rolle gibt, erscheint als derjenige, der sie übernommen hat. Der Name jeder Person verlinkt auf ihre Seite unter **Benutzer**.

Auch an der Warnung wird das Verknüpfen festgehalten. Warnungen haben einen eigenen Feed, in dem dieselbe Änderung als **Mit Vorfall verknüpft** (`LinkedToIncident`) oder **Verknüpfung mit Vorfall aufgehoben** (`UnlinkedFromIncident`) erscheint und den Vorfall nennt. Nur die Einträge **Warnung verknüpft** und **Verknüpfung der Warnung aufgehoben** des Vorfalls werden in Slack und Microsoft Teams gepostet, sodass jede Verknüpfung einmal angekündigt wird. Ein aus Warnungen gemeldeter Vorfall erhält einen einzigen Eintrag **Warnung verknüpft**, der sie alle listet, statt einen je Warnung, und der Titel einer privaten Warnung oder eines privaten Vorfalls fehlt im Eintrag der anderen Seite. Siehe [Verknüpfte Warnungen](/docs/incidents/linked-alerts).

Feeds respektieren die Privatsphäre des Vorfalls: Bei privaten Vorfällen werden Feed-Abfragen genauso gefiltert wie der Vorfall.

## Eigentümer

Eigentümer sind die Personen und Teams, die für einen Vorfall verantwortlich sind. An sie gehen die Benachrichtigungen über alles, was mit ihm passiert – und sie sind der Grund, warum ein Vorfall nicht unbemerkt bleibt, während alle annehmen, jemand anderes kümmere sich.

Öffnen Sie **Team → Eigentümer** im Seitenmenü des Vorfalls. Die Karte **Eigentümer** zeigt ein Zähler-Badge und beschreibt Eigentümer als die Personen und Teams, die für diesen Vorfall verantwortlich sind und über Änderungen benachrichtigt werden, mit einer laufenden Zählung wie „2 Personen · 1 Team“. Eigentümer erscheinen als überlappende Avatare; das Überfahren eines davon zeigt die E-Mail der Person oder markiert den Eintrag als **Team**. Auch die **Übersicht** des Vorfalls nennt seine Eigentümer in der Kopfzeile, Teams zuerst: bis zu drei, dann einen Link zu den übrigen auf dieser Seite. Solange der Vorfall offen ist, öffnet **Hinzufügen** darunter direkt in der Kopfzeile dieselbe Liste wie **Eigentümer hinzufügen** auf dieser Seite: Klicken Sie auf eine Person oder ein Team, um sie zum Eigentümer zu machen – die Kopfzeile nennt sie sofort, und die Liste bleibt für den nächsten offen. Solange ein offener Vorfall keine Eigentümer hat, steht an ihrer Stelle **Hinzufügen** und öffnet dieselbe Liste; ein behobener Vorfall zeigt **Keine**.

- Klicken Sie auf **Eigentümer hinzufügen**, um eine Auswahl mit Suchfeld für Personen oder Teams zu öffnen.
- Klicken Sie auf das Entfernen-Symbol an einem Avatar, um die Bestätigung **Eigentümer entfernen** zu öffnen, dann auf **Entfernen**.
- Ohne Eigentümer sagt die Karte das und lädt Sie ein, ein Teammitglied oder ein Team hinzuzufügen, damit es über Änderungen benachrichtigt wird.

Eigentümer-Benutzer und Eigentümer-Teams sind getrennte Datensätze – ein Team hinzuzufügen macht jedes Mitglied dieses Teams für Benachrichtigungen zum Eigentümer, ohne es einzeln aufzuführen. Über die API sind sie `/api/incident-owner-user` und `/api/incident-owner-team`.

Nur die eigenen Teams und Mitglieder Ihres Projekts können Eigentümer sein. Die Auswahl bietet nur sie an, und über die API, Terraform oder einen Workflow hinzugefügte Eigentümer unterliegen demselben: Ein Team aus einem anderen Projekt oder jemand, der kein Mitglied des Projekts ist, wird abgelehnt.

## Wie Eigentümer zugewiesen werden

Es gibt fünf Wege auf die Eigentümerliste:

- **Beim Melden** – die Person, die einen Vorfall meldet, wird Eigentümer, und **Eigentümer** unter **Weitere Felder** in **Vorfall melden** fügt weitere hinzu: Jedes Team, in dem sie Mitglied ist, ist darunter nur einen Klick entfernt. Siehe [Wem der Vorfall gehören wird](/docs/incidents/declaring-incidents#wem-der-vorfall-gehören-wird).
- **Aus einer Vorfallsvorlage** – Vorlagen haben ein Feld **Eigentümer**: die Personen und Teams, denen der Vorfall gehört und die beim Anlegen oder Aktualisieren benachrichtigt werden, aus derselben Liste gewählt wie bei **Eigentümer hinzufügen**. Das Anlegen eines Vorfalls aus der Vorlage füllt sie vor, und sie werden hinzugefügt, bevor die Slack- und Microsoft-Teams-Kanäle des Vorfalls angelegt werden, sodass eine Benachrichtigungsregel, die nach den Eigentümern des Vorfalls fragt, auf sie zutrifft und eine, die Vorfalleigentümer in einen neuen Kanal einlädt, auch sie einlädt. Das Dashboard und ein Workflow-Schritt **Vorfall erstellen (einzeln)** mit gewählter **Vorfallsvorlage** fügen sie ohne die Benachrichtigung „Sie wurden hinzugefügt“ hinzu; ein [Formular](/docs/forms/on-submit) mit einer Vorlage benachrichtigt sie und hält die Benachrichtigung **Vorfall erstellt** des Vorfalls zurück, bis sie hinzugefügt sind. Siehe [Einen Vorfall melden](/docs/incidents/declaring-incidents).
- **Aus Vorfall-Eigentümerregeln** – zutreffende Regeln fügen beim Anlegen automatisch Eigentümer hinzu, und erneut, wenn sich der Schweregrad oder die Labels des Vorfalls ändern.
- **Beim Anlegen über die API** – mit dem Erstellungsaufruf übergebene Eigentümer-Benutzer und -Teams werden genauso hinzugefügt, bevor die Kanäle angelegt werden, und ohne die Benachrichtigung „Sie wurden hinzugefügt“.
- **Von Hand** – das Steuerelement **Eigentümer hinzufügen** auf der Seite **Eigentümer**, zu jedem Zeitpunkt des Vorfalls, oder **Hinzufügen** unter den Eigentümern in der Kopfzeile der **Übersicht**, solange er offen ist.

Dieselbe Person zweimal hinzuzufügen ist unbedenklich; bereits zugewiesene Eigentümer werden nicht dupliziert.

## Vorfall-Eigentümerregeln

**Vorfall-Eigentümerregeln** weisen Eigentümer-Benutzer und -Teams automatisch zu, wenn passende Vorfälle angelegt werden – die Verteilungsschicht, durch die ein Datenbankvorfall beim Datenbankteam landet, ohne dass jemand daran denken muss. Sie finden sie unter **Vorfälle → Regeln → Eigentümerregeln**; die übrige Vorfallautomatisierung behandelt [Vorfalleinstellungen & Automatisierung](/docs/incidents/settings).

Das Regelformular hat zwei Schritte – **Übereinstimmung**, die Bedingungen, die ein Vorfall erfüllen muss, dann **Eigentümer**, was die Regel hinzufügt:

- **Eigentümer** – **Eigentümer hinzufügen** öffnet eine Liste von Personen und Teams; klicken Sie jede an, um sie hinzuzufügen, und entfernen Sie eine Auswahl mit dem **×** an ihrem Chip. Trifft die Regel zu, wird jede gewählte Person und jedes gewählte Team als Eigentümer hinzugefügt, und bereits zugewiesene Eigentümer werden nicht dupliziert.
- **Eigentümer erben**, eingeklappt unter **Eigentümer** – Eigentümer von verwandten Objekten übernehmen, statt sie zu nennen. **Eigentümer von Monitoren erben** macht jeden Eigentümer der Monitore des Vorfalls zum Eigentümer des Vorfalls, und **Eigentümer von Hosts erben**, **Eigentümer von Kubernetes-Clustern erben**, **Eigentümer von Docker-Hosts erben**, **Eigentümer von Podman-Hosts übernehmen** und **Eigentümer von Diensten erben** tun dasselbe für diese Ressourcen. Zuletzt im Abschnitt führt **Team des Erstellers** Teams auf: Ist die Person, die einen zutreffenden Vorfall meldet, in einem davon, wird dieses Team ebenfalls Eigentümer. Siehe [Das Team des Erstellers](/docs/configuration/label-and-owner-rules#das-team-des-erstellers).

Eine neue Regel muss jemanden hinzufügen: Wählen Sie mindestens einen Eigentümer, schalten Sie einen Schalter **Eigentümer erben** ein, oder führen Sie ein Team unter **Team des Erstellers** auf. Auch API und Terraform lehnen eine neue Regel ab, die niemanden hinzufügt. Ihr **Name** wird aus den gewählten Eigentümern gefüllt – oder, bei einer Regel, die nur erbt, aus ihren Schaltern (_Eigentümer erben von: Monitore_) –, bis Sie einen eigenen Namen tippen. Das Bearbeiten einer Regel verlangt nie Eigentümer, eine ältere Regel, die nichts hinzufügt, lässt sich also weiterhin umbenennen oder ausschalten; die Liste markiert sie mit **Fügt nichts hinzu**. Siehe [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules).

**Eigentümer benachrichtigen**, unter **Weitere Felder**, steuert, ob die Leute es erfahren. Lassen Sie es für echte Zuständigkeiten an; schalten Sie es aus, um Eigentümer still hinzuzufügen – nützlich, wenn eine Regel eine Verwaltungshilfe ist statt einer Alarmierung.

Jede Regelausführung wird in den Vorfall-Feed geschrieben, sodass Sie immer erkennen, ob eine Person von einer Regel oder von einem Menschen hinzugefügt wurde.

Regeln laufen, wenn ein Vorfall gemeldet wird, und erneut, sobald sich sein Schweregrad oder seine Labels ändern, solange er offen ist. Ein Vorfall, der auf einen Schweregrad hochgestuft wird, zu dem eine Regel passt, oder ein Label bekommt, zu dem eine passt, bekommt dann die Eigentümer dieser Regel, benachrichtigt, wie die Regel es sagt, und sein Feed sagt, dass die Regel nun zu ihm passt, und warum: So übernimmt ein Team einen Vorfall, sobald sich zeigt, dass er die ganze Organisation betrifft. Eigentümer werden nie entfernt, wenn der Vorfall nicht mehr passt.

## Worüber Eigentümer benachrichtigt werden

Fünf Jobs benachrichtigen Eigentümer, jeder einmal pro Minute:

| Benachrichtigung           | Wann                                                         | E-Mail-Betreff |
| -------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Vorfall erstellt**       | Etwa eine Minute, nachdem der Vorfall gemeldet wurde.        | `[New Incident {number}] - {title}` |
| **Eine Notiz wurde gepostet** | Eine öffentliche *oder* private Notiz wird gepostet.      | `[Update Incident {number}] - {title}` |
| **Der Status hat sich geändert** | Der Vorfall wechselt in einen anderen Status.          | `[{State} Incident {number}] - {title}` |
| **Sie wurden hinzugefügt** | Sie werden als Eigentümer hinzugefügt.                       | `You have been added as the owner of Incident {number} - {title}` |
| **Noch nicht behoben**     | Eine Erinnerung, gesteuert durch die nächste Erinnerungszeit des Vorfalls. | `[Reminder] Incident {number} is still {state} - {title}` |

Jede Benachrichtigung geht über die Kanäle hinaus, die die Person unter **Benutzereinstellungen → Benachrichtigungseinstellungen** eingeschaltet hat – E-Mail, SMS, Sprachanruf, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost oder Webhook –, und diese entscheiden, was tatsächlich gesendet wird. Jeder Empfänger kann jede davon einzeln abschalten – die Einstellungen je Benutzer sind so formuliert, dass sie Ihnen die Benachrichtigungen über erstellte Vorfälle, gepostete Notizen, Statuswechsel, hinzugefügte Eigentümer, zugewiesene Mitglieder und Erinnerungen an noch offene Vorfälle senden. Wer nur bei Statuswechseln angerufen werden will, kann genau das haben. Was ein Statuswechsel bedeutet, steht unter [Vorfallstatus & Schweregrade](/docs/incidents/states-and-severities). Hält OneUptime an, während es eine Benachrichtigung sendet, bekommen die Personen, zu denen es noch nicht gekommen war, sie, sobald OneUptime wieder läuft, ein paar Minuten später, und niemand bekommt sie zweimal.

**Vorfälle ohne Eigentümer bleiben nicht still.** Hat ein Vorfall überhaupt keine Eigentümer, greifen die Benachrichtigungsjobs auf die Projektinhaber zurück, sodass nichts verloren geht. Die Benachrichtigung **Vorfall erstellt** wartet zuerst auf die Eigentümer des Vorfalls: Sie geht etwa eine Minute nach der Meldung des Vorfalls an alle Eigentümer, die er bis dahin hat, auch an Eigentümer, die ein Skript, ein Workflow oder die API direkt nach dem Anlegen hinzufügt, und nur dann an die Projektinhaber, wenn er noch immer keine hat. Wer vom Bereitschaftsalarm des Vorfalls schon erreicht wurde, wird nicht noch einmal benachrichtigt. Startet OneUptime neu, während der Vorfall gemeldet wird, geht die Benachrichtigung trotzdem hinaus, höchstens ein paar Minuten später.

**Der Feed zeigt später, wer benachrichtigt wurde.** Unter **Eigentümer anzeigen** nennt der Eintrag der Benachrichtigung die Eigentümer, die sie erreicht hat, und die, die sie nicht erreicht hat, mit dem Grund, etwa dass die Benachrichtigung in ihren Einstellungen ausgeschaltet ist. Hat sie niemanden erreicht, sagt der Eintrag das. Eine Benachrichtigung, die standardmäßig aus ist, etwa die über eine Notiz, hinterlässt keinen Eintrag, solange kein Eigentümer sie eingeschaltet hat. Auf welchem Kanal jeder benachrichtigt wurde und was fehlgeschlagen ist, zeigt die Karte **Wer benachrichtigt wurde** auf der **Übersicht**.

## Nächste Schritte

:::cards
- [Vorfalleinstellungen & Automatisierung](/docs/incidents/settings): Eigentümerregeln, Notizvorlagen und die übrige Automatisierung.
- [Abonnenten & Ankündigungen](/docs/status-pages/subscribers): Wo öffentliche Notizen landen und wer sie erhält.
- [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience): Welche Statusseiten die Notizen eines Vorfalls erreichen.
- [Vorfallstatus & Schweregrade](/docs/incidents/states-and-severities): Die Zustandsmaschine, die den halben Feed antreibt.
:::
