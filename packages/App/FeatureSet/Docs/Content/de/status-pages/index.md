# Statusseiten – Übersicht

Eine Statusseite ist das öffentliche Gesicht von allem, was Sie überwachen: eine einzige URL, die Ihre Kunden aufrufen können, statt Ihnen zu schreiben und zu fragen, ob es nur bei ihnen klemmt. Sie zeigt den aktuellen Zustand der Dienste, die Sie sichtbar machen, die Vorfälle, an denen Sie gerade arbeiten, die Wartungen, die Sie geplant haben, und jede Ankündigung, die Sie oben anheften möchten. Um zwischen einer Statusseite und einem Dashboard zu wählen, lesen Sie [Was nehme ich wann?](/docs/introduction/which-one#dashboard-öffentliches-dashboard-oder-statusseite).

> [!TIP]
> Neu hier? Folgen Sie zuerst der Anleitung: [Eine Statusseite veröffentlichen](/docs/guides/status-page).

Wenn um 2 Uhr nachts etwas kaputtgeht, ist die Statusseite das Erste, was Ihre Support-Warteschlange verlinkt. Und sie ist die Quelle, aus der Ihre Abonnenten benachrichtigt werden – es lohnt sich also, sie einzurichten, bevor Sie sie brauchen, und nicht mitten im Ausfall.

:::cards
- [Eine Statusseite anlegen](#eine-statusseite-anlegen): Ein Name zum Start, alles andere danach.
- [Festlegen, was sie zeigt](#auswählen-was-auf-der-seite-erscheint): Vorfälle, Episoden, Ankündigungen, Wartungen und Verfügbarkeit, in einer Karte.
- [Festlegen, wer sie sehen darf](#einschränken-wer-die-seite-sehen-darf): Alle mit dem Link, nur angemeldete Personen oder alle mit dem Passwort.
- [Eine Statusseite archivieren](#eine-statusseite-archivieren): Eine Seite offline nehmen, ohne sie zu löschen.
:::

## So funktioniert es

```mermaid title="Was eine Statusseite zusammenbringt"
flowchart TB
    subgraph project["Ihr Projekt"]
        direction LR
        M["Monitore"]
        E["Vorfälle, Wartungen<br/>und Ankündigungen"]
    end
    M --> R["Ressourcen<br/>auf der Seite"]
    R --> P["Statusseite"]
    E --> P
    P --> V["Besucher"]
    P --> S["Abonnenten"]
```

Statusseiten liegen unter **Statusseiten** im Menü **Produkte** der oberen Leiste, bei den wichtigsten Produkten. Alles auf dieser Seite gilt pro Statusseite: Ein Projekt darf beliebig viele davon betreiben – eine öffentliche für Kunden, eine private für ein internes Publikum, eine pro Region für einen bestimmten Markt.

Die Seite zeigt die Monitore, die Sie darauf setzen, als ihre Ressourcen, und Vorfälle erreichen sie über diese Monitore. [Wartungsereignisse](/docs/scheduled-maintenance/index) und Ankündigungen erreichen sie direkt: Jedes davon nennt die Statusseiten, auf denen es angezeigt wird. Besucher lesen die Seite, und Abonnenten werden über jede Änderung auf den Kanälen informiert, die sie gewählt haben.

## Auf einen Blick

- **Mit einem Namen angelegt.** Eine neue Statusseite fragt nur nach ihrem **Name**; **Interne Beschreibung** und **Beschriftungen** warten unter **Weitere Felder**. Ressourcen, Branding und Domains richten Sie danach ein.
- **Ressourcen sind das, was Besucher sehen.** Jede Zeile der Seite ist eine **Statusseite Ressource** – ein Monitor (oder eine Monitorgruppe) mit eigenem Anzeigenamen, eigenem Tooltip und eigenen Verfügbarkeitsoptionen. Gruppen teilen eine lange Seite in Abschnitte und lassen sich verschachteln.
- **Eine Vorschau-URL ab dem ersten Tag.** Jede Statusseite bekommt einen Vorschaulink, damit Sie sie ansehen können, bevor es überhaupt eine eigene Domain gibt.
- **Die besucherseitigen Routen hängen an Einstellungen.** Vorfälle, Episoden, Ankündigungen und geplante Ereignisse erscheinen jeweils nur, solange ihr Schalter in **Was Ihre Statusseite zeigt** (unter **Einstellungen**) an ist, die Abonnentenseite nur, solange **Abonnentenseite anzeigen** an ist.
- **Wer sie sehen darf, ist eine Wahl.** Alle mit dem Link, nur angemeldete Personen (private Benutzer, SAML-SSO oder OIDC) oder alle mit dem Passwort – auf dem Bildschirm **Zugriff** der Seite, mit einer optionalen IP-Zulassungsliste unter **Weitere Einstellungen**.
- **Abonnenten werden automatisch informiert.** Abonnenten per E-Mail, SMS, Slack, Microsoft Teams und Webhook können einer Seite folgen, jeder Kanal hinter einem eigenen Schalter.

## Zentrale Begriffe

Die Wörter, die in ganz OneUptime verwendet werden, stehen im [Glossar](/docs/introduction/glossary).

| Begriff | Was er bedeutet |
| --- | --- |
| **Statusseite** | Eine öffentliche (oder private) Seite mit eigenem Branding, eigenen Domains, Ressourcen und Abonnenten. Das Modell `StatusPage`. |
| **Ressource** | Eine Zeile, die Besucher sehen – ein Monitor oder eine Monitorgruppe, auf der Seite mit Anzeigename und Verfügbarkeitsoptionen dargestellt. |
| **Gruppe** | Ein benannter Abschnitt, der Ressourcen enthält. Gruppen lassen sich ineinander verschachteln, und jede Ebene fasst den Status von allem darunter zusammen. |
| **Ankündigung** | Eine Meldung, die Sie auf einer oder mehreren Statusseiten veröffentlichen, mit Startzeit und optionaler Endzeit. |
| **Abonnent** | Jemand (oder etwas), der der Seite per E-Mail, SMS, Slack, Microsoft Teams oder Webhook folgt. |
| **Benutzerdefinierte Domain** | Eine Domain von Ihnen – `status.example.com` –, die per CNAME-Eintrag auf die Seite zeigt. OneUptime stellt ihr SSL-Zertifikat kostenlos aus und erneuert es. |
| **Privater Benutzer** | Ein Konto, das sich an einer privaten Statusseite anmelden kann. Getrennt von den Benutzern Ihres OneUptime-Projekts. |

## Eine Statusseite anlegen

:::steps
### Das Formular öffnen

Öffnen Sie **Statusseiten → Alle Statusseiten** und klicken Sie auf **Statusseite erstellen**.

### Die Seite benennen

Füllen Sie im Dialog **Neu erstellen: Statusseite** das Feld **Name** aus (Pflichtfeld, mindestens zwei Zeichen), und klicken Sie dann auf **Statusseite erstellen**. **Interne Beschreibung** und **Beschriftungen** sind optional, unter **Weitere Felder**. Die interne Beschreibung ist für Ihr Team: Besucher sehen sie nie.

Das ist das ganze Formular. Die Liste **Statusseiten** zeigt **Name**, **Beschreibung**, **Beschriftungen** und **Eigentümer** und lässt sich nach **Statusseiten-ID**, **Name** und **Beschreibung** filtern.

### Die neue Seite öffnen

Die neue Seite öffnet sich auf ihrem Bildschirm **Übersicht**. Solange die Seite keine Ressource hat, beginnt der Bildschirm mit **Noch nichts auf dieser Statusseite** und **Monitore hinzufügen**, das gleich dort einen Dialog öffnet, in dem Sie die Monitore wählen, die Besucher sehen. Danach folgen zwei Karten: **Link zur Statusseite**, mit dem Link auf die Seite selbst und **Link kopieren**, und **Statusseiten-Details**, wo Sie Name, Beschreibung und Beschriftungen bearbeiten, die Sie gerade gesetzt haben. Sobald das Projekt benutzerdefinierte Felder für Statusseiten hat, folgt ihnen eine Karte **Benutzerdefinierte Felder**.
:::

Wenn Sie sich lieber hindurchführen lassen, von den Monitoren, die die Seite zeigt, bis zu dem, was Ihre Kunden sehen, klicken Sie auf **Geführte Einrichtung**: in der leeren Liste **Statusseiten** oder unter **So funktioniert es**. Siehe [Eine Statusseite veröffentlichen](/docs/guides/status-page).

Eine Seite, die über die API oder Terraform angelegt wird, unterliegt denselben Tarifen wie die unten beschriebenen Einstellungen. In OneUptime Cloud wird das Anlegen einer Seite mit einer eingeschalteten Einstellung, die Ihr Tarif nicht enthält – zum Beispiel privat, eine ausgeblendete Liste, eigenes HTML, CSS oder JavaScript, E-Mail-Berichte, SMS-, Slack-, Microsoft-Teams- oder Webhook-Abonnenten, eine IP-Zulassungsliste –, mit `402 Payment Required` abgelehnt, und die Meldung nennt den Tarif. Der Tarif jeder Einstellung steht unten bei ihr. Einstellungen, die auf ihrem Standard bleiben, wie dieses Formular sie lässt, funktionieren in jedem Tarif.

Als Nächstes, grob nach Nutzen sortiert:

- Fügen Sie Ressourcen hinzu, damit die Seite etwas zeigt – siehe [Statusseiten – Ressourcen & Gruppen](/docs/status-pages/resources-and-groups).
- Legen Sie Seitentitel, Favicon, Logo und Titelbild fest und hängen Sie dann eine eigene Domain an – siehe [Statusseiten – Branding & Domains](/docs/status-pages/branding-and-domains).
- Entscheiden Sie, über welche Kanäle man abonnieren kann – siehe [Abonnenten & Ankündigungen](/docs/status-pages/subscribers).
- Stimmen Sie unter **Einstellungen** ab, was auf der Seite erscheint.

## Wo alles liegt

Sobald eine Statusseite geöffnet ist, ist ihr eigenes Seitenmenü links in sieben Abschnitte gegliedert. Nutzen Sie es als Karte für den Rest dieses Dokumentationsbereichs.

| Abschnitt | Was er enthält |
| --- | --- |
| **Übersicht** | **Übersicht**, **Ankündigungen**, **Eigentümer**. |
| **Ressourcen** | Ein einziger Bildschirm **Ressourcen** – links die Gruppen, rechts die Monitore der gewählten Gruppe. |
| **Regeln** | **Monitor-Regeln** – Regeln, die jeden passenden Monitor der Seite hinzufügen, jetzt und später. **Monitor-Gruppen-Regeln** – dasselbe für Monitor-Gruppen, jede als eine Zeile hinzugefügt, wenn im Projekt Monitor-Gruppen aktiviert sind. |
| **Abonnenten** | **Abonnenten** (eine Seite mit einem Tab für jeden Kanal: E-Mail, SMS, Slack, Microsoft Teams und Webhook), **Abonnenten-Einstellungen**, **Benachrichtigungsprotokolle** – was an Abonnenten gesendet wurde. |
| **Branding** | **Darstellung** (Logo, Titel, Favicon, Links, Fußzeile, Farben, Sprachen sowie benutzerdefiniertes HTML, CSS und JavaScript mit Live-Vorschau), **Benutzerdefinierte Domains**. |
| **Entwickler** | **Terraform**, **Crossplane**, **API**, **CLI**, **KI-Assistenten** – die Seite als Code. |
| **Erweitert** | **Zugriff & Sicherheit** (wer die Seite sehen darf, private Benutzer, Single Sign-On für SAML und OIDC sowie SCIM), **Freigabe & Berichte** (E-Mail-Berichte, eingebettetes Status-Badge und MCP), **Benutzerdefinierte Felder**, **Einstellungen**, **Audit-Protokolle**, **Statusseite löschen**. |

Nur **Übersicht** und **Ressourcen**, also das, was die Seite zeigt, sind anfangs geöffnet. Jeder andere Abschnitt ist anfangs eingeklappt, wie die selten genutzten Abschnitte jedes Menüs in OneUptime: Klicken Sie auf den Titel eines Abschnitts, um seine Seiten einzublenden. Ein Abschnitt öffnet sich von selbst, sobald Sie auf einer seiner Seiten sind, etwa auf **Einstellungen** oder **Abonnenten**.

Zwei Eigenheiten der Benennung, die Sie kennen sollten, bevor Sie suchen:

- Der Eintrag **Ressourcen** heißt nur dann **Ressourcen**, wenn im Projekt Monitorgruppen aktiviert sind. Sonst heißt er **Monitore**. Es ist in beiden Fällen derselbe Bildschirm.
- Es gibt keine eigene Gruppenseite. Gruppen und Ressourcen wurden zusammengelegt, und die alte Route `/groups` leitet jetzt auf den Ressourcen-Bildschirm um.

Außerhalb einer einzelnen Seite listet der Abschnitt **Statusseiten** selbst **Alle Statusseiten** und **Ankündigungen**. Ein eingeklappter Abschnitt **Regeln** enthält **Eigentümerregeln**, **Beschriftungsregeln** und **Audit-Protokolle**, und ein eingeklappter Abschnitt **Einstellungen** enthält **Ankündigungs-Vorlagen**, **Abonnenten-Vorlagen** und **Benutzerdefinierte Felder**. Sie alle gelten projektweit und werden von allen Statusseiten geteilt. Ein eingeklappter Abschnitt **Erweitert** enthält **Archiviert**: die Statusseiten, die Sie offline genommen haben (siehe [Eine Statusseite archivieren](#eine-statusseite-archivieren)).

**Beschriftungsregeln** und **Eigentümerregeln** versehen neue Statusseiten mit Beschriftungen und Eigentümern. Eine Regel hat zwei Schritte – **Übereinstimmung**, die Bedingungen, die eine Statusseite erfüllen muss, dann **Beschriftungen** (oder **Eigentümer**), was die Regel hinzufügt –, und ihr **Name** wird aus Ihrer Auswahl ausgefüllt. Eine neue Regel muss mindestens eine Beschriftung oder einen Eigentümer hinzufügen; beim Bearbeiten besteht sie nie darauf, und die Liste kennzeichnet eine ältere Regel, die nichts hinzufügt, mit **Fügt nichts hinzu**. Siehe [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules).

## Was Besucher sehen

Die öffentliche Seite ist eine eigene App mit wenigen Routen:

- `/` – die **Übersicht**.
- `/incidents` und `/incidents/:id` – die Vorfallliste und ein einzelner Vorfall.
- `/announcements` und `/announcements/:id`.
- `/scheduled-events` und `/scheduled-events/:id`.
- `/requests` — der Tab **Anfragen**, in dem Besucher die Formulare ausfüllen, die die Seite anhängt, und ihre gesendeten Anfragen verfolgen. Er erscheint nur, wenn die Seite ein Formular anhängt.
- `/subscribe/email`, `/subscribe/sms`, `/subscribe/slack`, `/subscribe/microsoft-teams`, `/subscribe/webhooks`.
- `/confirm-subscription/:id`, `/update-subscription/:token` und `/unsubscribe/:token` – die Links in den Nachrichten, die Abonnenten bekommen.
- `/rss` – der Feed.
- `/login`, `/sso`, `/magic-link`, `/magic-link-login/:token` und `/master-password` – nur auf einer privaten Seite relevant.

Die obere Navigationsleiste zeigt immer **Übersicht**; der Rest erscheint nur, wenn er aktiviert ist. **Vorfälle**, **Ankündigungen** und **Geplante Wartung** brauchen jeweils ihren Schalter; **Abonnieren** braucht sowohl **Abonnentenseite anzeigen** als auch mindestens einen aktivierten Abonnentenkanal. Eine private Seite bekommt zusätzlich einen Eintrag **Abmelden**.

Ein einzelner Vorfall, eine Episode, eine Ankündigung oder ein geplantes Ereignis öffnet sich nur, wenn die Seite sie auflisten würde, unabhängig von ihrem Verlaufsfenster: Ein privater Vorfall oder eine private Episode, einer, der auf Statusseiten ausgeblendet ist, ein auf Statusseiten ausgeblendetes geplantes Ereignis oder eine erst später geplante Ankündigung wird auch über ihren Link nicht gefunden.

### Die Übersichtsseite

Die Übersicht ist die Seite, die die meisten Besucher überhaupt zu sehen bekommen. Von oben nach unten zeigt sie:

1. **Alle laufenden Ankündigungen** – Ankündigungen, deren Startzeit vorbei und deren Endzeit noch nicht erreicht ist.
2. **Ein Gesamtstatus-Banner** – eine einzelne Zeile, die zusammenfasst, ob alle oder nur einige Ressourcen betroffen sind.
3. **Ein Gesamtprozentsatz der Verfügbarkeit**, wenn Sie ihn eingeschaltet haben: am Ende des Gesamtstatus-Banners, solange jede Ressource betriebsbereit ist. Standardmäßig aus.
4. **Die Ressourcengruppen**, jede mit ihren Ressourcen, deren aktuellem Status und ihren Verfügbarkeitsbalken.
5. **Aktive Vorfälle**, mit den aktiven Episoden: Solange **Vorfälle nach Episode gruppiert anzeigen** an ist, ist jede Episode eine Karte, die ihre Vorfälle enthält.
6. **Geplante Wartung**.

Eine brandneue Seite ohne Inhalt zeigt einen leeren Zustand mit dem Hinweis, Ressourcen im Dashboard hinzuzufügen – Ihr Stichwort, zum Bildschirm **Ressourcen** zu gehen.

Die Übersicht, die ein Besucher sieht, ist höchstens 15 Sekunden alt, und alles, was Sie von der Seite nehmen, verschwindet innerhalb einer Sekunde: ein Vorfall, eine Episode oder ein geplantes Ereignis, das Sie auf Statusseiten ausblenden, privat machen, auf andere Seiten beschränken oder löschen, eine Ankündigung, die Sie beenden, auf später verschieben oder löschen, eine öffentliche Notiz, die Sie löschen, und eine Ressource, eine Gruppe oder ein Monitor, den Sie von der Seite entfernen oder löschen. Andere Änderungen, etwa ein neuer Titel, erscheinen innerhalb dieser 15 Sekunden.

Was einen Vorfall überhaupt auf diese Seite bringt und was ihn wieder herunternimmt, steht unter [Vorfallstatus & Schweregrade](/docs/incidents/states-and-severities).

## Auswählen, was auf der Seite erscheint

Was Besucher sehen, legen Sie in einer Karte fest: **Was Ihre Statusseite zeigt**, unter **Statusseiten → Ihre Seite → Erweitert → Einstellungen**. Sie hat eine Zeile für jede Liste, die die Seite zeigen kann, dann **Verfügbarkeitsverlauf** (mit dem Gesamtprozentsatz der Verfügbarkeit und den Status, die als Ausfallzeit zählen). Die Zeile „Powered by OneUptime“ hat direkt darunter eine eigene Karte, eingeklappt unter **Weitere Einstellungen**. Es gibt keine Schaltfläche zum Bearbeiten: Ein Schalter speichert in dem Moment, in dem Sie ihn umlegen, eine Anzahl von Tagen, wenn Sie ihr Feld verlassen oder Enter drücken, und eine Auswahl aus einer Liste in dem Moment, in dem Sie sie treffen.

- **Vorfälle anzeigen** (`showIncidentsOnStatusPage`) – standardmäßig an. Darunter legt **Die letzten … Tage anzeigen** (`showIncidentHistoryInDays`, Standard 14) fest, wie weit die Vorfallliste zurückreicht, und **Vorfallbeschriftungen anzeigen** (`showIncidentLabelsOnStatusPage`) ist standardmäßig aus.
- **Nur auf diese Seite beschränkte Vorfälle anzeigen** (`onlyShowScopedIncidents`) – ebenfalls in der Vorfallzeile, standardmäßig aus. Schalten Sie es ein, und die Seite zeigt nur noch die Vorfälle, die mit **Auf diese Statusseiten beschränken** auf sie beschränkt sind, und benachrichtigt ihre Abonnenten nur darüber. Vorfälle, die auf keine Seite beschränkt sind, einschließlich derer, die ein Monitor, Slack, Microsoft Teams, die API oder KI von sich aus eröffnet, erreichen sie nie, bis jemand die Seite zu ihnen hinzufügt. Es entscheidet auch, welche Vorfälle ihre Episoden auf die Seite bringen, und bleibt deshalb, wenn **Vorfälle anzeigen** aus ist. Für Seiten, die Monitore teilen, aber unterschiedliche Zielgruppen bedienen, siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience).
- **Episoden anzeigen** (`showEpisodesOnStatusPage`) – standardmäßig an, mit **Die letzten … Tage anzeigen** (`showEpisodeHistoryInDays`, Standard 14) und **Episodenbeschriftungen anzeigen** (`showEpisodeLabelsOnStatusPage`, standardmäßig aus). Episoden sind ein eigenes Modell mit eigenen Endpunkten, keine Ansicht von Vorfällen.
- **Vorfälle nach Episode gruppiert anzeigen** (`groupIncidentsByEpisode`) – unter **Episoden anzeigen**, bei einer neuen Statusseite standardmäßig an und angeboten, solange die Seite sowohl Vorfälle als auch Episoden zeigt. Jede Episode erscheint dann als eine Karte: was passiert ist, die von ihren Vorfällen betroffenen Ressourcen mit ihren Namen auf der Seite und darunter ihre Vorfälle, eingeklappt, bis ein Besucher sie öffnet, jeder mit seinem Status und einem Link auf seine eigene Seite. Diese Vorfälle erhalten keine eigene Karte; ein Vorfall, der in keiner Episode ist, die die Seite zeigt, behält seine Karte. Die Karte listet nur die Vorfälle auf, die die Seite auch einzeln zeigen würde, nie einen, der auf Statusseiten ausgeblendet, privat oder auf andere Seiten beschränkt ist oder einen Monitor betrifft, den die Seite nicht auflistet, und eine Episode ohne einen solchen Vorfall wird nicht aufgeführt. Ausgeschaltet hat jeder Vorfall und jede Episode eine eigene Karte, sodass ein Vorfall in einer Episode zweimal erscheint. Ob an oder aus, die Seite einer Episode listet diese Vorfälle auf, und die Seite eines Vorfalls sagt, zu welcher Episode er gehört. Bei einer Seite, die angelegt wurde, bevor es diese Einstellung gab, ist sie aus, und die Seite zeigt weiter, was sie immer gezeigt hat, bis Sie sie einschalten.
- **Zugehörige Vorfälle bei Episoden anzeigen** (`showRelatedIncidentsOnEpisodes`) – unter **Episoden anzeigen**, standardmäßig an und angeboten, solange die Seite sowohl Vorfälle als auch Episoden zeigt. Eingeschaltet listet jede Episode ihre einzelnen Vorfälle unter **Zugehörige Vorfälle** auf ihrer Karte, ihrer eigenen Seite und im RSS-Feed auf. Schalten Sie dies aus, um bei einer Episode nur die betroffenen Ressourcen (mit ihren Namen auf der Statusseite) ohne einzelne Vorfälle anzuzeigen; ist **Vorfälle nach Episode gruppiert anzeigen** ebenfalls an, zeigen die Tagesdetails des Betriebszeitverlaufs statt der gruppierten Vorfälle ebenfalls die Episode.
- **Ankündigungen anzeigen** (`showAnnouncementsOnStatusPage`) – standardmäßig an, mit **Die letzten … Tage anzeigen** (`showAnnouncementHistoryInDays`, Standard 14).
- **Wartungsereignisse anzeigen** (`showScheduledMaintenanceEventsOnStatusPage`) – standardmäßig an, mit **Die letzten … Tage anzeigen** (`showScheduledEventHistoryInDays`, Standard 14) und **Labels der Wartungsereignisse anzeigen** (`showScheduledEventLabelsOnStatusPage`, standardmäßig aus).
- **Verfügbarkeitsverlauf** – alles zur Verfügbarkeit der Seite, in einer Zeile:
  - **Die letzten … Tage anzeigen** (`showUptimeHistoryInDays`) ist die Länge des Verfügbarkeitsbalkens neben jeder Ressource. Standard 90, und der Wert muss zwischen 1 und 90 liegen. Jede Option **Verfügbarkeit % anzeigen** und **Statusverlaufsdiagramm anzeigen** an einer Ressource oder Gruppe liest diese Zahl, und der Gesamtprozentsatz der Verfügbarkeit ebenso.
  - **Gesamtprozentsatz der Verfügbarkeit anzeigen** (`showOverallUptimePercentOnStatusPage`) – standardmäßig aus. Schalten Sie es ein, und das Gesamtstatus-Banner endet mit einem Verfügbarkeitsprozentsatz für die ganze Seite, dem Durchschnitt ihrer Ressourcen und Gruppen, solange alles betriebsbereit ist. Solange es an ist, wählt **Genauigkeit** (`overallUptimePercentPrecision`), wie viele Nachkommastellen er zeigt: `99%`, `99.9%`, `99.99%` (der Standard) oder `99.999%`. Jede Ressource und jede Gruppe hat ihre eigene Genauigkeit.
  - **Zählt als Ausfallzeit** (`downtimeMonitorStatuses`) – die Monitorstatus, deren Zeit gegen jeden Verfügbarkeitsprozentsatz der Seite zählt: den jeder Ressource, jeder Gruppe und den Gesamtwert. Jeder Status ist ein Chip in seiner eigenen Farbe. Fügen Sie einen aus der Liste hinzu oder entfernen Sie einen mit seinem **×**, und die Änderung wird sofort gespeichert. Eine neue Statusseite beginnt mit jedem Status des Projekts, der nicht betriebsbereit ist. Mindestens ein Status bleibt: Der letzte lässt sich nicht entfernen, weil ohne Status jede Verfügbarkeit auf der Seite 100% anzeigen würde.

**Eine ausgeschaltete Liste** verschwindet von der Seite, zusammen mit ihrem Eintrag in der Navigationsleiste, falls sie einen hat; ihr öffentlicher Endpunkt lehnt ab, und die Abonnenten der Seite werden über diese Art von Ereignis nicht benachrichtigt. Ihre Zeile zeigt dann nur noch ihren Schalter: Wie weit eine ausgeblendete Liste zurückreicht und ob sie Beschriftungen zeigt, ändert nichts.

**Powered by OneUptime**, darunter eingeklappt unter **Weitere Einstellungen**, hat einen Schalter: **Branding "Powered By OneUptime" anzeigen**, standardmäßig an, sodass die Fußzeile für Besucher „Powered by OneUptime“ lautet. Schalten Sie ihn aus, um die Zeile auszublenden; das wird sofort gespeichert. Die Spalte speichert es umgekehrt, als `hidePoweredByOneUptimeBranding`. In OneUptime Cloud braucht das Ausblenden der Zeile **Scale**; darunter sagt die Karte, wenn eine Seite die Zeile noch ausblendet, mit einer Schaltfläche, die sie wieder anzeigt. Selbst gehostet gehört das Ausblenden zur Enterprise Edition: In der Community Edition zeigt jede Statusseite die Zeile.

**Servicezeiten**, ebenfalls eingeklappt unter **Weitere Einstellungen**, legt fest, in welchen Stunden die Verfügbarkeit der Seite gemessen wird: rund um die Uhr oder nur in den Stunden, in denen Sie für Ihre Kunden da sind. Das lässt sich in jedem Tarif ändern. Siehe [Verfügbarkeitsprozente und Verlaufsdiagramme](/docs/status-pages/resources-and-groups#verfügbarkeitsprozente-und-verlaufsdiagramme).

**Tarife.** In OneUptime Cloud zeigt eine Einstellung, die Ihr Tarif nicht ändern kann, daneben den Tarif, den sie braucht. Die vier Listenschalter, die drei Beschriftungsschalter und der Verlauf der Episoden brauchen **Growth**; das Anzeigen des Gesamtprozentsatzes der Verfügbarkeit braucht **Scale**. Die anderen Verlaufsfenster, **Verfügbarkeitsverlauf**, **Genauigkeit**, **Zählt als Ausfallzeit**, **Nur auf diese Seite beschränkte Vorfälle anzeigen**, **Vorfälle nach Episode gruppiert anzeigen** und **Zugehörige Vorfälle bei Episoden anzeigen** lassen sich in jedem Tarif ändern, und jede speichert für sich: Eine Seite, deren Gesamtprozentsatz der Verfügbarkeit schon an ist, kann ihre Genauigkeit in jedem Tarif ändern. Eine Einstellung so zurückzusetzen, wie eine neue Seite sie hat – eine Liste wieder anzeigen, Beschriftungen oder den Gesamtprozentsatz der Verfügbarkeit ausblenden, den Verlauf der Episoden wieder auf 14 Tage –, funktioniert in jedem Tarif, sodass nichts, was eine Testphase geändert hat, mangels Tarif so bleibt: Der Schalter sagt, dass er noch zurück kann, und welchen Tarif es braucht, um ihn wieder zu ändern.

Ob die Seite einen Eintrag **Abonnieren** zeigt (**Abonnentenseite anzeigen**, `showSubscriberPageOnStatusPage`, standardmäßig an) und über welche Kanäle Besucher abonnieren können, legen Sie nicht auf diesem Bildschirm fest: Beides steht in der Karte **Kanäle** unter **Abonnenten → Abonnenten-Einstellungen** (siehe [Abonnementkanäle](/docs/status-pages/subscribers#abonnementkanäle)).

Unter der Karte stehen **Statusseite als JSON exportieren**, das die eigenen Einstellungen der Statusseite als Datei herunterlädt, die Sie wieder importieren können, und **Statusseite archivieren** (siehe [Eine Statusseite archivieren](#eine-statusseite-archivieren)). Der Gesamtprozentsatz der Verfügbarkeit und die Ausfallzeit-Status waren hier früher zwei eigene Karten, jede hinter einer Schaltfläche **Bearbeiten**; jetzt sind sie Zeilen der Karte.

**Wo die Farben sind.** Die Farben der Verfügbarkeitsbalken stehen nicht hier – die **Standard-Balkenfarbe** und die Balkenfarbregeln liegen unter **Weitere Einstellungen** auf **Statusseiten → Ihre Seite → Branding → Darstellung**. Das **Design** der Seite (hell, dunkel oder wie das Gerät jedes Besuchers eingestellt ist) ist eine Karte weit oben auf derselben Seite. Eine Markenfarbeinstellung gibt es nicht; alles, was über diese Steuerelemente hinausgeht, erledigen Sie mit **Benutzerdefiniertes CSS**.

## Vorschau, bevor Sie live gehen

Der Bildschirm **Übersicht** jeder Statusseite trägt eine Karte **Link zur Statusseite** mit jeder Adresse, unter der die Seite erreichbar ist: zuerst ihre eigenen Domains, dann ihre Adresse bei OneUptime, jede mit **Link kopieren** daneben. Eine eigene Domain, die noch nicht erreichbar ist, ist mit **Noch nicht live** markiert, mit dem Grund, und mit **DNS-Einrichtung**, wenn noch etwas zu tun ist. Müssen sich Besucher anmelden oder ein Passwort eingeben, sagt die Karte das. Nutzen Sie die OneUptime-Adresse, solange Sie noch Ressourcen hinzufügen und bevor eine eigene Domain live ist.

Hinter den Kulissen hat jede öffentliche Route einen Vorschau-Zwilling unter `/status-page/{statusPageId}/...` – eine Vorschau der Übersicht, eine Vorschau der Vorfallliste, eine Vorschau der Abonnieren-Seite und so weiter. Eine URL oder ein Screenshot aus der Dashboard-Vorschau stimmt deshalb nicht mit dem überein, was ein Kunde sieht, sobald eine eigene Domain angehängt ist – prüfen Sie also jeden Link, den Sie in ein Runbook oder eine E-Mail einfügen.

Solange eine Seite nichts zeigt, lesen ihre Besucher **Noch nichts zu sehen**. In der Vorschau sagt ein Hinweis darunter „Besucher sehen diesen Hinweis, bis Sie Ressourcen hinzufügen.“, mit **Ressourcen im Dashboard hinzufügen**, das die **Ressourcen** der Seite im Dashboard öffnet, in welchem Ihrer Projekte die Seite auch liegt.

## Einschränken, wer die Seite sehen darf

Nicht jede Statusseite ist für die Öffentlichkeit. Wer eine Seite sehen darf, ist eine Wahl, die erste Karte auf **Statusseiten → Ihre Seite → Erweitert → Zugriff & Sicherheit** (auf dem Tab **Zugriff**), **Wer diese Statusseite sehen kann**:

- **Alle mit dem Link** – die Seite ist öffentlich. Jede neue Statusseite beginnt hier.
- **Nur angemeldete Personen** – Besucher landen auf `/login` und melden sich als privater Benutzer oder bei Ihrem SSO- oder OIDC-Anbieter an (siehe unten). Unter der Wahl listet die Karte die für die Seite eingerichtete Anmeldung auf – wie viele private Benutzer sie hat und ob SSO und OIDC an sind, jeweils mit einem Link auf ihren Bildschirm – und sagt, solange sie die Wahl ist, wenn sich noch niemand anmelden kann.
- **Alle mit dem Passwort** – Besucher landen auf `/master-password` und entsperren die Seite mit einem Passwort, das Sie ihnen geben. Niemand braucht ein Konto. Wenn Sie sie wählen, fragt derselbe Dialog nach dem Passwort, falls die Seite keines hat; hat sie eines, können Sie es behalten oder ein neues eingeben. Danach ersetzt **Passwort ändern** unter der Wahl es. Das Passwort wird als Hash gespeichert und lässt sich nicht wieder anzeigen, und wer das alte eingegeben hat, kann die Seite noch bis zu 7 Tage lang ansehen.

Eine Wahl zu treffen fragt nach einer Bestätigung, sagt, was sich für Besucher ändert, und speichert sofort. Es gibt keine Schaltfläche zum Bearbeiten.

**Bilder.** Ein Bild in dem, was die Seite zeigt – einer öffentlichen Notiz, einer Ankündigung, einer Beschreibung –, wird über seine eigene lange, nicht erratbare Adresse geöffnet, die ohne Anmeldung funktioniert, damit auch die E-Mails Ihrer Abonnenten es zeigen können. Die Seite selbst verlangt weiterhin die Anmeldung oder das Passwort.

**Was gespeichert wird.** Die Wahl besteht aus drei Spalten, die API und Terraform wie bisher lesen und schreiben: `isPublicStatusPage`, `enableMasterPassword` und `masterPassword`. Nach dem Passwort werden Besucher nur auf einer Seite gefragt, die nicht öffentlich ist, bei der `enableMasterPassword` an und ein Passwort gesetzt ist; eine private Seite mit eingeschaltetem Schalter, aber ohne Passwort, ist eine Anmeldeseite. Wenn Sie **Alle mit dem Link** wählen, wird auch `enableMasterPassword` ausgeschaltet, denn eine öffentliche Seite fragt nie danach. Der Bildschirm **Zugriff** schreibt nur die Spalten, die eine Wahl ändert.

**Tarife.** In OneUptime Cloud braucht das Privatmachen einer Seite den Tarif **Growth**: In einem niedrigeren Tarif zeigen die beiden privaten Wahlmöglichkeiten den Tarif, den sie brauchen, und lassen sich nicht wählen. Sie wieder öffentlich zu machen – **Alle mit dem Link** – funktioniert in jedem Tarif, sodass eine Seite, die nach dem Ende einer Testphase oder nach einem Wechsel in einen niedrigeren Tarif privat geblieben ist, immer wieder geöffnet werden kann; der Dialog sagt, dass sie wieder privat zu machen **Growth** braucht. Der Wechsel zwischen **Nur angemeldete Personen** und **Alle mit dem Passwort** funktioniert in jedem Tarif, und **Passwort ändern** ebenso.

### Private Benutzer

Fügen Sie die Personen, die sich anmelden dürfen, auf **Statusseiten → Ihre Seite → Erweitert → Zugriff & Sicherheit** (auf dem Tab **Private Benutzer**) hinzu. Es gibt eine Aktion **In großen Mengen hinzufügen** – fügen Sie eine Liste von E-Mail-Adressen ein, und jede bekommt eine Einladungs-E-Mail. Private Benutzer haben ihren eigenen Ablauf für „Passwort vergessen“ und „Passwort zurücksetzen“, getrennt von den Konten Ihres OneUptime-Projekts. Ein neues Passwort meldet sie auf jedem Gerät ab, und jeder bereits gesendete Anmeldelink oder Link zum Zurücksetzen funktioniert nicht mehr.

**Private Benutzer, Single Sign-On und SCIM bewirken auf einer öffentlichen Seite nichts.** Solange **Alle mit dem Link** die Wahl ist, sieht jeder Besucher die Seite ohne Anmeldung. Die Bildschirme **Private Benutzer**, **Single Sign-On** und **SCIM** sagen das jeweils oben – „Diese Statusseite ist öffentlich, daher bewirken diese Einstellungen nichts, bis Sie sie privat machen.“ –, mit **Zugriff ändern**, das **Zugriff** öffnet. Was sie enthalten, ist unter **Einrichten, bevor die Seite privat wird** eingeklappt: Öffnen Sie es, um Personen oder einen Anbieter hinzuzufügen, bevor die Seite privat wird, damit niemand ausgesperrt ist, sobald sie es ist.

**Private Benutzer und das Passwort lassen sich nicht kombinieren.** Solange **Alle mit dem Passwort** die Wahl ist, können sich private Benutzer nicht anmelden – sie geben ebenfalls das Passwort ein –, und der Bildschirm **Private Benutzer** sagt das, mit einem Link zurück zu **Zugriff**.

**Anmeldelinks.** Auf einer Seite, bei der sich Besucher anmelden, bietet die Anmeldeseite auch **Anmeldelink per E-Mail senden** an: Ein privater Benutzer gibt seine E-Mail-Adresse ein und bekommt einen Link, der ihn ohne Passwort anmeldet. Der Link funktioniert einmal, 15 Minuten lang, und ein neu angeforderter ersetzt ihn. Er öffnet eine Seite, auf der man **Anmelden** drückt, damit Mailfilter, die jeden Link zum Prüfen öffnen, ihn nicht vorher verbrauchen. Die Seite antwortet gleich, ob die Adresse zu einem ihrer privaten Benutzer gehört oder nicht, sodass eine Anfrage niemandem verrät, wer sich anmelden kann. Links sind auf jeder Seite eingeschaltet; um private Benutzer bei ihren Passwörtern zu halten, schalten Sie **Anmeldelinks** unter **Weitere Einstellungen** auf **Private Benutzer** aus (wer schon mit einem Link angemeldet ist, bleibt angemeldet). Sie werden nie angeboten, solange **SSO für die Anmeldung erzwingen** an ist oder **Alle mit dem Passwort** die Wahl ist.

### SSO und OIDC

Für eine private Seite, die an Ihren Identitätsanbieter gebunden ist, öffnen Sie **Statusseiten → Ihre Seite → Erweitert → Zugriff & Sicherheit** (auf dem Tab **Single Sign-On**, `{id}/sso`). Sie hat einen Tab für jedes Protokoll. Der Tab **SAML** konfiguriert SAML: **SSO-Anbieter hinzufügen** fragt nach der Anmelde-URL, dem Aussteller und dem x509-Zertifikat, und die Signatur- und Digest-Methoden sind unter **Weitere Felder** vorausgefüllt. Der Tab **OIDC** (`{id}/sso?protocol=oidc`) konfiguriert OpenID Connect: **OIDC-Anbieter hinzufügen** fragt nach Aussteller, Client-ID und Secret, und Discovery-URL, Scopes und Claim-Namen sind unter **Weitere Felder** vorausgefüllt. Sobald eine Seite einen Anbieter hat, verlinkt die Karte **Anmeldung testen** unter der Liste auf die Anmeldung der Seite, um ihn auszuprobieren. **SCIM** stellt private Benutzer automatisch aus dem IdP bereit. In OneUptime Cloud brauchen alle drei den Tarif Scale oder höher. Auf einer selbst gehosteten Installation gehören SSO und OIDC zu jeder Edition, und SCIM braucht die [Enterprise Edition](/docs/self-hosted/enterprise).

Wenn Sie den SSO- oder OIDC-Anbieter einer Statusseite ausschalten oder löschen, werden die privaten Benutzer abgemeldet, die er angemeldet hat: Ihre Sitzungen enden bei ihrer nächsten Anfrage, und das Wiedereinschalten des Anbieters bringt sie nicht zurück – sie melden sich erneut damit an. Ein neues Zertifikat oder Client-Secret, andere URLs oder ein neuer Name lassen alle angemeldet. Auf einer Seite, die SSO verlangt, kann sich nach dem Ausschalten ihres letzten Anbieters niemand mehr anmelden, bis Sie wieder einen einschalten oder **SSO für die Anmeldung erzwingen** ausschalten; um zu einem anderen Anbieter zu wechseln, richten Sie den neuen ein und testen ihn, bevor Sie den alten ausschalten.

Unter den Anbietern enthält die Karte **SSO-Einstellungen** den Schalter **SSO für die Anmeldung erzwingen** (`requireSsoForLogin`, standardmäßig aus), der in dem Moment speichert, in dem Sie ihn umlegen. Das Einschalten fragt zuerst nach, denn ab dann können sich private Benutzer nicht mehr mit E-Mail und Passwort anmelden: Nur Personen, die Ihr SSO- oder OIDC-Anbieter hineinlässt, können die Seite sehen. Probieren Sie den Link auf der Karte **Anmeldung testen** darüber aus, bevor Sie ihn einschalten. Er zählt nur, solange **Nur angemeldete Personen** die Wahl ist, und der Bildschirm **Zugriff** führt ihn unter dieser Wahl als **SSO vorgeschrieben** auf. Solange er an ist, wird auch ein privater Benutzer, der mit E-Mail und Passwort angemeldet ist, bei seiner nächsten Anfrage abgemeldet: Es zählen nur Sitzungen, die ein SSO- oder OIDC-Anbieter angemeldet hat. In OneUptime Cloud braucht das Einschalten den Tarif **Scale**, und das Ausschalten funktioniert in jedem Tarif. Eine Seite, die nach dem Ende einer Scale-Testphase oder nach einem Wechsel in einen niedrigeren Tarif weiterhin SSO verlangt, verlangt es, bis jemand es ausschaltet: Ihre Seite **Single Sign-On** zeigt dafür den Schalter unter dem Upsell des Tarifs, auf beiden Tabs.

**SSO** und **OIDC** waren früher zwei Einträge im Menü. Die alte OIDC-Adresse, `{id}/oidc`, öffnet den Tab **OIDC**.

### Lesersitzungen

Wie lange ein privater Benutzer angemeldet bleibt, regelt die Karte **Lesersitzungen** auf **Zugriff**, eingeklappt unter **Weitere Einstellungen**: **Besucher abmelden nach**, eine einzige Auswahl, die speichert, sobald Sie sie treffen. Mit **Kein Limit**, der Einstellung, mit der jede Seite beginnt, bleibt ein Leser angemeldet, solange er die Seite mindestens alle 30 Tage einmal öffnet. Mit einer Dauer zwischen 1 Stunde und 30 Tagen meldet sich jeder Leser so lange nach seiner Anmeldung erneut an, ganz gleich, wie aktiv er gewesen ist. Mit SSO oder OIDC führt ihn das zurück zu Ihrem Identitätsanbieter, der neu entscheidet, sodass jemand, den Sie dort entfernt oder geändert haben, spätestens nach Ablauf dieser Zeit abgemeldet ist. Eine neue Dauer gilt auch für die Leser, die jetzt angemeldet sind.

Die Dauer ist die Spalte `privateUserSessionLengthInHours`, in Stunden von 1 bis 8760, die API und Terraform lesen und schreiben; eine dort gesetzte Dauer, die die Liste nicht anbietet, erscheint mit ihrem eigenen Wert. In OneUptime Cloud braucht das Festlegen einer Dauer den Tarif **Scale**, und **Kein Limit** funktioniert in jedem Tarif. Selbst gehostet gehört das Festlegen einer Länge zur Enterprise Edition: In der Community Edition gilt eine bereits festgelegte Länge weiter und kann nur entfernt werden.

### IP-Zulassungsliste

Unter **Weitere Einstellungen** auf **Zugriff** beschränkt der Abschnitt **IP-Zulassungsliste** (die Spalte `ipWhitelist`) eine Seite auf bekannte Netzwerke. Er gilt, wem auch immer die Seite offensteht: Ein Besucher von einer anderen Adresse wird abgewiesen, selbst mit dem Passwort oder einem privaten Benutzerkonto. Geben Sie einen Eintrag pro Zeile ein – eine IPv4- oder IPv6-Adresse oder einen IPv4-Bereich wie `10.0.0.0/8`; eine Zeile, die keines davon ist, wird beim Speichern abgelehnt. Lassen Sie ihn leer, um jede Adresse zuzulassen. Solange die Liste gilt, zeigt der eingeklappte Kopf **Weitere Einstellungen** **IP-Zulassungsliste** mit der Anzahl ihrer Einträge. In OneUptime Cloud braucht das Ändern den Tarif **Scale**; das Leeren funktioniert in jedem Tarif. Selbst gehostet gehört das Ändern zur Enterprise Edition: In der Community Edition gilt eine bereits gesetzte Liste weiter und kann nur entfernt werden.

## Das einbettbare Badge und der RSS-Feed

Drei Wege, den Status anderswo als auf der Seite selbst zu zeigen.

**Eingebettetes Status-Badge.** Schalten Sie auf **Statusseiten → Ihre Seite → Erweitert → Freigabe & Berichte** (auf dem Tab **Eingebetteter Status**) **Eingebettetes Status-Badge aktivieren** ein (`enableEmbeddedOverallStatus`, standardmäßig aus). In OneUptime Cloud braucht das Badge den Plan **Growth** oder höher. Beim ersten Einschalten erhält das Badge sein Token (`embeddedOverallStatusToken`), und die Karte **Badge einbetten** zeigt das Badge, das unter `/api/status-page/badge/<status-page-id>?token=<token>` ausgeliefert wird, mit seinem **HTML** und **Markdown, mit Link zur Statusseite** zum Kopieren, damit Sie den aktuellen Gesamtstatus in Ihre Dokumentation, die Fußzeile Ihrer App oder eine Marketingseite einbauen können. Das Markdown verlinkt die erste erreichbare eigene Domain der Seite, auch eine mit einem von Ihnen hochgeladenen Zertifikat, oder ihre Adresse bei OneUptime, solange keine erreichbar ist. Das Token steht auf der Karte **Sicherheitstoken** unter **Weitere Einstellungen**, mit **Token neu generieren** für den Fall, dass der Link zu weit verbreitet wurde.

**RSS-Feed.** Jede Statusseite liefert `/rss` aus – einen Feed mit dem Titel „{Seitentitel} Updates“, mit dem **Seitentitel** der Seite aus **Branding → Darstellung** oder ihrem Namen, wenn sie keinen hat, und mit Einträgen, die mit `Incident: `, `Announcement: ` und `Scheduled Maintenance: ` beginnen. Jeder Eintrag ist so datiert, wie die Seite ihn datiert: ein Vorfall danach, wann er gemeldet wurde, eine Ankündigung danach, wann sie erschien, und ein Wartungsereignis danach, wann es beginnt; dessen Beschreibung beginnt mit seinem Zeitfenster. Der Feed ordnet seine Vorfälle so an wie die Seite: Auch eine Episode ist ein Eintrag, der wie jeder Vorfall mit `Incident: ` beginnt; solange die Seite auch Vorfälle zeigt, endet die Beschreibung der Episode mit den Vorfällen, die sie enthält, und solange die Seite Vorfälle nach Episode gruppiert, erhalten diese keinen eigenen Eintrag. Praktisch für alle, die Ihre Updates lieber in einen Reader oder einen Chatbot leiten, als per E-Mail zu abonnieren.

**Wartungskalender.** Jede Statusseite liefert außerdem `/maintenance.ics` aus: die geplante Wartung, die sie zeigt, als Kalender, den Google Kalender, Apple Kalender oder Outlook abonnieren können. Besucher fügen ihn mit **Kalender abonnieren** auf der Seite **Geplante Wartung** hinzu, und ein einzelnes Ereignis mit **Zum Kalender hinzufügen** auf dessen eigener Seite. Der Kalender einer privaten Seite ist leer, da sich eine Kalender-App nicht anmelden kann. Siehe [Wartungskalender](/docs/scheduled-maintenance/calendar#der-kalender-einer-statusseite).

Wenn Sie die Daten lieber selbst abrufen, stehen hinter der Statusseite öffentliche Lese-Endpunkte für die Übersicht, Vorfälle, Wartungsereignisse, Ankündigungen und Episoden – siehe [Öffentliche API](/docs/status-pages/public-api).

## Eine Statusseite archivieren

Archivieren Sie eine Statusseite, um sie offline zu nehmen, ohne sie zu löschen. Eine archivierte Statusseite:

- **Ist offline.** Ihre URL, ihre eigenen Domains, ihr eingebettetes Badge, ihre öffentliche API und ihr MCP-Server antworten alle so, als gäbe es die Seite nicht („Status Page not found“), sodass ein Besucher eine archivierte Seite nicht von einer unterscheiden kann, die es nie gab. Auch der Vorschaulink im Dashboard funktioniert nicht mehr.
- **Sendet ihren Abonnenten nichts.** Keine Benachrichtigungen zu Vorfällen, Episoden, Wartungen oder Ankündigungen, keine Berichte und keine Abonnementbestätigungen. Niemand kann sie abonnieren.
- **Verlässt die Liste der Statusseiten.** Sie finden sie unter **Statusseiten → Erweitert → Archiviert**.
- **Behält alles.** Ihre Ressourcen, Gruppen, ihr Branding, ihre Domains, privaten Benutzer und Abonnenten bleiben erhalten, sodass das Wiederherstellen aus dem Archiv die Seite genau so wieder online bringt, wie sie war.

Um eine Statusseite zu archivieren, öffnen Sie sie und gehen zu **Erweitert → Einstellungen → Statusseite archivieren**. Um mehrere zu archivieren, wählen Sie sie in der Liste **Statusseiten** aus und wählen **Archivieren**. Um eine zurückzuholen, öffnen Sie **Statusseiten → Erweitert → Archiviert**, wählen sie aus und wählen **Aus dem Archiv holen**, oder öffnen Sie sie und klicken Sie auf **Aus dem Archiv holen** im Banner oben auf ihren Seiten.

Die **Übersicht** einer Statusseite hat eine Karte **Jetzt angezeigt**: die offenen Vorfälle und die anstehenden oder laufenden Wartungen, die Besucher gerade darauf sehen. Wer die Seite archiviert oder löscht, auf ihren eigenen Seiten oder aus der Liste, sieht zuerst, was Besucher nicht mehr sehen würden.

## Nächste Schritte

:::cards
- [Statusseiten – Ressourcen & Gruppen](/docs/status-pages/resources-and-groups): Monitore auf die Seite bringen und in Abschnitte ordnen.
- [Statusseiten – Branding & Domains](/docs/status-pages/branding-and-domains): Ihr Logo und Ihre Farben, und die Seite auf Ihrer eigenen Domain.
- [Abonnenten & Ankündigungen](/docs/status-pages/subscribers): Die fünf Abonnentenkanäle und das Veröffentlichen von Ankündigungen.
- [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience): Eine Seite pro Kunde, Standort oder Region, und welche davon von jedem Vorfall erfahren.
:::
